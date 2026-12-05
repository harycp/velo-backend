use std::collections::HashMap;

use rust_decimal::Decimal;
use time::Date;
use uuid::Uuid;

use super::{resolve_12m_window, AnalyticsUsecase, Resolved12mWindow};
use crate::{
    domain::{
        analytics::{
            evaluate_financial_ratios, AnalyticsPeriodQuery, FinancialRatiosInput,
            FinancialRatiosResponse,
        },
        category::{BudgetGroup, Category},
        common::WorkspaceAuthCtx,
        goal::{GoalListResponse, ListGoalsQuery},
        investment::ListInvestmentsQuery,
        net_worth::{GetNetWorthQuery, NetWorthSummaryResponse},
    },
    modules::{
        analytics::ports::{AnalyticsStore, MonthlyCashflowRow},
        bill::ports::BillStore,
        budget::ports::CategoryNetSpendRow,
        goal::ports::GoalStore,
        investment::ports::InvestmentStore,
        net_worth::ports::NetWorthStore,
    },
    pkg::{
        error::AppResult,
        time::calendar::{previous_period_month, today_wib},
    },
};

pub(crate) struct SharedHealthBundle {
    pub cat_map: HashMap<Uuid, Category>,
    pub cat_spends: Vec<CategoryNetSpendRow>,
    pub cashflows: Vec<MonthlyCashflowRow>,
    pub cur_income: Decimal,
    pub cur_expense: Decimal,
    pub prior_nw: Option<Decimal>,
    pub goals_res: GoalListResponse,
    pub nw_res: NetWorthSummaryResponse,
    pub financial_health: FinancialRatiosResponse,
}

impl<A, B, G, I, N> AnalyticsUsecase<A, B, G, I, N>
where
    A: AnalyticsStore,
    B: BillStore,
    G: GoalStore,
    I: InvestmentStore,
    N: NetWorthStore,
{
    pub async fn get_financial_ratios(
        &self,
        ctx: &WorkspaceAuthCtx,
        query: AnalyticsPeriodQuery,
    ) -> AppResult<FinancialRatiosResponse> {
        self.get_financial_ratios_as_of(ctx, query, today_wib())
            .await
    }

    pub async fn get_financial_ratios_as_of(
        &self,
        ctx: &WorkspaceAuthCtx,
        query: AnalyticsPeriodQuery,
        as_of: Date,
    ) -> AppResult<FinancialRatiosResponse> {
        // 1. Resolve target YYYY-MM period and load shared parallel financial bundle.
        let win = resolve_12m_window(query.period_month.as_deref(), as_of)?;
        let (_, _, prev_month) = previous_period_month(win.year, win.month)?;
        let bundle = self
            .load_shared_health_bundle(ctx, &win, &prev_month, as_of)
            .await?;
        Ok(bundle.financial_health)
    }

    /// Loads settings, categories, category spend, 12m cashflows, goals, investments, and net worth
    /// concurrently via `tokio::try_join!` and evaluates the 8 Financial Ratios once.
    pub(crate) async fn load_shared_health_bundle(
        &self,
        ctx: &WorkspaceAuthCtx,
        win: &Resolved12mWindow,
        prev_month: &str,
        as_of: Date,
    ) -> AppResult<SharedHealthBundle> {
        let ws = ctx.workspace_id;
        let (settings, categories, cat_spends, cashflows, goals_res, inv_res, nw_res) = tokio::try_join!(
            self.repo.get_workspace_settings(ws),
            self.repo.list_workspace_categories(ws),
            self.repo
                .sum_net_expense_by_category(ws, win.period_start, win.period_end),
            self.repo
                .list_monthly_cashflows(ws, win.window_start, win.period_end),
            self.goal_uc.list_goals_as_of(
                ctx,
                ListGoalsQuery {
                    include_archived: Some(false),
                },
                as_of,
            ),
            self.investment_uc.get_portfolio(
                ctx,
                ListInvestmentsQuery {
                    include_archived: Some(false),
                },
            ),
            self.net_worth_uc.get_net_worth_as_of(
                ctx,
                GetNetWorthQuery {
                    trend_months: Some(12),
                },
                as_of,
            ),
        )?;

        let cat_map: HashMap<Uuid, Category> = categories.into_iter().map(|c| (c.id, c)).collect();
        let (needs_spend, wants_spend, debt_service_spend) =
            split_spend_by_budget_group(&cat_spends, &cat_map);
        let (cur_income, cur_expense) = find_month_cashflow(&cashflows, &win.period_month);
        let rolling_avg = compute_rolling_avg_expense(
            &cashflows,
            &win.period_month,
            settings.avg_expense_window_months,
        );
        let prior_nw = resolve_prior_net_worth(&nw_res.trend, &win.period_month, prev_month);

        let financial_health = evaluate_financial_ratios(&FinancialRatiosInput {
            period_month: win.period_month.clone(),
            settings,
            monthly_income: cur_income,
            monthly_net_expense: cur_expense,
            rolling_avg_monthly_expense: rolling_avg,
            emergency_fund_allocated: goals_res.summary.emergency_fund_allocated,
            needs_spend,
            wants_spend,
            debt_service_spend,
            monthly_debt_installments: nw_res.breakdown.total_monthly_installments,
            total_assets: nw_res.breakdown.total_assets,
            total_liabilities: nw_res.breakdown.total_liabilities,
            current_net_worth: nw_res.breakdown.net_worth,
            previous_net_worth: prior_nw,
            investment_cost_basis: inv_res.summary.total_cost_basis,
            investment_total_net_return: inv_res.summary.total_net_return,
        });

        Ok(SharedHealthBundle {
            cat_map,
            cat_spends,
            cashflows,
            cur_income,
            cur_expense,
            prior_nw,
            goals_res,
            nw_res,
            financial_health,
        })
    }
}

