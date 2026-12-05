//! Framework-agnostic persistence port (`NetWorthStore`) for Manual Assets,
//! Liabilities, and Monthly Net Worth Snapshots (`FIN-405`).

use std::future::Future;

use rust_decimal::Decimal;
use time::Date;
use uuid::Uuid;

use crate::domain::account::Account;
use crate::domain::investment::{InvestmentAsset, MarketTickerQuote};
use crate::domain::net_worth::{
    Liability, LiabilityType, ManualAsset, ManualAssetCategory, NetWorthSnapshot,
};
use crate::pkg::error::AppResult;

#[derive(Debug, Clone)]
pub struct NewManualAssetRecord {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub created_by: Uuid,
    pub name: String,
    pub asset_category: ManualAssetCategory,
    pub estimated_value: Decimal,
    pub acquisition_cost: Option<Decimal>,
    pub valuation_date: Date,
    pub notes: Option<String>,
}

#[derive(Debug, Clone)]
pub struct UpdateManualAssetPatch {
    pub name: String,
    pub asset_category: ManualAssetCategory,
    pub estimated_value: Decimal,
    pub acquisition_cost: Option<Decimal>,
    pub valuation_date: Date,
    pub notes: Option<String>,
}

#[derive(Debug, Clone)]
pub struct NewLiabilityRecord {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub created_by: Uuid,
    pub name: String,
    pub liability_type: LiabilityType,
    pub lender_name: Option<String>,
    pub original_principal: Decimal,
    pub remaining_balance: Decimal,
    pub monthly_installment: Decimal,
    pub interest_rate_annual: Option<Decimal>,
    pub due_day: Option<u8>,
    pub remaining_tenor_months: Option<i32>,
    pub notes: Option<String>,
}

#[derive(Debug, Clone)]
pub struct UpdateLiabilityPatch {
    pub name: String,
    pub liability_type: LiabilityType,
    pub lender_name: Option<String>,
    pub original_principal: Decimal,
    pub remaining_balance: Decimal,
    pub monthly_installment: Decimal,
    pub interest_rate_annual: Option<Decimal>,
    pub due_day: Option<u8>,
    pub remaining_tenor_months: Option<i32>,
    pub is_active: bool,
    pub notes: Option<String>,
}

#[derive(Debug, Clone)]
pub struct UpsertNetWorthSnapshotRecord {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub snapshot_month: String,
    pub total_liquid_cash: Decimal,
    pub total_investments: Decimal,
    pub total_manual_assets: Decimal,
    pub total_assets: Decimal,
    pub total_credit_liabilities: Decimal,
    pub total_other_liabilities: Decimal,
    pub total_liabilities: Decimal,
    pub net_worth: Decimal,
}

pub trait NetWorthStore: Send + Sync + Clone + 'static {
    fn create_manual_asset(
        &self,
        record: NewManualAssetRecord,
    ) -> impl Future<Output = AppResult<ManualAsset>> + Send;

    fn list_manual_assets(
        &self,
        workspace_id: Uuid,
        include_archived: bool,
    ) -> impl Future<Output = AppResult<Vec<ManualAsset>>> + Send;

    fn find_manual_asset_by_id(
        &self,
        workspace_id: Uuid,
        asset_id: Uuid,
    ) -> impl Future<Output = AppResult<Option<ManualAsset>>> + Send;

    fn update_manual_asset(
        &self,
        workspace_id: Uuid,
        asset_id: Uuid,
        patch: UpdateManualAssetPatch,
    ) -> impl Future<Output = AppResult<ManualAsset>> + Send;

    fn archive_manual_asset(
        &self,
        workspace_id: Uuid,
        asset_id: Uuid,
    ) -> impl Future<Output = AppResult<bool>> + Send;

    fn create_liability(
        &self,
        record: NewLiabilityRecord,
    ) -> impl Future<Output = AppResult<Liability>> + Send;

    fn list_liabilities(
        &self,
        workspace_id: Uuid,
        include_archived: bool,
    ) -> impl Future<Output = AppResult<Vec<Liability>>> + Send;

    fn find_liability_by_id(
        &self,
        workspace_id: Uuid,
        liability_id: Uuid,
    ) -> impl Future<Output = AppResult<Option<Liability>>> + Send;

    fn update_liability(
        &self,
        workspace_id: Uuid,
        liability_id: Uuid,
        patch: UpdateLiabilityPatch,
    ) -> impl Future<Output = AppResult<Liability>> + Send;

    fn archive_liability(
        &self,
        workspace_id: Uuid,
        liability_id: Uuid,
    ) -> impl Future<Output = AppResult<bool>> + Send;

    fn list_workspace_accounts(
        &self,
        workspace_id: Uuid,
    ) -> impl Future<Output = AppResult<Vec<Account>>> + Send;

    fn list_active_investments(
        &self,
        workspace_id: Uuid,
    ) -> impl Future<Output = AppResult<Vec<InvestmentAsset>>> + Send;

    fn list_ticker_quotes(
        &self,
        symbols: &[String],
    ) -> impl Future<Output = AppResult<Vec<MarketTickerQuote>>> + Send;

    fn list_recent_snapshots(
        &self,
        workspace_id: Uuid,
        limit: u32,
    ) -> impl Future<Output = AppResult<Vec<NetWorthSnapshot>>> + Send;

    fn upsert_snapshot(
        &self,
        record: UpsertNetWorthSnapshotRecord,
    ) -> impl Future<Output = AppResult<NetWorthSnapshot>> + Send;

    fn list_active_workspace_ids(&self) -> impl Future<Output = AppResult<Vec<Uuid>>> + Send;
}
