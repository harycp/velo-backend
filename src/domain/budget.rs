//! Pure domain entities, Burn-Rate Pacing evaluators, and DTOs for Monthly Budgets (`FIN-401`).
//! Strictly uses `rust_decimal::Decimal` (never `f32`/`f64`) and `#[serde(rename_all = "camelCase")]`.

use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use time::{Date, OffsetDateTime};
use uuid::Uuid;
use validator::Validate;

use crate::domain::category::BudgetGroup;

/// Budget threshold health status relative to `planned_amount` and workspace `budget_warning_threshold`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum BudgetLimitStatus {
    Safe,
    Warning,
    Exceeded,
}

/// Burn-rate pacing status comparing actual spend percentage against elapsed calendar days in the month.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum BudgetPacingStatus {
    NotStarted,
    OnTrack,
    PacingTooFast,
    Completed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MonthlyBudget {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub category_id: Uuid,
    pub period_month: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub planned_amount: Decimal,
    pub notes: Option<String>,
    pub created_by: Uuid,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    pub updated_at: OffsetDateTime,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BudgetLineItem {
    pub budget_id: Uuid,
    pub category_id: Uuid,
    pub category_name: String,
    pub budget_group: Option<BudgetGroup>,
    pub icon_slug: Option<String>,
    pub color_hex: Option<String>,
    #[serde(with = "rust_decimal::serde::str")]
    pub planned_amount: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub actual_spent: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub remaining_amount: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub utilization_percent: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub daily_allowance_remaining: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub projected_month_end_spend: Decimal,
    pub limit_status: BudgetLimitStatus,
    pub pacing_status: BudgetPacingStatus,
    pub notes: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UnbudgetedExpenseItem {
    pub category_id: Option<Uuid>,
    pub category_name: String,
    pub budget_group: Option<BudgetGroup>,
    #[serde(with = "rust_decimal::serde::str")]
    pub actual_spent: Decimal,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MonthlyBudgetSummaryResponse {
    pub period_month: String,
    #[serde(with = "crate::domain::common::iso_date")]
    pub period_start: Date,
    #[serde(with = "crate::domain::common::iso_date")]
    pub period_end: Date,
    pub total_days_in_month: u32,
    pub days_elapsed: u32,
    pub remaining_days: u32,
    #[serde(with = "rust_decimal::serde::str")]
    pub expected_pacing_percent: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub budget_warning_threshold: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_planned: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_budgeted_spent: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_unbudgeted_spent: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_actual_spent: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_remaining: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub overall_utilization_percent: Decimal,
    pub overall_limit_status: BudgetLimitStatus,
    pub overall_pacing_status: BudgetPacingStatus,
    pub has_previous_month_budgets: bool,
    pub items: Vec<BudgetLineItem>,
    pub unbudgeted_expenses: Vec<UnbudgetedExpenseItem>,
}

#[derive(Debug, Clone, Deserialize, Serialize, Validate)]
#[serde(rename_all = "camelCase")]
pub struct UpsertBudgetItemInput {
    pub category_id: Uuid,
    #[serde(with = "rust_decimal::serde::str")]
    pub planned_amount: Decimal,
    #[validate(length(max = 500, message = "Catatan anggaran maksimal 500 karakter"))]
    pub notes: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Validate)]
#[serde(rename_all = "camelCase")]
pub struct UpsertMonthlyBudgetsRequest {
    #[validate(length(
        min = 1,
        max = 200,
        message = "Minimal 1 dan maksimal 200 kategori anggaran per permintaan"
    ))]
    #[validate(nested)]
    pub items: Vec<UpsertBudgetItemInput>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CopyPreviousBudgetsRequest {
    pub overwrite_existing: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CopyPreviousBudgetsResponse {
    pub source_period_month: String,
    pub target_period_month: String,
    pub copied_count: usize,
    pub skipped_existing_count: usize,
}

/// Calendar timing snapshot for evaluating monthly burn-rate pacing deterministically.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BudgetPeriodClock {
    pub total_days: u32,
    pub days_elapsed: u32,
    pub remaining_days: u32,
    pub expected_pacing_ratio: Decimal,
    pub expected_pacing_percent: Decimal,
    pub is_future: bool,
    pub is_past: bool,
}

