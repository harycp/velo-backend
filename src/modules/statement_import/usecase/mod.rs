pub mod cleanup_expired;
pub mod commit_batch;
pub mod get_batch;
pub mod pairing_engine;
pub mod update_staging_rows;
pub mod upload_statement;

use std::sync::Arc;

use time::OffsetDateTime;

use crate::{
    domain::statement_import::{ImportBatch, ImportBatchStatus, ProposedAutoAccount},
    modules::statement_import::ports::{ImportLockProvider, StatementImportStore},
    pkg::{
        error::{
            payload::{AppError, AppResult},
            reason::ErrorReason,
        },
        parser::StatementParserRegistry,
    },
};

#[derive(Clone)]
pub struct StatementImportUsecase<R, L> {
    pub(crate) repo: R,
    pub(crate) locks: L,
    pub(crate) parser_registry: Arc<StatementParserRegistry>,
}

impl<R: StatementImportStore, L: ImportLockProvider> StatementImportUsecase<R, L> {
    #[must_use]
    pub fn new(repo: R, locks: L, parser_registry: Arc<StatementParserRegistry>) -> Self {
        Self {
            repo,
            locks,
            parser_registry,
        }
    }
}

/// Reconstruct the Auto-Create Account proposal from a staged batch whose `account_id` is `None`.
pub(crate) fn proposed_account_from_batch(batch: &ImportBatch) -> Option<ProposedAutoAccount> {
    if batch.account_id.is_some() || batch.status != ImportBatchStatus::Staged {
        return None;
    }
    Some(ProposedAutoAccount {
        institution_code: batch.institution_code.clone(),
        proposed_name: batch
            .proposed_account_name
            .clone()
            .unwrap_or_else(|| batch.institution_code.clone()),
        account_number_clean: batch.detected_account_number.clone(),
        holder_name: batch.detected_holder_name.clone(),
        opening_balance: batch
            .detected_opening_balance
            .unwrap_or(batch.statement_starting_balance),
        opening_balance_date: batch.period_start,
    })
}

/// Verify that an import batch is currently in `STAGED` state and has not passed its 48-hour TTL.
pub(crate) fn ensure_active_staged_batch(
    batch: &ImportBatch,
    now: OffsetDateTime,
) -> AppResult<()> {
    if batch.status != ImportBatchStatus::Staged {
        return Err(AppError::conflict(
            ErrorReason::ImportBatchNotStaged,
            format!(
                "Batch impor tidak lagi berstatus STAGED (status saat ini: {})",
                batch.status.as_str()
            ),
        ));
    }
    if batch.expires_at <= now {
        return Err(AppError::unprocessable(
            ErrorReason::ImportBatchExpired,
            "Batch impor sudah melewati batas waktu 48 jam, silakan unggah ulang mutasi",
            None,
        ));
    }
    Ok(())
}
