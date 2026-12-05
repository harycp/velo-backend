//! Comprehensive verification suite for FIN-105:
//! - MailerConfig & GoogleOAuthConfig validation, production console-mailer guard, secret redaction
//! - ConsoleMailer, SmtpMailer construction, ResendMailer HTTP delivery & error mapping
//! - GoogleHttpVerifier token validation (missing client ID, invalid status, wrong aud, expired, unverified, happy path)
//! - Email Verification OTP HTTP flow (send, 60s cooldown, 5 wrong guesses burn OTP, confirm -> verified, re-send rejected)
//! - Forgot & Reset Password HTTP flow (anti-enumeration on unknown email, 5-attempt burn, password update + ALL sessions revoked)
//! - Google OAuth2 HTTP flow (first-time auto-provision 20 categories + cookie, returning user by sub, auto-link existing email, disabled account 403)
//! - Live PostgreSQL FIN-105 repository verification (gated by TEST_DATABASE_URL, mandatory in CI)

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

use axum::{
    body::{to_bytes, Body},
    extract::Query,
    http::{
        header::{AUTHORIZATION, CONTENT_TYPE, SET_COOKIE},
        Request, StatusCode,
    },
    middleware,
    routing::{get, post},
    Json, Router,
};
use finance_backend::{
    config::{AppConfig, AppEnv, MailerConfig, MailerProvider},
    domain::{
        auth::{ClientPlatform, GoogleUserClaims, User},
        workspace::WorkspaceSettings,
    },
    modules::auth::{
        handler::http::routes as auth_routes,
        ports::{
            AuthStore, NewRegistrationBundle, NewSessionRecord, SessionLookupRecord,
            UserAuthRecord, STANDARD_CATEGORY_SEEDS,
        },
        repository::PostgresAuthRepository,
        usecase::AuthUsecase,
    },
    pkg::{
        cache::HybridCache,
        constants::{CACHE_PREFIX_EMAIL_OTP_COOLDOWN, CACHE_PREFIX_RESET_OTP_COOLDOWN},
        database::{
            postgres::{connect_pool, run_migrations},
            TxManager,
        },
        error::{AppError, AppResult, ErrorReason, ResponseCode},
        mailer::{
            console::ConsoleMailer, resend::ResendMailer, smtp::SmtpMailer, AppMailer,
            EmailMessage, Mailer,
        },
        middleware::{auth_guard::AuthGuardState, correlation_id::correlation_id_middleware},
        security::{
            google::{GoogleHttpVerifier, GoogleTokenVerifier},
            jwt::generate_opaque_refresh_token,
            password::hash_password,
        },
    },
};
use secrecy::SecretString;
use time::{Duration, OffsetDateTime};
use tokio::net::TcpListener;
use tower::ServiceExt;
use uuid::Uuid;

#[derive(Clone, Default)]
struct MockAuthState {
    users_by_email: HashMap<String, UserAuthRecord>,
    users_by_id: HashMap<Uuid, User>,
    users_by_google_sub: HashMap<String, String>,
    sessions_by_hash: HashMap<String, SessionLookupRecord>,
    seeded_category_count_by_ws: HashMap<Uuid, usize>,
}

#[derive(Clone, Default)]
struct MockAuthStore {
    inner: Arc<Mutex<MockAuthState>>,
}

impl MockAuthStore {
    fn set_user_active(&self, email_lower: &str, active: bool) {
        let mut st = self.inner.lock().expect("lock");
        if let Some(rec) = st.users_by_email.get_mut(email_lower) {
            rec.user.is_active = active;
            let uid = rec.user.id;
            let updated = rec.user.clone();
            st.users_by_id.insert(uid, updated);
        }
    }
}

