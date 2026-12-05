//! PostgreSQL implementation of `NetWorthStore` (`FIN-405`).
//! Enforces strict workspace isolation (`WHERE workspace_id = $1`) and idempotent `UPSERT`
//! on `net_worth_snapshots (workspace_id, snapshot_month)`. Delegates account, investment,
//! and ticker reads to existing repositories to eliminate SQL duplication.

use rust_decimal::Decimal;
use sqlx::{FromRow, PgPool};
use time::{Date, OffsetDateTime};
use uuid::Uuid;

use crate::{
    domain::{
        account::Account,
        investment::{InvestmentAsset, MarketTickerQuote},
        net_worth::{Liability, LiabilityType, ManualAsset, ManualAssetCategory, NetWorthSnapshot},
    },
    modules::{
        account::{ports::AccountStore, repository::PostgresAccountRepository},
        investment::{ports::InvestmentStore, repository::PostgresInvestmentRepository},
        net_worth::ports::{
            NetWorthStore, NewLiabilityRecord, NewManualAssetRecord, UpdateLiabilityPatch,
            UpdateManualAssetPatch, UpsertNetWorthSnapshotRecord,
        },
    },
    pkg::{
        database::{map_sqlx_error, TxManager},
        error::{AppError, AppResult},
        market_data::sync_worker::PostgresMarketTickerStore,
    },
};

#[derive(Clone)]
pub struct PostgresNetWorthRepository {
    db_pool: PgPool,
    account_repo: PostgresAccountRepository,
    investment_repo: PostgresInvestmentRepository,
    ticker_store: PostgresMarketTickerStore,
}

impl PostgresNetWorthRepository {
    #[must_use]
    pub fn new(db_pool: PgPool, tx_manager: TxManager) -> Self {
        Self {
            account_repo: PostgresAccountRepository::new(db_pool.clone()),
            investment_repo: PostgresInvestmentRepository::new(db_pool.clone(), tx_manager),
            ticker_store: PostgresMarketTickerStore::new(db_pool.clone()),
            db_pool,
        }
    }
}

#[derive(FromRow)]
struct ManualAssetRow {
    id: Uuid,
    workspace_id: Uuid,
    created_by: Uuid,
    name: String,
    asset_category: String,
    estimated_value: Decimal,
    acquisition_cost: Option<Decimal>,
    valuation_date: Date,
    notes: Option<String>,
    archived_at: Option<OffsetDateTime>,
    created_at: OffsetDateTime,
    updated_at: OffsetDateTime,
}

#[derive(FromRow)]
struct LiabilityRow {
    id: Uuid,
    workspace_id: Uuid,
    created_by: Uuid,
    name: String,
    liability_type: String,
    lender_name: Option<String>,
    original_principal: Decimal,
    remaining_balance: Decimal,
    monthly_installment: Decimal,
    interest_rate_annual: Option<Decimal>,
    due_day: Option<i16>,
    remaining_tenor_months: Option<i32>,
    notes: Option<String>,
    is_active: bool,
    archived_at: Option<OffsetDateTime>,
    created_at: OffsetDateTime,
    updated_at: OffsetDateTime,
}

#[derive(FromRow)]
struct NetWorthSnapshotRow {
    id: Uuid,
    workspace_id: Uuid,
    snapshot_month: String,
    total_liquid_cash: Decimal,
    total_investments: Decimal,
    total_manual_assets: Decimal,
    total_assets: Decimal,
    total_credit_liabilities: Decimal,
    total_other_liabilities: Decimal,
    total_liabilities: Decimal,
    net_worth: Decimal,
    created_at: OffsetDateTime,
    updated_at: OffsetDateTime,
}

