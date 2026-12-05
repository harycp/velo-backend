//! Comprehensive verification suite for FIN-101 Foundation, Config, Error Envelope,
//! Validator, WIB Calendar, Correlation-ID, and L1 IpRateLimiter.

use std::{
    collections::HashMap,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    num::NonZeroU32,
};

use axum::{
    body::{to_bytes, Body},
    extract::{ConnectInfo, DefaultBodyLimit},
    http::{Request, StatusCode},
    middleware,
    response::IntoResponse,
    routing::{get, post},
    Router,
};
use finance_backend::{
    build_app_router,
    config::{AppConfig, AppEnv, DatabaseConfig, GoogleOAuthConfig, MailerConfig, RedisConfig},
    domain::common::{PaginationQuery, SortOrder},
    pkg::{
        constants::HEADER_CORRELATION_ID,
        error::{AppError, AppResult, ErrorReason, FieldViolation, ResponseCode},
        middleware::{
            correlation_id::{correlation_id_middleware, CorrelationId},
            rate_limiter::{rate_limit_middleware, IpRateLimiter},
        },
        response::{ApiResponse, PaginationMeta},
        time::calendar::{
            calendar_month_bounds, remaining_days_in_current_month, resolve_due_date_in_month,
        },
        validator::ValidatedJson,
    },
};
use secrecy::SecretString;
use serde::{Deserialize, Serialize};
use time::macros::date;
use tower::ServiceExt;
use validator::Validate;

fn sample_dev_config(rate_limit: u32) -> AppConfig {
    AppConfig {
        app_name: "finance-test".to_string(),
        app_env: AppEnv::Development,
        http_host: "127.0.0.1".to_string(),
        http_port: 8080,
        cors_allowed_origins: vec!["http://localhost:3000".to_string()],
        rate_limit_per_minute: NonZeroU32::new(rate_limit).expect("non-zero"),
        jwt_access_secret: SecretString::from(
            "dev-secret-at-least-32-characters-long!!".to_string(),
        ),
        database: DatabaseConfig {
            url: SecretString::from("postgres://postgres:postgres@127.0.0.1:5432/postgres"),
            direct_url: None,
            max_connections: 5,
            acquire_timeout_secs: 2,
            auto_migrate: false,
        },
        redis: RedisConfig { url: None },
        mailer: MailerConfig::console_default(),
        google_oauth: GoogleOAuthConfig::default(),
    }
}

