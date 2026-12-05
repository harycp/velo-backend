use std::collections::HashMap;

use rust_decimal::Decimal;
use time::Date;
use uuid::Uuid;

use super::GoalUsecase;
use crate::{
    domain::{
        account::Account,
        common::{trim_optional_string, WorkspaceAuthCtx},
        goal::{
            AccountEnvelopeSummary, CreateGoalRequest, GoalListResponse, GoalPortfolioSummary,
            GoalProgressView, ListGoalsQuery, SavingsGoalStatus, UpdateGoalRequest,
        },
    },
    modules::goal::ports::{GoalAllocationRecord, GoalStore, NewGoalRecord, UpdateGoalPatch},
    pkg::{
        error::{AppError, AppResult, ErrorReason},
        security::rbac::require_writer,
        time::calendar::today_wib,
    },
};

impl<R: GoalStore> GoalUsecase<R> {
    pub async fn list_goals(
        &self,
        ctx: &WorkspaceAuthCtx,
        query: ListGoalsQuery,
    ) -> AppResult<GoalListResponse> {
        self.list_goals_as_of(ctx, query, today_wib()).await
    }

    pub async fn list_goals_as_of(
        &self,
        ctx: &WorkspaceAuthCtx,
        query: ListGoalsQuery,
        as_of: Date,
    ) -> AppResult<GoalListResponse> {
        // 1. Load workspace goals, virtual envelope allocations, and active accounts.
        let include_archived = query.include_archived.unwrap_or(false);
        let raw_goals = self
            .repo
            .list_goals(ctx.workspace_id, include_archived)
            .await?;
        let all_allocations = self
            .repo
            .list_allocations_by_workspace(ctx.workspace_id)
            .await?;
        let accounts = self.repo.list_workspace_accounts(ctx.workspace_id).await?;

        let account_map: HashMap<Uuid, Account> =
            accounts.iter().cloned().map(|a| (a.id, a)).collect();

        // 2. Group allocations by goal and also tally total allocated cash per bank account.
        let mut allocs_by_goal: HashMap<Uuid, Vec<GoalAllocationRecord>> = HashMap::new();
        let mut allocated_by_account: HashMap<Uuid, Decimal> = HashMap::new();
        for alloc in all_allocations {
            *allocated_by_account
                .entry(alloc.account_id)
                .or_insert(Decimal::ZERO) += alloc.allocated_amount;
            allocs_by_goal.entry(alloc.goal_id).or_default().push(alloc);
        }

        // 3. Build progress projections & portfolio summary across active/completed goals.
        let mut goals = Vec::with_capacity(raw_goals.len());
        let mut active_goals_count: usize = 0;
        let mut completed_goals_count: usize = 0;
        let mut total_target_amount = Decimal::ZERO;
        let mut total_allocated_amount = Decimal::ZERO;
        let mut total_remaining_amount = Decimal::ZERO;
        let mut emergency_fund_allocated = Decimal::ZERO;
        let mut emergency_fund_target = None;

        for goal in raw_goals {
            let goal_allocs = allocs_by_goal.remove(&goal.id).unwrap_or_default();
            let view = Self::build_progress_view(goal, goal_allocs, &account_map, as_of);

            if view.goal.status != SavingsGoalStatus::Archived {
                match view.goal.status {
                    SavingsGoalStatus::Active => {
                        active_goals_count = active_goals_count.saturating_add(1);
                    }
                    SavingsGoalStatus::Completed => {
                        completed_goals_count = completed_goals_count.saturating_add(1);
                    }
                    SavingsGoalStatus::Archived => {}
                }
                total_target_amount += view.goal.target_amount;
                total_allocated_amount += view.allocated_amount;
                total_remaining_amount += view.remaining_amount;

                if view.goal.is_emergency_fund && view.goal.status == SavingsGoalStatus::Active {
                    emergency_fund_allocated = view.allocated_amount;
                    emergency_fund_target = Some(view.goal.target_amount);
                }
            }

            goals.push(view);
        }

        // 4. Build per-account virtual envelope capacity summary (liquid cash accounts only).
        let mut account_envelopes: Vec<AccountEnvelopeSummary> = accounts
            .into_iter()
            .filter(|a| a.is_active && a.deleted_at.is_none() && a.account_type.is_liquid_cash())
            .map(|a| {
                let total_allocated = allocated_by_account
                    .get(&a.id)
                    .copied()
                    .unwrap_or(Decimal::ZERO);
                AccountEnvelopeSummary {
                    account_id: a.id,
                    account_name: a.name,
                    institution_code: a.institution_code,
                    cached_balance: a.cached_balance,
                    total_allocated,
                    free_cash_balance: a.cached_balance - total_allocated,
                }
            })
            .collect();
        account_envelopes.sort_by(|a, b| a.account_name.cmp(&b.account_name));

        Ok(GoalListResponse {
            goals,
            summary: GoalPortfolioSummary {
                active_goals_count,
                completed_goals_count,
                total_target_amount,
                total_allocated_amount,
                total_remaining_amount,
                emergency_fund_allocated,
                emergency_fund_target,
            },
            account_envelopes,
        })
    }