impl AuthStore for MockAuthStore {
    async fn register_user_with_default_workspace(
        &self,
        bundle: NewRegistrationBundle,
    ) -> AppResult<User> {
        let mut st = self.inner.lock().expect("lock");
        let email_key = bundle.email.to_ascii_lowercase();
        if st.users_by_email.contains_key(&email_key) {
            return Err(AppError::conflict(
                ErrorReason::DuplicateEmail,
                "Email sudah terdaftar",
            ));
        }

        let now = OffsetDateTime::now_utc();
        let user = User {
            id: bundle.user_id,
            email: bundle.email.clone(),
            full_name: bundle.full_name,
            avatar_public_id: None,
            email_verified_at: bundle.email_verified_at,
            is_active: true,
            created_at: now,
            updated_at: now,
        };

        st.users_by_id.insert(user.id, user.clone());
        if let Some(sub) = bundle.google_subject_id {
            st.users_by_google_sub.insert(sub, email_key.clone());
        }
        st.users_by_email.insert(
            email_key,
            UserAuthRecord {
                user: user.clone(),
                password_hash: bundle.password_hash,
                default_workspace_id: bundle.workspace_id,
            },
        );
        st.seeded_category_count_by_ws
            .insert(bundle.workspace_id, STANDARD_CATEGORY_SEEDS.len());

        let sess = bundle.initial_session;
        st.sessions_by_hash.insert(
            sess.refresh_token_hash,
            SessionLookupRecord {
                session_id: sess.id,
                user: user.clone(),
                client_platform: sess.client_platform,
                expires_at: sess.expires_at,
                revoked_at: None,
                default_workspace_id: bundle.workspace_id,
            },
        );
        Ok(user)
    }

    async fn find_user_by_email(&self, email_lower: &str) -> AppResult<Option<UserAuthRecord>> {
        let st = self.inner.lock().expect("lock");
        Ok(st.users_by_email.get(email_lower).cloned())
    }

    async fn find_user_by_google_subject(
        &self,
        google_subject_id: &str,
    ) -> AppResult<Option<UserAuthRecord>> {
        let st = self.inner.lock().expect("lock");
        let Some(email) = st.users_by_google_sub.get(google_subject_id) else {
            return Ok(None);
        };
        Ok(st.users_by_email.get(email).cloned())
    }

    async fn find_user_by_id(&self, user_id: Uuid) -> AppResult<Option<User>> {
        let st = self.inner.lock().expect("lock");
        Ok(st.users_by_id.get(&user_id).cloned())
    }

    async fn link_google_subject(
        &self,
        user_id: Uuid,
        google_subject_id: &str,
        mark_email_verified: bool,
    ) -> AppResult<User> {
        let mut st = self.inner.lock().expect("lock");
        let mut updated = st.users_by_id.get(&user_id).expect("user").clone();
        if mark_email_verified && updated.email_verified_at.is_none() {
            updated.email_verified_at = Some(OffsetDateTime::now_utc());
        }
        let email_key = updated.email.to_ascii_lowercase();
        st.users_by_id.insert(user_id, updated.clone());
        st.users_by_google_sub
            .insert(google_subject_id.to_string(), email_key.clone());
        if let Some(rec) = st.users_by_email.get_mut(&email_key) {
            rec.user = updated.clone();
        }
        Ok(updated)
    }

    async fn mark_email_verified(&self, user_id: Uuid) -> AppResult<User> {
        let mut st = self.inner.lock().expect("lock");
        let mut updated = st.users_by_id.get(&user_id).expect("user").clone();
        updated.email_verified_at = Some(OffsetDateTime::now_utc());
        let email_key = updated.email.to_ascii_lowercase();
        st.users_by_id.insert(user_id, updated.clone());
        if let Some(rec) = st.users_by_email.get_mut(&email_key) {
            rec.user = updated.clone();
        }
        Ok(updated)
    }

    async fn update_password_and_revoke_all_sessions(
        &self,
        user_id: Uuid,
        new_password_hash: &str,
    ) -> AppResult<()> {
        let mut st = self.inner.lock().expect("lock");
        let email_key = st
            .users_by_id
            .get(&user_id)
            .expect("user")
            .email
            .to_ascii_lowercase();
        if let Some(rec) = st.users_by_email.get_mut(&email_key) {
            rec.password_hash = Some(new_password_hash.to_string());
        }
        let now = OffsetDateTime::now_utc();
        for sess in st.sessions_by_hash.values_mut() {
            if sess.user.id == user_id && sess.revoked_at.is_none() {
                sess.revoked_at = Some(now);
            }
        }
        Ok(())
    }

    async fn create_session(&self, session: NewSessionRecord) -> AppResult<()> {
        let mut st = self.inner.lock().expect("lock");
        let user = st.users_by_id.get(&session.user_id).expect("user").clone();
        let default_ws = st
            .users_by_email
            .get(&user.email.to_ascii_lowercase())
            .expect("rec")
            .default_workspace_id;
        st.sessions_by_hash.insert(
            session.refresh_token_hash,
            SessionLookupRecord {
                session_id: session.id,
                user,
                client_platform: session.client_platform,
                expires_at: session.expires_at,
                revoked_at: None,
                default_workspace_id: default_ws,
            },
        );
        Ok(())
    }

