use uuid::Uuid;

use crate::{
    domain::{common::WorkspaceAuthCtx, transaction::Transaction},
    modules::transaction::{
        ports::TransactionStore,
        usecase::{
            balance_calculator::{plan_delete, BalanceSpec},
            TransactionUsecase,
        },
    },
    pkg::{
        error::{AppError, AppResult, ErrorReason},
        security::rbac::require_writer,
    },
};

impl<R: TransactionStore> TransactionUsecase<R> {
    pub async fn get_transaction(
        &self,
        ctx: &WorkspaceAuthCtx,
        transaction_id: Uuid,
    ) -> AppResult<Transaction> {
        // 1. Fetch active transaction strictly scoped to ctx.workspace_id (Anti-IDOR)
        self.repo
            .find_transaction_by_id(ctx.workspace_id, transaction_id)
            .await?
            .ok_or_else(|| AppError::not_found(ErrorReason::NotFound, "Transaksi tidak ditemukan"))
    }

    pub async fn delete_transaction(
        &self,
        ctx: &WorkspaceAuthCtx,
        transaction_id: Uuid,
    ) -> AppResult<()> {
        // 1. Enforce writer RBAC permission and load current active transaction
        require_writer(ctx)?;
        let existing = self.get_transaction(ctx, transaction_id).await?;

        // 2. Build deadlock-free reverse balance delta plan
        let old_spec = BalanceSpec::from(&existing);
        let plan = plan_delete(&old_spec);

        // 3. Soft-delete row and reverse all account balance impacts atomically
        self.repo
            .soft_delete_transaction_atomic(ctx.workspace_id, transaction_id, plan)
            .await
    }
}
