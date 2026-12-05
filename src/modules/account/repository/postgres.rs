//! PostgreSQL implementation of `AccountStore`.
//! Strictly parameterized SQLx queries; EVERY account and reconciliation query locks `WHERE workspace_id = $1`.

use rust_decimal::Decimal;
use sqlx::{FromRow, PgPool};
use time::{Date, OffsetDateTime};
use uuid::Uuid;

use crate::{
    domain::account::{Account, AccountReconciliation, AccountType},
    modules::account::ports::{
        AccountStore, NewAccountRecord, NewReconciliationRecord, UpdateAccountPatch,
    },
    pkg::{
        database::map_sqlx_error,
        error::{AppError, AppResult, ErrorReason},
    },
};

const PG_UNIQUE_VIOLATION: &str = "23505";

#[derive(Clone)]
pub struct PostgresAccountRepository {
    db_pool: PgPool,
}

impl PostgresAccountRepository {
    #[must_use]
    pub const fn new(db_pool: PgPool) -> Self {
        Self { db_pool }
    }
}

#[derive(FromRow)]
struct AccountRow {
    id: Uuid,
    workspace_id: Uuid,
    institution_code: String,
    parent_account_id: Option<Uuid>,
    name: String,
    account_type: String,
    account_number_clean: Option<String>,
    account_holder_name: Option<String>,
    opening_balance: Decimal,
    opening_balance_date: Date,
    cached_balance: Decimal,
    credit_limit: Option<Decimal>,
    notes: Option<String>,
    is_active: bool,
    deleted_at: Option<OffsetDateTime>,
    created_at: OffsetDateTime,
    updated_at: OffsetDateTime,
}

#[derive(FromRow)]
struct ReconciliationRow {
    id: Uuid,
    workspace_id: Uuid,
    account_id: Uuid,
    reconciled_by: Uuid,
    statement_date: Date,
    statement_balance: Decimal,
    ledger_balance: Decimal,
    discrepancy_amount: Decimal,
    notes: Option<String>,
    created_at: OffsetDateTime,
}

fn map_account_row(row: AccountRow) -> AppResult<Account> {
    let account_type = AccountType::parse(&row.account_type).ok_or_else(|| {
        AppError::internal(format!("Unknown account_type in DB: {}", row.account_type))
    })?;
    Ok(Account {
        id: row.id,
        workspace_id: row.workspace_id,
        institution_code: row.institution_code,
        parent_account_id: row.parent_account_id,
        name: row.name,
        account_type,
        account_number_clean: row.account_number_clean,
        account_holder_name: row.account_holder_name,
        opening_balance: row.opening_balance,
        opening_balance_date: row.opening_balance_date,
        cached_balance: row.cached_balance,
        credit_limit: row.credit_limit,
        notes: row.notes,
        is_active: row.is_active,
        deleted_at: row.deleted_at,
        created_at: row.created_at,
        updated_at: row.updated_at,
    })
}

fn map_reconciliation_row(row: ReconciliationRow) -> AccountReconciliation {
    AccountReconciliation {
        id: row.id,
        workspace_id: row.workspace_id,
        account_id: row.account_id,
        reconciled_by: row.reconciled_by,
        statement_date: row.statement_date,
        statement_balance: row.statement_balance,
        ledger_balance: row.ledger_balance,
        is_matched: row.discrepancy_amount.is_zero(),
        discrepancy_amount: row.discrepancy_amount,
        notes: row.notes,
        created_at: row.created_at,
    }
}

fn map_account_write_error(err: sqlx::Error) -> AppError {
    if let sqlx::Error::Database(ref db_err) = err {
        if db_err.code().as_deref() == Some(PG_UNIQUE_VIOLATION) {
            return AppError::conflict(
                ErrorReason::DuplicateAccountName,
                "Nama rekening sudah digunakan pada workspace ini",
            );
        }
    }
    map_sqlx_error(err)
}

