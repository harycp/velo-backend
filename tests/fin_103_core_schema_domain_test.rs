//! Verification suite for FIN-103:
//! - Pure domain entities, RBAC predicates, DTO validation, camelCase + Decimal + RFC3339 serialization
//! - Secret redaction on auth request/response Debug output
//! - Live PostgreSQL migration 0002 & 0003 idempotency, seed completeness, and DB constraint checks (in CI)

use finance_backend::{
    config::{AppConfig, AppEnv, DatabaseConfig, GoogleOAuthConfig, MailerConfig, RedisConfig},
    domain::{
        auth::{
            AuthTokenResponse, ClientPlatform, LoginRequest, RefreshTokenRequest, RegisterRequest,
            User, UserProfileResponse, UserSession,
        },
        common::{
            AuthenticatedUser, GlobalMerchantRule, Institution, InstitutionKind,
            MerchantMatchOperator, WorkspaceAuthCtx, WorkspaceRole,
        },
        workspace::{
            CreateWorkspaceRequest, UntrackedCashEwalletMode, UpdateWorkspaceSettingsRequest,
            Workspace, WorkspaceKind, WorkspaceMember, WorkspaceSettings, WorkspaceSummaryResponse,
        },
    },
    pkg::database::postgres::run_migrations,
    AppInfra,
};
use rust_decimal::Decimal;
use secrecy::SecretString;
use std::num::NonZeroU32;
use time::OffsetDateTime;
use uuid::Uuid;
use validator::Validate;

#[test]
fn common_domain_roles_institutions_and_merchant_operators() {
    assert_eq!(WorkspaceRole::Owner.as_str(), "OWNER");
    assert_eq!(WorkspaceRole::Editor.as_str(), "EDITOR");
    assert_eq!(WorkspaceRole::Viewer.as_str(), "VIEWER");
    assert_eq!(WorkspaceRole::parse("owner"), Some(WorkspaceRole::Owner));
    assert_eq!(WorkspaceRole::parse("EDITOR"), Some(WorkspaceRole::Editor));
    assert_eq!(
        WorkspaceRole::parse(" viewer "),
        Some(WorkspaceRole::Viewer)
    );
    assert_eq!(WorkspaceRole::parse("ADMIN"), None);

    assert!(WorkspaceRole::Owner.can_write());
    assert!(WorkspaceRole::Owner.can_manage_members());
    assert!(WorkspaceRole::Editor.can_write());
    assert!(!WorkspaceRole::Editor.can_manage_members());
    assert!(!WorkspaceRole::Viewer.can_write());
    assert!(!WorkspaceRole::Viewer.can_manage_members());

    assert_eq!(InstitutionKind::parse("BANK"), Some(InstitutionKind::Bank));
    assert_eq!(
        InstitutionKind::parse("digital_bank"),
        Some(InstitutionKind::DigitalBank)
    );
    assert_eq!(
        InstitutionKind::parse("EWALLET"),
        Some(InstitutionKind::Ewallet)
    );
    assert_eq!(InstitutionKind::parse("CASH"), Some(InstitutionKind::Cash));
    assert_eq!(
        InstitutionKind::parse("CREDIT_CARD_ISSUER"),
        Some(InstitutionKind::CreditCardIssuer)
    );
    assert_eq!(
        InstitutionKind::parse("INVESTMENT"),
        Some(InstitutionKind::Investment)
    );
    assert_eq!(InstitutionKind::parse("UNKNOWN"), None);

    assert!(MerchantMatchOperator::Exact.matches("XL", "XL"));
    assert!(!MerchantMatchOperator::Exact.matches("XL AXIATA", "XL"));
    assert!(MerchantMatchOperator::StartsWith.matches("REFUND - SHOPEE", "REFUND -"));
    assert!(MerchantMatchOperator::Contains.matches("QRIS IDM FIEV SPBU TAMAN", "IDM "));

    let auth_user = AuthenticatedUser {
        user_id: Uuid::now_v7(),
        session_id: Uuid::now_v7(),
        email: "hary@example.com".to_string(),
    };
    let ws_ctx = WorkspaceAuthCtx {
        user_id: auth_user.user_id,
        session_id: auth_user.session_id,
        workspace_id: Uuid::now_v7(),
        role: WorkspaceRole::Owner,
        base_currency: "IDR".to_string(),
        correlation_id: "corr-103".to_string(),
    };
    assert_eq!(ws_ctx.role, WorkspaceRole::Owner);

    let inst = Institution {
        code: "SEABANK".to_string(),
        name: "PT Bank Seabank Indonesia".to_string(),
        kind: InstitutionKind::DigitalBank,
        switching_bank_code: Some("535".to_string()),
        va_routing_rules: serde_json::json!({"aliases": ["SEABANK"]}),
        is_active: true,
    };
    let inst_json = serde_json::to_value(&inst).expect("serialize institution");
    assert_eq!(inst_json["kind"], "DIGITAL_BANK");
    assert_eq!(inst_json["switchingBankCode"], "535");

    let rule = GlobalMerchantRule {
        id: Uuid::now_v7(),
        priority: 10,
        match_operator: MerchantMatchOperator::Contains,
        pattern_upper: "SAVINGS INTEREST".to_string(),
        direction: "INCOMING".to_string(),
        canonical_merchant_name: "Bunga Tabungan Harian".to_string(),
        suggested_tx_type: "INCOME".to_string(),
        suggested_category_slug: "dividen_bunga".to_string(),
        is_micro_interest: true,
    };
    let rule_json = serde_json::to_value(&rule).expect("serialize rule");
    assert_eq!(rule_json["matchOperator"], "CONTAINS");
    assert_eq!(rule_json["isMicroInterest"], true);
}

