use time::OffsetDateTime;
use uuid::Uuid;

use super::{check_avatar_self_ownership, validate_image_constraints, AttachmentUsecase};
use crate::{
    domain::{
        attachment::{
            is_valid_workspace_public_id, AttachmentEntityType, AttachmentWithSignedUrl,
            ConfirmAttachmentRequest,
        },
        common::{trim_optional_string, WorkspaceAuthCtx},
    },
    modules::attachment::ports::{AttachmentStore, NewAttachmentRecord},
    pkg::{
        error::{AppError, AppResult, ErrorReason},
        security::rbac::require_writer,
        storage::AttachmentStorage,
    },
};

impl<R: AttachmentStore, S: AttachmentStorage> AttachmentUsecase<R, S> {
    pub async fn confirm_attachment(
        &self,
        ctx: &WorkspaceAuthCtx,
        req: ConfirmAttachmentRequest,
    ) -> AppResult<AttachmentWithSignedUrl> {
        // 1. Enforce RBAC, self-avatar check, and image-only format + 2 MB size cap.
        if req.entity_type != AttachmentEntityType::UserAvatar {
            require_writer(ctx)?;
        }
        check_avatar_self_ownership(req.entity_type, req.entity_id, ctx.user_id)?;
        let file_format = validate_image_constraints(&req.file_format, None, req.byte_size)?;

        // 2. Anti-spoofing guard: `public_id` MUST sit inside `workspaces/{ctx.workspace_id}/...` with no `..`.
        let public_id = req.public_id.trim();
        let version = req.cloudinary_version.trim();
        if !is_valid_workspace_public_id(ctx.workspace_id, req.entity_type, public_id) {
            return Err(AppError::bad_request(
                ErrorReason::InvalidAttachmentSignature,
                "publicId tidak sesuai dengan namespace Workspace ini",
            ));
        }

        // 3. Cryptographically verify Cloudinary callback SHA-256 signature in constant time.
        let sig_valid =
            self.storage
                .verify_callback_signature(public_id, version, &req.signature)?;
        if !sig_valid {
            return Err(AppError::bad_request(
                ErrorReason::InvalidAttachmentSignature,
                "Tanda tangan verifikasi Cloudinary tidak valid",
            ));
        }

        // 4. Verify target entity belongs to ctx.workspace_id (Anti-IDOR).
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

        // 5. Persist metadata (and link `users.avatar_public_id` if USER_AVATAR) & issue 15-min signed URL.
        let byte_size = i32::try_from(req.byte_size).map_err(|_| {
            AppError::bad_request(ErrorReason::ValidationError, "Ukuran file tidak valid")
        })?;
        let created = self
            .repo
            .create_attachment(NewAttachmentRecord {
                id: Uuid::now_v7(),
                workspace_id: ctx.workspace_id,
                uploaded_by: ctx.user_id,
                entity_type: req.entity_type,
                entity_id: req.entity_id,
                public_id: public_id.to_string(),
                file_format,
                byte_size,
                cloudinary_version: version.to_string(),
                original_filename: trim_optional_string(req.original_filename),
            })
            .await?;

        if req.entity_type == AttachmentEntityType::UserAvatar {
            self.repo
                .update_user_avatar_public_id(ctx.user_id, Some(&created.public_id))
                .await?;
        }

        let (signed_url, url_expires_at) = self.storage.generate_signed_delivery_url(
            &created.public_id,
            &created.cloudinary_version,
            created.file_format,
            OffsetDateTime::now_utc(),
        )?;

        Ok(AttachmentWithSignedUrl {
            attachment: created,
            signed_url,
            url_expires_at,
        })
    }
}
