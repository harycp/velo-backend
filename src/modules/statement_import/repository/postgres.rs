//! PostgreSQL persistence adapter for Bank Statement Ingestion (`FIN-305` / `FIN-306`).
//! - Delegates read-only workspace lookups to existing repositories (zero duplicated SQL).
//! - Uses single round-trip PostgreSQL `UNNEST` queries for bulk staging inserts, batch staging
//!   row updates, bulk ledger transaction inserts, `MERGE_TRANSFER` upgrades, balance deltas,
//!   and learned rule upserts inside 1 ACID transaction.
//! - Every workspace query strictly enforces `WHERE workspace_id = $1` (Anti-IDOR).

use std::collections::HashSet;

use rust_decimal::Decimal;
use sqlx::{FromRow, PgConnection, PgPool};
use time::{Date, OffsetDateTime};
use uuid::Uuid;

use crate::{
    domain::{
        account::Account,
        category::{CategorizationRule, Category},
        common::{GlobalMerchantRule, Institution, InstitutionKind, MerchantMatchOperator},
        statement_import::{
            CommitBatchResponse, ExistingTransactionCandidate, ImportBatch, ImportBatchStatus,
            ImportStagingRow, StagingMatchKind, StagingResolutionAction, StatementDirection,
            StatementFileFormat,
        },
        transaction::TransactionType,
        workspace::WorkspaceSettings,
    },
    modules::{
        account::{ports::AccountStore, repository::PostgresAccountRepository},
        category::{ports::CategoryStore, repository::PostgresCategoryRepository},
        statement_import::ports::{
            AutoCreateAccountSpec, CommitBatchPlan, MergeTransferUpgradeRow,
            StagingRowUpdateRecord, StatementImportStore,
        },
        transaction::ports::{AccountDelta, IdempotencySpec, LearnedRuleUpsertSpec},
        workspace::{ports::WorkspaceStore, repository::PostgresWorkspaceRepository},
    },
    pkg::{
        database::{
            idempotency::{
                claim_idempotency, finalize_idempotency, find_completed_idempotency,
                lock_workspace_accounts_for_update,
            },
            map_sqlx_error, TxManager,
        },
        error::{
            payload::{AppError, AppResult},
            reason::ErrorReason,
        },
    },
};

#[derive(Clone)]
pub struct PostgresStatementImportRepository {
    db_pool: PgPool,
    tx_manager: TxManager,
}

impl PostgresStatementImportRepository {
    #[must_use]
    pub const fn new(db_pool: PgPool, tx_manager: TxManager) -> Self {
        Self {
            db_pool,
            tx_manager,
        }
    }
}

#[derive(FromRow)]
struct InstitutionRow {
    code: String,
    name: String,
    kind: String,
    switching_bank_code: Option<String>,
    va_routing_rules: serde_json::Value,
    is_active: bool,
}

#[derive(FromRow)]
struct CandidateTxRow {
    id: Uuid,
    account_id: Uuid,
    institution_code: String,
    account_number_clean: Option<String>,
    account_holder_name: Option<String>,
    tx_type: String,
    transaction_date: Date,
    posted_date: Option<Date>,
    amount: Decimal,
    description: String,
    raw_bank_description: Option<String>,
}

#[derive(FromRow)]
struct ImportBatchRow {
    id: Uuid,
    workspace_id: Uuid,
    uploaded_by: Uuid,
    account_id: Option<Uuid>,
    proposed_account_name: Option<String>,
    detected_account_number: Option<String>,
    detected_holder_name: Option<String>,
    detected_opening_balance: Option<Decimal>,
    institution_code: String,
    file_format: String,
    original_filename: String,
    file_sha256: String,
    statement_serial_number: Option<String>,
    period_start: Date,
    period_end: Date,
    statement_starting_balance: Decimal,
    statement_total_incoming: Decimal,
    statement_total_outgoing: Decimal,
    statement_ending_balance: Decimal,
    total_rows: i32,
    status: String,
    expires_at: OffsetDateTime,
    committed_at: Option<OffsetDateTime>,
    created_at: OffsetDateTime,
    updated_at: OffsetDateTime,
}

#[derive(FromRow)]
struct StagingRowRecord {
    id: Uuid,
    workspace_id: Uuid,
    batch_id: Uuid,
    row_index: i32,
    transaction_date: Date,
    posted_date: Option<Date>,
    direction: String,
    amount: Decimal,
    fee_amount: Decimal,
    statement_end_balance: Option<Decimal>,
    computed_end_balance: Decimal,
    raw_description: String,
    cleaned_description: String,
    counterparty_name: Option<String>,
    counterparty_bank: Option<String>,
    counterparty_account: Option<String>,
    sub_type: Option<String>,
    notes: Option<String>,
    is_micro_interest: bool,
    dedup_fingerprint: String,
    match_kind: String,
    linked_existing_tx_id: Option<Uuid>,
    proposed_tx_type: String,
    proposed_destination_account_id: Option<Uuid>,
    proposed_category_id: Option<Uuid>,
    needs_review: bool,
    resolution_action: String,
    save_as_rule: bool,
    created_at: OffsetDateTime,
    updated_at: OffsetDateTime,
}

#[derive(FromRow)]
struct LockedBatchStateRow {
    status: String,
    expires_at: OffsetDateTime,
}

