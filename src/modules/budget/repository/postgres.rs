//! PostgreSQL implementation of `BudgetStore`.
//! Strictly parameterized SQLx queries; every workspace query enforces `WHERE workspace_id = $1`.
//! Delegates category and workspace-settings reads to existing repositories to eliminate duplication.

use rust_decimal::Decimal;
use sqlx::{FromRow, PgPool};
use time::{Date, OffsetDateTime};
use uuid::Uuid;

use crate::{
    domain::{budget::MonthlyBudget, category::Category, workspace::WorkspaceSettings},
    modules::{
        budget::ports::{BudgetStore, CategoryNetSpendRow, UpsertBudgetRecord},
        category::{ports::CategoryStore, repository::PostgresCategoryRepository},
        workspace::{ports::WorkspaceStore, repository::PostgresWorkspaceRepository},
    },
    pkg::{
        database::{map_sqlx_error, TxManager},
        error::AppResult,
    },
};

#[derive(Clone)]
pub struct PostgresBudgetRepository {
    db_pool: PgPool,
    category_repo: PostgresCategoryRepository,
    workspace_repo: PostgresWorkspaceRepository,
}

impl PostgresBudgetRepository {
    #[must_use]
    pub fn new(db_pool: PgPool, tx_manager: TxManager) -> Self {
        Self {
            category_repo: PostgresCategoryRepository::new(db_pool.clone()),
            workspace_repo: PostgresWorkspaceRepository::new(db_pool.clone(), tx_manager),
            db_pool,
        }
    }
}

#[derive(FromRow)]
struct MonthlyBudgetRow {
    id: Uuid,
    workspace_id: Uuid,
    category_id: Uuid,
    period_month: String,
    planned_amount: Decimal,
    notes: Option<String>,
    created_by: Uuid,
    created_at: OffsetDateTime,
    updated_at: OffsetDateTime,
}

#[derive(FromRow)]
struct NetSpendDbRow {
    category_id: Option<Uuid>,
    net_spent: Decimal,
}

fn map_budget_row(r: MonthlyBudgetRow) -> MonthlyBudget {
    MonthlyBudget {
        id: r.id,
        workspace_id: r.workspace_id,
        category_id: r.category_id,
        period_month: r.period_month.trim().to_string(),
        planned_amount: r.planned_amount,
        notes: r.notes,
        created_by: r.created_by,
        created_at: r.created_at,
        updated_at: r.updated_at,
    }
}

impl BudgetStore for PostgresBudgetRepository {
    async fn list_monthly_budgets(
        &self,
        workspace_id: Uuid,
        period_month: &str,
    ) -> AppResult<Vec<MonthlyBudget>> {
        let rows = sqlx::query_as::<_, MonthlyBudgetRow>(
            r#"
            SELECT
                id, workspace_id, category_id, period_month,
                planned_amount, notes, created_by, created_at, updated_at
            FROM monthly_budgets
            WHERE workspace_id = $1
              AND period_month = $2
            ORDER BY created_at ASC
            "#,
        )
        .bind(workspace_id)
        .bind(period_month)
        .fetch_all(&self.db_pool)
        .await
        .map_err(map_sqlx_error)?;

        Ok(rows.into_iter().map(map_budget_row).collect())
    }

    async fn has_budgets_for_period(
        &self,
        workspace_id: Uuid,
        period_month: &str,
    ) -> AppResult<bool> {
        let exists = sqlx::query_scalar::<_, bool>(
            r#"
            SELECT EXISTS (
                SELECT 1
                FROM monthly_budgets
                WHERE workspace_id = $1
                  AND period_month = $2
            )
            "#,
        )
        .bind(workspace_id)
        .bind(period_month)
        .fetch_one(&self.db_pool)
        .await
        .map_err(map_sqlx_error)?;

        Ok(exists)
    }

