//! Statement Upload & Smart Reconciliation Staging Usecase (`FIN-305`).
//!
//! Zero-Retention Guarantee:
//! - Raw PDF/CSV bytes and optional `pdf_password: SecretString` are consumed strictly in RAM inside
//!   Step 2 and immediately dropped before touching Redis locks or PostgreSQL.
//! - Not a single byte of the uploaded bank statement is ever written to disk, Cloudinary, or DB.

use std::collections::HashSet;

use secrecy::SecretString;
use time::{Duration, OffsetDateTime};
use uuid::Uuid;

use crate::{
    domain::{
        account::Account,
        common::WorkspaceAuthCtx,
        statement_import::{
            ImportBatch, ImportBatchStatus, ProposedAutoAccount, UploadStatementResponse,
            UploadStatementSummary, VerifiedStatement,
        },
    },
    modules::statement_import::{
        ports::{ImportLockProvider, StatementImportStore},
        usecase::{
            pairing_engine::{build_staging_rows, PairingContext},
            StatementImportUsecase,
        },
    },
    pkg::{
        constants::{CACHE_PREFIX_IMPORT_LOCK, IMPORT_BATCH_TTL_HOURS},
        error::{
            payload::{AppError, AppResult},
            reason::ErrorReason,
        },
        security::rbac::require_writer,
    },
};

const IMPORT_LOCK_TTL_SECS: u64 = 30;
const PAIRING_DATE_BUFFER_DAYS: i64 = 3;

/// In-memory upload payload passed from the thin HTTP multipart handler (`FIN-306`) or tests.
pub struct UploadStatementInput {
    pub raw_bytes: Vec<u8>,
    pub filename: String,
    pub pdf_password: Option<SecretString>,
    pub explicit_account_id: Option<Uuid>,
}

impl<R: StatementImportStore, L: ImportLockProvider> StatementImportUsecase<R, L> {
    /// Execute Zero-Retention statement parsing, deduplication, account matching / auto-account
    /// proposal, 3-layer smart pairing, and staging batch persistence.
    pub async fn upload_statement(
        &self,
        ctx: &WorkspaceAuthCtx,
        input: UploadStatementInput,
    ) -> AppResult<UploadStatementResponse> {
        // 1. Enforce workspace write RBAC (`VIEWER` is forbidden from uploading statements).
        require_writer(ctx)?;

        // 2. Run Zero-Retention PDF/CSV extraction, decryption, parser dispatch, and Mathematical
        //    Checksum Gate strictly in RAM, then drop raw bytes & password immediately.
        let UploadStatementInput {
            raw_bytes,
            filename,
            pdf_password,
            explicit_account_id,
        } = input;
        let verified =
            self.parser_registry
                .parse_and_verify(&raw_bytes, &filename, pdf_password)?;
        drop(raw_bytes);

        // 3. Acquire per-workspace distributed lock (`lock:import:{workspace_id}`, Fail-Close).
        let lock_key = format!("{CACHE_PREFIX_IMPORT_LOCK}{}", ctx.workspace_id);
        let lock_guard = self
            .locks
            .acquire_import_lock(&lock_key, IMPORT_LOCK_TTL_SECS)
            .await?;

        let result = self
            .stage_verified_statement(ctx, &filename, explicit_account_id, verified)
            .await;

        // 4. Always release distributed lock regardless of outcome so retries never stall.
        if let Err(release_err) = self.locks.release_import_lock(&lock_guard).await {
            tracing::warn!(
                correlation_id = %ctx.correlation_id,
                lock_key = %lock_key,
                error = %release_err,
                "Failed to release statement import distributed lock cleanly"
            );
        }

        result
    }

