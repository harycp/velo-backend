//! PostgreSQL implementation of `DiagnosticStore` (`FIN-502`).
//! Executes strictly workspace-scoped (`WHERE workspace_id = $1`) integrity & hygiene audits
//! in parallel via `tokio::try_join!`.

use rust_decimal::Decimal;
use sqlx::PgPool;
use time::{Date, OffsetDateTime};
use uuid::Uuid;

use crate::{
    domain::diagnostic::CheckFinding,
    modules::diagnostic::ports::{DiagnosticStore, LedgerDiagnosticSnapshot},
    pkg::{database::map_sqlx_error, error::AppResult},
};

#[derive(Clone)]
pub struct PostgresDiagnosticRepository {
    db_pool: PgPool,
}

impl PostgresDiagnosticRepository {
    #[must_use]
    pub const fn new(db_pool: PgPool) -> Self {
        Self { db_pool }
    }

    async fn query_ids(&self, sql: &str, workspace_id: Uuid) -> AppResult<CheckFinding> {
        let ids = sqlx::query_scalar::<_, Uuid>(sql)
            .bind(workspace_id)
            .fetch_all(&self.db_pool)
            .await
            .map_err(map_sqlx_error)?;
        Ok(CheckFinding::from_ids(ids, None))
    }

    async fn query_ids_with_ts(
        &self,
        sql: &str,
        workspace_id: Uuid,
        ts: OffsetDateTime,
    ) -> AppResult<CheckFinding> {
        let ids = sqlx::query_scalar::<_, Uuid>(sql)
            .bind(workspace_id)
            .bind(ts)
            .fetch_all(&self.db_pool)
            .await
            .map_err(map_sqlx_error)?;
        Ok(CheckFinding::from_ids(ids, None))
    }
}

