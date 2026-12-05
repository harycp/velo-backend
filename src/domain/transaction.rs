//! Pure domain entities and DTOs for Core Ledger Transactions (`INCOME`, `EXPENSE`, `TRANSFER`,
//! `REFUND`, `BALANCE_ADJUSTMENT`). Strictly uses `rust_decimal::Decimal` and ISO-8601 dates.

use std::collections::BTreeMap;

use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use time::{Date, OffsetDateTime};
use uuid::Uuid;
use validator::Validate;

use crate::domain::{category::RuleDirection, common::MerchantMatchOperator};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum TransactionType {
    Income,
    Expense,
    Transfer,
    Refund,
    BalanceAdjustment,
}

impl TransactionType {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Income => "INCOME",
            Self::Expense => "EXPENSE",
            Self::Transfer => "TRANSFER",
            Self::Refund => "REFUND",
            Self::BalanceAdjustment => "BALANCE_ADJUSTMENT",
        }
    }

    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "INCOME" => Some(Self::Income),
            "EXPENSE" => Some(Self::Expense),
            "TRANSFER" => Some(Self::Transfer),
            "REFUND" => Some(Self::Refund),
            "BALANCE_ADJUSTMENT" => Some(Self::BalanceAdjustment),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum TransactionStatus {
    Completed,
    Pending,
    Voided,
}

impl TransactionStatus {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Completed => "COMPLETED",
            Self::Pending => "PENDING",
            Self::Voided => "VOIDED",
        }
    }

    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "COMPLETED" => Some(Self::Completed),
            "PENDING" => Some(Self::Pending),
            "VOIDED" => Some(Self::Voided),
            _ => None,
        }
    }

    /// Only `COMPLETED` transactions affect account `cached_balance`.
    #[must_use]
    pub const fn affects_balance(self) -> bool {
        matches!(self, Self::Completed)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum AdjustmentDirection {
    Inflow,
    Outflow,
}

impl AdjustmentDirection {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Inflow => "INFLOW",
            Self::Outflow => "OUTFLOW",
        }
    }

    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "INFLOW" => Some(Self::Inflow),
            "OUTFLOW" => Some(Self::Outflow),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum TransactionSource {
    Manual,
    StatementImport,
    RecurringBill,
    Investment,
}

impl TransactionSource {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Manual => "MANUAL",
            Self::StatementImport => "STATEMENT_IMPORT",
            Self::RecurringBill => "RECURRING_BILL",
            Self::Investment => "INVESTMENT",
        }
    }

    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "MANUAL" => Some(Self::Manual),
            "STATEMENT_IMPORT" => Some(Self::StatementImport),
            "RECURRING_BILL" => Some(Self::RecurringBill),
            "INVESTMENT" => Some(Self::Investment),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Transaction {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub created_by: Uuid,
    pub tx_type: TransactionType,
    pub status: TransactionStatus,
    #[serde(with = "crate::domain::common::iso_date")]
    pub transaction_date: Date,
    #[serde(default, with = "crate::domain::common::iso_date::option")]
    pub posted_date: Option<Date>,
    pub account_id: Uuid,
    pub destination_account_id: Option<Uuid>,
    pub category_id: Option<Uuid>,
    #[serde(with = "rust_decimal::serde::str")]
    pub amount: Decimal,
    pub adjustment_direction: Option<AdjustmentDirection>,
    #[serde(with = "rust_decimal::serde::str")]
    pub fee_amount: Decimal,
    pub fee_category_id: Option<Uuid>,
    pub description: String,
    pub raw_bank_description: Option<String>,
    pub notes: Option<String>,
    pub payment_method: Option<String>,
    pub needs_category_review: bool,
    pub is_split: bool,
    pub is_micro_interest: bool,
    pub is_reimbursable: bool,
    #[serde(with = "rust_decimal::serde::str")]
    pub reimbursed_amount: Decimal,
    pub refund_of_transaction_id: Option<Uuid>,
    pub source_type: TransactionSource,
    #[serde(default, with = "time::serde::rfc3339::option")]
    pub deleted_at: Option<OffsetDateTime>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    pub updated_at: OffsetDateTime,
}

#[derive(Debug, Clone, Serialize, Deserialize, Validate)]
#[serde(rename_all = "camelCase")]
pub struct CreateTransactionRequest {
    pub tx_type: TransactionType,
    pub status: Option<TransactionStatus>,
    #[serde(with = "crate::domain::common::iso_date")]
    pub transaction_date: Date,
    #[serde(default, with = "crate::domain::common::iso_date::option")]
    pub posted_date: Option<Date>,
    pub account_id: Uuid,
    pub destination_account_id: Option<Uuid>,
    pub category_id: Option<Uuid>,
    #[serde(with = "rust_decimal::serde::str")]
    pub amount: Decimal,
    pub adjustment_direction: Option<AdjustmentDirection>,
    #[serde(default, with = "rust_decimal::serde::str_option")]
    pub fee_amount: Option<Decimal>,
    pub fee_category_id: Option<Uuid>,
    #[validate(length(
        min = 1,
        max = 255,
        message = "Deskripsi transaksi harus antara 1 sampai 255 karakter"
    ))]
    pub description: String,
    #[validate(length(max = 1000, message = "Catatan maksimal 1000 karakter"))]
    pub notes: Option<String>,
    #[validate(length(max = 32, message = "Metode pembayaran maksimal 32 karakter"))]
    pub payment_method: Option<String>,
    pub is_reimbursable: Option<bool>,
    pub is_micro_interest: Option<bool>,
    pub needs_category_review: Option<bool>,
}

