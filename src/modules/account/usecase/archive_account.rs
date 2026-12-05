use uuid::Uuid;

use crate::{
    domain::common::WorkspaceAuthCtx,
    modules::account::{ports::AccountStore, usecase::AccountUsecase},
    pkg::error::{AppError, AppResult, ErrorReason},
};

impl<R: AccountStore> AccountUsecase<R> {
    pub async fn archive_account(&self, ctx: &WorkspaceAuthCtx, account_id: Uuid) -> AppResult<()> {
        // 1. Enforce writer permission and verify account exists inside ctx.workspace_id
        Self::require_writer(ctx)?;
        let _existing = self
            .repo
            .find_account_by_id(ctx.workspace_id, account_id)
            .await?
            .ok_or_else(|| {
                AppError::not_found(ErrorReason::NotFound, "Rekening tidak ditemukan")
            })?;

        // 2. Refuse archiving a parent account that still owns active child pockets
        let child_count = self
            .repo
            .count_active_child_pockets(ctx.workspace_id, account_id)
            .await?;
        if child_count > 0 {
            return Err(AppError::conflict(
                ErrorReason::Conflict,
                "Arsipkan terlebih dahulu seluruh sub-kantong di bawah rekening induk ini",
            ));
        }

        // 3. Soft-archive account while preserving historical ledger references
        self.repo
            .archive_account(ctx.workspace_id, account_id)
            .await
    }
}
