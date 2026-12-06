use time::OffsetDateTime;
use uuid::Uuid;

use super::{check_avatar_self_ownership, AttachmentStore, AttachmentUsecase};
use crate::domain::attachment::{
    AttachmentEntityType, AttachmentWithSignedUrl, ListAttachmentsQuery,
};
use crate::domain::common::WorkspaceAuthCtx;
use crate::pkg::error::{AppError, AppResult, ErrorReason};
use crate::pkg::security::rbac::require_writer;
use crate::pkg::storage::AttachmentStorage;

impl<R: AttachmentStore, S: AttachmentStorage> AttachmentUsecase<R, S> {
    pub async fn list_attachments(
        &self,
        ctx: &WorkspaceAuthCtx,
        query: ListAttachmentsQuery,
    ) -> AppResult<Vec<AttachmentWithSignedUrl>> {
        // 1. Load workspace-scoped attachments for `(entity_type, entity_id)`.
        let items = self
            .repo
            .list_attachments(ctx.workspace_id, query.entity_type, query.entity_id)
            .await?;
        let now = OffsetDateTime::now_utc();

        // 2. Hydrate each attachment with a fresh 15-minute signed private delivery URL.
        let mut hydrated = Vec::with_capacity(items.len());
        for att in items {
            let (signed_url, url_expires_at) = self.storage.generate_signed_delivery_url(
                &att.public_id,
                &att.cloudinary_version,
                att.file_format,
                now,
            )?;
            hydrated.push(AttachmentWithSignedUrl {
                attachment: att,
                signed_url,
                url_expires_at,
            });
        }

        Ok(hydrated)
    }

    pub async fn delete_attachment(
        &self,
        ctx: &WorkspaceAuthCtx,
        attachment_id: Uuid,
    ) -> AppResult<()> {
        // 1. Load attachment strictly scoped to ctx.workspace_id and enforce RBAC/self-avatar guard.
        let Some(att) = self
            .repo
            .find_attachment_by_id(ctx.workspace_id, attachment_id)
            .await?
        else {
            return Err(AppError::not_found(
                ErrorReason::NotFound,
                "Lampiran tidak ditemukan pada Workspace ini",
            ));
        };

        if att.entity_type != AttachmentEntityType::UserAvatar {
            require_writer(ctx)?;
        }
        check_avatar_self_ownership(att.entity_type, att.entity_id, ctx.user_id)?;

        // 2. Destroy remote Cloudinary asset first so $0 free-tier storage credits stay reclaimed.
        self.storage.destroy_asset(&att.public_id).await?;

        // 3. Delete metadata row (and clear user avatar pointer if applicable).
        let _ = self
            .repo
            .delete_attachment(ctx.workspace_id, attachment_id)
            .await?;
        if att.entity_type == AttachmentEntityType::UserAvatar {
            self.repo
                .update_user_avatar_public_id(ctx.user_id, None)
                .await?;
        }

        Ok(())
    }
}
