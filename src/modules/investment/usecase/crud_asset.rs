use rust_decimal::Decimal;
use uuid::Uuid;

use super::InvestmentUsecase;
use crate::domain::common::{trim_optional_string, WorkspaceAuthCtx};
use crate::domain::investment::{
    parse_canonical_ticker, CanonicalTickerSpec, CreateInvestmentAssetRequest,
    InvestmentAssetDetailResponse, InvestmentAssetValuation, InvestmentPortfolioResponse,
    InvestmentPortfolioSummary, ListInvestmentsQuery, PricingMode, UpdateInvestmentAssetRequest,
};
use crate::modules::investment::ports::{
    InvestmentStore, NewInvestmentAssetRecord, UpdateInvestmentAssetPatch,
};
use crate::pkg::error::{AppError, AppResult, ErrorReason};
use crate::pkg::security::rbac::require_writer;

impl<R: InvestmentStore> InvestmentUsecase<R> {
    pub async fn get_portfolio(
        &self,
        ctx: &WorkspaceAuthCtx,
        query: ListInvestmentsQuery,
    ) -> AppResult<InvestmentPortfolioResponse> {
        // 1. Load workspace investment assets strictly scoped to ctx.workspace_id.
        let include_archived = query.include_archived.unwrap_or(false);
        let assets = self
            .repo
            .list_assets(ctx.workspace_id, include_archived)
            .await?;

        // 2. Resolve cached ticker prices strictly from L1/L2 cache or `market_tickers` DB (0 live API calls!).
        let quotes = self.load_cached_quotes_for_assets(&assets).await?;

        // 3. Evaluate per-asset market value, unrealized PnL, and portfolio rollup totals.
        let mut valuations = Vec::with_capacity(assets.len());
        let mut active_assets_count: usize = 0;
        let mut total_cost_basis = Decimal::ZERO;
        let mut total_market_value = Decimal::ZERO;
        let mut total_unrealized_pnl = Decimal::ZERO;
        let mut total_realized_pnl = Decimal::ZERO;
        let mut total_dividends = Decimal::ZERO;

        for asset in assets {
            let val = Self::valuate_asset(asset, &quotes);
            if val.asset.archived_at.is_none() {
                active_assets_count = active_assets_count.saturating_add(1);
                total_cost_basis += val.asset.total_cost_basis;
                total_market_value += val.market_value;
                total_unrealized_pnl += val.unrealized_pnl;
                total_realized_pnl += val.asset.realized_pnl;
                total_dividends += val.asset.total_dividends;
            }
            valuations.push(val);
        }

        let total_unrealized_pnl_percent = if total_cost_basis > Decimal::ZERO {
            ((total_unrealized_pnl / total_cost_basis) * Decimal::from(100)).round_dp(2)
        } else {
            Decimal::ZERO
        };
        let total_net_return =
            (total_unrealized_pnl + total_realized_pnl + total_dividends).round_dp(2);

        Ok(InvestmentPortfolioResponse {
            summary: InvestmentPortfolioSummary {
                active_assets_count,
                total_cost_basis: total_cost_basis.round_dp(2),
                total_market_value: total_market_value.round_dp(2),
                total_unrealized_pnl: total_unrealized_pnl.round_dp(2),
                total_unrealized_pnl_percent,
                total_realized_pnl: total_realized_pnl.round_dp(2),
                total_dividends: total_dividends.round_dp(2),
                total_net_return,
            },
            assets: valuations,
        })
    }

    pub async fn get_asset_detail(
        &self,
        ctx: &WorkspaceAuthCtx,
        asset_id: Uuid,
    ) -> AppResult<InvestmentAssetDetailResponse> {
        // 1. Load asset strictly scoped to ctx.workspace_id.
        let Some(asset) = self
            .repo
            .find_asset_by_id(ctx.workspace_id, asset_id)
            .await?
        else {
            return Err(AppError::not_found(
                ErrorReason::NotFound,
                "Aset investasi tidak ditemukan pada Workspace ini",
            ));
        };

        // 2. Resolve cached price and chronological trade history.
        let quotes = self
            .load_cached_quotes_for_assets(std::slice::from_ref(&asset))
            .await?;
        let transactions = self
            .repo
            .list_asset_transactions(ctx.workspace_id, asset_id)
            .await?;
        let valuation = Self::valuate_asset(asset, &quotes);

        Ok(InvestmentAssetDetailResponse {
            valuation,
            transactions,
        })
    }