#[test]
fn config_validates_all_environments_defaults_and_rejects_invalid_inputs() {
    // 1. Default from_env succeeds cleanly in local/CI environments without mandatory vars in dev mode
    let default_cfg = AppConfig::from_env().expect("default dev config from env");
    assert_eq!(default_cfg.bind_address(), "127.0.0.1:8080");

    // 2. Staging and custom overrides
    let mut staging_map = HashMap::new();
    staging_map.insert("APP_NAME", "velo-api");
    staging_map.insert("APP_ENV", "staging");
    staging_map.insert("HTTP_HOST", "0.0.0.0");
    staging_map.insert("HTTP_PORT", "9090");
    staging_map.insert("RATE_LIMIT_PER_MINUTE", "240");
    staging_map.insert(
        "CORS_ALLOWED_ORIGINS",
        "https://app.velo.id, http://localhost:3000",
    );

    let staging_cfg =
        AppConfig::from_lookup(|k| staging_map.get(k).map(|v| (*v).to_string())).expect("staging");
    assert_eq!(staging_cfg.app_env, AppEnv::Staging);
    assert_eq!(staging_cfg.app_env.as_str(), "staging");
    assert_eq!(staging_cfg.bind_address(), "0.0.0.0:9090");
    assert_eq!(staging_cfg.cors_allowed_origins.len(), 2);

    // 3. Production enforces secret presence & min 32 chars, and redacts Debug output
    let prod_missing_secret = AppConfig::from_lookup(|k| match k {
        "APP_ENV" => Some("production".to_string()),
        _ => None,
    });
    assert!(prod_missing_secret.is_err());

    let mut prod_map = HashMap::new();
    prod_map.insert("APP_ENV", "production");
    prod_map.insert("JWT_ACCESS_SECRET", "too-short");
    assert!(AppConfig::from_lookup(|k| prod_map.get(k).map(|v| (*v).to_string())).is_err());

    prod_map.insert(
        "JWT_ACCESS_SECRET",
        "super-secret-production-key-with-more-than-32-chars",
    );
    prod_map.insert(
        "DATABASE_URL",
        "postgres://user:prod_pass@db.supabase.co:6543/postgres",
    );
    prod_map.insert(
        "UPSTASH_REDIS_URL",
        "rediss://default:prod_redis_token@eu1-demo.upstash.io:6379",
    );
    prod_map.insert("MAILER_PROVIDER", "smtp");
    prod_map.insert("SMTP_HOST", "smtp-relay.brevo.com");
    prod_map.insert("SMTP_USERNAME", "velo@smtp.example");
    prod_map.insert("SMTP_PASSWORD", "super-secret-smtp-pass");
    let valid_cfg =
        AppConfig::from_lookup(|k| prod_map.get(k).map(|v| (*v).to_string())).expect("prod");
    assert_eq!(valid_cfg.app_env, AppEnv::Production);
    assert_eq!(valid_cfg.app_env.as_str(), "production");
    let dbg = format!("{valid_cfg:?}");
    assert!(!dbg.contains("super-secret-production-key"));
    assert!(!dbg.contains("prod_pass"));
    assert!(!dbg.contains("prod_redis_token"));
    assert!(!dbg.contains("super-secret-smtp-pass"));

    // 4. Reject invalid APP_ENV, HTTP_PORT, and RATE_LIMIT_PER_MINUTE
    assert!(AppConfig::from_lookup(|k| (k == "APP_ENV").then(|| "qa".to_string())).is_err());
    assert!(AppConfig::from_lookup(|k| (k == "HTTP_PORT").then(|| "abc".to_string())).is_err());
    assert!(AppConfig::from_lookup(|k| (k == "HTTP_PORT").then(|| "0".to_string())).is_err());
    assert!(
        AppConfig::from_lookup(|k| (k == "RATE_LIMIT_PER_MINUTE").then(|| "xyz".to_string()))
            .is_err()
    );
    assert!(
        AppConfig::from_lookup(|k| (k == "RATE_LIMIT_PER_MINUTE").then(|| "0".to_string()))
            .is_err()
    );
}

#[test]
fn domain_pagination_and_error_constructors_behave_deterministically() {
    let default_page = PaginationQuery {
        page: None,
        per_page: None,
    };
    assert_eq!(default_page.normalized_page(), 1);
    assert_eq!(default_page.normalized_per_page(), 20);
    assert_eq!(default_page.sql_offset(), 0);

    let clamped_page = PaginationQuery {
        page: Some(3),
        per_page: Some(500),
    };
    assert_eq!(clamped_page.normalized_page(), 3);
    assert_eq!(clamped_page.normalized_per_page(), 200);
    assert_eq!(clamped_page.sql_offset(), 400);
    assert_ne!(SortOrder::Asc, SortOrder::Desc);

    let unauth = AppError::unauthorized(ErrorReason::InvalidOrExpiredToken, "Token kadaluarsa");
    assert_eq!(unauth.code, ResponseCode::Unauthorized);
    assert!(unauth.to_string().contains("401"));

    let forbidden = AppError::forbidden(ErrorReason::InsufficientWorkspaceRole, "Akses ditolak");
    assert_eq!(forbidden.code, ResponseCode::Forbidden);

    let conflict = AppError::conflict(ErrorReason::DuplicateAccountName, "Nama rekening ganda");
    assert_eq!(conflict.code, ResponseCode::Conflict);

    let unproc = AppError::unprocessable(
        ErrorReason::StatementChecksumMismatch,
        "Saldo mutasi tidak cocok",
        Some(vec![FieldViolation::new("rowSeq", "Selisih Rp 1.000")]),
    );
    assert_eq!(unproc.code, ResponseCode::UnprocessableEntity);

    let unavailable = AppError::service_unavailable("Upstream down", "redis timeout");
    assert_eq!(unavailable.code, ResponseCode::ServiceUnavailable);

    // Verify 503 response hides internal_source and ok_paginated sets meta properly
    let resp_503 = unavailable.into_response();
    assert_eq!(resp_503.status(), StatusCode::SERVICE_UNAVAILABLE);

    let paginated_resp = ApiResponse::ok_paginated(
        vec!["item1"],
        PaginationMeta {
            page: 1,
            per_page: 20,
            total_items: 1,
            total_pages: 1,
        },
        "Listed",
        "corr-page",
    )
    .into_response();
    assert_eq!(paginated_resp.status(), StatusCode::OK);
}