    pub async fn get_goal(
        &self,
        ctx: &WorkspaceAuthCtx,
        goal_id: Uuid,
    ) -> AppResult<GoalProgressView> {
        self.get_goal_as_of(ctx, goal_id, today_wib()).await
    }

    pub async fn get_goal_as_of(
        &self,
        ctx: &WorkspaceAuthCtx,
        goal_id: Uuid,
        as_of: Date,
    ) -> AppResult<GoalProgressView> {
        // 1. Load goal strictly scoped to ctx.workspace_id.
        let Some(goal) = self.repo.find_goal_by_id(ctx.workspace_id, goal_id).await? else {
            return Err(AppError::not_found(
                ErrorReason::NotFound,
                "Target tabungan tidak ditemukan pada Workspace ini",
            ));
        };

        // 2. Load its virtual envelopes and accounts to assemble live projection.
        self.hydrate_goal_view(ctx.workspace_id, goal, as_of).await
    }

    pub async fn create_goal(
        &self,
        ctx: &WorkspaceAuthCtx,
        req: CreateGoalRequest,
    ) -> AppResult<GoalProgressView> {
        // 1. Enforce writer RBAC and validate positive target & non-negative monthly plan.
        require_writer(ctx)?;
        let name = req.name.trim().to_string();
        if name.len() < 2 {
            return Err(AppError::bad_request(
                ErrorReason::ValidationError,
                "Nama target tabungan minimal 2 karakter",
            ));
        }
        if req.target_amount <= Decimal::ZERO {
            return Err(AppError::bad_request(
                ErrorReason::ValidationError,
                "Target nominal tabungan harus lebih besar dari 0",
            ));
        }
        let planned_monthly_amount = req.planned_monthly_amount.unwrap_or(Decimal::ZERO);
        if planned_monthly_amount < Decimal::ZERO {
            return Err(AppError::bad_request(
                ErrorReason::ValidationError,
                "Rencana setoran bulanan tidak boleh bernilai negatif",
            ));
        }

        // 2. Enforce at most 1 active Emergency Fund goal per Workspace.
        let is_emergency_fund = req.is_emergency_fund.unwrap_or(false);
        if is_emergency_fund
            && self
                .repo
                .has_other_active_emergency_fund(ctx.workspace_id, None)
                .await?
        {
            return Err(AppError::conflict(
                ErrorReason::EmergencyFundGoalAlreadyExists,
                "Workspace ini sudah memiliki 1 target Dana Darurat yang aktif",
            ));
        }

        // 3. Persist new goal and return its initial live projection view.
        let created = self
            .repo
            .create_goal(NewGoalRecord {
                id: Uuid::now_v7(),
                workspace_id: ctx.workspace_id,
                created_by: ctx.user_id,
                name,
                target_amount: req.target_amount,
                planned_monthly_amount,
                target_date: req.target_date,
                priority: req.priority.unwrap_or(3),
                is_emergency_fund,
                notes: trim_optional_string(req.notes),
            })
            .await?;

        Ok(Self::build_progress_view(
            created,
            Vec::new(),
            &HashMap::new(),
            today_wib(),
        ))
    }