fn map_manual_asset(r: ManualAssetRow) -> AppResult<ManualAsset> {
    let asset_category = ManualAssetCategory::parse(&r.asset_category).ok_or_else(|| {
        AppError::internal(format!(
            "Unknown manual_asset category: {}",
            r.asset_category
        ))
    })?;
    Ok(ManualAsset {
        id: r.id,
        workspace_id: r.workspace_id,
        created_by: r.created_by,
        name: r.name,
        asset_category,
        estimated_value: r.estimated_value,
        acquisition_cost: r.acquisition_cost,
        valuation_date: r.valuation_date,
        notes: r.notes,
        archived_at: r.archived_at,
        created_at: r.created_at,
        updated_at: r.updated_at,
    })
}

fn map_liability(r: LiabilityRow) -> AppResult<Liability> {
    let liability_type = LiabilityType::parse(&r.liability_type).ok_or_else(|| {
        AppError::internal(format!("Unknown liability_type: {}", r.liability_type))
    })?;
    let due_day = r
        .due_day
        .map(|d| u8::try_from(d).map_err(|_| AppError::internal(format!("Invalid due_day: {d}"))))
        .transpose()?;
    Ok(Liability {
        id: r.id,
        workspace_id: r.workspace_id,
        created_by: r.created_by,
        name: r.name,
        liability_type,
        lender_name: r.lender_name,
        original_principal: r.original_principal,
        remaining_balance: r.remaining_balance,
        monthly_installment: r.monthly_installment,
        interest_rate_annual: r.interest_rate_annual,
        due_day,
        remaining_tenor_months: r.remaining_tenor_months,
        notes: r.notes,
        is_active: r.is_active,
        archived_at: r.archived_at,
        created_at: r.created_at,
        updated_at: r.updated_at,
    })
}

fn map_snapshot(r: NetWorthSnapshotRow) -> NetWorthSnapshot {
    NetWorthSnapshot {
        id: r.id,
        workspace_id: r.workspace_id,
        snapshot_month: r.snapshot_month.trim().to_string(),
        total_liquid_cash: r.total_liquid_cash,
        total_investments: r.total_investments,
        total_manual_assets: r.total_manual_assets,
        total_assets: r.total_assets,
        total_credit_liabilities: r.total_credit_liabilities,
        total_other_liabilities: r.total_other_liabilities,
        total_liabilities: r.total_liabilities,
        net_worth: r.net_worth,
        created_at: r.created_at,
        updated_at: r.updated_at,
    }
}

impl NetWorthStore for PostgresNetWorthRepository {
    async fn create_manual_asset(&self, record: NewManualAssetRecord) -> AppResult<ManualAsset> {
        let row = sqlx::query_as::<_, ManualAssetRow>(
            r#"
            INSERT INTO manual_assets (
                id, workspace_id, created_by, name, asset_category,
                estimated_value, acquisition_cost, valuation_date, notes
            )
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)
            RETURNING
                id, workspace_id, created_by, name, asset_category,
                estimated_value, acquisition_cost, valuation_date, notes,
                archived_at, created_at, updated_at
            "#,
        )
        .bind(record.id)
        .bind(record.workspace_id)
        .bind(record.created_by)
        .bind(record.name)
        .bind(record.asset_category.as_str())
        .bind(record.estimated_value)
        .bind(record.acquisition_cost)
        .bind(record.valuation_date)
        .bind(record.notes)
        .fetch_one(&self.db_pool)
        .await
        .map_err(map_sqlx_error)?;

