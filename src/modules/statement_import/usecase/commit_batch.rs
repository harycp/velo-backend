//! Atomic Staging Batch Commit Usecase (`POST /api/v1/imports/{batchId}/commit`, `FIN-306`).
//!
//! Executes inside 1 ACID PostgreSQL transaction (+ Upstash distributed lock + `Idempotency-Key`):
//! 1. Optionally auto-creates the detected bank account seeded with `STARTING BALANCE`.
//! 2. Routes uncategorized `IMPORT` rows into the workspace's protected `Belum Dikategorikan`
//!    bucket with `needs_category_review = true`.
//! 3. Bulk-inserts all new transactions via a single PostgreSQL `UNNEST` round-trip.
//! 4. Upgrades `MERGE_TRANSFER` counterparts in place without double-debiting already-committed accounts.
//! 5. Applies exact `cached_balance` deltas across all touched accounts in ascending UUID order.
//! 6. Upserts user-approved `save_as_rule` entries into `categorization_rules`.
//! 7. Records the statement ending balance checkpoint into `account_reconciliations`.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use rust_decimal::Decimal;
use time::OffsetDateTime;
use uuid::Uuid;

use crate::{
    domain::{
        account::{Account, AccountType},
        category::RuleDirection,
        common::{MerchantMatchOperator, WorkspaceAuthCtx},
        statement_import::{
            CommitBatchRequest, CommitBatchResponse, ImportBatch, ImportStagingRow,
            StagingResolutionAction, StatementDirection,
        },
        transaction::TransactionType,
    },
    modules::{
        statement_import::{
            ports::{
                AutoCreateAccountSpec, BulkImportTransactionRow, CommitBatchPlan,
                ImportLockProvider, MergeTransferUpgradeRow, StatementImportStore,
            },
            usecase::{ensure_active_staged_batch, StatementImportUsecase},
        },
        transaction::ports::{AccountDelta, IdempotencySpec, LearnedRuleUpsertSpec},
    },
    pkg::{
        constants::CACHE_PREFIX_IMPORT_LOCK,
        error::{
            payload::{AppError, AppResult},
            reason::ErrorReason,
        },
        parser::fingerprint::sha256_hex,
        security::rbac::require_writer,
    },
};

const COMMIT_LOCK_TTL_SECS: u64 = 30;
const LEARNED_RULE_DEFAULT_PRIORITY: i16 = 50;

impl<R: StatementImportStore, L: ImportLockProvider> StatementImportUsecase<R, L> {
    /// Atomically commit a `STAGED` import batch into the workspace ledger via bulk `UNNEST`.
    pub async fn commit_batch(
        &self,
        ctx: &WorkspaceAuthCtx,
        batch_id: Uuid,
        req: CommitBatchRequest,
        idempotency_key: Option<String>,
    ) -> AppResult<CommitBatchResponse> {
        // 1. Enforce workspace write RBAC (`VIEWER` cannot commit statements).
        require_writer(ctx)?;

        // 2. Acquire per-workspace distributed lock (`lock:import:{workspace_id}`).
        let lock_key = format!("{CACHE_PREFIX_IMPORT_LOCK}{}", ctx.workspace_id);
        let lock_guard = self
            .locks
            .acquire_import_lock(&lock_key, COMMIT_LOCK_TTL_SECS)
            .await?;

        let outcome = self
            .execute_commit_plan(ctx, batch_id, req, idempotency_key)
            .await;

        // 3. Always release distributed lock before returning.
        if let Err(release_err) = self.locks.release_import_lock(&lock_guard).await {
            tracing::warn!(
                correlation_id = %ctx.correlation_id,
                lock_key = %lock_key,
                error = %release_err,
                "Failed to release statement commit distributed lock cleanly"
            );
        }

        outcome
    }