fn map_batch_row(row: ImportBatchRow) -> AppResult<ImportBatch> {
    let file_format = StatementFileFormat::parse(&row.file_format).ok_or_else(|| {
        AppError::internal(format!("Unknown file_format in DB: {}", row.file_format))
    })?;
    let status = ImportBatchStatus::parse(&row.status)
        .ok_or_else(|| AppError::internal(format!("Unknown batch status in DB: {}", row.status)))?;
    Ok(ImportBatch {
        id: row.id,
        workspace_id: row.workspace_id,
        uploaded_by: row.uploaded_by,
        account_id: row.account_id,
        proposed_account_name: row.proposed_account_name,
        detected_account_number: row.detected_account_number,
        detected_holder_name: row.detected_holder_name,
        detected_opening_balance: row.detected_opening_balance,
        institution_code: row.institution_code,
        file_format,
        original_filename: row.original_filename,
        file_sha256: row.file_sha256,
        statement_serial_number: row.statement_serial_number,
        period_start: row.period_start,
        period_end: row.period_end,
        statement_starting_balance: row.statement_starting_balance,
        statement_total_incoming: row.statement_total_incoming,
        statement_total_outgoing: row.statement_total_outgoing,
        statement_ending_balance: row.statement_ending_balance,
        total_rows: row.total_rows,
        status,
        expires_at: row.expires_at,
        committed_at: row.committed_at,
        created_at: row.created_at,
        updated_at: row.updated_at,
    })
}

fn map_staging_row(row: StagingRowRecord) -> AppResult<ImportStagingRow> {
    let direction = StatementDirection::parse(&row.direction)
        .ok_or_else(|| AppError::internal(format!("Unknown direction in DB: {}", row.direction)))?;
    let match_kind = StagingMatchKind::parse(&row.match_kind).ok_or_else(|| {
        AppError::internal(format!("Unknown match_kind in DB: {}", row.match_kind))
    })?;
    let proposed_tx_type = TransactionType::parse(&row.proposed_tx_type).ok_or_else(|| {
        AppError::internal(format!(
            "Unknown proposed_tx_type in DB: {}",
            row.proposed_tx_type
        ))
    })?;
    let resolution_action =
        StagingResolutionAction::parse(&row.resolution_action).ok_or_else(|| {
            AppError::internal(format!(
                "Unknown resolution_action in DB: {}",
                row.resolution_action
            ))
        })?;

    Ok(ImportStagingRow {
        id: row.id,
        workspace_id: row.workspace_id,
        batch_id: row.batch_id,
        row_index: row.row_index,
        transaction_date: row.transaction_date,
        posted_date: row.posted_date,
        direction,
        amount: row.amount,
        fee_amount: row.fee_amount,
        statement_end_balance: row.statement_end_balance,
        computed_end_balance: row.computed_end_balance,
        raw_description: row.raw_description,
        cleaned_description: row.cleaned_description,
        counterparty_name: row.counterparty_name,
        counterparty_bank: row.counterparty_bank,
        counterparty_account: row.counterparty_account,
        sub_type: row.sub_type,
        notes: row.notes,
        is_micro_interest: row.is_micro_interest,
        dedup_fingerprint: row.dedup_fingerprint,
        match_kind,
        linked_existing_tx_id: row.linked_existing_tx_id,
        proposed_tx_type,
        proposed_destination_account_id: row.proposed_destination_account_id,
        proposed_category_id: row.proposed_category_id,
        needs_review: row.needs_review,
        resolution_action,
        save_as_rule: row.save_as_rule,
        created_at: row.created_at,
        updated_at: row.updated_at,
    })
}

const fn match_operator_str(op: MerchantMatchOperator) -> &'static str {
    match op {
        MerchantMatchOperator::Exact => "EXACT",
        MerchantMatchOperator::StartsWith => "STARTS_WITH",
        MerchantMatchOperator::Contains => "CONTAINS",
    }
}

async fn insert_auto_account_in_tx(
    conn: &mut PgConnection,
    workspace_id: Uuid,
    spec: &AutoCreateAccountSpec,
) -> AppResult<()> {
    sqlx::query(
        r#"
        INSERT INTO accounts (
            id, workspace_id, institution_code, name, account_type,
            account_number_clean, account_holder_name,
            opening_balance, opening_balance_date, cached_balance, is_active
        )
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $8, TRUE)
        "#,
    )
    .bind(spec.id)
    .bind(workspace_id)
    .bind(&spec.institution_code)
    .bind(&spec.name)
    .bind(spec.account_type.as_str())
    .bind(&spec.account_number_clean)
    .bind(&spec.account_holder_name)
    .bind(spec.opening_balance)
    .bind(spec.opening_balance_date)
    .execute(&mut *conn)
    .await
    .map_err(map_sqlx_error)?;
    Ok(())
}