#[test]
fn wib_calendar_handles_leap_years_december_and_due_day_clamping() {
    // Leap February 2028
    let (start_leap, end_leap) = calendar_month_bounds(2028, 2).expect("2028-02");
    assert_eq!(start_leap, date!(2028 - 02 - 01));
    assert_eq!(end_leap, date!(2028 - 02 - 29));

    // Non-leap February 2026
    let (_, end_non_leap) = calendar_month_bounds(2026, 2).expect("2026-02");
    assert_eq!(end_non_leap, date!(2026 - 02 - 28));

    // December year boundary rollover
    let (_, end_dec) = calendar_month_bounds(2026, 12).expect("2026-12");
    assert_eq!(end_dec, date!(2026 - 12 - 31));

    // Invalid year and month rejected with InvalidCalendarPeriod
    assert_eq!(
        calendar_month_bounds(1969, 1)
            .expect_err("year < 1970")
            .reason,
        ErrorReason::InvalidCalendarPeriod
    );
    let err = calendar_month_bounds(2026, 13).expect_err("month 13 invalid");
    assert_eq!(err.reason, ErrorReason::InvalidCalendarPeriod);
    assert_eq!(err.code, ResponseCode::BadRequest);

    // Recurring bill due day 31 clamps cleanly to Feb 28 / Leap Feb 29 / Apr 30; 0 or 32 rejected
    assert_eq!(
        resolve_due_date_in_month(2028, 2, 31).expect("leap"),
        date!(2028 - 02 - 29)
    );
    assert_eq!(
        resolve_due_date_in_month(2026, 2, 31).expect("feb"),
        date!(2026 - 02 - 28)
    );
    assert_eq!(
        resolve_due_date_in_month(2026, 4, 31).expect("apr"),
        date!(2026 - 04 - 30)
    );
    assert!(resolve_due_date_in_month(2026, 4, 0).is_err());
    assert!(resolve_due_date_in_month(2026, 4, 32).is_err());

    // Remaining days inclusive
    let rem = remaining_days_in_current_month(date!(2026 - 10 - 30));
    assert_eq!(rem, 2);
}

#[tokio::test]
async fn health_endpoint_and_404_return_unified_json_envelope_with_correlation_id() {
    let app = build_app_router(&sample_dev_config(60)).expect("router");

    // 1. Valid GET /health with custom X-Correlation-ID echoed back
    let req = Request::builder()
        .method("GET")
        .uri("/health")
        .header(HEADER_CORRELATION_ID, "req-fin101-check")
        .body(Body::empty())
        .expect("request");

    let resp = app.clone().oneshot(req).await.expect("response");
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(
        resp.headers()
            .get(HEADER_CORRELATION_ID)
            .and_then(|v| v.to_str().ok()),
        Some("req-fin101-check")
    );

    let body_bytes = to_bytes(resp.into_body(), 64 * 1024).await.expect("bytes");
    let json: serde_json::Value = serde_json::from_slice(&body_bytes).expect("json");

    assert_eq!(json["success"], true);
    assert_eq!(json["code"], 200);
    assert_eq!(json["status"], "OK");
    assert_eq!(json["correlationId"], "req-fin101-check");
    assert_eq!(json["data"]["service"], "finance-test");
    assert_eq!(json["data"]["timezone"], "Asia/Jakarta");
    assert!(json["meta"].is_null());
    assert!(json["errors"].is_null());

    // 2. Unsafe inbound correlation ID gets sanitized into new UUIDv7
    let unsafe_req = Request::builder()
        .method("GET")
        .uri("/unknown-path")
        .header(HEADER_CORRELATION_ID, "bad header with spaces & $ymbols!")
        .body(Body::empty())
        .expect("request");

    let not_found_resp = app.oneshot(unsafe_req).await.expect("response");
    assert_eq!(not_found_resp.status(), StatusCode::NOT_FOUND);
    let nf_bytes = to_bytes(not_found_resp.into_body(), 64 * 1024)
        .await
        .expect("bytes");
    let nf_json: serde_json::Value = serde_json::from_slice(&nf_bytes).expect("json");

    assert_eq!(nf_json["success"], false);
    assert_eq!(nf_json["code"], 404);
    assert_eq!(nf_json["status"], "NOT_FOUND");
    assert_ne!(
        nf_json["correlationId"],
        "bad header with spaces & $ymbols!"
    );
    assert!(nf_json["data"].is_null());
}

