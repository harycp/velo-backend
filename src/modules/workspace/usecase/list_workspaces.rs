use crate::{
    domain::{
        common::{AuthenticatedUser, WorkspaceAuthCtx},
        workspace::{UpdateWorkspaceRequest, Workspace, WorkspaceSummaryResponse},
    },
    modules::workspace::{
        ports::{UpdateWorkspacePatch, WorkspaceStore},
        usecase::WorkspaceUsecase,
    },
    pkg::error::{AppError, AppResult, ErrorReason},
};

impl<R: WorkspaceStore> WorkspaceUsecase<R> {
    pub async fn list_user_workspaces(
        &self,
        auth_user: &AuthenticatedUser,
    ) -> AppResult<Vec<WorkspaceSummaryResponse>> {
        // 1. Return all active workspaces belonging to the authenticated user (default first)
        self.repo.list_user_workspaces(auth_user.user_id).await
    }

    pub async fn get_current_workspace(&self, ctx: &WorkspaceAuthCtx) -> AppResult<Workspace> {
        // 1. Load active workspace metadata scoped strictly to ctx.workspace_id
        self.repo
            .find_workspace_by_id(ctx.workspace_id)
            .await?
            .ok_or_else(|| AppError::not_found(ErrorReason::NotFound, "Workspace tidak ditemukan"))
    }

    pub async fn update_current_workspace(
        &self,
        ctx: &WorkspaceAuthCtx,
        req: UpdateWorkspaceRequest,
    ) -> AppResult<Workspace> {
        // 1. Enforce OWNER permission before mutating workspace identity metadata
        Self::require_owner(ctx)?;

        // 2. Normalize optional patch fields and reject empty no-op updates
        let patch = UpdateWorkspacePatch {
            name: req.name.map(|n| n.trim().to_string()),
            workspace_kind: req.workspace_kind,
            timezone: req.timezone.map(|t| t.trim().to_string()),
        };
        if patch.name.is_none() && patch.workspace_kind.is_none() && patch.timezone.is_none() {
            return Err(AppError::bad_request(
                ErrorReason::ValidationError,
                "Minimal satu field perubahan workspace harus diisi",
            ));
        }

        // 3. Persist update scoped to ctx.workspace_id
        self.repo.update_workspace(ctx.workspace_id, patch).await
    }

    pub async fn archive_current_workspace(&self, ctx: &WorkspaceAuthCtx) -> AppResult<()> {
        // 1. Enforce OWNER permission before archiving a workspace
        Self::require_owner(ctx)?;

        // 2. Prevent archiving any member's default personal workspace
        if self
            .repo
            .is_default_workspace_for_any_member(ctx.workspace_id)
            .await?
        {
            return Err(AppError::bad_request(
                ErrorReason::BadRequest,
                "Workspace utama (default) tidak dapat diarsipkan",
            ));
        }

        // 3. Fetch current members to evict their L1 membership cache entries after archiving
        let members = self.repo.list_members(ctx.workspace_id).await?;

        // 4. Soft-archive workspace in PostgreSQL
        self.repo.archive_workspace(ctx.workspace_id).await?;

        // 5. Evict L1 RBAC cache for all members of this workspace
        for member in members {
            self.evict_member_cache(member.user_id, ctx.workspace_id)
                .await;
        }
        Ok(())
    }
}