async fn bulk_insert_transactions_unnest(
    conn: &mut PgConnection,
    plan: &CommitBatchPlan,
) -> AppResult<()> {
    if plan.bulk_inserts.is_empty() {
        return Ok(());
    }

    let n = plan.bulk_inserts.len();
    let mut ids = Vec::with_capacity(n);
    let mut tx_types = Vec::with_capacity(n);
    let mut tx_dates = Vec::with_capacity(n);
    let mut posted_dates = Vec::with_capacity(n);
    let mut account_ids = Vec::with_capacity(n);
    let mut dest_ids = Vec::with_capacity(n);
    let mut cat_ids = Vec::with_capacity(n);
    let mut amounts = Vec::with_capacity(n);
    let mut fees = Vec::with_capacity(n);
    let mut descriptions = Vec::with_capacity(n);
    let mut raw_descs = Vec::with_capacity(n);
    let mut notes = Vec::with_capacity(n);
    let mut needs_reviews = Vec::with_capacity(n);
    let mut micro_interests = Vec::with_capacity(n);
    let mut fingerprints = Vec::with_capacity(n);

    for row in &plan.bulk_inserts {
        ids.push(row.id);
        tx_types.push(row.tx_type.as_str().to_string());
        tx_dates.push(row.transaction_date);
        posted_dates.push(row.posted_date);
        account_ids.push(row.account_id);
        dest_ids.push(row.destination_account_id);
        cat_ids.push(row.category_id);
        amounts.push(row.amount);
        fees.push(row.fee_amount);
        descriptions.push(row.description.clone());
        raw_descs.push(row.raw_bank_description.clone());
        notes.push(row.notes.clone());
        needs_reviews.push(row.needs_category_review);
        micro_interests.push(row.is_micro_interest);
        fingerprints.push(row.dedup_fingerprint.clone());
    }

    sqlx::query(
        r#"
        INSERT INTO transactions (
            id, workspace_id, created_by, tx_type, status,
            transaction_date, posted_date, account_id, destination_account_id,
            category_id, amount, fee_amount, description, raw_bank_description,
            notes, needs_category_review, is_micro_interest,
            import_batch_id, source_type, dedup_fingerprint
        )
        SELECT
            u.id, $1, $2, u.tx_type, 'COMPLETED',
            u.transaction_date, u.posted_date, u.account_id, u.destination_account_id,
            u.category_id, u.amount, u.fee_amount, u.description, u.raw_bank_description,
            u.notes, u.needs_category_review, u.is_micro_interest,
            $3, 'STATEMENT_IMPORT', u.dedup_fingerprint
        FROM UNNEST(
            $4::uuid[],
            $5::varchar[],
            $6::date[],
            $7::date[],
            $8::uuid[],
            $9::uuid[],
            $10::uuid[],
            $11::numeric[],
            $12::numeric[],
            $13::varchar[],
            $14::text[],
            $15::text[],
            $16::bool[],
            $17::bool[],
            $18::char(64)[]
        ) AS u(
            id, tx_type, transaction_date, posted_date, account_id,
            destination_account_id, category_id, amount, fee_amount,
            description, raw_bank_description, notes, needs_category_review,
            is_micro_interest, dedup_fingerprint
        )
        "#,
    )
    .bind(plan.workspace_id)
    .bind(plan.committed_by)
    .bind(plan.batch_id)
    .bind(&ids)
    .bind(&tx_types)
    .bind(&tx_dates)
    .bind(&posted_dates)
    .bind(&account_ids)
    .bind(&dest_ids)
    .bind(&cat_ids)
    .bind(&amounts)
    .bind(&fees)
    .bind(&descriptions)
    .bind(&raw_descs)
    .bind(&notes)
    .bind(&needs_reviews)
    .bind(&micro_interests)
    .bind(&fingerprints)
    .execute(&mut *conn)
    .await
    .map_err(map_sqlx_error)?;

    Ok(())
}

async fn bulk_upgrade_merge_transfers(
    conn: &mut PgConnection,
    workspace_id: Uuid,
    merges: &[MergeTransferUpgradeRow],
) -> AppResult<()> {
    if merges.is_empty() {
        return Ok(());
    }

    let existing_ids: Vec<Uuid> = merges.iter().map(|m| m.existing_tx_id).collect();
    let src_ids: Vec<Uuid> = merges.iter().map(|m| m.source_account_id).collect();
    let dst_ids: Vec<Uuid> = merges.iter().map(|m| m.destination_account_id).collect();
    let fees: Vec<Decimal> = merges.iter().map(|m| m.fee_amount).collect();

    sqlx::query(
        r#"
        UPDATE transactions AS t
        SET tx_type                = 'TRANSFER',
            account_id             = m.source_account_id,
            destination_account_id = m.destination_account_id,
            category_id            = NULL,
            fee_amount             = t.fee_amount + m.fee_amount,
            needs_category_review  = FALSE,
            updated_at             = NOW()
        FROM UNNEST($2::uuid[], $3::uuid[], $4::uuid[], $5::numeric[])
            AS m(existing_tx_id, source_account_id, destination_account_id, fee_amount)
        WHERE t.workspace_id = $1
          AND t.id = m.existing_tx_id
          AND t.deleted_at IS NULL
        "#,
    )
    .bind(workspace_id)
    .bind(&existing_ids)
    .bind(&src_ids)
    .bind(&dst_ids)
    .bind(&fees)
    .execute(&mut *conn)
    .await
    .map_err(map_sqlx_error)?;

    Ok(())
}

async fn apply_account_deltas_unnest(
    conn: &mut PgConnection,
    workspace_id: Uuid,
    deltas: &[AccountDelta],
) -> AppResult<()> {
    if deltas.is_empty() {
        return Ok(());
    }

    let acct_ids: Vec<Uuid> = deltas.iter().map(|d| d.account_id).collect();
    let amounts: Vec<Decimal> = deltas.iter().map(|d| d.delta).collect();

    sqlx::query(
        r#"
        UPDATE accounts AS a
        SET cached_balance = a.cached_balance + d.delta,
            updated_at     = NOW()
        FROM UNNEST($2::uuid[], $3::numeric[]) AS d(account_id, delta)
        WHERE a.workspace_id = $1
          AND a.id = d.account_id
          AND a.deleted_at IS NULL
        "#,
    )
    .bind(workspace_id)
    .bind(&acct_ids)
    .bind(&amounts)
    .execute(&mut *conn)
    .await
    .map_err(map_sqlx_error)?;

    Ok(())
}

