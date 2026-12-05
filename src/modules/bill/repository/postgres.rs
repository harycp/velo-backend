//! PostgreSQL implementation of `BillStore` (`FIN-403`).
//! Strictly parameterized SQLx queries; every workspace query enforces `WHERE workspace_id = $1`.

use rust_decimal::Decimal;
use sqlx::{FromRow, PgPool};
use time::{Date, OffsetDateTime};
use uuid::Uuid;

use crate::domain::bill::{BillFrequency, RecurringBill};
use crate::modules::bill::ports::{BillExpenseSample, BillStore, NewBillRecord, UpdateBillPatch};
use crate::pkg::database::map_sqlx_error;
use crate::pkg::error::{AppError, AppResult};

#[derive(Clone)]
pub struct PostgresBillRepository {
    db_pool: PgPool,
}

impl PostgresBillRepository {
    #[must_use]
    pub const fn new(db_pool: PgPool) -> Self {
        Self { db_pool }
    }
}

#[derive(FromRow)]
struct RecurringBillRow {
    id: Uuid,
    workspace_id: Uuid,
    created_by: Uuid,
    name: String,
    category_id: Option<Uuid>,
    account_id: Option<Uuid>,
    expected_amount: Decimal,
    frequency: String,
    due_day: i16,
    due_month: Option<i16>,
    match_pattern: Option<String>,
    auto_pay: bool,
    is_active: bool,
    notes: Option<String>,
    created_at: OffsetDateTime,
    updated_at: OffsetDateTime,
}

#[derive(FromRow)]
struct ExpenseSampleRow {
    id: Uuid,
    transaction_date: Date,
    amount: Decimal,
    description: String,
    raw_bank_description: Option<String>,
    category_id: Option<Uuid>,
    recurring_bill_id: Option<Uuid>,
}

fn map_bill_row(r: RecurringBillRow) -> AppResult<RecurringBill> {
    let frequency = BillFrequency::parse(&r.frequency).ok_or_else(|| {
        AppError::internal(format!("Unknown recurring_bill frequency: {}", r.frequency))
    })?;
    let due_day = u8::try_from(r.due_day)
        .map_err(|_| AppError::internal(format!("Invalid due_day in DB: {}", r.due_day)))?;
    let due_month = r
        .due_month
        .map(|m| {
            u8::try_from(m).map_err(|_| AppError::internal(format!("Invalid due_month in DB: {m}")))
        })
        .transpose()?;

    Ok(RecurringBill {
        id: r.id,
        workspace_id: r.workspace_id,
        created_by: r.created_by,
        name: r.name,
        category_id: r.category_id,
        account_id: r.account_id,
        expected_amount: r.expected_amount,
        frequency,
        due_day,
        due_month,
        match_pattern: r.match_pattern,
        auto_pay: r.auto_pay,
        is_active: r.is_active,
        notes: r.notes,
        created_at: r.created_at,
        updated_at: r.updated_at,
    })
}

impl BillStore for PostgresBillRepository {
    async fn create_bill(&self, record: NewBillRecord) -> AppResult<RecurringBill> {
        let row = sqlx::query_as::<_, RecurringBillRow>(
            r#"
            INSERT INTO recurring_bills (
                id, workspace_id, created_by, name, category_id, account_id,
                expected_amount, frequency, due_day, due_month, match_pattern,
                auto_pay, notes
            )
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13)
            RETURNING
                id, workspace_id, created_by, name, category_id, account_id,
                expected_amount, frequency, due_day, due_month, match_pattern,
                auto_pay, is_active, notes, created_at, updated_at
            "#,
        )
        .bind(record.id)
        .bind(record.workspace_id)
        .bind(record.created_by)
        .bind(record.name)
        .bind(record.category_id)
        .bind(record.account_id)
        .bind(record.expected_amount)
        .bind(record.frequency.as_str())
        .bind(i16::from(record.due_day))
        .bind(record.due_month.map(i16::from))
        .bind(record.match_pattern)
        .bind(record.auto_pay)
        .bind(record.notes)
        .fetch_one(&self.db_pool)
        .await
        .map_err(map_sqlx_error)?;

