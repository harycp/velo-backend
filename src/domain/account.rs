//! Pure domain entities, accounting helpers, and DTOs for multi-pocket Accounts & Reconciliations.
//! Strictly uses `rust_decimal::Decimal` (never `f32`/`f64`) and `#[serde(rename_all = "camelCase")]`.

use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use time::{Date, OffsetDateTime};
use uuid::Uuid;
use validator::Validate;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum AccountType {
    Bank,
    Ewallet,
    Cash,
    CreditCard,
    Paylater,
    InvestmentCash,
}

impl AccountType {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Bank => "BANK",
            Self::Ewallet => "EWALLET",
            Self::Cash => "CASH",
            Self::CreditCard => "CREDIT_CARD",
            Self::Paylater => "PAYLATER",
            Self::InvestmentCash => "INVESTMENT_CASH",
        }
    }

    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "BANK" => Some(Self::Bank),
            "EWALLET" => Some(Self::Ewallet),
            "CASH" => Some(Self::Cash),
            "CREDIT_CARD" => Some(Self::CreditCard),
            "PAYLATER" => Some(Self::Paylater),
            "INVESTMENT_CASH" => Some(Self::InvestmentCash),
            _ => None,
        }
    }

    /// Credit cards and Paylater accounts follow liability accounting:
    /// clean start is 0, purchases push balance negative (= owed bill), repayments transfer in toward 0.
    #[must_use]
    pub const fn is_liability(self) -> bool {
        matches!(self, Self::CreditCard | Self::Paylater)
    }

    #[must_use]
    pub const fn is_liquid_cash(self) -> bool {
        !self.is_liability()
    }
}

/// Strips spaces, dashes, and formatting characters from an account number to retain digits only
/// for deterministic bank statement auto-matching (e.g. "577-673-3829" -> "5776733829").
#[must_use]
pub fn normalize_account_number(raw: &str) -> Option<String> {
    let digits: String = raw.chars().filter(char::is_ascii_digit).collect();
    if digits.is_empty() {
        None
    } else {
        Some(digits)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Account {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub institution_code: String,
    pub parent_account_id: Option<Uuid>,
    pub name: String,
    pub account_type: AccountType,
    pub account_number_clean: Option<String>,
    pub account_holder_name: Option<String>,
    #[serde(with = "rust_decimal::serde::str")]
    pub opening_balance: Decimal,
    #[serde(with = "crate::domain::common::iso_date")]
    pub opening_balance_date: Date,
    #[serde(with = "rust_decimal::serde::str")]
    pub cached_balance: Decimal,
    #[serde(default, with = "rust_decimal::serde::str_option")]
    pub credit_limit: Option<Decimal>,
    pub notes: Option<String>,
    pub is_active: bool,
    #[serde(default, with = "time::serde::rfc3339::option")]
    pub deleted_at: Option<OffsetDateTime>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    pub updated_at: OffsetDateTime,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountSummaryTotals {
    #[serde(with = "rust_decimal::serde::str")]
    pub total_liquid_cash: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_credit_liabilities: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub net_cash_position: Decimal,
    pub active_count: usize,
    pub inactive_count: usize,
}

impl AccountSummaryTotals {
    /// Computes aggregate liquid cash vs credit card / paylater liabilities from a workspace's accounts.
    #[must_use]
    pub fn from_accounts(accounts: &[Account]) -> Self {
        let mut total_liquid_cash = Decimal::ZERO;
        let mut total_credit_liabilities = Decimal::ZERO;
        let mut active_count: usize = 0;
        let mut inactive_count: usize = 0;

        for acc in accounts {
            if acc.is_active && acc.deleted_at.is_none() {
                active_count = active_count.saturating_add(1);
                if acc.account_type.is_liquid_cash() {
                    total_liquid_cash += acc.cached_balance;
                } else if acc.cached_balance < Decimal::ZERO {
                    total_credit_liabilities += -acc.cached_balance;
                }
            } else {
                inactive_count = inactive_count.saturating_add(1);
            }
        }

        Self {
            total_liquid_cash,
            total_credit_liabilities,
            net_cash_position: total_liquid_cash - total_credit_liabilities,
            active_count,
            inactive_count,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountListResponse {
    pub accounts: Vec<Account>,
    pub summary: AccountSummaryTotals,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountReconciliation {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub account_id: Uuid,
    pub reconciled_by: Uuid,
    #[serde(with = "crate::domain::common::iso_date")]
    pub statement_date: Date,
    #[serde(with = "rust_decimal::serde::str")]
    pub statement_balance: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub ledger_balance: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub discrepancy_amount: Decimal,
    pub is_matched: bool,
    pub notes: Option<String>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
}

#[derive(Debug, Clone, Deserialize, Validate)]
#[serde(rename_all = "camelCase")]
pub struct CreateAccountRequest {
    #[validate(length(min = 2, max = 32, message = "Kode institusi harus 2-32 karakter"))]
    pub institution_code: String,
    pub parent_account_id: Option<Uuid>,
    #[validate(length(
        min = 2,
        max = 100,
        message = "Nama rekening harus antara 2 sampai 100 karakter"
    ))]
    pub name: String,
    pub account_type: AccountType,
    #[validate(length(max = 50, message = "Nomor rekening maksimal 50 karakter"))]
    pub account_number: Option<String>,
    #[validate(length(max = 120, message = "Nama pemilik rekening maksimal 120 karakter"))]
    pub account_holder_name: Option<String>,
    #[serde(default, with = "rust_decimal::serde::str_option")]
    pub opening_balance: Option<Decimal>,
    #[serde(default, with = "crate::domain::common::iso_date::option")]
    pub opening_balance_date: Option<Date>,
    #[serde(default, with = "rust_decimal::serde::str_option")]
    pub credit_limit: Option<Decimal>,
    #[validate(length(max = 500, message = "Catatan maksimal 500 karakter"))]
    pub notes: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Validate)]
#[serde(rename_all = "camelCase")]
pub struct UpdateAccountRequest {
    #[validate(length(
        min = 2,
        max = 100,
        message = "Nama rekening harus antara 2 sampai 100 karakter"
    ))]
    pub name: Option<String>,
    #[validate(length(min = 2, max = 32, message = "Kode institusi harus 2-32 karakter"))]
    pub institution_code: Option<String>,
    pub parent_account_id: Option<Uuid>,
    #[validate(length(max = 50, message = "Nomor rekening maksimal 50 karakter"))]
    pub account_number: Option<String>,
    #[validate(length(max = 120, message = "Nama pemilik rekening maksimal 120 karakter"))]
    pub account_holder_name: Option<String>,
    #[serde(default, with = "rust_decimal::serde::str_option")]
    pub credit_limit: Option<Decimal>,
    #[validate(length(max = 500, message = "Catatan maksimal 500 karakter"))]
    pub notes: Option<String>,
    pub is_active: Option<bool>,
}

#[derive(Debug, Clone, Deserialize, Validate)]
#[serde(rename_all = "camelCase")]
pub struct ReconcileAccountRequest {
    #[serde(with = "crate::domain::common::iso_date")]
    pub statement_date: Date,
    #[serde(with = "rust_decimal::serde::str")]
    pub statement_balance: Decimal,
    #[validate(length(max = 500, message = "Catatan rekonsiliasi maksimal 500 karakter"))]
    pub notes: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ListAccountsQuery {
    pub include_inactive: Option<bool>,
    pub account_type: Option<AccountType>,
}