async fn bulk_upsert_learned_rules(
    conn: &mut PgConnection,
    workspace_id: Uuid,
    rules: &[LearnedRuleUpsertSpec],
) -> AppResult<()> {
    if rules.is_empty() {
        return Ok(());
    }

    let ids: Vec<Uuid> = rules.iter().map(|r| r.id).collect();
    let priorities: Vec<i16> = rules.iter().map(|r| r.priority).collect();
    let operators: Vec<String> = rules
        .iter()
        .map(|r| match_operator_str(r.match_operator).to_string())
        .collect();
    let patterns: Vec<String> = rules.iter().map(|r| r.pattern_upper.clone()).collect();
    let directions: Vec<String> = rules
        .iter()
        .map(|r| r.direction.as_str().to_string())
        .collect();
    let names: Vec<Option<String>> = rules
        .iter()
        .map(|r| r.canonical_merchant_name.clone())
        .collect();
    let target_cats: Vec<Uuid> = rules.iter().map(|r| r.target_category_id).collect();
    let creators: Vec<Uuid> = rules.iter().map(|r| r.created_by).collect();

    sqlx::query(
        r#"
        INSERT INTO categorization_rules (
            id, workspace_id, priority, match_operator, pattern_upper, direction,
            canonical_merchant_name, target_category_id, is_active, created_by
        )
        SELECT
            r.id, $1, r.priority, r.match_operator, r.pattern_upper, r.direction,
            r.canonical_merchant_name, r.target_category_id, TRUE, r.created_by
        FROM UNNEST(
            $2::uuid[],
            $3::smallint[],
            $4::varchar[],
            $5::varchar[],
            $6::varchar[],
            $7::varchar[],
            $8::uuid[],
            $9::uuid[]
        ) AS r(
            id, priority, match_operator, pattern_upper, direction,
            canonical_merchant_name, target_category_id, created_by
        )
        ON CONFLICT (workspace_id, match_operator, pattern_upper, direction) WHERE is_active = TRUE
        DO UPDATE SET
            target_category_id      = EXCLUDED.target_category_id,
            canonical_merchant_name = COALESCE(EXCLUDED.canonical_merchant_name, categorization_rules.canonical_merchant_name),
            priority                = LEAST(categorization_rules.priority, EXCLUDED.priority),
            updated_at              = NOW()
        "#,
    )
    .bind(workspace_id)
    .bind(&ids)
    .bind(&priorities)
    .bind(&operators)
    .bind(&patterns)
    .bind(&directions)
    .bind(&names)
    .bind(&target_cats)
    .bind(&creators)
    .execute(&mut *conn)
    .await
    .map_err(map_sqlx_error)?;

    Ok(())
}

impl StatementImportStore for PostgresStatementImportRepository {
    async fn exists_active_batch_by_sha256(
        &self,
        workspace_id: Uuid,
        file_sha256: &str,
    ) -> AppResult<bool> {
        sqlx::query_scalar(
            r#"
            SELECT EXISTS(
                SELECT 1 FROM import_batches
                WHERE workspace_id = $1
                  AND file_sha256 = $2
                  AND status IN ('STAGED', 'COMMITTED')
            )
            "#,
        )
        .bind(workspace_id)
        .bind(file_sha256)
        .fetch_one(&self.db_pool)
        .await
        .map_err(map_sqlx_error)
    }

    async fn exists_active_batch_by_serial(
        &self,
        workspace_id: Uuid,
        institution_code: &str,
        serial_number: &str,
    ) -> AppResult<bool> {
        sqlx::query_scalar(
            r#"
            SELECT EXISTS(
                SELECT 1 FROM import_batches
                WHERE workspace_id = $1
                  AND institution_code = $2
                  AND statement_serial_number = $3
                  AND status IN ('STAGED', 'COMMITTED')
            )
            "#,
        )
        .bind(workspace_id)
        .bind(institution_code)
        .bind(serial_number)
        .fetch_one(&self.db_pool)
        .await
        .map_err(map_sqlx_error)
    }

    async fn list_workspace_accounts(&self, workspace_id: Uuid) -> AppResult<Vec<Account>> {
        PostgresAccountRepository::new(self.db_pool.clone())
            .list_accounts(workspace_id, true, None)
            .await
    }

    async fn list_institutions(&self) -> AppResult<Vec<Institution>> {
        let rows = sqlx::query_as::<_, InstitutionRow>(
            r#"
            SELECT code, name, kind, switching_bank_code, va_routing_rules, is_active
            FROM institutions
            WHERE is_active = TRUE
            ORDER BY code ASC
            "#,
        )
        .fetch_all(&self.db_pool)
        .await
        .map_err(map_sqlx_error)?;

        rows.into_iter()
            .map(|r| {
                let kind = InstitutionKind::parse(&r.kind).ok_or_else(|| {
                    AppError::internal(format!("Unknown institution kind in DB: {}", r.kind))
                })?;
                Ok(Institution {
                    code: r.code,
                    name: r.name,
                    kind,
                    switching_bank_code: r.switching_bank_code,
                    va_routing_rules: r.va_routing_rules,
                    is_active: r.is_active,
                })
            })
            .collect()
    }

    async fn get_workspace_settings(&self, workspace_id: Uuid) -> AppResult<WorkspaceSettings> {
        let opt = PostgresWorkspaceRepository::new(self.db_pool.clone(), self.tx_manager.clone())
            .get_settings(workspace_id)
            .await?;
        Ok(opt.unwrap_or_else(|| WorkspaceSettings::defaults_for(workspace_id)))
    }

    async fn list_workspace_categories(&self, workspace_id: Uuid) -> AppResult<Vec<Category>> {
        PostgresCategoryRepository::new(self.db_pool.clone())
            .list_categories(workspace_id, None, false)
            .await
    }

    async fn list_workspace_rules(&self, workspace_id: Uuid) -> AppResult<Vec<CategorizationRule>> {
        PostgresCategoryRepository::new(self.db_pool.clone())
            .list_rules(workspace_id)
            .await
    }

    async fn list_global_merchant_rules(&self) -> AppResult<Vec<GlobalMerchantRule>> {
        PostgresCategoryRepository::new(self.db_pool.clone())
            .list_global_merchant_rules()
            .await
    }

