//! PostgreSQL implementation of `InvestmentStore` (`FIN-404`).
//! Enforces strict workspace isolation (`WHERE workspace_id = $1`), row-level `FOR UPDATE`
//! locking on `investment_assets` + `accounts`, and atomic Moving Average + cash settlement writes.

use rust_decimal::Decimal;
use sqlx::{FromRow, PgConnection, PgPool};
use time::{Date, OffsetDateTime};
use uuid::Uuid;

use crate::domain::investment::{
    apply_moving_average_trade, AssetClass, CanonicalTickerSpec, InvestmentAsset,
    InvestmentTradeType, InvestmentTransaction, MarketTickerQuote, MovingAverageError,
    MovingAveragePosition, PricingMode,
};
use crate::modules::investment::ports::{
    InvestmentStore, NewInvestmentAssetRecord, RecordTradeCommand, UpdateInvestmentAssetPatch,
};
use crate::pkg::database::{map_sqlx_error, TxManager};
use crate::pkg::error::{AppError, AppResult, ErrorReason};
use crate::pkg::market_data::sync_worker::PostgresMarketTickerStore;

const PG_UNIQUE_VIOLATION: &str = "23505";

#[derive(Clone)]
pub struct PostgresInvestmentRepository {
    db_pool: PgPool,
    tx_manager: TxManager,
    ticker_store: PostgresMarketTickerStore,
}

impl PostgresInvestmentRepository {
    #[must_use]
    pub fn new(db_pool: PgPool, tx_manager: TxManager) -> Self {
        Self {
            ticker_store: PostgresMarketTickerStore::new(db_pool.clone()),
            db_pool,
            tx_manager,
        }
    }
}

#[derive(FromRow)]
struct InvestmentAssetRow {
    id: Uuid,
    workspace_id: Uuid,
    created_by: Uuid,
    name: String,
    asset_class: String,
    pricing_mode: String,
    ticker_symbol: Option<String>,
    manual_market_price: Option<Decimal>,
    total_units: Decimal,
    total_cost_basis: Decimal,
    average_buy_price: Decimal,
    realized_pnl: Decimal,
    total_dividends: Decimal,
    notes: Option<String>,
    archived_at: Option<OffsetDateTime>,
    created_at: OffsetDateTime,
    updated_at: OffsetDateTime,
}

#[derive(FromRow)]
struct InvestmentTransactionRow {
    id: Uuid,
    workspace_id: Uuid,
    asset_id: Uuid,
    created_by: Uuid,
    trade_type: String,
    trade_date: Date,
    units: Decimal,
    price_per_unit: Decimal,
    gross_amount: Decimal,
    fee_amount: Decimal,
    realized_pnl_delta: Decimal,
    settlement_account_id: Option<Uuid>,
    linked_cash_tx_id: Option<Uuid>,
    notes: Option<String>,
    created_at: OffsetDateTime,
}

fn map_asset_row(r: InvestmentAssetRow) -> AppResult<InvestmentAsset> {
    let asset_class = AssetClass::parse(&r.asset_class).ok_or_else(|| {
        AppError::internal(format!("Unknown investment asset_class: {}", r.asset_class))
    })?;
    let pricing_mode = PricingMode::parse(&r.pricing_mode).ok_or_else(|| {
        AppError::internal(format!(
            "Unknown investment pricing_mode: {}",
            r.pricing_mode
        ))
    })?;
    Ok(InvestmentAsset {
        id: r.id,
        workspace_id: r.workspace_id,
        created_by: r.created_by,
        name: r.name,
        asset_class,
        pricing_mode,
        ticker_symbol: r.ticker_symbol,
        manual_market_price: r.manual_market_price,
        total_units: r.total_units,
        total_cost_basis: r.total_cost_basis,
        average_buy_price: r.average_buy_price,
        realized_pnl: r.realized_pnl,
        total_dividends: r.total_dividends,
        notes: r.notes,
        archived_at: r.archived_at,
        created_at: r.created_at,
        updated_at: r.updated_at,
    })
}

