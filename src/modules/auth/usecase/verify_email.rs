use crate::{
    domain::{
        auth::{UserProfileResponse, VerifyEmailOtpRequest},
        common::AuthenticatedUser,
    },
    modules::auth::{
        ports::AuthStore,
        usecase::{
            otp_flow::{issue_otp, verify_and_consume_otp},
            AuthUsecase,
        },
    },
    pkg::{
        constants::{CACHE_PREFIX_EMAIL_OTP, CACHE_PREFIX_EMAIL_OTP_COOLDOWN},
        error::{AppError, AppResult, ErrorReason},
        mailer::{EmailMessage, Mailer},
        security::google::GoogleTokenVerifier,
    },
};

impl<R: AuthStore, M: Mailer, G: GoogleTokenVerifier> AuthUsecase<R, M, G> {
    pub async fn send_email_verification_otp(
        &self,
        auth_user: &AuthenticatedUser,
    ) -> AppResult<()> {
        // 1. Load user account and verify email is not already verified
        let user = self
            .repo
            .find_user_by_id(auth_user.user_id)
            .await?
            .ok_or_else(|| {
                AppError::unauthorized(ErrorReason::Unauthorized, "Akun pengguna tidak ditemukan")
            })?;

        if user.email_verified_at.is_some() {
            return Err(AppError::bad_request(
                ErrorReason::BadRequest,
                "Alamat email Anda sudah terverifikasi sebelumnya",
            ));
        }

        // 2. Generate 6-digit OTP subject to 60-second resend cooldown
        let otp_key = format!("{CACHE_PREFIX_EMAIL_OTP}{}", user.id);
        let cooldown_key = format!("{CACHE_PREFIX_EMAIL_OTP_COOLDOWN}{}", user.id);
        let otp_code = issue_otp(&self.cache, &otp_key, &cooldown_key).await?;

        // 3. Deliver verification email via configured Mailer adapter
        self.mailer
            .send(EmailMessage {
                to: user.email,
                subject: "Kode Verifikasi Email — Velo Finance".to_string(),
                text_body: format!(
                    "Halo {},\n\nKode verifikasi email Anda adalah: {otp_code}\n\nKode ini berlaku selama 10 menit. Jangan bagikan kode ini kepada siapa pun.",
                    user.full_name
                ),
            })
            .await
    }

    pub async fn confirm_email_verification(
        &self,
        auth_user: &AuthenticatedUser,
        req: VerifyEmailOtpRequest,
    ) -> AppResult<UserProfileResponse> {
        // 1. Validate OTP code (single-use; burns after 5 invalid attempts)
        let otp_key = format!("{CACHE_PREFIX_EMAIL_OTP}{}", auth_user.user_id);
        verify_and_consume_otp(&self.cache, &otp_key, &req.otp_code).await?;

        // 2. Mark email_verified_at in PostgreSQL and return refreshed profile
        let updated_user = self.repo.mark_email_verified(auth_user.user_id).await?;
        Ok(UserProfileResponse::from(&updated_user))
    }
}