        map_manual_asset(row)
    }

    async fn list_manual_assets(
        &self,
        workspace_id: Uuid,
        include_archived: bool,
    ) -> AppResult<Vec<ManualAsset>> {
        let rows = sqlx::query_as::<_, ManualAssetRow>(
            r#"
            SELECT
                id, workspace_id, created_by, name, asset_category,
                estimated_value, acquisition_cost, valuation_date, notes,
                archived_at, created_at, updated_at
            FROM manual_assets
            WHERE workspace_id = $1
              AND ($2 OR archived_at IS NULL)
            ORDER BY estimated_value DESC, name ASC
            "#,
        )
        .bind(workspace_id)
        .bind(include_archived)
        .fetch_all(&self.db_pool)
        .await
        .map_err(map_sqlx_error)?;

        rows.into_iter().map(map_manual_asset).collect()
    }

    async fn find_manual_asset_by_id(
        &self,
        workspace_id: Uuid,
        asset_id: Uuid,
    ) -> AppResult<Option<ManualAsset>> {
        let row = sqlx::query_as::<_, ManualAssetRow>(
            r#"
            SELECT
                m.id, m.workspace_id, m.created_by, m.name, m.asset_category,
                m.estimated_value, m.acquisition_cost, m.valuation_date, m.notes,
                m.archived_at, m.created_at, m.updated_at
            FROM manual_assets AS m
            WHERE m.workspace_id = $1
              AND m.id = $2
            "#,
        )
        .bind(workspace_id)
        .bind(asset_id)
        .fetch_optional(&self.db_pool)
        .await
        .map_err(map_sqlx_error)?;

        row.map(map_manual_asset).transpose()
    }

    async fn update_manual_asset(
        &self,
        workspace_id: Uuid,
        asset_id: Uuid,
        patch: UpdateManualAssetPatch,
    ) -> AppResult<ManualAsset> {
        let row = sqlx::query_as::<_, ManualAssetRow>(
            r#"
            UPDATE manual_assets
            SET name             = $3,
                asset_category   = $4,
                estimated_value  = $5,
                acquisition_cost = $6,
                valuation_date   = $7,
                notes            = $8,
                updated_at       = NOW()
            WHERE workspace_id = $1
              AND id = $2
            RETURNING
                id, workspace_id, created_by, name, asset_category,
                estimated_value, acquisition_cost, valuation_date, notes,
                archived_at, created_at, updated_at
            "#,
        )
        .bind(workspace_id)
        .bind(asset_id)
        .bind(patch.name)
        .bind(patch.asset_category.as_str())
        .bind(patch.estimated_value)
        .bind(patch.acquisition_cost)
        .bind(patch.valuation_date)
        .bind(patch.notes)
        .fetch_one(&self.db_pool)
        .await
        .map_err(map_sqlx_error)?;

        map_manual_asset(row)
    }

    async fn archive_manual_asset(&self, workspace_id: Uuid, asset_id: Uuid) -> AppResult<bool> {
        let archived_id = sqlx::query_scalar::<_, Uuid>(
            r#"
            UPDATE manual_assets
            SET archived_at = NOW(), updated_at = NOW()
            WHERE workspace_id = $1 AND id = $2 AND archived_at IS NULL
            RETURNING id
            "#,
        )
        .bind(workspace_id)
        .bind(asset_id)
        .fetch_optional(&self.db_pool)
        .await
        .map_err(map_sqlx_error)?;

        Ok(archived_id.is_some())
    }

    async fn create_liability(&self, record: NewLiabilityRecord) -> AppResult<Liability> {
        let row = sqlx::query_as::<_, LiabilityRow>(
            r#"
            INSERT INTO liabilities (
                id, workspace_id, created_by, name, liability_type, lender_name,
                original_principal, remaining_balance, monthly_installment,
                interest_rate_annual, due_day, remaining_tenor_months, notes
            )
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13)
            RETURNING
                id, workspace_id, created_by, name, liability_type, lender_name,
                original_principal, remaining_balance, monthly_installment,
                interest_rate_annual, due_day, remaining_tenor_months, notes,
                is_active, archived_at, created_at, updated_at
            "#,
        )
        .bind(record.id)
        .bind(record.workspace_id)
        .bind(record.created_by)
        .bind(record.name)
        .bind(record.liability_type.as_str())
        .bind(record.lender_name)
        .bind(record.original_principal)
        .bind(record.remaining_balance)
        .bind(record.monthly_installment)
        .bind(record.interest_rate_annual)
        .bind(record.due_day.map(i16::from))
        .bind(record.remaining_tenor_months)
        .bind(record.notes)
        .fetch_one(&self.db_pool)
        .await
        .map_err(map_sqlx_error)?;

        map_liability(row)
    }

    async fn list_liabilities(
        &self,
        workspace_id: Uuid,
        include_archived: bool,
    ) -> AppResult<Vec<Liability>> {
        let rows = sqlx::query_as::<_, LiabilityRow>(
            r#"
            SELECT
                id, workspace_id, created_by, name, liability_type, lender_name,
                original_principal, remaining_balance, monthly_installment,
                interest_rate_annual, due_day, remaining_tenor_months, notes,
                is_active, archived_at, created_at, updated_at
            FROM liabilities
            WHERE workspace_id = $1
              AND ($2 OR archived_at IS NULL)
            ORDER BY remaining_balance DESC, name ASC
            "#,
        )
        .bind(workspace_id)
        .bind(include_archived)
        .fetch_all(&self.db_pool)
        .await
        .map_err(map_sqlx_error)?;

        rows.into_iter().map(map_liability).collect()
    }

    async fn find_liability_by_id(
        &self,
        workspace_id: Uuid,
        liability_id: Uuid,
    ) -> AppResult<Option<Liability>> {
        let row = sqlx::query_as::<_, LiabilityRow>(
            r#"
            SELECT
                l.id, l.workspace_id, l.created_by, l.name, l.liability_type, l.lender_name,
                l.original_principal, l.remaining_balance, l.monthly_installment,
                l.interest_rate_annual, l.due_day, l.remaining_tenor_months, l.notes,
                l.is_active, l.archived_at, l.created_at, l.updated_at
            FROM liabilities AS l
            WHERE l.workspace_id = $1
              AND l.id = $2
            "#,
        )
        .bind(workspace_id)
        .bind(liability_id)
        .fetch_optional(&self.db_pool)
        .await
        .map_err(map_sqlx_error)?;

        row.map(map_liability).transpose()
    }

    async fn update_liability(
        &self,
        workspace_id: Uuid,
        liability_id: Uuid,
        patch: UpdateLiabilityPatch,
    ) -> AppResult<Liability> {
        let row = sqlx::query_as::<_, LiabilityRow>(
            r#"
            UPDATE liabilities
            SET name                   = $3,
                liability_type         = $4,
                lender_name            = $5,
                original_principal     = $6,
                remaining_balance      = $7,
                monthly_installment    = $8,
                interest_rate_annual   = $9,
                due_day                = $10,
                remaining_tenor_months = $11,
                is_active              = $12,
                notes                  = $13,
                updated_at             = NOW()
            WHERE workspace_id = $1
              AND id = $2
            RETURNING
                id, workspace_id, created_by, name, liability_type, lender_name,
                original_principal, remaining_balance, monthly_installment,
                interest_rate_annual, due_day, remaining_tenor_months, notes,
                is_active, archived_at, created_at, updated_at
            "#,
        )
        .bind(workspace_id)
        .bind(liability_id)
        .bind(patch.name)
        .bind(patch.liability_type.as_str())
        .bind(patch.lender_name)
        .bind(patch.original_principal)
        .bind(patch.remaining_balance)
        .bind(patch.monthly_installment)
        .bind(patch.interest_rate_annual)
        .bind(patch.due_day.map(i16::from))
        .bind(patch.remaining_tenor_months)
        .bind(patch.is_active)
        .bind(patch.notes)
        .fetch_one(&self.db_pool)
        .await
        .map_err(map_sqlx_error)?;

        map_liability(row)
    }

    async fn archive_liability(&self, workspace_id: Uuid, liability_id: Uuid) -> AppResult<bool> {
        let res = sqlx::query(
            r#"
            UPDATE liabilities
            SET is_active   = FALSE,
                archived_at = NOW(),
                updated_at  = NOW()
            WHERE workspace_id = $1
              AND id = $2
              AND archived_at IS NULL
            "#,
        )
        .bind(workspace_id)
        .bind(liability_id)
        .execute(&self.db_pool)
        .await
        .map_err(map_sqlx_error)?;

        Ok(res.rows_affected() > 0)
    }

    async fn list_workspace_accounts(&self, workspace_id: Uuid) -> AppResult<Vec<Account>> {
        self.account_repo
            .list_accounts(workspace_id, false, None)
            .await
    }

    async fn list_active_investments(&self, workspace_id: Uuid) -> AppResult<Vec<InvestmentAsset>> {
        self.investment_repo.list_assets(workspace_id, false).await
    }

    async fn list_ticker_quotes(&self, symbols: &[String]) -> AppResult<Vec<MarketTickerQuote>> {
        self.ticker_store.list_quotes_by_symbols(symbols).await
    }

    async fn list_recent_snapshots(
        &self,
        workspace_id: Uuid,
        limit: u32,
    ) -> AppResult<Vec<NetWorthSnapshot>> {
        let rows = sqlx::query_as::<_, NetWorthSnapshotRow>(
            r#"
            SELECT
                id, workspace_id, snapshot_month,
                total_liquid_cash, total_investments, total_manual_assets, total_assets,
                total_credit_liabilities, total_other_liabilities, total_liabilities,
                net_worth, created_at, updated_at
            FROM net_worth_snapshots
            WHERE workspace_id = $1
            ORDER BY snapshot_month DESC
            LIMIT $2
            "#,
        )
        .bind(workspace_id)
        .bind(i64::from(limit))
        .fetch_all(&self.db_pool)
        .await
        .map_err(map_sqlx_error)?;

        Ok(rows.into_iter().map(map_snapshot).collect())
    }

    async fn upsert_snapshot(
        &self,
        record: UpsertNetWorthSnapshotRecord,
    ) -> AppResult<NetWorthSnapshot> {
        let row = sqlx::query_as::<_, NetWorthSnapshotRow>(
            r#"
            INSERT INTO net_worth_snapshots (
                id, workspace_id, snapshot_month,
                total_liquid_cash, total_investments, total_manual_assets, total_assets,
                total_credit_liabilities, total_other_liabilities, total_liabilities,
                net_worth
            )
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)
            ON CONFLICT (workspace_id, snapshot_month)
            DO UPDATE SET
                total_liquid_cash        = EXCLUDED.total_liquid_cash,
                total_investments        = EXCLUDED.total_investments,
                total_manual_assets      = EXCLUDED.total_manual_assets,
                total_assets             = EXCLUDED.total_assets,
                total_credit_liabilities = EXCLUDED.total_credit_liabilities,
                total_other_liabilities  = EXCLUDED.total_other_liabilities,
                total_liabilities        = EXCLUDED.total_liabilities,
                net_worth                = EXCLUDED.net_worth,
                updated_at               = NOW()
            RETURNING
                id, workspace_id, snapshot_month,
                total_liquid_cash, total_investments, total_manual_assets, total_assets,
                total_credit_liabilities, total_other_liabilities, total_liabilities,
                net_worth, created_at, updated_at
            "#,
        )
        .bind(record.id)
        .bind(record.workspace_id)
        .bind(record.snapshot_month)
        .bind(record.total_liquid_cash)
        .bind(record.total_investments)
        .bind(record.total_manual_assets)
        .bind(record.total_assets)
        .bind(record.total_credit_liabilities)
        .bind(record.total_other_liabilities)
        .bind(record.total_liabilities)
        .bind(record.net_worth)
        .fetch_one(&self.db_pool)
        .await
        .map_err(map_sqlx_error)?;

        Ok(map_snapshot(row))
    }

    async fn list_active_workspace_ids(&self) -> AppResult<Vec<Uuid>> {
        let ids = sqlx::query_scalar::<_, Uuid>(
            r#"
            SELECT id
            FROM workspaces
            WHERE archived_at IS NULL
            ORDER BY created_at ASC
            "#,
        )
        .fetch_all(&self.db_pool)
        .await
        .map_err(map_sqlx_error)?;

        Ok(ids)
    }
}
