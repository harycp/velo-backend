//! Fail-Open Background Market Price Sync Service & 30-Minute Tokio Worker (`FIN-404`).
//! Syncs only symbols actively referenced by workspaces, persists via 1 `UNNEST` SQL upsert into
//! `market_tickers`, and publishes 1 single JSON snapshot into L1 `moka` + L2 Upstash Redis.

use std::{
    collections::{BTreeMap, BTreeSet},
    future::Future,
    time::Duration,
};

use rust_decimal::Decimal;
use sqlx::{FromRow, PgPool};
use time::OffsetDateTime;
use tokio::task::JoinHandle;

use super::{MarketPriceFetcher, MarketPriceSnapshot};
use crate::domain::investment::{MarketProvider, MarketTickerQuote};
use crate::pkg::cache::HybridCache;
use crate::pkg::constants::{
    CACHE_KEY_MARKET_PRICES_SNAPSHOT, CANONICAL_FX_USDIDR_SYMBOL, MARKET_PRICES_CACHE_TTL_SECS,
    MARKET_PRICES_L1_TTL_SECS,
};
use crate::pkg::database::map_sqlx_error;
use crate::pkg::error::{AppError, AppResult};

/// Persistence abstraction for `market_tickers` so the sync worker is fully unit-testable.
pub trait MarketTickerStore: Send + Sync + Clone + 'static {
    fn list_active_ticker_symbols(&self) -> impl Future<Output = AppResult<Vec<String>>> + Send;

    fn upsert_ticker_quotes(
        &self,
        quotes: &[MarketTickerQuote],
    ) -> impl Future<Output = AppResult<()>> + Send;

    fn record_ticker_errors(
        &self,
        errors: &[(String, String)],
    ) -> impl Future<Output = AppResult<()>> + Send;

    fn list_all_ticker_quotes(
        &self,
    ) -> impl Future<Output = AppResult<Vec<MarketTickerQuote>>> + Send;
}

#[derive(Clone)]
pub struct PostgresMarketTickerStore {
    db_pool: PgPool,
}

impl PostgresMarketTickerStore {
    #[must_use]
    pub const fn new(db_pool: PgPool) -> Self {
        Self { db_pool }
    }

    pub async fn list_quotes_by_symbols(
        &self,
        symbols: &[String],
    ) -> AppResult<Vec<MarketTickerQuote>> {
        if symbols.is_empty() {
            return Ok(Vec::new());
        }
        let rows = sqlx::query_as::<_, MarketTickerDbRow>(
            r#"
            SELECT
                symbol, provider, quote_currency, price_in_quote,
                price_in_idr, fetched_at, last_error
            FROM market_tickers
            WHERE symbol = ANY($1::varchar[])
            "#,
        )
        .bind(symbols)
        .fetch_all(&self.db_pool)
        .await
        .map_err(map_sqlx_error)?;

        rows.into_iter().map(map_ticker_row).collect()
    }
}

#[derive(FromRow)]
struct MarketTickerDbRow {
    symbol: String,
    provider: String,
    quote_currency: String,
    price_in_quote: Decimal,
    price_in_idr: Decimal,
    fetched_at: OffsetDateTime,
    last_error: Option<String>,
}

fn map_ticker_row(r: MarketTickerDbRow) -> AppResult<MarketTickerQuote> {
    let provider = MarketProvider::parse(&r.provider).ok_or_else(|| {
        AppError::internal(format!("Unknown market_tickers provider: {}", r.provider))
    })?;
    Ok(MarketTickerQuote {
        symbol: r.symbol,
        provider,
        quote_currency: r.quote_currency.trim().to_string(),
        price_in_quote: r.price_in_quote,
        price_in_idr: r.price_in_idr,
        fetched_at: r.fetched_at,
        last_error: r.last_error,
    })
}

