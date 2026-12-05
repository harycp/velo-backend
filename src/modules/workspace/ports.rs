//! Framework-agnostic persistence port (`WorkspaceStore`) for multi-tenant Workspace CRUD,
//! RBAC member management, and Financial Ratio Settings.

use std::future::Future;

use uuid::Uuid;

use crate::{
    domain::{
        common::WorkspaceRole,
        workspace::{
            Workspace, WorkspaceKind, WorkspaceMember, WorkspaceSettings, WorkspaceSummaryResponse,
        },
    },
    pkg::error::AppResult,
};

#[derive(Debug, Clone)]
pub struct NewWorkspaceBundle {
    pub workspace_id: Uuid,
    pub owner_user_id: Uuid,
    pub name: String,
    pub workspace_kind: WorkspaceKind,
    pub base_currency: String,
    pub timezone: String,
    pub is_default: bool,
    pub default_settings: WorkspaceSettings,
}

#[derive(Debug, Clone)]
pub struct UpdateWorkspacePatch {
    pub name: Option<String>,
    pub workspace_kind: Option<WorkspaceKind>,
    pub timezone: Option<String>,
}

#[derive(Debug, Clone)]
pub struct InvitedUserIdentity {
    pub user_id: Uuid,
    pub email: String,
    pub full_name: String,
    pub is_active: bool,
}

pub trait WorkspaceStore: Send + Sync + Clone + 'static {
    fn create_workspace_with_defaults(
        &self,
        bundle: NewWorkspaceBundle,
    ) -> impl Future<Output = AppResult<WorkspaceSummaryResponse>> + Send;

    fn list_user_workspaces(
        &self,
        user_id: Uuid,
    ) -> impl Future<Output = AppResult<Vec<WorkspaceSummaryResponse>>> + Send;

    fn find_workspace_by_id(
        &self,
        workspace_id: Uuid,
    ) -> impl Future<Output = AppResult<Option<Workspace>>> + Send;

    fn update_workspace(
        &self,
        workspace_id: Uuid,
        patch: UpdateWorkspacePatch,
    ) -> impl Future<Output = AppResult<Workspace>> + Send;

    fn is_default_workspace_for_any_member(
        &self,
        workspace_id: Uuid,
    ) -> impl Future<Output = AppResult<bool>> + Send;

    fn archive_workspace(&self, workspace_id: Uuid) -> impl Future<Output = AppResult<()>> + Send;

    fn get_settings(
        &self,
        workspace_id: Uuid,
    ) -> impl Future<Output = AppResult<Option<WorkspaceSettings>>> + Send;

    fn upsert_settings(
        &self,
        settings: &WorkspaceSettings,
    ) -> impl Future<Output = AppResult<WorkspaceSettings>> + Send;

    fn list_members(
        &self,
        workspace_id: Uuid,
    ) -> impl Future<Output = AppResult<Vec<WorkspaceMember>>> + Send;

    fn find_member(
        &self,
        workspace_id: Uuid,
        user_id: Uuid,
    ) -> impl Future<Output = AppResult<Option<WorkspaceMember>>> + Send;

    fn count_owners(&self, workspace_id: Uuid) -> impl Future<Output = AppResult<i64>> + Send;

    fn find_user_by_email(
        &self,
        email_lower: &str,
    ) -> impl Future<Output = AppResult<Option<InvitedUserIdentity>>> + Send;

    fn add_member(
        &self,
        workspace_id: Uuid,
        user_id: Uuid,
        role: WorkspaceRole,
    ) -> impl Future<Output = AppResult<WorkspaceMember>> + Send;

    fn update_member_role(
        &self,
        workspace_id: Uuid,
        user_id: Uuid,
        role: WorkspaceRole,
    ) -> impl Future<Output = AppResult<WorkspaceMember>> + Send;

    fn remove_member(
        &self,
        workspace_id: Uuid,
        user_id: Uuid,
    ) -> impl Future<Output = AppResult<()>> + Send;
}
