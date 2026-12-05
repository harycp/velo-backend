//! Framework-agnostic persistence port (`InvestmentStore`) for Investments (`FIN-404`).

use std::future::Future;

use rust_decimal::Decimal;
use time::Date;
use uuid::Uuid;

use crate::domain::investment::{
    AssetClass, CanonicalTickerSpec, InvestmentAsset, InvestmentTradeType, InvestmentTransaction,
    MarketTickerQuote, PricingMode,
};
use crate::pkg::error::AppResult;

#[derive(Debug, Clone)]
pub struct NewInvestmentAssetRecord {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub created_by: Uuid,
    pub name: String,
    pub asset_class: AssetClass,
    pub pricing_mode: PricingMode,
    pub ticker_spec: Option<CanonicalTickerSpec>,
    pub manual_market_price: Option<Decimal>,
    pub notes: Option<String>,
}

#[derive(Debug, Clone)]
pub struct UpdateInvestmentAssetPatch {
    pub name: String,
    pub pricing_mode: PricingMode,
    pub ticker_spec: Option<CanonicalTickerSpec>,
    pub manual_market_price: Option<Decimal>,
    pub notes: Option<String>,
}

#[derive(Debug, Clone)]
pub struct RecordTradeCommand {
    pub trade_id: Uuid,
    pub workspace_id: Uuid,
    pub asset_id: Uuid,
    pub created_by: Uuid,
    pub trade_type: InvestmentTradeType,
    pub trade_date: Date,
    pub units: Option<Decimal>,
    pub price_per_unit: Option<Decimal>,
    pub gross_amount: Option<Decimal>,
    pub fee_amount: Decimal,
    pub settlement_account_id: Option<Uuid>,
    pub notes: Option<String>,
}

pub trait InvestmentStore: Send + Sync + Clone + 'static {
    fn create_asset(
        &self,
        record: NewInvestmentAssetRecord,
    ) -> impl Future<Output = AppResult<InvestmentAsset>> + Send;

    fn list_assets(
        &self,
        workspace_id: Uuid,
        include_archived: bool,
    ) -> impl Future<Output = AppResult<Vec<InvestmentAsset>>> + Send;

    fn find_asset_by_id(
        &self,
        workspace_id: Uuid,
        asset_id: Uuid,
    ) -> impl Future<Output = AppResult<Option<InvestmentAsset>>> + Send;

    fn update_asset(
        &self,
        workspace_id: Uuid,
        asset_id: Uuid,
        patch: UpdateInvestmentAssetPatch,
    ) -> impl Future<Output = AppResult<InvestmentAsset>> + Send;

    fn archive_asset(
        &self,
        workspace_id: Uuid,
        asset_id: Uuid,
    ) -> impl Future<Output = AppResult<bool>> + Send;

    fn list_asset_transactions(
        &self,
        workspace_id: Uuid,
        asset_id: Uuid,
    ) -> impl Future<Output = AppResult<Vec<InvestmentTransaction>>> + Send;

    /// Atomically locks the asset (and optional settlement account `FOR UPDATE`), computes
    /// Moving Average Cost Basis / Realized PnL, inserts `investment_transactions` + linked
    /// cash ledger entry in `transactions`, updates `accounts.cached_balance`, and updates the asset.
    fn record_trade_atomic(
        &self,
        cmd: RecordTradeCommand,
    ) -> impl Future<Output = AppResult<(InvestmentTransaction, InvestmentAsset)>> + Send;

    /// Fallback read of cached quotes from `market_tickers` when L1/L2 cache is cold.
    fn list_ticker_quotes(
        &self,
        symbols: &[String],
    ) -> impl Future<Output = AppResult<Vec<MarketTickerQuote>>> + Send;
}
