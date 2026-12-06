//! PostgreSQL implementation of `AttachmentStore` (`FIN-503`).
//! Strictly parameterized queries enforcing `WHERE workspace_id = $1`.

use sqlx::{FromRow, PgPool};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::{
    domain::attachment::{AllowedImageFormat, Attachment, AttachmentEntityType},
    modules::attachment::ports::{AttachmentStore, NewAttachmentRecord},
    pkg::{
        database::map_sqlx_error,
        error::{AppError, AppResult, ErrorReason},
    },
};

const PG_UNIQUE_VIOLATION: &str = "23505";

#[derive(Clone)]
pub struct PostgresAttachmentRepository {
    db_pool: PgPool,
}

impl PostgresAttachmentRepository {
    #[must_use]
    pub const fn new(db_pool: PgPool) -> Self {
        Self { db_pool }
    }
}

#[derive(FromRow)]
struct AttachmentDbRow {
    id: Uuid,
    workspace_id: Uuid,
    uploaded_by: Uuid,
    entity_type: String,
    entity_id: Uuid,
    public_id: String,
    resource_type: String,
    delivery_type: String,
    file_format: String,
    byte_size: i32,
    cloudinary_version: String,
    original_filename: Option<String>,
    created_at: OffsetDateTime,
}

fn map_attachment_row(r: AttachmentDbRow) -> AppResult<Attachment> {
    let entity_type = AttachmentEntityType::parse(&r.entity_type).ok_or_else(|| {
        AppError::internal(format!("Unknown attachment entity_type: {}", r.entity_type))
    })?;
    let file_format = AllowedImageFormat::parse_extension(&r.file_format).ok_or_else(|| {
        AppError::internal(format!("Unknown attachment file_format: {}", r.file_format))
    })?;
    Ok(Attachment {
        id: r.id,
        workspace_id: r.workspace_id,
        uploaded_by: r.uploaded_by,
        entity_type,
        entity_id: r.entity_id,
        public_id: r.public_id,
        resource_type: r.resource_type,
        delivery_type: r.delivery_type,
        file_format,
        byte_size: r.byte_size,
        cloudinary_version: r.cloudinary_version,
        original_filename: r.original_filename,
        created_at: r.created_at,
    })
}

impl AttachmentStore for PostgresAttachmentRepository {
    async fn verify_entity_belongs_to_workspace(
        &self,
        workspace_id: Uuid,
        user_id: Uuid,
        entity_type: AttachmentEntityType,
        entity_id: Uuid,
    ) -> AppResult<bool> {
        let exists = match entity_type {
            AttachmentEntityType::Transaction => sqlx::query_scalar::<_, bool>(
                r#"
                    SELECT EXISTS (
                        SELECT 1 FROM transactions
                        WHERE workspace_id = $1 AND id = $2 AND deleted_at IS NULL
                    )
                    "#,
            )
            .bind(workspace_id)
            .bind(entity_id)
            .fetch_one(&self.db_pool)
            .await
            .map_err(map_sqlx_error)?,
            AttachmentEntityType::ManualAsset => sqlx::query_scalar::<_, bool>(
                r#"
                    SELECT EXISTS (
                        SELECT 1 FROM manual_assets
                        WHERE workspace_id = $1 AND id = $2 AND archived_at IS NULL
                    )
                    "#,
            )
            .bind(workspace_id)
            .bind(entity_id)
            .fetch_one(&self.db_pool)
            .await
            .map_err(map_sqlx_error)?,
            AttachmentEntityType::UserAvatar => {
                if entity_id != user_id {
                    false
                } else {
                    sqlx::query_scalar::<_, bool>(
                        r#"
                        SELECT EXISTS (
                            SELECT 1 FROM users WHERE id = $1 AND is_active = TRUE
                        )
                        "#,
                    )
                    .bind(user_id)
                    .fetch_one(&self.db_pool)
                    .await
                    .map_err(map_sqlx_error)?
                }
            }
        };
        Ok(exists)
    }