impl DiagnosticStore for PostgresDiagnosticRepository {
    async fn inspect_workspace_health(
        &self,
        workspace_id: Uuid,
        today_wib: Date,
        month_start: Date,
        month_end: Date,
        now_utc: OffsetDateTime,
    ) -> AppResult<LedgerDiagnosticSnapshot> {
        // Group 1: ERROR-level ledger & structural integrity audits (CHK_01..CHK_06)
        let chk01_fut = self.query_ids(
            r#"
            WITH primary_deltas AS (
                SELECT
                    t.account_id,
                    SUM(
                        CASE
                            WHEN t.tx_type IN ('INCOME', 'REFUND') THEN t.amount
                            WHEN t.tx_type = 'EXPENSE' THEN -t.amount
                            WHEN t.tx_type = 'TRANSFER' THEN -(t.amount + t.fee_amount)
                            WHEN t.tx_type = 'BALANCE_ADJUSTMENT' AND t.adjustment_direction = 'INFLOW' THEN t.amount
                            WHEN t.tx_type = 'BALANCE_ADJUSTMENT' AND t.adjustment_direction = 'OUTFLOW' THEN -t.amount
                            ELSE 0
                        END
                    ) AS delta
                FROM transactions AS t
                WHERE t.workspace_id = $1
                  AND t.deleted_at IS NULL
                  AND t.status = 'COMPLETED'
                GROUP BY t.account_id
            ),
            dest_deltas AS (
                SELECT
                    t.destination_account_id AS account_id,
                    SUM(t.amount) AS delta
                FROM transactions AS t
                WHERE t.workspace_id = $1
                  AND t.deleted_at IS NULL
                  AND t.status = 'COMPLETED'
                  AND t.tx_type = 'TRANSFER'
                  AND t.destination_account_id IS NOT NULL
                GROUP BY t.destination_account_id
            )
            SELECT a.id
            FROM accounts AS a
            LEFT JOIN primary_deltas AS p ON p.account_id = a.id
            LEFT JOIN dest_deltas AS d ON d.account_id = a.id
            WHERE a.workspace_id = $1
              AND a.deleted_at IS NULL
              AND a.cached_balance <> (a.opening_balance + COALESCE(p.delta, 0) + COALESCE(d.delta, 0))
            "#,
            workspace_id,
        );

        let chk02_fut = self.query_ids(
            r#"
            SELECT t.id
            FROM transactions AS t
            LEFT JOIN (
                SELECT transaction_id, SUM(amount) AS split_sum
                FROM transaction_splits
                WHERE workspace_id = $1
                GROUP BY transaction_id
            ) AS s ON s.transaction_id = t.id
            WHERE t.workspace_id = $1
              AND t.deleted_at IS NULL
              AND t.is_split = TRUE
              AND COALESCE(s.split_sum, 0) <> t.amount
            "#,
            workspace_id,
        );

        let chk03_fut = self.query_ids(
            r#"
            SELECT t.id
            FROM transactions AS t
            LEFT JOIN accounts AS dst
                ON dst.id = t.destination_account_id
               AND dst.workspace_id = t.workspace_id
               AND dst.deleted_at IS NULL
            WHERE t.workspace_id = $1
              AND t.deleted_at IS NULL
              AND t.tx_type = 'TRANSFER'
              AND (t.destination_account_id IS NULL OR t.destination_account_id = t.account_id OR dst.id IS NULL)
            "#,
            workspace_id,
        );

        let chk04_fut = self.query_ids(
            r#"
            SELECT id
            FROM transactions
            WHERE workspace_id = $1
              AND deleted_at IS NULL
              AND (reimbursed_amount > amount OR (NOT is_reimbursable AND reimbursed_amount > 0))
            "#,
            workspace_id,
        );

        let chk05_fut = self.query_ids(
            r#"
            SELECT a.id
            FROM accounts AS a
            INNER JOIN (
                SELECT ga.account_id, SUM(ga.allocated_amount) AS total_alloc
                FROM goal_allocations AS ga
                INNER JOIN savings_goals AS g
                    ON g.id = ga.goal_id AND g.workspace_id = ga.workspace_id
                WHERE ga.workspace_id = $1
                  AND g.status <> 'ARCHIVED'
                GROUP BY ga.account_id
            ) AS env ON env.account_id = a.id
            WHERE a.workspace_id = $1
              AND a.deleted_at IS NULL
              AND env.total_alloc > a.cached_balance
            "#,
            workspace_id,
        );

        let chk06_fut = self.query_ids_with_ts(
            r#"
            SELECT id
            FROM import_batches
            WHERE workspace_id = $1
              AND status = 'STAGED'
              AND expires_at <= $2
            "#,
            workspace_id,
            now_utc,
        );

        let (chk01, chk02, chk03, chk04, chk05, chk06) =
            tokio::try_join!(chk01_fut, chk02_fut, chk03_fut, chk04_fut, chk05_fut, chk06_fut)?;

        // Group 2: WARNING-level operational & reconciliation hygiene checks
        let chk07_fut = self.query_ids(
            r#"
            SELECT t.id
            FROM transactions AS t
            LEFT JOIN categories AS c ON c.id = t.category_id AND c.workspace_id = t.workspace_id
            WHERE t.workspace_id = $1
              AND t.deleted_at IS NULL
              AND t.status = 'COMPLETED'
              AND (t.needs_category_review = TRUE OR COALESCE(c.is_uncategorized_bucket, FALSE) = TRUE)
            "#,
            workspace_id,
        );

        let chk08_fut = self.query_ids(
            r#"
            SELECT latest.account_id
            FROM (
                SELECT DISTINCT ON (r.account_id)
                    r.account_id, r.discrepancy_amount
                FROM account_reconciliations AS r
                INNER JOIN accounts AS a
                    ON a.id = r.account_id AND a.workspace_id = r.workspace_id
                WHERE r.workspace_id = $1
                  AND a.deleted_at IS NULL
                  AND a.is_active = TRUE
                ORDER BY r.account_id, r.statement_date DESC, r.created_at DESC
            ) AS latest
            WHERE latest.discrepancy_amount <> 0
            "#,
            workspace_id,
        );

        let chk09_fut = self.query_ids(
            r#"
            SELECT id
            FROM accounts
            WHERE workspace_id = $1
              AND deleted_at IS NULL
              AND is_active = TRUE
              AND account_type NOT IN ('CREDIT_CARD', 'PAYLATER')
              AND cached_balance < 0
            "#,
            workspace_id,
        );

        let chk10_fut = self.query_ids(
            r#"
            SELECT id
            FROM accounts
            WHERE workspace_id = $1
              AND deleted_at IS NULL
              AND is_active = TRUE
              AND account_type IN ('CREDIT_CARD', 'PAYLATER')
              AND credit_limit IS NOT NULL
              AND (-cached_balance) > credit_limit
            "#,
            workspace_id,
        );

        let chk14_fut = self.query_ids(
            r#"
            SELECT id
            FROM transactions
            WHERE workspace_id = $1
              AND deleted_at IS NULL
              AND status = 'PENDING'
            "#,
            workspace_id,
        );

        let chk15_fut = async {
            let ids = sqlx::query_scalar::<_, Uuid>(
                r#"
                SELECT id
                FROM transactions
                WHERE workspace_id = $1
                  AND deleted_at IS NULL
                  AND transaction_date > $2
                "#,
            )
            .bind(workspace_id)
            .bind(today_wib)
            .fetch_all(&self.db_pool)
            .await
            .map_err(map_sqlx_error)?;
            Ok::<_, crate::pkg::error::AppError>(CheckFinding::from_ids(ids, None))
        };

        let (chk07, chk08, chk09, chk10, chk14, chk15) =
            tokio::try_join!(chk07_fut, chk08_fut, chk09_fut, chk10_fut, chk14_fut, chk15_fut)?;

        // Group 3: Remaining warning checks & current-month income lookup
        let chk17_fut = self.query_ids(
            r#"
            SELECT id
            FROM transactions
            WHERE workspace_id = $1
              AND deleted_at IS NULL
              AND status = 'COMPLETED'
              AND is_reimbursable = TRUE
              AND reimbursed_amount < amount
            "#,
            workspace_id,
        );

        let chk18_fut = self.query_ids(
            r#"
            SELECT ia.id
            FROM investment_assets AS ia
            LEFT JOIN market_tickers AS mt ON mt.symbol = ia.ticker_symbol
            WHERE ia.workspace_id = $1
              AND ia.archived_at IS NULL
              AND ia.pricing_mode = 'AUTO_TICKER'
              AND (mt.symbol IS NULL OR mt.price_in_idr <= 0 OR mt.last_error IS NOT NULL)
            "#,
            workspace_id,
        );

        let chk21_fut = self.query_ids(
            r#"
            SELECT a.id
            FROM accounts AS a
            WHERE a.workspace_id = $1
              AND a.deleted_at IS NULL
              AND a.is_active = TRUE
              AND NOT EXISTS (
                  SELECT 1
                  FROM account_reconciliations AS r
                  WHERE r.workspace_id = a.workspace_id
                    AND r.account_id = a.id
              )
            "#,
            workspace_id,
        );

        let chk22_fut = self.query_ids_with_ts(
            r#"
            SELECT id
            FROM import_batches
            WHERE workspace_id = $1
              AND status = 'STAGED'
              AND expires_at > $2
            "#,
            workspace_id,
            now_utc,
        );

        let income_fut = async {
            sqlx::query_scalar::<_, Decimal>(
                r#"
                SELECT COALESCE(SUM(amount), 0)
                FROM transactions
                WHERE workspace_id = $1
                  AND deleted_at IS NULL
                  AND status = 'COMPLETED'
                  AND tx_type = 'INCOME'
                  AND transaction_date BETWEEN $2 AND $3
                "#,
            )
            .bind(workspace_id)
            .bind(month_start)
            .bind(month_end)
            .fetch_one(&self.db_pool)
            .await
            .map_err(map_sqlx_error)
        };

        let (chk17, chk18, chk21, chk22, current_month_income) =
            tokio::try_join!(chk17_fut, chk18_fut, chk21_fut, chk22_fut, income_fut)?;

        Ok(LedgerDiagnosticSnapshot {
            chk01_balance_drift: chk01,
            chk02_split_sum_mismatch: chk02,
            chk03_invalid_transfers: chk03,
            chk04_reimbursement_overpay: chk04,
            chk05_overallocated_envelopes: chk05,
            chk06_expired_staged_batches: chk06,
            chk07_uncategorized_inbox: chk07,
            chk08_unmatched_reconciliations: chk08,
            chk09_negative_liquid_accounts: chk09,
            chk10_credit_limit_exceeded: chk10,
            chk14_pending_transactions: chk14,
            chk15_future_dated_transactions: chk15,
            chk17_unsettled_reimbursements: chk17,
            chk18_stale_or_errored_tickers: chk18,
            chk21_never_reconciled_accounts: chk21,
            chk22_uncommitted_staged_batches: chk22,
            current_month_income,
        })
    }
}