#[test]
fn auth_domain_platform_redaction_and_dto_validation() {
    assert_eq!(ClientPlatform::Web.as_str(), "WEB");
    assert_eq!(ClientPlatform::Desktop.as_str(), "DESKTOP");
    assert_eq!(ClientPlatform::Android.as_str(), "ANDROID");
    assert_eq!(ClientPlatform::parse("web"), Some(ClientPlatform::Web));
    assert_eq!(
        ClientPlatform::parse("DESKTOP"),
        Some(ClientPlatform::Desktop)
    );
    assert_eq!(
        ClientPlatform::parse("android"),
        Some(ClientPlatform::Android)
    );
    assert_eq!(ClientPlatform::parse("ios_watch"), None);

    assert!(ClientPlatform::Web.uses_http_only_cookie());
    assert!(!ClientPlatform::Desktop.uses_http_only_cookie());
    assert!(!ClientPlatform::Android.uses_http_only_cookie());

    let register_req: RegisterRequest = serde_json::from_str(
        r#"{"email":"hary@example.com","fullName":"Hary Capri","password":"SuperSecretPassword123","clientPlatform":"WEB"}"#,
    )
    .expect("deserialize register");
    assert!(register_req.validate().is_ok());
    assert!(!format!("{register_req:?}").contains("SuperSecretPassword123"));

    let bad_register: RegisterRequest = serde_json::from_str(
        r#"{"email":"not-an-email","fullName":"A","password":"123","clientPlatform":"ANDROID"}"#,
    )
    .expect("deserialize bad register");
    assert!(bad_register.validate().is_err());

    let login_req: LoginRequest = serde_json::from_str(
        r#"{"email":"hary@example.com","password":"MyLoginSecret!","clientPlatform":"DESKTOP"}"#,
    )
    .expect("deserialize login");
    assert!(login_req.validate().is_ok());
    assert!(!format!("{login_req:?}").contains("MyLoginSecret!"));

    let refresh_req: RefreshTokenRequest = serde_json::from_str(
        r#"{"refreshToken":"opaque-raw-refresh-token","clientPlatform":"ANDROID"}"#,
    )
    .expect("deserialize refresh");
    assert!(!format!("{refresh_req:?}").contains("opaque-raw-refresh-token"));

    let now = OffsetDateTime::now_utc();
    let user = User {
        id: Uuid::now_v7(),
        email: "hary@example.com".to_string(),
        full_name: "Hary Capri".to_string(),
        avatar_public_id: None,
        email_verified_at: Some(now),
        is_active: true,
        created_at: now,
        updated_at: now,
    };
    let user_json = serde_json::to_value(&user).expect("serialize user");
    // Ensure timestamps serialize as ISO-8601 RFC3339 strings, not numeric tuple arrays
    assert!(user_json["createdAt"].is_string());
    assert!(user_json["emailVerifiedAt"].is_string());

    // Ensure omitting optional RFC3339 fields deserializes cleanly to None (`#[serde(default)]`)
    let mut user_without_verified = user_json.clone();
    user_without_verified
        .as_object_mut()
        .expect("object")
        .remove("emailVerifiedAt");
    let parsed_user: User =
        serde_json::from_value(user_without_verified).expect("deserialize missing emailVerifiedAt");
    assert!(parsed_user.email_verified_at.is_none());

    let session = UserSession {
        id: Uuid::now_v7(),
        user_id: user.id,
        client_platform: ClientPlatform::Web,
        user_agent: Some("Mozilla/5.0".to_string()),
        ip_address: Some("127.0.0.1".to_string()),
        expires_at: now,
        revoked_at: None,
        created_at: now,
    };
    let session_json = serde_json::to_value(&session).expect("serialize session");
    assert_eq!(session_json["clientPlatform"], "WEB");
    assert!(session_json["expiresAt"].is_string());

    let profile = UserProfileResponse::from(&user);
    assert!(profile.email_verified);

    let web_tokens = AuthTokenResponse {
        access_token: "jwt-access-secret-value".to_string(),
        access_token_expires_in_secs: 900,
        refresh_token: None,
        default_workspace_id: Uuid::now_v7(),
        user: profile,
    };
    assert!(!format!("{web_tokens:?}").contains("jwt-access-secret-value"));
    let web_json = serde_json::to_value(&web_tokens).expect("serialize auth token");
    assert!(
        web_json.get("refreshToken").is_none(),
        "Web AuthTokenResponse should omit refreshToken when delivered via HttpOnly cookie"
    );
}

