use uuid::Uuid;

use crate::{
    domain::{
        common::AuthenticatedUser,
        workspace::{CreateWorkspaceRequest, WorkspaceSettings, WorkspaceSummaryResponse},
    },
    modules::workspace::{
        ports::{NewWorkspaceBundle, WorkspaceStore},
        usecase::WorkspaceUsecase,
    },
    pkg::{
        constants::{DEFAULT_BASE_CURRENCY, DEFAULT_TIMEZONE_WIB},
        error::AppResult,
    },
};

impl<R: WorkspaceStore> WorkspaceUsecase<R> {
    pub async fn create_workspace(
        &self,
        auth_user: &AuthenticatedUser,
        req: CreateWorkspaceRequest,
    ) -> AppResult<WorkspaceSummaryResponse> {
        // 1. Normalize workspace name, ISO-4217 base currency, and timezone defaults
        let name = req.name.trim().to_string();
        let base_currency = req
            .base_currency
            .map(|c| c.trim().to_ascii_uppercase())
            .filter(|c| !c.is_empty())
            .unwrap_or_else(|| DEFAULT_BASE_CURRENCY.to_string());
        let timezone = req
            .timezone
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty())
            .unwrap_or_else(|| DEFAULT_TIMEZONE_WIB.to_string());

        // 2. Generate UUIDv7 and prepare canonical Sheet-09 default settings (non-default secondary book)
        let workspace_id = Uuid::now_v7();
        let bundle = NewWorkspaceBundle {
            workspace_id,
            owner_user_id: auth_user.user_id,
            name,
            workspace_kind: req.workspace_kind,
            base_currency,
            timezone,
            is_default: false,
            default_settings: WorkspaceSettings::defaults_for(workspace_id),
        };

        // 3. Atomically create workspace, OWNER membership, default settings & 20 standard categories
        self.repo.create_workspace_with_defaults(bundle).await
    }
}