    async fn stage_verified_statement(
        &self,
        ctx: &WorkspaceAuthCtx,
        filename: &str,
        explicit_account_id: Option<Uuid>,
        verified: VerifiedStatement,
    ) -> AppResult<UploadStatementResponse> {
        let stmt = &verified.statement;

        // 5. Reject duplicate uploads by file SHA-256 or bank statement serial number (`S/N`).
        if self
            .repo
            .exists_active_batch_by_sha256(ctx.workspace_id, &verified.file_sha256)
            .await?
        {
            return Err(AppError::conflict(
                ErrorReason::StatementAlreadyImported,
                "File mutasi ini sudah pernah diunggah atau masih berada di meja staging",
            ));
        }

        if let Some(serial) = stmt.serial_number.as_deref() {
            if self
                .repo
                .exists_active_batch_by_serial(ctx.workspace_id, &stmt.institution_code, serial)
                .await?
            {
                return Err(AppError::conflict(
                    ErrorReason::StatementAlreadyImported,
                    format!("Mutasi dengan nomor seri `{serial}` sudah pernah diimpor"),
                ));
            }
        }

        // 6. Match statement account number against workspace accounts or propose Auto-Create Account.
        let accounts = self.repo.list_workspace_accounts(ctx.workspace_id).await?;
        let (matched_account_id, proposed_account) =
            resolve_target_account(explicit_account_id, &accounts, stmt)?;

        // 7. Load reconciliation context (institutions, settings, categories, rules, dedup, candidates).
        let institutions = self.repo.list_institutions().await?;
        let settings = self.repo.get_workspace_settings(ctx.workspace_id).await?;
        let categories = self
            .repo
            .list_workspace_categories(ctx.workspace_id)
            .await?;
        let workspace_rules = self.repo.list_workspace_rules(ctx.workspace_id).await?;
        let global_rules = self.repo.list_global_merchant_rules().await?;

        let existing_fingerprints = if let Some(account_id) = matched_account_id {
            let fps: Vec<String> = verified
                .rows
                .iter()
                .map(|r| r.dedup_fingerprint.clone())
                .collect();
            self.repo
                .find_existing_fingerprints(ctx.workspace_id, account_id, &fps)
                .await?
        } else {
            HashSet::new()
        };

        let date_from = stmt.period_start - Duration::days(PAIRING_DATE_BUFFER_DAYS);
        let date_to = stmt.period_end + Duration::days(PAIRING_DATE_BUFFER_DAYS);
        let pairing_candidates = self
            .repo
            .find_pairing_candidates(ctx.workspace_id, date_from, date_to)
            .await?;

        // 8. Run 3-Layer Smart Pairing & Adaptive Routing Engine in memory.
        let now = OffsetDateTime::now_utc();
        let batch_id = Uuid::now_v7();
        let staging_rows = build_staging_rows(&PairingContext {
            workspace_id: ctx.workspace_id,
            batch_id,
            target_account_id: matched_account_id,
            statement: &verified,
            workspace_accounts: &accounts,
            institutions: &institutions,
            settings: &settings,
            categories: &categories,
            workspace_rules: &workspace_rules,
            global_rules: &global_rules,
            existing_fingerprints: &existing_fingerprints,
            pairing_candidates: &pairing_candidates,
            now,
        });

        let summary = UploadStatementSummary::from_rows(&staging_rows);
        let total_rows = i32::try_from(staging_rows.len()).unwrap_or(i32::MAX);

        // 9. Persist staged batch metadata & staging rows (48-hour auto-cleanup TTL, 0 PDF bytes).
        let batch = ImportBatch {
            id: batch_id,
            workspace_id: ctx.workspace_id,
            uploaded_by: ctx.user_id,
            account_id: matched_account_id,
            proposed_account_name: proposed_account.as_ref().map(|p| p.proposed_name.clone()),
            detected_account_number: stmt.account_number.clone(),
            detected_holder_name: stmt.holder_name.clone(),
            detected_opening_balance: proposed_account.as_ref().map(|p| p.opening_balance),
            institution_code: stmt.institution_code.clone(),
            file_format: stmt.file_format,
            original_filename: filename.trim().chars().take(255).collect(),
            file_sha256: verified.file_sha256,
            statement_serial_number: stmt.serial_number.clone(),
            period_start: stmt.period_start,
            period_end: stmt.period_end,
            statement_starting_balance: stmt.starting_balance,
            statement_total_incoming: stmt.total_incoming,
            statement_total_outgoing: stmt.total_outgoing,
            statement_ending_balance: stmt.ending_balance,
            total_rows,
            status: ImportBatchStatus::Staged,
            expires_at: now + Duration::hours(IMPORT_BATCH_TTL_HOURS),
            committed_at: None,
            created_at: now,
            updated_at: now,
        };

        self.repo.save_staged_batch(&batch, &staging_rows).await?;

        Ok(UploadStatementResponse {
            batch,
            proposed_account,
            summary,
            rows: staging_rows,
        })
    }
}