pub(crate) fn resolve_prior_net_worth(
    trend: &[crate::domain::net_worth::NetWorthTrendPoint],
    period_month: &str,
    prev_month: &str,
) -> Option<Decimal> {
    trend
        .iter()
        .find(|t| t.snapshot_month == prev_month)
        .or_else(|| {
            trend
                .iter()
                .rev()
                .find(|t| t.snapshot_month.as_str() < period_month)
        })
        .map(|t| t.net_worth)
}

pub(crate) fn split_spend_by_budget_group(
    cat_spends: &[CategoryNetSpendRow],
    cat_map: &HashMap<Uuid, Category>,
) -> (Decimal, Decimal, Decimal) {
    let mut needs = Decimal::ZERO;
    let mut wants = Decimal::ZERO;
    let mut debt = Decimal::ZERO;

    for row in cat_spends {
        if let Some(cid) = row.category_id {
            match cat_map.get(&cid).and_then(|c| c.budget_group) {
                Some(BudgetGroup::Needs) => needs += row.net_spent,
                Some(BudgetGroup::Wants) => wants += row.net_spent,
                Some(BudgetGroup::DebtService) => debt += row.net_spent,
                None => wants += row.net_spent,
            }
        } else {
            wants += row.net_spent;
        }
    }

    (needs, wants, debt)
}

pub(crate) fn find_month_cashflow(
    cashflows: &[MonthlyCashflowRow],
    period_month: &str,
) -> (Decimal, Decimal) {
    cashflows
        .iter()
        .find(|r| r.period_month == period_month)
        .map_or((Decimal::ZERO, Decimal::ZERO), |r| {
            (r.total_income, r.total_net_expense)
        })
}

pub(crate) fn compute_rolling_avg_expense(
    cashflows: &[MonthlyCashflowRow],
    up_to_period: &str,
    window_months: u8,
) -> Decimal {
    let mut recent: Vec<&MonthlyCashflowRow> = cashflows
        .iter()
        .filter(|r| r.period_month.as_str() <= up_to_period && r.total_net_expense > Decimal::ZERO)
        .collect();
    recent.sort_by(|a, b| b.period_month.cmp(&a.period_month));
    recent.truncate(usize::from(window_months.max(1)));

    if recent.is_empty() {
        return Decimal::ZERO;
    }
    let sum: Decimal = recent.iter().map(|r| r.total_net_expense).sum();
    (sum / Decimal::from(u64::try_from(recent.len()).unwrap_or(1))).round_dp(2)
}
