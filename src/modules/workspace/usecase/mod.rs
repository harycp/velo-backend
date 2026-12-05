mod create_workspace;
mod list_workspaces;
mod manage_members;
mod update_settings;

use uuid::Uuid;

pub use crate::modules::workspace::ports::WorkspaceStore;
use crate::{
    domain::common::WorkspaceAuthCtx,
    pkg::{
        cache::HybridCache,
        constants::{CACHE_PREFIX_WORKSPACE_DEFAULT, CACHE_PREFIX_WORKSPACE_MEMBER},
        error::{AppError, AppResult, ErrorReason},
    },
};

#[derive(Clone)]
pub struct WorkspaceUsecase<R: WorkspaceStore> {
    pub(crate) repo: R,
    pub(crate) cache: HybridCache,
}

impl<R: WorkspaceStore> WorkspaceUsecase<R> {
    #[must_use]
    pub const fn new(repo: R, cache: HybridCache) -> Self {
        Self { repo, cache }
    }

    pub(crate) fn require_writer(ctx: &WorkspaceAuthCtx) -> AppResult<()> {
        if !ctx.role.can_write() {
            return Err(AppError::forbidden(
                ErrorReason::InsufficientWorkspaceRole,
                "Peran VIEWER tidak memiliki izin untuk mengubah data workspace",
            ));
        }
        Ok(())
    }

    pub(crate) fn require_owner(ctx: &WorkspaceAuthCtx) -> AppResult<()> {
        if !ctx.role.can_manage_members() {
            return Err(AppError::forbidden(
                ErrorReason::InsufficientWorkspaceRole,
                "Tindakan ini hanya diizinkan untuk peran OWNER workspace",
            ));
        }
        Ok(())
    }

    pub(crate) async fn evict_member_cache(&self, user_id: Uuid, workspace_id: Uuid) {
        self.cache
            .invalidate_l1(&format!(
                "{CACHE_PREFIX_WORKSPACE_MEMBER}{user_id}:{workspace_id}"
            ))
            .await;
        self.cache
            .invalidate_l1(&format!("{CACHE_PREFIX_WORKSPACE_DEFAULT}{user_id}"))
            .await;
    }
}
