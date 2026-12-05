//! Framework-agnostic persistence port (`BudgetStore`) for Monthly Budgets (`FIN-401`).

use std::future::Future;

use rust_decimal::Decimal;
use time::Date;
use uuid::Uuid;

use crate::{
    domain::{budget::MonthlyBudget, category::Category, workspace::WorkspaceSettings},
    pkg::error::AppResult,
};

#[derive(Debug, Clone)]
pub struct UpsertBudgetRecord {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub category_id: Uuid,
    pub period_month: String,
    pub planned_amount: Decimal,
    pub notes: Option<String>,
    pub created_by: Uuid,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CategoryNetSpendRow {
    pub category_id: Option<Uuid>,
    pub net_spent: Decimal,
}

pub trait BudgetStore: Send + Sync + Clone + 'static {
    fn list_monthly_budgets(
        &self,
        workspace_id: Uuid,
        period_month: &str,
    ) -> impl Future<Output = AppResult<Vec<MonthlyBudget>>> + Send;

    fn has_budgets_for_period(
        &self,
        workspace_id: Uuid,
        period_month: &str,
    ) -> impl Future<Output = AppResult<bool>> + Send;

    fn upsert_monthly_budgets(
        &self,
        workspace_id: Uuid,
        records: &[UpsertBudgetRecord],
    ) -> impl Future<Output = AppResult<Vec<MonthlyBudget>>> + Send;

    fn delete_monthly_budget(
        &self,
        workspace_id: Uuid,
        period_month: &str,
        category_id: Uuid,
    ) -> impl Future<Output = AppResult<bool>> + Send;

    fn list_workspace_categories(
        &self,
        workspace_id: Uuid,
    ) -> impl Future<Output = AppResult<Vec<Category>>> + Send;

    fn get_workspace_settings(
        &self,
        workspace_id: Uuid,
    ) -> impl Future<Output = AppResult<WorkspaceSettings>> + Send;

    fn sum_net_expense_by_category(
        &self,
        workspace_id: Uuid,
        date_from: Date,
        date_to: Date,
    ) -> impl Future<Output = AppResult<Vec<CategoryNetSpendRow>>> + Send;
}
