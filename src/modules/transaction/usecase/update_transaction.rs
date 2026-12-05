use rust_decimal::Decimal;
use uuid::Uuid;

use crate::{
    domain::{
        common::WorkspaceAuthCtx,
        transaction::{Transaction, TransactionType, UpdateTransactionRequest},
    },
    modules::transaction::{
        ports::{TransactionMutationData, TransactionStore},
        usecase::{
            balance_calculator::{plan_update, BalanceSpec},
            TransactionUsecase, ValidatedLedgerFields,
        },
    },
    pkg::{
        error::{AppError, AppResult, ErrorReason},
        security::rbac::require_writer,
    },
};

impl<R: TransactionStore> TransactionUsecase<R> {
    pub async fn update_transaction(
        &self,
        ctx: &WorkspaceAuthCtx,
        transaction_id: Uuid,
        req: UpdateTransactionRequest,
    ) -> AppResult<Transaction> {
        // 1. Enforce writer permission and load current active transaction inside ctx.workspace_id
        require_writer(ctx)?;
        let existing = self
            .repo
            .find_transaction_by_id(ctx.workspace_id, transaction_id)
            .await?
            .ok_or_else(|| {
                AppError::not_found(ErrorReason::NotFound, "Transaksi tidak ditemukan")
            })?;

        // 2. Merge partial PATCH fields onto existing state, clearing fields incompatible with a new tx_type
        let new_type = req.tx_type.unwrap_or(existing.tx_type);
        let new_status = req.status.unwrap_or(existing.status);
        let new_account_id = req.account_id.unwrap_or(existing.account_id);
        let new_amount = req.amount.unwrap_or(existing.amount);

        let new_dest = if new_type == TransactionType::Transfer {
            req.destination_account_id
                .or(existing.destination_account_id)
        } else {
            req.destination_account_id
        };
        let new_fee_amount = if new_type == TransactionType::Transfer {
            req.fee_amount.unwrap_or(existing.fee_amount)
        } else {
            req.fee_amount.unwrap_or(Decimal::ZERO)
        };
        let new_fee_category_id = if new_type == TransactionType::Transfer {
            req.fee_category_id.or(existing.fee_category_id)
        } else {
            req.fee_category_id
        };
        let new_adj_dir = if new_type == TransactionType::BalanceAdjustment {
            req.adjustment_direction.or(existing.adjustment_direction)
        } else {
            req.adjustment_direction
        };
        let new_category_id = if new_type == TransactionType::Transfer {
            None
        } else {
            req.category_id.or(existing.category_id)
        };

        // 3. Validate merged transaction against strict accounting invariants
        let fields = ValidatedLedgerFields {
            tx_type: new_type,
            account_id: new_account_id,
            destination_account_id: new_dest,
            category_id: new_category_id,
            amount: new_amount,
            adjustment_direction: new_adj_dir,
            fee_amount: new_fee_amount,
            fee_category_id: new_fee_category_id,
        };
        self.validate_ledger_fields(ctx.workspace_id, &fields)
            .await?;

        // 4. Compute deadlock-free sorted lock list across ALL old & new accounts + net balance deltas
        let old_spec = BalanceSpec::from(&existing);
        let new_spec = BalanceSpec {
            tx_type: new_type,
            status: new_status,
            account_id: new_account_id,
            destination_account_id: new_dest,
            amount: new_amount,
            fee_amount: new_fee_amount,
            adjustment_direction: new_adj_dir,
        };
        let plan = plan_update(&old_spec, &new_spec);

        // 5. Persist update and apply net balance reversal + re-application atomically
        let updated = TransactionMutationData {
            tx_type: new_type,
            status: new_status,
            transaction_date: req.transaction_date.unwrap_or(existing.transaction_date),
            posted_date: req.posted_date.or(existing.posted_date),
            account_id: new_account_id,
            destination_account_id: new_dest,
            category_id: new_category_id,
            amount: new_amount,
            adjustment_direction: new_adj_dir,
            fee_amount: new_fee_amount,
            fee_category_id: new_fee_category_id,
            description: req
                .description
                .map(|d| d.trim().to_string())
                .unwrap_or(existing.description),
            notes: match req.notes {
                Some(n) => Self::trim_optional(Some(n)),
                None => existing.notes,
            },
            payment_method: match req.payment_method {
                Some(p) => Self::trim_optional(Some(p)),
                None => existing.payment_method,
            },
        };

        self.repo
            .update_transaction_atomic(ctx.workspace_id, transaction_id, updated, plan)
            .await
    }
}
