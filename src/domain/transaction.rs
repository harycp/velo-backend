//! Pure domain entities and DTOs for Core Ledger Transactions (`INCOME`, `EXPENSE`, `TRANSFER`,
//! `REFUND`, `BALANCE_ADJUSTMENT`). Strictly uses `rust_decimal::Decimal` and ISO-8601 dates.

use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use time::{Date, OffsetDateTime};
use uuid::Uuid;
use validator::Validate;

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