    async fn find_existing_fingerprints(
        &self,
        workspace_id: Uuid,
        account_id: Uuid,
        fingerprints: &[String],
    ) -> AppResult<HashSet<String>> {
        if fingerprints.is_empty() {
            return Ok(HashSet::new());
        }
        let found: Vec<String> = sqlx::query_scalar(
            r#"
            SELECT dedup_fingerprint
            FROM transactions
            WHERE workspace_id = $1
              AND account_id = $2
              AND dedup_fingerprint = ANY($3::char(64)[])
              AND deleted_at IS NULL
            "#,
        )
        .bind(workspace_id)
        .bind(account_id)
        .bind(fingerprints)
        .fetch_all(&self.db_pool)
        .await
        .map_err(map_sqlx_error)?;

        Ok(found.into_iter().collect())
    }

    async fn find_pairing_candidates(
        &self,
        workspace_id: Uuid,
        date_from: Date,
        date_to: Date,
    ) -> AppResult<Vec<ExistingTransactionCandidate>> {
        let rows = sqlx::query_as::<_, CandidateTxRow>(
            r#"
            SELECT
                t.id, t.account_id, a.institution_code, a.account_number_clean,
                a.account_holder_name, t.tx_type, t.transaction_date, t.posted_date,
                t.amount, t.description, t.raw_bank_description
            FROM transactions t
            INNER JOIN accounts a ON a.id = t.account_id AND a.workspace_id = t.workspace_id
            WHERE t.workspace_id = $1
              AND t.deleted_at IS NULL
              AND t.status = 'COMPLETED'
              AND t.tx_type IN ('INCOME', 'EXPENSE')
              AND t.transaction_date BETWEEN $2 AND $3
            ORDER BY t.transaction_date ASC, t.created_at ASC
            "#,
        )
        .bind(workspace_id)
        .bind(date_from)
        .bind(date_to)
        .fetch_all(&self.db_pool)
        .await
        .map_err(map_sqlx_error)?;

        rows.into_iter()
            .map(|r| {
                let tx_type = TransactionType::parse(&r.tx_type).ok_or_else(|| {
                    AppError::internal(format!("Unknown tx_type in DB: {}", r.tx_type))
                })?;
                Ok(ExistingTransactionCandidate {
                    id: r.id,
                    account_id: r.account_id,
                    institution_code: r.institution_code,
                    account_number_clean: r.account_number_clean,
                    account_holder_name: r.account_holder_name,
                    tx_type,
                    transaction_date: r.transaction_date,
                    posted_date: r.posted_date,
                    amount: r.amount,
                    description: r.description,
                    raw_bank_description: r.raw_bank_description,
                })
            })
            .collect()
    }