fn map_trade_row(r: InvestmentTransactionRow) -> AppResult<InvestmentTransaction> {
    let trade_type = InvestmentTradeType::parse(&r.trade_type).ok_or_else(|| {
        AppError::internal(format!("Unknown investment trade_type: {}", r.trade_type))
    })?;
    Ok(InvestmentTransaction {
        id: r.id,
        workspace_id: r.workspace_id,
        asset_id: r.asset_id,
        created_by: r.created_by,
        trade_type,
        trade_date: r.trade_date,
        units: r.units,
        price_per_unit: r.price_per_unit,
        gross_amount: r.gross_amount,
        fee_amount: r.fee_amount,
        realized_pnl_delta: r.realized_pnl_delta,
        settlement_account_id: r.settlement_account_id,
        linked_cash_tx_id: r.linked_cash_tx_id,
        notes: r.notes,
        created_at: r.created_at,
    })
}

fn map_asset_write_error(err: sqlx::Error) -> AppError {
    if let sqlx::Error::Database(ref db_err) = err {
        if db_err.code().as_deref() == Some(PG_UNIQUE_VIOLATION) {
            return AppError::conflict(
                ErrorReason::Conflict,
                "Nama aset investasi sudah digunakan pada Workspace ini",
            );
        }
    }
    map_sqlx_error(err)
}

fn map_moving_avg_error(err: MovingAverageError) -> AppError {
    match err {
        MovingAverageError::InvalidUnits => AppError::bad_request(
            ErrorReason::ValidationError,
            "Jumlah unit BUY/SELL harus lebih besar dari 0",
        ),
        MovingAverageError::InvalidPriceOrAmount => AppError::bad_request(
            ErrorReason::ValidationError,
            "Harga per unit atau nominal transaksi harus lebih besar dari 0",
        ),
        MovingAverageError::InvalidFee => AppError::bad_request(
            ErrorReason::ValidationError,
            "Biaya transaksi tidak valid atau melebihi nilai transaksi",
        ),
        MovingAverageError::InsufficientUnits => AppError::unprocessable(
            ErrorReason::InsufficientInvestmentUnits,
            "Jumlah unit yang dijual melebihi total unit aset yang dimiliki saat ini",
            None,
        ),
    }
}

async fn ensure_market_ticker_registered(
    conn: &mut PgConnection,
    spec: &CanonicalTickerSpec,
) -> AppResult<()> {
    sqlx::query(
        r#"
        INSERT INTO market_tickers (symbol, provider, quote_currency, price_in_quote, price_in_idr)
        VALUES ($1, $2, $3, 0, 0)
        ON CONFLICT (symbol) DO NOTHING
        "#,
    )
    .bind(&spec.symbol)
    .bind(spec.provider.as_str())
    .bind(spec.quote_currency)
    .execute(conn)
    .await
    .map_err(map_sqlx_error)?;
    Ok(())
}

async fn lock_active_asset_for_update(
    conn: &mut PgConnection,
    workspace_id: Uuid,
    asset_id: Uuid,
) -> AppResult<Option<InvestmentAssetRow>> {
    sqlx::query_as::<_, InvestmentAssetRow>(
        r#"
        SELECT
            id, workspace_id, created_by, name, asset_class, pricing_mode,
            ticker_symbol, manual_market_price, total_units, total_cost_basis,
            average_buy_price, realized_pnl, total_dividends, notes,
            archived_at, created_at, updated_at
        FROM investment_assets
        WHERE workspace_id = $1
          AND id = $2
          AND archived_at IS NULL
        FOR UPDATE
        "#,
    )
    .bind(workspace_id)
    .bind(asset_id)
    .fetch_optional(conn)
    .await
    .map_err(map_sqlx_error)
}

impl InvestmentStore for PostgresInvestmentRepository {
    async fn create_asset(&self, record: NewInvestmentAssetRecord) -> AppResult<InvestmentAsset> {
        let mut tx = self.tx_manager.begin().await?;

        if let Some(ref spec) = record.ticker_spec {
            ensure_market_ticker_registered(tx.conn(), spec).await?;
        }

        let ticker_symbol = record.ticker_spec.as_ref().map(|s| s.symbol.as_str());
        let row = sqlx::query_as::<_, InvestmentAssetRow>(
            r#"
            INSERT INTO investment_assets (
                id, workspace_id, created_by, name, asset_class, pricing_mode,
                ticker_symbol, manual_market_price, notes
            )
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)
            RETURNING
                id, workspace_id, created_by, name, asset_class, pricing_mode,
                ticker_symbol, manual_market_price, total_units, total_cost_basis,
                average_buy_price, realized_pnl, total_dividends, notes,
                archived_at, created_at, updated_at
            "#,
        )
        .bind(record.id)
        .bind(record.workspace_id)
        .bind(record.created_by)
        .bind(record.name)
        .bind(record.asset_class.as_str())
        .bind(record.pricing_mode.as_str())
        .bind(ticker_symbol)
        .bind(record.manual_market_price)
        .bind(record.notes)
        .fetch_one(tx.conn())
        .await
        .map_err(map_asset_write_error)?;

