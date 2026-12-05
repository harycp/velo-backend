//! PostgreSQL implementation of `GoalStore` (`FIN-402`).
//! Enforces strict workspace isolation (`WHERE workspace_id = $1`) and `FOR UPDATE` row locking
//! on bank accounts during virtual envelope allocation so `SUM(allocated) <= cached_balance`
//! holds even under concurrent requests.

use rust_decimal::Decimal;
use sqlx::{FromRow, PgPool};
use time::{Date, OffsetDateTime};
use uuid::Uuid;

use crate::{
    domain::{
        account::{Account, AccountType},
        goal::{SavingsGoal, SavingsGoalStatus},
    },
    modules::{
        account::{ports::AccountStore, repository::PostgresAccountRepository},
        goal::ports::{GoalAllocationRecord, GoalStore, NewGoalRecord, UpdateGoalPatch},
    },
    pkg::{
        database::{map_sqlx_error, TxManager},
        error::{AppError, AppResult, ErrorReason},
    },
};

const PG_UNIQUE_VIOLATION: &str = "23505";

#[derive(Clone)]
pub struct PostgresGoalRepository {
    db_pool: PgPool,
    tx_manager: TxManager,
    account_repo: PostgresAccountRepository,
}

impl PostgresGoalRepository {
    #[must_use]
    pub fn new(db_pool: PgPool, tx_manager: TxManager) -> Self {
        Self {
            account_repo: PostgresAccountRepository::new(db_pool.clone()),
            db_pool,
            tx_manager,
        }
    }
}

#[derive(FromRow)]
struct SavingsGoalRow {
    id: Uuid,
    workspace_id: Uuid,
    created_by: Uuid,
    name: String,
    target_amount: Decimal,
    planned_monthly_amount: Decimal,
    target_date: Option<Date>,
    priority: i16,
    is_emergency_fund: bool,
    status: String,
    notes: Option<String>,
    created_at: OffsetDateTime,
    updated_at: OffsetDateTime,
}

#[derive(FromRow)]
struct GoalAllocationRow {
    id: Uuid,
    workspace_id: Uuid,
    goal_id: Uuid,
    account_id: Uuid,
    allocated_amount: Decimal,
    notes: Option<String>,
    updated_at: OffsetDateTime,
}

#[derive(FromRow)]
struct LockedAccountBalanceRow {
    name: String,
    account_type: String,
    cached_balance: Decimal,
    is_active: bool,
    deleted_at: Option<OffsetDateTime>,
}

fn map_goal_row(r: SavingsGoalRow) -> AppResult<SavingsGoal> {
    let status = SavingsGoalStatus::parse(&r.status).ok_or_else(|| {
        AppError::internal(format!("Unknown savings_goal status in DB: {}", r.status))
    })?;
    Ok(SavingsGoal {
        id: r.id,
        workspace_id: r.workspace_id,
        created_by: r.created_by,
        name: r.name,
        target_amount: r.target_amount,
        planned_monthly_amount: r.planned_monthly_amount,
        target_date: r.target_date,
        priority: r.priority,
        is_emergency_fund: r.is_emergency_fund,
        status,
        notes: r.notes,
        created_at: r.created_at,
        updated_at: r.updated_at,
    })
}

fn map_allocation_row(r: GoalAllocationRow) -> GoalAllocationRecord {
    GoalAllocationRecord {
        id: r.id,
        workspace_id: r.workspace_id,
        goal_id: r.goal_id,
        account_id: r.account_id,
        allocated_amount: r.allocated_amount,
        notes: r.notes,
        updated_at: r.updated_at,
    }
}

fn map_goal_write_error(err: sqlx::Error) -> AppError {
    if let sqlx::Error::Database(ref db_err) = err {
        if db_err.code().as_deref() == Some(PG_UNIQUE_VIOLATION) {
            if let Some(constraint) = db_err.constraint() {
                if constraint.contains("emergency") {
                    return AppError::conflict(
                        ErrorReason::EmergencyFundGoalAlreadyExists,
                        "Workspace ini sudah memiliki 1 target Dana Darurat yang aktif",
                    );
                }
                if constraint.contains("name") {
                    return AppError::conflict(
                        ErrorReason::Conflict,
                        "Nama target tabungan sudah digunakan pada Workspace ini",
                    );
                }
            }
        }
    }
    map_sqlx_error(err)
}