    async fn upsert_monthly_budgets(
        &self,
        workspace_id: Uuid,
        records: &[UpsertBudgetRecord],
    ) -> AppResult<Vec<MonthlyBudget>> {
        if records.is_empty() {
            return Ok(Vec::new());
        }

        let ids: Vec<Uuid> = records.iter().map(|r| r.id).collect();
        let cat_ids: Vec<Uuid> = records.iter().map(|r| r.category_id).collect();
        let periods: Vec<&str> = records.iter().map(|r| r.period_month.as_str()).collect();
        let amounts: Vec<Decimal> = records.iter().map(|r| r.planned_amount).collect();
        let notes: Vec<Option<&str>> = records.iter().map(|r| r.notes.as_deref()).collect();
        let creators: Vec<Uuid> = records.iter().map(|r| r.created_by).collect();

        let rows = sqlx::query_as::<_, MonthlyBudgetRow>(
            r#"
            INSERT INTO monthly_budgets (
                id, workspace_id, category_id, period_month,
                planned_amount, notes, created_by
            )
            SELECT
                u.id, $1, u.category_id, u.period_month,
                u.planned_amount, u.notes, u.created_by
            FROM UNNEST(
                $2::uuid[],
                $3::uuid[],
                $4::char(7)[],
                $5::numeric[],
                $6::text[],
                $7::uuid[]
            ) AS u(id, category_id, period_month, planned_amount, notes, created_by)
            ON CONFLICT (workspace_id, period_month, category_id)
            DO UPDATE SET
                planned_amount = EXCLUDED.planned_amount,
                notes          = EXCLUDED.notes,
                updated_at     = NOW()
            RETURNING
                id, workspace_id, category_id, period_month,
                planned_amount, notes, created_by, created_at, updated_at
            "#,
        )
        .bind(workspace_id)
        .bind(&ids)
        .bind(&cat_ids)
        .bind(&periods)
        .bind(&amounts)
        .bind(&notes)
        .bind(&creators)
        .fetch_all(&self.db_pool)
        .await
        .map_err(map_sqlx_error)?;

        Ok(rows.into_iter().map(map_budget_row).collect())
    }

    async fn delete_monthly_budget(
        &self,
        workspace_id: Uuid,
        period_month: &str,
        category_id: Uuid,
    ) -> AppResult<bool> {
        let res = sqlx::query(
            r#"
            DELETE FROM monthly_budgets
            WHERE workspace_id = $1
              AND period_month = $2
              AND category_id = $3
            "#,
        )
        .bind(workspace_id)
        .bind(period_month)
        .bind(category_id)
        .execute(&self.db_pool)
        .await
        .map_err(map_sqlx_error)?;

        Ok(res.rows_affected() > 0)
    }

    async fn list_workspace_categories(&self, workspace_id: Uuid) -> AppResult<Vec<Category>> {
        self.category_repo
            .list_categories(workspace_id, None, true)
            .await
    }

    async fn get_workspace_settings(&self, workspace_id: Uuid) -> AppResult<WorkspaceSettings> {
        Ok(self
            .workspace_repo
            .get_settings(workspace_id)
            .await?
            .unwrap_or_else(|| WorkspaceSettings::defaults_for(workspace_id)))
    }

    async fn sum_net_expense_by_category(
        &self,
        workspace_id: Uuid,
        date_from: Date,
        date_to: Date,
    ) -> AppResult<Vec<CategoryNetSpendRow>> {
        let rows = sqlx::query_as::<_, NetSpendDbRow>(
            r#"
            WITH expense_legs AS (
                SELECT t.category_id, t.amount AS net_amount
                FROM transactions t
                WHERE t.workspace_id = $1
                  AND t.deleted_at IS NULL
                  AND t.status = 'COMPLETED'
                  AND t.tx_type = 'EXPENSE'
                  AND t.is_split = FALSE
                  AND t.transaction_date BETWEEN $2 AND $3
                UNION ALL
                SELECT s.category_id, s.amount AS net_amount
                FROM transactions t
                INNER JOIN transaction_splits s
                    ON s.transaction_id = t.id AND s.workspace_id = t.workspace_id
                WHERE t.workspace_id = $1
                  AND t.deleted_at IS NULL
                  AND t.status = 'COMPLETED'
                  AND t.tx_type = 'EXPENSE'
                  AND t.is_split = TRUE
                  AND t.transaction_date BETWEEN $2 AND $3
                UNION ALL
                SELECT t.fee_category_id AS category_id, t.fee_amount AS net_amount
                FROM transactions t
                WHERE t.workspace_id = $1
                  AND t.deleted_at IS NULL
                  AND t.status = 'COMPLETED'
                  AND t.tx_type = 'TRANSFER'
                  AND t.fee_amount > 0
                  AND t.transaction_date BETWEEN $2 AND $3
                UNION ALL
                SELECT t.category_id, -t.amount AS net_amount
                FROM transactions t
                WHERE t.workspace_id = $1
                  AND t.deleted_at IS NULL
                  AND t.status = 'COMPLETED'
                  AND t.tx_type = 'REFUND'
                  AND t.transaction_date BETWEEN $2 AND $3
            )
            SELECT category_id, SUM(net_amount) AS net_spent
            FROM expense_legs
            GROUP BY category_id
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
            .map(|r| CategoryNetSpendRow {
                category_id: r.category_id,
                net_spent: r.net_spent,
            })
            .collect())
    }
}
