use crate::{
    domain::auth::LoginRequest,
    modules::auth::{
        ports::{AuthStore, ClientMeta},
        usecase::{AuthSessionOutcome, AuthUsecase},
    },
    pkg::{
        constants::{
            CACHE_PREFIX_LOGIN_FAIL, LOGIN_LOCKOUT_WINDOW_SECS, LOGIN_MAX_FAILED_ATTEMPTS,
        },
        error::{AppError, AppResult, ErrorReason},
        mailer::Mailer,
        security::{google::GoogleTokenVerifier, password::verify_password},
    },
};

const INVALID_CREDENTIALS_MSG: &str = "Email atau password yang Anda masukkan salah";

impl<R: AuthStore, M: Mailer, G: GoogleTokenVerifier> AuthUsecase<R, M, G> {
    async fn record_failed_login(&self, fail_key: &str, previous_count: i64) -> i64 {
        if self.cache.is_l2_enabled() {
            if let Ok(updated) = self
                .cache
                .incr_counter(fail_key, LOGIN_LOCKOUT_WINDOW_SECS)
                .await
            {
                return updated;
            }
        }
        let next = previous_count.saturating_add(1);
        self.cache
            .set_cached_json(fail_key, &next, LOGIN_LOCKOUT_WINDOW_SECS)
            .await;
        next
    }

    pub async fn login(
        &self,
        req: LoginRequest,
        meta: ClientMeta,
    ) -> AppResult<AuthSessionOutcome> {
        // 1. Normalize email and enforce per-email brute-force lockout guard
        let email = Self::normalize_email(&req.email);
        let fail_key = format!("{CACHE_PREFIX_LOGIN_FAIL}{email}");
        let current_failures = self
            .cache
            .get_cached_json::<i64>(&fail_key)
            .await
            .unwrap_or(0);

        if current_failures >= LOGIN_MAX_FAILED_ATTEMPTS {
            return Err(AppError::rate_limited(
                "Terlalu banyak percobaan login gagal, silakan coba kembali dalam 15 menit",
            ));
        }

        // 2. Look up account and check active status + stored password hash
        let Some(record) = self.repo.find_user_by_email(&email).await? else {
            let _ = self.record_failed_login(&fail_key, current_failures).await;
            return Err(AppError::unauthorized(
                ErrorReason::InvalidCredentials,
                INVALID_CREDENTIALS_MSG,
            ));
        };

        let Some(stored_hash) = record.password_hash else {
            let _ = self.record_failed_login(&fail_key, current_failures).await;
            return Err(AppError::unauthorized(
                ErrorReason::InvalidCredentials,
                INVALID_CREDENTIALS_MSG,
            ));
        };

        if !record.user.is_active {
            return Err(AppError::forbidden(
                ErrorReason::Forbidden,
                "Akun Anda saat ini dinonaktifkan, hubungi dukungan",
            ));
        }

        // 3. Verify Argon2id password hash off the async executor
        let is_valid = verify_password(req.password, stored_hash).await?;
        if !is_valid {
            let attempts = self.record_failed_login(&fail_key, current_failures).await;
            if attempts >= LOGIN_MAX_FAILED_ATTEMPTS {
                return Err(AppError::rate_limited(
                    "Terlalu banyak percobaan login gagal, akun dikunci sementara selama 15 menit",
                ));
            }
            return Err(AppError::unauthorized(
                ErrorReason::InvalidCredentials,
                INVALID_CREDENTIALS_MSG,
            ));
        }

        // 4. Clear failed attempts counter and persist new Dual-Transport session
        self.cache.invalidate(&fail_key).await;
        let (raw_refresh_token, new_session) =
            Self::prepare_new_session(record.user.id, req.client_platform, &meta);
        let session_id = new_session.id;
        self.repo.create_session(new_session).await?;

        // 5. Issue fresh Access JWT and Dual-Transport refresh payload
        self.build_session_outcome(
            &record.user,
            session_id,
            record.default_workspace_id,
            req.client_platform,
            raw_refresh_token,
        )
    }
}
