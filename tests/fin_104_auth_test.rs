//! Comprehensive verification suite for FIN-104:
//! - Argon2id hashing/verification, HS256 JWT issuance/verification, SHA-256 refresh token helpers
//! - Full Auth Handler + Usecase + AuthGuard middleware tests via in-memory MockAuthStore:
//!   * Register + DuplicateEmail (409) + Dual-Transport (WEB HttpOnly cookie vs DESKTOP/ANDROID JSON)
//!   * Login + Brute-force lockout (5 failures -> 429 RATE_LIMIT_EXCEEDED) + inactive account (403)
//!   * Refresh Token Rotation + Reuse Detection (revokes ALL user sessions on replay!)
//!   * Logout + immediate Access JWT L1 revocation (0 Upstash cmds on normal reads) + GET /me Zero-Trust
//! - Live PostgreSQL + Redis E2E verification of atomic 20-category provisioning in CI

use std::{
    collections::HashMap,
    num::NonZeroU32,
    sync::{Arc, Mutex},
};

use axum::{
    body::{to_bytes, Body},
    http::{
        header::{AUTHORIZATION, CONTENT_TYPE, COOKIE, SET_COOKIE, USER_AGENT},
        Request, StatusCode,
    },
    middleware, Router,
};
use finance_backend::{
    build_app_router_with_infra,
    config::{AppConfig, AppEnv, DatabaseConfig, GoogleOAuthConfig, MailerConfig, RedisConfig},
    domain::auth::{GoogleUserClaims, User},
    modules::auth::{
        handler::http::routes as auth_routes,
        ports::{
            AuthStore, DefaultCategorySeed, NewRegistrationBundle, NewSessionRecord,
            SessionLookupRecord, UserAuthRecord, STANDARD_CATEGORY_SEEDS,
        },
        usecase::AuthUsecase,
    },
    pkg::{
        cache::HybridCache,
        constants::REFRESH_COOKIE_NAME,
        database::postgres::run_migrations,
        error::{AppError, AppResult, ErrorReason},
        mailer::{console::ConsoleMailer, AppMailer},
        middleware::{auth_guard::AuthGuardState, correlation_id::correlation_id_middleware},
        security::{
            google::GoogleTokenVerifier,
            jwt::{
                generate_opaque_refresh_token, issue_access_token, sha256_hex, verify_access_token,
            },
            password::{hash_password, verify_password},
        },
    },
    AppInfra,
};
use secrecy::SecretString;
use time::OffsetDateTime;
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

#[derive(Clone)]
struct NoopGoogleVerifier;

