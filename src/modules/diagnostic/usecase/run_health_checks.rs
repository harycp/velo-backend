use time::{Date, OffsetDateTime};
use uuid::Uuid;

use super::DiagnosticUsecase;
use crate::{
    domain::{
        bill::{BillPaymentStatus, ListBillsQuery},
        budget::BudgetLimitStatus,
        common::WorkspaceAuthCtx,
        diagnostic::{
            compile_diagnostics_report, CheckFinding, DiagnosticRawFindings,
            DiagnosticsReportResponse,
        },
        goal::{GoalTrackingStatus, ListGoalsQuery, SavingsGoalStatus},
    },
    modules::{
        bill::ports::BillStore, budget::ports::BudgetStore, diagnostic::ports::DiagnosticStore,
        goal::ports::GoalStore,
    },
    pkg::{
        error::AppResult,
        time::calendar::{calendar_month_bounds, format_period_month, today_wib},
    },
};

impl<D, B, L, G> DiagnosticUsecase<D, B, L, G>
where
    D: DiagnosticStore,
    B: BudgetStore,
    L: BillStore,
    G: GoalStore,
{
    pub async fn run_health_checks(
        &self,
        ctx: &WorkspaceAuthCtx,
    ) -> AppResult<DiagnosticsReportResponse> {
        self.run_health_checks_as_of(ctx, today_wib(), OffsetDateTime::now_utc())
            .await
    }

    pub async fn run_health_checks_as_of(
        &self,
        ctx: &WorkspaceAuthCtx,
        as_of: Date,
        now_utc: OffsetDateTime,
    ) -> AppResult<DiagnosticsReportResponse> {
        // 1. Resolve current WIB calendar month bounds for budget & recurring-bill checks.
        let year = as_of.year();
        let month = u8::from(as_of.month());
        let (month_start, month_end) = calendar_month_bounds(year, month)?;
        let period_month = format_period_month(year, month);

        // 2. Run ledger SQL audit alongside Budget, Bill, and Goal evaluations in parallel.
        let (sql_snap, budget_res, bill_res, goal_res) = tokio::try_join!(
            self.repo.inspect_workspace_health(
                ctx.workspace_id,
                as_of,
                month_start,
                month_end,
                now_utc
            ),
            self.budget_uc
                .get_budget_summary_as_of(ctx, &period_month, as_of),
            self.bill_uc.list_bills_as_of(
                ctx,
                ListBillsQuery {
                    year: Some(year),
                    month: Some(month),
                    include_inactive: Some(false),
                },
                as_of,
            ),
            self.goal_uc.list_goals_as_of(
                ctx,
                ListGoalsQuery {
                    include_archived: Some(false),
                },
                as_of,
            ),
        )?;

        // 3. Derive domain-level findings for CHK_11..13, CHK_16, CHK_19, and CHK_20.
        let unbudgeted_ids: Vec<Uuid> = budget_res
            .unbudgeted_expenses
            .iter()
            .filter_map(|u| u.category_id)
            .collect();
        let chk11_unbudgeted = if budget_res.unbudgeted_expenses.is_empty() {
            CheckFinding::clean()
        } else {
            let count = budget_res.unbudgeted_expenses.len();
            let mut sample_ids = unbudgeted_ids;
            sample_ids.truncate(5);
            CheckFinding {
                count,
                sample_ids,
                detail_note: Some(format!(
                    "{count} kategori pengeluaran bulan ini belum diberi plafon anggaran (total Rp {})",
                    budget_res.total_unbudgeted_spent.round_dp(0)
                )),
            }
        };

        let exceeded_ids: Vec<Uuid> = budget_res
            .items
            .iter()
            .filter(|i| i.limit_status == BudgetLimitStatus::Exceeded)
            .map(|i| i.category_id)
            .collect();
        let chk13_exceeded = CheckFinding::from_ids(exceeded_ids, None);

        let overdue_bill_ids: Vec<Uuid> = bill_res
            .bills
            .iter()
            .filter(|b| b.payment_status == BillPaymentStatus::Overdue)
            .map(|b| b.bill.id)
            .collect();
        let chk16_overdue_bills = CheckFinding::from_ids(overdue_bill_ids, None);

        let behind_goal_ids: Vec<Uuid> = goal_res
            .goals
            .iter()
            .filter(|g| {
                g.goal.status == SavingsGoalStatus::Active
                    && g.tracking_status == GoalTrackingStatus::Behind
            })
            .map(|g| g.goal.id)
            .collect();
        let chk19_behind_goals = CheckFinding::from_ids(behind_goal_ids, None);

        let chk20_missing_emergency = goal_res.summary.emergency_fund_target.is_none();

        // 4. Compile final 22-check report (`ALL_OK` / `HAS_WARNINGS` / `HAS_ERRORS`).
        Ok(compile_diagnostics_report(
            as_of,
            DiagnosticRawFindings {
                chk01_balance_drift: sql_snap.chk01_balance_drift,
                chk02_split_sum_mismatch: sql_snap.chk02_split_sum_mismatch,
                chk03_invalid_transfers: sql_snap.chk03_invalid_transfers,
                chk04_reimbursement_overpay: sql_snap.chk04_reimbursement_overpay,
                chk05_overallocated_envelopes: sql_snap.chk05_overallocated_envelopes,
                chk06_expired_staged_batches: sql_snap.chk06_expired_staged_batches,
                chk07_uncategorized_inbox: sql_snap.chk07_uncategorized_inbox,
                chk08_unmatched_reconciliations: sql_snap.chk08_unmatched_reconciliations,
                chk09_negative_liquid_accounts: sql_snap.chk09_negative_liquid_accounts,
                chk10_credit_limit_exceeded: sql_snap.chk10_credit_limit_exceeded,
                chk11_unbudgeted_spending: chk11_unbudgeted,
                chk12_budget_exceeds_income: Some((
                    budget_res.total_planned,
                    sql_snap.current_month_income,
                )),
                chk13_exceeded_budget_categories: chk13_exceeded,
                chk14_pending_transactions: sql_snap.chk14_pending_transactions,
                chk15_future_dated_transactions: sql_snap.chk15_future_dated_transactions,
                chk16_overdue_recurring_bills: chk16_overdue_bills,
                chk17_unsettled_reimbursements: sql_snap.chk17_unsettled_reimbursements,
                chk18_stale_or_errored_tickers: sql_snap.chk18_stale_or_errored_tickers,
                chk19_behind_savings_goals: chk19_behind_goals,
                chk20_missing_emergency_fund: chk20_missing_emergency,
                chk21_never_reconciled_accounts: sql_snap.chk21_never_reconciled_accounts,
                chk22_uncommitted_staged_batches: sql_snap.chk22_uncommitted_staged_batches,
            },
        ))
    }
}
