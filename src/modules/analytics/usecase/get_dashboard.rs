use std::collections::HashMap;

use rust_decimal::Decimal;
use time::Date;
use uuid::Uuid;

use super::{get_financial_ratios::find_month_cashflow, resolve_12m_window, AnalyticsUsecase};
use crate::domain::analytics::{
    compute_safe_to_spend, AnalyticsPeriodQuery, CategoryAllocationPoint,
    ExecutiveDashboardResponse, ExecutiveKpis, FinancialRatiosResponse, KpiCard,
    MonthlyCashflowPoint, RatioGrade, SafeToSpendSummary, TopExpenseVsBudgetItem,
};
use crate::domain::bill::{BillPaymentStatus, ListBillsQuery};
use crate::domain::budget::BudgetPeriodClock;
use crate::domain::category::{BudgetGroup, Category};
use crate::domain::common::WorkspaceAuthCtx;
use crate::modules::analytics::ports::{AnalyticsStore, MonthlyCashflowRow};
use crate::modules::bill::ports::BillStore;
use crate::modules::budget::ports::CategoryNetSpendRow;
use crate::modules::goal::ports::GoalStore;
use crate::modules::investment::ports::InvestmentStore;
use crate::modules::net_worth::ports::NetWorthStore;
use crate::pkg::error::AppResult;
use crate::pkg::time::calendar::{previous_period_month, today_wib};