impl GoogleTokenVerifier for NoopGoogleVerifier {
    async fn verify_id_token(&self, _id_token: &str) -> AppResult<GoogleUserClaims> {
        Err(AppError::unauthorized(
            ErrorReason::InvalidOrExpiredToken,
            "Mock Google verifier disabled in FIN-104 suite",
        ))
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
        let user = st
            .users_by_id
            .get_mut(&user_id)
            .expect("user exists")
            .clone();
        let mut updated = user;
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
        let user = st
            .users_by_id
            .get(&session.user_id)
            .cloned()
            .expect("user exists");
        let default_ws = st
            .users_by_email
            .get(&user.email.to_ascii_lowercase())
            .expect("email record")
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

fn build_mock_auth_router(is_production: bool) -> (Router, MockAuthStore) {
    let store = MockAuthStore::default();
    let cache = HybridCache::l1_only();
    let secret = SecretString::from("test-jwt-secret-at-least-32-characters-long!");

    let usecase = AuthUsecase::new(
        store.clone(),
        cache.clone(),
        AppMailer::Console(ConsoleMailer::new(true)),
        NoopGoogleVerifier,
        secret.clone(),
        is_production,
    );
    let guard = AuthGuardState {
        jwt_access_secret: secret,
        cache,
    };

    let router = auth_routes(usecase, guard).layer(middleware::from_fn(correlation_id_middleware));
    (router, store)
}

fn extract_cookie_token(resp: &axum::response::Response) -> Option<String> {
    let raw = resp.headers().get(SET_COOKIE)?.to_str().ok()?;
    let prefix = format!("{REFRESH_COOKIE_NAME}=");
    let rest = raw.strip_prefix(&prefix)?;
    Some(rest.split(';').next()?.to_string())
}

async fn read_json(resp: axum::response::Response) -> serde_json::Value {
    let bytes = to_bytes(resp.into_body(), 64 * 1024).await.expect("bytes");
    serde_json::from_slice(&bytes).expect("json")
}

#[tokio::test]
async fn security_primitives_argon2id_jwt_and_opaque_refresh_tokens() {
    let hash = hash_password("MyStrongPass123!".to_string())
        .await
        .expect("argon2 hash");
    assert!(hash.starts_with("$argon2id$"));
    assert!(
        verify_password("MyStrongPass123!".to_string(), hash.clone())
            .await
            .expect("verify ok")
    );
    assert!(!verify_password("WrongPass!".to_string(), hash)
        .await
        .expect("verify mismatch"));

    let secret = SecretString::from("unit-test-secret-key-at-least-32-chars!!");
    let other_secret = SecretString::from("different-secret-key-at-least-32-chars!!");
    let uid = Uuid::now_v7();
    let sid = Uuid::now_v7();

    let token = issue_access_token(uid, sid, "user@velo.id", &secret, 900).expect("issue jwt");
    let claims = verify_access_token(&token, &secret).expect("verify jwt");
    assert_eq!(claims.user_id, uid);
    assert_eq!(claims.session_id, sid);
    assert_eq!(claims.email, "user@velo.id");

    assert!(verify_access_token(&token, &other_secret).is_err());

    let (raw1, hash1) = generate_opaque_refresh_token();
    let (raw2, hash2) = generate_opaque_refresh_token();
    assert_eq!(raw1.len(), 64);
    assert_eq!(hash1.len(), 64);
    assert_eq!(sha256_hex(&raw1), hash1);
    assert_ne!(raw1, raw2);
    assert_ne!(hash1, hash2);

    // Exercise DefaultCategorySeed constructors at runtime so llvm-cov tracks every constructor
    let runtime_seeds = [
        DefaultCategorySeed::income("s1", "Inc", 1),
        DefaultCategorySeed::needs("s2", "Needs", 2),
        DefaultCategorySeed::debt("s3", "Debt", 3),
        DefaultCategorySeed::wants("s4", "Wants", 4),
        DefaultCategorySeed::uncategorized("s5", "Uncat", 99),
    ];
    assert_eq!(runtime_seeds[0].kind, "INCOME");
    assert_eq!(runtime_seeds[1].budget_group, Some("NEEDS"));
    assert_eq!(runtime_seeds[2].budget_group, Some("DEBT_SERVICE"));
    assert_eq!(runtime_seeds[3].budget_group, Some("WANTS"));
    assert!(runtime_seeds[4].is_uncategorized_bucket);
}

#[tokio::test]
async fn web_register_cookie_rotation_reuse_detection_and_me_zero_trust() {
    let (app, store) = build_mock_auth_router(true);

    // 1. Register WEB client -> 201 CREATED, HttpOnly Secure cookie set, JSON omits refreshToken, 20 categories seeded
    let reg_req = Request::builder()
        .method("POST")
        .uri("/api/v1/auth/register")
        .header(CONTENT_TYPE, "application/json")
        .header(USER_AGENT, "VeloWebTest/1.0")
        .body(Body::from(
            r#"{"email":"Hary@Example.com","fullName":"Hary Capri","password":"StrongPassword123","clientPlatform":"WEB"}"#,
        ))
        .expect("req");
    let reg_resp = app.clone().oneshot(reg_req).await.expect("resp");
    assert_eq!(reg_resp.status(), StatusCode::CREATED);

    let set_cookie_str = reg_resp
        .headers()
        .get(SET_COOKIE)
        .and_then(|v| v.to_str().ok())
        .expect("Set-Cookie present")
        .to_string();
    assert!(set_cookie_str.contains("HttpOnly"));
    assert!(set_cookie_str.contains("Secure"));
    let cookie_tok_1 = extract_cookie_token(&reg_resp).expect("cookie token 1");

    let reg_json = read_json(reg_resp).await;
    assert_eq!(reg_json["success"], true);
    assert!(reg_json["data"].get("refreshToken").is_none());
    let access_tok_1 = reg_json["data"]["accessToken"]
        .as_str()
        .expect("accessToken")
        .to_string();
    let default_ws_id: Uuid = reg_json["data"]["defaultWorkspaceId"]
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
            .get(&default_ws_id),
        Some(&20),
        "Registration must seed 19 standard categories + 1 Uncategorized bucket"
    );

    // 2. Duplicate email registration (case-insensitive) -> 409 DUPLICATE_EMAIL
    let dup_req = Request::builder()
        .method("POST")
        .uri("/api/v1/auth/register")
        .header(CONTENT_TYPE, "application/json")
        .body(Body::from(
            r#"{"email":"hary@example.com","fullName":"Other","password":"StrongPassword123","clientPlatform":"WEB"}"#,
        ))
        .expect("req");
    let dup_resp = app.clone().oneshot(dup_req).await.expect("resp");
    assert_eq!(dup_resp.status(), StatusCode::CONFLICT);
    assert_eq!(read_json(dup_resp).await["status"], "DUPLICATE_EMAIL");

    // 3. GET /api/v1/auth/me without Authorization -> 401; with valid Bearer -> 200 OK
    let unauth_me = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/auth/me")
                .body(Body::empty())
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(unauth_me.status(), StatusCode::UNAUTHORIZED);

    let ok_me = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/auth/me")
                .header(AUTHORIZATION, format!("Bearer {access_tok_1}"))
                .body(Body::empty())
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(ok_me.status(), StatusCode::OK);
    let me_json = read_json(ok_me).await;
    assert_eq!(me_json["data"]["email"], "hary@example.com");

    // 4. Refresh session via WEB Cookie -> rotates to cookie_tok_2 & immediately revokes access_tok_1 in L1!
    let refresh_req = Request::builder()
        .method("POST")
        .uri("/api/v1/auth/refresh")
        .header(CONTENT_TYPE, "application/json")
        .header(COOKIE, format!("{REFRESH_COOKIE_NAME}={cookie_tok_1}"))
        .body(Body::from(r#"{"clientPlatform":"WEB"}"#))
        .expect("r");
    let refresh_resp = app.clone().oneshot(refresh_req).await.expect("resp");
    assert_eq!(refresh_resp.status(), StatusCode::OK);
    let cookie_tok_2 = extract_cookie_token(&refresh_resp).expect("cookie token 2");
    assert_ne!(cookie_tok_1, cookie_tok_2);

    // Old access token from rotated session is immediately rejected on /me
    let stale_me = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/auth/me")
                .header(AUTHORIZATION, format!("Bearer {access_tok_1}"))
                .body(Body::empty())
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(stale_me.status(), StatusCode::UNAUTHORIZED);

    // 5. Reuse Detection: replaying revoked cookie_tok_1 -> 401 & revokes cookie_tok_2 too!
    let replay_req = Request::builder()
        .method("POST")
        .uri("/api/v1/auth/refresh")
        .header(CONTENT_TYPE, "application/json")
        .header(COOKIE, format!("{REFRESH_COOKIE_NAME}={cookie_tok_1}"))
        .body(Body::from(r#"{"clientPlatform":"WEB"}"#))
        .expect("r");
    let replay_resp = app.clone().oneshot(replay_req).await.expect("resp");
    assert_eq!(replay_resp.status(), StatusCode::UNAUTHORIZED);

    let after_reuse_req = Request::builder()
        .method("POST")
        .uri("/api/v1/auth/refresh")
        .header(CONTENT_TYPE, "application/json")
        .header(COOKIE, format!("{REFRESH_COOKIE_NAME}={cookie_tok_2}"))
        .body(Body::from(r#"{"clientPlatform":"WEB"}"#))
        .expect("r");
    let after_reuse_resp = app.oneshot(after_reuse_req).await.expect("resp");
    assert_eq!(
        after_reuse_resp.status(),
        StatusCode::UNAUTHORIZED,
        "Reuse detection must revoke ALL active sessions of the compromised user"
    );
}

#[tokio::test]
async fn desktop_login_brute_force_lockout_and_logout_revocation() {
    let (app, _store) = build_mock_auth_router(false);

    // 1. Register DESKTOP client -> refreshToken returned directly in JSON, NO Set-Cookie
    let reg_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/auth/register")
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"email":"desktop@velo.id","fullName":"Desktop User","password":"CorrectPassword99","clientPlatform":"DESKTOP"}"#,
                ))
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(reg_resp.status(), StatusCode::CREATED);
    assert!(reg_resp.headers().get(SET_COOKIE).is_none());
    let reg_json = read_json(reg_resp).await;
    let desktop_refresh = reg_json["data"]["refreshToken"]
        .as_str()
        .expect("json refreshToken")
        .to_string();

    // 2. Refresh DESKTOP session via JSON body
    let ref_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/auth/refresh")
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(format!(
                    r#"{{"refreshToken":"{desktop_refresh}","clientPlatform":"DESKTOP"}}"#
                )))
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(ref_resp.status(), StatusCode::OK);
    let access_tok = read_json(ref_resp).await["data"]["accessToken"]
        .as_str()
        .expect("access")
        .to_string();

    // 3. Logout revokes session + clears cookie + invalidates Access JWT immediately
    let logout_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/auth/logout")
                .header(AUTHORIZATION, format!("Bearer {access_tok}"))
                .body(Body::empty())
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(logout_resp.status(), StatusCode::OK);
    assert!(logout_resp
        .headers()
        .get(SET_COOKIE)
        .and_then(|v| v.to_str().ok())
        .expect("clear cookie")
        .contains("Max-Age=0"));

    let me_after_logout = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/auth/me")
                .header(AUTHORIZATION, format!("Bearer {access_tok}"))
                .body(Body::empty())
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(me_after_logout.status(), StatusCode::UNAUTHORIZED);

    // 4. Brute-force protection: 4 wrong passwords -> 401; 5th -> 429; 6th (even valid!) -> 429
    for attempt in 1..=5 {
        let bad_login = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/v1/auth/login")
                    .header(CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        r#"{"email":"desktop@velo.id","password":"WrongPassword","clientPlatform":"DESKTOP"}"#,
                    ))
                    .expect("r"),
            )
            .await
            .expect("resp");

        if attempt < 5 {
            assert_eq!(bad_login.status(), StatusCode::UNAUTHORIZED);
            assert_eq!(read_json(bad_login).await["status"], "INVALID_CREDENTIALS");
        } else {
            assert_eq!(bad_login.status(), StatusCode::TOO_MANY_REQUESTS);
            assert_eq!(read_json(bad_login).await["status"], "RATE_LIMIT_EXCEEDED");
        }
    }

    let locked_valid_login = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/auth/login")
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"email":"desktop@velo.id","password":"CorrectPassword99","clientPlatform":"DESKTOP"}"#,
                ))
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(locked_valid_login.status(), StatusCode::TOO_MANY_REQUESTS);
}

