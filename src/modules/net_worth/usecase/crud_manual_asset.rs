use rust_decimal::Decimal;
use uuid::Uuid;

use super::NetWorthUsecase;
use crate::{
    domain::{
        common::{trim_optional_string, WorkspaceAuthCtx},
        net_worth::{
            CreateManualAssetRequest, IncludeArchivedQuery, ManualAsset, UpdateManualAssetRequest,
        },
    },
    modules::net_worth::ports::{NetWorthStore, NewManualAssetRecord, UpdateManualAssetPatch},
    pkg::{
        error::{AppError, AppResult, ErrorReason},
        security::rbac::require_writer,
        time::calendar::today_wib,
    },
};

impl<R: NetWorthStore> NetWorthUsecase<R> {
    pub async fn list_manual_assets(
        &self,
        ctx: &WorkspaceAuthCtx,
        query: IncludeArchivedQuery,
    ) -> AppResult<Vec<ManualAsset>> {
        self.repo
            .list_manual_assets(ctx.workspace_id, query.include_archived.unwrap_or(false))
            .await
    }

    pub async fn create_manual_asset(
        &self,
        ctx: &WorkspaceAuthCtx,
        req: CreateManualAssetRequest,
    ) -> AppResult<ManualAsset> {
        // 1. Enforce writer RBAC and validate non-negative asset valuation fields.
        require_writer(ctx)?;
        let name = req.name.trim().to_string();
        validate_manual_asset_values(&name, req.estimated_value, req.acquisition_cost)?;

        // 2. Persist manual physical/illiquid asset inside ctx.workspace_id.
        self.repo
            .create_manual_asset(NewManualAssetRecord {
                id: Uuid::now_v7(),
                workspace_id: ctx.workspace_id,
                created_by: ctx.user_id,
                name,
                asset_category: req.asset_category,
                estimated_value: req.estimated_value.round_dp(4),
                acquisition_cost: req.acquisition_cost.map(|v| v.round_dp(4)),
                valuation_date: req.valuation_date.unwrap_or_else(today_wib),
                notes: trim_optional_string(req.notes),
            })
            .await
    }

    pub async fn update_manual_asset(
        &self,
        ctx: &WorkspaceAuthCtx,
        asset_id: Uuid,
        req: UpdateManualAssetRequest,
    ) -> AppResult<ManualAsset> {
        // 1. Enforce writer RBAC and load existing manual asset inside ctx.workspace_id.
        require_writer(ctx)?;
        let Some(existing) = self
            .repo
            .find_manual_asset_by_id(ctx.workspace_id, asset_id)
            .await?
        else {
            return Err(AppError::not_found(
                ErrorReason::NotFound,
                "Aset manual tidak ditemukan pada Workspace ini",
            ));
        };

        // 2. Merge patch fields and validate non-negative valuation invariants.
        let name = req
            .name
            .map(|n| n.trim().to_string())
            .unwrap_or(existing.name);
        let estimated_value = req.estimated_value.unwrap_or(existing.estimated_value);
        let acquisition_cost = req.acquisition_cost.or(existing.acquisition_cost);
        validate_manual_asset_values(&name, estimated_value, acquisition_cost)?;

        let notes = match req.notes {
            Some(raw) => trim_optional_string(Some(raw)),
            None => existing.notes,
        };

        // 3. Persist updated valuation.
        self.repo
            .update_manual_asset(
                ctx.workspace_id,
                asset_id,
                UpdateManualAssetPatch {
                    name,
                    asset_category: req.asset_category.unwrap_or(existing.asset_category),
                    estimated_value: estimated_value.round_dp(4),
                    acquisition_cost: acquisition_cost.map(|v| v.round_dp(4)),
                    valuation_date: req.valuation_date.unwrap_or(existing.valuation_date),
                    notes,
                },
            )
            .await
    }

    pub async fn archive_manual_asset(
        &self,
        ctx: &WorkspaceAuthCtx,
        asset_id: Uuid,
    ) -> AppResult<()> {
        require_writer(ctx)?;
        let archived = self
            .repo
            .archive_manual_asset(ctx.workspace_id, asset_id)
            .await?;
        if !archived {
            return Err(AppError::not_found(
                ErrorReason::NotFound,
                "Aset manual tidak ditemukan pada Workspace ini",
            ));
        }
        Ok(())
    }
}

fn validate_manual_asset_values(
    name: &str,
    estimated_value: Decimal,
    acquisition_cost: Option<Decimal>,
) -> AppResult<()> {
    if name.len() < 2 {
        return Err(AppError::bad_request(
            ErrorReason::ValidationError,
            "Nama aset manual minimal 2 karakter",
        ));
    }
    if estimated_value < Decimal::ZERO {
        return Err(AppError::bad_request(
            ErrorReason::ValidationError,
            "Nilai estimasi aset tidak boleh bernilai negatif",
        ));
    }
    if acquisition_cost.is_some_and(|c| c < Decimal::ZERO) {
        return Err(AppError::bad_request(
            ErrorReason::ValidationError,
            "Harga perolehan aset tidak boleh bernilai negatif",
        ));
    }
    Ok(())
}
