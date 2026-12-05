//! Zero-Trust JWT Authentication Perimeter Middleware & Extractor.
//! Verifies HS256 signature in RAM and checks L1 revocation cache (0 Upstash Redis commands on normal reads).

use axum::{
    extract::{FromRequestParts, Request, State},
    http::{header::AUTHORIZATION, request::Parts},
    middleware::Next,
    response::{IntoResponse, Response},
};
use secrecy::SecretString;

use crate::{
    domain::common::AuthenticatedUser,
    pkg::{
        cache::HybridCache,
        constants::CACHE_PREFIX_SESSION_REVOKED,
        error::{AppError, ErrorReason},
        security::jwt::verify_access_token,
    },
};

#[derive(Clone)]
pub struct AuthGuardState {
    pub jwt_access_secret: SecretString,
    pub cache: HybridCache,
}

fn extract_bearer_token(req: &Request) -> Result<&str, AppError> {
    let header_val = req
        .headers()
        .get(AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .ok_or_else(|| {
            AppError::unauthorized(
                ErrorReason::Unauthorized,
                "Header Authorization Bearer wajib disertakan",
            )
        })?;

    let token = header_val
        .strip_prefix("Bearer ")
        .or_else(|| header_val.strip_prefix("bearer "))
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .ok_or_else(|| {
            AppError::unauthorized(
                ErrorReason::InvalidOrExpiredToken,
                "Format Authorization harus berupa 'Bearer <token>'",
            )
        })?;

    Ok(token)
}

pub async fn auth_guard_middleware(
    State(state): State<AuthGuardState>,
    mut req: Request,
    next: Next,
) -> Response {
    let token = match extract_bearer_token(&req) {
        Ok(t) => t,
        Err(err) => return err.into_response(),
    };

    let user = match verify_access_token(token, &state.jwt_access_secret) {
        Ok(u) => u,
        Err(err) => return err.into_response(),
    };

    // shortcut: single-instance L1 revocation check (0 Upstash cmds/req); add L2 pub/sub sync when scaling >1 replica
    let revoked_key = format!("{CACHE_PREFIX_SESSION_REVOKED}{}", user.session_id);
    if state.cache.contains_in_l1(&revoked_key).await {
        return AppError::unauthorized(
            ErrorReason::InvalidOrExpiredToken,
            "Sesi telah dicabut (logout), silakan login kembali",
        )
        .into_response();
    }

    req.extensions_mut().insert(user);
    next.run(req).await
}

/// Verified user session extractor for protected handlers (`AuthUser(AuthenticatedUser)`).
/// Guarantees Zero-Trust identity: handlers never read `userId` from JSON body or query strings.
#[derive(Debug, Clone)]
pub struct AuthUser(pub AuthenticatedUser);

impl<S> FromRequestParts<S> for AuthUser
where
    S: Send + Sync,
{
    type Rejection = AppError;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        parts
            .extensions
            .get::<AuthenticatedUser>()
            .cloned()
            .map(Self)
            .ok_or_else(|| {
                AppError::unauthorized(ErrorReason::Unauthorized, "Sesi pengguna tidak ditemukan")
            })
    }
}
