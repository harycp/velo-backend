use uuid::Uuid;

use crate::{
    domain::{
        account::{AccountReconciliation, ReconcileAccountRequest},
        common::WorkspaceAuthCtx,
    },
    modules::account::{
        ports::{AccountStore, NewReconciliationRecord},
        usecase::AccountUsecase,
    },
    pkg::error::{AppError, AppResult, ErrorReason},
};

impl<R: AccountStore> AccountUsecase<R> {
    pub async fn reconcile_balance(
        &self,
        ctx: &WorkspaceAuthCtx,
        account_id: Uuid,
        req: ReconcileAccountRequest,
    ) -> AppResult<AccountReconciliation> {
        // 1. Enforce writer permission and load target account inside ctx.workspace_id
        Self::require_writer(ctx)?;
        let account = self
            .repo
            .find_account_by_id(ctx.workspace_id, account_id)
            .await?
            .ok_or_else(|| {
                AppError::not_found(ErrorReason::NotFound, "Rekening tidak ditemukan")
            })?;

        // 2. Compute exact Decimal discrepancy (Saldo Menurut Bank - Saldo Menurut Aplikasi)
        let ledger_balance = account.cached_balance;
        let discrepancy_amount = req.statement_balance - ledger_balance;

        // 3. Persist immutable reconciliation checkpoint in account_reconciliations
        let record = NewReconciliationRecord {
            id: Uuid::now_v7(),
            workspace_id: ctx.workspace_id,
            account_id,
            reconciled_by: ctx.user_id,
            statement_date: req.statement_date,
            statement_balance: req.statement_balance,
            ledger_balance,
            discrepancy_amount,
            notes: Self::trim_optional(req.notes),
        };
        self.repo.create_reconciliation(record).await
    }

    pub async fn list_reconciliations(
        &self,
        ctx: &WorkspaceAuthCtx,
        account_id: Uuid,
    ) -> AppResult<Vec<AccountReconciliation>> {
        // 1. Verify account exists inside ctx.workspace_id (Anti-IDOR)
        let _account = self
            .repo
            .find_account_by_id(ctx.workspace_id, account_id)
            .await?
            .ok_or_else(|| {
                AppError::not_found(ErrorReason::NotFound, "Rekening tidak ditemukan")
            })?;

        // 2. Return reconciliation history ordered newest-first
        self.repo
            .list_reconciliations(ctx.workspace_id, account_id)
            .await
    }
}
