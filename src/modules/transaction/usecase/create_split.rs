use rust_decimal::Decimal;
use uuid::Uuid;

use super::TransactionUsecase;
use crate::domain::category::CategoryKind;
use crate::domain::common::WorkspaceAuthCtx;
use crate::domain::transaction::{
    CreateSplitTransactionRequest, SplitTransactionResponse, TransactionSplit, TransactionStatus,
    TransactionType,
};
use crate::modules::transaction::ports::{
    NewSplitItemRecord, TransactionMutationData, TransactionStore,
};
use crate::pkg::error::{AppError, AppResult, ErrorReason};
use crate::pkg::security::rbac::require_writer;

impl<R: TransactionStore> TransactionUsecase<R> {
    pub async fn create_split_transaction(
        &self,
        ctx: &WorkspaceAuthCtx,
        req: CreateSplitTransactionRequest,
    ) -> AppResult<SplitTransactionResponse> {
        // 1. Enforce writer RBAC permission and allow split only on INCOME or EXPENSE
        require_writer(ctx)?;
        let expected_cat_kind = match req.tx_type {
            TransactionType::Expense => CategoryKind::Expense,
            TransactionType::Income => CategoryKind::Income,
            _ => {
                return Err(AppError::bad_request(
                    ErrorReason::ValidationError,
                    "Split transaksi hanya didukung untuk jenis EXPENSE atau INCOME",
                ));
            }
        };

        if req.amount <= Decimal::ZERO {
            return Err(AppError::bad_request(
                ErrorReason::ValidationError,
                "Nominal total transaksi harus lebih besar dari 0",
            ));
        }
        if req.splits.len() < 2 {
            return Err(AppError::bad_request(
                ErrorReason::ValidationError,
                "Transaksi split minimal harus memiliki 2 rincian kategori",
            ));
        }

        // 2. Validate every split item (amount > 0, valid category kind in workspace) and check exact sum
        let mut split_sum = Decimal::ZERO;
        let mut any_reimbursable = false;
        let mut split_records = Vec::with_capacity(req.splits.len());

        for item in req.splits {
            if item.amount <= Decimal::ZERO {
                return Err(AppError::bad_request(
                    ErrorReason::ValidationError,
                    "Setiap nominal rincian split harus lebih besar dari 0",
                ));
            }
            let cat = self
                .repo
                .find_category_kind(ctx.workspace_id, item.category_id)
                .await?
                .ok_or_else(|| {
                    AppError::not_found(
                        ErrorReason::NotFound,
                        "Salah satu kategori pada rincian split tidak ditemukan pada workspace ini",
                    )
                })?;
            if cat.kind != expected_cat_kind {
                return Err(AppError::bad_request(
                    ErrorReason::CategoryKindMismatch,
                    "Seluruh kategori pada rincian split harus sesuai dengan jenis transaksi",
                ));
            }

            let reimb = item.is_reimbursable.unwrap_or(false);
            any_reimbursable |= reimb;
            split_sum += item.amount;
            split_records.push(NewSplitItemRecord {
                id: Uuid::now_v7(),
                category_id: item.category_id,
                amount: item.amount,
                notes: Self::trim_optional(item.notes),
                is_reimbursable: reimb,
            });
        }

        if split_sum != req.amount {
            return Err(AppError::unprocessable(
                ErrorReason::SplitAmountSumMismatch,
                format!(
                    "Total rincian split ({split_sum}) tidak sama dengan nominal transaksi ({})",
                    req.amount
                ),
                None,
            ));
        }

        // 3. Build account row-lock & balance plan and atomically persist parent + splits
        let status = req.status.unwrap_or(TransactionStatus::Completed);
        let plan =
            Self::plan_single_account_create(req.tx_type, status, req.account_id, req.amount);
        let record = Self::new_manual_record(
            ctx,
            true,
            any_reimbursable,
            None,
            TransactionMutationData {
                tx_type: req.tx_type,
                status,
                transaction_date: req.transaction_date,
                posted_date: req.posted_date,
                account_id: req.account_id,
                destination_account_id: None,
                category_id: None,
                amount: req.amount,
                adjustment_direction: None,
                fee_amount: Decimal::ZERO,
                fee_category_id: None,
                description: req.description.trim().to_string(),
                notes: Self::trim_optional(req.notes),
                payment_method: Self::trim_optional(req.payment_method),
            },
        );

        let (transaction, splits) = self
            .repo
            .create_split_transaction_atomic(record, split_records, plan)
            .await?;

        Ok(SplitTransactionResponse {
            transaction,
            splits,
        })
    }

    pub async fn list_transaction_splits(
        &self,
        ctx: &WorkspaceAuthCtx,
        transaction_id: Uuid,
    ) -> AppResult<Vec<TransactionSplit>> {
        // 1. Verify parent transaction exists inside ctx.workspace_id (Anti-IDOR)
        let _parent = self.get_transaction(ctx, transaction_id).await?;
        // 2. Return ordered child split lines
        self.repo
            .list_splits_for_transaction(ctx.workspace_id, transaction_id)
            .await
    }
}
