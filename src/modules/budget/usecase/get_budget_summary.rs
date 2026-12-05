use std::collections::{HashMap, HashSet};

use rust_decimal::Decimal;
use time::Date;
use uuid::Uuid;

use super::BudgetUsecase;
use crate::{
    domain::{
        budget::{
            evaluate_budget_metrics, BudgetLineItem, BudgetPeriodClock,
            MonthlyBudgetSummaryResponse, UnbudgetedExpenseItem,
        },
        category::Category,
        common::WorkspaceAuthCtx,
    },
    modules::budget::ports::BudgetStore,
    pkg::{
        constants::BUDGET_PACING_TOLERANCE_BPS,
        error::AppResult,
        time::calendar::{
            format_period_month, parse_period_month, previous_period_month, today_wib,
        },
    },
};

impl<R: BudgetStore> BudgetUsecase<R> {
    pub async fn get_budget_summary(
        &self,
        ctx: &WorkspaceAuthCtx,
        raw_period_month: &str,
    ) -> AppResult<MonthlyBudgetSummaryResponse> {
        self.get_budget_summary_as_of(ctx, raw_period_month, today_wib())
            .await
    }

    pub async fn get_budget_summary_as_of(
        &self,
        ctx: &WorkspaceAuthCtx,
        raw_period_month: &str,
        as_of: Date,
    ) -> AppResult<MonthlyBudgetSummaryResponse> {
        // 1. Parse canonical YYYY-MM calendar bounds and evaluate elapsed burn-rate clock.
        let (year, month, period_start, period_end) = parse_period_month(raw_period_month)?;
        let period_month = format_period_month(year, month);
        let (_, _, prev_period_month) = previous_period_month(year, month)?;
        let clock = BudgetPeriodClock::evaluate(period_start, period_end, as_of);

        // 2. Load workspace budget settings, categories, period ceilings, and realized net spend.
        let settings = self.repo.get_workspace_settings(ctx.workspace_id).await?;
        let categories = self
            .repo
            .list_workspace_categories(ctx.workspace_id)
            .await?;
        let budgets = self
            .repo
            .list_monthly_budgets(ctx.workspace_id, &period_month)
            .await?;
        let has_previous_month_budgets = self
            .repo
            .has_budgets_for_period(ctx.workspace_id, &prev_period_month)
            .await?;
        let net_spends = self
            .repo
            .sum_net_expense_by_category(ctx.workspace_id, period_start, period_end)
            .await?;

        let cat_map: HashMap<Uuid, Category> = categories.into_iter().map(|c| (c.id, c)).collect();
        let mut spend_by_cat: HashMap<Option<Uuid>, Decimal> = HashMap::new();
        for row in net_spends {
            *spend_by_cat.entry(row.category_id).or_insert(Decimal::ZERO) += row.net_spent;
        }

        let pacing_tolerance_ratio = Decimal::new(BUDGET_PACING_TOLERANCE_BPS, 4);
        let warning_threshold = settings.budget_warning_threshold;

        // 3. Build budgeted line items with dual Limit + Burn-Rate Pacing evaluations.
        let mut budgeted_cat_ids = HashSet::with_capacity(budgets.len());
        let mut items = Vec::with_capacity(budgets.len());
        let mut total_planned = Decimal::ZERO;
        let mut total_budgeted_spent = Decimal::ZERO;

        for b in budgets {
            budgeted_cat_ids.insert(b.category_id);
            let actual_spent = spend_by_cat
                .get(&Some(b.category_id))
                .copied()
                .unwrap_or(Decimal::ZERO);

            total_planned += b.planned_amount;
            total_budgeted_spent += actual_spent;

            let metrics = evaluate_budget_metrics(
                b.planned_amount,
                actual_spent,
                warning_threshold,
                pacing_tolerance_ratio,
                clock,
            );
            let cat = cat_map.get(&b.category_id);

            items.push(BudgetLineItem {
                budget_id: b.id,
                category_id: b.category_id,
                category_name: cat
                    .map(|c| c.name.clone())
                    .unwrap_or_else(|| "Kategori Tidak Diketahui".to_string()),
                budget_group: cat.and_then(|c| c.budget_group),
                icon_slug: cat.and_then(|c| c.icon_slug.clone()),
                color_hex: cat.and_then(|c| c.color_hex.clone()),
                planned_amount: b.planned_amount,
                actual_spent,
                remaining_amount: metrics.remaining_amount,
                utilization_percent: metrics.utilization_percent,
                daily_allowance_remaining: metrics.daily_allowance_remaining,
                projected_month_end_spend: metrics.projected_month_end_spend,
                limit_status: metrics.limit_status,
                pacing_status: metrics.pacing_status,
                notes: b.notes,
            });
        }

        items.sort_by(|a, b| a.category_name.cmp(&b.category_name));

        // 4. Separate realized spending on categories without a budget ceiling ("Pengeluaran di Luar Anggaran").
        let mut unbudgeted_expenses = Vec::new();
        let mut total_unbudgeted_spent = Decimal::ZERO;

        for (maybe_cat_id, spent) in spend_by_cat {
            if spent.is_zero() {
                continue;
            }
            if let Some(cat_id) = maybe_cat_id {
                if budgeted_cat_ids.contains(&cat_id) {
                    continue;
                }
                let cat = cat_map.get(&cat_id);
                total_unbudgeted_spent += spent;
                unbudgeted_expenses.push(UnbudgetedExpenseItem {
                    category_id: Some(cat_id),
                    category_name: cat
                        .map(|c| c.name.clone())
                        .unwrap_or_else(|| "Kategori Lainnya".to_string()),
                    budget_group: cat.and_then(|c| c.budget_group),
                    actual_spent: spent,
                });
            } else {
                total_unbudgeted_spent += spent;
                unbudgeted_expenses.push(UnbudgetedExpenseItem {
                    category_id: None,
                    category_name: "Biaya Transfer / Tanpa Kategori".to_string(),
                    budget_group: None,
                    actual_spent: spent,
                });
            }
        }

        unbudgeted_expenses.sort_by(|a, b| {
            b.actual_spent
                .cmp(&a.actual_spent)
                .then_with(|| a.category_name.cmp(&b.category_name))
        });

        // 5. Compute portfolio-level budget rollup metrics across budgeted ceilings.
        let overall = evaluate_budget_metrics(
            total_planned,
            total_budgeted_spent,
            warning_threshold,
            pacing_tolerance_ratio,
            clock,
        );

        Ok(MonthlyBudgetSummaryResponse {
            period_month,
            period_start,
            period_end,
            total_days_in_month: clock.total_days,
            days_elapsed: clock.days_elapsed,
            remaining_days: clock.remaining_days,
            expected_pacing_percent: clock.expected_pacing_percent,
            budget_warning_threshold: warning_threshold,
            total_planned,
            total_budgeted_spent,
            total_unbudgeted_spent,
            total_actual_spent: total_budgeted_spent + total_unbudgeted_spent,
            total_remaining: overall.remaining_amount,
            overall_utilization_percent: overall.utilization_percent,
            overall_limit_status: overall.limit_status,
            overall_pacing_status: overall.pacing_status,
            has_previous_month_budgets,
            items,
            unbudgeted_expenses,
        })
    }
}
