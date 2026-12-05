//! Staging Workbench Read (`GET /api/v1/imports/{batchId}`) & Discard (`DELETE /api/v1/imports/{batchId}`)
//! usecases (`FIN-306`).

use uuid::Uuid;

use crate::{
    domain::{
        common::WorkspaceAuthCtx,
        statement_import::{
            DiscardBatchResponse, ImportBatchStatus, UploadStatementResponse,
            UploadStatementSummary,
        },
    },
    modules::statement_import::{
        ports::{ImportLockProvider, StatementImportStore},
        usecase::{proposed_account_from_batch, StatementImportUsecase},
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
    /// Fetch a staged/committed import batch summary and its rows (optionally filtered by `needs_review`).
    pub async fn get_batch(
        &self,
        ctx: &WorkspaceAuthCtx,
        batch_id: Uuid,
        needs_review: Option<bool>,
    ) -> AppResult<UploadStatementResponse> {
        // 1. Load workspace-scoped import batch (Anti-IDOR 404 for unknown/other workspace batches).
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

        // 2. Load all staging rows to compute authoritative header summary counts.
        let all_rows = self
            .repo
            .list_staging_rows(ctx.workspace_id, batch_id)
            .await?;
        let summary = UploadStatementSummary::from_rows(&all_rows);
        let proposed_account = proposed_account_from_batch(&batch);

        // 3. Apply optional `needsReview` filter strictly to the returned row slice.
        let rows = match needs_review {
            Some(flag) => all_rows
                .into_iter()
                .filter(|r| r.needs_review == flag)
                .collect(),
            None => all_rows,
        };

        Ok(UploadStatementResponse {
            batch,
            proposed_account,
            summary,
            rows,
        })
    }

    /// Cancel a `STAGED` import batch (`DELETE /api/v1/imports/{batchId}`), freeing its SHA-256 and
    /// serial number locks so the user can re-upload the statement if needed.
    pub async fn discard_batch(
        &self,
        ctx: &WorkspaceAuthCtx,
        batch_id: Uuid,
    ) -> AppResult<DiscardBatchResponse> {
        // 1. Enforce workspace write RBAC (`VIEWER` cannot cancel batches).
        require_writer(ctx)?;

        // 2. Verify batch exists and is still in `STAGED` state.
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

        if batch.status != ImportBatchStatus::Staged {
            return Err(AppError::conflict(
                ErrorReason::ImportBatchNotStaged,
                format!(
                    "Batch impor tidak dapat dibatalkan karena berstatus {}",
                    batch.status.as_str()
                ),
            ));
        }

        // 3. Mark batch as `DISCARDED` in repository.
        let discarded = self
            .repo
            .discard_staged_batch(ctx.workspace_id, batch_id)
            .await?;
        if !discarded {
            return Err(AppError::conflict(
                ErrorReason::ImportBatchNotStaged,
                "Batch impor sudah berubah status sebelum sempat dibatalkan",
            ));
        }

        Ok(DiscardBatchResponse {
            batch_id,
            status: ImportBatchStatus::Discarded,
        })
    }
}
