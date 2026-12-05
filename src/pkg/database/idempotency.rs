//! Shared PostgreSQL ACID primitives: atomic `Idempotency-Key` claim/replay/finalize
//! and deadlock-free ascending-UUID account row locking (`ORDER BY id ASC FOR UPDATE`).

use serde::{de::DeserializeOwned, Serialize};
use sqlx::{FromRow, PgConnection};
use uuid::Uuid;

use crate::pkg::{
    database::map_sqlx_error,
    error::{
        payload::{AppError, AppResult},
        reason::ErrorReason,
    },
};

#[derive(FromRow)]
struct IdempotencyRow {
    request_hash: String,
    status: String,
    response_body: Option<serde_json::Value>,
}

/// Read-only lookup for an already-completed `Idempotency-Key` response outside an active write tx.
/// Returns `Ok(Some(replayed))` if completed with matching hash, `Err(409)` on hash mismatch,
/// or `Ok(None)` if not yet completed.
pub async fn find_completed_idempotency<T: DeserializeOwned>(
    pool: &sqlx::PgPool,
    user_id: Uuid,
    idempotency_key: &str,
    request_hash: &str,
) -> AppResult<Option<T>> {
    let existing = sqlx::query_as::<_, IdempotencyRow>(
        r#"
        SELECT request_hash, status, response_body
        FROM idempotency_keys
        WHERE user_id = $1 AND idempotency_key = $2
        "#,
    )
    .bind(user_id)
    .bind(idempotency_key)
    .fetch_optional(pool)
    .await
    .map_err(map_sqlx_error)?;

    let Some(row) = existing else {
        return Ok(None);
    };

    if row.request_hash != request_hash {
        return Err(AppError::conflict(
            ErrorReason::DuplicateIdempotencyRequest,
            "Idempotency-Key sudah pernah digunakan untuk payload permintaan yang berbeda",
        ));
    }

    if row.status == "COMPLETED" {
        if let Some(body) = row.response_body {
            let replayed: T = serde_json::from_value(body).map_err(|err| {
                AppError::internal(format!("Failed to deserialize idempotent response: {err}"))
            })?;
            return Ok(Some(replayed));
        }
    }

    Ok(None)
}

/// Atomically claim an `Idempotency-Key` row inside an open PostgreSQL transaction.
/// - Returns `Ok(None)` if freshly claimed (`IN_PROGRESS`).
/// - Returns `Ok(Some(replayed))` if already `COMPLETED` with the exact same `request_hash`.
/// - Returns `409 DuplicateIdempotencyRequest` if `request_hash` differs or another worker is active.
pub async fn claim_idempotency<T: DeserializeOwned>(
    conn: &mut PgConnection,
    user_id: Uuid,
    idempotency_key: &str,
    endpoint: &str,
    request_hash: &str,
) -> AppResult<Option<T>> {
    let inserted = sqlx::query(
        r#"
        INSERT INTO idempotency_keys (
            user_id, idempotency_key, endpoint, request_hash, status, expires_at
        )
        VALUES ($1, $2, $3, $4, 'IN_PROGRESS', NOW() + INTERVAL '24 hours')
        ON CONFLICT (user_id, idempotency_key) DO NOTHING
        "#,
    )
    .bind(user_id)
    .bind(idempotency_key)
    .bind(endpoint)
    .bind(request_hash)
    .execute(&mut *conn)
    .await
    .map_err(map_sqlx_error)?;

    if inserted.rows_affected() == 1 {
        return Ok(None);
    }

    let existing = sqlx::query_as::<_, IdempotencyRow>(
        r#"
        SELECT request_hash, status, response_body
        FROM idempotency_keys
        WHERE user_id = $1 AND idempotency_key = $2
        FOR UPDATE
        "#,
    )
    .bind(user_id)
    .bind(idempotency_key)
    .fetch_optional(&mut *conn)
    .await
    .map_err(map_sqlx_error)?
    .ok_or_else(|| {
        AppError::conflict(
            ErrorReason::DuplicateIdempotencyRequest,
            "Permintaan idempotensi sedang diproses, silakan coba sesaat lagi",
        )
    })?;

    if existing.request_hash != request_hash {
        return Err(AppError::conflict(
            ErrorReason::DuplicateIdempotencyRequest,
            "Idempotency-Key sudah pernah digunakan untuk payload permintaan yang berbeda",
        ));
    }

    if existing.status == "COMPLETED" {
        if let Some(body) = existing.response_body {
            let replayed: T = serde_json::from_value(body).map_err(|err| {
                AppError::internal(format!("Failed to deserialize idempotent response: {err}"))
            })?;
            return Ok(Some(replayed));
        }
    }

    Err(AppError::conflict(
        ErrorReason::DuplicateIdempotencyRequest,
        "Permintaan dengan Idempotency-Key ini sedang diproses",
    ))
}

/// Mark a previously claimed `Idempotency-Key` as `COMPLETED` with its serialized JSON response.
pub async fn finalize_idempotency<T: Serialize>(
    conn: &mut PgConnection,
    user_id: Uuid,
    idempotency_key: &str,
    response_code: i16,
    response: &T,
) -> AppResult<()> {
    let serialized = serde_json::to_value(response).map_err(AppError::internal)?;
    sqlx::query(
        r#"
        UPDATE idempotency_keys
        SET status = 'COMPLETED', response_code = $3, response_body = $4
        WHERE user_id = $1 AND idempotency_key = $2
        "#,
    )
    .bind(user_id)
    .bind(idempotency_key)
    .bind(response_code)
    .bind(serialized)
    .execute(&mut *conn)
    .await
    .map_err(map_sqlx_error)?;
    Ok(())
}

/// Lock active workspace accounts in strictly ascending UUID order (`ORDER BY id ASC FOR UPDATE`)
/// so concurrent bidirectional transfers or statement commits never deadlock.
pub async fn lock_workspace_accounts_for_update(
    conn: &mut PgConnection,
    workspace_id: Uuid,
    sorted_ids: &[Uuid],
) -> AppResult<()> {
    if sorted_ids.is_empty() {
        return Ok(());
    }

    let locked_ids: Vec<Uuid> = sqlx::query_scalar(
        r#"
        SELECT id
        FROM accounts
        WHERE workspace_id = $1
          AND id = ANY($2::uuid[])
          AND deleted_at IS NULL
        ORDER BY id ASC
        FOR UPDATE
        "#,
    )
    .bind(workspace_id)
    .bind(sorted_ids)
    .fetch_all(&mut *conn)
    .await
    .map_err(map_sqlx_error)?;

    if locked_ids.len() != sorted_ids.len() {
        return Err(AppError::not_found(
            ErrorReason::NotFound,
            "Rekening yang dipilih tidak ditemukan atau sudah diarsipkan pada workspace ini",
        ));
    }
    Ok(())
}
