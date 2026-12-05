use rust_decimal::Decimal;

use super::TransactionUsecase;
use crate::domain::category::CategoryKind;
use crate::domain::common::WorkspaceAuthCtx;
use crate::domain::transaction::{
    CreateRefundRequest, Transaction, TransactionStatus, TransactionType,
};
use crate::modules::transaction::ports::{TransactionMutationData, TransactionStore};
use crate::pkg::error::{AppError, AppResult, ErrorReason};
use crate::pkg::security::rbac::require_writer;

impl<R: TransactionStore> TransactionUsecase<R> {
    pub async fn create_refund(
        &self,
        ctx: &WorkspaceAuthCtx,
        req: CreateRefundRequest,
    ) -> AppResult<Transaction> {
        // 1. Enforce writer RBAC permission and validate positive refund amount
        require_writer(ctx)?;
        if req.amount <= Decimal::ZERO {
            return Err(AppError::bad_request(
                ErrorReason::ValidationError,
                "Nominal refund harus lebih besar dari 0",
            ));
        }

        // 2. If linked to an original expense, verify it exists, is an EXPENSE, and cumulative refunds <= original amount
        let mut resolved_category_id = req.category_id;
        if let Some(orig_id) = req.refund_of_transaction_id {
            let orig = self
                .repo
                .find_transaction_by_id(ctx.workspace_id, orig_id)
                .await?
                .ok_or_else(|| {
                    AppError::not_found(
                        ErrorReason::NotFound,
                        "Transaksi belanja asli yang akan di-refund tidak ditemukan",
                    )
                })?;

            if orig.tx_type != TransactionType::Expense {
                return Err(AppError::bad_request(
                    ErrorReason::ValidationError,
                    "Refund hanya dapat ditautkan ke transaksi bertipe EXPENSE",
                ));
            }

            let already_refunded = self
                .repo
                .sum_linked_refunds(ctx.workspace_id, orig_id)
                .await?;
            if already_refunded + req.amount > orig.amount {
                return Err(AppError::unprocessable(
                    ErrorReason::RefundExceedsOriginalExpense,
                    "Total refund melebihi nominal transaksi belanja asli",
                    None,
                ));
            }

            if resolved_category_id.is_none() {
                resolved_category_id = orig.category_id;
            }
        }

        // 3. Ensure contra-expense category (if set) belongs to ctx.workspace_id and is an EXPENSE category
        if let Some(cat_id) = resolved_category_id {
            let cat = self
                .repo
                .find_category_kind(ctx.workspace_id, cat_id)
                .await?
                .ok_or_else(|| {
                    AppError::not_found(
                        ErrorReason::NotFound,
                        "Kategori refund tidak ditemukan pada workspace ini",
                    )
                })?;
            if cat.kind != CategoryKind::Expense {
                return Err(AppError::bad_request(
                    ErrorReason::CategoryKindMismatch,
                    "Kategori Contra-Expense (REFUND) harus bertipe EXPENSE",
                ));
            }
        }

        // 4. Credit receiving account balance atomically and record Contra-Expense REFUND row
        let plan = Self::plan_single_account_create(
            TransactionType::Refund,
            TransactionStatus::Completed,
            req.account_id,
            req.amount,
        );
        let record = Self::new_manual_record(
            ctx,
            false,
            false,
            req.refund_of_transaction_id,
            TransactionMutationData {
                tx_type: TransactionType::Refund,
                status: TransactionStatus::Completed,
                transaction_date: req.transaction_date,
                posted_date: req.posted_date,
                account_id: req.account_id,
                destination_account_id: None,
                category_id: resolved_category_id,
                amount: req.amount,
                adjustment_direction: None,
                fee_amount: Decimal::ZERO,
                fee_category_id: None,
                description: req.description.trim().to_string(),
                notes: Self::trim_optional(req.notes),
                payment_method: None,
            },
        );

        self.repo
            .create_transaction_atomic(record, plan, None)
            .await
    }
}
