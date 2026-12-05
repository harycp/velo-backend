mod crud_asset;
mod record_trade;

use std::collections::BTreeMap;

use time::OffsetDateTime;

use crate::domain::investment::{
    evaluate_asset_valuation, InvestmentAsset, InvestmentAssetValuation, MarketTickerQuote,
    PricingMode,
};
pub use crate::modules::investment::ports::InvestmentStore;
use crate::pkg::cache::HybridCache;
use crate::pkg::constants::{CACHE_KEY_MARKET_PRICES_SNAPSHOT, MARKET_PRICES_CACHE_TTL_SECS};
use crate::pkg::error::AppResult;
use crate::pkg::market_data::MarketPriceSnapshot;

#[derive(Clone)]
pub struct InvestmentUsecase<R: InvestmentStore> {
    pub(crate) repo: R,
    pub(crate) cache: HybridCache,
}

impl<R: InvestmentStore> InvestmentUsecase<R> {
    #[must_use]
    pub const fn new(repo: R, cache: HybridCache) -> Self {
        Self { repo, cache }
    }

    /// Resolves ticker quotes strictly from L1 `moka` -> L2 Upstash -> `market_tickers` DB fallback.
    /// NEVER makes any outbound HTTP call to Yahoo Finance or CoinGecko on user request paths!
    pub(crate) async fn load_cached_quotes_for_assets(
        &self,
        assets: &[InvestmentAsset],
    ) -> AppResult<BTreeMap<String, MarketTickerQuote>> {
        let mut needed: Vec<String> = assets
            .iter()
            .filter(|a| a.pricing_mode == PricingMode::AutoTicker)
            .filter_map(|a| a.ticker_symbol.clone())
            .collect();
        needed.sort();
        needed.dedup();

        if needed.is_empty() {
            return Ok(BTreeMap::new());
        }

        // 1. Primary path: 1 RAM lookup in L1 `moka` (or L2 single JSON snapshot backfill).
        if let Some(snapshot) = self
            .cache
            .get_cached_json::<MarketPriceSnapshot>(CACHE_KEY_MARKET_PRICES_SNAPSHOT)
            .await
        {
            return Ok(snapshot.quotes);
        }

        // 2. Cold-start fallback: read persisted `market_tickers` from PostgreSQL and warm L1 RAM.
        let db_quotes = self.repo.list_ticker_quotes(&needed).await?;
        let map: BTreeMap<String, MarketTickerQuote> = db_quotes
            .into_iter()
            .map(|q| (q.symbol.clone(), q))
            .collect();

        if !map.is_empty() {
            let snapshot = MarketPriceSnapshot {
                synced_at: OffsetDateTime::now_utc(),
                quotes: map.clone(),
            };
            self.cache
                .set_l1_json(
                    CACHE_KEY_MARKET_PRICES_SNAPSHOT,
                    &snapshot,
                    MARKET_PRICES_CACHE_TTL_SECS,
                )
                .await;
        }

        Ok(map)
    }

    pub(crate) fn valuate_asset(
        asset: InvestmentAsset,
        quotes: &BTreeMap<String, MarketTickerQuote>,
    ) -> InvestmentAssetValuation {
        let quote = asset
            .ticker_symbol
            .as_deref()
            .and_then(|sym| quotes.get(sym));
        evaluate_asset_valuation(asset, quote)
    }
}
