//! Pure domain entities, virtual envelope summaries, and safe projection calculators
//! for Savings Goals (`FIN-402`). Zero floating-point arithmetic; zero division-by-zero panics.

use rust_decimal::{prelude::ToPrimitive, Decimal};
use serde::{Deserialize, Serialize};
use time::{Date, OffsetDateTime};
use uuid::Uuid;
use validator::Validate;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum SavingsGoalStatus {
    Active,
    Completed,
    Archived,
}

impl SavingsGoalStatus {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Active => "ACTIVE",
            Self::Completed => "COMPLETED",
            Self::Archived => "ARCHIVED",
        }
    }

    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "ACTIVE" => Some(Self::Active),
            "COMPLETED" => Some(Self::Completed),
            "ARCHIVED" => Some(Self::Archived),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum GoalTrackingStatus {
    OnTrack,
    Behind,
    Completed,
    Archived,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SavingsGoal {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub created_by: Uuid,
    pub name: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub target_amount: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub planned_monthly_amount: Decimal,
    #[serde(default, with = "crate::domain::common::iso_date::option")]
    pub target_date: Option<Date>,
    pub priority: i16,
    pub is_emergency_fund: bool,
    pub status: SavingsGoalStatus,
    pub notes: Option<String>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    pub updated_at: OffsetDateTime,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GoalAllocationItem {
    pub id: Uuid,
    pub goal_id: Uuid,
    pub account_id: Uuid,
    pub account_name: String,
    pub institution_code: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub account_cached_balance: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub allocated_amount: Decimal,
    pub notes: Option<String>,
    #[serde(with = "time::serde::rfc3339")]
    pub updated_at: OffsetDateTime,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GoalProgressView {
    #[serde(flatten)]
    pub goal: SavingsGoal,
    #[serde(with = "rust_decimal::serde::str")]
    pub allocated_amount: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub remaining_amount: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub progress_percent: Decimal,
    #[serde(default, with = "rust_decimal::serde::str_option")]
    pub required_monthly_contribution: Option<Decimal>,
    #[serde(default, with = "crate::domain::common::iso_date::option")]
    pub estimated_completion_date: Option<Date>,
    pub months_to_completion: Option<u32>,
    pub tracking_status: GoalTrackingStatus,
    pub allocations: Vec<GoalAllocationItem>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountEnvelopeSummary {
    pub account_id: Uuid,
    pub account_name: String,
    pub institution_code: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub cached_balance: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_allocated: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub free_cash_balance: Decimal,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GoalPortfolioSummary {
    pub active_goals_count: usize,
    pub completed_goals_count: usize,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_target_amount: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_allocated_amount: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_remaining_amount: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub emergency_fund_allocated: Decimal,
    #[serde(default, with = "rust_decimal::serde::str_option")]
    pub emergency_fund_target: Option<Decimal>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GoalListResponse {
    pub goals: Vec<GoalProgressView>,
    pub summary: GoalPortfolioSummary,
    pub account_envelopes: Vec<AccountEnvelopeSummary>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ListGoalsQuery {
    pub include_archived: Option<bool>,
}

#[derive(Debug, Clone, Deserialize, Validate)]
#[serde(rename_all = "camelCase")]
pub struct CreateGoalRequest {
    #[validate(length(
        min = 2,
        max = 120,
        message = "Nama target tabungan harus antara 2 sampai 120 karakter"
    ))]
    pub name: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub target_amount: Decimal,
    #[serde(default, with = "rust_decimal::serde::str_option")]
    pub planned_monthly_amount: Option<Decimal>,
    #[serde(default, with = "crate::domain::common::iso_date::option")]
    pub target_date: Option<Date>,
    #[validate(range(min = 1, max = 5, message = "Prioritas harus antara 1 sampai 5"))]
    pub priority: Option<i16>,
    pub is_emergency_fund: Option<bool>,
    #[validate(length(max = 500, message = "Catatan target maksimal 500 karakter"))]
    pub notes: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Validate)]
#[serde(rename_all = "camelCase")]
pub struct UpdateGoalRequest {
    #[validate(length(
        min = 2,
        max = 120,
        message = "Nama target tabungan harus antara 2 sampai 120 karakter"
    ))]
    pub name: Option<String>,
    #[serde(default, with = "rust_decimal::serde::str_option")]
    pub target_amount: Option<Decimal>,
    #[serde(default, with = "rust_decimal::serde::str_option")]
    pub planned_monthly_amount: Option<Decimal>,
    #[serde(default, with = "crate::domain::common::iso_date::option")]
    pub target_date: Option<Date>,
    pub clear_target_date: Option<bool>,
    #[validate(range(min = 1, max = 5, message = "Prioritas harus antara 1 sampai 5"))]
    pub priority: Option<i16>,
    pub is_emergency_fund: Option<bool>,
    pub status: Option<SavingsGoalStatus>,
    #[validate(length(max = 500, message = "Catatan target maksimal 500 karakter"))]
    pub notes: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Validate)]
