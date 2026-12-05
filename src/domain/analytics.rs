//! Pure domain DTOs, Safe-to-Spend math, and 8 Financial Health Ratios (`0–100` composite score)
//! for Executive Analytics (`FIN-501`). Zero floating-point arithmetic; 100% division-by-zero safe.

use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use time::Date;
use uuid::Uuid;

use crate::domain::{
    bill::BillScheduleItem, category::BudgetGroup, goal::GoalProgressView,
    net_worth::NetWorthTrendPoint, workspace::WorkspaceSettings,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum RatioGrade {
    Good,
    Warning,
    Poor,
    NoData,
}

impl RatioGrade {
    /// Numeric score weight (`Good = 1.0`, `Warning = 0.5`, `Poor = 0.0`, `NoData = None`).
    #[must_use]
    pub fn score_points(self) -> Option<Decimal> {
        match self {
            Self::Good => Some(Decimal::ONE),
            Self::Warning => Some(Decimal::new(50, 2)),
            Self::Poor => Some(Decimal::ZERO),
            Self::NoData => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum RatioUnit {
    Percent,
    Months,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KpiCard {
    #[serde(with = "rust_decimal::serde::str")]
    pub current_value: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub previous_value: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub delta_amount: Decimal,
    #[serde(default, with = "rust_decimal::serde::str_option")]
    pub delta_percent: Option<Decimal>,
    pub has_data: bool,
}

impl KpiCard {
    #[must_use]
    pub fn build(current: Decimal, previous: Decimal, has_data: bool) -> Self {
        let current_value = current.round_dp(2);
        let previous_value = previous.round_dp(2);
        let delta_amount = (current_value - previous_value).round_dp(2);
        let delta_percent = if previous_value.is_zero() {
            None
        } else {
            Some(((delta_amount / previous_value.abs()) * Decimal::from(100)).round_dp(2))
        };
        Self {
            current_value,
            previous_value,
            delta_amount,
            delta_percent,
            has_data,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExecutiveKpis {
    pub monthly_income: KpiCard,
    pub net_expense: KpiCard,
    pub net_cashflow: KpiCard,
    pub savings_rate_percent: KpiCard,
    pub net_worth: KpiCard,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SafeToSpendSummary {
    #[serde(with = "rust_decimal::serde::str")]
    pub total_liquid_cash: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub virtual_goal_allocated: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub remaining_unpaid_bills: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub remaining_needs_budget: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub safe_to_spend: Decimal,
    pub remaining_days_in_month: u32,
    #[serde(with = "rust_decimal::serde::str")]
    pub daily_safe_spend: Decimal,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MonthlyCashflowPoint {
    pub period_month: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub income: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub net_expense: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub net_cashflow: Decimal,
    #[serde(default, with = "rust_decimal::serde::str_option")]
    pub savings_rate_percent: Option<Decimal>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CategoryAllocationPoint {
    pub category_id: Option<Uuid>,
    pub category_name: String,
    pub budget_group: Option<BudgetGroup>,
    #[serde(with = "rust_decimal::serde::str")]
    pub actual_spent: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub share_percent: Decimal,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TopExpenseVsBudgetItem {
    pub category_id: Option<Uuid>,
    pub category_name: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub actual_spent: Decimal,
    #[serde(default, with = "rust_decimal::serde::str_option")]
    pub planned_amount: Option<Decimal>,
    #[serde(default, with = "rust_decimal::serde::str_option")]
    pub utilization_percent: Option<Decimal>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FinancialRatioItem {
    pub code: String,
    pub name: String,
    #[serde(default, with = "rust_decimal::serde::str_option")]
    pub value: Option<Decimal>,
    pub unit: RatioUnit,
    pub target_display: String,
    pub grade: RatioGrade,
    #[serde(default, with = "rust_decimal::serde::str_option")]
    pub score_points: Option<Decimal>,
    pub summary: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FinancialRatiosResponse {
    pub period_month: String,
    #[serde(default, with = "rust_decimal::serde::str_option")]
    pub composite_score: Option<Decimal>,
    pub overall_grade: RatioGrade,
    pub evaluated_ratios_count: usize,
    pub ratios: Vec<FinancialRatioItem>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExecutiveDashboardResponse {
    pub period_month: String,
    #[serde(with = "crate::domain::common::iso_date")]
    pub as_of_date: Date,
    pub kpis: ExecutiveKpis,
    pub safe_to_spend: SafeToSpendSummary,
    pub financial_health: FinancialRatiosResponse,
    pub cashflow_12m: Vec<MonthlyCashflowPoint>,
    pub net_worth_trend_12m: Vec<NetWorthTrendPoint>,
    pub category_allocation: Vec<CategoryAllocationPoint>,
    pub top_expenses_vs_budget: Vec<TopExpenseVsBudgetItem>,
    pub upcoming_bills: Vec<BillScheduleItem>,
    pub savings_goals_progress: Vec<GoalProgressView>,
    pub auto_insights: Vec<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AnalyticsPeriodQuery {
    pub period_month: Option<String>,
}

/// Pure input bundle for evaluating the 8 Sheet-10 Financial Health Ratios deterministically.
#[derive(Debug, Clone)]
pub struct FinancialRatiosInput {
    pub period_month: String,
    pub settings: WorkspaceSettings,
    pub monthly_income: Decimal,
    pub monthly_net_expense: Decimal,
    pub rolling_avg_monthly_expense: Decimal,
    pub emergency_fund_allocated: Decimal,
    pub needs_spend: Decimal,
    pub wants_spend: Decimal,
    pub debt_service_spend: Decimal,
    pub monthly_debt_installments: Decimal,
    pub total_assets: Decimal,
    pub total_liabilities: Decimal,
    pub current_net_worth: Decimal,
    pub previous_net_worth: Option<Decimal>,
    pub investment_cost_basis: Decimal,
    pub investment_total_net_return: Decimal,
}

/// Computes Safe-to-Spend & daily safe allowance (`>= 1` remaining days guaranteed).
#[must_use]
pub fn compute_safe_to_spend(
    total_liquid_cash: Decimal,
    virtual_goal_allocated: Decimal,
    remaining_unpaid_bills: Decimal,
    remaining_needs_budget: Decimal,
    remaining_days_in_month: u32,
) -> SafeToSpendSummary {
    let safe_days = remaining_days_in_month.max(1);
    let safe_to_spend = (total_liquid_cash
        - virtual_goal_allocated
        - remaining_unpaid_bills
        - remaining_needs_budget)
        .round_dp(2);
    let daily_safe_spend =
        (safe_to_spend.max(Decimal::ZERO) / Decimal::from(safe_days)).round_dp(2);

    SafeToSpendSummary {
        total_liquid_cash: total_liquid_cash.round_dp(2),
        virtual_goal_allocated: virtual_goal_allocated.round_dp(2),
        remaining_unpaid_bills: remaining_unpaid_bills.round_dp(2),
        remaining_needs_budget: remaining_needs_budget.round_dp(2),
        safe_to_spend,
        remaining_days_in_month: safe_days,
        daily_safe_spend,
    }
}

/// Evaluates all 8 Financial Ratios and their composite `0–100` score safely (`NO_DATA` on zero denominators).
#[must_use]
pub fn evaluate_financial_ratios(inp: &FinancialRatiosInput) -> FinancialRatiosResponse {
    let hundred = Decimal::from(100);
    let s = &inp.settings;

    // 1. Savings Rate
    let r1 = if inp.monthly_income <= Decimal::ZERO {
        no_data_ratio(
            "RAT_01_SAVINGS_RATE",
            "Savings Rate (Rasio Tabungan)",
            RatioUnit::Percent,
            format!(">= {}%", (s.target_savings_rate * hundred).round_dp(0)),
            "Belum ada pemasukan tercatat pada periode ini",
        )
    } else {
        let val = (((inp.monthly_income - inp.monthly_net_expense) / inp.monthly_income) * hundred)
            .round_dp(2);
        let target_pct = (s.target_savings_rate * hundred).round_dp(2);
        let warn_pct = (target_pct / Decimal::from(2)).round_dp(2);
        let grade = if val >= target_pct {
            RatioGrade::Good
        } else if val >= warn_pct {
            RatioGrade::Warning
        } else {
            RatioGrade::Poor
        };
        scored_ratio(
            "RAT_01_SAVINGS_RATE",
            "Savings Rate (Rasio Tabungan)",
            val,
            RatioUnit::Percent,
            format!(">= {}%", target_pct.normalize()),
            grade,
            format!("Porsi tabungan bulan ini {}% dari pemasukan", val),
        )
    };

    // 2. Emergency Fund Months
    let r2 = if inp.rolling_avg_monthly_expense <= Decimal::ZERO {
        no_data_ratio(
            "RAT_02_EMERGENCY_FUND",
            "Dana Darurat (Bulan Pengeluaran)",
            RatioUnit::Months,
            format!(">= {} bulan", s.target_emergency_fund_months),
            "Belum ada rata-rata pengeluaran bulanan sebagai pembanding",
        )
    } else {
        let months = (inp.emergency_fund_allocated / inp.rolling_avg_monthly_expense).round_dp(2);
        let target_m = Decimal::from(s.target_emergency_fund_months);
        let warn_m = (target_m / Decimal::from(2)).round_dp(2);
        let grade = if months >= target_m {
            RatioGrade::Good
        } else if months >= warn_m {
            RatioGrade::Warning
        } else {
            RatioGrade::Poor
        };
        scored_ratio(
            "RAT_02_EMERGENCY_FUND",
            "Dana Darurat (Bulan Pengeluaran)",
            months,
            RatioUnit::Months,
            format!(">= {} bulan", s.target_emergency_fund_months),
            grade,
            format!("Dana darurat menopang {} bulan biaya hidup", months),
        )
    };

    // 3. Debt Service Ratio (DSR)
    let effective_debt_service = inp
        .debt_service_spend
        .max(inp.monthly_debt_installments)
        .max(Decimal::ZERO);
    let r3 = if inp.monthly_income <= Decimal::ZERO {
        no_data_ratio(
            "RAT_03_DSR",
            "Debt Service Ratio (Cicilan / Pemasukan)",
            RatioUnit::Percent,
            format!("<= {}%", (s.max_dsr_ratio * hundred).round_dp(0)),
            "Belum ada pemasukan untuk menghitung beban cicilan",
        )
    } else {
        let val = ((effective_debt_service / inp.monthly_income) * hundred).round_dp(2);
        let max_pct = (s.max_dsr_ratio * hundred).round_dp(2);
        let warn_pct = max_pct + Decimal::from(10);
        let grade = if val <= max_pct {
            RatioGrade::Good
        } else if val <= warn_pct {
            RatioGrade::Warning
        } else {
            RatioGrade::Poor
        };
        scored_ratio(
            "RAT_03_DSR",
            "Debt Service Ratio (Cicilan / Pemasukan)",
            val,
            RatioUnit::Percent,
            format!("<= {}%", max_pct.normalize()),
            grade,
            format!("Beban cicilan menyerap {}% pemasukan bulanan", val),
        )
    };

    // 4. Needs Share (+ Debt Service)
    let r4 = if inp.monthly_income <= Decimal::ZERO {
        no_data_ratio(
            "RAT_04_NEEDS_SHARE",
            "Porsi Kebutuhan Pokok (+ Cicilan)",
            RatioUnit::Percent,
            format!("<= {}%", (s.max_needs_ratio * hundred).round_dp(0)),
            "Belum ada pemasukan pada periode ini",
        )
    } else {
        let needs_total = (inp.needs_spend + inp.debt_service_spend).max(Decimal::ZERO);
        let val = ((needs_total / inp.monthly_income) * hundred).round_dp(2);
        let max_pct = (s.max_needs_ratio * hundred).round_dp(2);
        let grade = if val <= max_pct {
            RatioGrade::Good
        } else if val <= max_pct + Decimal::from(15) {
            RatioGrade::Warning
        } else {
            RatioGrade::Poor
        };
        scored_ratio(
            "RAT_04_NEEDS_SHARE",
            "Porsi Kebutuhan Pokok (+ Cicilan)",
            val,
            RatioUnit::Percent,
            format!("<= {}%", max_pct.normalize()),
            grade,
            format!("Kebutuhan pokok & kewajiban mencapai {}% pemasukan", val),
        )
    };

    // 5. Wants Share
    let r5 = if inp.monthly_income <= Decimal::ZERO {
        no_data_ratio(
            "RAT_05_WANTS_SHARE",
            "Porsi Keinginan & Gaya Hidup",
            RatioUnit::Percent,
            format!("<= {}%", (s.max_wants_ratio * hundred).round_dp(0)),
            "Belum ada pemasukan pada periode ini",
        )
    } else {
        let val = ((inp.wants_spend.max(Decimal::ZERO) / inp.monthly_income) * hundred).round_dp(2);
        let max_pct = (s.max_wants_ratio * hundred).round_dp(2);
        let grade = if val <= max_pct {
            RatioGrade::Good
        } else if val <= max_pct + Decimal::from(10) {
            RatioGrade::Warning
        } else {
            RatioGrade::Poor
        };
        scored_ratio(
            "RAT_05_WANTS_SHARE",
            "Porsi Keinginan & Gaya Hidup",
            val,
            RatioUnit::Percent,
            format!("<= {}%", max_pct.normalize()),
            grade,
            format!("Belanja gaya hidup menyerap {}% pemasukan", val),
        )
    };

    // 6. Debt-to-Asset Ratio
    let max_dta_pct = (s.max_debt_to_asset_ratio * hundred).round_dp(2);
    let r6 = if inp.total_assets <= Decimal::ZERO {
        if inp.total_liabilities > Decimal::ZERO {
            scored_ratio(
                "RAT_06_DEBT_TO_ASSET",
                "Rasio Total Utang terhadap Aset",
                hundred,
                RatioUnit::Percent,
                format!("<= {}%", max_dta_pct.normalize()),
                RatioGrade::Poor,
                "Memiliki kewajiban utang tanpa aset tercatat".to_string(),
            )
        } else {
            no_data_ratio(
                "RAT_06_DEBT_TO_ASSET",
                "Rasio Total Utang terhadap Aset",
                RatioUnit::Percent,
                format!("<= {}%", max_dta_pct.normalize()),
                "Belum ada aset maupun utang tercatat",
            )
        }
    } else {
        let val = ((inp.total_liabilities / inp.total_assets) * hundred).round_dp(2);
        let grade = if val <= max_dta_pct {
            RatioGrade::Good
        } else if val <= max_dta_pct + Decimal::from(20) {
            RatioGrade::Warning
        } else {
            RatioGrade::Poor
        };
        scored_ratio(
            "RAT_06_DEBT_TO_ASSET",
            "Rasio Total Utang terhadap Aset",
            val,
            RatioUnit::Percent,
            format!("<= {}%", max_dta_pct.normalize()),
            grade,
            format!("Total utang setara {}% dari seluruh aset", val),
        )
    };

    // 7. Net Worth Growth MoM
    let r7 = match inp.previous_net_worth.filter(|p| !p.is_zero()) {
        None => no_data_ratio(
            "RAT_07_NET_WORTH_GROWTH",
            "Pertumbuhan Kekayaan Bersih (MoM)",
            RatioUnit::Percent,
            "> 0%",
            "Belum ada snapshot bulan sebelumnya untuk perbandingan MoM",
        ),
        Some(prev) => {
            let val = (((inp.current_net_worth - prev) / prev.abs()) * hundred).round_dp(2);
            let grade = if val > Decimal::ZERO {
                RatioGrade::Good
            } else if val >= Decimal::from(-2) {
                RatioGrade::Warning
            } else {
                RatioGrade::Poor
            };
            scored_ratio(
                "RAT_07_NET_WORTH_GROWTH",
                "Pertumbuhan Kekayaan Bersih (MoM)",
                val,
                RatioUnit::Percent,
                "> 0%",
                grade,
                format!("Perubahan kekayaan bersih {}% dibanding bulan lalu", val),
            )
        }
    };

    // 8. Investment Portfolio Return
    let r8 = if inp.investment_cost_basis <= Decimal::ZERO {
        no_data_ratio(
            "RAT_08_INVESTMENT_RETURN",
            "Imbal Hasil Portofolio Investasi",
            RatioUnit::Percent,
            ">= 5%",
            "Belum ada modal portofolio investasi aktif",
        )
    } else {
        let val =
            ((inp.investment_total_net_return / inp.investment_cost_basis) * hundred).round_dp(2);
        let grade = if val >= Decimal::from(5) {
            RatioGrade::Good
        } else if val >= Decimal::ZERO {
            RatioGrade::Warning
        } else {
            RatioGrade::Poor
        };
        scored_ratio(
            "RAT_08_INVESTMENT_RETURN",
            "Imbal Hasil Portofolio Investasi",
            val,
            RatioUnit::Percent,
            ">= 5%",
            grade,
            format!("Total return bersih portofolio investasi {}%", val),
        )
    };

    let ratios = vec![r1, r2, r3, r4, r5, r6, r7, r8];
    let mut sum_points = Decimal::ZERO;
    let mut evaluated_count: usize = 0;

    for r in &ratios {
        if let Some(pts) = r.score_points {
            sum_points += pts;
            evaluated_count = evaluated_count.saturating_add(1);
        }
    }

    let (composite_score, overall_grade) = if evaluated_count == 0 {
        (None, RatioGrade::NoData)
    } else {
        let score = ((sum_points / Decimal::from(u64::try_from(evaluated_count).unwrap_or(1)))
            * hundred)
            .round_dp(2);
        let grade = if score >= Decimal::from(75) {
            RatioGrade::Good
        } else if score >= Decimal::from(50) {
            RatioGrade::Warning
        } else {
            RatioGrade::Poor
        };
        (Some(score), grade)
    };

    FinancialRatiosResponse {
        period_month: inp.period_month.clone(),
        composite_score,
        overall_grade,
        evaluated_ratios_count: evaluated_count,
        ratios,
    }
}

fn no_data_ratio(
    code: &str,
    name: &str,
    unit: RatioUnit,
    target_display: impl Into<String>,
    summary: &str,
) -> FinancialRatioItem {
    FinancialRatioItem {
        code: code.to_string(),
        name: name.to_string(),
        value: None,
        unit,
        target_display: target_display.into(),
        grade: RatioGrade::NoData,
        score_points: None,
        summary: summary.to_string(),
    }
}

fn scored_ratio(
    code: &str,
    name: &str,
    value: Decimal,
    unit: RatioUnit,
    target_display: impl Into<String>,
    grade: RatioGrade,
    summary: String,
) -> FinancialRatioItem {
    FinancialRatioItem {
        code: code.to_string(),
        name: name.to_string(),
        value: Some(value),
        unit,
        target_display: target_display.into(),
        grade,
        score_points: grade.score_points(),
        summary,
    }
}
