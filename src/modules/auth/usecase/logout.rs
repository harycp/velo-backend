use crate::{
    domain::common::AuthenticatedUser,
    modules::auth::{ports::AuthStore, usecase::AuthUsecase},
    pkg::{
        constants::{ACCESS_TOKEN_TTL_SECS, CACHE_PREFIX_SESSION_REVOKED},
        error::AppResult,
        mailer::Mailer,
        security::google::GoogleTokenVerifier,
    },
};

impl<R: AuthStore, M: Mailer, G: GoogleTokenVerifier> AuthUsecase<R, M, G> {
    pub async fn logout(&self, auth_user: &AuthenticatedUser) -> AppResult<()> {
        // 1. Revoke the active session row in PostgreSQL
        self.repo
            .revoke_session(auth_user.user_id, auth_user.session_id)
            .await?;

        // 2. Mark session ID as revoked in L1 + L2 cache so the short-lived Access JWT is rejected immediately
        let revoked_key = format!("{CACHE_PREFIX_SESSION_REVOKED}{}", auth_user.session_id);
        self.cache
            .mark_flag(&revoked_key, ACCESS_TOKEN_TTL_SECS)
            .await;

        Ok(())
    }
}