impl<A, B, G, I, N> AnalyticsUsecase<A, B, G, I, N>
where
    A: AnalyticsStore,
    B: BillStore,
    G: GoalStore,
    I: InvestmentStore,
    N: NetWorthStore,
{
    pub async fn get_dashboard(
        &self,
        ctx: &WorkspaceAuthCtx,
        query: AnalyticsPeriodQuery,
    ) -> AppResult<ExecutiveDashboardResponse> {
        self.get_dashboard_as_of(ctx, query, today_wib()).await
    }

    pub async fn get_dashboard_as_of(
        &self,
        ctx: &WorkspaceAuthCtx,
        query: AnalyticsPeriodQuery,
        as_of: Date,
    ) -> AppResult<ExecutiveDashboardResponse> {
        // 1. Resolve target YYYY-MM period, previous month, 12-month window, and WIB period clock.
        let win = resolve_12m_window(query.period_month.as_deref(), as_of)?;
        let (_, _, prev_month) = previous_period_month(win.year, win.month)?;
        let clock = BudgetPeriodClock::evaluate(win.period_start, win.period_end, as_of);

        // 2. Execute parallel aggregation across shared health bundle, budgets, and bills via `tokio::try_join!`.
        let (bundle, budgets, bills_res) = tokio::try_join!(
            self.load_shared_health_bundle(ctx, &win, &prev_month, as_of),
            self.repo
                .list_monthly_budgets(ctx.workspace_id, &win.period_month),
            self.bill_uc.list_bills_as_of(
                ctx,
                ListBillsQuery {
                    year: Some(win.year),
                    month: Some(win.month),
                    include_inactive: Some(false),
                },
                as_of,
            ),
        )?;

        let budget_map: HashMap<Uuid, Decimal> = budgets
            .iter()
            .map(|b| (b.category_id, b.planned_amount))
            .collect();
        let spend_map: HashMap<Option<Uuid>, Decimal> = bundle
            .cat_spends
            .iter()
            .map(|r| (r.category_id, r.net_spent))
            .collect();

        // 3. Build 5 Executive KPIs + MoM Delta against previous calendar month.
        let (prev_income, prev_expense) = find_month_cashflow(&bundle.cashflows, &prev_month);
        let cur_sr =
            safe_savings_rate_pct(bundle.cur_income, bundle.cur_expense).unwrap_or(Decimal::ZERO);
        let prev_sr = safe_savings_rate_pct(prev_income, prev_expense).unwrap_or(Decimal::ZERO);

        let kpis = ExecutiveKpis {
            monthly_income: KpiCard::build(
                bundle.cur_income,
                prev_income,
                bundle.cur_income > Decimal::ZERO,
            ),
            net_expense: KpiCard::build(
                bundle.cur_expense,
                prev_expense,
                bundle.cur_expense > Decimal::ZERO,
            ),
            net_cashflow: KpiCard::build(
                bundle.cur_income - bundle.cur_expense,
                prev_income - prev_expense,
                bundle.cur_income > Decimal::ZERO || bundle.cur_expense > Decimal::ZERO,
            ),
            savings_rate_percent: KpiCard::build(
                cur_sr,
                prev_sr,
                bundle.cur_income > Decimal::ZERO,
            ),
            net_worth: KpiCard::build(
                bundle.nw_res.breakdown.net_worth,
                bundle.prior_nw.unwrap_or(Decimal::ZERO),
                true,
            ),
        };

        // 4. Compute Safe-to-Spend & Daily Safe Allowance.
        let mut remaining_needs_budget = Decimal::ZERO;
        for b in &budgets {
            if bundle
                .cat_map
                .get(&b.category_id)
                .and_then(|c| c.budget_group)
                == Some(BudgetGroup::Needs)
            {
                let spent = spend_map
                    .get(&Some(b.category_id))
                    .copied()
                    .unwrap_or(Decimal::ZERO);
                remaining_needs_budget += (b.planned_amount - spent).max(Decimal::ZERO);
            }
        }
        let rem_days = if clock.is_past {
            1
        } else {
            clock.remaining_days.max(1)
        };
        let safe_to_spend = compute_safe_to_spend(
            bundle.nw_res.breakdown.total_liquid_cash,
            bundle.goals_res.summary.total_allocated_amount,
            bills_res.summary.remaining_due_this_month,
            remaining_needs_budget,
            rem_days,
        );

        // 5. Build 12m Cashflow chart, Category Allocation, Top 6 vs Budget, Upcoming Bills, and Insights.
        let cashflow_12m = build_12m_cashflow_series(&win.months_12, &bundle.cashflows);
        let (category_allocation, top_expenses_vs_budget) =
            build_category_charts(&bundle.cat_spends, &bundle.cat_map, &budget_map);

        let upcoming_bills = bills_res
            .bills
            .into_iter()
            .filter(|b| {
                matches!(
                    b.payment_status,
                    BillPaymentStatus::Overdue
                        | BillPaymentStatus::DueSoon
                        | BillPaymentStatus::Upcoming
                )
            })
            .take(5)
            .collect::<Vec<_>>();

        let auto_insights = generate_auto_insights(
            &kpis,
            &safe_to_spend,
            &bundle.financial_health,
            bills_res.summary.overdue_count,
            bills_res.summary.due_soon_count,
        );

        Ok(ExecutiveDashboardResponse {
            period_month: win.period_month,
            as_of_date: as_of,
            kpis,
            safe_to_spend,
            financial_health: bundle.financial_health,
            cashflow_12m,
            net_worth_trend_12m: bundle.nw_res.trend,
            category_allocation,
            top_expenses_vs_budget,
            upcoming_bills,
            savings_goals_progress: bundle.goals_res.goals,
            auto_insights,
        })
    }
}

fn safe_savings_rate_pct(income: Decimal, expense: Decimal) -> Option<Decimal> {
    if income <= Decimal::ZERO {
        None
    } else {
        Some((((income - expense) / income) * Decimal::from(100)).round_dp(2))
    }
}

fn build_12m_cashflow_series(
    months_12: &[String],
    cashflows: &[MonthlyCashflowRow],
) -> Vec<MonthlyCashflowPoint> {
    let by_month: HashMap<&str, &MonthlyCashflowRow> = cashflows
        .iter()
        .map(|r| (r.period_month.as_str(), r))
        .collect();

    months_12
        .iter()
        .map(|m| {
            let (inc, exp) = by_month
                .get(m.as_str())
                .map_or((Decimal::ZERO, Decimal::ZERO), |r| {
                    (r.total_income.round_dp(2), r.total_net_expense.round_dp(2))
                });
            MonthlyCashflowPoint {
                period_month: m.clone(),
                income: inc,
                net_expense: exp,
                net_cashflow: (inc - exp).round_dp(2),
                savings_rate_percent: safe_savings_rate_pct(inc, exp),
            }
        })
        .collect()
}

