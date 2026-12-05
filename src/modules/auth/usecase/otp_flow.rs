//! Shared CSPRNG 6-digit OTP issuance, 60-second cooldown, and 5-attempt burn guard.

use rand::{rngs::OsRng, Rng};
use serde::{Deserialize, Serialize};

use crate::pkg::{
    cache::HybridCache,
    constants::{OTP_MAX_VERIFY_ATTEMPTS, OTP_RESEND_COOLDOWN_SECS, OTP_TTL_SECS},
    error::{AppError, AppResult, ErrorReason},
    security::jwt::sha256_hex,
};

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StoredOtpRecord {
    code_hash: String,
    attempts: u8,
}

fn generate_6_digit_otp() -> String {
    let num: u32 = OsRng.gen_range(0..1_000_000);
    format!("{num:06}")
}

/// Issues a fresh 6-digit OTP hashed with SHA-256 into cache, enforcing a 60-second resend cooldown.
pub(crate) async fn issue_otp(
    cache: &HybridCache,
    otp_key: &str,
    cooldown_key: &str,
) -> AppResult<String> {
    // 1. Enforce 60-second resend cooldown
    if cache.get_cached_json::<bool>(cooldown_key).await.is_some() {
        return Err(AppError::rate_limited(
            "Mohon tunggu 60 detik sebelum meminta kode OTP kembali",
        ));
    }

    // 2. Generate CSPRNG 6-digit OTP and persist only its SHA-256 digest with 10-minute TTL
    let raw_otp = generate_6_digit_otp();
    let record = StoredOtpRecord {
        code_hash: sha256_hex(&raw_otp),
        attempts: 0,
    };
    cache.set_cached_json(otp_key, &record, OTP_TTL_SECS).await;
    cache
        .set_cached_json(cooldown_key, &true, OTP_RESEND_COOLDOWN_SECS)
        .await;

    Ok(raw_otp)
}

/// Verifies a user-submitted 6-digit OTP and consumes it on match, or burns it after 5 failed tries.
pub(crate) async fn verify_and_consume_otp(
    cache: &HybridCache,
    otp_key: &str,
    submitted_code: &str,
) -> AppResult<()> {
    // 1. Fetch active OTP record
    let mut record = cache
        .get_cached_json::<StoredOtpRecord>(otp_key)
        .await
        .ok_or_else(|| {
            AppError::bad_request(
                ErrorReason::InvalidOrExpiredOtp,
                "Kode OTP tidak valid atau telah kadaluarsa, silakan minta kode baru",
            )
        })?;

    // 2. Compare SHA-256 hash and consume immediately on match
    if sha256_hex(submitted_code.trim()) == record.code_hash {
        cache.invalidate(otp_key).await;
        return Ok(());
    }

    // 3. Increment attempt count and burn OTP once max failed attempts (5) is reached
    record.attempts = record.attempts.saturating_add(1);
    if record.attempts >= OTP_MAX_VERIFY_ATTEMPTS {
        cache.invalidate(otp_key).await;
        return Err(AppError::bad_request(
            ErrorReason::InvalidOrExpiredOtp,
            "Kode OTP hangus karena terlalu banyak percobaan salah, silakan minta kode baru",
        ));
    }

    cache.set_cached_json(otp_key, &record, OTP_TTL_SECS).await;
    Err(AppError::bad_request(
        ErrorReason::InvalidOrExpiredOtp,
        "Kode OTP yang Anda masukkan salah",
    ))
}
