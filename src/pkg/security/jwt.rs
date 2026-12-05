//! HS256 Access JWT issuance/verification and CSPRNG opaque refresh token hashing (SHA-256).

use jsonwebtoken::{decode, encode, Algorithm, DecodingKey, EncodingKey, Header, Validation};
use rand::{rngs::OsRng, RngCore};
use secrecy::{ExposeSecret, SecretString};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::{
    domain::common::AuthenticatedUser,
    pkg::error::{AppError, AppResult, ErrorReason},
};

#[derive(Debug, Clone, Serialize, Deserialize)]
struct AccessTokenClaims {
    sub: Uuid,
    sid: Uuid,
    email: String,
    iat: usize,
    exp: usize,
}

/// Signs a short-lived HS256 Access JWT bound to `(user_id, session_id, email)`.
pub fn issue_access_token(
    user_id: Uuid,
    session_id: Uuid,
    email: &str,
    secret: &SecretString,
    ttl_secs: u64,
) -> AppResult<String> {
    let now_unix = u64::try_from(OffsetDateTime::now_utc().unix_timestamp()).unwrap_or(0);
    let iat = usize::try_from(now_unix).unwrap_or(0);
    let exp = usize::try_from(now_unix.saturating_add(ttl_secs)).unwrap_or(usize::MAX);

    let claims = AccessTokenClaims {
        sub: user_id,
        sid: session_id,
        email: email.to_string(),
        iat,
        exp,
    };

    encode(
        &Header::new(Algorithm::HS256),
        &claims,
        &EncodingKey::from_secret(secret.expose_secret().as_bytes()),
    )
    .map_err(|err| AppError::internal(format!("JWT encode failed: {err}")))
}

/// Verifies an HS256 Access JWT strictly in RAM and extracts `AuthenticatedUser`.
pub fn verify_access_token(token: &str, secret: &SecretString) -> AppResult<AuthenticatedUser> {
    let mut validation = Validation::new(Algorithm::HS256);
    validation.validate_exp = true;
    validation.leeway = 5;

    let decoded = decode::<AccessTokenClaims>(
        token,
        &DecodingKey::from_secret(secret.expose_secret().as_bytes()),
        &validation,
    )
    .map_err(|_| {
        AppError::unauthorized(
            ErrorReason::InvalidOrExpiredToken,
            "Sesi login tidak valid atau telah kadaluarsa, silakan login kembali",
        )
    })?;

    Ok(AuthenticatedUser {
        user_id: decoded.claims.sub,
        session_id: decoded.claims.sid,
        email: decoded.claims.email,
    })
}

/// Generates a 256-bit cryptographically random opaque refresh token and its SHA-256 hex digest.
/// Only the SHA-256 digest is persisted in PostgreSQL; the raw token is returned to the client once.
#[must_use]
pub fn generate_opaque_refresh_token() -> (String, String) {
    let mut bytes = [0_u8; 32];
    OsRng.fill_bytes(&mut bytes);
    let raw_token = hex::encode(bytes);
    let token_hash = sha256_hex(&raw_token);
    (raw_token, token_hash)
}

/// Computes a deterministic 64-character lowercase SHA-256 hex digest.
#[must_use]
pub fn sha256_hex(input: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(input.as_bytes());
    hex::encode(hasher.finalize())
}
