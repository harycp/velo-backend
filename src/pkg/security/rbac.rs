//! Shared Workspace RBAC authorization guards for pure Usecase layers (zero HTTP/DB coupling).

use crate::{
    domain::common::WorkspaceAuthCtx,
    pkg::error::{AppError, AppResult, ErrorReason},
};

pub fn require_writer(ctx: &WorkspaceAuthCtx) -> AppResult<()> {
    if !ctx.role.can_write() {
        return Err(AppError::forbidden(
            ErrorReason::InsufficientWorkspaceRole,
            "Peran VIEWER hanya memiliki akses baca dan tidak dapat mengubah data workspace",
        ));
    }
    Ok(())
}

pub fn require_owner(ctx: &WorkspaceAuthCtx) -> AppResult<()> {
    if !ctx.role.can_manage_members() {
        return Err(AppError::forbidden(
            ErrorReason::InsufficientWorkspaceRole,
            "Tindakan ini hanya diizinkan untuk peran OWNER workspace",
        ));
    }
    Ok(())
}