impl AccountStore for PostgresAccountRepository {
    async fn institution_exists(&self, institution_code: &str) -> AppResult<bool> {
        sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM institutions WHERE code = $1 AND is_active = TRUE)",
        )
        .bind(institution_code)
        .fetch_one(&self.db_pool)
        .await
        .map_err(map_sqlx_error)
    }

    async fn create_account(&self, record: NewAccountRecord) -> AppResult<Account> {
        let row = sqlx::query_as::<_, AccountRow>(
            r#"
            INSERT INTO accounts (
                id, workspace_id, institution_code, parent_account_id, name, account_type,
                account_number_clean, account_holder_name, opening_balance, opening_balance_date,
                cached_balance, credit_limit, notes
            )
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13)
            RETURNING
                id, workspace_id, institution_code, parent_account_id, name, account_type,
                account_number_clean, account_holder_name, opening_balance, opening_balance_date,
                cached_balance, credit_limit, notes, is_active, deleted_at, created_at, updated_at
            "#,
        )
        .bind(record.id)
        .bind(record.workspace_id)
        .bind(&record.institution_code)
        .bind(record.parent_account_id)
        .bind(&record.name)
        .bind(record.account_type.as_str())
        .bind(&record.account_number_clean)
        .bind(&record.account_holder_name)
        .bind(record.opening_balance)
        .bind(record.opening_balance_date)
        .bind(record.cached_balance)
        .bind(record.credit_limit)
        .bind(&record.notes)
        .fetch_one(&self.db_pool)
        .await
        .map_err(map_account_write_error)?;

        map_account_row(row)
    }

    async fn list_accounts(
        &self,
        workspace_id: Uuid,
        include_inactive: bool,
        account_type: Option<AccountType>,
    ) -> AppResult<Vec<Account>> {
        let rows = sqlx::query_as::<_, AccountRow>(
            r#"
            SELECT
                id, workspace_id, institution_code, parent_account_id, name, account_type,
                account_number_clean, account_holder_name, opening_balance, opening_balance_date,
                cached_balance, credit_limit, notes, is_active, deleted_at, created_at, updated_at
            FROM accounts
            WHERE workspace_id = $1
              AND deleted_at IS NULL
              AND ($2 OR is_active = TRUE)
              AND ($3::varchar IS NULL OR account_type = $3)
            ORDER BY parent_account_id NULLS FIRST, created_at ASC
            "#,
        )
        .bind(workspace_id)
        .bind(include_inactive)
        .bind(account_type.map(AccountType::as_str))
        .fetch_all(&self.db_pool)
        .await
        .map_err(map_sqlx_error)?;

        rows.into_iter().map(map_account_row).collect()
    }

    async fn find_account_by_id(
        &self,
        workspace_id: Uuid,
        account_id: Uuid,
    ) -> AppResult<Option<Account>> {
        let row = sqlx::query_as::<_, AccountRow>(
            r#"
            SELECT
                id, workspace_id, institution_code, parent_account_id, name, account_type,
                account_number_clean, account_holder_name, opening_balance, opening_balance_date,
                cached_balance, credit_limit, notes, is_active, deleted_at, created_at, updated_at
            FROM accounts
            WHERE workspace_id = $1 AND id = $2 AND deleted_at IS NULL
            "#,
        )
        .bind(workspace_id)
        .bind(account_id)
        .fetch_optional(&self.db_pool)
        .await
        .map_err(map_sqlx_error)?;

        row.map(map_account_row).transpose()
    }

    async fn update_account(
        &self,
        workspace_id: Uuid,
        account_id: Uuid,
        patch: UpdateAccountPatch,
    ) -> AppResult<Account> {
        let (update_number, number_val) = match patch.account_number_clean {
            Some(inner) => (true, inner),
            None => (false, None),
        };
        let (update_holder, holder_val) = match patch.account_holder_name {
            Some(inner) => (true, inner),
            None => (false, None),
        };
        let (update_notes, notes_val) = match patch.notes {
            Some(inner) => (true, inner),
            None => (false, None),
        };

        let row = sqlx::query_as::<_, AccountRow>(
            r#"
            UPDATE accounts
            SET name = COALESCE($3, name),
                institution_code = COALESCE($4, institution_code),
                parent_account_id = COALESCE($5, parent_account_id),
                account_number_clean = CASE WHEN $6 THEN $7 ELSE account_number_clean END,
                account_holder_name = CASE WHEN $8 THEN $9 ELSE account_holder_name END,
                credit_limit = COALESCE($10, credit_limit),
                notes = CASE WHEN $11 THEN $12 ELSE notes END,
                is_active = COALESCE($13, is_active),
                updated_at = NOW()
            WHERE workspace_id = $1 AND id = $2 AND deleted_at IS NULL
            RETURNING
                id, workspace_id, institution_code, parent_account_id, name, account_type,
                account_number_clean, account_holder_name, opening_balance, opening_balance_date,
                cached_balance, credit_limit, notes, is_active, deleted_at, created_at, updated_at
            "#,
        )
        .bind(workspace_id)
        .bind(account_id)
        .bind(patch.name)
        .bind(patch.institution_code)
        .bind(patch.parent_account_id)
        .bind(update_number)
        .bind(number_val)
        .bind(update_holder)
        .bind(holder_val)
        .bind(patch.credit_limit)
        .bind(update_notes)
        .bind(notes_val)
        .bind(patch.is_active)
        .fetch_optional(&self.db_pool)
        .await
        .map_err(map_account_write_error)?
        .ok_or_else(|| AppError::not_found(ErrorReason::NotFound, "Rekening tidak ditemukan"))?;

        map_account_row(row)
    }

    async fn count_active_child_pockets(
        &self,
        workspace_id: Uuid,
        parent_account_id: Uuid,
    ) -> AppResult<i64> {
        sqlx::query_scalar(
            "SELECT COUNT(*) FROM accounts WHERE workspace_id = $1 AND parent_account_id = $2 AND deleted_at IS NULL",
        )
        .bind(workspace_id)
        .bind(parent_account_id)
        .fetch_one(&self.db_pool)
        .await
        .map_err(map_sqlx_error)
    }

    async fn archive_account(&self, workspace_id: Uuid, account_id: Uuid) -> AppResult<()> {
        let res = sqlx::query(
            "UPDATE accounts SET is_active = FALSE, deleted_at = NOW(), updated_at = NOW() WHERE workspace_id = $1 AND id = $2 AND deleted_at IS NULL",
        )
        .bind(workspace_id)
        .bind(account_id)
        .execute(&self.db_pool)
        .await
        .map_err(map_sqlx_error)?;

        if res.rows_affected() == 0 {
            return Err(AppError::not_found(
                ErrorReason::NotFound,
                "Rekening tidak ditemukan",
            ));
        }
        Ok(())
    }

    async fn create_reconciliation(
        &self,
        record: NewReconciliationRecord,
    ) -> AppResult<AccountReconciliation> {
        let row = sqlx::query_as::<_, ReconciliationRow>(
            r#"
            INSERT INTO account_reconciliations (
                id, workspace_id, account_id, reconciled_by, statement_date,
                statement_balance, ledger_balance, discrepancy_amount, notes
            )
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)
            RETURNING
                id, workspace_id, account_id, reconciled_by, statement_date,
                statement_balance, ledger_balance, discrepancy_amount, notes, created_at
            "#,
        )
        .bind(record.id)
        .bind(record.workspace_id)
        .bind(record.account_id)
        .bind(record.reconciled_by)
        .bind(record.statement_date)
        .bind(record.statement_balance)
        .bind(record.ledger_balance)
        .bind(record.discrepancy_amount)
        .bind(&record.notes)
        .fetch_one(&self.db_pool)
        .await
        .map_err(map_sqlx_error)?;

        Ok(map_reconciliation_row(row))
    }

    async fn list_reconciliations(
        &self,
        workspace_id: Uuid,
        account_id: Uuid,
    ) -> AppResult<Vec<AccountReconciliation>> {
        let rows = sqlx::query_as::<_, ReconciliationRow>(
            r#"
            SELECT
                id, workspace_id, account_id, reconciled_by, statement_date,
                statement_balance, ledger_balance, discrepancy_amount, notes, created_at
            FROM account_reconciliations
            WHERE workspace_id = $1 AND account_id = $2
            ORDER BY statement_date DESC, created_at DESC
            "#,
        )
        .bind(workspace_id)
        .bind(account_id)
        .fetch_all(&self.db_pool)
        .await
        .map_err(map_sqlx_error)?;

        Ok(rows.into_iter().map(map_reconciliation_row).collect())
    }
}
