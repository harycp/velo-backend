use rust_decimal::Decimal;
use uuid::Uuid;

use super::TransactionUsecase;
use crate::domain::common::WorkspaceAuthCtx;
use crate::domain::transaction::{
    ReimbursementSettlementResponse, SettleReimbursementRequest, TransactionStatus, TransactionType,
};
use crate::modules::transaction::ports::{TransactionMutationData, TransactionStore};
use crate::pkg::error::{AppError, AppResult, ErrorReason};
use crate::pkg::security::rbac::require_writer;

impl<R: TransactionStore> TransactionUsecase<R> {
    pub async fn settle_reimbursement(
        &self,
        ctx: &WorkspaceAuthCtx,
        original_tx_id: Uuid,
        req: SettleReimbursementRequest,
    ) -> AppResult<ReimbursementSettlementResponse> {
        // 1. Enforce writer RBAC permission and validate positive settlement amount
        require_writer(ctx)?;
        if req.amount <= Decimal::ZERO {
            return Err(AppError::bad_request(
                ErrorReason::ValidationError,
                "Nominal pelunasan talangan harus lebih besar dari 0",
            ));
        }

        // 2. Load original reimbursable expense inside ctx.workspace_id and verify eligibility
        let orig = self
            .repo
            .find_transaction_by_id(ctx.workspace_id, original_tx_id)
            .await?
            .ok_or_else(|| {
                AppError::not_found(ErrorReason::NotFound, "Transaksi talangan tidak ditemukan")
            })?;

        if orig.tx_type != TransactionType::Expense || !orig.is_reimbursable {
            return Err(AppError::bad_request(
                ErrorReason::ValidationError,
                "Hanya transaksi EXPENSE dengan penanda talangan (isReimbursable=true) yang dapat dilunasi",
            ));
        }

        // 3. Enforce cap: cumulative reimbursed_amount + settlement <= original expense amount
        if orig.reimbursed_amount + req.amount > orig.amount {
            return Err(AppError::unprocessable(
                ErrorReason::ReimbursedExceedsTransactionAmount,
                "Nominal pelunasan talangan melebihi sisa piutang transaksi asli",
                None,
            ));
        }

        // 4. Credit receiving account & record Contra-Expense REFUND settlement so monthly INCOME is not inflated
        let plan = Self::plan_single_account_create(
            TransactionType::Refund,
            TransactionStatus::Completed,
            req.receiving_account_id,
            req.amount,
        );
        let desc = Self::trim_optional(req.description)
            .unwrap_or_else(|| format!("Pelunasan Talangan: {}", orig.description));

        let settlement_record = Self::new_manual_record(
            ctx,
            false,
            false,
            Some(orig.id),
            TransactionMutationData {
                tx_type: TransactionType::Refund,
                status: TransactionStatus::Completed,
                transaction_date: req.settlement_date,
                posted_date: None,
                account_id: req.receiving_account_id,
                destination_account_id: None,
                category_id: orig.category_id,
                amount: req.amount,
                adjustment_direction: None,
                fee_amount: Decimal::ZERO,
                fee_category_id: None,
                description: desc,
                notes: Self::trim_optional(req.notes),
                payment_method: None,
            },
        );

        let (updated_orig, settlement_tx) = self
            .repo
            .settle_reimbursement_atomic(orig.id, settlement_record, req.amount, plan)
            .await?;

        let remaining_receivable = updated_orig.amount - updated_orig.reimbursed_amount;
        let net_personal_expense = updated_orig.amount - updated_orig.reimbursed_amount;

        Ok(ReimbursementSettlementResponse {
            original_transaction: updated_orig,
            settlement_transaction: settlement_tx,
            remaining_receivable,
            net_personal_expense,
        })
    }
}