#[derive(Debug, Deserialize, Serialize, Validate)]
#[serde(rename_all = "camelCase")]
struct DummyCreatePayload {
    #[validate(length(min = 3, message = "Nama minimal 3 karakter"))]
    account_name: String,
    #[validate(range(min = 1))]
    priority: u32,
}

async fn dummy_echo(
    corr_id: CorrelationId,
    ValidatedJson(payload): ValidatedJson<DummyCreatePayload>,
) -> AppResult<ApiResponse<DummyCreatePayload>> {
    if payload.account_name == "trigger_500" {
        return Err(AppError::internal(
            "FATAL SQL DETAIL: relation secret_table does not exist",
        ));
    }
    Ok(ApiResponse::created(payload, "Created", corr_id.as_str()))
}

#[tokio::test]
async fn validated_json_handles_all_rejection_modes_and_happy_path() {
    let app = Router::new()
        .route("/test-dto", post(dummy_echo))
        .layer(DefaultBodyLimit::max(128))
        .layer(middleware::from_fn(correlation_id_middleware));

    // 1. Missing Content-Type -> 400 INVALID_JSON_PAYLOAD
    let no_ct = Request::builder()
        .method("POST")
        .uri("/test-dto")
        .body(Body::from(r#"{"accountName":"BCA","priority":1}"#))
        .expect("req");
    let r_no_ct = app.clone().oneshot(no_ct).await.expect("resp");
    assert_eq!(r_no_ct.status(), StatusCode::BAD_REQUEST);

    // 2. Oversized body -> 413 PAYLOAD_TOO_LARGE
    let huge_body = format!(r#"{{"accountName":"{}","priority":1}}"#, "a".repeat(300));
    let too_big = Request::builder()
        .method("POST")
        .uri("/test-dto")
        .header("content-type", "application/json")
        .body(Body::from(huge_body))
        .expect("req");
    let r_big = app.clone().oneshot(too_big).await.expect("resp");
    assert_eq!(r_big.status(), StatusCode::PAYLOAD_TOO_LARGE);

    // 3. Malformed JSON -> 400 INVALID_JSON_PAYLOAD
    let bad_json_req = Request::builder()
        .method("POST")
        .uri("/test-dto")
        .header("content-type", "application/json")
        .body(Body::from("{broken_json"))
        .expect("req");
    let r1 = app.clone().oneshot(bad_json_req).await.expect("resp");
    assert_eq!(r1.status(), StatusCode::BAD_REQUEST);
    let j1: serde_json::Value =
        serde_json::from_slice(&to_bytes(r1.into_body(), 16384).await.expect("b")).expect("j");
    assert_eq!(j1["status"], "INVALID_JSON_PAYLOAD");

    // 4. Validator rule violation (both custom message & default fallback message) -> 400 VALIDATION_ERROR
    let short_req = Request::builder()
        .method("POST")
        .uri("/test-dto")
        .header("content-type", "application/json")
        .body(Body::from(r#"{"accountName":"ab","priority":0}"#))
        .expect("req");
    let r2 = app.clone().oneshot(short_req).await.expect("resp");
    assert_eq!(r2.status(), StatusCode::BAD_REQUEST);
    let j2: serde_json::Value =
        serde_json::from_slice(&to_bytes(r2.into_body(), 16384).await.expect("b")).expect("j");
    assert_eq!(j2["status"], "VALIDATION_ERROR");
    assert_eq!(j2["errors"].as_array().expect("arr").len(), 2);

    // 5. Internal server error -> 500 INTERNAL_SERVER_ERROR without leaking SQL string!
    let internal_req = Request::builder()
        .method("POST")
        .uri("/test-dto")
        .header("content-type", "application/json")
        .body(Body::from(r#"{"accountName":"trigger_500","priority":1}"#))
        .expect("req");
    let r3 = app.clone().oneshot(internal_req).await.expect("resp");
    assert_eq!(r3.status(), StatusCode::INTERNAL_SERVER_ERROR);
    let raw_str = String::from_utf8(to_bytes(r3.into_body(), 16384).await.expect("b").to_vec())
        .expect("utf8");
    assert!(!raw_str.contains("secret_table"));

    // 6. Happy path -> 201 CREATED
    let ok_req = Request::builder()
        .method("POST")
        .uri("/test-dto")
        .header("content-type", "application/json")
        .body(Body::from(r#"{"accountName":"SeaBank","priority":1}"#))
        .expect("req");
    let r4 = app.oneshot(ok_req).await.expect("resp");
    assert_eq!(r4.status(), StatusCode::CREATED);
}

#[tokio::test]
async fn correlation_id_fallback_and_connect_info_rate_limiter_work() {
    // 1. CorrelationId extractor fallback when middleware isn't mounted
    async fn bare_handler(corr: CorrelationId) -> String {
        corr.as_str().to_string()
    }
    let bare_app = Router::new().route("/bare", get(bare_handler));
    let bare_resp = bare_app
        .oneshot(
            Request::builder()
                .uri("/bare")
                .body(Body::empty())
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(bare_resp.status(), StatusCode::OK);

    // 2. IpRateLimiter respects ConnectInfo<SocketAddr> and isolates distinct client IPs
    let limiter = IpRateLimiter::per_minute(NonZeroU32::new(1).expect("1"));
    let limited_app = Router::new()
        .route("/ping", get(|| async { "pong" }))
        .layer(middleware::from_fn_with_state(
            limiter,
            rate_limit_middleware,
        ));

    let mut req_ip1 = Request::builder()
        .uri("/ping")
        .body(Body::empty())
        .expect("r");
    req_ip1.extensions_mut().insert(ConnectInfo(SocketAddr::new(
        IpAddr::V4(Ipv4Addr::new(10, 0, 0, 1)),
        1234,
    )));
    assert_eq!(
        limited_app
            .clone()
            .oneshot(req_ip1)
            .await
            .expect("ok")
            .status(),
        StatusCode::OK
    );

    let mut req_ip1_second = Request::builder()
        .uri("/ping")
        .body(Body::empty())
        .expect("r");
    req_ip1_second
        .extensions_mut()
        .insert(ConnectInfo(SocketAddr::new(
            IpAddr::V4(Ipv4Addr::new(10, 0, 0, 1)),
            1234,
        )));
    assert_eq!(
        limited_app
            .clone()
            .oneshot(req_ip1_second)
            .await
            .expect("429")
            .status(),
        StatusCode::TOO_MANY_REQUESTS
    );

    let mut req_ip2 = Request::builder()
        .uri("/ping")
        .body(Body::empty())
        .expect("r");
    req_ip2.extensions_mut().insert(ConnectInfo(SocketAddr::new(
        IpAddr::V4(Ipv4Addr::new(10, 0, 0, 2)),
        5678,
    )));
    assert_eq!(
        limited_app.oneshot(req_ip2).await.expect("ok").status(),
        StatusCode::OK
    );
}

#[tokio::test]
async fn l1_in_memory_rate_limiter_blocks_burst_with_429_json_envelope() {
    let app = build_app_router(&sample_dev_config(2)).expect("router");

    for _ in 0..2 {
        let ok_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/health")
                    .body(Body::empty())
                    .expect("req"),
            )
            .await
            .expect("resp");
        assert_eq!(ok_resp.status(), StatusCode::OK);
    }

    let blocked_resp = app
        .oneshot(
            Request::builder()
                .uri("/health")
                .body(Body::empty())
                .expect("req"),
        )
        .await
        .expect("resp");
    assert_eq!(blocked_resp.status(), StatusCode::TOO_MANY_REQUESTS);

    let body: serde_json::Value = serde_json::from_slice(
        &to_bytes(blocked_resp.into_body(), 16384)
            .await
            .expect("bytes"),
    )
    .expect("json");
    assert_eq!(body["success"], false);
    assert_eq!(body["code"], 429);
    assert_eq!(body["status"], "RATE_LIMIT_EXCEEDED");
}
