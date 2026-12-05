//! Argon2id password hashing and verification executed off the async executor via `spawn_blocking`.

use argon2::{
    password_hash::{rand_core::OsRng, PasswordHash, PasswordHasher, PasswordVerifier, SaltString},
    Argon2,
};

use crate::pkg::error::{AppError, AppResult};

/// Hashes a plaintext password using Argon2id with a fresh CSPRNG salt.
pub fn hash_password_sync(plain: &str) -> AppResult<String> {
    let salt = SaltString::generate(&mut OsRng);
    Argon2::default()
        .hash_password(plain.as_bytes(), &salt)
        .map(|hash| hash.to_string())
        .map_err(|err| AppError::internal(format!("Argon2id hash failed: {err}")))
}

/// Constant-time verification of a plaintext password against a stored Argon2id PHC hash.
pub fn verify_password_sync(plain: &str, phc_hash: &str) -> AppResult<bool> {
    let parsed_hash = PasswordHash::new(phc_hash)
        .map_err(|err| AppError::internal(format!("Invalid stored password hash format: {err}")))?;

    Ok(Argon2::default()
        .verify_password(plain.as_bytes(), &parsed_hash)
        .is_ok())
}

/// Async wrapper moving CPU-bound Argon2id hashing onto Tokio's blocking thread pool.
pub async fn hash_password(plain: String) -> AppResult<String> {
    tokio::task::spawn_blocking(move || hash_password_sync(&plain))
        .await
        .map_err(|err| AppError::internal(format!("Argon2id task join error: {err}")))?
}

/// Async wrapper moving CPU-bound Argon2id verification onto Tokio's blocking thread pool.
pub async fn verify_password(plain: String, phc_hash: String) -> AppResult<bool> {
    tokio::task::spawn_blocking(move || verify_password_sync(&plain, &phc_hash))
        .await
        .map_err(|err| AppError::internal(format!("Argon2id verify join error: {err}")))?
}