    async fn save_staged_batch(
        &self,
        batch: &ImportBatch,
        rows: &[ImportStagingRow],
    ) -> AppResult<()> {
        let mut tx = self.tx_manager.begin().await?;

        sqlx::query(
            r#"
            INSERT INTO import_batches (
                id, workspace_id, uploaded_by, account_id, proposed_account_name,
                detected_account_number, detected_holder_name, detected_opening_balance,
                institution_code, file_format, original_filename, file_sha256,
                statement_serial_number, period_start, period_end,
                statement_starting_balance, statement_total_incoming,
                statement_total_outgoing, statement_ending_balance,
                total_rows, status, expires_at
            )
            VALUES (
                $1, $2, $3, $4, $5,
                $6, $7, $8,
                $9, $10, $11, $12,
                $13, $14, $15,
                $16, $17,
                $18, $19,
                $20, $21, $22
            )
            "#,
        )
        .bind(batch.id)
        .bind(batch.workspace_id)
        .bind(batch.uploaded_by)
        .bind(batch.account_id)
        .bind(&batch.proposed_account_name)
        .bind(&batch.detected_account_number)
        .bind(&batch.detected_holder_name)
        .bind(batch.detected_opening_balance)
        .bind(&batch.institution_code)
        .bind(batch.file_format.as_str())
        .bind(&batch.original_filename)
        .bind(&batch.file_sha256)
        .bind(&batch.statement_serial_number)
        .bind(batch.period_start)
        .bind(batch.period_end)
        .bind(batch.statement_starting_balance)
        .bind(batch.statement_total_incoming)
        .bind(batch.statement_total_outgoing)
        .bind(batch.statement_ending_balance)
        .bind(batch.total_rows)
        .bind(batch.status.as_str())
        .bind(batch.expires_at)
        .execute(tx.conn())
        .await
        .map_err(map_sqlx_error)?;

        if !rows.is_empty() {
            let n = rows.len();
            let mut ids = Vec::with_capacity(n);
            let mut row_indices = Vec::with_capacity(n);
            let mut tx_dates = Vec::with_capacity(n);
            let mut posted_dates = Vec::with_capacity(n);
            let mut directions = Vec::with_capacity(n);
            let mut amounts = Vec::with_capacity(n);
            let mut fees = Vec::with_capacity(n);
            let mut stmt_bals = Vec::with_capacity(n);
            let mut comp_bals = Vec::with_capacity(n);
            let mut raw_descs = Vec::with_capacity(n);
            let mut clean_descs = Vec::with_capacity(n);
            let mut cp_names = Vec::with_capacity(n);
            let mut cp_banks = Vec::with_capacity(n);
            let mut cp_accts = Vec::with_capacity(n);
            let mut sub_types = Vec::with_capacity(n);
            let mut notes = Vec::with_capacity(n);
            let mut micro_flags = Vec::with_capacity(n);
            let mut fps = Vec::with_capacity(n);
            let mut match_kinds = Vec::with_capacity(n);
            let mut linked_ids = Vec::with_capacity(n);
            let mut tx_types = Vec::with_capacity(n);
            let mut dest_ids = Vec::with_capacity(n);
            let mut cat_ids = Vec::with_capacity(n);
            let mut review_flags = Vec::with_capacity(n);
            let mut actions = Vec::with_capacity(n);
            let mut save_rules = Vec::with_capacity(n);

            for r in rows {
                ids.push(r.id);
                row_indices.push(r.row_index);
                tx_dates.push(r.transaction_date);
                posted_dates.push(r.posted_date);
                directions.push(r.direction.as_str().to_string());
                amounts.push(r.amount);
                fees.push(r.fee_amount);
                stmt_bals.push(r.statement_end_balance);
                comp_bals.push(r.computed_end_balance);
                raw_descs.push(r.raw_description.clone());
                clean_descs.push(r.cleaned_description.clone());
                cp_names.push(r.counterparty_name.clone());
                cp_banks.push(r.counterparty_bank.clone());
                cp_accts.push(r.counterparty_account.clone());
                sub_types.push(r.sub_type.clone());
                notes.push(r.notes.clone());
                micro_flags.push(r.is_micro_interest);
                fps.push(r.dedup_fingerprint.clone());
                match_kinds.push(r.match_kind.as_str().to_string());
                linked_ids.push(r.linked_existing_tx_id);
                tx_types.push(r.proposed_tx_type.as_str().to_string());
                dest_ids.push(r.proposed_destination_account_id);
                cat_ids.push(r.proposed_category_id);
                review_flags.push(r.needs_review);
                actions.push(r.resolution_action.as_str().to_string());
                save_rules.push(r.save_as_rule);
            }

            sqlx::query(
                r#"
                INSERT INTO import_staging_rows (
                    id, workspace_id, batch_id, row_index, transaction_date, posted_date,
                    direction, amount, fee_amount, statement_end_balance, computed_end_balance,
                    raw_description, cleaned_description, counterparty_name, counterparty_bank,
                    counterparty_account, sub_type, notes, is_micro_interest, dedup_fingerprint,
                    match_kind, linked_existing_tx_id, proposed_tx_type,
                    proposed_destination_account_id, proposed_category_id,
                    needs_review, resolution_action, save_as_rule
                )
                SELECT
                    u.id, $1, $2, u.row_index, u.transaction_date, u.posted_date,
                    u.direction, u.amount, u.fee_amount, u.statement_end_balance, u.computed_end_balance,
                    u.raw_description, u.cleaned_description, u.counterparty_name, u.counterparty_bank,
                    u.counterparty_account, u.sub_type, u.notes, u.is_micro_interest, u.dedup_fingerprint,
                    u.match_kind, u.linked_existing_tx_id, u.proposed_tx_type,
                    u.proposed_destination_account_id, u.proposed_category_id,
                    u.needs_review, u.resolution_action, u.save_as_rule
                FROM UNNEST(
                    $3::uuid[], $4::int4[], $5::date[], $6::date[],
                    $7::varchar[], $8::numeric[], $9::numeric[], $10::numeric[], $11::numeric[],
                    $12::text[], $13::varchar[], $14::varchar[], $15::varchar[],
                    $16::varchar[], $17::varchar[], $18::text[], $19::bool[], $20::char(64)[],
                    $21::varchar[], $22::uuid[], $23::varchar[],
                    $24::uuid[], $25::uuid[],
                    $26::bool[], $27::varchar[], $28::bool[]
                ) AS u(
                    id, row_index, transaction_date, posted_date,
                    direction, amount, fee_amount, statement_end_balance, computed_end_balance,
                    raw_description, cleaned_description, counterparty_name, counterparty_bank,
                    counterparty_account, sub_type, notes, is_micro_interest, dedup_fingerprint,
                    match_kind, linked_existing_tx_id, proposed_tx_type,
                    proposed_destination_account_id, proposed_category_id,
                    needs_review, resolution_action, save_as_rule
                )
                "#,
            )
            .bind(batch.workspace_id)
            .bind(batch.id)
            .bind(&ids)
            .bind(&row_indices)
            .bind(&tx_dates)
            .bind(&posted_dates)
            .bind(&directions)
            .bind(&amounts)
            .bind(&fees)
            .bind(&stmt_bals)
            .bind(&comp_bals)
            .bind(&raw_descs)
            .bind(&clean_descs)
            .bind(&cp_names)
            .bind(&cp_banks)
            .bind(&cp_accts)
            .bind(&sub_types)
            .bind(&notes)
            .bind(&micro_flags)
            .bind(&fps)
            .bind(&match_kinds)
            .bind(&linked_ids)
            .bind(&tx_types)
            .bind(&dest_ids)
            .bind(&cat_ids)
            .bind(&review_flags)
            .bind(&actions)
            .bind(&save_rules)
            .execute(tx.conn())
            .await
            .map_err(map_sqlx_error)?;
        }

        tx.commit().await
    }

    async fn find_batch_by_id(
        &self,
        workspace_id: Uuid,
        batch_id: Uuid,
    ) -> AppResult<Option<ImportBatch>> {
        let row = sqlx::query_as::<_, ImportBatchRow>(
            r#"
            SELECT
                id, workspace_id, uploaded_by, account_id, proposed_account_name,
                detected_account_number, detected_holder_name, detected_opening_balance,
                institution_code, file_format, original_filename, file_sha256,
                statement_serial_number, period_start, period_end,
                statement_starting_balance, statement_total_incoming,
                statement_total_outgoing, statement_ending_balance,
                total_rows, status, expires_at, committed_at, created_at, updated_at
            FROM import_batches
            WHERE workspace_id = $1 AND id = $2
            "#,
        )
        .bind(workspace_id)
        .bind(batch_id)
        .fetch_optional(&self.db_pool)
        .await
        .map_err(map_sqlx_error)?;

        row.map(map_batch_row).transpose()
    }