#[serde(rename_all = "camelCase")]
pub struct AllocateGoalEnvelopeRequest {
    pub account_id: Uuid,
    #[serde(with = "rust_decimal::serde::str")]
    pub allocated_amount: Decimal,
    #[validate(length(max = 300, message = "Catatan amplop virtual maksimal 300 karakter"))]
    pub notes: Option<String>,
}

/// Result of pure, division-by-zero-safe savings goal projection math.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GoalProjection {
    pub allocated_amount: Decimal,
    pub remaining_amount: Decimal,
    pub progress_percent: Decimal,
    pub required_monthly_contribution: Option<Decimal>,
    pub months_to_completion: Option<u32>,
    pub estimated_completion_date: Option<Date>,
    pub tracking_status: GoalTrackingStatus,
}

/// Computes remaining calendar months between `as_of` and `target_date` (clamped to `>= 1`).
#[must_use]
pub fn remaining_months_until(as_of: Date, target_date: Date) -> u32 {
    if target_date <= as_of {
        return 1;
    }
    let year_diff = target_date.year().saturating_sub(as_of.year());
    let month_diff = i32::from(u8::from(target_date.month())) - i32::from(u8::from(as_of.month()));
    let partial_month = i32::from(target_date.day() > as_of.day());
    let total = year_diff
        .saturating_mul(12)
        .saturating_add(month_diff)
        .saturating_add(partial_month);
    u32::try_from(total.max(1)).unwrap_or(1)
}

/// Evaluates progress percentage, required monthly saving, estimated completion date, and tracking status.
/// Strictly safe when `planned_monthly_amount == 0`, `target_amount == 0`, or target is already 100% funded.
#[must_use]
pub fn evaluate_goal_projection<F>(
    goal: &SavingsGoal,
    allocated_amount: Decimal,
    as_of: Date,
    max_projection_months: u32,
    add_months: F,
) -> GoalProjection
where
    F: Fn(Date, u32) -> Option<Date>,
{
    let hundred = Decimal::from(100);
    let remaining_amount = (goal.target_amount - allocated_amount).max(Decimal::ZERO);
    let progress_percent = if goal.target_amount > Decimal::ZERO {
        ((allocated_amount / goal.target_amount) * hundred).round_dp(2)
    } else {
        Decimal::ZERO
    };

    if goal.status == SavingsGoalStatus::Archived {
        return GoalProjection {
            allocated_amount,
            remaining_amount,
            progress_percent,
            required_monthly_contribution: None,
            months_to_completion: None,
            estimated_completion_date: None,
            tracking_status: GoalTrackingStatus::Archived,
        };
    }

    if goal.status == SavingsGoalStatus::Completed || remaining_amount <= Decimal::ZERO {
        return GoalProjection {
            allocated_amount,
            remaining_amount: Decimal::ZERO,
            progress_percent,
            required_monthly_contribution: Some(Decimal::ZERO),
            months_to_completion: Some(0),
            estimated_completion_date: Some(as_of),
            tracking_status: GoalTrackingStatus::Completed,
        };
    }

    let required_monthly_contribution = goal.target_date.map(|td| {
        let months = remaining_months_until(as_of, td);
        (remaining_amount / Decimal::from(months)).round_dp(2)
    });

    let (months_to_completion, estimated_completion_date) =
        if goal.planned_monthly_amount > Decimal::ZERO {
            let raw_months = (remaining_amount / goal.planned_monthly_amount).ceil();
            match raw_months.to_u32() {
                Some(m) if m <= max_projection_months => (Some(m), add_months(as_of, m)),
                _ => (None, None),
            }
        } else {
            (None, None)
        };

    let tracking_status = match goal.target_date {
        Some(td) => {
            if td < as_of || goal.planned_monthly_amount <= Decimal::ZERO {
                GoalTrackingStatus::Behind
            } else if estimated_completion_date.is_some_and(|est| est <= td) {
                GoalTrackingStatus::OnTrack
            } else {
                GoalTrackingStatus::Behind
            }
        }
        None => {
            if goal.planned_monthly_amount > Decimal::ZERO {
                GoalTrackingStatus::OnTrack
            } else {
                GoalTrackingStatus::Behind
            }
        }
    };

    GoalProjection {
        allocated_amount,
        remaining_amount,
        progress_percent,
        required_monthly_contribution,
        months_to_completion,
        estimated_completion_date,
        tracking_status,
    }
}
