//! Pure domain entities, schedule evaluators, and Shadow Subscription detectors
//! for Recurring Bills (`FIN-403`). Zero floating-point arithmetic; zero HTTP/SQL imports.

use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use time::{Date, OffsetDateTime};
use uuid::Uuid;
use validator::Validate;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum BillFrequency {
    Monthly,
    Yearly,
}

impl BillFrequency {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Monthly => "MONTHLY",
            Self::Yearly => "YEARLY",
        }
    }

    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "MONTHLY" => Some(Self::Monthly),
            "YEARLY" => Some(Self::Yearly),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum BillPaymentStatus {
    Paid,
    Overdue,
    DueSoon,
    Upcoming,
    NotDueThisMonth,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecurringBill {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub created_by: Uuid,
    pub name: String,
    pub category_id: Option<Uuid>,
    pub account_id: Option<Uuid>,
    #[serde(with = "rust_decimal::serde::str")]
    pub expected_amount: Decimal,
    pub frequency: BillFrequency,
    pub due_day: u8,
    pub due_month: Option<u8>,
    pub match_pattern: Option<String>,
    pub auto_pay: bool,
    pub is_active: bool,
    pub notes: Option<String>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    pub updated_at: OffsetDateTime,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BillMatchedPayment {
    pub transaction_id: Uuid,
    #[serde(with = "crate::domain::common::iso_date")]
    pub paid_date: Date,
    #[serde(with = "rust_decimal::serde::str")]
    pub paid_amount: Decimal,
    pub description: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BillScheduleItem {
    #[serde(flatten)]
    pub bill: RecurringBill,
    #[serde(with = "rust_decimal::serde::str")]
    pub monthly_equivalent: Decimal,
    #[serde(default, with = "crate::domain::common::iso_date::option")]
    pub due_date_in_period: Option<Date>,
    #[serde(with = "crate::domain::common::iso_date")]
    pub next_due_date: Date,
    pub days_until_due: i64,
    pub payment_status: BillPaymentStatus,
    pub matched_payment: Option<BillMatchedPayment>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BillScheduleSummary {
    pub active_bills_count: usize,
    pub due_this_month_count: usize,
    pub paid_count: usize,
    pub overdue_count: usize,
    pub due_soon_count: usize,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_monthly_equivalent: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_due_this_month: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_paid_this_month: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub remaining_due_this_month: Decimal,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BillScheduleResponse {
    pub period_month: String,
    #[serde(with = "crate::domain::common::iso_date")]
    pub as_of_date: Date,
    pub summary: BillScheduleSummary,
    pub bills: Vec<BillScheduleItem>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShadowSubscriptionCandidate {
    pub normalized_merchant: String,
    pub sample_description: String,
    pub occurrence_count: usize,
    pub distinct_months: usize,
    pub average_interval_days: u32,
    #[serde(with = "rust_decimal::serde::str")]
    pub latest_amount: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub previous_amount: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub average_amount: Decimal,
    pub price_increased: bool,
    #[serde(with = "rust_decimal::serde::str")]
    pub price_change_amount: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub price_change_percent: Decimal,
    #[serde(with = "crate::domain::common::iso_date")]
    pub last_charged_date: Date,
    pub is_tracked_bill: bool,
    pub matched_bill_id: Option<Uuid>,
    pub category_id: Option<Uuid>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShadowSubscriptionsResponse {
    #[serde(with = "crate::domain::common::iso_date")]
    pub as_of_date: Date,
    pub lookback_days: i64,
    pub shadow_count: usize,
    pub price_hike_count: usize,
    #[serde(with = "rust_decimal::serde::str")]
    pub estimated_monthly_shadow_spend: Decimal,
    pub candidates: Vec<ShadowSubscriptionCandidate>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ListBillsQuery {
    pub year: Option<i32>,
    pub month: Option<u8>,
    pub include_inactive: Option<bool>,
}

#[derive(Debug, Clone, Deserialize, Validate)]
#[serde(rename_all = "camelCase")]
pub struct CreateBillRequest {
    #[validate(length(
        min = 2,
        max = 120,
        message = "Nama tagihan rutin harus antara 2 sampai 120 karakter"
    ))]
    pub name: String,
    pub category_id: Option<Uuid>,
    pub account_id: Option<Uuid>,
    #[serde(with = "rust_decimal::serde::str")]
    pub expected_amount: Decimal,
    pub frequency: BillFrequency,
    #[validate(range(min = 1, max = 31, message = "Tanggal jatuh tempo harus 1 sampai 31"))]
    pub due_day: u8,
    #[validate(range(
        min = 1,
        max = 12,
        message = "Bulan jatuh tempo tahunan harus 1 sampai 12"
    ))]
    pub due_month: Option<u8>,
    #[validate(length(max = 120, message = "Pola pencocokan maksimal 120 karakter"))]
    pub match_pattern: Option<String>,
    pub auto_pay: Option<bool>,
    #[validate(length(max = 500, message = "Catatan tagihan maksimal 500 karakter"))]
    pub notes: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Validate)]
#[serde(rename_all = "camelCase")]
pub struct UpdateBillRequest {
    #[validate(length(
        min = 2,
        max = 120,
        message = "Nama tagihan rutin harus antara 2 sampai 120 karakter"
    ))]
    pub name: Option<String>,
    pub category_id: Option<Uuid>,
    pub account_id: Option<Uuid>,
    #[serde(default, with = "rust_decimal::serde::str_option")]
    pub expected_amount: Option<Decimal>,
    pub frequency: Option<BillFrequency>,
    #[validate(range(min = 1, max = 31, message = "Tanggal jatuh tempo harus 1 sampai 31"))]
    pub due_day: Option<u8>,
    #[validate(range(
        min = 1,
        max = 12,
        message = "Bulan jatuh tempo tahunan harus 1 sampai 12"
    ))]
    pub due_month: Option<u8>,
    #[validate(length(max = 120, message = "Pola pencocokan maksimal 120 karakter"))]
    pub match_pattern: Option<String>,
    pub auto_pay: Option<bool>,
    pub is_active: Option<bool>,
    #[validate(length(max = 500, message = "Catatan tagihan maksimal 500 karakter"))]
    pub notes: Option<String>,
}

