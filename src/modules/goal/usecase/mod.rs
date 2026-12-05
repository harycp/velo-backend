mod allocate_envelope;
mod crud_goal;

use std::collections::HashMap;

use rust_decimal::Decimal;
use time::Date;
use uuid::Uuid;

pub use crate::modules::goal::ports::GoalStore;
use crate::{
    domain::{
        account::Account,
        goal::{evaluate_goal_projection, GoalAllocationItem, GoalProgressView, SavingsGoal},
    },
    modules::goal::ports::GoalAllocationRecord,
    pkg::{
        constants::GOAL_MAX_PROJECTION_MONTHS, error::AppResult,
        time::calendar::add_calendar_months,
    },
};

#[derive(Clone)]
pub struct GoalUsecase<R: GoalStore> {
    pub(crate) repo: R,
}

impl<R: GoalStore> GoalUsecase<R> {
    #[must_use]
    pub const fn new(repo: R) -> Self {
        Self { repo }
    }

    pub(crate) async fn hydrate_goal_view(
        &self,
        workspace_id: Uuid,
        goal: SavingsGoal,
        as_of: Date,
    ) -> AppResult<GoalProgressView> {
        let allocations = self
            .repo
            .list_allocations_for_goal(workspace_id, goal.id)
            .await?;
        let accounts = self.repo.list_workspace_accounts(workspace_id).await?;
        let account_map: HashMap<Uuid, Account> = accounts.into_iter().map(|a| (a.id, a)).collect();

        Ok(Self::build_progress_view(
            goal,
            allocations,
            &account_map,
            as_of,
        ))
    }

    pub(crate) fn build_progress_view(
        goal: SavingsGoal,
        raw_allocations: Vec<GoalAllocationRecord>,
        account_map: &HashMap<Uuid, Account>,
        as_of: Date,
    ) -> GoalProgressView {
        let mut allocated_total = Decimal::ZERO;
        let mut allocations = Vec::with_capacity(raw_allocations.len());

        for alloc in raw_allocations {
            allocated_total += alloc.allocated_amount;
            let acct = account_map.get(&alloc.account_id);
            allocations.push(GoalAllocationItem {
                id: alloc.id,
                goal_id: alloc.goal_id,
                account_id: alloc.account_id,
                account_name: acct
                    .map(|a| a.name.clone())
                    .unwrap_or_else(|| "Rekening Tidak Diketahui".to_string()),
                institution_code: acct
                    .map(|a| a.institution_code.clone())
                    .unwrap_or_else(|| "UNKNOWN".to_string()),
                account_cached_balance: acct.map(|a| a.cached_balance).unwrap_or(Decimal::ZERO),
                allocated_amount: alloc.allocated_amount,
                notes: alloc.notes,
                updated_at: alloc.updated_at,
            });
        }

        allocations.sort_by(|a, b| {
            b.allocated_amount
                .cmp(&a.allocated_amount)
                .then_with(|| a.account_name.cmp(&b.account_name))
        });

        let projection = evaluate_goal_projection(
            &goal,
            allocated_total,
            as_of,
            GOAL_MAX_PROJECTION_MONTHS,
            |base, months| add_calendar_months(base, months).ok(),
        );

        GoalProgressView {
            goal,
            allocated_amount: projection.allocated_amount,
            remaining_amount: projection.remaining_amount,
            progress_percent: projection.progress_percent,
            required_monthly_contribution: projection.required_monthly_contribution,
            estimated_completion_date: projection.estimated_completion_date,
            months_to_completion: projection.months_to_completion,
            tracking_status: projection.tracking_status,
            allocations,
        }
    }
}