#[derive(Debug, Clone, Deserialize, Validate)]
#[serde(rename_all = "camelCase")]
pub struct UpdateTransactionRequest {
    pub tx_type: Option<TransactionType>,
    pub status: Option<TransactionStatus>,
    #[serde(default, with = "crate::domain::common::iso_date::option")]
    pub transaction_date: Option<Date>,
    #[serde(default, with = "crate::domain::common::iso_date::option")]
    pub posted_date: Option<Date>,
    pub account_id: Option<Uuid>,
    pub destination_account_id: Option<Uuid>,
    pub category_id: Option<Uuid>,
    #[serde(default, with = "rust_decimal::serde::str_option")]
    pub amount: Option<Decimal>,
    pub adjustment_direction: Option<AdjustmentDirection>,
    #[serde(default, with = "rust_decimal::serde::str_option")]
    pub fee_amount: Option<Decimal>,
    pub fee_category_id: Option<Uuid>,
    #[validate(length(
        min = 1,
        max = 255,
        message = "Deskripsi transaksi harus antara 1 sampai 255 karakter"
    ))]
    pub description: Option<String>,
    #[validate(length(max = 1000, message = "Catatan maksimal 1000 karakter"))]
    pub notes: Option<String>,
    #[validate(length(max = 32, message = "Metode pembayaran maksimal 32 karakter"))]
    pub payment_method: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TransactionSplit {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub transaction_id: Uuid,
    pub category_id: Uuid,
    #[serde(with = "rust_decimal::serde::str")]
    pub amount: Decimal,
    pub notes: Option<String>,
    pub is_reimbursable: bool,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
}

#[derive(Debug, Clone, Deserialize, Validate)]
#[serde(rename_all = "camelCase")]
pub struct CreateSplitItemRequest {
    pub category_id: Uuid,
    #[serde(with = "rust_decimal::serde::str")]
    pub amount: Decimal,
    #[validate(length(max = 500, message = "Catatan split maksimal 500 karakter"))]
    pub notes: Option<String>,
    pub is_reimbursable: Option<bool>,
}

#[derive(Debug, Clone, Deserialize, Validate)]
#[serde(rename_all = "camelCase")]
pub struct CreateSplitTransactionRequest {
    pub tx_type: TransactionType,
    pub status: Option<TransactionStatus>,
    #[serde(with = "crate::domain::common::iso_date")]
    pub transaction_date: Date,
    #[serde(default, with = "crate::domain::common::iso_date::option")]
    pub posted_date: Option<Date>,
    pub account_id: Uuid,
    #[serde(with = "rust_decimal::serde::str")]
    pub amount: Decimal,
    #[validate(length(
        min = 1,
        max = 255,
        message = "Deskripsi transaksi harus antara 1 sampai 255 karakter"
    ))]
    pub description: String,
    #[validate(length(max = 1000, message = "Catatan maksimal 1000 karakter"))]
    pub notes: Option<String>,
    #[validate(length(max = 32, message = "Metode pembayaran maksimal 32 karakter"))]
    pub payment_method: Option<String>,
    #[validate(nested)]
    pub splits: Vec<CreateSplitItemRequest>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SplitTransactionResponse {
    pub transaction: Transaction,
    pub splits: Vec<TransactionSplit>,
}

#[derive(Debug, Clone, Deserialize, Validate)]
#[serde(rename_all = "camelCase")]
pub struct CreateRefundRequest {
    #[serde(with = "crate::domain::common::iso_date")]
    pub transaction_date: Date,
    #[serde(default, with = "crate::domain::common::iso_date::option")]
    pub posted_date: Option<Date>,
    pub account_id: Uuid,
    pub category_id: Option<Uuid>,
    pub refund_of_transaction_id: Option<Uuid>,
    #[serde(with = "rust_decimal::serde::str")]
    pub amount: Decimal,
    #[validate(length(
        min = 1,
        max = 255,
        message = "Deskripsi refund harus antara 1 sampai 255 karakter"
    ))]
    pub description: String,
    #[validate(length(max = 1000, message = "Catatan maksimal 1000 karakter"))]
    pub notes: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Validate)]
