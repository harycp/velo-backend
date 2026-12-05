pub mod balance_calculator;
mod bulk_categorize;
mod create_split;
mod create_transaction;
mod delete_transaction;
mod link_refund;
pub mod list_transactions;
mod settle_reimbursement;
mod update_transaction;

use rust_decimal::Decimal;
use uuid::Uuid;

pub use crate::modules::transaction::ports::TransactionStore;
use crate::{
    domain::{
        category::CategoryKind,
        common::WorkspaceAuthCtx,
        transaction::{AdjustmentDirection, TransactionSource, TransactionStatus, TransactionType},
    },
    modules::transaction::{
        ports::{BalanceMutationPlan, NewTransactionRecord, TransactionMutationData},
        usecase::balance_calculator::{plan_create, BalanceSpec},
    },
    pkg::error::{AppError, AppResult, ErrorReason},
};

#[derive(Clone)]
pub struct TransactionUsecase<R: TransactionStore> {
    pub(crate) repo: R,
}

pub(crate) struct ValidatedLedgerFields {
    pub tx_type: TransactionType,
    pub account_id: Uuid,
    pub destination_account_id: Option<Uuid>,
    pub category_id: Option<Uuid>,
    pub amount: Decimal,
    pub adjustment_direction: Option<AdjustmentDirection>,
    pub fee_amount: Decimal,
    pub fee_category_id: Option<Uuid>,
}

impl<R: TransactionStore> TransactionUsecase<R> {
    #[must_use]
    pub const fn new(repo: R) -> Self {
        Self { repo }
    }

    pub(crate) fn trim_optional(raw: Option<String>) -> Option<String> {
        raw.map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
    }

    pub(crate) fn plan_single_account_create(
        tx_type: TransactionType,
        status: TransactionStatus,
        account_id: Uuid,
        amount: Decimal,
    ) -> BalanceMutationPlan {
        let spec = BalanceSpec {
            tx_type,
            status,
            account_id,
            destination_account_id: None,
            amount,
            fee_amount: Decimal::ZERO,
            adjustment_direction: None,
        };
        plan_create(&spec)
    }

    pub(crate) fn new_manual_record(
        ctx: &WorkspaceAuthCtx,
        is_split: bool,
        is_reimbursable: bool,
        refund_of_transaction_id: Option<Uuid>,
        data: TransactionMutationData,
    ) -> NewTransactionRecord {
        NewTransactionRecord {
            id: Uuid::now_v7(),
            workspace_id: ctx.workspace_id,
            created_by: ctx.user_id,
            source_type: TransactionSource::Manual,
            is_split,
            is_micro_interest: false,
            needs_category_review: false,
            is_reimbursable,
            refund_of_transaction_id,
            data,
        }
    }

    pub(crate) async fn validate_ledger_fields(
        &self,
        workspace_id: Uuid,
        fields: &ValidatedLedgerFields,
    ) -> AppResult<()> {
        if fields.amount <= Decimal::ZERO {
            return Err(AppError::bad_request(
                ErrorReason::ValidationError,
                "Nominal transaksi harus lebih besar dari 0",
            ));
        }
        if fields.fee_amount < Decimal::ZERO {
            return Err(AppError::bad_request(
                ErrorReason::ValidationError,
                "Biaya admin (feeAmount) tidak boleh negatif",
            ));
        }

        match fields.tx_type {
            TransactionType::Transfer => {
                let Some(dst_id) = fields.destination_account_id else {
                    return Err(AppError::bad_request(
                        ErrorReason::MissingTransferDestination,
                        "Transaksi TRANSFER wajib menyertakan destinationAccountId",
                    ));
                };
                if dst_id == fields.account_id {
                    return Err(AppError::bad_request(
                        ErrorReason::InvalidSelfTransferSameAccount,
                        "Rekening asal dan rekening tujuan transfer tidak boleh sama",
                    ));
                }
                if fields.adjustment_direction.is_some() {
                    return Err(AppError::bad_request(
                        ErrorReason::ValidationError,
                        "adjustmentDirection hanya berlaku untuk BALANCE_ADJUSTMENT",
                    ));
                }
                if let Some(fee_cat_id) = fields.fee_category_id {
                    let fee_cat = self
                        .repo
                        .find_category_kind(workspace_id, fee_cat_id)
                        .await?
                        .ok_or_else(|| {
                            AppError::not_found(
                                ErrorReason::NotFound,
                                "Kategori biaya transfer tidak ditemukan pada workspace ini",
                            )
                        })?;
                    if fee_cat.kind != CategoryKind::Expense {
                        return Err(AppError::bad_request(
                            ErrorReason::CategoryKindMismatch,
                            "Kategori biaya admin transfer harus bertipe EXPENSE",
                        ));
                    }
                }
            }
            TransactionType::BalanceAdjustment => {
                Self::reject_transfer_only_fields(fields)?;
                if fields.adjustment_direction.is_none() {
                    return Err(AppError::bad_request(
                        ErrorReason::ValidationError,
                        "Transaksi BALANCE_ADJUSTMENT wajib menyertakan adjustmentDirection (INFLOW/OUTFLOW)",
                    ));
                }
            }
            TransactionType::Income | TransactionType::Expense | TransactionType::Refund => {
                Self::reject_transfer_only_fields(fields)?;
                if fields.adjustment_direction.is_some() {
                    return Err(AppError::bad_request(
                        ErrorReason::ValidationError,
                        "adjustmentDirection hanya berlaku untuk BALANCE_ADJUSTMENT",
                    ));
                }
                if let Some(cat_id) = fields.category_id {
                    let cat = self
                        .repo
                        .find_category_kind(workspace_id, cat_id)
                        .await?
                        .ok_or_else(|| {
                            AppError::not_found(
                                ErrorReason::NotFound,
                                "Kategori transaksi tidak ditemukan pada workspace ini",
                            )
                        })?;
                    let expected_kind = match fields.tx_type {
                        TransactionType::Income => CategoryKind::Income,
                        TransactionType::Expense | TransactionType::Refund => CategoryKind::Expense,
                        _ => cat.kind,
                    };
                    if cat.kind != expected_kind {
                        return Err(AppError::bad_request(
                            ErrorReason::CategoryKindMismatch,
                            "Jenis kategori tidak sesuai dengan jenis transaksi",
                        ));
                    }
                }
            }
        }

        Ok(())
    }

    fn reject_transfer_only_fields(fields: &ValidatedLedgerFields) -> AppResult<()> {
        if fields.destination_account_id.is_some() {
            return Err(AppError::bad_request(
                ErrorReason::UnexpectedTransferDestination,
                "destinationAccountId hanya diperbolehkan untuk transaksi TRANSFER",
            ));
        }
        if !fields.fee_amount.is_zero() || fields.fee_category_id.is_some() {
            return Err(AppError::bad_request(
                ErrorReason::ValidationError,
                "feeAmount dan feeCategoryId hanya berlaku untuk transaksi TRANSFER",
            ));
        }
        Ok(())
    }
}
