use time::OffsetDateTime;
use uuid::Uuid;

use crate::{
    domain::{
        auth::{ClientPlatform, GoogleLoginRequest, User},
        workspace::WorkspaceSettings,
    },
    modules::auth::{
        ports::{AuthStore, ClientMeta, NewRegistrationBundle},
        usecase::{AuthSessionOutcome, AuthUsecase},
    },
    pkg::{
        constants::{DEFAULT_BASE_CURRENCY, DEFAULT_PERSONAL_WORKSPACE_NAME, DEFAULT_TIMEZONE_WIB},
        error::{AppError, AppResult, ErrorReason},
        mailer::Mailer,
        security::google::GoogleTokenVerifier,
    },
};

impl<R: AuthStore, M: Mailer, G: GoogleTokenVerifier> AuthUsecase<R, M, G> {
    async fn issue_existing_user_session(
        &self,
        user: &User,
        default_workspace_id: Uuid,
        client_platform: ClientPlatform,
        meta: &ClientMeta,
    ) -> AppResult<AuthSessionOutcome> {
        if !user.is_active {
            return Err(AppError::forbidden(
                ErrorReason::Forbidden,
                "Akun Anda saat ini dinonaktifkan",
            ));
        }
        let (raw_refresh, new_session) = Self::prepare_new_session(user.id, client_platform, meta);
        let sid = new_session.id;
        self.repo.create_session(new_session).await?;
        self.build_session_outcome(
            user,
            sid,
            default_workspace_id,
            client_platform,
            raw_refresh,
        )
    }

    pub async fn login_with_google(
        &self,
        req: GoogleLoginRequest,
        meta: ClientMeta,
    ) -> AppResult<AuthSessionOutcome> {
        // 1. Verify Google ID token signature, audience, expiry, and verified email flag
        let claims = self.google_verifier.verify_id_token(&req.id_token).await?;
        let email = Self::normalize_email(&claims.email);

        // 2. Check for existing user linked by Google subject ID
        if let Some(existing) = self
            .repo
            .find_user_by_google_subject(&claims.subject_id)
            .await?
        {
            return self
                .issue_existing_user_session(
                    &existing.user,
                    existing.default_workspace_id,
                    req.client_platform,
                    &meta,
                )
                .await;
        }

        // 3. Check for existing user by matching verified email and auto-link Google subject ID
        if let Some(existing) = self.repo.find_user_by_email(&email).await? {
            if !existing.user.is_active {
                return Err(AppError::forbidden(
                    ErrorReason::Forbidden,
                    "Akun Anda saat ini dinonaktifkan",
                ));
            }
            let linked_user = self
                .repo
                .link_google_subject(existing.user.id, &claims.subject_id, claims.email_verified)
                .await?;
            return self
                .issue_existing_user_session(
                    &linked_user,
                    existing.default_workspace_id,
                    req.client_platform,
                    &meta,
                )
                .await;
        }

        // 4. First-time Google user: atomically provision account, default workspace, 20 categories & session
        let user_id = Uuid::now_v7();
        let workspace_id = Uuid::now_v7();
        let (raw_refresh, initial_session) =
            Self::prepare_new_session(user_id, req.client_platform, &meta);
        let session_id = initial_session.id;

        let bundle = NewRegistrationBundle {
            user_id,
            email,
            full_name: claims.full_name,
            password_hash: None,
            google_subject_id: Some(claims.subject_id),
            email_verified_at: Some(OffsetDateTime::now_utc()),
            workspace_id,
            workspace_name: DEFAULT_PERSONAL_WORKSPACE_NAME.to_string(),
            base_currency: DEFAULT_BASE_CURRENCY.to_string(),
            timezone: DEFAULT_TIMEZONE_WIB.to_string(),
            default_settings: WorkspaceSettings::defaults_for(workspace_id),
            initial_session,
        };
        let created_user = self
            .repo
            .register_user_with_default_workspace(bundle)
            .await?;

        self.build_session_outcome(
            &created_user,
            session_id,
            workspace_id,
            req.client_platform,
            raw_refresh,
        )
    }
}