#[test]
fn workspace_domain_settings_decimal_serialization_and_invariants() {
    assert_eq!(WorkspaceKind::Personal.as_str(), "PERSONAL");
    assert_eq!(WorkspaceKind::Business.as_str(), "BUSINESS");
    assert_eq!(WorkspaceKind::Household.as_str(), "HOUSEHOLD");
    assert_eq!(
        WorkspaceKind::parse("personal"),
        Some(WorkspaceKind::Personal)
    );
    assert_eq!(
        WorkspaceKind::parse("BUSINESS"),
        Some(WorkspaceKind::Business)
    );
    assert_eq!(
        WorkspaceKind::parse("household"),
        Some(WorkspaceKind::Household)
    );
    assert_eq!(WorkspaceKind::parse("OTHER"), None);

    assert_eq!(UntrackedCashEwalletMode::Expense.as_str(), "EXPENSE");
    assert_eq!(
        UntrackedCashEwalletMode::PromptWallet.as_str(),
        "PROMPT_WALLET"
    );
    assert_eq!(
        UntrackedCashEwalletMode::parse("expense"),
        Some(UntrackedCashEwalletMode::Expense)
    );
    assert_eq!(
        UntrackedCashEwalletMode::parse("PROMPT_WALLET"),
        Some(UntrackedCashEwalletMode::PromptWallet)
    );
    assert_eq!(UntrackedCashEwalletMode::parse("INVALID"), None);

    let ws_id = Uuid::now_v7();
    let defaults = WorkspaceSettings::defaults_for(ws_id);
    assert!(defaults.validate_invariants().is_ok());

    // Ratios must serialize as exact string decimals in camelCase JSON
    let settings_json = serde_json::to_value(&defaults).expect("serialize settings");
    assert_eq!(settings_json["targetSavingsRate"], "0.2000");
    assert_eq!(settings_json["maxDsrRatio"], "0.3000");
    assert_eq!(settings_json["budgetWarningThreshold"], "0.8000");
    assert_eq!(settings_json["maxNeedsRatio"], "0.5000");
    assert_eq!(settings_json["untrackedCashEwalletMode"], "EXPENSE");

    // Verify all invariant rejection paths
    let mut bad_savings = defaults.clone();
    bad_savings.target_savings_rate = Decimal::new(15000, 4); // 1.5000 > 1
    assert!(bad_savings.validate_invariants().is_err());

    let mut bad_budget = defaults.clone();
    bad_budget.budget_warning_threshold = Decimal::ZERO;
    assert!(bad_budget.validate_invariants().is_err());

    let mut bad_ef = defaults.clone();
    bad_ef.target_emergency_fund_months = 0;
    assert!(bad_ef.validate_invariants().is_err());

    let mut bad_window = defaults;
    bad_window.avg_expense_window_months = 13;
    assert!(bad_window.validate_invariants().is_err());

    let create_req: CreateWorkspaceRequest = serde_json::from_str(
        r#"{"name":"Keuangan Usaha","workspaceKind":"BUSINESS","baseCurrency":"IDR","timezone":"Asia/Jakarta"}"#,
    )
    .expect("deserialize create workspace");
    assert!(create_req.validate().is_ok());

    let update_req: UpdateWorkspaceSettingsRequest = serde_json::from_str(
        r#"{"untrackedCashEwalletMode":"PROMPT_WALLET","targetSavingsRate":"0.2500","targetEmergencyFundMonths":9}"#,
    )
    .expect("deserialize update settings");
    assert!(update_req.validate().is_ok());
    assert_eq!(update_req.target_savings_rate, Some(Decimal::new(2500, 4)));

    let now = OffsetDateTime::now_utc();
    let ws = Workspace {
        id: ws_id,
        name: "Keuangan Pribadi".to_string(),
        workspace_kind: WorkspaceKind::Personal,
        base_currency: "IDR".to_string(),
        timezone: "Asia/Jakarta".to_string(),
        created_by: Uuid::now_v7(),
        archived_at: None,
        created_at: now,
        updated_at: now,
    };
    let member = WorkspaceMember {
        workspace_id: ws.id,
        user_id: ws.created_by,
        email: "hary@example.com".to_string(),
        full_name: "Hary Capri".to_string(),
        role: WorkspaceRole::Owner,
        is_default: true,
        joined_at: now,
    };
    let summary = WorkspaceSummaryResponse {
        id: ws.id,
        name: ws.name.clone(),
        workspace_kind: ws.workspace_kind,
        base_currency: ws.base_currency.clone(),
        timezone: ws.timezone.clone(),
        role: member.role,
        is_default: member.is_default,
    };
    assert_eq!(
        serde_json::to_value(&summary).expect("summary")["workspaceKind"],
        "PERSONAL"
    );
}