impl BudgetPeriodClock {
    #[must_use]
    pub fn evaluate(period_start: Date, period_end: Date, as_of: Date) -> Self {
        let total_days = u32::from(period_end.day()).max(1);
        let hundred = Decimal::from(100);

        if as_of < period_start {
            return Self {
                total_days,
                days_elapsed: 0,
                remaining_days: total_days,
                expected_pacing_ratio: Decimal::ZERO,
                expected_pacing_percent: Decimal::ZERO,
                is_future: true,
                is_past: false,
            };
        }

        if as_of > period_end {
            return Self {
                total_days,
                days_elapsed: total_days,
                remaining_days: 0,
                expected_pacing_ratio: Decimal::ONE,
                expected_pacing_percent: hundred.round_dp(2),
                is_future: false,
                is_past: true,
            };
        }

        let days_elapsed = u32::from(as_of.day()).clamp(1, total_days);
        let remaining_days = total_days.saturating_sub(days_elapsed).saturating_add(1);
        let expected_pacing_ratio =
            (Decimal::from(days_elapsed) / Decimal::from(total_days)).round_dp(4);
        let expected_pacing_percent = (expected_pacing_ratio * hundred).round_dp(2);

        Self {
            total_days,
            days_elapsed,
            remaining_days,
            expected_pacing_ratio,
            expected_pacing_percent,
            is_future: false,
            is_past: false,
        }
    }
}

/// Evaluates utilization %, limit status, burn-rate pacing, daily allowance, and month-end projection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BudgetMetrics {
    pub remaining_amount: Decimal,
    pub utilization_percent: Decimal,
    pub daily_allowance_remaining: Decimal,
    pub projected_month_end_spend: Decimal,
    pub limit_status: BudgetLimitStatus,
    pub pacing_status: BudgetPacingStatus,
}

#[must_use]
pub fn evaluate_budget_metrics(
    planned_amount: Decimal,
    actual_spent: Decimal,
    warning_threshold: Decimal,
    pacing_tolerance_ratio: Decimal,
    clock: BudgetPeriodClock,
) -> BudgetMetrics {
    let hundred = Decimal::from(100);
    let remaining_amount = planned_amount - actual_spent;
    let non_neg_spent = actual_spent.max(Decimal::ZERO);

    let (utilization_ratio, limit_status) = if planned_amount <= Decimal::ZERO {
        if non_neg_spent > Decimal::ZERO {
            (Decimal::ONE, BudgetLimitStatus::Exceeded)
        } else {
            (Decimal::ZERO, BudgetLimitStatus::Safe)
        }
    } else {
        let ratio = (non_neg_spent / planned_amount).round_dp(4);
        let status = if actual_spent > planned_amount {
            BudgetLimitStatus::Exceeded
        } else if ratio >= warning_threshold {
            BudgetLimitStatus::Warning
        } else {
            BudgetLimitStatus::Safe
        };
        (ratio, status)
    };

    let utilization_percent = (utilization_ratio * hundred).round_dp(2);

    let pacing_status = if limit_status == BudgetLimitStatus::Exceeded {
        BudgetPacingStatus::PacingTooFast
    } else if clock.is_future {
        if non_neg_spent > Decimal::ZERO {
            BudgetPacingStatus::PacingTooFast
        } else {
            BudgetPacingStatus::NotStarted
        }
    } else if clock.is_past {
        BudgetPacingStatus::Completed
    } else if utilization_ratio > clock.expected_pacing_ratio + pacing_tolerance_ratio {
        BudgetPacingStatus::PacingTooFast
    } else {
        BudgetPacingStatus::OnTrack
    };

    let daily_allowance_remaining = if clock.remaining_days > 0 && remaining_amount > Decimal::ZERO
    {
        (remaining_amount / Decimal::from(clock.remaining_days)).round_dp(2)
    } else {
        Decimal::ZERO
    };

    let projected_month_end_spend = if clock.is_past {
        actual_spent.round_dp(2)
    } else if clock.days_elapsed > 0 {
        (non_neg_spent * Decimal::from(clock.total_days) / Decimal::from(clock.days_elapsed))
            .round_dp(2)
    } else {
        Decimal::ZERO
    };

    BudgetMetrics {
        remaining_amount,
        utilization_percent,
        daily_allowance_remaining,
        projected_month_end_spend,
        limit_status,
        pacing_status,
    }
}
