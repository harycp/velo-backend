//! Pure domain entities, real-time Net Worth aggregation, and MoM trend calculators (`FIN-405`).
//! Strictly uses `rust_decimal::Decimal` (never `f32`/`f64`) and `#[serde(rename_all = "camelCase")]`.

use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use time::{Date, OffsetDateTime};
use uuid::Uuid;
use validator::Validate;

use crate::domain::account::{Account, AccountSummaryTotals};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ManualAssetCategory {
    Property,
    Vehicle,
    PhysicalGold,
    BusinessEquity,
    Collectible,
    Other,
}

impl ManualAssetCategory {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Property => "PROPERTY",
            Self::Vehicle => "VEHICLE",
            Self::PhysicalGold => "PHYSICAL_GOLD",
            Self::BusinessEquity => "BUSINESS_EQUITY",
            Self::Collectible => "COLLECTIBLE",
            Self::Other => "OTHER",
        }
    }

    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "PROPERTY" => Some(Self::Property),
            "VEHICLE" => Some(Self::Vehicle),
            "PHYSICAL_GOLD" => Some(Self::PhysicalGold),
            "BUSINESS_EQUITY" => Some(Self::BusinessEquity),
            "COLLECTIBLE" => Some(Self::Collectible),
            "OTHER" => Some(Self::Other),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum LiabilityType {
    Mortgage,
    AutoLoan,
    PersonalLoan,
    StudentLoan,
    BusinessLoan,
    Other,
}

impl LiabilityType {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Mortgage => "MORTGAGE",
            Self::AutoLoan => "AUTO_LOAN",
            Self::PersonalLoan => "PERSONAL_LOAN",
            Self::StudentLoan => "STUDENT_LOAN",
            Self::BusinessLoan => "BUSINESS_LOAN",
            Self::Other => "OTHER",
        }
    }

    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "MORTGAGE" => Some(Self::Mortgage),
            "AUTO_LOAN" => Some(Self::AutoLoan),
            "PERSONAL_LOAN" => Some(Self::PersonalLoan),
            "STUDENT_LOAN" => Some(Self::StudentLoan),
            "BUSINESS_LOAN" => Some(Self::BusinessLoan),
            "OTHER" => Some(Self::Other),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ManualAsset {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub created_by: Uuid,
    pub name: String,
    pub asset_category: ManualAssetCategory,
    #[serde(with = "rust_decimal::serde::str")]
    pub estimated_value: Decimal,
    #[serde(default, with = "rust_decimal::serde::str_option")]
    pub acquisition_cost: Option<Decimal>,
    #[serde(with = "crate::domain::common::iso_date")]
    pub valuation_date: Date,
    pub notes: Option<String>,
    #[serde(default, with = "time::serde::rfc3339::option")]
    pub archived_at: Option<OffsetDateTime>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    pub updated_at: OffsetDateTime,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Liability {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub created_by: Uuid,
    pub name: String,
    pub liability_type: LiabilityType,
    pub lender_name: Option<String>,
    #[serde(with = "rust_decimal::serde::str")]
    pub original_principal: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub remaining_balance: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub monthly_installment: Decimal,
    #[serde(default, with = "rust_decimal::serde::str_option")]
    pub interest_rate_annual: Option<Decimal>,
    pub due_day: Option<u8>,
    pub remaining_tenor_months: Option<i32>,
    pub notes: Option<String>,
    pub is_active: bool,
    #[serde(default, with = "time::serde::rfc3339::option")]
    pub archived_at: Option<OffsetDateTime>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    pub updated_at: OffsetDateTime,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NetWorthSnapshot {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub snapshot_month: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_liquid_cash: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_investments: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_manual_assets: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_assets: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_credit_liabilities: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_other_liabilities: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_liabilities: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub net_worth: Decimal,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    pub updated_at: OffsetDateTime,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NetWorthBreakdown {
    #[serde(with = "rust_decimal::serde::str")]
    pub total_liquid_cash: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_investments: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_manual_assets: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_assets: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_credit_liabilities: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_other_liabilities: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_liabilities: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_monthly_installments: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub net_worth: Decimal,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NetWorthTrendPoint {
    pub snapshot_month: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_assets: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_liabilities: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub net_worth: Decimal,
    #[serde(default, with = "rust_decimal::serde::str_option")]
    pub mom_change_amount: Option<Decimal>,
    #[serde(default, with = "rust_decimal::serde::str_option")]
    pub mom_change_percent: Option<Decimal>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NetWorthSummaryResponse {
    pub current_month: String,
    pub breakdown: NetWorthBreakdown,
    #[serde(default, with = "rust_decimal::serde::str_option")]
    pub mom_change_amount: Option<Decimal>,
    #[serde(default, with = "rust_decimal::serde::str_option")]
    pub mom_change_percent: Option<Decimal>,
    pub manual_assets: Vec<ManualAsset>,
    pub liabilities: Vec<Liability>,
    pub trend: Vec<NetWorthTrendPoint>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IncludeArchivedQuery {
    pub include_archived: Option<bool>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GetNetWorthQuery {
    pub trend_months: Option<u32>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordSnapshotRequest {
    pub snapshot_month: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Validate)]
#[serde(rename_all = "camelCase")]
pub struct CreateManualAssetRequest {
    #[validate(length(
        min = 2,
        max = 120,
        message = "Nama aset manual harus antara 2 sampai 120 karakter"
    ))]
    pub name: String,
    pub asset_category: ManualAssetCategory,
    #[serde(with = "rust_decimal::serde::str")]
    pub estimated_value: Decimal,
    #[serde(default, with = "rust_decimal::serde::str_option")]
    pub acquisition_cost: Option<Decimal>,
    #[serde(default, with = "crate::domain::common::iso_date::option")]
    pub valuation_date: Option<Date>,
    #[validate(length(max = 500, message = "Catatan aset manual maksimal 500 karakter"))]
    pub notes: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Validate)]
#[serde(rename_all = "camelCase")]
pub struct UpdateManualAssetRequest {
    #[validate(length(
        min = 2,
        max = 120,
        message = "Nama aset manual harus antara 2 sampai 120 karakter"
    ))]
    pub name: Option<String>,
    pub asset_category: Option<ManualAssetCategory>,
    #[serde(default, with = "rust_decimal::serde::str_option")]
    pub estimated_value: Option<Decimal>,
    #[serde(default, with = "rust_decimal::serde::str_option")]
    pub acquisition_cost: Option<Decimal>,
    #[serde(default, with = "crate::domain::common::iso_date::option")]
    pub valuation_date: Option<Date>,
    #[validate(length(max = 500, message = "Catatan aset manual maksimal 500 karakter"))]
    pub notes: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Validate)]