impl MarketTickerStore for PostgresMarketTickerStore {
    async fn list_active_ticker_symbols(&self) -> AppResult<Vec<String>> {
        let rows = sqlx::query_scalar::<_, String>(
            r#"
            SELECT DISTINCT ticker_symbol
            FROM investment_assets
            WHERE pricing_mode = 'AUTO_TICKER'
              AND archived_at IS NULL
              AND ticker_symbol IS NOT NULL
            ORDER BY ticker_symbol ASC
            "#,
        )
        .fetch_all(&self.db_pool)
        .await
        .map_err(map_sqlx_error)?;

        Ok(rows)
    }

    async fn upsert_ticker_quotes(&self, quotes: &[MarketTickerQuote]) -> AppResult<()> {
        if quotes.is_empty() {
            return Ok(());
        }

        let symbols: Vec<&str> = quotes.iter().map(|q| q.symbol.as_str()).collect();
        let providers: Vec<&str> = quotes.iter().map(|q| q.provider.as_str()).collect();
        let currencies: Vec<&str> = quotes.iter().map(|q| q.quote_currency.as_str()).collect();
        let quote_prices: Vec<Decimal> = quotes.iter().map(|q| q.price_in_quote).collect();
        let idr_prices: Vec<Decimal> = quotes.iter().map(|q| q.price_in_idr).collect();
        let fetched_ats: Vec<OffsetDateTime> = quotes.iter().map(|q| q.fetched_at).collect();

        sqlx::query(
            r#"
            INSERT INTO market_tickers (
                symbol, provider, quote_currency, price_in_quote,
                price_in_idr, fetched_at, last_error
            )
            SELECT
                u.symbol, u.provider, u.quote_currency, u.price_in_quote,
                u.price_in_idr, u.fetched_at, NULL
            FROM UNNEST(
                $1::varchar[],
                $2::varchar[],
                $3::char(3)[],
                $4::numeric[],
                $5::numeric[],
                $6::timestamptz[]
            ) AS u(symbol, provider, quote_currency, price_in_quote, price_in_idr, fetched_at)
            ON CONFLICT (symbol)
            DO UPDATE SET
                provider       = EXCLUDED.provider,
                quote_currency = EXCLUDED.quote_currency,
                price_in_quote = EXCLUDED.price_in_quote,
                price_in_idr   = EXCLUDED.price_in_idr,
                fetched_at     = EXCLUDED.fetched_at,
                last_error     = NULL
            "#,
        )
        .bind(&symbols)
        .bind(&providers)
        .bind(&currencies)
        .bind(&quote_prices)
        .bind(&idr_prices)
        .bind(&fetched_ats)
        .execute(&self.db_pool)
        .await
        .map_err(map_sqlx_error)?;

        Ok(())
    }

    async fn record_ticker_errors(&self, errors: &[(String, String)]) -> AppResult<()> {
        if errors.is_empty() {
            return Ok(());
        }

        let symbols: Vec<&str> = errors.iter().map(|(s, _)| s.as_str()).collect();
        let messages: Vec<&str> = errors.iter().map(|(_, m)| m.as_str()).collect();

        // Fail-Open: keep existing `price_in_idr` untouched while recording diagnostic `last_error`.
        sqlx::query(
            r#"
            UPDATE market_tickers AS mt
            SET last_error = u.err_msg
            FROM UNNEST($1::varchar[], $2::text[]) AS u(symbol, err_msg)
            WHERE mt.symbol = u.symbol
            "#,
        )
        .bind(&symbols)
        .bind(&messages)
        .execute(&self.db_pool)
        .await
        .map_err(map_sqlx_error)?;

        Ok(())
    }

    async fn list_all_ticker_quotes(&self) -> AppResult<Vec<MarketTickerQuote>> {
        let rows = sqlx::query_as::<_, MarketTickerDbRow>(
            r#"
            SELECT
                symbol, provider, quote_currency, price_in_quote,
                price_in_idr, fetched_at, last_error
            FROM market_tickers
            ORDER BY symbol ASC
            "#,
        )
        .fetch_all(&self.db_pool)
        .await
        .map_err(map_sqlx_error)?;

        rows.into_iter().map(map_ticker_row).collect()
    }
}

