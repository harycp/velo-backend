mod confirm_attachment;
mod delete_attachment;
mod sign_upload;

pub use crate::modules::attachment::ports::AttachmentStore;
use crate::{
    domain::attachment::{AllowedImageFormat, AttachmentEntityType},
    pkg::{
        constants::MAX_ATTACHMENT_IMAGE_BYTES,
        error::{AppError, AppResult, ErrorReason},
        storage::AttachmentStorage,
    },
};

#[derive(Clone)]
pub struct AttachmentUsecase<R: AttachmentStore, S: AttachmentStorage> {
    pub(crate) repo: R,
    pub(crate) storage: S,
}

impl<R: AttachmentStore, S: AttachmentStorage> AttachmentUsecase<R, S> {
    #[must_use]
    pub const fn new(repo: R, storage: S) -> Self {
        Self { repo, storage }
    }
}

/// Strictly validates raster image extension, optional MIME type, and 2 MiB size ceiling.
/// Explicitly rejects `.pdf` with `400 BAD_REQUEST` (`DisallowedAttachmentFileType`).
pub(crate) fn validate_image_constraints(
    raw_ext: &str,
    content_type: Option<&str>,
    byte_size: u32,
) -> AppResult<AllowedImageFormat> {
    let Some(fmt) = AllowedImageFormat::parse_extension(raw_ext) else {
        return Err(AppError::bad_request(
            ErrorReason::DisallowedAttachmentFileType,
            "Hanya file gambar (jpg, jpeg, png, webp) yang diizinkan untuk Cloudinary; file PDF mutasi bank dilarang disimpan (Zero-Retention)",
        ));
    };

    if let Some(mime) = content_type.map(str::trim).filter(|m| !m.is_empty()) {
        if !AllowedImageFormat::is_allowed_mime(mime) {
            return Err(AppError::bad_request(
                ErrorReason::DisallowedAttachmentFileType,
                format!(
                    "Tipe MIME '{mime}' tidak diizinkan; hanya image/jpeg, image/png, dan image/webp yang diterima"
                ),
            ));
        }
    }

    if byte_size == 0 || byte_size > MAX_ATTACHMENT_IMAGE_BYTES {
        return Err(AppError::bad_request(
            ErrorReason::ValidationError,
            format!(
                "Ukuran gambar lampiran harus antara 1 byte sampai {} bytes (2 MB)",
                MAX_ATTACHMENT_IMAGE_BYTES
            ),
        ));
    }

    Ok(fmt)
}

/// Guards entity ownership: `USER_AVATAR` can only target the caller's own `user_id`.
pub(crate) fn check_avatar_self_ownership(
    entity_type: AttachmentEntityType,
    entity_id: uuid::Uuid,
    caller_user_id: uuid::Uuid,
) -> AppResult<()> {
    if entity_type == AttachmentEntityType::UserAvatar && entity_id != caller_user_id {
        return Err(AppError::forbidden(
            ErrorReason::Forbidden,
            "Avatar profil hanya dapat diubah oleh pemilik akun sendiri",
        ));
    }
    Ok(())
}
