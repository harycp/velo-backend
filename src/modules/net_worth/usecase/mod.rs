mod crud_liability;
mod crud_manual_asset;
mod get_net_worth;
pub mod snapshot_worker;

use std::collections::BTreeMap;

use rust_decimal::Decimal;
use uuid::Uuid;

pub use crate::modules::net_worth::ports::NetWorthStore;
use crate::{
    domain::{
        investment::{evaluate_asset_valuation, InvestmentAsset, MarketTickerQuote, PricingMode},
        net_worth::{compute_net_worth_breakdown, Liability, ManualAsset, NetWorthBreakdown},
    },
    pkg::{
        cache::HybridCache, constants::CACHE_KEY_MARKET_PRICES_SNAPSHOT, error::AppResult,
        market_data::MarketPriceSnapshot,
    },
};

#[derive(Clone)]
pub struct NetWorthUsecase<R: NetWorthStore> {
    pub(crate) repo: R,
    pub(crate) cache: HybridCache,
}

impl<R: NetWorthStore> NetWorthUsecase<R> {
    #[must_use]
    pub const fn new(repo: R, cache: HybridCache) -> Self {
        Self { repo, cache }
    }

    /// Evaluates live workspace Net Worth breakdown across accounts, cached investment market values,
    /// active manual assets, and liabilities without invoking external market APIs.
    pub(crate) async fn compute_live_workspace_position(
        &self,
        workspace_id: Uuid,
    ) -> AppResult<(NetWorthBreakdown, Vec<ManualAsset>, Vec<Liability>)> {
        let accounts = self.repo.list_workspace_accounts(workspace_id).await?;
        let investments = self.repo.list_active_investments(workspace_id).await?;
        let manual_assets = self.repo.list_manual_assets(workspace_id, false).await?;
        let liabilities = self.repo.list_liabilities(workspace_id, false).await?;

        let total_investments = self.sum_investment_market_value(&investments).await?;
        let breakdown =
            compute_net_worth_breakdown(&accounts, total_investments, &manual_assets, &liabilities);

        Ok((breakdown, manual_assets, liabilities))
    }

    async fn sum_investment_market_value(
        &self,
        investments: &[InvestmentAsset],
    ) -> AppResult<Decimal> {
        if investments.is_empty() {
            return Ok(Decimal::ZERO);
        }

        let mut ticker_symbols: Vec<String> = investments
            .iter()
            .filter(|a| a.pricing_mode == PricingMode::AutoTicker)
            .filter_map(|a| a.ticker_symbol.clone())
            .collect();
        ticker_symbols.sort();
        ticker_symbols.dedup();

        let quote_map: BTreeMap<String, MarketTickerQuote> = if ticker_symbols.is_empty() {
            BTreeMap::new()
        } else if let Some(snap) = self
            .cache
            .get_cached_json::<MarketPriceSnapshot>(CACHE_KEY_MARKET_PRICES_SNAPSHOT)
            .await
        {
            snap.quotes
        } else {
            self.repo
                .list_ticker_quotes(&ticker_symbols)
                .await?
                .into_iter()
                .map(|q| (q.symbol.clone(), q))
                .collect()
        };

        let total: Decimal = investments
            .iter()
            .filter(|a| a.archived_at.is_none())
            .map(|a| {
                let quote = a
                    .ticker_symbol
                    .as_deref()
                    .and_then(|sym| quote_map.get(sym));
                evaluate_asset_valuation(a.clone(), quote).market_value
            })
            .sum();

        Ok(total.round_dp(2))
    }
}
