//! Framework-agnostic persistence port (`GoalStore`) for Savings Goals
//! and Virtual Account Envelopes (`FIN-402`).

use std::future::Future;

use rust_decimal::Decimal;
use time::{Date, OffsetDateTime};
use uuid::Uuid;

use crate::{
    domain::{
        account::Account,
        goal::{SavingsGoal, SavingsGoalStatus},
    },
    pkg::error::AppResult,
};

#[derive(Debug, Clone)]
pub struct NewGoalRecord {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub created_by: Uuid,
    pub name: String,
    pub target_amount: Decimal,
    pub planned_monthly_amount: Decimal,
    pub target_date: Option<Date>,
    pub priority: i16,
    pub is_emergency_fund: bool,
    pub notes: Option<String>,
}

#[derive(Debug, Clone)]
pub struct UpdateGoalPatch {
    pub name: String,
    pub target_amount: Decimal,
    pub planned_monthly_amount: Decimal,
    pub target_date: Option<Date>,
    pub priority: i16,
    pub is_emergency_fund: bool,
    pub status: SavingsGoalStatus,
    pub notes: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GoalAllocationRecord {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub goal_id: Uuid,
    pub account_id: Uuid,
    pub allocated_amount: Decimal,
    pub notes: Option<String>,
    pub updated_at: OffsetDateTime,
}

pub trait GoalStore: Send + Sync + Clone + 'static {
    fn create_goal(
        &self,
        record: NewGoalRecord,
    ) -> impl Future<Output = AppResult<SavingsGoal>> + Send;

    fn list_goals(
        &self,
        workspace_id: Uuid,
        include_archived: bool,
    ) -> impl Future<Output = AppResult<Vec<SavingsGoal>>> + Send;

    fn find_goal_by_id(
        &self,
        workspace_id: Uuid,
        goal_id: Uuid,
    ) -> impl Future<Output = AppResult<Option<SavingsGoal>>> + Send;

    fn has_other_active_emergency_fund(
        &self,
        workspace_id: Uuid,
        exclude_goal_id: Option<Uuid>,
    ) -> impl Future<Output = AppResult<bool>> + Send;

    fn update_goal(
        &self,
        workspace_id: Uuid,
        goal_id: Uuid,
        patch: UpdateGoalPatch,
    ) -> impl Future<Output = AppResult<SavingsGoal>> + Send;

    fn archive_goal_and_release_allocations(
        &self,
        workspace_id: Uuid,
        goal_id: Uuid,
    ) -> impl Future<Output = AppResult<()>> + Send;

    fn list_allocations_by_workspace(
        &self,
        workspace_id: Uuid,
    ) -> impl Future<Output = AppResult<Vec<GoalAllocationRecord>>> + Send;

    fn list_allocations_for_goal(
        &self,
        workspace_id: Uuid,
        goal_id: Uuid,
    ) -> impl Future<Output = AppResult<Vec<GoalAllocationRecord>>> + Send;

    fn list_workspace_accounts(
        &self,
        workspace_id: Uuid,
    ) -> impl Future<Output = AppResult<Vec<Account>>> + Send;

    fn upsert_allocation_atomic(
        &self,
        workspace_id: Uuid,
        goal_id: Uuid,
        account_id: Uuid,
        allocated_amount: Decimal,
        notes: Option<String>,
    ) -> impl Future<Output = AppResult<()>> + Send;
}