        map_bill_row(row)
    }

    async fn list_bills(
        &self,
        workspace_id: Uuid,
        include_inactive: bool,
    ) -> AppResult<Vec<RecurringBill>> {
        let rows = sqlx::query_as::<_, RecurringBillRow>(
            r#"
            SELECT
                id, workspace_id, created_by, name, category_id, account_id,
                expected_amount, frequency, due_day, due_month, match_pattern,
                auto_pay, is_active, notes, created_at, updated_at
            FROM recurring_bills
            WHERE workspace_id = $1
              AND ($2 OR is_active = TRUE)
            ORDER BY due_day ASC, name ASC
            "#,
        )
        .bind(workspace_id)
        .bind(include_inactive)
        .fetch_all(&self.db_pool)
        .await
        .map_err(map_sqlx_error)?;

        rows.into_iter().map(map_bill_row).collect()
    }

    async fn find_bill_by_id(
        &self,
        workspace_id: Uuid,
        bill_id: Uuid,
    ) -> AppResult<Option<RecurringBill>> {
        let row = sqlx::query_as::<_, RecurringBillRow>(
            r#"
            SELECT
                id, workspace_id, created_by, name, category_id, account_id,
                expected_amount, frequency, due_day, due_month, match_pattern,
                auto_pay, is_active, notes, created_at, updated_at
            FROM recurring_bills
            WHERE workspace_id = $1
              AND id = $2
            "#,
        )
        .bind(workspace_id)
        .bind(bill_id)
        .fetch_optional(&self.db_pool)
        .await
        .map_err(map_sqlx_error)?;

        row.map(map_bill_row).transpose()
    }

    async fn update_bill(
        &self,
        workspace_id: Uuid,
        bill_id: Uuid,
        patch: UpdateBillPatch,
    ) -> AppResult<RecurringBill> {
        let row = sqlx::query_as::<_, RecurringBillRow>(
            r#"
            UPDATE recurring_bills
            SET name            = $3,
                category_id     = $4,
                account_id      = $5,
                expected_amount = $6,
                frequency       = $7,
                due_day         = $8,
                due_month       = $9,
                match_pattern   = $10,
                auto_pay        = $11,
                is_active       = $12,
                notes           = $13,
                updated_at      = NOW()
            WHERE workspace_id = $1
              AND id = $2
            RETURNING
                id, workspace_id, created_by, name, category_id, account_id,
                expected_amount, frequency, due_day, due_month, match_pattern,
                auto_pay, is_active, notes, created_at, updated_at
            "#,
        )
        .bind(workspace_id)
        .bind(bill_id)
        .bind(patch.name)
        .bind(patch.category_id)
        .bind(patch.account_id)
        .bind(patch.expected_amount)
        .bind(patch.frequency.as_str())
        .bind(i16::from(patch.due_day))
        .bind(patch.due_month.map(i16::from))
        .bind(patch.match_pattern)
        .bind(patch.auto_pay)
        .bind(patch.is_active)
        .bind(patch.notes)
        .fetch_one(&self.db_pool)
        .await
        .map_err(map_sqlx_error)?;

        map_bill_row(row)
    }

    async fn deactivate_bill(&self, workspace_id: Uuid, bill_id: Uuid) -> AppResult<bool> {
        let res = sqlx::query(
            r#"
            UPDATE recurring_bills
            SET is_active  = FALSE,
                updated_at = NOW()
            WHERE workspace_id = $1
              AND id = $2
            "#,
        )
        .bind(workspace_id)
        .bind(bill_id)
        .execute(&self.db_pool)
        .await
        .map_err(map_sqlx_error)?;

        Ok(res.rows_affected() > 0)
    }

    async fn list_completed_expenses_in_range(
        &self,
        workspace_id: Uuid,
        date_from: Date,
        date_to: Date,
    ) -> AppResult<Vec<BillExpenseSample>> {
        let rows = sqlx::query_as::<_, ExpenseSampleRow>(
            r#"
            SELECT
                id, transaction_date, amount, description,
                raw_bank_description, category_id, recurring_bill_id
            FROM transactions
            WHERE workspace_id = $1
              AND deleted_at IS NULL
              AND status = 'COMPLETED'
              AND tx_type = 'EXPENSE'
              AND transaction_date BETWEEN $2 AND $3
            ORDER BY transaction_date ASC, created_at ASC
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
            .map(|r| BillExpenseSample {
                id: r.id,
                transaction_date: r.transaction_date,
                amount: r.amount,
                description: r.description,
                raw_bank_description: r.raw_bank_description,
                category_id: r.category_id,
                recurring_bill_id: r.recurring_bill_id,
            })
            .collect())
    }

    async fn verify_expense_category_exists(
        &self,
        workspace_id: Uuid,
        category_id: Uuid,
    ) -> AppResult<bool> {
        let exists = sqlx::query_scalar::<_, bool>(
            r#"
            SELECT EXISTS (
                SELECT 1
                FROM categories
                WHERE workspace_id = $1
                  AND id = $2
                  AND kind = 'EXPENSE'
                  AND archived_at IS NULL
            )
            "#,
        )
        .bind(workspace_id)
        .bind(category_id)
        .fetch_one(&self.db_pool)
        .await
        .map_err(map_sqlx_error)?;

        Ok(exists)
    }

    async fn verify_account_exists(&self, workspace_id: Uuid, account_id: Uuid) -> AppResult<bool> {
        let exists = sqlx::query_scalar::<_, bool>(
            r#"
            SELECT EXISTS (
                SELECT 1
                FROM accounts
                WHERE workspace_id = $1
                  AND id = $2
                  AND deleted_at IS NULL
            )
            "#,
        )
        .bind(workspace_id)
        .bind(account_id)
        .fetch_one(&self.db_pool)
        .await
        .map_err(map_sqlx_error)?;

        Ok(exists)
    }
}
