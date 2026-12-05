//! PostgreSQL implementation of `TransactionStore`.
//! Enforces strict ascending `account_id` `SELECT ... FOR UPDATE` row-locking (deadlock-free),
//! atomic `Idempotency-Key` replay inside the same DB transaction, and `WHERE workspace_id = $1` isolation.

use rust_decimal::Decimal;
use sqlx::{FromRow, PgConnection, PgPool};
use time::{Date, OffsetDateTime};
use uuid::Uuid;

use crate::{
    domain::{
        category::CategoryKind,
        transaction::{
            AdjustmentDirection, Transaction, TransactionSource, TransactionSplit,
            TransactionStatus, TransactionType,
        },
    },
    modules::transaction::ports::{
        AccountDelta, BalanceMutationPlan, CategoryLookup, IdempotencySpec, NewSplitItemRecord,
        NewTransactionRecord, TransactionMutationData, TransactionStore,
    },
    pkg::{
        database::{map_sqlx_error, TxManager},
        error::{AppError, AppResult, ErrorReason},
    },
};

const TX_SELECT_COLS: &str =
    "id, workspace_id, created_by, tx_type, status, transaction_date, posted_date, \
    account_id, destination_account_id, category_id, amount, adjustment_direction, \
    fee_amount, fee_category_id, description, raw_bank_description, notes, \
    payment_method, needs_category_review, is_split, is_micro_interest, \
    is_reimbursable, reimbursed_amount, refund_of_transaction_id, source_type, \
    deleted_at, created_at, updated_at";

#[derive(Clone)]
pub struct PostgresTransactionRepository {
    db_pool: PgPool,
    tx_manager: TxManager,
}

impl PostgresTransactionRepository {
    #[must_use]
    pub const fn new(db_pool: PgPool, tx_manager: TxManager) -> Self {
        Self {
            db_pool,
            tx_manager,
        }
    }
}

#[derive(FromRow)]
struct TransactionRow {
    id: Uuid,
    workspace_id: Uuid,
    created_by: Uuid,
    tx_type: String,
    status: String,
    transaction_date: Date,
    posted_date: Option<Date>,
    account_id: Uuid,
    destination_account_id: Option<Uuid>,
    category_id: Option<Uuid>,
    amount: Decimal,
    adjustment_direction: Option<String>,
    fee_amount: Decimal,
    fee_category_id: Option<Uuid>,
    description: String,
    raw_bank_description: Option<String>,
    notes: Option<String>,
    payment_method: Option<String>,
    needs_category_review: bool,
    is_split: bool,
    is_micro_interest: bool,
    is_reimbursable: bool,
    reimbursed_amount: Decimal,
    refund_of_transaction_id: Option<Uuid>,
    source_type: String,
    deleted_at: Option<OffsetDateTime>,
    created_at: OffsetDateTime,
    updated_at: OffsetDateTime,
}

#[derive(FromRow)]
struct CategoryKindRow {
    id: Uuid,
    kind: String,
}

#[derive(FromRow)]
struct IdempotencyRow {
    request_hash: String,
    status: String,
    response_body: Option<serde_json::Value>,
}

#[derive(FromRow)]
struct SplitRow {
    id: Uuid,
    workspace_id: Uuid,
    transaction_id: Uuid,
    category_id: Uuid,
    amount: Decimal,
    notes: Option<String>,
    is_reimbursable: bool,
    created_at: OffsetDateTime,
}

fn map_split_row(row: SplitRow) -> TransactionSplit {
    TransactionSplit {
        id: row.id,
        workspace_id: row.workspace_id,
        transaction_id: row.transaction_id,
        category_id: row.category_id,
        amount: row.amount,
        notes: row.notes,
        is_reimbursable: row.is_reimbursable,
        created_at: row.created_at,
    }
}