#[serde(rename_all = "camelCase")]
pub struct SettleReimbursementRequest {
    #[serde(with = "crate::domain::common::iso_date")]
    pub settlement_date: Date,
    pub receiving_account_id: Uuid,
    #[serde(with = "rust_decimal::serde::str")]
    pub amount: Decimal,
    #[validate(length(max = 255, message = "Deskripsi pelunasan maksimal 255 karakter"))]
    pub description: Option<String>,
    #[validate(length(max = 1000, message = "Catatan maksimal 1000 karakter"))]
    pub notes: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReimbursementSettlementResponse {
    pub original_transaction: Transaction,
    pub settlement_transaction: Transaction,
    #[serde(with = "rust_decimal::serde::str")]
    pub remaining_receivable: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub net_personal_expense: Decimal,
}

/// Pure accounting summary demonstrating Contra-Expense (`REFUND` & reimbursement settlements)
/// reduces realized category expense without inflating monthly `INCOME`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CashflowSummary {
    pub total_income: Decimal,
    pub total_net_expense: Decimal,
    pub net_expense_by_category: BTreeMap<Uuid, Decimal>,
}

impl CashflowSummary {
    #[must_use]
    pub fn compute(
        transactions: &[Transaction],
        splits_by_tx: &BTreeMap<Uuid, Vec<TransactionSplit>>,
    ) -> Self {
        let mut total_income = Decimal::ZERO;
        let mut total_net_expense = Decimal::ZERO;
        let mut by_cat: BTreeMap<Uuid, Decimal> = BTreeMap::new();

        for tx in transactions {
            if tx.deleted_at.is_some() || !tx.status.affects_balance() {
                continue;
            }
            match tx.tx_type {
                TransactionType::Income => {
                    total_income += tx.amount;
                }
                TransactionType::Expense => {
                    total_net_expense += tx.amount;
                    if tx.is_split {
                        if let Some(splits) = splits_by_tx.get(&tx.id) {
                            for sp in splits {
                                *by_cat.entry(sp.category_id).or_insert(Decimal::ZERO) += sp.amount;
                            }
                        }
                    } else if let Some(cat_id) = tx.category_id {
                        *by_cat.entry(cat_id).or_insert(Decimal::ZERO) += tx.amount;
                    }
                }
                TransactionType::Refund => {
                    // Contra-Expense: NEVER increases total_income; subtracts from realized expense!
                    total_net_expense -= tx.amount;
                    if let Some(cat_id) = tx.category_id {
                        *by_cat.entry(cat_id).or_insert(Decimal::ZERO) -= tx.amount;
                    }
                }
                TransactionType::Transfer => {
                    if !tx.fee_amount.is_zero() {
                        total_net_expense += tx.fee_amount;
                        if let Some(fee_cat) = tx.fee_category_id {
                            *by_cat.entry(fee_cat).or_insert(Decimal::ZERO) += tx.fee_amount;
                        }
                    }
                }
                TransactionType::BalanceAdjustment => {}
            }
        }

        Self {
            total_income,
            total_net_expense,
            net_expense_by_category: by_cat,
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize, Validate)]
#[serde(rename_all = "camelCase")]
pub struct ListTransactionsQuery {
    pub year: Option<i32>,
    pub month: Option<u8>,
    #[serde(default, with = "crate::domain::common::iso_date::option")]
    pub date_from: Option<Date>,
    #[serde(default, with = "crate::domain::common::iso_date::option")]
    pub date_to: Option<Date>,
    pub account_id: Option<Uuid>,
    pub category_id: Option<Uuid>,
    pub tx_type: Option<TransactionType>,
    pub status: Option<TransactionStatus>,
    pub needs_category_review: Option<bool>,
    #[validate(length(max = 100, message = "Kata kunci pencarian maksimal 100 karakter"))]
    pub q: Option<String>,
    pub collapse_micro_interest: Option<bool>,
    #[validate(range(min = 1, max = 10_000))]
    pub page: Option<u32>,
    #[validate(range(min = 1, max = 200))]
    pub per_page: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TransactionListItem {
    #[serde(flatten)]
    pub transaction: Transaction,
    pub splits: Vec<TransactionSplit>,
    pub is_rolled_up_micro_interest: bool,
    pub rolled_up_count: u32,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub rolled_up_transaction_ids: Vec<Uuid>,
}

impl TransactionListItem {
    #[must_use]
    pub fn from_single(transaction: Transaction, splits: Vec<TransactionSplit>) -> Self {
        Self {
            transaction,
            splits,
            is_rolled_up_micro_interest: false,
            rolled_up_count: 1,
            rolled_up_transaction_ids: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Deserialize, Validate)]
#[serde(rename_all = "camelCase")]
pub struct BulkCategorizeRequest {
    pub transaction_ids: Vec<Uuid>,
    pub category_id: Uuid,
    pub create_rule: Option<bool>,
    #[validate(length(max = 200, message = "Pola aturan maksimal 200 karakter"))]
    pub rule_pattern: Option<String>,
    pub rule_operator: Option<MerchantMatchOperator>,
    pub rule_direction: Option<RuleDirection>,
    #[validate(length(max = 120, message = "Nama merchant maksimal 120 karakter"))]
    pub canonical_merchant_name: Option<String>,
    pub rule_priority: Option<i16>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BulkCategorizeResponse {
    pub updated_count: u64,
    pub created_rule_id: Option<Uuid>,
}