fn build_category_charts(
    cat_spends: &[CategoryNetSpendRow],
    cat_map: &HashMap<Uuid, Category>,
    budget_map: &HashMap<Uuid, Decimal>,
) -> (Vec<CategoryAllocationPoint>, Vec<TopExpenseVsBudgetItem>) {
    let positive_total: Decimal = cat_spends
        .iter()
        .filter(|r| r.net_spent > Decimal::ZERO)
        .map(|r| r.net_spent)
        .sum();

    let mut allocs: Vec<CategoryAllocationPoint> = cat_spends
        .iter()
        .filter(|r| r.net_spent > Decimal::ZERO)
        .map(|r| {
            let cat = r.category_id.and_then(|id| cat_map.get(&id));
            let name = cat.map_or_else(
                || "Biaya Transfer / Lainnya".to_string(),
                |c| c.name.clone(),
            );
            let share = if positive_total > Decimal::ZERO {
                ((r.net_spent / positive_total) * Decimal::from(100)).round_dp(2)
            } else {
                Decimal::ZERO
            };
            CategoryAllocationPoint {
                category_id: r.category_id,
                category_name: name,
                budget_group: cat.and_then(|c| c.budget_group),
                actual_spent: r.net_spent.round_dp(2),
                share_percent: share,
            }
        })
        .collect();

    allocs.sort_by(|a, b| {
        b.actual_spent
            .cmp(&a.actual_spent)
            .then_with(|| a.category_name.cmp(&b.category_name))
    });

    let top6: Vec<TopExpenseVsBudgetItem> = allocs
        .iter()
        .take(6)
        .map(|a| {
            let planned = a.category_id.and_then(|id| budget_map.get(&id).copied());
            let util = planned.and_then(|p| {
                if p > Decimal::ZERO {
                    Some(((a.actual_spent / p) * Decimal::from(100)).round_dp(2))
                } else {
                    None
                }
            });
            TopExpenseVsBudgetItem {
                category_id: a.category_id,
                category_name: a.category_name.clone(),
                actual_spent: a.actual_spent,
                planned_amount: planned.map(|p| p.round_dp(2)),
                utilization_percent: util,
            }
        })
        .collect();

    (allocs, top6)
}

fn generate_auto_insights(
    kpis: &ExecutiveKpis,
    sts: &SafeToSpendSummary,
    health: &FinancialRatiosResponse,
    overdue_bills: usize,
    due_soon_bills: usize,
) -> Vec<String> {
    let mut insights = Vec::new();

    if !kpis.monthly_income.has_data && !kpis.net_expense.has_data {
        insights.push(
            "Belum ada transaksi bulan ini — unggah mutasi PDF bank atau catat transaksi pertama Anda.".to_string(),
        );
        return insights;
    }

    if sts.safe_to_spend < Decimal::ZERO {
        insights.push(format!(
            "Perhatian: Kas bebas (Safe-to-Spend) minus Rp {} setelah dikurangi amplop tabungan, tagihan, dan sisa anggaran kebutuhan pokok.",
            sts.safe_to_spend.abs().round_dp(0)
        ));
    } else {
        insights.push(format!(
            "Batas aman belanja harian Anda Rp {} untuk {} hari tersisa bulan ini.",
            sts.daily_safe_spend.round_dp(0),
            sts.remaining_days_in_month
        ));
    }

    if overdue_bills > 0 {
        insights.push(format!(
            "Terdapat {overdue_bills} tagihan rutin yang sudah melewati tanggal jatuh tempo!"
        ));
    } else if due_soon_bills > 0 {
        insights.push(format!(
            "Ada {due_soon_bills} tagihan rutin yang akan jatuh tempo dalam <= 7 hari ke depan."
        ));
    }

    if let Some(score) = health.composite_score {
        let label = match health.overall_grade {
            RatioGrade::Good => "Sehat",
            RatioGrade::Warning => "Waspada",
            RatioGrade::Poor => "Perlu Perbaikan",
            RatioGrade::NoData => "Belum Cukup Data",
        };
        insights.push(format!("Skor Kesehatan Keuangan: {score}/100 ({label})."));
    }

    insights
}