    pub async fn update_goal(
        &self,
        ctx: &WorkspaceAuthCtx,
        goal_id: Uuid,
        req: UpdateGoalRequest,
    ) -> AppResult<GoalProgressView> {
        // 1. Enforce writer RBAC and load existing goal strictly scoped to ctx.workspace_id.
        require_writer(ctx)?;
        let Some(existing) = self.repo.find_goal_by_id(ctx.workspace_id, goal_id).await? else {
            return Err(AppError::not_found(
                ErrorReason::NotFound,
                "Target tabungan tidak ditemukan pada Workspace ini",
            ));
        };

        // 2. Merge patch fields and validate numeric invariants.
        let name = match req.name {
            Some(raw) => {
                let trimmed = raw.trim().to_string();
                if trimmed.len() < 2 {
                    return Err(AppError::bad_request(
                        ErrorReason::ValidationError,
                        "Nama target tabungan minimal 2 karakter",
                    ));
                }
                trimmed
            }
            None => existing.name,
        };

        let target_amount = req.target_amount.unwrap_or(existing.target_amount);
        if target_amount <= Decimal::ZERO {
            return Err(AppError::bad_request(
                ErrorReason::ValidationError,
                "Target nominal tabungan harus lebih besar dari 0",
            ));
        }

        let planned_monthly_amount = req
            .planned_monthly_amount
            .unwrap_or(existing.planned_monthly_amount);
        if planned_monthly_amount < Decimal::ZERO {
            return Err(AppError::bad_request(
                ErrorReason::ValidationError,
                "Rencana setoran bulanan tidak boleh bernilai negatif",
            ));
        }

        let target_date = if req.clear_target_date.unwrap_or(false) {
            None
        } else {
            req.target_date.or(existing.target_date)
        };
        let priority = req.priority.unwrap_or(existing.priority);
        let is_emergency_fund = req.is_emergency_fund.unwrap_or(existing.is_emergency_fund);
        let status = req.status.unwrap_or(existing.status);
        let notes = match req.notes {
            Some(raw) => trim_optional_string(Some(raw)),
            None => existing.notes,
        };

        // 3. Enforce single active Emergency Fund goal invariant before persisting.
        if is_emergency_fund
            && status == SavingsGoalStatus::Active
            && self
                .repo
                .has_other_active_emergency_fund(ctx.workspace_id, Some(goal_id))
                .await?
        {
            return Err(AppError::conflict(
                ErrorReason::EmergencyFundGoalAlreadyExists,
                "Workspace ini sudah memiliki 1 target Dana Darurat yang aktif",
            ));
        }

        // 4. Persist update (if archiving, release virtual envelopes atomically).
        if status == SavingsGoalStatus::Archived {
            self.repo
                .archive_goal_and_release_allocations(ctx.workspace_id, goal_id)
                .await?;
            return self.get_goal(ctx, goal_id).await;
        }

        let updated = self
            .repo
            .update_goal(
                ctx.workspace_id,
                goal_id,
                UpdateGoalPatch {
                    name,
                    target_amount,
                    planned_monthly_amount,
                    target_date,
                    priority,
                    is_emergency_fund,
                    status,
                    notes,
                },
            )
            .await?;

        self.hydrate_goal_view(ctx.workspace_id, updated, today_wib())
            .await
    }

    pub async fn archive_goal(&self, ctx: &WorkspaceAuthCtx, goal_id: Uuid) -> AppResult<()> {
        // 1. Enforce writer RBAC and verify goal belongs to ctx.workspace_id.
        require_writer(ctx)?;
        let Some(_) = self.repo.find_goal_by_id(ctx.workspace_id, goal_id).await? else {
            return Err(AppError::not_found(
                ErrorReason::NotFound,
                "Target tabungan tidak ditemukan pada Workspace ini",
            ));
        };

        // 2. Archive goal and release all virtual envelope allocations back to free cash atomically.
        self.repo
            .archive_goal_and_release_allocations(ctx.workspace_id, goal_id)
            .await
    }
}
