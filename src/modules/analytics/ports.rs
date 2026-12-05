//! Framework-agnostic persistence port (`AnalyticsStore`) for 12-month cashflow & category
//! realizations (`FIN-501`). Complements Bill, Goal, Investment, and NetWorth usecases.

use std::future::Future;

use rust_decimal::Decimal;
use time::Date;
use uuid::Uuid;

use crate::{
    domain::{budget::MonthlyBudget, category::Category, workspace::WorkspaceSettings},
    modules::budget::ports::CategoryNetSpendRow,
    pkg::error::AppResult,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MonthlyCashflowRow {
    pub period_month: String,
    pub total_income: Decimal,
    pub total_net_expense: Decimal,
}

pub trait AnalyticsStore: Send + Sync + Clone + 'static {
    fn get_workspace_settings(
        &self,
        workspace_id: Uuid,
    ) -> impl Future<Output = AppResult<WorkspaceSettings>> + Send;

    fn list_workspace_categories(
        &self,
        workspace_id: Uuid,
    ) -> impl Future<Output = AppResult<Vec<Category>>> + Send;

    fn list_monthly_budgets(
        &self,
        workspace_id: Uuid,
        period_month: &str,
    ) -> impl Future<Output = AppResult<Vec<MonthlyBudget>>> + Send;

    fn sum_net_expense_by_category(
        &self,
        workspace_id: Uuid,
        date_from: Date,
        date_to: Date,
    ) -> impl Future<Output = AppResult<Vec<CategoryNetSpendRow>>> + Send;

    fn list_monthly_cashflows(
        &self,
        workspace_id: Uuid,
        date_from: Date,
        date_to: Date,
    ) -> impl Future<Output = AppResult<Vec<MonthlyCashflowRow>>> + Send;
}