async fn insert_transaction_row(
    conn: &mut PgConnection,
    record: &NewTransactionRecord,
) -> AppResult<Transaction> {
    let d = &record.data;
    let insert_sql = format!(
        "INSERT INTO transactions ( \
            id, workspace_id, created_by, tx_type, status, transaction_date, posted_date, \
            account_id, destination_account_id, category_id, amount, adjustment_direction, \
            fee_amount, fee_category_id, description, notes, payment_method, \
            is_split, is_reimbursable, refund_of_transaction_id, source_type \
         ) VALUES ( \
            $1, $2, $3, $4, $5, $6, $7, \
            $8, $9, $10, $11, $12, \
            $13, $14, $15, $16, $17, \
            $18, $19, $20, $21 \
         ) RETURNING {TX_SELECT_COLS}"
    );
    let row = sqlx::query_as::<_, TransactionRow>(&insert_sql)
        .bind(record.id)
        .bind(record.workspace_id)
        .bind(record.created_by)
        .bind(d.tx_type.as_str())
        .bind(d.status.as_str())
        .bind(d.transaction_date)
        .bind(d.posted_date)
        .bind(d.account_id)
        .bind(d.destination_account_id)
        .bind(d.category_id)
        .bind(d.amount)
        .bind(d.adjustment_direction.map(AdjustmentDirection::as_str))
        .bind(d.fee_amount)
        .bind(d.fee_category_id)
        .bind(&d.description)
        .bind(&d.notes)
        .bind(&d.payment_method)
        .bind(record.is_split)
        .bind(record.is_reimbursable)
        .bind(record.refund_of_transaction_id)
        .bind(record.source_type.as_str())
        .fetch_one(&mut *conn)
        .await
        .map_err(map_sqlx_error)?;

    map_transaction_row(row)
}

fn map_transaction_row(row: TransactionRow) -> AppResult<Transaction> {
    let tx_type = TransactionType::parse(&row.tx_type)
        .ok_or_else(|| AppError::internal(format!("Unknown tx_type in DB: {}", row.tx_type)))?;
    let status = TransactionStatus::parse(&row.status)
        .ok_or_else(|| AppError::internal(format!("Unknown tx status in DB: {}", row.status)))?;
    let adjustment_direction = row
        .adjustment_direction
        .as_deref()
        .map(|d| {
            AdjustmentDirection::parse(d).ok_or_else(|| {
                AppError::internal(format!("Unknown adjustment_direction in DB: {d}"))
            })
        })
        .transpose()?;
    let source_type = TransactionSource::parse(&row.source_type).ok_or_else(|| {
        AppError::internal(format!("Unknown source_type in DB: {}", row.source_type))
    })?;

    Ok(Transaction {
        id: row.id,
        workspace_id: row.workspace_id,
        created_by: row.created_by,
        tx_type,
        status,
        transaction_date: row.transaction_date,
        posted_date: row.posted_date,
        account_id: row.account_id,
        destination_account_id: row.destination_account_id,
        category_id: row.category_id,
        amount: row.amount,
        adjustment_direction,
        fee_amount: row.fee_amount,
        fee_category_id: row.fee_category_id,
        description: row.description,
        raw_bank_description: row.raw_bank_description,
        notes: row.notes,
        payment_method: row.payment_method,
        needs_category_review: row.needs_category_review,
        is_split: row.is_split,
        is_micro_interest: row.is_micro_interest,
        is_reimbursable: row.is_reimbursable,
        reimbursed_amount: row.reimbursed_amount,
        refund_of_transaction_id: row.refund_of_transaction_id,
        source_type,
        deleted_at: row.deleted_at,
        created_at: row.created_at,
        updated_at: row.updated_at,
    })
}

/// Locks all affected active accounts in deterministic ascending UUID order (`ORDER BY id ASC FOR UPDATE`)
/// so concurrent bidirectional transfers never deadlock.
async fn lock_accounts_in_sorted_order(
    conn: &mut PgConnection,
    workspace_id: Uuid,
    sorted_ids: &[Uuid],
) -> AppResult<()> {
    if sorted_ids.is_empty() {
        return Ok(());
    }

    let locked_ids: Vec<Uuid> = sqlx::query_scalar(
        r#"
        SELECT id
        FROM accounts
        WHERE workspace_id = $1
          AND id = ANY($2::uuid[])
          AND deleted_at IS NULL
        ORDER BY id ASC
        FOR UPDATE
        "#,
    )
    .bind(workspace_id)
    .bind(sorted_ids)
    .fetch_all(&mut *conn)
    .await
    .map_err(map_sqlx_error)?;

    if locked_ids.len() != sorted_ids.len() {
        return Err(AppError::not_found(
            ErrorReason::NotFound,
            "Rekening yang dipilih tidak ditemukan atau sudah diarsipkan pada workspace ini",
        ));
    }
    Ok(())
}

async fn apply_balance_deltas(
    conn: &mut PgConnection,
    workspace_id: Uuid,
    deltas: &[AccountDelta],
) -> AppResult<()> {
    for entry in deltas {
        sqlx::query(
            r#"
            UPDATE accounts
            SET cached_balance = cached_balance + $3,
                updated_at = NOW()
            WHERE workspace_id = $1 AND id = $2
            "#,
        )
        .bind(workspace_id)
        .bind(entry.account_id)
        .bind(entry.delta)
        .execute(&mut *conn)
        .await
        .map_err(map_sqlx_error)?;
    }
    Ok(())
}