impl GoalStore for PostgresGoalRepository {
    async fn create_goal(&self, record: NewGoalRecord) -> AppResult<SavingsGoal> {
        let row = sqlx::query_as::<_, SavingsGoalRow>(
            r#"
            INSERT INTO savings_goals (
                id, workspace_id, created_by, name, target_amount,
                planned_monthly_amount, target_date, priority, is_emergency_fund, notes
            )
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)
            RETURNING
                id, workspace_id, created_by, name, target_amount,
                planned_monthly_amount, target_date, priority, is_emergency_fund,
                status, notes, created_at, updated_at
            "#,
        )
        .bind(record.id)
        .bind(record.workspace_id)
        .bind(record.created_by)
        .bind(record.name)
        .bind(record.target_amount)
        .bind(record.planned_monthly_amount)
        .bind(record.target_date)
        .bind(record.priority)
        .bind(record.is_emergency_fund)
        .bind(record.notes)
        .fetch_one(&self.db_pool)
        .await
        .map_err(map_goal_write_error)?;

        map_goal_row(row)
    }

    async fn list_goals(
        &self,
        workspace_id: Uuid,
        include_archived: bool,
    ) -> AppResult<Vec<SavingsGoal>> {
        let rows = sqlx::query_as::<_, SavingsGoalRow>(
            r#"
            SELECT
                id, workspace_id, created_by, name, target_amount,
                planned_monthly_amount, target_date, priority, is_emergency_fund,
                status, notes, created_at, updated_at
            FROM savings_goals
            WHERE workspace_id = $1
              AND ($2 OR status <> 'ARCHIVED')
            ORDER BY
                CASE status WHEN 'ACTIVE' THEN 0 WHEN 'COMPLETED' THEN 1 ELSE 2 END ASC,
                is_emergency_fund DESC,
                priority ASC,
                created_at ASC
            "#,
        )
        .bind(workspace_id)
        .bind(include_archived)
        .fetch_all(&self.db_pool)
        .await
        .map_err(map_sqlx_error)?;

        rows.into_iter().map(map_goal_row).collect()
    }

    async fn find_goal_by_id(
        &self,
        workspace_id: Uuid,
        goal_id: Uuid,
    ) -> AppResult<Option<SavingsGoal>> {
        let row = sqlx::query_as::<_, SavingsGoalRow>(
            r#"
            SELECT
                id, workspace_id, created_by, name, target_amount,
                planned_monthly_amount, target_date, priority, is_emergency_fund,
                status, notes, created_at, updated_at
            FROM savings_goals
            WHERE workspace_id = $1
              AND id = $2
            "#,
        )
        .bind(workspace_id)
        .bind(goal_id)
        .fetch_optional(&self.db_pool)
        .await
        .map_err(map_sqlx_error)?;

        row.map(map_goal_row).transpose()
    }

    async fn has_other_active_emergency_fund(
        &self,
        workspace_id: Uuid,
        exclude_goal_id: Option<Uuid>,
    ) -> AppResult<bool> {
        let exists = sqlx::query_scalar::<_, bool>(
            r#"
            SELECT EXISTS (
                SELECT 1
                FROM savings_goals
                WHERE workspace_id = $1
                  AND is_emergency_fund = TRUE
                  AND status = 'ACTIVE'
                  AND ($2::uuid IS NULL OR id <> $2)
            )
            "#,
        )
        .bind(workspace_id)
        .bind(exclude_goal_id)
        .fetch_one(&self.db_pool)
        .await
        .map_err(map_sqlx_error)?;

        Ok(exists)
    }

    async fn update_goal(
        &self,
        workspace_id: Uuid,
        goal_id: Uuid,
        patch: UpdateGoalPatch,
    ) -> AppResult<SavingsGoal> {
        let row = sqlx::query_as::<_, SavingsGoalRow>(
            r#"
            UPDATE savings_goals
            SET name                   = $3,
                target_amount          = $4,
                planned_monthly_amount = $5,
                target_date            = $6,
                priority               = $7,
                is_emergency_fund      = $8,
                status                 = $9,
                notes                  = $10,
                updated_at             = NOW()
            WHERE workspace_id = $1
              AND id = $2
            RETURNING
                id, workspace_id, created_by, name, target_amount,
                planned_monthly_amount, target_date, priority, is_emergency_fund,
                status, notes, created_at, updated_at
            "#,
        )
        .bind(workspace_id)
        .bind(goal_id)
        .bind(patch.name)
        .bind(patch.target_amount)
        .bind(patch.planned_monthly_amount)
        .bind(patch.target_date)
        .bind(patch.priority)
        .bind(patch.is_emergency_fund)
        .bind(patch.status.as_str())
        .bind(patch.notes)
        .fetch_one(&self.db_pool)
        .await
        .map_err(map_goal_write_error)?;

        map_goal_row(row)
    }

    async fn archive_goal_and_release_allocations(
        &self,
        workspace_id: Uuid,
        goal_id: Uuid,
    ) -> AppResult<()> {
        let mut tx = self.tx_manager.begin().await?;

        sqlx::query(
            r#"
            DELETE FROM goal_allocations
            WHERE workspace_id = $1
              AND goal_id = $2
            "#,
        )
        .bind(workspace_id)
        .bind(goal_id)
        .execute(tx.conn())
        .await
        .map_err(map_sqlx_error)?;

        sqlx::query(
            r#"
            UPDATE savings_goals
            SET status     = 'ARCHIVED',
                updated_at = NOW()
            WHERE workspace_id = $1
              AND id = $2
            "#,
        )
        .bind(workspace_id)
        .bind(goal_id)
        .execute(tx.conn())
        .await
        .map_err(map_sqlx_error)?;

        tx.commit().await
    }

    async fn list_allocations_by_workspace(
        &self,
        workspace_id: Uuid,
    ) -> AppResult<Vec<GoalAllocationRecord>> {
        let rows = sqlx::query_as::<_, GoalAllocationRow>(
            r#"
            SELECT
                ga.id, ga.workspace_id, ga.goal_id, ga.account_id,
                ga.allocated_amount, ga.notes, ga.updated_at
            FROM goal_allocations ga
            INNER JOIN savings_goals g
                ON g.id = ga.goal_id AND g.workspace_id = ga.workspace_id
            WHERE ga.workspace_id = $1
              AND g.status <> 'ARCHIVED'
            ORDER BY ga.allocated_amount DESC
            "#,
        )
        .bind(workspace_id)
        .fetch_all(&self.db_pool)
        .await
        .map_err(map_sqlx_error)?;

        Ok(rows.into_iter().map(map_allocation_row).collect())
    }

    async fn list_allocations_for_goal(
        &self,
        workspace_id: Uuid,
        goal_id: Uuid,
    ) -> AppResult<Vec<GoalAllocationRecord>> {
        let rows = sqlx::query_as::<_, GoalAllocationRow>(
            r#"
            SELECT
                id, workspace_id, goal_id, account_id,
                allocated_amount, notes, updated_at
            FROM goal_allocations
            WHERE workspace_id = $1
              AND goal_id = $2
            ORDER BY allocated_amount DESC
            "#,
        )
        .bind(workspace_id)
        .bind(goal_id)
        .fetch_all(&self.db_pool)
        .await
        .map_err(map_sqlx_error)?;

        Ok(rows.into_iter().map(map_allocation_row).collect())
    }

    async fn list_workspace_accounts(&self, workspace_id: Uuid) -> AppResult<Vec<Account>> {
        self.account_repo
            .list_accounts(workspace_id, true, None)
            .await
    }

    async fn upsert_allocation_atomic(
        &self,
        workspace_id: Uuid,
        goal_id: Uuid,
        account_id: Uuid,
        allocated_amount: Decimal,
        notes: Option<String>,
    ) -> AppResult<()> {
        let mut tx = self.tx_manager.begin().await?;

        // 1. Lock target bank/cash account row `FOR UPDATE` to serialize concurrent envelope writes.
        let Some(acct) = sqlx::query_as::<_, LockedAccountBalanceRow>(
            r#"
            SELECT name, account_type, cached_balance, is_active, deleted_at
            FROM accounts
            WHERE workspace_id = $1
              AND id = $2
            FOR UPDATE
            "#,
        )
        .bind(workspace_id)
        .bind(account_id)
        .fetch_optional(tx.conn())
        .await
        .map_err(map_sqlx_error)?
        else {
            return Err(AppError::not_found(
                ErrorReason::NotFound,
                "Rekening penampung tidak ditemukan pada Workspace ini",
            ));
        };

        if acct.deleted_at.is_some() || !acct.is_active {
            return Err(AppError::unprocessable(
                ErrorReason::ValidationError,
                format!(
                    "Rekening '{}' tidak aktif dan tidak dapat dipakai sebagai amplop virtual",
                    acct.name
                ),
                None,
            ));
        }

        let acct_type = AccountType::parse(&acct.account_type).ok_or_else(|| {
            AppError::internal(format!("Unknown account_type in DB: {}", acct.account_type))
        })?;
        if !acct_type.is_liquid_cash() {
            return Err(AppError::unprocessable(
                ErrorReason::ValidationError,
                format!(
                    "Rekening '{}' bertipe liabilitas ({}) dan tidak dapat dipakai untuk amplop tabungan",
                    acct.name,
                    acct_type.as_str()
                ),
                None,
            ));
        }

        // 2. Zero amount removes this goal's virtual envelope on the account cleanly.
        if allocated_amount.is_zero() {
            sqlx::query(
                r#"
                DELETE FROM goal_allocations
                WHERE workspace_id = $1
                  AND goal_id = $2
                  AND account_id = $3
                "#,
            )
            .bind(workspace_id)
            .bind(goal_id)
            .bind(account_id)
            .execute(tx.conn())
            .await
            .map_err(map_sqlx_error)?;

            return tx.commit().await;
        }

        // 3. Sum existing allocations on this account across all other non-archived goals and enforce cap.
        let other_allocated = sqlx::query_scalar::<_, Decimal>(
            r#"
            SELECT COALESCE(SUM(ga.allocated_amount), 0)
            FROM goal_allocations ga
            INNER JOIN savings_goals g
                ON g.id = ga.goal_id AND g.workspace_id = ga.workspace_id
            WHERE ga.workspace_id = $1
              AND ga.account_id = $2
              AND ga.goal_id <> $3
              AND g.status <> 'ARCHIVED'
            "#,
        )
        .bind(workspace_id)
        .bind(account_id)
        .bind(goal_id)
        .fetch_one(tx.conn())
        .await
        .map_err(map_sqlx_error)?;

        let available = (acct.cached_balance - other_allocated).max(Decimal::ZERO);
        if other_allocated + allocated_amount > acct.cached_balance {
            return Err(AppError::unprocessable(
                ErrorReason::GoalAllocationExceedsAccountBalance,
                format!(
                    "Total alokasi virtual melebihi saldo aktual rekening '{}' (saldo tersedia untuk amplop: Rp {})",
                    acct.name,
                    available.normalize()
                ),
                None,
            ));
        }

        // 4. Upsert the `(goal_id, account_id)` virtual envelope inside the same ACID transaction.
        sqlx::query(
            r#"
            INSERT INTO goal_allocations (
                id, workspace_id, goal_id, account_id, allocated_amount, notes
            )
            VALUES ($1, $2, $3, $4, $5, $6)
            ON CONFLICT (workspace_id, goal_id, account_id)
            DO UPDATE SET
                allocated_amount = EXCLUDED.allocated_amount,
                notes            = EXCLUDED.notes,
                updated_at       = NOW()
            "#,
        )
        .bind(Uuid::now_v7())
        .bind(workspace_id)
        .bind(goal_id)
        .bind(account_id)
        .bind(allocated_amount)
        .bind(notes)
        .execute(tx.conn())
        .await
        .map_err(map_sqlx_error)?;

        tx.commit().await
    }
}