    async fn execute_commit_plan(
        &self,
        ctx: &WorkspaceAuthCtx,
        batch_id: Uuid,
        req: CommitBatchRequest,
        idempotency_key: Option<String>,
    ) -> AppResult<CommitBatchResponse> {
        let now = OffsetDateTime::now_utc();

        // 4. Build optional Idempotency-Key spec and short-circuit completed identical replays
        //    before rejecting already-committed batches as `ImportBatchNotStaged`.
        let idempotency = idempotency_key
            .map(|k| k.trim().to_string())
            .filter(|k| !k.is_empty())
            .map(|key| {
                let hash_input = format!(
                    "{batch_id}|{:?}|{:?}|{:?}",
                    req.approve_auto_create_account, req.account_name, req.account_id
                );
                IdempotencySpec {
                    user_id: ctx.user_id,
                    key,
                    endpoint: format!("POST /api/v1/imports/{batch_id}/commit"),
                    request_hash: sha256_hex(hash_input.as_bytes()),
                }
            });

        if let Some(ref spec) = idempotency {
            if let Some(replayed) = self.repo.find_idempotent_commit_replay(spec).await? {
                return Ok(replayed);
            }
        }

        // 5. Load batch & verify active `STAGED` state before constructing the commit plan.
        let Some(batch) = self
            .repo
            .find_batch_by_id(ctx.workspace_id, batch_id)
            .await?
        else {
            return Err(AppError::not_found(
                ErrorReason::NotFound,
                "Batch impor mutasi tidak ditemukan pada Workspace ini",
            ));
        };
        ensure_active_staged_batch(&batch, now)?;

        // 6. Resolve target account or build Auto-Create Account specification.
        let accounts = self.repo.list_workspace_accounts(ctx.workspace_id).await?;
        let (target_account_id, auto_create_account) =
            resolve_commit_account(&batch, &req, &accounts)?;

        // 7. Load staging rows and workspace's protected `Belum Dikategorikan` bucket.
        let staging_rows = self
            .repo
            .list_staging_rows(ctx.workspace_id, batch_id)
            .await?;
        let categories = self
            .repo
            .list_workspace_categories(ctx.workspace_id)
            .await?;
        let uncategorized_id = categories
            .iter()
            .find(|c| c.is_uncategorized_bucket && c.archived_at.is_none())
            .map(|c| c.id);

        let active_account_ids: HashSet<Uuid> = accounts
            .iter()
            .filter(|a| a.deleted_at.is_none())
            .map(|a| a.id)
            .collect();

        // 8. Compile bulk `UNNEST` inserts, `MERGE_TRANSFER` upgrades, balance deltas, and learned rules.
        let plan = build_commit_plan(
            ctx,
            &batch,
            target_account_id,
            auto_create_account,
            &staging_rows,
            uncategorized_id,
            &active_account_ids,
            now,
        );

        // 9. Execute all mutations atomically in 1 PostgreSQL transaction.
        self.repo.commit_batch_atomic(plan, idempotency).await
    }
}

fn resolve_commit_account(
    batch: &ImportBatch,
    req: &CommitBatchRequest,
    accounts: &[Account],
) -> AppResult<(Uuid, Option<AutoCreateAccountSpec>)> {
    if let Some(req_acct_id) = req.account_id {
        let Some(acct) = accounts
            .iter()
            .find(|a| a.id == req_acct_id && a.deleted_at.is_none())
        else {
            return Err(AppError::not_found(
                ErrorReason::NotFound,
                "Rekening tujuan commit tidak ditemukan pada Workspace ini",
            ));
        };
        if !acct
            .institution_code
            .eq_ignore_ascii_case(&batch.institution_code)
        {
            return Err(AppError::unprocessable(
                ErrorReason::StatementAccountMismatch,
                format!(
                    "Mutasi bank {} tidak cocok dengan rekening yang dipilih ({})",
                    batch.institution_code, acct.institution_code
                ),
                None,
            ));
        }
        return Ok((acct.id, None));
    }

    if let Some(existing_id) = batch.account_id {
        if accounts
            .iter()
            .any(|a| a.id == existing_id && a.deleted_at.is_none())
        {
            return Ok((existing_id, None));
        }
    }

    let approve_auto = req.approve_auto_create_account.unwrap_or(true);
    if !approve_auto {
        return Err(AppError::unprocessable(
            ErrorReason::StatementAccountMismatch,
            "Rekening tujuan belum dipilih dan pembuatan rekening otomatis ditolak",
            None,
        ));
    }

    let custom_name = req
        .account_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .or_else(|| batch.proposed_account_name.clone())
        .unwrap_or_else(|| batch.institution_code.clone());

    let new_id = Uuid::now_v7();
    let spec = AutoCreateAccountSpec {
        id: new_id,
        institution_code: batch.institution_code.clone(),
        name: custom_name,
        account_type: AccountType::Bank,
        account_number_clean: batch.detected_account_number.clone(),
        account_holder_name: batch.detected_holder_name.clone(),
        opening_balance: batch
            .detected_opening_balance
            .unwrap_or(batch.statement_starting_balance),
        opening_balance_date: batch.period_start,
    };

    Ok((new_id, Some(spec)))
}

