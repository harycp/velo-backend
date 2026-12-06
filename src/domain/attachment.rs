//! Pure domain entities, image-only format guards, and DTOs for Cloudinary Private Attachments (`FIN-503`).
//! Strictly enforces Zero-Retention PDF policy: `.pdf` and non-image MIME types are ALWAYS rejected.

use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use uuid::Uuid;
use validator::Validate;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum AttachmentEntityType {
    Transaction,
    ManualAsset,
    UserAvatar,
}

impl AttachmentEntityType {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Transaction => "TRANSACTION",
            Self::ManualAsset => "MANUAL_ASSET",
            Self::UserAvatar => "USER_AVATAR",
        }
    }

    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "TRANSACTION" => Some(Self::Transaction),
            "MANUAL_ASSET" => Some(Self::ManualAsset),
            "USER_AVATAR" => Some(Self::UserAvatar),
            _ => None,
        }
    }

    /// Canonical workspace-scoped Cloudinary folder isolating tenant private media.
    #[must_use]
    pub fn cloudinary_folder(self, workspace_id: Uuid) -> String {
        let leaf = match self {
            Self::Transaction => "receipts",
            Self::ManualAsset => "assets",
            Self::UserAvatar => "avatars",
        };
        format!("workspaces/{workspace_id}/{leaf}")
    }
}

/// Strictly permitted raster image formats for Cloudinary storage (`.pdf` is strictly forbidden!).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AllowedImageFormat {
    Jpg,
    Jpeg,
    Png,
    Webp,
}

impl AllowedImageFormat {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Jpg => "jpg",
            Self::Jpeg => "jpeg",
            Self::Png => "png",
            Self::Webp => "webp",
        }
    }

    /// Parses and validates an extension or format string; rejects `.pdf`, `.svg`, `.html`, etc.
    #[must_use]
    pub fn parse_extension(raw: &str) -> Option<Self> {
        let normalized = raw.trim().trim_start_matches('.').to_ascii_lowercase();
        match normalized.as_str() {
            "jpg" => Some(Self::Jpg),
            "jpeg" => Some(Self::Jpeg),
            "png" => Some(Self::Png),
            "webp" => Some(Self::Webp),
            _ => None,
        }
    }

    /// Validates an optional MIME type against the allowed raster image whitelist.
    #[must_use]
    pub fn is_allowed_mime(raw_mime: &str) -> bool {
        matches!(
            raw_mime.trim().to_ascii_lowercase().as_str(),
            "image/jpeg" | "image/jpg" | "image/png" | "image/webp"
        )
    }
}

/// Validates that a Cloudinary `public_id` strictly belongs to `workspace_id`'s namespace
/// and contains zero path-traversal (`..`) or illegal characters.
#[must_use]
pub fn is_valid_workspace_public_id(
    workspace_id: Uuid,
    entity_type: AttachmentEntityType,
    public_id: &str,
) -> bool {
    let expected_prefix = format!("{}/", entity_type.cloudinary_folder(workspace_id));
    let Some(suffix) = public_id.strip_prefix(&expected_prefix) else {
        return false;
    };
    !suffix.is_empty()
        && !public_id.contains("..")
        && !suffix.contains('/')
        && suffix
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Attachment {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub uploaded_by: Uuid,
    pub entity_type: AttachmentEntityType,
    pub entity_id: Uuid,
    pub public_id: String,
    pub resource_type: String,
    pub delivery_type: String,
    pub file_format: AllowedImageFormat,
    pub byte_size: i32,
    pub cloudinary_version: String,
    pub original_filename: Option<String>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AttachmentWithSignedUrl {
    #[serde(flatten)]
    pub attachment: Attachment,
    pub signed_url: String,
    #[serde(with = "time::serde::rfc3339")]
    pub url_expires_at: OffsetDateTime,
}

#[derive(Debug, Clone, Deserialize, Validate)]
#[serde(rename_all = "camelCase")]
pub struct RequestUploadSignatureRequest {
    pub entity_type: AttachmentEntityType,
    pub entity_id: Uuid,
    #[validate(length(min = 2, max = 16, message = "Ekstensi file tidak valid"))]
    pub file_extension: String,
    #[validate(length(max = 100, message = "MIME type maksimal 100 karakter"))]
    pub content_type: Option<String>,
    pub byte_size: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UploadSignatureResponse {
    pub upload_url: String,
    pub cloud_name: String,
    pub api_key: String,
    pub timestamp: i64,
    pub folder: String,
    pub public_id: String,
    pub resource_type: String,
    pub delivery_type: String,
    pub allowed_formats: String,
    pub max_bytes: u32,
    pub signature: String,
    pub signature_algorithm: String,
}

#[derive(Debug, Clone, Deserialize, Validate)]
#[serde(rename_all = "camelCase")]
pub struct ConfirmAttachmentRequest {
    pub entity_type: AttachmentEntityType,
    pub entity_id: Uuid,
    #[validate(length(min = 10, max = 255, message = "publicId tidak valid"))]
    pub public_id: String,
    #[validate(length(min = 1, max = 32, message = "cloudinaryVersion tidak valid"))]
    pub cloudinary_version: String,
    #[validate(length(min = 32, max = 128, message = "signature tidak valid"))]
    pub signature: String,
    #[validate(length(min = 2, max = 16, message = "fileFormat tidak valid"))]
    pub file_format: String,
    pub byte_size: u32,
    #[validate(length(max = 255, message = "Nama file maksimal 255 karakter"))]
    pub original_filename: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ListAttachmentsQuery {
    pub entity_type: AttachmentEntityType,
    pub entity_id: Uuid,
}