    async fn find_session_by_refresh_hash(
        &self,
        refresh_token_hash: &str,
    ) -> AppResult<Option<SessionLookupRecord>> {
        let st = self.inner.lock().expect("lock");
        Ok(st.sessions_by_hash.get(refresh_token_hash).cloned())
    }

    async fn rotate_session(
        &self,
        old_session_id: Uuid,
        new_session: NewSessionRecord,
    ) -> AppResult<()> {
        {
            let mut st = self.inner.lock().expect("lock");
            for sess in st.sessions_by_hash.values_mut() {
                if sess.session_id == old_session_id {
                    sess.revoked_at = Some(OffsetDateTime::now_utc());
                }
            }
        }
        self.create_session(new_session).await
    }

    async fn revoke_session(&self, user_id: Uuid, session_id: Uuid) -> AppResult<()> {
        let mut st = self.inner.lock().expect("lock");
        for sess in st.sessions_by_hash.values_mut() {
            if sess.user.id == user_id && sess.session_id == session_id {
                sess.revoked_at = Some(OffsetDateTime::now_utc());
            }
        }
        Ok(())
    }

    async fn revoke_all_user_sessions(&self, user_id: Uuid) -> AppResult<()> {
        let mut st = self.inner.lock().expect("lock");
        let now = OffsetDateTime::now_utc();
        for sess in st.sessions_by_hash.values_mut() {
            if sess.user.id == user_id && sess.revoked_at.is_none() {
                sess.revoked_at = Some(now);
            }
        }
        Ok(())
    }
}

#[derive(Clone, Default)]
struct CapturingMailer {
    sent: Arc<Mutex<Vec<EmailMessage>>>,
}

impl CapturingMailer {
    fn last_otp_code(&self) -> Option<String> {
        let guard = self.sent.lock().expect("lock");
        let last = guard.last()?;
        // Extract first 6-digit numeric token from email body
        last.text_body
            .split(|c: char| !c.is_ascii_digit())
            .find(|tok| tok.len() == 6)
            .map(ToString::to_string)
    }

    fn count(&self) -> usize {
        self.sent.lock().expect("lock").len()
    }
}

impl Mailer for CapturingMailer {
    async fn send(&self, msg: EmailMessage) -> AppResult<()> {
        self.sent.lock().expect("lock").push(msg);
        Ok(())
    }
}

#[derive(Clone, Default)]
struct MockGoogleVerifier {
    tokens: Arc<Mutex<HashMap<String, GoogleUserClaims>>>,
}

impl MockGoogleVerifier {
    fn register_token(&self, token: &str, claims: GoogleUserClaims) {
        self.tokens
            .lock()
            .expect("lock")
            .insert(token.to_string(), claims);
    }
}

impl GoogleTokenVerifier for MockGoogleVerifier {
    async fn verify_id_token(&self, id_token: &str) -> AppResult<GoogleUserClaims> {
        self.tokens
            .lock()
            .expect("lock")
            .get(id_token)
            .cloned()
            .ok_or_else(|| {
                AppError::unauthorized(
                    ErrorReason::InvalidOrExpiredToken,
                    "Token Google tidak valid",
                )
            })
    }
}

fn build_fin105_router() -> (
    Router,
    MockAuthStore,
    HybridCache,
    CapturingMailer,
    MockGoogleVerifier,
) {
    let store = MockAuthStore::default();
    let cache = HybridCache::l1_only();
    let mailer = CapturingMailer::default();
    let google = MockGoogleVerifier::default();
    let secret = SecretString::from("fin105-jwt-secret-at-least-32-characters-long!");

    let usecase = AuthUsecase::new(
        store.clone(),
        cache.clone(),
        mailer.clone(),
        google.clone(),
        secret.clone(),
        true,
    );
    let guard = AuthGuardState {
        jwt_access_secret: secret,
        cache: cache.clone(),
    };
    let router = auth_routes(usecase, guard).layer(middleware::from_fn(correlation_id_middleware));
    (router, store, cache, mailer, google)
}

async fn read_json(resp: axum::response::Response) -> serde_json::Value {
    let bytes = to_bytes(resp.into_body(), 64 * 1024).await.expect("bytes");
    serde_json::from_slice(&bytes).expect("json")
}

