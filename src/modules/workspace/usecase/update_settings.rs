use crate::{
    domain::{
        common::WorkspaceAuthCtx,
        workspace::{UpdateWorkspaceSettingsRequest, WorkspaceSettings},
    },
    modules::workspace::{ports::WorkspaceStore, usecase::WorkspaceUsecase},
    pkg::error::{AppError, AppResult, ErrorReason},
};

impl<R: WorkspaceStore> WorkspaceUsecase<R> {
    pub async fn get_settings(&self, ctx: &WorkspaceAuthCtx) -> AppResult<WorkspaceSettings> {
        // 1. Load workspace financial ratio settings (falling back to Sheet-09 defaults if absent)
        let settings = self
            .repo
            .get_settings(ctx.workspace_id)
            .await?
            .unwrap_or_else(|| WorkspaceSettings::defaults_for(ctx.workspace_id));
        Ok(settings)
    }

    pub async fn update_settings(
        &self,
        ctx: &WorkspaceAuthCtx,
        req: UpdateWorkspaceSettingsRequest,
    ) -> AppResult<WorkspaceSettings> {
        // 1. Enforce writer role (OWNER or EDITOR; VIEWER is forbidden)
        Self::require_writer(ctx)?;

        // 2. Load current settings and merge partial PATCH fields
        let mut settings = self.get_settings(ctx).await?;
        if let Some(mode) = req.untracked_cash_ewallet_mode {
            settings.untracked_cash_ewallet_mode = mode;
        }
        if let Some(v) = req.target_savings_rate {
            settings.target_savings_rate = v;
        }
        if let Some(v) = req.target_emergency_fund_months {
            settings.target_emergency_fund_months = v;
        }
        if let Some(v) = req.max_dsr_ratio {
            settings.max_dsr_ratio = v;
        }
        if let Some(v) = req.budget_warning_threshold {
            settings.budget_warning_threshold = v;
        }
        if let Some(v) = req.avg_expense_window_months {
            settings.avg_expense_window_months = v;
        }
        if let Some(v) = req.max_needs_ratio {
            settings.max_needs_ratio = v;
        }
        if let Some(v) = req.max_wants_ratio {
            settings.max_wants_ratio = v;
        }
        if let Some(v) = req.max_debt_to_asset_ratio {
            settings.max_debt_to_asset_ratio = v;
        }

        // 3. Validate all domain financial ratio invariants (0..=1, >0..=1, 1..=36, 1..=12)
        if let Err(msg) = settings.validate_invariants() {
            return Err(AppError::bad_request(ErrorReason::ValidationError, msg));
        }

        // 4. Persist validated financial settings atomically
        self.repo.upsert_settings(&settings).await
    }
}