#[serde(rename_all = "camelCase")]
pub struct CreateLiabilityRequest {
    #[validate(length(
        min = 2,
        max = 120,
        message = "Nama kewajiban/utang harus antara 2 sampai 120 karakter"
    ))]
    pub name: String,
    pub liability_type: LiabilityType,
    #[validate(length(max = 120, message = "Nama pemberi pinjaman maksimal 120 karakter"))]
    pub lender_name: Option<String>,
    #[serde(with = "rust_decimal::serde::str")]
    pub original_principal: Decimal,
    #[serde(default, with = "rust_decimal::serde::str_option")]
    pub remaining_balance: Option<Decimal>,
    #[serde(default, with = "rust_decimal::serde::str_option")]
    pub monthly_installment: Option<Decimal>,
    #[serde(default, with = "rust_decimal::serde::str_option")]
    pub interest_rate_annual: Option<Decimal>,
    #[validate(range(min = 1, max = 31, message = "Tanggal jatuh tempo harus 1 sampai 31"))]
    pub due_day: Option<u8>,
    #[validate(range(min = 0, max = 600, message = "Sisa tenor harus 0 sampai 600 bulan"))]
    pub remaining_tenor_months: Option<i32>,
    #[validate(length(max = 500, message = "Catatan utang maksimal 500 karakter"))]
    pub notes: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Validate)]