/// Computes the exact monthly equivalent burden (`YEARLY` divides by 12 rounded to 2 dp).
#[must_use]
pub fn monthly_equivalent_amount(expected_amount: Decimal, frequency: BillFrequency) -> Decimal {
    match frequency {
        BillFrequency::Monthly => expected_amount.round_dp(2),
        BillFrequency::Yearly => (expected_amount / Decimal::from(12)).round_dp(2),
    }
}

/// Classifies a bill's payment status relative to `due_date` and `as_of` (WIB).
#[must_use]
pub fn classify_bill_status(
    due_date_in_period: Option<Date>,
    as_of: Date,
    due_soon_days: i64,
    is_paid: bool,
) -> (BillPaymentStatus, i64) {
    let Some(due_date) = due_date_in_period else {
        return (BillPaymentStatus::NotDueThisMonth, 0);
    };
    let days_until_due = (due_date - as_of).whole_days();
    if is_paid {
        return (BillPaymentStatus::Paid, days_until_due);
    }
    if days_until_due < 0 {
        (BillPaymentStatus::Overdue, days_until_due)
    } else if days_until_due <= due_soon_days {
        (BillPaymentStatus::DueSoon, days_until_due)
    } else {
        (BillPaymentStatus::Upcoming, days_until_due)
    }
}

/// Normalizes a merchant description for grouping recurring charges (strips trailing invoice digits).
#[must_use]
pub fn normalize_subscription_merchant(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c.is_whitespace() {
                c.to_ascii_uppercase()
            } else {
                ' '
            }
        })
        .collect();

    let tokens: Vec<&str> = cleaned
        .split_whitespace()
        .filter(|tok| {
            let digits = tok.bytes().filter(u8::is_ascii_digit).count();
            let is_invoice_noise = matches!(*tok, "INV" | "INVOICE" | "REF" | "TRX");
            // Drop pure numeric tokens, reference/invoice codes containing >= 4 digits, or invoice labels
            !(digits == tok.len() || digits >= 4 || is_invoice_noise)
        })
        .collect();

    tokens.join(" ")
}

/// Checks if a transaction description matches a bill's `match_pattern` (case-insensitive substring).
#[must_use]
pub fn matches_bill_pattern(
    pattern: Option<&str>,
    description: &str,
    raw_bank_description: Option<&str>,
) -> bool {
    let Some(pat) = pattern.map(str::trim).filter(|s| !s.is_empty()) else {
        return false;
    };
    let pat_upper = pat.to_ascii_uppercase();
    if description.to_ascii_uppercase().contains(&pat_upper) {
        return true;
    }
    raw_bank_description.is_some_and(|raw| raw.to_ascii_uppercase().contains(&pat_upper))
}