/// Summary returned by a single sync cycle (useful for observability & testing).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MarketSyncReport {
    pub requested_symbols: usize,
    pub updated_count: usize,
    pub error_count: usize,
    pub cached_snapshot_size: usize,
}

#[derive(Clone)]
pub struct MarketPriceSyncService<S: MarketTickerStore, F: MarketPriceFetcher> {
    store: S,
    fetcher: F,
    cache: HybridCache,
}

impl<S: MarketTickerStore, F: MarketPriceFetcher> MarketPriceSyncService<S, F> {
    #[must_use]
    pub const fn new(store: S, fetcher: F, cache: HybridCache) -> Self {
        Self {
            store,
            fetcher,
            cache,
        }
    }

    /// Runs one Fail-Open sync pass: discovers active tickers, pulls fresh prices, updates DB,
    /// and publishes a single JSON snapshot into L1 `moka` + L2 Upstash Redis.
    pub async fn sync_once(&self, now: OffsetDateTime) -> AppResult<MarketSyncReport> {
        // 1. Discover distinct active symbols referenced across all workspaces.
        let active = self.store.list_active_ticker_symbols().await?;
        let mut requested_set: BTreeSet<String> = active.into_iter().collect();
        if !requested_set.is_empty() {
            requested_set.insert(CANONICAL_FX_USDIDR_SYMBOL.to_string());
        }
        let requested_symbols: Vec<String> = requested_set.into_iter().collect();

        // 2. Pull fresh quotes from public providers (Fail-Open: errors never wipe cached prices).
        let (updated_count, error_count) = if requested_symbols.is_empty() {
            (0, 0)
        } else {
            let batch = self.fetcher.fetch_quotes(&requested_symbols, now).await;
            let updated = batch.quotes.len();
            let errored = batch.errors.len();
            self.store.upsert_ticker_quotes(&batch.quotes).await?;
            self.store.record_ticker_errors(&batch.errors).await?;
            (updated, errored)
        };

        // 3. Republish 1 consolidated JSON snapshot into L1 + L2 cache (1 Upstash SET command total).
        let all_quotes = self.store.list_all_ticker_quotes().await?;
        let quote_map: BTreeMap<String, MarketTickerQuote> = all_quotes
            .into_iter()
            .filter(|q| q.price_in_idr > Decimal::ZERO)
            .map(|q| (q.symbol.clone(), q))
            .collect();
        let cached_snapshot_size = quote_map.len();

        let snapshot = MarketPriceSnapshot {
            synced_at: now,
            quotes: quote_map,
        };
        self.cache
            .set_cached_json_split_ttl(
                CACHE_KEY_MARKET_PRICES_SNAPSHOT,
                &snapshot,
                MARKET_PRICES_L1_TTL_SECS,
                MARKET_PRICES_CACHE_TTL_SECS,
            )
            .await;

        Ok(MarketSyncReport {
            requested_symbols: requested_symbols.len(),
            updated_count,
            error_count,
            cached_snapshot_size,
        })
    }
}

/// Spawns the periodic Fail-Open Tokio background sync job (every 30 minutes by default).
pub fn spawn_market_price_sync_job<S: MarketTickerStore, F: MarketPriceFetcher>(
    service: MarketPriceSyncService<S, F>,
    interval_secs: u64,
) -> JoinHandle<()> {
    let period = Duration::from_secs(interval_secs.max(60));
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(period);
        loop {
            ticker.tick().await;
            match service.sync_once(OffsetDateTime::now_utc()).await {
                Ok(report) => {
                    tracing::info!(
                        requested = report.requested_symbols,
                        updated = report.updated_count,
                        errors = report.error_count,
                        snapshot_size = report.cached_snapshot_size,
                        "Completed periodic market price sync"
                    );
                }
                Err(err) => {
                    tracing::warn!(error = %err, "Periodic market price sync failed (Fail-Open: cached prices preserved)");
                }
            }
        }
    })
}
