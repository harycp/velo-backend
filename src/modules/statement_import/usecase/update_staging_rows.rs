//! Staging Workbench Row Editing Usecase (`PATCH /api/v1/imports/{batchId}/rows`, `FIN-306`).
//! Allows users to override categories, tx types, descriptions, resolution actions (`IMPORT`/`SKIP`/
//! `MERGE_TRANSFER`), and toggle `"Simpan sebagai aturan otomatis"` (`save_as_rule`) prior to commit.

use std::collections::HashMap;

use time::OffsetDateTime;
use uuid::Uuid;

use crate::{
    domain::{
        category::CategoryKind,
        common::WorkspaceAuthCtx,
        statement_import::{
            StagingResolutionAction, UpdateStagingRowsRequest, UploadStatementResponse,
            UploadStatementSummary,
        },
        transaction::TransactionType,
    },
    modules::statement_import::{
        ports::{ImportLockProvider, StagingRowUpdateRecord, StatementImportStore},
        usecase::{
            ensure_active_staged_batch, proposed_account_from_batch, StatementImportUsecase,
        },
    },
    pkg::{
        error::{
            payload::{AppError, AppResult},
            reason::ErrorReason,
        },
        security::rbac::require_writer,
    },
};

impl<R: StatementImportStore, L: ImportLockProvider> StatementImportUsecase<R, L> {
    /// Validate and apply batch edits to staging rows inside an active `STAGED` import batch.
    pub async fn update_staging_rows(
        &self,
        ctx: &WorkspaceAuthCtx,
        batch_id: Uuid,
        req: UpdateStagingRowsRequest,
    ) -> AppResult<UploadStatementResponse> {
        // 1. Enforce workspace write RBAC (`VIEWER` blocked).
        require_writer(ctx)?;

        // 2. Load batch and ensure it is still `STAGED` and unexpired.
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
        ensure_active_staged_batch(&batch, OffsetDateTime::now_utc())?;

        // 3. Load current rows, active categories, and active accounts for strict validation.
        let existing_rows = self
            .repo
            .list_staging_rows(ctx.workspace_id, batch_id)
            .await?;
        let row_map: HashMap<Uuid, &_> = existing_rows.iter().map(|r| (r.id, r)).collect();

        let categories = self
            .repo
            .list_workspace_categories(ctx.workspace_id)
            .await?;
        let cat_map: HashMap<Uuid, CategoryKind> = categories
            .iter()
            .filter(|c| c.archived_at.is_none())
            .map(|c| (c.id, c.kind))
            .collect();

        let accounts = self.repo.list_workspace_accounts(ctx.workspace_id).await?;
        let active_account_ids: HashMap<Uuid, ()> = accounts
            .iter()
            .filter(|a| a.deleted_at.is_none())
            .map(|a| (a.id, ()))
            .collect();

        // 4. Validate each patch item and construct normalized update records.
        let mut updates = Vec::with_capacity(req.rows.len());
        for patch in req.rows {
            let Some(&current) = row_map.get(&patch.row_id) else {
                return Err(AppError::not_found(
                    ErrorReason::NotFound,
                    format!(
                        "Baris staging `{}` tidak ditemukan pada batch ini",
                        patch.row_id
                    ),
                ));
            };

            let next_tx_type = patch.proposed_tx_type.unwrap_or(current.proposed_tx_type);
            let next_action = patch.resolution_action.unwrap_or(current.resolution_action);
            let next_dest = match patch.proposed_destination_account_id {
                Some(dest_id) => {
                    if !active_account_ids.contains_key(&dest_id) {
                        return Err(AppError::not_found(
                            ErrorReason::NotFound,
                            "Rekening tujuan transfer tidak ditemukan pada Workspace ini",
                        ));
                    }
                    Some(dest_id)
                }
                None if next_tx_type == TransactionType::Transfer => {
                    current.proposed_destination_account_id
                }
                None => None,
            };

            let next_cat = if next_tx_type == TransactionType::Transfer {
                None
            } else {
                let candidate_cat = patch.proposed_category_id.or(current.proposed_category_id);
                if let Some(cat_id) = candidate_cat {
                    let Some(&cat_kind) = cat_map.get(&cat_id) else {
                        return Err(AppError::not_found(
                            ErrorReason::NotFound,
                            "Kategori yang dipilih tidak ditemukan atau sudah diarsipkan",
                        ));
                    };
                    validate_category_kind_for_tx(next_tx_type, cat_kind)?;
                }
                candidate_cat
            };

            let next_desc = patch
                .cleaned_description
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| current.cleaned_description.clone());
            let next_notes = patch.notes.or_else(|| current.notes.clone());
            let next_save_as_rule = patch.save_as_rule.unwrap_or(current.save_as_rule);

            // Selecting a category or skipping the row resolves its review flag cleanly.
            let next_needs_review = if next_action == StagingResolutionAction::Skip
                || patch.proposed_category_id.is_some()
                || next_tx_type == TransactionType::Transfer
            {
                false
            } else {
                current.needs_review
            };

            updates.push(StagingRowUpdateRecord {
                row_id: patch.row_id,
                proposed_tx_type: next_tx_type,
                proposed_category_id: next_cat,
                proposed_destination_account_id: next_dest,
                cleaned_description: next_desc,
                notes: next_notes,
                needs_review: next_needs_review,
                resolution_action: next_action,
                save_as_rule: next_save_as_rule,
            });
        }

        // 5. Persist staging row updates and return refreshed staging workbench payload.
        self.repo
            .update_staging_rows(ctx.workspace_id, batch_id, &updates)
            .await?;

        let refreshed_rows = self
            .repo
            .list_staging_rows(ctx.workspace_id, batch_id)
            .await?;
        let summary = UploadStatementSummary::from_rows(&refreshed_rows);
        let proposed_account = proposed_account_from_batch(&batch);

        Ok(UploadStatementResponse {
            batch,
            proposed_account,
            summary,
            rows: refreshed_rows,
        })
    }
}

fn validate_category_kind_for_tx(
    tx_type: TransactionType,
    cat_kind: CategoryKind,
) -> AppResult<()> {
    let valid = match tx_type {
        TransactionType::Income => cat_kind == CategoryKind::Income,
        TransactionType::Expense | TransactionType::Refund => cat_kind == CategoryKind::Expense,
        TransactionType::Transfer | TransactionType::BalanceAdjustment => true,
    };
    if !valid {
        return Err(AppError::unprocessable(
            ErrorReason::CategoryKindMismatch,
            format!(
                "Kategori bertipe {} tidak cocok untuk transaksi {}",
                cat_kind.as_str(),
                tx_type.as_str()
            ),
            None,
        ));
    }
    Ok(())
}