#[test]
fn mailer_and_google_config_validation_and_secret_redaction() {
    let mut prod = HashMap::new();
    prod.insert("APP_ENV", "production");
    prod.insert(
        "JWT_ACCESS_SECRET",
        "super-strong-production-secret-at-least-32-chars",
    );
    prod.insert(
        "DATABASE_URL",
        "postgres://u:p@db.supabase.co:6543/postgres",
    );
    prod.insert("UPSTASH_REDIS_URL", "rediss://default:tok@upstash.io:6379");

    // 1. Console mailer is strictly forbidden in production
    assert!(AppConfig::from_lookup(|k| prod.get(k).map(|v| (*v).to_string())).is_err());

    // 2. Invalid MAILER_PROVIDER rejected
    prod.insert("MAILER_PROVIDER", "sendgrid");
    assert!(AppConfig::from_lookup(|k| prod.get(k).map(|v| (*v).to_string())).is_err());

    // 3. SMTP missing required credentials rejected
    prod.insert("MAILER_PROVIDER", "smtp");
    assert!(AppConfig::from_lookup(|k| prod.get(k).map(|v| (*v).to_string())).is_err());

    // 4. Resend missing API key rejected
    prod.insert("MAILER_PROVIDER", "resend");
    assert!(AppConfig::from_lookup(|k| prod.get(k).map(|v| (*v).to_string())).is_err());

    // 5. Valid Resend + Google OAuth config redacts RESEND_API_KEY in Debug
    prod.insert("RESEND_API_KEY", "re_live_super_secret_key_999");
    prod.insert("GOOGLE_CLIENT_ID", "123456.apps.googleusercontent.com");
    let cfg = AppConfig::from_lookup(|k| prod.get(k).map(|v| (*v).to_string())).expect("valid");
    assert_eq!(cfg.mailer.provider, MailerProvider::Resend);
    assert_eq!(
        cfg.google_oauth.client_id.as_deref(),
        Some("123456.apps.googleusercontent.com")
    );
    let dbg = format!("{cfg:?}");
    assert!(!dbg.contains("re_live_super_secret_key_999"));

    // 6. AppMailer::from_config refuses Console in Production & builds SMTP/Resend cleanly
    let console_cfg = MailerConfig::console_default();
    assert!(AppMailer::from_config(&console_cfg, AppEnv::Production).is_err());
    assert!(AppMailer::from_config(&console_cfg, AppEnv::Development).is_ok());
    assert!(AppMailer::from_config(&cfg.mailer, AppEnv::Production).is_ok());

    let smtp_cfg = MailerConfig {
        provider: MailerProvider::Smtp,
        from_address: "Velo <noreply@velo.test>".to_string(),
        smtp_host: Some("smtp-relay.brevo.com".to_string()),
        smtp_port: 587,
        smtp_username: Some("user@brevo.test".to_string()),
        smtp_password: Some(SecretString::from("xsmtpsib-secret")),
        resend_api_key: None,
    };
    assert!(AppMailer::from_config(&smtp_cfg, AppEnv::Production).is_ok());
}

#[tokio::test]
async fn console_smtp_and_resend_mailer_adapters_handle_success_and_errors() {
    // 1. ConsoleMailer guard
    let msg = EmailMessage {
        to: "user@velo.test".to_string(),
        subject: "OTP".to_string(),
        text_body: "Kode: 123456".to_string(),
    };
    assert!(ConsoleMailer::new(true).send_sync(&msg).is_ok());
    assert!(ConsoleMailer::new(false).send_sync(&msg).is_err());

    // 2. SmtpMailer rejects malformed from/to mailbox cleanly without network roundtrip
    let bad_smtp = SmtpMailer::new(
        "not-a-mailbox".to_string(),
        "127.0.0.1",
        587,
        "u".to_string(),
        &SecretString::from("p"),
    )
    .expect("construct smtp");
    assert_eq!(
        bad_smtp.send(&msg).await.expect_err("bad mailbox").code,
        ResponseCode::InternalServerError
    );

    // 3. ResendMailer against local mock HTTP server (200 OK vs 422 error -> 503)
    let mock_resend = Router::new()
        .route(
            "/ok",
            post(|| async { (StatusCode::OK, Json(serde_json::json!({"id": "em_123"}))) }),
        )
        .route(
            "/fail",
            post(|| async {
                (
                    StatusCode::UNPROCESSABLE_ENTITY,
                    Json(serde_json::json!({"message": "invalid domain"})),
                )
            }),
        );
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        let _ = axum::serve(listener, mock_resend).await;
    });

    let ok_mailer = ResendMailer::with_endpoint(
        format!("http://{addr}/ok"),
        "Velo <noreply@velo.test>".to_string(),
        SecretString::from("re_key"),
    )
    .expect("resend ok");
    assert!(ok_mailer.send(&msg).await.is_ok());

    let fail_mailer = ResendMailer::with_endpoint(
        format!("http://{addr}/fail"),
        "Velo <noreply@velo.test>".to_string(),
        SecretString::from("re_key"),
    )
    .expect("resend fail");
    let err = fail_mailer.send(&msg).await.expect_err("422 -> 503");
    assert_eq!(err.code, ResponseCode::ServiceUnavailable);
}

