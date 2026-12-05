use crate::{
    domain::auth::{ForgotPasswordRequest, ResetPasswordRequest},
    modules::auth::{
        ports::AuthStore,
        usecase::{
            otp_flow::{issue_otp, verify_and_consume_otp},
            AuthUsecase,
        },
    },
    pkg::{
        constants::{
            CACHE_PREFIX_LOGIN_FAIL, CACHE_PREFIX_RESET_OTP, CACHE_PREFIX_RESET_OTP_COOLDOWN,
        },
        error::{AppError, AppResult, ErrorReason},
        mailer::{EmailMessage, Mailer},
        security::{google::GoogleTokenVerifier, password::hash_password},
    },
};

impl<R: AuthStore, M: Mailer, G: GoogleTokenVerifier> AuthUsecase<R, M, G> {
    pub async fn forgot_password(&self, req: ForgotPasswordRequest) -> AppResult<()> {
        // 1. Normalize email and check user existence silently (anti-email enumeration)
        let email = Self::normalize_email(&req.email);
        let Some(record) = self.repo.find_user_by_email(&email).await? else {
            return Ok(());
        };
        if !record.user.is_active {
            return Ok(());
        }

        // 2. Issue 6-digit password reset OTP with 60-second cooldown
        let otp_key = format!("{CACHE_PREFIX_RESET_OTP}{email}");
        let cooldown_key = format!("{CACHE_PREFIX_RESET_OTP_COOLDOWN}{email}");
        let otp_code = issue_otp(&self.cache, &otp_key, &cooldown_key).await?;

        // 3. Deliver password reset OTP via configured Mailer adapter
        self.mailer
            .send(EmailMessage {
                to: record.user.email,
                subject: "Kode Reset Password — Velo Finance".to_string(),
                text_body: format!(
                    "Halo {},\n\nKode reset password Anda adalah: {otp_code}\n\nKode berlaku selama 10 menit. Jika Anda tidak meminta reset password, abaikan email ini.",
                    record.user.full_name
                ),
            })
            .await
    }

    pub async fn reset_password(&self, req: ResetPasswordRequest) -> AppResult<()> {
        // 1. Normalize email and verify reset OTP (burns after 5 invalid attempts)
        let email = Self::normalize_email(&req.email);
        let otp_key = format!("{CACHE_PREFIX_RESET_OTP}{email}");
        verify_and_consume_otp(&self.cache, &otp_key, &req.otp_code).await?;

        // 2. Load account to ensure it still exists and is active
        let record = self.repo.find_user_by_email(&email).await?.ok_or_else(|| {
            AppError::bad_request(
                ErrorReason::InvalidOrExpiredOtp,
                "Permintaan reset password tidak valid",
            )
        })?;

        if !record.user.is_active {
            return Err(AppError::forbidden(
                ErrorReason::Forbidden,
                "Akun Anda saat ini dinonaktifkan",
            ));
        }

        // 3. Hash new password with Argon2id on blocking pool
        let new_hash = hash_password(req.new_password).await?;

        // 4. Atomically update password AND revoke all active sessions in PostgreSQL
        self.repo
            .update_password_and_revoke_all_sessions(record.user.id, &new_hash)
            .await?;

        // 5. Clear any lingering login brute-force lockout for this email
        let fail_key = format!("{CACHE_PREFIX_LOGIN_FAIL}{email}");
        self.cache.invalidate(&fail_key).await;

        Ok(())
    }
}
