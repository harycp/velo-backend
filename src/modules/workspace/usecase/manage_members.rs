use uuid::Uuid;

use crate::{
    domain::{
        common::{WorkspaceAuthCtx, WorkspaceRole},
        workspace::{
            InviteWorkspaceMemberRequest, UpdateWorkspaceMemberRoleRequest, WorkspaceMember,
        },
    },
    modules::workspace::{ports::WorkspaceStore, usecase::WorkspaceUsecase},
    pkg::error::{AppError, AppResult, ErrorReason},
};

impl<R: WorkspaceStore> WorkspaceUsecase<R> {
    pub async fn list_members(&self, ctx: &WorkspaceAuthCtx) -> AppResult<Vec<WorkspaceMember>> {
        // 1. List all members scoped strictly to ctx.workspace_id
        self.repo.list_members(ctx.workspace_id).await
    }

    pub async fn invite_member(
        &self,
        ctx: &WorkspaceAuthCtx,
        req: InviteWorkspaceMemberRequest,
    ) -> AppResult<WorkspaceMember> {
        // 1. Only OWNER can invite new workspace members
        Self::require_owner(ctx)?;

        // 2. Look up registered active user by normalized email
        let email_lower = req.email.trim().to_ascii_lowercase();
        let target_user = self
            .repo
            .find_user_by_email(&email_lower)
            .await?
            .ok_or_else(|| {
                AppError::not_found(
                    ErrorReason::NotFound,
                    "Pengguna dengan email tersebut belum terdaftar di Velo",
                )
            })?;

        if !target_user.is_active {
            return Err(AppError::bad_request(
                ErrorReason::BadRequest,
                "Akun pengguna yang diundang sedang tidak aktif",
            ));
        }

        // 3. Persist new membership (409 Conflict if already a member) & refresh L1 cache
        let member = self
            .repo
            .add_member(ctx.workspace_id, target_user.user_id, req.role)
            .await?;
        self.evict_member_cache(target_user.user_id, ctx.workspace_id)
            .await;

        Ok(member)
    }

    pub async fn update_member_role(
        &self,
        ctx: &WorkspaceAuthCtx,
        target_user_id: Uuid,
        req: UpdateWorkspaceMemberRoleRequest,
    ) -> AppResult<WorkspaceMember> {
        // 1. Only OWNER can change member roles
        Self::require_owner(ctx)?;

        // 2. Load existing membership inside ctx.workspace_id
        let existing = self
            .repo
            .find_member(ctx.workspace_id, target_user_id)
            .await?
            .ok_or_else(|| {
                AppError::not_found(ErrorReason::NotFound, "Anggota workspace tidak ditemukan")
            })?;

        // 3. Guard against demoting the last remaining OWNER of the workspace
        if existing.role == WorkspaceRole::Owner && req.role != WorkspaceRole::Owner {
            let owner_count = self.repo.count_owners(ctx.workspace_id).await?;
            if owner_count <= 1 {
                return Err(AppError::bad_request(
                    ErrorReason::BadRequest,
                    "Workspace harus memiliki minimal 1 peran OWNER aktif",
                ));
            }
        }

        // 4. Persist role change and immediately evict target user's L1 RBAC cache
        let updated = self
            .repo
            .update_member_role(ctx.workspace_id, target_user_id, req.role)
            .await?;
        self.evict_member_cache(target_user_id, ctx.workspace_id)
            .await;

        Ok(updated)
    }

    pub async fn remove_member(
        &self,
        ctx: &WorkspaceAuthCtx,
        target_user_id: Uuid,
    ) -> AppResult<()> {
        // 1. Only OWNER can remove workspace members
        Self::require_owner(ctx)?;

        // 2. Load existing membership inside ctx.workspace_id
        let existing = self
            .repo
            .find_member(ctx.workspace_id, target_user_id)
            .await?
            .ok_or_else(|| {
                AppError::not_found(ErrorReason::NotFound, "Anggota workspace tidak ditemukan")
            })?;

        // 3. Prevent removing a member from their own default workspace or leaving 0 owners
        if existing.is_default {
            return Err(AppError::bad_request(
                ErrorReason::BadRequest,
                "Tidak dapat menghapus pemilik dari workspace utama (default) miliknya",
            ));
        }
        if existing.role == WorkspaceRole::Owner {
            let owner_count = self.repo.count_owners(ctx.workspace_id).await?;
            if owner_count <= 1 {
                return Err(AppError::bad_request(
                    ErrorReason::BadRequest,
                    "Workspace harus memiliki minimal 1 peran OWNER aktif",
                ));
            }
        }

        // 4. Delete membership and immediately evict target user's L1 RBAC cache
        self.repo
            .remove_member(ctx.workspace_id, target_user_id)
            .await?;
        self.evict_member_cache(target_user_id, ctx.workspace_id)
            .await;

        Ok(())
    }
}