    async fn list_staging_rows(
        &self,
        workspace_id: Uuid,
        batch_id: Uuid,
    ) -> AppResult<Vec<ImportStagingRow>> {
        let rows = sqlx::query_as::<_, StagingRowRecord>(
            r#"
            SELECT
                id, workspace_id, batch_id, row_index, transaction_date, posted_date,
                direction, amount, fee_amount, statement_end_balance, computed_end_balance,
                raw_description, cleaned_description, counterparty_name, counterparty_bank,
                counterparty_account, sub_type, notes, is_micro_interest, dedup_fingerprint,
                match_kind, linked_existing_tx_id, proposed_tx_type,
                proposed_destination_account_id, proposed_category_id,
                needs_review, resolution_action, save_as_rule, created_at, updated_at
            FROM import_staging_rows
            WHERE workspace_id = $1 AND batch_id = $2
            ORDER BY row_index ASC
            "#,
        )
        .bind(workspace_id)
        .bind(batch_id)
        .fetch_all(&self.db_pool)
        .await
        .map_err(map_sqlx_error)?;

        rows.into_iter().map(map_staging_row).collect()
    }

    async fn update_staging_rows(
        &self,
        workspace_id: Uuid,
        batch_id: Uuid,
        updates: &[StagingRowUpdateRecord],
    ) -> AppResult<()> {
        if updates.is_empty() {
            return Ok(());
        }

        let ids: Vec<Uuid> = updates.iter().map(|u| u.row_id).collect();
        let tx_types: Vec<String> = updates
            .iter()
            .map(|u| u.proposed_tx_type.as_str().to_string())
            .collect();
        let cat_ids: Vec<Option<Uuid>> = updates.iter().map(|u| u.proposed_category_id).collect();
        let dest_ids: Vec<Option<Uuid>> = updates
            .iter()
            .map(|u| u.proposed_destination_account_id)
            .collect();
        let descs: Vec<String> = updates
            .iter()
            .map(|u| u.cleaned_description.clone())
            .collect();
        let notes: Vec<Option<String>> = updates.iter().map(|u| u.notes.clone()).collect();
        let reviews: Vec<bool> = updates.iter().map(|u| u.needs_review).collect();
        let actions: Vec<String> = updates
            .iter()
            .map(|u| u.resolution_action.as_str().to_string())
            .collect();
        let save_rules: Vec<bool> = updates.iter().map(|u| u.save_as_rule).collect();

        sqlx::query(
            r#"
            UPDATE import_staging_rows AS r
            SET proposed_tx_type                = u.proposed_tx_type,
                proposed_category_id            = u.proposed_category_id,
                proposed_destination_account_id = u.proposed_destination_account_id,
                cleaned_description             = u.cleaned_description,
                notes                           = u.notes,
                needs_review                    = u.needs_review,
                resolution_action               = u.resolution_action,
                save_as_rule                    = u.save_as_rule,
                updated_at                      = NOW()
            FROM UNNEST(
                $3::uuid[], $4::varchar[], $5::uuid[], $6::uuid[],
                $7::varchar[], $8::text[], $9::bool[], $10::varchar[], $11::bool[]
            ) AS u(
                row_id, proposed_tx_type, proposed_category_id, proposed_destination_account_id,
                cleaned_description, notes, needs_review, resolution_action, save_as_rule
            )
            WHERE r.workspace_id = $1
              AND r.batch_id = $2
              AND r.id = u.row_id
            "#,
        )
        .bind(workspace_id)
        .bind(batch_id)
        .bind(&ids)
        .bind(&tx_types)
        .bind(&cat_ids)
        .bind(&dest_ids)
        .bind(&descs)
        .bind(&notes)
        .bind(&reviews)
        .bind(&actions)
        .bind(&save_rules)
        .execute(&self.db_pool)
        .await
        .map_err(map_sqlx_error)?;

        Ok(())
    }

    async fn discard_staged_batch(&self, workspace_id: Uuid, batch_id: Uuid) -> AppResult<bool> {
        let affected = sqlx::query(
            r#"
            UPDATE import_batches
            SET status = 'DISCARDED', updated_at = NOW()
            WHERE workspace_id = $1 AND id = $2 AND status = 'STAGED'
            "#,
        )
        .bind(workspace_id)
        .bind(batch_id)
        .execute(&self.db_pool)
        .await
        .map_err(map_sqlx_error)?
        .rows_affected();

        Ok(affected == 1)
    }

    async fn find_idempotent_commit_replay(
        &self,
        spec: &IdempotencySpec,
    ) -> AppResult<Option<CommitBatchResponse>> {
        find_completed_idempotency::<CommitBatchResponse>(
            &self.db_pool,
            spec.user_id,
            &spec.key,
            &spec.request_hash,
        )
        .await
    }

