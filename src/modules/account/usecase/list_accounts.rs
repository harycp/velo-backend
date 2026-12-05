use uuid::Uuid;

use crate::{
    domain::{
        account::{Account, AccountListResponse, AccountSummaryTotals, ListAccountsQuery},
        common::WorkspaceAuthCtx,
    },
    modules::account::{ports::AccountStore, usecase::AccountUsecase},
    pkg::error::{AppError, AppResult, ErrorReason},
};

impl<R: AccountStore> AccountUsecase<R> {
    pub async fn list_accounts(
        &self,
        ctx: &WorkspaceAuthCtx,
        query: ListAccountsQuery,
    ) -> AppResult<AccountListResponse> {
        // 1. Fetch accounts strictly scoped to ctx.workspace_id
        let include_inactive = query.include_inactive.unwrap_or(false);
        let accounts = self
            .repo
            .list_accounts(ctx.workspace_id, include_inactive, query.account_type)
            .await?;

        // 2. Compute exact Decimal aggregate summary (Liquid Cash vs Credit/Paylater Liabilities)
        let summary = AccountSummaryTotals::from_accounts(&accounts);
        Ok(AccountListResponse { accounts, summary })
    }

    pub async fn get_account(
        &self,
        ctx: &WorkspaceAuthCtx,
        account_id: Uuid,
    ) -> AppResult<Account> {
        // 1. Fetch single account strictly scoped to ctx.workspace_id (Anti-IDOR)
        self.repo
            .find_account_by_id(ctx.workspace_id, account_id)
            .await?
            .ok_or_else(|| AppError::not_found(ErrorReason::NotFound, "Rekening tidak ditemukan"))
    }
}