#[tokio::test]
async fn live_postgres_fin_103_migrations_constraints_and_idempotent_seeds() {
    let Ok(db_url) = std::env::var("TEST_DATABASE_URL") else {
        if std::env::var("CI").is_ok() {
            panic!("TEST_DATABASE_URL must be configured in CI environment");
        }
        eprintln!("SKIPPING live PostgreSQL FIN-103 schema test (set TEST_DATABASE_URL to run)");
        return;
    };

    let db_secret = SecretString::from(db_url.clone());
    // 1. Run migrations TWICE to prove 100% idempotency on DDL & seed inserts
    run_migrations(&db_secret).await.expect("migrations run #1");
    run_migrations(&db_secret).await.expect("migrations run #2");

    let cfg = AppConfig {
        app_name: "velo-fin103-test".to_string(),
        app_env: AppEnv::Development,
        http_host: "127.0.0.1".to_string(),
        http_port: 8080,
        cors_allowed_origins: vec!["http://localhost:3000".to_string()],
        rate_limit_per_minute: NonZeroU32::new(100).expect("100"),
        jwt_access_secret: SecretString::from("dev-secret-at-least-32-characters-long!!"),
        database: DatabaseConfig {
            url: db_secret,
            direct_url: None,
            max_connections: 5,
            acquire_timeout_secs: 2,
            auto_migrate: false,
        },
        redis: RedisConfig { url: None },
        mailer: MailerConfig::console_default(),
        google_oauth: GoogleOAuthConfig::default(),
    };
    let infra = AppInfra::connect(&cfg).await.expect("connect");

    // 2. Verify key seeded Indonesian institutions & switching/VA routing metadata
    let seabank_code: Option<String> =
        sqlx::query_scalar("SELECT switching_bank_code FROM institutions WHERE code = 'SEABANK'")
            .fetch_one(&infra.db_pool)
            .await
            .expect("SEABANK seeded");
    assert_eq!(seabank_code.as_deref(), Some("535"));

    let shopeepay_va: serde_json::Value = sqlx::query_scalar(
        "SELECT va_routing_rules->'BCA_VA_PREFIX' FROM institutions WHERE code = 'SHOPEEPAY'",
    )
    .fetch_one(&infra.db_pool)
    .await
    .expect("SHOPEEPAY seeded");
    assert_eq!(shopeepay_va, serde_json::json!(["12208"]));

    let merchant_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM global_merchant_dictionary WHERE pattern_upper IN ('SAVINGS INTEREST', 'PAKUAN NUSANTARA', 'KCI C ACCESS', 'RFNDVA', 'BIAYA ADM')",
    )
    .fetch_one(&infra.db_pool)
    .await
    .expect("merchant seed count");
    assert_eq!(merchant_count, 5);

    // 3. Verify case-insensitive unique email, single default workspace, and ratio CHECK constraints
    let u1 = Uuid::now_v7();
    let u2 = Uuid::now_v7();
    let ws1 = Uuid::now_v7();
    let ws2 = Uuid::now_v7();
    let base_email = format!("fin103-{}@example.test", u1);

    sqlx::query("INSERT INTO users (id, email, full_name) VALUES ($1, $2, 'User One')")
        .bind(u1)
        .bind(&base_email)
        .execute(&infra.db_pool)
        .await
        .expect("insert u1");

    let dup_email_err =
        sqlx::query("INSERT INTO users (id, email, full_name) VALUES ($1, $2, 'User Dup')")
            .bind(u2)
            .bind(base_email.to_uppercase())
            .execute(&infra.db_pool)
            .await;
    assert!(
        dup_email_err.is_err(),
        "Case-insensitive unique email constraint must reject duplicate email"
    );

    sqlx::query("INSERT INTO workspaces (id, name, created_by) VALUES ($1, 'Personal', $2)")
        .bind(ws1)
        .bind(u1)
        .execute(&infra.db_pool)
        .await
        .expect("insert ws1");
    sqlx::query("INSERT INTO workspaces (id, name, created_by) VALUES ($1, 'Side Hustle', $2)")
        .bind(ws2)
        .bind(u1)
        .execute(&infra.db_pool)
        .await
        .expect("insert ws2");

    sqlx::query(
        "INSERT INTO workspace_members (workspace_id, user_id, role, is_default) VALUES ($1, $2, 'OWNER', TRUE)",
    )
    .bind(ws1)
    .bind(u1)
    .execute(&infra.db_pool)
    .await
    .expect("default member ws1");

    let second_default_err = sqlx::query(
        "INSERT INTO workspace_members (workspace_id, user_id, role, is_default) VALUES ($1, $2, 'OWNER', TRUE)",
    )
    .bind(ws2)
    .bind(u1)
    .execute(&infra.db_pool)
    .await;
    assert!(
        second_default_err.is_err(),
        "Partial unique index must allow at most 1 default workspace per user"
    );

    let bad_ratio_err = sqlx::query(
        "INSERT INTO workspace_settings (workspace_id, target_savings_rate) VALUES ($1, 1.5000)",
    )
    .bind(ws1)
    .execute(&infra.db_pool)
    .await;
    assert!(
        bad_ratio_err.is_err(),
        "CHECK constraint must reject target_savings_rate > 1"
    );

    // Cleanup test fixtures cleanly
    let _ = sqlx::query("DELETE FROM workspaces WHERE id IN ($1, $2)")
        .bind(ws1)
        .bind(ws2)
        .execute(&infra.db_pool)
        .await;
    let _ = sqlx::query("DELETE FROM users WHERE id = $1")
        .bind(u1)
        .execute(&infra.db_pool)
        .await;
}