/// Attempts to claim an idempotency slot. Returns `Ok(Some(tx))` on safe replay of a previously
/// completed identical request, `Ok(None)` when newly claimed, or `Err(409)` on hash mismatch / in-flight race.
async fn claim_or_replay_idempotency(
    conn: &mut PgConnection,
    idem: &IdempotencySpec,
) -> AppResult<Option<Transaction>> {
    let inserted = sqlx::query(
        r#"
        INSERT INTO idempotency_keys (
            user_id, idempotency_key, endpoint, request_hash, status, expires_at
        )
        VALUES ($1, $2, $3, $4, 'IN_PROGRESS', NOW() + INTERVAL '24 hours')
        ON CONFLICT (user_id, idempotency_key) DO NOTHING
        "#,
    )
    .bind(idem.user_id)
    .bind(&idem.key)
    .bind(&idem.endpoint)
    .bind(&idem.request_hash)
    .execute(&mut *conn)
    .await
    .map_err(map_sqlx_error)?;

    if inserted.rows_affected() == 1 {
        return Ok(None);
    }

    let existing = sqlx::query_as::<_, IdempotencyRow>(
        r#"
        SELECT request_hash, status, response_body
        FROM idempotency_keys
        WHERE user_id = $1 AND idempotency_key = $2
        "#,
    )
    .bind(idem.user_id)
    .bind(&idem.key)
    .fetch_optional(&mut *conn)
    .await
    .map_err(map_sqlx_error)?
    .ok_or_else(|| {
        AppError::conflict(
            ErrorReason::DuplicateIdempotencyRequest,
            "Permintaan idempotensi sedang diproses, silakan coba sesaat lagi",
        )
    })?;

    if existing.request_hash != idem.request_hash {
        return Err(AppError::conflict(
            ErrorReason::DuplicateIdempotencyRequest,
            "Idempotency-Key sudah pernah digunakan untuk payload transaksi yang berbeda",
        ));
    }

    if existing.status == "COMPLETED" {
        if let Some(body) = existing.response_body {
            let replayed: Transaction = serde_json::from_value(body).map_err(|err| {
                AppError::internal(format!("Failed to deserialize idempotent response: {err}"))
            })?;
            return Ok(Some(replayed));
        }
    }

    Err(AppError::conflict(
        ErrorReason::DuplicateIdempotencyRequest,
        "Permintaan transaksi dengan Idempotency-Key ini sedang diproses",
    ))
}

impl TransactionStore for PostgresTransactionRepository {
    async fn find_category_kind(
        &self,
        workspace_id: Uuid,
        category_id: Uuid,
    ) -> AppResult<Option<CategoryLookup>> {
        let row = sqlx::query_as::<_, CategoryKindRow>(
            "SELECT id, kind FROM categories WHERE workspace_id = $1 AND id = $2 AND archived_at IS NULL",
        )
        .bind(workspace_id)
        .bind(category_id)
        .fetch_optional(&self.db_pool)
        .await
        .map_err(map_sqlx_error)?;

        row.map(|r| {
            let kind = CategoryKind::parse(&r.kind).ok_or_else(|| {
                AppError::internal(format!("Unknown category kind in DB: {}", r.kind))
            })?;
            Ok(CategoryLookup { id: r.id, kind })
        })
        .transpose()
    }

    async fn find_transaction_by_id(
        &self,
        workspace_id: Uuid,
        transaction_id: Uuid,
    ) -> AppResult<Option<Transaction>> {
        let sql = format!(
            "SELECT {TX_SELECT_COLS} FROM transactions WHERE workspace_id = $1 AND id = $2 AND deleted_at IS NULL"
        );
        let row = sqlx::query_as::<_, TransactionRow>(&sql)
            .bind(workspace_id)
            .bind(transaction_id)
            .fetch_optional(&self.db_pool)
            .await
            .map_err(map_sqlx_error)?;

        row.map(map_transaction_row).transpose()
    }