    pub async fn create_asset(
        &self,
        ctx: &WorkspaceAuthCtx,
        req: CreateInvestmentAssetRequest,
    ) -> AppResult<InvestmentAssetValuation> {
        // 1. Enforce writer RBAC and validate pricing mode, canonical ticker, and manual price.
        require_writer(ctx)?;
        let name = req.name.trim().to_string();
        if name.len() < 2 {
            return Err(AppError::bad_request(
                ErrorReason::ValidationError,
                "Nama aset investasi minimal 2 karakter",
            ));
        }

        let ticker_spec = validate_pricing_config(
            req.pricing_mode,
            req.ticker_symbol.as_deref(),
            req.manual_market_price,
        )?;

        // 2. Persist asset (and auto-register placeholder market_tickers row if AUTO_TICKER).
        let created = self
            .repo
            .create_asset(NewInvestmentAssetRecord {
                id: Uuid::now_v7(),
                workspace_id: ctx.workspace_id,
                created_by: ctx.user_id,
                name,
                asset_class: req.asset_class,
                pricing_mode: req.pricing_mode,
                ticker_spec,
                manual_market_price: req.manual_market_price,
                notes: trim_optional_string(req.notes),
            })
            .await?;

        let quotes = self
            .load_cached_quotes_for_assets(std::slice::from_ref(&created))
            .await?;
        Ok(Self::valuate_asset(created, &quotes))
    }

    pub async fn update_asset(
        &self,
        ctx: &WorkspaceAuthCtx,
        asset_id: Uuid,
        req: UpdateInvestmentAssetRequest,
    ) -> AppResult<InvestmentAssetValuation> {
        // 1. Enforce writer RBAC and load existing asset inside ctx.workspace_id.
        require_writer(ctx)?;
        let Some(existing) = self
            .repo
            .find_asset_by_id(ctx.workspace_id, asset_id)
            .await?
        else {
            return Err(AppError::not_found(
                ErrorReason::NotFound,
                "Aset investasi tidak ditemukan pada Workspace ini",
            ));
        };

        // 2. Merge patch fields and validate pricing configuration.
        let name = req
            .name
            .map(|n| n.trim().to_string())
            .unwrap_or(existing.name);
        if name.len() < 2 {
            return Err(AppError::bad_request(
                ErrorReason::ValidationError,
                "Nama aset investasi minimal 2 karakter",
            ));
        }

        let pricing_mode = req.pricing_mode.unwrap_or(existing.pricing_mode);
        let raw_ticker = req.ticker_symbol.or(existing.ticker_symbol);
        let manual_market_price = req.manual_market_price.or(existing.manual_market_price);
        let ticker_spec =
            validate_pricing_config(pricing_mode, raw_ticker.as_deref(), manual_market_price)?;

        let notes = match req.notes {
            Some(raw) => trim_optional_string(Some(raw)),
            None => existing.notes,
        };

        // 3. Persist update and compute fresh valuation from cached prices.
        let updated = self
            .repo
            .update_asset(
                ctx.workspace_id,
                asset_id,
                UpdateInvestmentAssetPatch {
                    name,
                    pricing_mode,
                    ticker_spec,
                    manual_market_price,
                    notes,
                },
            )
            .await?;

        let quotes = self
            .load_cached_quotes_for_assets(std::slice::from_ref(&updated))
            .await?;
        Ok(Self::valuate_asset(updated, &quotes))
    }

    pub async fn archive_asset(&self, ctx: &WorkspaceAuthCtx, asset_id: Uuid) -> AppResult<()> {
        // 1. Enforce writer RBAC and soft-archive asset inside ctx.workspace_id.
        require_writer(ctx)?;
        let changed = self.repo.archive_asset(ctx.workspace_id, asset_id).await?;
        if !changed {
            return Err(AppError::not_found(
                ErrorReason::NotFound,
                "Aset investasi tidak ditemukan pada Workspace ini",
            ));
        }
        Ok(())
    }
}

fn validate_pricing_config(
    pricing_mode: PricingMode,
    raw_ticker: Option<&str>,
    manual_price: Option<Decimal>,
) -> AppResult<Option<CanonicalTickerSpec>> {
    if let Some(price) = manual_price {
        if price < Decimal::ZERO {
            return Err(AppError::bad_request(
                ErrorReason::ValidationError,
                "Harga pasar manual tidak boleh bernilai negatif",
            ));
        }
    }

    match pricing_mode {
        PricingMode::AutoTicker => {
            let raw = raw_ticker
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    AppError::bad_request(
                        ErrorReason::ValidationError,
                        "Mode AUTO_TICKER wajib menyertakan tickerSymbol (contoh: IDX:BBCA, US:AAPL, CRYPTO:BTC, METAL:XAU_GRAM_IDR)",
                    )
                })?;
            let spec = parse_canonical_ticker(raw).ok_or_else(|| {
                AppError::bad_request(
                    ErrorReason::ValidationError,
                    format!(
                        "Format tickerSymbol '{raw}' tidak dikenali (gunakan prefix IDX:, US:, CRYPTO:, atau METAL:XAU_GRAM_IDR)"
                    ),
                )
            })?;
            Ok(Some(spec))
        }
        PricingMode::Manual => Ok(None),
    }
}