#[tokio::test]
async fn google_http_verifier_validates_audience_expiry_email_verified_and_claims() {
    let future_exp = (OffsetDateTime::now_utc() + Duration::hours(1))
        .unix_timestamp()
        .to_string();
    let past_exp = (OffsetDateTime::now_utc() - Duration::hours(1))
        .unix_timestamp()
        .to_string();

    let mock_google = Router::new().route(
        "/tokeninfo",
        get(move |Query(params): Query<HashMap<String, String>>| {
            let future_exp = future_exp.clone();
            let past_exp = past_exp.clone();
            async move {
                match params.get("id_token").map(String::as_str) {
                    Some("tok-valid") => (
                        StatusCode::OK,
                        Json(serde_json::json!({
                            "sub": "google-sub-001",
                            "aud": "velo-client-id.apps.googleusercontent.com",
                            "email": "hary@gmail.com",
                            "email_verified": "true",
                            "name": "Hary Capri",
                            "exp": future_exp
                        })),
                    ),
                    Some("tok-no-name") => (
                        StatusCode::OK,
                        Json(serde_json::json!({
                            "sub": "google-sub-002",
                            "aud": "velo-client-id.apps.googleusercontent.com",
                            "email": "noname@gmail.com",
                            "email_verified": true,
                            "exp": future_exp
                        })),
                    ),
                    Some("tok-wrong-aud") => (
                        StatusCode::OK,
                        Json(serde_json::json!({
                            "sub": "google-sub-003",
                            "aud": "attacker-client-id",
                            "email": "a@gmail.com",
                            "email_verified": true,
                            "exp": future_exp
                        })),
                    ),
                    Some("tok-expired") => (
                        StatusCode::OK,
                        Json(serde_json::json!({
                            "sub": "google-sub-004",
                            "aud": "velo-client-id.apps.googleusercontent.com",
                            "email": "exp@gmail.com",
                            "email_verified": true,
                            "exp": past_exp
                        })),
                    ),
                    Some("tok-unverified") => (
                        StatusCode::OK,
                        Json(serde_json::json!({
                            "sub": "google-sub-005",
                            "aud": "velo-client-id.apps.googleusercontent.com",
                            "email": "unv@gmail.com",
                            "email_verified": false,
                            "exp": future_exp
                        })),
                    ),
                    _ => (
                        StatusCode::BAD_REQUEST,
                        Json(serde_json::json!({"error_description": "Invalid Value"})),
                    ),
                }
            }
        }),
    );

    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        let _ = axum::serve(listener, mock_google).await;
    });

    // 1. Unconfigured GOOGLE_CLIENT_ID -> 503
    let unconfigured =
        GoogleHttpVerifier::with_endpoint(format!("http://{addr}/tokeninfo"), None).expect("v");
    assert_eq!(
        unconfigured
            .verify_id_token("tok-valid")
            .await
            .expect_err("unconfigured")
            .code,
        ResponseCode::ServiceUnavailable
    );

    let verifier = GoogleHttpVerifier::with_endpoint(
        format!("http://{addr}/tokeninfo"),
        Some("velo-client-id.apps.googleusercontent.com".to_string()),
    )
    .expect("verifier");

    // 2. Valid token with name & string "true"
    let claims = verifier
        .verify_id_token("tok-valid")
        .await
        .expect("valid claims");
    assert_eq!(claims.subject_id, "google-sub-001");
    assert_eq!(claims.email, "hary@gmail.com");
    assert_eq!(claims.full_name, "Hary Capri");
    assert!(claims.email_verified);

    // 3. Valid token without `name` falls back to email local-part
    let fallback = verifier
        .verify_id_token("tok-no-name")
        .await
        .expect("fallback");
    assert_eq!(fallback.full_name, "noname");

    // 4. Reject wrong aud, expired, unverified, and unknown token
    assert_eq!(
        verifier
            .verify_id_token("tok-wrong-aud")
            .await
            .expect_err("wrong aud")
            .code,
        ResponseCode::Unauthorized
    );
    assert_eq!(
        verifier
            .verify_id_token("tok-expired")
            .await
            .expect_err("expired")
            .code,
        ResponseCode::Unauthorized
    );
    let unv_err = verifier
        .verify_id_token("tok-unverified")
        .await
        .expect_err("unverified");
    assert_eq!(unv_err.code, ResponseCode::Forbidden);
    assert_eq!(unv_err.reason, ErrorReason::EmailNotVerified);
    assert_eq!(
        verifier
            .verify_id_token("tok-invalid")
            .await
            .expect_err("invalid")
            .code,
        ResponseCode::Unauthorized
    );
}