fn resolve_target_account(
    explicit_account_id: Option<Uuid>,
    accounts: &[Account],
    stmt: &crate::domain::statement_import::ParsedStatement,
) -> AppResult<(Option<Uuid>, Option<ProposedAutoAccount>)> {
    if let Some(req_id) = explicit_account_id {
        let Some(acct) = accounts
            .iter()
            .find(|a| a.id == req_id && a.deleted_at.is_none())
        else {
            return Err(AppError::not_found(
                ErrorReason::NotFound,
                "Rekening tujuan impor tidak ditemukan pada Workspace ini",
            ));
        };

        if !acct
            .institution_code
            .eq_ignore_ascii_case(&stmt.institution_code)
        {
            return Err(AppError::unprocessable(
                ErrorReason::StatementAccountMismatch,
                format!(
                    "Mutasi bank {} tidak cocok dengan rekening yang dipilih ({})",
                    stmt.institution_code, acct.institution_code
                ),
                None,
            ));
        }

        if let (Some(acct_num), Some(stmt_num)) = (
            acct.account_number_clean.as_deref(),
            stmt.account_number.as_deref(),
        ) {
            if acct_num != stmt_num {
                return Err(AppError::unprocessable(
                    ErrorReason::StatementAccountMismatch,
                    "Nomor rekening pada file mutasi tidak cocok dengan rekening yang dipilih",
                    None,
                ));
            }
        }

        return Ok((Some(acct.id), None));
    }

    // Automatic account matching by `(institution_code, account_number_clean)`.
    if let Some(stmt_num) = stmt.account_number.as_deref() {
        if let Some(matched) = accounts.iter().find(|a| {
            a.deleted_at.is_none()
                && a.institution_code
                    .eq_ignore_ascii_case(&stmt.institution_code)
                && a.account_number_clean.as_deref() == Some(stmt_num)
        }) {
            return Ok((Some(matched.id), None));
        }
    }

    // Fallback when statement omitted account number and exactly 1 active account exists for that bank.
    if stmt.account_number.is_none() {
        let same_bank: Vec<&Account> = accounts
            .iter()
            .filter(|a| {
                a.deleted_at.is_none()
                    && a.is_active
                    && a.institution_code
                        .eq_ignore_ascii_case(&stmt.institution_code)
            })
            .collect();
        if same_bank.len() == 1 {
            return Ok((Some(same_bank[0].id), None));
        }
    }

    // No matching account yet -> propose Auto-Create Account seeded with `STARTING BALANCE` from PDF.
    let suffix = stmt
        .account_number
        .as_deref()
        .map(|n| {
            let tail: String = n
                .chars()
                .rev()
                .take(4)
                .collect::<String>()
                .chars()
                .rev()
                .collect();
            format!(" ({tail})")
        })
        .unwrap_or_default();

    let proposed = ProposedAutoAccount {
        institution_code: stmt.institution_code.clone(),
        proposed_name: format!("{}{}", stmt.institution_code, suffix),
        account_number_clean: stmt.account_number.clone(),
        holder_name: stmt.holder_name.clone(),
        opening_balance: stmt.starting_balance,
        opening_balance_date: stmt.period_start,
    };

    Ok((None, Some(proposed)))
}
