use rust_decimal::Decimal;
use uuid::Uuid;

use super::InvestmentUsecase;
use crate::domain::common::{trim_optional_string, WorkspaceAuthCtx};
use crate::domain::investment::{RecordInvestmentTradeRequest, RecordTradeResponse};
use crate::modules::investment::ports::{InvestmentStore, RecordTradeCommand};
use crate::pkg::error::{AppError, AppResult, ErrorReason};
use crate::pkg::security::rbac::require_writer;

impl<R: InvestmentStore> InvestmentUsecase<R> {
    pub async fn record_trade(
        &self,
        ctx: &WorkspaceAuthCtx,
        asset_id: Uuid,
        req: RecordInvestmentTradeRequest,
    ) -> AppResult<RecordTradeResponse> {
        // 1. Enforce writer RBAC and reject negative broker fees before opening DB transaction.
        require_writer(ctx)?;
        let fee_amount = req.fee_amount.unwrap_or(Decimal::ZERO);
        if fee_amount < Decimal::ZERO {
            return Err(AppError::bad_request(
                ErrorReason::ValidationError,
                "Biaya transaksi investasi (feeAmount) tidak boleh bernilai negatif",
            ));
        }

        // 2. Execute atomic Moving Average trade + optional settlement account ledger mutation.
        let (transaction, updated_asset) = self
            .repo
            .record_trade_atomic(RecordTradeCommand {
                trade_id: Uuid::now_v7(),
                workspace_id: ctx.workspace_id,
                asset_id,
                created_by: ctx.user_id,
                trade_type: req.trade_type,
                trade_date: req.trade_date,
                units: req.units,
                price_per_unit: req.price_per_unit,
                gross_amount: req.gross_amount,
                fee_amount,
                settlement_account_id: req.settlement_account_id,
                notes: trim_optional_string(req.notes),
            })
            .await?;

        // 3. Re-evaluate updated asset valuation using L1/L2 cached market quotes (0 external API calls).
        let quotes = self
            .load_cached_quotes_for_assets(std::slice::from_ref(&updated_asset))
            .await?;
        let asset = Self::valuate_asset(updated_asset, &quotes);

        Ok(RecordTradeResponse { transaction, asset })
    }
}