    async fn create_attachment(&self, record: NewAttachmentRecord) -> AppResult<Attachment> {
        let row = sqlx::query_as::<_, AttachmentDbRow>(
            r#"
            INSERT INTO attachments (
                id, workspace_id, uploaded_by, entity_type, entity_id, public_id,
                resource_type, delivery_type, file_format, byte_size,
                cloudinary_version, original_filename
            )
            VALUES ($1, $2, $3, $4, $5, $6, 'image', 'authenticated', $7, $8, $9, $10)
            RETURNING
                id, workspace_id, uploaded_by, entity_type, entity_id, public_id,
                resource_type, delivery_type, file_format, byte_size,
                cloudinary_version, original_filename, created_at
            "#,
        )
        .bind(record.id)
        .bind(record.workspace_id)
        .bind(record.uploaded_by)
        .bind(record.entity_type.as_str())
        .bind(record.entity_id)
        .bind(record.public_id)
        .bind(record.file_format.as_str())
        .bind(record.byte_size)
        .bind(record.cloudinary_version)
        .bind(record.original_filename)
        .fetch_one(&self.db_pool)
        .await
        .map_err(|err| {
            if let sqlx::Error::Database(ref db_err) = err {
                if db_err.code().as_deref() == Some(PG_UNIQUE_VIOLATION) {
                    return AppError::conflict(
                        ErrorReason::Conflict,
                        "Lampiran dengan publicId tersebut sudah terdaftar",
                    );
                }
            }
            map_sqlx_error(err)
        })?;

        map_attachment_row(row)
    }

    async fn list_attachments(
        &self,
        workspace_id: Uuid,
        entity_type: AttachmentEntityType,
        entity_id: Uuid,
    ) -> AppResult<Vec<Attachment>> {
        let rows = sqlx::query_as::<_, AttachmentDbRow>(
            r#"
            SELECT
                id, workspace_id, uploaded_by, entity_type, entity_id, public_id,
                resource_type, delivery_type, file_format, byte_size,
                cloudinary_version, original_filename, created_at
            FROM attachments
            WHERE workspace_id = $1
              AND entity_type = $2
              AND entity_id = $3
            ORDER BY created_at DESC
            "#,
        )
        .bind(workspace_id)
        .bind(entity_type.as_str())
        .bind(entity_id)
        .fetch_all(&self.db_pool)
        .await
        .map_err(map_sqlx_error)?;

        rows.into_iter().map(map_attachment_row).collect()
    }

    async fn find_attachment_by_id(
        &self,
        workspace_id: Uuid,
        attachment_id: Uuid,
    ) -> AppResult<Option<Attachment>> {
        let row = sqlx::query_as::<_, AttachmentDbRow>(
            r#"
            SELECT
                a.id, a.workspace_id, a.uploaded_by, a.entity_type, a.entity_id, a.public_id,
                a.resource_type, a.delivery_type, a.file_format, a.byte_size,
                a.cloudinary_version, a.original_filename, a.created_at
            FROM attachments AS a
            WHERE a.workspace_id = $1
              AND a.id = $2
            "#,
        )
        .bind(workspace_id)
        .bind(attachment_id)
        .fetch_optional(&self.db_pool)
        .await
        .map_err(map_sqlx_error)?;

        row.map(map_attachment_row).transpose()
    }

    async fn delete_attachment(&self, workspace_id: Uuid, attachment_id: Uuid) -> AppResult<bool> {
        let deleted = sqlx::query_scalar::<_, Uuid>(
            r#"
            DELETE FROM attachments
            WHERE workspace_id = $1 AND id = $2
            RETURNING id
            "#,
        )
        .bind(workspace_id)
        .bind(attachment_id)
        .fetch_optional(&self.db_pool)
        .await
        .map_err(map_sqlx_error)?;

        Ok(deleted.is_some())
    }

    async fn update_user_avatar_public_id(
        &self,
        user_id: Uuid,
        avatar_public_id: Option<&str>,
    ) -> AppResult<()> {
        sqlx::query(
            r#"
            UPDATE users
            SET avatar_public_id = $2, updated_at = NOW()
            WHERE id = $1
            "#,
        )
        .bind(user_id)
        .bind(avatar_public_id)
        .execute(&self.db_pool)
        .await
        .map_err(map_sqlx_error)?;
        Ok(())
    }
}
