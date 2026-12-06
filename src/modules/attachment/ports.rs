//! Framework-agnostic persistence port (`AttachmentStore`) for Private Cloudinary Attachments (`FIN-503`).

use std::future::Future;

use uuid::Uuid;

use crate::{
    domain::attachment::{AllowedImageFormat, Attachment, AttachmentEntityType},
    pkg::error::AppResult,
};

#[derive(Debug, Clone)]
pub struct NewAttachmentRecord {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub uploaded_by: Uuid,
    pub entity_type: AttachmentEntityType,
    pub entity_id: Uuid,
    pub public_id: String,
    pub file_format: AllowedImageFormat,
    pub byte_size: i32,
    pub cloudinary_version: String,
    pub original_filename: Option<String>,
}

pub trait AttachmentStore: Send + Sync + Clone + 'static {
    fn verify_entity_belongs_to_workspace(
        &self,
        workspace_id: Uuid,
        user_id: Uuid,
        entity_type: AttachmentEntityType,
        entity_id: Uuid,
    ) -> impl Future<Output = AppResult<bool>> + Send;

    fn create_attachment(
        &self,
        record: NewAttachmentRecord,
    ) -> impl Future<Output = AppResult<Attachment>> + Send;

    fn list_attachments(
        &self,
        workspace_id: Uuid,
        entity_type: AttachmentEntityType,
        entity_id: Uuid,
    ) -> impl Future<Output = AppResult<Vec<Attachment>>> + Send;

    fn find_attachment_by_id(
        &self,
        workspace_id: Uuid,
        attachment_id: Uuid,
    ) -> impl Future<Output = AppResult<Option<Attachment>>> + Send;

    fn delete_attachment(
        &self,
        workspace_id: Uuid,
        attachment_id: Uuid,
    ) -> impl Future<Output = AppResult<bool>> + Send;

    fn update_user_avatar_public_id(
        &self,
        user_id: Uuid,
        avatar_public_id: Option<&str>,
    ) -> impl Future<Output = AppResult<()>> + Send;
}
