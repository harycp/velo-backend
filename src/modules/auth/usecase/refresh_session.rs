use time::OffsetDateTime;

use crate::{
    domain::auth::ClientPlatform,
    modules::auth::{
        ports::{AuthStore, ClientMeta},
        usecase::{AuthSessionOutcome, AuthUsecase},
    },
    pkg::{
        constants::{ACCESS_TOKEN_TTL_SECS, CACHE_PREFIX_SESSION_REVOKED},
        error::{AppError, AppResult, ErrorReason},
        mailer::Mailer,
        security::{google::GoogleTokenVerifier, jwt::sha256_hex},
    },
};

const INVALID_SESSION_MSG: &str =
    "Sesi refresh tidak valid atau telah kadaluarsa, silakan login kembali";

impl<R: AuthStore, M: Mailer, G: GoogleTokenVerifier> AuthUsecase<R, M, G> {
    pub async fn refresh_session(
        &self,
        raw_refresh_token: Option<String>,
        client_platform: ClientPlatform,
        meta: ClientMeta,
    ) -> AppResult<AuthSessionOutcome> {
        // 1. Validate raw refresh token presence
        let token = raw_refresh_token
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty())
            .ok_or_else(|| {
                AppError::unauthorized(ErrorReason::InvalidOrExpiredToken, INVALID_SESSION_MSG)
            })?;

        // 2. Look up session by deterministic SHA-256 digest
        let token_hash = sha256_hex(&token);
        let record = self
            .repo
            .find_session_by_refresh_hash(&token_hash)
            .await?
            .ok_or_else(|| {
                AppError::unauthorized(ErrorReason::InvalidOrExpiredToken, INVALID_SESSION_MSG)
            })?;

        // 3. Enforce Reuse Detection: replaying an already-rotated/revoked token revokes ALL user sessions
        if record.revoked_at.is_some() {
            tracing::warn!(
                user_id = %record.user.id,
                session_id = %record.session_id,
                "Refresh token reuse detected; revoking all active user sessions"
            );
            self.repo.revoke_all_user_sessions(record.user.id).await?;
            let revoked_key = format!("{CACHE_PREFIX_SESSION_REVOKED}{}", record.session_id);
            self.cache
                .mark_flag(&revoked_key, ACCESS_TOKEN_TTL_SECS)
                .await;
            return Err(AppError::unauthorized(
                ErrorReason::InvalidOrExpiredToken,
                "Terdeteksi penggunaan ulang token sesi, seluruh sesi telah dicabut demi keamanan",
            ));
        }

        // 4. Verify expiration, active user state, and platform binding
        if record.expires_at <= OffsetDateTime::now_utc()
            || !record.user.is_active
            || record.client_platform != client_platform
        {
            return Err(AppError::unauthorized(
                ErrorReason::InvalidOrExpiredToken,
                INVALID_SESSION_MSG,
            ));
        }

        // 5. Rotate session atomically (revoke old + insert fresh hashed token) and invalidate old JWT sid
        let (new_raw_token, new_session) =
            Self::prepare_new_session(record.user.id, client_platform, &meta);
        let new_session_id = new_session.id;
        self.repo
            .rotate_session(record.session_id, new_session)
            .await?;

        let old_revoked_key = format!("{CACHE_PREFIX_SESSION_REVOKED}{}", record.session_id);
        self.cache
            .mark_flag(&old_revoked_key, ACCESS_TOKEN_TTL_SECS)
            .await;

        self.build_session_outcome(
            &record.user,
            new_session_id,
            record.default_workspace_id,
            client_platform,
            new_raw_token,
        )
    }
}
