//! PostgreSQL implementation of `AnalyticsStore` (`FIN-501`).
//! Delegates budget, category, and settings reads to `PostgresBudgetRepository` (zero SQL duplication)
//! and executes 1 single SQL aggregation for the 12-month cashflow series.

use rust_decimal::Decimal;
use sqlx::{FromRow, PgPool};
use time::Date;
use uuid::Uuid;

use crate::{
    domain::{budget::MonthlyBudget, category::Category, workspace::WorkspaceSettings},
    modules::{
        analytics::ports::{AnalyticsStore, MonthlyCashflowRow},
        budget::{
            ports::{BudgetStore, CategoryNetSpendRow},
            repository::PostgresBudgetRepository,
        },
    },
    pkg::{
        database::{map_sqlx_error, TxManager},
        error::AppResult,
    },
};

#[derive(Clone)]
pub struct PostgresAnalyticsRepository {
    db_pool: PgPool,
    budget_repo: PostgresBudgetRepository,
}

impl PostgresAnalyticsRepository {
    #[must_use]
    pub fn new(db_pool: PgPool, tx_manager: TxManager) -> Self {
        Self {
            budget_repo: PostgresBudgetRepository::new(db_pool.clone(), tx_manager),
            db_pool,
        }
    }
}

#[derive(FromRow)]
struct MonthlyCashflowDbRow {
    period_month: String,
    total_income: Decimal,
    total_net_expense: Decimal,
}

impl AnalyticsStore for PostgresAnalyticsRepository {
    async fn get_workspace_settings(&self, workspace_id: Uuid) -> AppResult<WorkspaceSettings> {
        self.budget_repo.get_workspace_settings(workspace_id).await
    }

    async fn list_workspace_categories(&self, workspace_id: Uuid) -> AppResult<Vec<Category>> {
        self.budget_repo
            .list_workspace_categories(workspace_id)
            .await
    }

    async fn list_monthly_budgets(
        &self,
        workspace_id: Uuid,
        period_month: &str,
    ) -> AppResult<Vec<MonthlyBudget>> {
        self.budget_repo
            .list_monthly_budgets(workspace_id, period_month)
            .await
    }

    async fn sum_net_expense_by_category(
        &self,
        workspace_id: Uuid,
        date_from: Date,
        date_to: Date,
    ) -> AppResult<Vec<CategoryNetSpendRow>> {
        self.budget_repo
            .sum_net_expense_by_category(workspace_id, date_from, date_to)
            .await
    }

    async fn list_monthly_cashflows(
        &self,
        workspace_id: Uuid,
        date_from: Date,
        date_to: Date,
    ) -> AppResult<Vec<MonthlyCashflowRow>> {
        let rows = sqlx::query_as::<_, MonthlyCashflowDbRow>(
            r#"
            SELECT
                TO_CHAR(t.transaction_date, 'YYYY-MM') AS period_month,
                COALESCE(SUM(CASE WHEN t.tx_type = 'INCOME' THEN t.amount ELSE 0 END), 0) AS total_income,
                COALESCE(SUM(
                    CASE
                        WHEN t.tx_type = 'EXPENSE' THEN t.amount
                        WHEN t.tx_type = 'TRANSFER' THEN t.fee_amount
                        WHEN t.tx_type = 'REFUND' THEN -t.amount
                        ELSE 0
                    END
                ), 0) AS total_net_expense
            FROM transactions AS t
            WHERE t.workspace_id = $1
              AND t.deleted_at IS NULL
              AND t.status = 'COMPLETED'
              AND t.transaction_date BETWEEN $2 AND $3
            GROUP BY TO_CHAR(t.transaction_date, 'YYYY-MM')
            ORDER BY period_month ASC
            "#,
        )
        .bind(workspace_id)
        .bind(date_from)
        .bind(date_to)
        .fetch_all(&self.db_pool)
        .await
        .map_err(map_sqlx_error)?;

        Ok(rows
            .into_iter()
            .map(|r| MonthlyCashflowRow {
                period_month: r.period_month,
                total_income: r.total_income,
                total_net_expense: r.total_net_expense,
            })
            .collect())
    }
}