#[allow(clippy::too_many_arguments)]
fn build_commit_plan(
    ctx: &WorkspaceAuthCtx,
    batch: &ImportBatch,
    target_account_id: Uuid,
    auto_create_account: Option<AutoCreateAccountSpec>,
    staging_rows: &[ImportStagingRow],
    uncategorized_id: Option<Uuid>,
    active_account_ids: &HashSet<Uuid>,
    now: OffsetDateTime,
) -> CommitBatchPlan {
    let mut bulk_inserts = Vec::with_capacity(staging_rows.len());
    let mut merge_transfers = Vec::new();
    let mut skipped_rows_count: usize = 0;
    let mut deltas_map: BTreeMap<Uuid, Decimal> = BTreeMap::new();
    let mut locked_accounts: BTreeSet<Uuid> = BTreeSet::new();
    let mut learned_rules = Vec::new();
    let mut seen_rule_keys: HashSet<(String, &'static str)> = HashSet::new();

    locked_accounts.insert(target_account_id);

    for row in staging_rows {
        if row.resolution_action == StagingResolutionAction::Skip {
            skipped_rows_count += 1;
            continue;
        }

        // Case 1: `MERGE_TRANSFER` upgrades the already-committed counterpart transaction into a
        // two-legged `TRANSFER` and applies ONLY this statement leg's delta to `target_account_id`
        // so the counterpart account is never double-debited or double-credited.
        if row.resolution_action == StagingResolutionAction::MergeTransfer {
            if let (Some(existing_tx_id), Some(other_acct_id)) = (
                row.linked_existing_tx_id,
                row.proposed_destination_account_id,
            ) {
                if other_acct_id != target_account_id && active_account_ids.contains(&other_acct_id)
                {
                    let (source_account_id, destination_account_id, target_delta) =
                        match row.direction {
                            StatementDirection::Outgoing => (
                                target_account_id,
                                other_acct_id,
                                -(row.amount + row.fee_amount),
                            ),
                            StatementDirection::Incoming => {
                                (other_acct_id, target_account_id, row.amount)
                            }
                        };

                    *deltas_map.entry(target_account_id).or_insert(Decimal::ZERO) += target_delta;
                    locked_accounts.insert(other_acct_id);
                    merge_transfers.push(MergeTransferUpgradeRow {
                        existing_tx_id,
                        source_account_id,
                        destination_account_id,
                        fee_amount: row.fee_amount,
                    });
                    continue;
                }
            }
        }

        // Case 2: Standard `IMPORT` row -> compile bulk `UNNEST` transaction insert.
        let valid_dest = row
            .proposed_destination_account_id
            .filter(|&d| d != target_account_id && active_account_ids.contains(&d));

        let is_valid_transfer =
            row.proposed_tx_type == TransactionType::Transfer && valid_dest.is_some();

        let (
            tx_type,
            src_acct,
            dest_acct,
            cat_id,
            amount,
            fee_amount,
            notes,
            needs_category_review,
        ) = if is_valid_transfer {
            let other = valid_dest.unwrap_or(target_account_id);
            locked_accounts.insert(other);
            let (src, dst) = match row.direction {
                StatementDirection::Outgoing => (target_account_id, other),
                StatementDirection::Incoming => (other, target_account_id),
            };
            *deltas_map.entry(src).or_insert(Decimal::ZERO) -= row.amount + row.fee_amount;
            *deltas_map.entry(dst).or_insert(Decimal::ZERO) += row.amount;
            (
                TransactionType::Transfer,
                src,
                Some(dst),
                None,
                row.amount,
                row.fee_amount,
                row.notes.clone(),
                false,
            )
        } else {
            let safe_tx_type = if row.proposed_tx_type == TransactionType::Transfer {
                match row.direction {
                    StatementDirection::Incoming => TransactionType::Income,
                    StatementDirection::Outgoing => TransactionType::Expense,
                }
            } else {
                row.proposed_tx_type
            };

            // Respect DB invariant `CHECK (tx_type = 'TRANSFER' OR fee_amount = 0)` by folding
            // attached top-up fees into the expense amount so `cached_balance` matches bank to Rp 0.
            let (effective_amount, effective_notes) = if row.fee_amount > Decimal::ZERO {
                let fee_note =
                    format!("Termasuk biaya transaksi Rp {}", row.fee_amount.normalize());
                let combined_note = match row.notes.as_deref() {
                    Some(existing) if !existing.trim().is_empty() => {
                        format!("{existing} | {fee_note}")
                    }
                    _ => fee_note,
                };
                (row.amount + row.fee_amount, Some(combined_note))
            } else {
                (row.amount, row.notes.clone())
            };

            let signed_delta = match row.direction {
                StatementDirection::Incoming => effective_amount,
                StatementDirection::Outgoing => -effective_amount,
            };
            *deltas_map.entry(target_account_id).or_insert(Decimal::ZERO) += signed_delta;

            let (resolved_cat, needs_review) = match row.proposed_category_id {
                Some(cid) => (Some(cid), row.needs_review),
                None => (uncategorized_id, true),
            };

            (
                safe_tx_type,
                target_account_id,
                None,
                resolved_cat,
                effective_amount,
                Decimal::ZERO,
                effective_notes,
                needs_review,
            )
        };

        // Optional learned rule creation when user ticked "Simpan sebagai aturan otomatis".
        if row.save_as_rule {
            if let Some(target_cat_id) = row.proposed_category_id {
                let pattern_upper = row
                    .cleaned_description
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ")
                    .to_ascii_uppercase();
                let direction = match row.direction {
                    StatementDirection::Incoming => RuleDirection::Incoming,
                    StatementDirection::Outgoing => RuleDirection::Outgoing,
                };
                if !pattern_upper.is_empty()
                    && seen_rule_keys.insert((pattern_upper.clone(), direction.as_str()))
                {
                    learned_rules.push(LearnedRuleUpsertSpec {
                        id: Uuid::now_v7(),
                        priority: LEARNED_RULE_DEFAULT_PRIORITY,
                        match_operator: MerchantMatchOperator::Contains,
                        pattern_upper,
                        direction,
                        canonical_merchant_name: Some(row.cleaned_description.clone()),
                        target_category_id: target_cat_id,
                        created_by: ctx.user_id,
                    });
                }
            }
        }

        bulk_inserts.push(BulkImportTransactionRow {
            id: Uuid::now_v7(),
            tx_type,
            transaction_date: row.transaction_date,
            posted_date: row.posted_date,
            account_id: src_acct,
            destination_account_id: dest_acct,
            category_id: cat_id,
            amount,
            fee_amount,
            description: row.cleaned_description.chars().take(255).collect(),
            raw_bank_description: row.raw_description.clone(),
            notes,
            needs_category_review,
            is_micro_interest: row.is_micro_interest,
            dedup_fingerprint: row.dedup_fingerprint.clone(),
        });
    }

    let account_deltas: Vec<AccountDelta> = deltas_map
        .into_iter()
        .filter(|(_, delta)| !delta.is_zero())
        .map(|(account_id, delta)| AccountDelta { account_id, delta })
        .collect();

    CommitBatchPlan {
        workspace_id: ctx.workspace_id,
        committed_by: ctx.user_id,
        batch_id: batch.id,
        target_account_id,
        auto_create_account,
        lock_account_ids_sorted: locked_accounts.into_iter().collect(),
        account_deltas,
        bulk_inserts,
        merge_transfers,
        skipped_rows_count,
        learned_rules,
        reconciliation_id: Uuid::now_v7(),
        statement_date: batch.period_end,
        statement_ending_balance: batch.statement_ending_balance,
        now,
    }
}