#[serde(rename_all = "camelCase")]
pub struct UpdateLiabilityRequest {
    #[validate(length(
        min = 2,
        max = 120,
        message = "Nama kewajiban/utang harus antara 2 sampai 120 karakter"
    ))]
    pub name: Option<String>,
    pub liability_type: Option<LiabilityType>,
    #[validate(length(max = 120, message = "Nama pemberi pinjaman maksimal 120 karakter"))]
    pub lender_name: Option<String>,
    #[serde(default, with = "rust_decimal::serde::str_option")]
    pub original_principal: Option<Decimal>,
    #[serde(default, with = "rust_decimal::serde::str_option")]
    pub remaining_balance: Option<Decimal>,
    #[serde(default, with = "rust_decimal::serde::str_option")]
    pub monthly_installment: Option<Decimal>,
    #[serde(default, with = "rust_decimal::serde::str_option")]
    pub interest_rate_annual: Option<Decimal>,
    #[validate(range(min = 1, max = 31, message = "Tanggal jatuh tempo harus 1 sampai 31"))]
    pub due_day: Option<u8>,
    #[validate(range(min = 0, max = 600, message = "Sisa tenor harus 0 sampai 600 bulan"))]
    pub remaining_tenor_months: Option<i32>,
    pub is_active: Option<bool>,
    #[validate(length(max = 500, message = "Catatan utang maksimal 500 karakter"))]
    pub notes: Option<String>,
}

/// Computes exact Real-Time Net Worth (`Liquid Cash + Investments + Manual Assets - Credit Liabilities - Other Liabilities`).
/// Negative `CREDIT_CARD`/`PAYLATER` balances automatically increase `total_credit_liabilities`
/// instead of reducing `total_liquid_cash`.
#[must_use]
pub fn compute_net_worth_breakdown(
    accounts: &[Account],
    total_investments: Decimal,
    manual_assets: &[ManualAsset],
    liabilities: &[Liability],
) -> NetWorthBreakdown {
    let acct_totals = AccountSummaryTotals::from_accounts(accounts);
    let total_liquid_cash = acct_totals.total_liquid_cash.round_dp(2);
    let total_credit_liabilities = acct_totals.total_credit_liabilities.round_dp(2);
    let total_investments = total_investments.round_dp(2);

    let total_manual_assets: Decimal = manual_assets
        .iter()
        .filter(|a| a.archived_at.is_none())
        .map(|a| a.estimated_value)
        .sum::<Decimal>()
        .round_dp(2);

    let mut total_other_liabilities = Decimal::ZERO;
    let mut total_monthly_installments = Decimal::ZERO;
    for liab in liabilities {
        if liab.is_active && liab.archived_at.is_none() {
            total_other_liabilities += liab.remaining_balance;
            total_monthly_installments += liab.monthly_installment;
        }
    }
    total_other_liabilities = total_other_liabilities.round_dp(2);
    total_monthly_installments = total_monthly_installments.round_dp(2);

    let total_assets = (total_liquid_cash + total_investments + total_manual_assets).round_dp(2);
    let total_liabilities = (total_credit_liabilities + total_other_liabilities).round_dp(2);
    let net_worth = (total_assets - total_liabilities).round_dp(2);

    NetWorthBreakdown {
        total_liquid_cash,
        total_investments,
        total_manual_assets,
        total_assets,
        total_credit_liabilities,
        total_other_liabilities,
        total_liabilities,
        total_monthly_installments,
        net_worth,
    }
}

/// Computes MoM delta (`Rp` and `%`) safely against zero prior Net Worth.
#[must_use]
pub fn compute_mom_delta(
    current_net_worth: Decimal,
    previous_net_worth: Decimal,
) -> (Decimal, Option<Decimal>) {
    let diff = (current_net_worth - previous_net_worth).round_dp(2);
    let pct = if previous_net_worth.is_zero() {
        None
    } else {
        Some(((diff / previous_net_worth.abs()) * Decimal::from(100)).round_dp(2))
    };
    (diff, pct)
}

/// Builds chronological MoM trend series from ascending monthly snapshots.
#[must_use]
pub fn build_net_worth_trend(snapshots: &[NetWorthSnapshot]) -> Vec<NetWorthTrendPoint> {
    let mut trend = Vec::with_capacity(snapshots.len());
    let mut prev_nw: Option<Decimal> = None;

    for snap in snapshots {
        let (mom_change_amount, mom_change_percent) = match prev_nw {
            Some(prev) => {
                let (amt, pct) = compute_mom_delta(snap.net_worth, prev);
                (Some(amt), pct)
            }
            None => (None, None),
        };
        prev_nw = Some(snap.net_worth);

        trend.push(NetWorthTrendPoint {
            snapshot_month: snap.snapshot_month.clone(),
            total_assets: snap.total_assets.round_dp(2),
            total_liabilities: snap.total_liabilities.round_dp(2),
            net_worth: snap.net_worth.round_dp(2),
            mom_change_amount,
            mom_change_percent,
        });
    }

    trend
}
