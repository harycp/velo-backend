use time::OffsetDateTime;
use uuid::Uuid;

use super::{check_avatar_self_ownership, validate_image_constraints, AttachmentUsecase};
use crate::{
    domain::{
        attachment::{
            AttachmentEntityType, RequestUploadSignatureRequest, UploadSignatureResponse,
        },
        common::WorkspaceAuthCtx,
    },
    modules::attachment::ports::AttachmentStore,
    pkg::{
        error::{AppError, AppResult, ErrorReason},
        security::rbac::require_writer,
        storage::AttachmentStorage,
    },
};

impl<R: AttachmentStore, S: AttachmentStorage> AttachmentUsecase<R, S> {
    pub async fn sign_upload(
        &self,
        ctx: &WorkspaceAuthCtx,
        req: RequestUploadSignatureRequest,
    ) -> AppResult<UploadSignatureResponse> {
        // 1. Enforce RBAC (writers for workspace receipts/assets; self-only for user avatar).
        if req.entity_type != AttachmentEntityType::UserAvatar {
            require_writer(ctx)?;
        }
        check_avatar_self_ownership(req.entity_type, req.entity_id, ctx.user_id)?;

        // 2. Strictly enforce image-only whitelist (rejects `.pdf` with 400 DisallowedAttachmentFileType) & 2 MB cap.
        let _fmt = validate_image_constraints(
            &req.file_extension,
            req.content_type.as_deref(),
            req.byte_size,
        )?;

        // 3. Verify target entity belongs to ctx.workspace_id (Anti-IDOR).
        let owned = self
            .repo
            .verify_entity_belongs_to_workspace(
                ctx.workspace_id,
                ctx.user_id,
                req.entity_type,
                req.entity_id,
            )
            .await?;
        if !owned {
            return Err(AppError::not_found(
                ErrorReason::NotFound,
                "Entitas tujuan lampiran tidak ditemukan pada Workspace ini",
            ));
        }

        // 4. Generate workspace-isolated folder, UUIDv7 public_id, and Cloudinary SHA-256 upload signature.
        let folder = req.entity_type.cloudinary_folder(ctx.workspace_id);
        let public_id = format!("{folder}/{}", Uuid::now_v7());
        self.storage
            .sign_direct_upload(&folder, &public_id, OffsetDateTime::now_utc())
    }
}