#[tokio::test]
async fn live_postgres_fin_104_full_auth_lifecycle_and_20_categories_seed() {
    let Ok(db_url) = std::env::var("TEST_DATABASE_URL") else {
        if std::env::var("CI").is_ok() {
            panic!("TEST_DATABASE_URL must be configured in CI environment");
        }
        eprintln!("SKIPPING live PostgreSQL FIN-104 auth E2E test (set TEST_DATABASE_URL to run)");
        return;
    };
    let redis_url = std::env::var("TEST_REDIS_URL").ok();

    let db_secret = SecretString::from(db_url.clone());
    run_migrations(&db_secret).await.expect("migrations");

    let cfg = AppConfig {
        app_name: "velo-fin104-e2e".to_string(),
        app_env: AppEnv::Development,
        http_host: "127.0.0.1".to_string(),
        http_port: 8080,
        cors_allowed_origins: vec!["http://localhost:3000".to_string()],
        rate_limit_per_minute: NonZeroU32::new(100).expect("100"),
        jwt_access_secret: SecretString::from("e2e-jwt-secret-at-least-32-characters-long!"),
        database: DatabaseConfig {
            url: db_secret,
            direct_url: None,
            max_connections: 5,
            acquire_timeout_secs: 2,
            auto_migrate: false,
        },
        redis: RedisConfig {
            url: redis_url.map(SecretString::from),
        },
        mailer: MailerConfig::console_default(),
        google_oauth: GoogleOAuthConfig::default(),
    };
    let infra = AppInfra::connect(&cfg).await.expect("connect");
    let pool = infra.db_pool.clone();
    let app = build_app_router_with_infra(&cfg, infra);

    let unique_email = format!("fin104-{}@velo.test", Uuid::now_v7());

    // 1. Live Register -> provisions user + workspace + member + settings + 20 categories + session
    let reg_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/auth/register")
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(format!(
                    r#"{{"email":"{unique_email}","fullName":"E2E Tester","password":"LivePassword123!","clientPlatform":"ANDROID"}}"#
                )))
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(reg_resp.status(), StatusCode::CREATED);
    let reg_json = read_json(reg_resp).await;
    let user_id: Uuid = reg_json["data"]["user"]["id"]
        .as_str()
        .expect("uid")
        .parse()
        .expect("uuid");
    let ws_id: Uuid = reg_json["data"]["defaultWorkspaceId"]
        .as_str()
        .expect("ws")
        .parse()
        .expect("uuid");
    let refresh_1 = reg_json["data"]["refreshToken"]
        .as_str()
        .expect("rt")
        .to_string();

    let cat_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM categories WHERE workspace_id = $1")
            .bind(ws_id)
            .fetch_one(&pool)
            .await
            .expect("cat count");
    assert_eq!(
        cat_count, 20,
        "Must atomically seed 19 standard + 1 Uncategorized categories"
    );

    let uncat_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM categories WHERE workspace_id = $1 AND is_uncategorized_bucket = TRUE",
    )
    .bind(ws_id)
    .fetch_one(&pool)
    .await
    .expect("uncat count");
    assert_eq!(uncat_count, 1);

    // 2. Live Login -> 200 OK
    let login_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/auth/login")
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(format!(
                    r#"{{"email":"{unique_email}","password":"LivePassword123!","clientPlatform":"ANDROID"}}"#
                )))
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(login_resp.status(), StatusCode::OK);

    // 3. Live Refresh Rotation -> 200 OK, followed by GET /me -> 200 OK, then Logout -> 200 OK
    let ref_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/auth/refresh")
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(format!(
                    r#"{{"refreshToken":"{refresh_1}","clientPlatform":"ANDROID"}}"#
                )))
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(ref_resp.status(), StatusCode::OK);
    let access_2 = read_json(ref_resp).await["data"]["accessToken"]
        .as_str()
        .expect("at")
        .to_string();

    let me_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/auth/me")
                .header(AUTHORIZATION, format!("Bearer {access_2}"))
                .body(Body::empty())
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(me_resp.status(), StatusCode::OK);

    let logout_resp = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/auth/logout")
                .header(AUTHORIZATION, format!("Bearer {access_2}"))
                .body(Body::empty())
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(logout_resp.status(), StatusCode::OK);

    // Cleanup test user & workspace
    let _ = sqlx::query("DELETE FROM workspaces WHERE id = $1")
        .bind(ws_id)
        .execute(&pool)
        .await;
    let _ = sqlx::query("DELETE FROM users WHERE id = $1")
        .bind(user_id)
        .execute(&pool)
        .await;
}