    async fn create_transaction_atomic(
        &self,
        record: NewTransactionRecord,
        plan: BalanceMutationPlan,
        idempotency: Option<IdempotencySpec>,
    ) -> AppResult<Transaction> {
        let mut tx = self.tx_manager.begin().await?;

        if let Some(ref idem) = idempotency {
            if let Some(replayed) = claim_or_replay_idempotency(tx.conn(), idem).await? {
                tx.commit().await?;
                return Ok(replayed);
            }
        }

        lock_accounts_in_sorted_order(
            tx.conn(),
            record.workspace_id,
            &plan.lock_account_ids_sorted,
        )
        .await?;
        apply_balance_deltas(tx.conn(), record.workspace_id, &plan.deltas).await?;

        let created = insert_transaction_row(tx.conn(), &record).await?;

        if let Some(ref idem) = idempotency {
            let body_json = serde_json::to_value(&created).map_err(|err| {
                AppError::internal(format!("Failed to serialize idempotent tx: {err}"))
            })?;
            sqlx::query(
                r#"
                UPDATE idempotency_keys
                SET status = 'COMPLETED', response_code = 201, response_body = $3
                WHERE user_id = $1 AND idempotency_key = $2
                "#,
            )
            .bind(idem.user_id)
            .bind(&idem.key)
            .bind(body_json)
            .execute(tx.conn())
            .await
            .map_err(map_sqlx_error)?;
        }

        tx.commit().await?;
        Ok(created)
    }

    async fn update_transaction_atomic(
        &self,
        workspace_id: Uuid,
        transaction_id: Uuid,
        updated: TransactionMutationData,
        plan: BalanceMutationPlan,
    ) -> AppResult<Transaction> {
        let mut tx = self.tx_manager.begin().await?;

        lock_accounts_in_sorted_order(tx.conn(), workspace_id, &plan.lock_account_ids_sorted)
            .await?;

        let update_sql = format!(
            "UPDATE transactions \
             SET tx_type = $3, status = $4, transaction_date = $5, posted_date = $6, \
                 account_id = $7, destination_account_id = $8, category_id = $9, amount = $10, \
                 adjustment_direction = $11, fee_amount = $12, fee_category_id = $13, \
                 description = $14, notes = $15, payment_method = $16, updated_at = NOW() \
             WHERE workspace_id = $1 AND id = $2 AND deleted_at IS NULL \
             RETURNING {TX_SELECT_COLS}"
        );
        let row = sqlx::query_as::<_, TransactionRow>(&update_sql)
            .bind(workspace_id)
            .bind(transaction_id)
            .bind(updated.tx_type.as_str())
            .bind(updated.status.as_str())
            .bind(updated.transaction_date)
            .bind(updated.posted_date)
            .bind(updated.account_id)
            .bind(updated.destination_account_id)
            .bind(updated.category_id)
            .bind(updated.amount)
            .bind(
                updated
                    .adjustment_direction
                    .map(AdjustmentDirection::as_str),
            )
            .bind(updated.fee_amount)
            .bind(updated.fee_category_id)
            .bind(&updated.description)
            .bind(&updated.notes)
            .bind(&updated.payment_method)
            .fetch_optional(tx.conn())
            .await
            .map_err(map_sqlx_error)?
            .ok_or_else(|| {
                AppError::not_found(ErrorReason::NotFound, "Transaksi tidak ditemukan")
            })?;

        apply_balance_deltas(tx.conn(), workspace_id, &plan.deltas).await?;

        tx.commit().await?;
        map_transaction_row(row)
    }

    async fn soft_delete_transaction_atomic(
        &self,
        workspace_id: Uuid,
        transaction_id: Uuid,
        plan: BalanceMutationPlan,
    ) -> AppResult<()> {
        let mut tx = self.tx_manager.begin().await?;

        lock_accounts_in_sorted_order(tx.conn(), workspace_id, &plan.lock_account_ids_sorted)
            .await?;

        let deleted = sqlx::query(
            r#"
            UPDATE transactions
            SET deleted_at = NOW(), updated_at = NOW()
            WHERE workspace_id = $1 AND id = $2 AND deleted_at IS NULL
            "#,
        )
        .bind(workspace_id)
        .bind(transaction_id)
        .execute(tx.conn())
        .await
        .map_err(map_sqlx_error)?;

        if deleted.rows_affected() == 0 {
            return Err(AppError::not_found(
                ErrorReason::NotFound,
                "Transaksi tidak ditemukan atau sudah dihapus",
            ));
        }

        apply_balance_deltas(tx.conn(), workspace_id, &plan.deltas).await?;
        tx.commit().await?;
        Ok(())
    }

    async fn sum_linked_refunds(
        &self,
        workspace_id: Uuid,
        original_tx_id: Uuid,
    ) -> AppResult<Decimal> {
        let total: Decimal = sqlx::query_scalar(
            r#"
            SELECT COALESCE(SUM(amount), 0)
            FROM transactions
            WHERE workspace_id = $1
              AND refund_of_transaction_id = $2
              AND tx_type = 'REFUND'
              AND deleted_at IS NULL
            "#,
        )
        .bind(workspace_id)
        .bind(original_tx_id)
        .fetch_one(&self.db_pool)
        .await
        .map_err(map_sqlx_error)?;
        Ok(total)
    }