        tx.commit().await?;
        map_asset_row(row)
    }

    async fn list_assets(
        &self,
        workspace_id: Uuid,
        include_archived: bool,
    ) -> AppResult<Vec<InvestmentAsset>> {
        let rows = sqlx::query_as::<_, InvestmentAssetRow>(
            r#"
            SELECT
                id, workspace_id, created_by, name, asset_class, pricing_mode,
                ticker_symbol, manual_market_price, total_units, total_cost_basis,
                average_buy_price, realized_pnl, total_dividends, notes,
                archived_at, created_at, updated_at
            FROM investment_assets
            WHERE workspace_id = $1
              AND ($2 OR archived_at IS NULL)
            ORDER BY asset_class ASC, name ASC
            "#,
        )
        .bind(workspace_id)
        .bind(include_archived)
        .fetch_all(&self.db_pool)
        .await
        .map_err(map_sqlx_error)?;

        rows.into_iter().map(map_asset_row).collect()
    }

    async fn find_asset_by_id(
        &self,
        workspace_id: Uuid,
        asset_id: Uuid,
    ) -> AppResult<Option<InvestmentAsset>> {
        let row = sqlx::query_as::<_, InvestmentAssetRow>(
            r#"
            SELECT
                a.id, a.workspace_id, a.created_by, a.name, a.asset_class, a.pricing_mode,
                a.ticker_symbol, a.manual_market_price, a.total_units, a.total_cost_basis,
                a.average_buy_price, a.realized_pnl, a.total_dividends, a.notes,
                a.archived_at, a.created_at, a.updated_at
            FROM investment_assets AS a
            WHERE a.workspace_id = $1
              AND a.id = $2
            "#,
        )
        .bind(workspace_id)
        .bind(asset_id)
        .fetch_optional(&self.db_pool)
        .await
        .map_err(map_sqlx_error)?;

        row.map(map_asset_row).transpose()
    }

    async fn update_asset(
        &self,
        workspace_id: Uuid,
        asset_id: Uuid,
        patch: UpdateInvestmentAssetPatch,
    ) -> AppResult<InvestmentAsset> {
        let mut tx = self.tx_manager.begin().await?;

        if let Some(ref spec) = patch.ticker_spec {
            ensure_market_ticker_registered(tx.conn(), spec).await?;
        }

        let ticker_symbol = patch.ticker_spec.as_ref().map(|s| s.symbol.as_str());
        let row = sqlx::query_as::<_, InvestmentAssetRow>(
            r#"
            UPDATE investment_assets
            SET name                = $3,
                pricing_mode        = $4,
                ticker_symbol       = $5,
                manual_market_price = $6,
                notes               = $7,
                updated_at          = NOW()
            WHERE workspace_id = $1
              AND id = $2
            RETURNING
                id, workspace_id, created_by, name, asset_class, pricing_mode,
                ticker_symbol, manual_market_price, total_units, total_cost_basis,
                average_buy_price, realized_pnl, total_dividends, notes,
                archived_at, created_at, updated_at
            "#,
        )
        .bind(workspace_id)
        .bind(asset_id)
        .bind(patch.name)
        .bind(patch.pricing_mode.as_str())
        .bind(ticker_symbol)
        .bind(patch.manual_market_price)
        .bind(patch.notes)
        .fetch_one(tx.conn())
        .await
        .map_err(map_asset_write_error)?;

        tx.commit().await?;
        map_asset_row(row)
    }

    async fn archive_asset(&self, workspace_id: Uuid, asset_id: Uuid) -> AppResult<bool> {
        let res = sqlx::query(
            r#"
            UPDATE investment_assets
            SET archived_at = NOW(),
                updated_at  = NOW()
            WHERE workspace_id = $1
              AND id = $2
              AND archived_at IS NULL
            "#,
        )
        .bind(workspace_id)
        .bind(asset_id)
        .execute(&self.db_pool)
        .await
        .map_err(map_sqlx_error)?;

        Ok(res.rows_affected() > 0)
    }

    async fn list_asset_transactions(
        &self,
        workspace_id: Uuid,
        asset_id: Uuid,
    ) -> AppResult<Vec<InvestmentTransaction>> {
        let rows = sqlx::query_as::<_, InvestmentTransactionRow>(
            r#"
            SELECT
                id, workspace_id, asset_id, created_by, trade_type, trade_date,
                units, price_per_unit, gross_amount, fee_amount, realized_pnl_delta,
                settlement_account_id, linked_cash_tx_id, notes, created_at
            FROM investment_transactions
            WHERE workspace_id = $1
              AND asset_id = $2
            ORDER BY trade_date DESC, created_at DESC
            "#,
        )
        .bind(workspace_id)
        .bind(asset_id)
        .fetch_all(&self.db_pool)
        .await
        .map_err(map_sqlx_error)?;

        rows.into_iter().map(map_trade_row).collect()
    }

    async fn record_trade_atomic(
        &self,
        cmd: RecordTradeCommand,
    ) -> AppResult<(InvestmentTransaction, InvestmentAsset)> {
        let mut tx = self.tx_manager.begin().await?;

        // 1. Lock the investment asset row `FOR UPDATE` so concurrent trades serialize cleanly.
        let Some(asset_row) =
            lock_active_asset_for_update(tx.conn(), cmd.workspace_id, cmd.asset_id).await?
        else {
            return Err(AppError::not_found(
                ErrorReason::NotFound,
                "Aset investasi aktif tidak ditemukan pada Workspace ini",
            ));
        };

        // 2. Compute exact Moving Average Cost Basis & Realized PnL.
        let outcome = apply_moving_average_trade(
            MovingAveragePosition {
                total_units: asset_row.total_units,
                total_cost_basis: asset_row.total_cost_basis,
                average_buy_price: asset_row.average_buy_price,
                realized_pnl: asset_row.realized_pnl,
                total_dividends: asset_row.total_dividends,
            },
            cmd.trade_type,
            cmd.units,
            cmd.price_per_unit,
            cmd.gross_amount,
            cmd.fee_amount,
        )
        .map_err(map_moving_avg_error)?;

        // 3. Insert investment_transactions record first (linked_cash_tx_id populated in step 4).
        let mut trade_row = sqlx::query_as::<_, InvestmentTransactionRow>(
            r#"
            INSERT INTO investment_transactions (
                id, workspace_id, asset_id, created_by, trade_type, trade_date,
                units, price_per_unit, gross_amount, fee_amount, realized_pnl_delta,
                settlement_account_id, notes
            )
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13)
            RETURNING
                id, workspace_id, asset_id, created_by, trade_type, trade_date,
                units, price_per_unit, gross_amount, fee_amount, realized_pnl_delta,
                settlement_account_id, linked_cash_tx_id, notes, created_at
            "#,
        )
        .bind(cmd.trade_id)
        .bind(cmd.workspace_id)
        .bind(cmd.asset_id)
        .bind(cmd.created_by)
        .bind(cmd.trade_type.as_str())
        .bind(cmd.trade_date)
        .bind(outcome.units)
        .bind(outcome.price_per_unit)
        .bind(outcome.gross_amount)
        .bind(outcome.fee_amount)
        .bind(outcome.realized_pnl_delta)
        .bind(cmd.settlement_account_id)
        .bind(&cmd.notes)
        .fetch_one(tx.conn())
        .await
        .map_err(map_sqlx_error)?;

        // 4. If `settlement_account_id` is set, lock account `FOR UPDATE`, insert linked cash ledger tx,
        //    update `accounts.cached_balance`, and back-link `linked_cash_tx_id` atomically.
        if let Some(account_id) = cmd.settlement_account_id {
            let exists = sqlx::query_scalar::<_, Uuid>(
                r#"
                SELECT id
                FROM accounts
                WHERE workspace_id = $1
                  AND id = $2
                  AND deleted_at IS NULL
                  AND is_active = TRUE
                FOR UPDATE
                "#,
            )
            .bind(cmd.workspace_id)
            .bind(account_id)
            .fetch_optional(tx.conn())
            .await
            .map_err(map_sqlx_error)?;

            if exists.is_none() {
                return Err(AppError::not_found(
                    ErrorReason::NotFound,
                    "Rekening settlement investasi tidak ditemukan atau tidak aktif pada Workspace ini",
                ));
            }

            let cash_tx_id = Uuid::now_v7();
            let (tx_type, adj_dir, balance_delta, desc_prefix) = match cmd.trade_type {
                InvestmentTradeType::Buy => (
                    "BALANCE_ADJUSTMENT",
                    Some("OUTFLOW"),
                    -outcome.cash_settlement_amount,
                    "Beli Investasi",
                ),
                InvestmentTradeType::Sell => (
                    "BALANCE_ADJUSTMENT",
                    Some("INFLOW"),
                    outcome.cash_settlement_amount,
                    "Jual Investasi",
                ),
                InvestmentTradeType::Dividend => (
                    "INCOME",
                    None,
                    outcome.cash_settlement_amount,
                    "Dividen Investasi",
                ),
            };
            let description: String = format!("{desc_prefix}: {}", asset_row.name)
                .chars()
                .take(255)
                .collect();

            sqlx::query(
                r#"
                INSERT INTO transactions (
                    id, workspace_id, created_by, tx_type, status, transaction_date,
                    account_id, amount, adjustment_direction, fee_amount,
                    description, notes, investment_tx_id, source_type
                )
                VALUES ($1, $2, $3, $4, 'COMPLETED', $5, $6, $7, $8, 0, $9, $10, $11, 'INVESTMENT')
                "#,
            )
            .bind(cash_tx_id)
            .bind(cmd.workspace_id)
            .bind(cmd.created_by)
            .bind(tx_type)
            .bind(cmd.trade_date)
            .bind(account_id)
            .bind(outcome.cash_settlement_amount)
            .bind(adj_dir)
            .bind(description)
            .bind(&cmd.notes)
            .bind(cmd.trade_id)
            .execute(tx.conn())
            .await
            .map_err(map_sqlx_error)?;

            sqlx::query(
                r#"
                UPDATE accounts
                SET cached_balance = cached_balance + $3,
                    updated_at     = NOW()
                WHERE workspace_id = $1
                  AND id = $2
                "#,
            )
            .bind(cmd.workspace_id)
            .bind(account_id)
            .bind(balance_delta)
            .execute(tx.conn())
            .await
            .map_err(map_sqlx_error)?;

            sqlx::query(
                r#"
                UPDATE investment_transactions
                SET linked_cash_tx_id = $3
                WHERE workspace_id = $1
                  AND id = $2
                "#,
            )
            .bind(cmd.workspace_id)
            .bind(cmd.trade_id)
            .bind(cash_tx_id)
            .execute(tx.conn())
            .await
            .map_err(map_sqlx_error)?;

            trade_row.linked_cash_tx_id = Some(cash_tx_id);
        }

        // 5. Persist updated moving-average position on `investment_assets`.
        let updated_asset_row = sqlx::query_as::<_, InvestmentAssetRow>(
            r#"
            UPDATE investment_assets
            SET total_units       = $3,
                total_cost_basis  = $4,
                average_buy_price = $5,
                realized_pnl      = $6,
                total_dividends   = $7,
                updated_at        = NOW()
            WHERE workspace_id = $1
              AND id = $2
            RETURNING
                id, workspace_id, created_by, name, asset_class, pricing_mode,
                ticker_symbol, manual_market_price, total_units, total_cost_basis,
                average_buy_price, realized_pnl, total_dividends, notes,
                archived_at, created_at, updated_at
            "#,
        )
        .bind(cmd.workspace_id)
        .bind(cmd.asset_id)
        .bind(outcome.next_position.total_units)
        .bind(outcome.next_position.total_cost_basis)
        .bind(outcome.next_position.average_buy_price)
        .bind(outcome.next_position.realized_pnl)
        .bind(outcome.next_position.total_dividends)
        .fetch_one(tx.conn())
        .await
        .map_err(map_sqlx_error)?;

        tx.commit().await?;
        Ok((map_trade_row(trade_row)?, map_asset_row(updated_asset_row)?))
    }

    async fn list_ticker_quotes(&self, symbols: &[String]) -> AppResult<Vec<MarketTickerQuote>> {
        self.ticker_store.list_quotes_by_symbols(symbols).await
    }
}