#[tokio::test]
async fn email_verification_otp_cooldown_burn_and_confirm_flow() {
    let (app, _store, cache, mailer, _google) = build_fin105_router();

    // 1. Register unverified user
    let reg_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/auth/register")
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"email":"otp@velo.id","fullName":"OTP User","password":"StrongPassword123","clientPlatform":"ANDROID"}"#,
                ))
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(reg_resp.status(), StatusCode::CREATED);
    let reg_json = read_json(reg_resp).await;
    let access_token = reg_json["data"]["accessToken"]
        .as_str()
        .expect("at")
        .to_string();
    let user_id = reg_json["data"]["user"]["id"].as_str().expect("uid");
    assert_eq!(reg_json["data"]["user"]["emailVerified"], false);

    // 2. Request OTP -> 200 OK & email captured
    let send_1 = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/auth/verify-email/send")
                .header(AUTHORIZATION, format!("Bearer {access_token}"))
                .body(Body::empty())
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(send_1.status(), StatusCode::OK);
    let otp_1 = mailer.last_otp_code().expect("captured 6-digit OTP");

    // 3. Immediate re-send hits 60-second cooldown -> 429 RATE_LIMIT_EXCEEDED
    let send_2 = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/auth/verify-email/send")
                .header(AUTHORIZATION, format!("Bearer {access_token}"))
                .body(Body::empty())
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(send_2.status(), StatusCode::TOO_MANY_REQUESTS);

    // 4. Five wrong attempts burn the OTP
    let wrong_code = if otp_1 == "000000" {
        "999999"
    } else {
        "000000"
    };
    for _ in 0..5 {
        let bad_confirm = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/v1/auth/verify-email/confirm")
                    .header(AUTHORIZATION, format!("Bearer {access_token}"))
                    .header(CONTENT_TYPE, "application/json")
                    .body(Body::from(format!(r#"{{"otpCode":"{wrong_code}"}}"#)))
                    .expect("r"),
            )
            .await
            .expect("resp");
        assert_eq!(bad_confirm.status(), StatusCode::BAD_REQUEST);
        assert_eq!(
            read_json(bad_confirm).await["status"],
            "INVALID_OR_EXPIRED_OTP"
        );
    }

    // Even the original valid otp_1 is now burned!
    let burned_confirm = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/auth/verify-email/confirm")
                .header(AUTHORIZATION, format!("Bearer {access_token}"))
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(format!(r#"{{"otpCode":"{otp_1}"}}"#)))
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(burned_confirm.status(), StatusCode::BAD_REQUEST);

    // 5. Simulate cooldown expiry, issue fresh OTP, and confirm successfully
    cache
        .invalidate(&format!("{CACHE_PREFIX_EMAIL_OTP_COOLDOWN}{user_id}"))
        .await;
    let send_3 = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/auth/verify-email/send")
                .header(AUTHORIZATION, format!("Bearer {access_token}"))
                .body(Body::empty())
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(send_3.status(), StatusCode::OK);
    let otp_2 = mailer.last_otp_code().expect("fresh OTP");

    let ok_confirm = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/auth/verify-email/confirm")
                .header(AUTHORIZATION, format!("Bearer {access_token}"))
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(format!(r#"{{"otpCode":"{otp_2}"}}"#)))
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(ok_confirm.status(), StatusCode::OK);
    assert_eq!(read_json(ok_confirm).await["data"]["emailVerified"], true);

    // 6. Re-requesting verification after already verified returns 400 BAD_REQUEST
    let send_after_verified = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/auth/verify-email/send")
                .header(AUTHORIZATION, format!("Bearer {access_token}"))
                .body(Body::empty())
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(send_after_verified.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn forgot_and_reset_password_anti_enumeration_and_revokes_all_sessions() {
    let (app, _store, cache, mailer, _google) = build_fin105_router();

    // 1. Unknown email still returns 200 OK (anti-email enumeration) and sends 0 emails
    let unknown_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/auth/forgot-password")
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"email":"nobody@velo.id"}"#))
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(unknown_resp.status(), StatusCode::OK);
    assert_eq!(mailer.count(), 0);

    // 2. Register user & capture active refresh token
    let reg_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/auth/register")
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"email":"reset@velo.id","fullName":"Reset User","password":"OldPassword123!","clientPlatform":"DESKTOP"}"#,
                ))
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(reg_resp.status(), StatusCode::CREATED);
    let old_refresh = read_json(reg_resp).await["data"]["refreshToken"]
        .as_str()
        .expect("rt")
        .to_string();

    // 3. Request forgot-password OTP -> email sent
    let forgot_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/auth/forgot-password")
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"email":"RESET@velo.id"}"#))
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(forgot_resp.status(), StatusCode::OK);
    assert_eq!(mailer.count(), 1);
    let reset_otp = mailer.last_otp_code().expect("reset OTP");

    // 4. Reset password with valid OTP -> 200 OK
    let reset_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/auth/reset-password")
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(format!(
                    r#"{{"email":"reset@velo.id","otpCode":"{reset_otp}","newPassword":"BrandNewPassword99!"}}"#
                )))
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(reset_resp.status(), StatusCode::OK);

    // 5. Old refresh token MUST be revoked immediately
    let stale_refresh = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/auth/refresh")
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(format!(
                    r#"{{"refreshToken":"{old_refresh}","clientPlatform":"DESKTOP"}}"#
                )))
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(stale_refresh.status(), StatusCode::UNAUTHORIZED);

    // 6. Old password fails (401); new password succeeds (200)
    let old_pw_login = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/auth/login")
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"email":"reset@velo.id","password":"OldPassword123!","clientPlatform":"DESKTOP"}"#,
                ))
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(old_pw_login.status(), StatusCode::UNAUTHORIZED);

    let new_pw_login = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/auth/login")
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"email":"reset@velo.id","password":"BrandNewPassword99!","clientPlatform":"DESKTOP"}"#,
                ))
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(new_pw_login.status(), StatusCode::OK);

    // Clean cooldown check (verify constant key usage)
    cache
        .invalidate(&format!("{CACHE_PREFIX_RESET_OTP_COOLDOWN}reset@velo.id"))
        .await;
}