    async fn create_split_transaction_atomic(
        &self,
        record: NewTransactionRecord,
        splits: Vec<NewSplitItemRecord>,
        plan: BalanceMutationPlan,
    ) -> AppResult<(Transaction, Vec<TransactionSplit>)> {
        let mut tx = self.tx_manager.begin().await?;

        lock_accounts_in_sorted_order(
            tx.conn(),
            record.workspace_id,
            &plan.lock_account_ids_sorted,
        )
        .await?;
        apply_balance_deltas(tx.conn(), record.workspace_id, &plan.deltas).await?;

        let parent = insert_transaction_row(tx.conn(), &record).await?;

        let count = splits.len();
        let mut ids = Vec::with_capacity(count);
        let mut cat_ids = Vec::with_capacity(count);
        let mut amounts = Vec::with_capacity(count);
        let mut notes: Vec<Option<String>> = Vec::with_capacity(count);
        let mut reimb_flags = Vec::with_capacity(count);
        for item in splits {
            ids.push(item.id);
            cat_ids.push(item.category_id);
            amounts.push(item.amount);
            notes.push(item.notes);
            reimb_flags.push(item.is_reimbursable);
        }

        let split_rows = sqlx::query_as::<_, SplitRow>(
            r#"
            INSERT INTO transaction_splits (
                id, workspace_id, transaction_id, category_id, amount, notes, is_reimbursable
            )
            SELECT u.id, $1, $2, u.cat_id, u.amount, u.notes, u.reimb
            FROM UNNEST($3::uuid[], $4::uuid[], $5::numeric[], $6::text[], $7::bool[])
                AS u(id, cat_id, amount, notes, reimb)
            RETURNING id, workspace_id, transaction_id, category_id, amount, notes, is_reimbursable, created_at
            "#,
        )
        .bind(record.workspace_id)
        .bind(parent.id)
        .bind(&ids)
        .bind(&cat_ids)
        .bind(&amounts)
        .bind(&notes)
        .bind(&reimb_flags)
        .fetch_all(tx.conn())
        .await
        .map_err(map_sqlx_error)?;

        tx.commit().await?;
        Ok((parent, split_rows.into_iter().map(map_split_row).collect()))
    }

    async fn list_splits_for_transaction(
        &self,
        workspace_id: Uuid,
        transaction_id: Uuid,
    ) -> AppResult<Vec<TransactionSplit>> {
        let rows = sqlx::query_as::<_, SplitRow>(
            r#"
            SELECT id, workspace_id, transaction_id, category_id, amount, notes, is_reimbursable, created_at
            FROM transaction_splits
            WHERE workspace_id = $1 AND transaction_id = $2
            ORDER BY id ASC
            "#,
        )
        .bind(workspace_id)
        .bind(transaction_id)
        .fetch_all(&self.db_pool)
        .await
        .map_err(map_sqlx_error)?;
        Ok(rows.into_iter().map(map_split_row).collect())
    }

    async fn settle_reimbursement_atomic(
        &self,
        original_tx_id: Uuid,
        settlement_record: NewTransactionRecord,
        settlement_amount: Decimal,
        plan: BalanceMutationPlan,
    ) -> AppResult<(Transaction, Transaction)> {
        let mut tx = self.tx_manager.begin().await?;
        let workspace_id = settlement_record.workspace_id;

        lock_accounts_in_sorted_order(tx.conn(), workspace_id, &plan.lock_account_ids_sorted)
            .await?;

        let update_sql = format!(
            "UPDATE transactions \
             SET reimbursed_amount = reimbursed_amount + $3, updated_at = NOW() \
             WHERE workspace_id = $1 AND id = $2 AND deleted_at IS NULL \
               AND is_reimbursable = TRUE AND reimbursed_amount + $3 <= amount \
             RETURNING {TX_SELECT_COLS}"
        );
        let updated_orig_row = sqlx::query_as::<_, TransactionRow>(&update_sql)
            .bind(workspace_id)
            .bind(original_tx_id)
            .bind(settlement_amount)
            .fetch_optional(tx.conn())
            .await
            .map_err(map_sqlx_error)?
            .ok_or_else(|| {
                AppError::unprocessable(
                    ErrorReason::ReimbursedExceedsTransactionAmount,
                    "Nominal pelunasan talangan melebihi sisa piutang transaksi asli",
                    None,
                )
            })?;

        apply_balance_deltas(tx.conn(), workspace_id, &plan.deltas).await?;
        let settlement_tx = insert_transaction_row(tx.conn(), &settlement_record).await?;

        tx.commit().await?;
        Ok((map_transaction_row(updated_orig_row)?, settlement_tx))
    }
}
