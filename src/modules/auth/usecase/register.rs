use uuid::Uuid;

use crate::{
    domain::{auth::RegisterRequest, workspace::WorkspaceSettings},
    modules::auth::{
        ports::{AuthStore, ClientMeta, NewRegistrationBundle},
        usecase::{AuthSessionOutcome, AuthUsecase},
    },
    pkg::{
        constants::{DEFAULT_BASE_CURRENCY, DEFAULT_PERSONAL_WORKSPACE_NAME, DEFAULT_TIMEZONE_WIB},
        error::AppResult,
        mailer::Mailer,
        security::{google::GoogleTokenVerifier, password::hash_password},
    },
};

impl<R: AuthStore, M: Mailer, G: GoogleTokenVerifier> AuthUsecase<R, M, G> {
    pub async fn register(
        &self,
        req: RegisterRequest,
        meta: ClientMeta,
    ) -> AppResult<AuthSessionOutcome> {
        // 1. Normalize email and trim display name
        let email = Self::normalize_email(&req.email);
        let full_name = req.full_name.trim().to_string();

        // 2. Hash plaintext password with Argon2id on blocking pool
        let password_hash = hash_password(req.password).await?;

        // 3. Generate UUIDv7 identities and initial Dual-Transport session
        let user_id = Uuid::now_v7();
        let workspace_id = Uuid::now_v7();
        let (raw_refresh_token, initial_session) =
            Self::prepare_new_session(user_id, req.client_platform, &meta);
        let session_id = initial_session.id;

        // 4. Atomically provision user, default Personal workspace, RBAC owner, settings, 20 categories & session
        let bundle = NewRegistrationBundle {
            user_id,
            email,
            full_name,
            password_hash: Some(password_hash),
            google_subject_id: None,
            email_verified_at: None,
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

        // 5. Issue short-lived Access JWT and package Dual-Transport token response
        self.build_session_outcome(
            &created_user,
            session_id,
            workspace_id,
            req.client_platform,
            raw_refresh_token,
        )
    }
}
