mod get_me;
mod google_oauth;
mod login;
mod logout;
mod otp_flow;
mod refresh_session;
mod register;
mod reset_password;
mod verify_email;

use secrecy::SecretString;
use time::{Duration, OffsetDateTime};
use uuid::Uuid;

pub use crate::modules::auth::ports::{AuthStore, ClientMeta};
use crate::{
    domain::auth::{AuthTokenResponse, ClientPlatform, User, UserProfileResponse},
    modules::auth::ports::NewSessionRecord,
    pkg::{
        cache::HybridCache,
        constants::{ACCESS_TOKEN_TTL_SECS, REFRESH_TOKEN_TTL_SECS},
        error::AppResult,
        mailer::Mailer,
        security::{
            google::GoogleTokenVerifier,
            jwt::{generate_opaque_refresh_token, issue_access_token},
        },
    },
};

/// Result returned from register/login/refresh/google usecases so the HTTP handler can attach
/// an `HttpOnly` cookie for `WEB` clients without embedding HTTP logic inside usecases.
#[derive(Debug)]
pub struct AuthSessionOutcome {
    pub response: AuthTokenResponse,
    pub cookie_refresh_token: Option<String>,
}

#[derive(Clone)]
pub struct AuthUsecase<R: AuthStore, M: Mailer, G: GoogleTokenVerifier> {
    pub(crate) repo: R,
    pub(crate) cache: HybridCache,
    pub(crate) mailer: M,
    pub(crate) google_verifier: G,
    pub(crate) jwt_access_secret: SecretString,
    pub(crate) is_production: bool,
}

impl<R: AuthStore, M: Mailer, G: GoogleTokenVerifier> AuthUsecase<R, M, G> {
    #[must_use]
    pub fn new(
        repo: R,
        cache: HybridCache,
        mailer: M,
        google_verifier: G,
        jwt_access_secret: SecretString,
        is_production: bool,
    ) -> Self {
        Self {
            repo,
            cache,
            mailer,
            google_verifier,
            jwt_access_secret,
            is_production,
        }
    }

    #[must_use]
    pub const fn secure_cookies(&self) -> bool {
        self.is_production
    }

    pub(crate) fn normalize_email(raw: &str) -> String {
        raw.trim().to_ascii_lowercase()
    }

    pub(crate) fn prepare_new_session(
        user_id: Uuid,
        client_platform: ClientPlatform,
        meta: &ClientMeta,
    ) -> (String, NewSessionRecord) {
        let session_id = Uuid::now_v7();
        let (raw_refresh_token, refresh_token_hash) = generate_opaque_refresh_token();
        let ttl_secs = i64::try_from(REFRESH_TOKEN_TTL_SECS).unwrap_or(30 * 24 * 3600);
        let expires_at = OffsetDateTime::now_utc() + Duration::seconds(ttl_secs);

        let record = NewSessionRecord {
            id: session_id,
            user_id,
            refresh_token_hash,
            client_platform,
            user_agent: meta.user_agent.clone(),
            ip_address: meta.ip_address.clone(),
            expires_at,
        };
        (raw_refresh_token, record)
    }

    pub(crate) fn build_session_outcome(
        &self,
        user: &User,
        session_id: Uuid,
        default_workspace_id: Uuid,
        client_platform: ClientPlatform,
        raw_refresh_token: String,
    ) -> AppResult<AuthSessionOutcome> {
        let access_token = issue_access_token(
            user.id,
            session_id,
            &user.email,
            &self.jwt_access_secret,
            ACCESS_TOKEN_TTL_SECS,
        )?;

        let (json_refresh_token, cookie_refresh_token) = if client_platform.uses_http_only_cookie()
        {
            (None, Some(raw_refresh_token))
        } else {
            (Some(raw_refresh_token), None)
        };

        Ok(AuthSessionOutcome {
            response: AuthTokenResponse {
                access_token,
                access_token_expires_in_secs: ACCESS_TOKEN_TTL_SECS,
                refresh_token: json_refresh_token,
                default_workspace_id,
                user: UserProfileResponse::from(user),
            },
            cookie_refresh_token,
        })
    }
}