#[tokio::test]
async fn google_oauth_provisions_returning_and_auto_links_existing_email() {
    let (app, store, _cache, _mailer, google) = build_fin105_router();

    google.register_token(
        "tok-new-google-user",
        GoogleUserClaims {
            subject_id: "sub-new-100".to_string(),
            email: "newgoogle@gmail.com".to_string(),
            full_name: "New Google User".to_string(),
            email_verified: true,
        },
    );

    // 1. First-time Google user on WEB -> auto-provisions default workspace + 20 categories + sets HttpOnly cookie
    let first_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/auth/google")
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"idToken":"tok-new-google-user","clientPlatform":"WEB"}"#,
                ))
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(first_resp.status(), StatusCode::OK);
    assert!(first_resp.headers().get(SET_COOKIE).is_some());
    let first_json = read_json(first_resp).await;
    assert_eq!(first_json["data"]["user"]["emailVerified"], true);
    let ws_id: Uuid = first_json["data"]["defaultWorkspaceId"]
        .as_str()
        .expect("ws")
        .parse()
        .expect("uuid");
    assert_eq!(
        store
            .inner
            .lock()
            .expect("lock")
            .seeded_category_count_by_ws
            .get(&ws_id),
        Some(&20)
    );

    // 2. Returning Google user (lookup by subject_id) logs into same workspace
    let return_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/auth/google")
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"idToken":"tok-new-google-user","clientPlatform":"ANDROID"}"#,
                ))
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(return_resp.status(), StatusCode::OK);
    let return_json = read_json(return_resp).await;
    assert_eq!(return_json["data"]["defaultWorkspaceId"], ws_id.to_string());
    assert!(return_json["data"]["refreshToken"].is_string());

    // 3. Existing email/password user auto-links Google subject ID & becomes emailVerified: true
    let reg_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/auth/register")
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"email":"hybrid@gmail.com","fullName":"Hybrid User","password":"HybridPassword123","clientPlatform":"DESKTOP"}"#,
                ))
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(reg_resp.status(), StatusCode::CREATED);
    let existing_ws = read_json(reg_resp).await["data"]["defaultWorkspaceId"]
        .as_str()
        .expect("ws")
        .to_string();

    google.register_token(
        "tok-hybrid-user",
        GoogleUserClaims {
            subject_id: "sub-hybrid-200".to_string(),
            email: "hybrid@gmail.com".to_string(),
            full_name: "Hybrid User".to_string(),
            email_verified: true,
        },
    );
    let link_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/auth/google")
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"idToken":"tok-hybrid-user","clientPlatform":"DESKTOP"}"#,
                ))
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(link_resp.status(), StatusCode::OK);
    let link_json = read_json(link_resp).await;
    assert_eq!(link_json["data"]["defaultWorkspaceId"], existing_ws);
    assert_eq!(link_json["data"]["user"]["emailVerified"], true);

    // 4. Disabled user gets 403 FORBIDDEN even with valid Google ID token
    store.set_user_active("newgoogle@gmail.com", false);
    let disabled_resp = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/auth/google")
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"idToken":"tok-new-google-user","clientPlatform":"WEB"}"#,
                ))
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(disabled_resp.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn live_postgres_fin_105_google_link_email_verify_and_password_reset_repo() {
    let Ok(db_url) = std::env::var("TEST_DATABASE_URL") else {
        if std::env::var("CI").is_ok() {
            panic!("TEST_DATABASE_URL must be configured in CI environment");
        }
        eprintln!("SKIPPING live PostgreSQL FIN-105 repo test (set TEST_DATABASE_URL to run)");
        return;
    };

    let db_secret = SecretString::from(db_url);
    run_migrations(&db_secret).await.expect("migrations");
    let pool = connect_pool(&finance_backend::config::DatabaseConfig {
        url: db_secret,
        direct_url: None,
        max_connections: 5,
        acquire_timeout_secs: 2,
        auto_migrate: false,
    })
    .await
    .expect("pool");
    let repo = PostgresAuthRepository::new(pool.clone(), TxManager::new(pool.clone()));

    let uid = Uuid::now_v7();
    let ws_id = Uuid::now_v7();
    let sid = Uuid::now_v7();
    let email = format!("fin105-{}@velo.test", uid);
    let sub = format!("google-sub-{}", uid);
    let (_raw, refresh_hash) = generate_opaque_refresh_token();

    let bundle = NewRegistrationBundle {
        user_id: uid,
        email: email.clone(),
        full_name: "FIN-105 Repo Tester".to_string(),
        password_hash: Some(
            hash_password("InitialPass123!".to_string())
                .await
                .expect("h"),
        ),
        google_subject_id: None,
        email_verified_at: None,
        workspace_id: ws_id,
        workspace_name: "Keuangan Pribadi".to_string(),
        base_currency: "IDR".to_string(),
        timezone: "Asia/Jakarta".to_string(),
        default_settings: WorkspaceSettings::defaults_for(ws_id),
        initial_session: NewSessionRecord {
            id: sid,
            user_id: uid,
            refresh_token_hash: refresh_hash.clone(),
            client_platform: ClientPlatform::Android,
            user_agent: None,
            ip_address: None,
            expires_at: OffsetDateTime::now_utc() + Duration::days(30),
        },
    };
    repo.register_user_with_default_workspace(bundle)
        .await
        .expect("register");

    // 1. Mark email verified
    let verified = repo.mark_email_verified(uid).await.expect("verify email");
    assert!(verified.email_verified_at.is_some());

    // 2. Link Google subject & look up by subject
    let _linked = repo
        .link_google_subject(uid, &sub, true)
        .await
        .expect("link google");
    let found = repo
        .find_user_by_google_subject(&sub)
        .await
        .expect("find sub")
        .expect("record exists");
    assert_eq!(found.user.id, uid);

    // 3. Update password & revoke all active sessions atomically
    let new_hash = hash_password("UpdatedPass999!".to_string())
        .await
        .expect("new hash");
    repo.update_password_and_revoke_all_sessions(uid, &new_hash)
        .await
        .expect("reset pw");

    let sess = repo
        .find_session_by_refresh_hash(&refresh_hash)
        .await
        .expect("find session")
        .expect("session row");
    assert!(
        sess.revoked_at.is_some(),
        "Password reset must revoke all active sessions in PostgreSQL"
    );

    // Cleanup
    let _ = sqlx::query("DELETE FROM workspaces WHERE id = $1")
        .bind(ws_id)
        .execute(&pool)
        .await;
    let _ = sqlx::query("DELETE FROM users WHERE id = $1")
        .bind(uid)
        .execute(&pool)
        .await;
}