    async fn commit_batch_atomic(
        &self,
        plan: CommitBatchPlan,
        idempotency: Option<IdempotencySpec>,
    ) -> AppResult<CommitBatchResponse> {
        let mut tx = self.tx_manager.begin().await?;

        // 1. Optional atomic Idempotency-Key check & replay.
        if let Some(ref spec) = idempotency {
            if let Some(replayed) = claim_idempotency::<CommitBatchResponse>(
                tx.conn(),
                spec.user_id,
                &spec.key,
                &spec.endpoint,
                &spec.request_hash,
            )
            .await?
            {
                tx.commit().await?;
                return Ok(replayed);
            }
        }

        // 2. Lock `import_batches` row (`FOR UPDATE`) to prevent double-commit race conditions.
        let locked = sqlx::query_as::<_, LockedBatchStateRow>(
            r#"
            SELECT status, expires_at
            FROM import_batches
            WHERE workspace_id = $1 AND id = $2
            FOR UPDATE
            "#,
        )
        .bind(plan.workspace_id)
        .bind(plan.batch_id)
        .fetch_optional(tx.conn())
        .await
        .map_err(map_sqlx_error)?
        .ok_or_else(|| {
            AppError::not_found(
                ErrorReason::NotFound,
                "Batch impor mutasi tidak ditemukan pada Workspace ini",
            )
        })?;

        if locked.status != ImportBatchStatus::Staged.as_str() {
            return Err(AppError::conflict(
                ErrorReason::ImportBatchNotStaged,
                format!(
                    "Batch impor tidak dapat di-commit ulang (status saat ini: {})",
                    locked.status
                ),
            ));
        }
        if locked.expires_at <= plan.now {
            return Err(AppError::unprocessable(
                ErrorReason::ImportBatchExpired,
                "Batch impor sudah kedaluwarsa (> 48 jam)",
                None,
            ));
        }

        // 3. Auto-create target bank account inside the same ACID transaction if approved.
        let auto_created_account = plan.auto_create_account.is_some();
        if let Some(ref spec) = plan.auto_create_account {
            insert_auto_account_in_tx(tx.conn(), plan.workspace_id, spec).await?;
        }

        // 4. Lock all touched accounts in strictly ascending UUID order (`ORDER BY id ASC FOR UPDATE`).
        lock_workspace_accounts_for_update(
            tx.conn(),
            plan.workspace_id,
            &plan.lock_account_ids_sorted,
        )
        .await?;

        // 5. Execute 1 single-SQL `UNNEST` bulk insert into `transactions`.
        bulk_insert_transactions_unnest(tx.conn(), &plan).await?;

        // 6. Upgrade `MERGE_TRANSFER` counterparts in 1 single-SQL `UNNEST` update.
        bulk_upgrade_merge_transfers(tx.conn(), plan.workspace_id, &plan.merge_transfers).await?;

        // 7. Apply net `cached_balance` deltas across all touched accounts in 1 single-SQL `UNNEST`.
        apply_account_deltas_unnest(tx.conn(), plan.workspace_id, &plan.account_deltas).await?;

        let updated_cached_balance: Decimal = sqlx::query_scalar(
            r#"
            SELECT cached_balance
            FROM accounts
            WHERE workspace_id = $1 AND id = $2
            "#,
        )
        .bind(plan.workspace_id)
        .bind(plan.target_account_id)
        .fetch_one(tx.conn())
        .await
        .map_err(map_sqlx_error)?;

        let balance_discrepancy = updated_cached_balance - plan.statement_ending_balance;

        // 8. Bulk upsert user-approved `save_as_rule` entries into `categorization_rules`.
        bulk_upsert_learned_rules(tx.conn(), plan.workspace_id, &plan.learned_rules).await?;

        // 9. Record statement ending balance checkpoint into `account_reconciliations`.
        sqlx::query(
            r#"
            INSERT INTO account_reconciliations (
                id, workspace_id, account_id, reconciled_by,
                statement_date, statement_balance, ledger_balance,
                discrepancy_amount, notes, import_batch_id
            )
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)
            "#,
        )
        .bind(plan.reconciliation_id)
        .bind(plan.workspace_id)
        .bind(plan.target_account_id)
        .bind(plan.committed_by)
        .bind(plan.statement_date)
        .bind(plan.statement_ending_balance)
        .bind(updated_cached_balance)
        .bind(balance_discrepancy)
        .bind("Auto-reconciliation checkpoint from bank statement import")
        .bind(plan.batch_id)
        .execute(tx.conn())
        .await
        .map_err(map_sqlx_error)?;

        // 10. Transition `import_batches` to `COMMITTED`.
        sqlx::query(
            r#"
            UPDATE import_batches
            SET status       = 'COMMITTED',
                account_id   = $3,
                committed_at = NOW(),
                updated_at   = NOW()
            WHERE workspace_id = $1 AND id = $2
            "#,
        )
        .bind(plan.workspace_id)
        .bind(plan.batch_id)
        .bind(plan.target_account_id)
        .execute(tx.conn())
        .await
        .map_err(map_sqlx_error)?;

        let response = CommitBatchResponse {
            batch_id: plan.batch_id,
            account_id: plan.target_account_id,
            auto_created_account,
            inserted_transactions_count: plan.bulk_inserts.len(),
            merged_transfers_count: plan.merge_transfers.len(),
            skipped_rows_count: plan.skipped_rows_count,
            created_rules_count: plan.learned_rules.len(),
            updated_cached_balance,
            statement_ending_balance: plan.statement_ending_balance,
            balance_discrepancy,
            reconciliation_id: plan.reconciliation_id,
        };

        // 11. Finalize Idempotency-Key record before ACID commit.
        if let Some(ref spec) = idempotency {
            finalize_idempotency(tx.conn(), spec.user_id, &spec.key, 200, &response).await?;
        }

        tx.commit().await?;
        Ok(response)
    }

    async fn delete_expired_staged_batches(&self, now: OffsetDateTime) -> AppResult<u64> {
        let deleted = sqlx::query(
            r#"
            DELETE FROM import_batches
            WHERE status = 'STAGED' AND expires_at <= $1
            "#,
        )
        .bind(now)
        .execute(&self.db_pool)
        .await
        .map_err(map_sqlx_error)?
        .rows_affected();

        Ok(deleted)
    }
}
