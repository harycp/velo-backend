//! Comprehensive verification suite for FIN-101 Foundation, Config, Error Envelope,
//! Validator, WIB Calendar, Correlation-ID, and L1 IpRateLimiter.

use std::{collections::HashMap, num::NonZeroU32};

use axum::{
    body::{to_bytes, Body},
    http::{Request, StatusCode},
    routing::post,
    Router,
};
use chrono::NaiveDate;
use finance_backend::{
    build_app_router,
    config::{AppConfig, AppEnv},
    pkg::{
        constants::HEADER_CORRELATION_ID,
        error::{AppError, AppResult, ErrorReason, ResponseCode},
        middleware::correlation_id::correlation_id_middleware,
        response::ApiResponse,
        time::calendar::{
            calendar_month_bounds, remaining_days_in_current_month, resolve_due_date_in_month,
        },
        validator::ValidatedJson,
    },
};
use secrecy::SecretString;
use serde::{Deserialize, Serialize};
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
    }
}

#[test]
fn config_validates_production_secrets_and_redacts_debug_output() {
    let mut env_map = HashMap::new();
    env_map.insert("APP_ENV", "production");
    env_map.insert("JWT_ACCESS_SECRET", "too-short");

    let short_secret_res = AppConfig::from_lookup(|k| env_map.get(k).map(|v| (*v).to_string()));
    assert!(
        short_secret_res.is_err(),
        "Production must reject secrets shorter than 32 chars"
    );

    env_map.insert(
        "JWT_ACCESS_SECRET",
        "super-secret-production-key-with-more-than-32-chars",
    );
    let valid_cfg = AppConfig::from_lookup(|k| env_map.get(k).map(|v| (*v).to_string()))
        .expect("valid production config");
    assert_eq!(valid_cfg.app_env, AppEnv::Production);

    let debug_printed = format!("{valid_cfg:?}");
    assert!(
        !debug_printed.contains("super-secret-production-key"),
        "SecretString must never expose raw secret in Debug logs"
    );
}

#[test]
fn config_rejects_invalid_port_and_zero_rate_limit() {
    let bad_port = AppConfig::from_lookup(|k| match k {
        "HTTP_PORT" => Some("0".to_string()),
        _ => None,
    });
    assert!(bad_port.is_err());

    let bad_rate = AppConfig::from_lookup(|k| match k {
        "RATE_LIMIT_PER_MINUTE" => Some("0".to_string()),
        _ => None,
    });
    assert!(bad_rate.is_err());
}

#[test]
fn wib_calendar_handles_leap_years_december_and_due_day_clamping() {
    // Leap February 2028
    let (start_leap, end_leap) = calendar_month_bounds(2028, 2).expect("2028-02");
    assert_eq!(
        start_leap,
        NaiveDate::from_ymd_opt(2028, 2, 1).expect("date")
    );
    assert_eq!(
        end_leap,
        NaiveDate::from_ymd_opt(2028, 2, 29).expect("date")
    );

    // Non-leap February 2026
    let (_, end_non_leap) = calendar_month_bounds(2026, 2).expect("2026-02");
    assert_eq!(
        end_non_leap,
        NaiveDate::from_ymd_opt(2026, 2, 28).expect("date")
    );

    // December year boundary rollover
    let (_, end_dec) = calendar_month_bounds(2026, 12).expect("2026-12");
    assert_eq!(
        end_dec,
        NaiveDate::from_ymd_opt(2026, 12, 31).expect("date")
    );

    // Invalid month rejected with InvalidCalendarPeriod
    let err = calendar_month_bounds(2026, 13).expect_err("month 13 invalid");
    assert_eq!(err.reason, ErrorReason::InvalidCalendarPeriod);
    assert_eq!(err.code, ResponseCode::BadRequest);

    // Recurring bill due day 31 clamps cleanly to Feb 28 / Apr 30
    let feb_due = resolve_due_date_in_month(2026, 2, 31).expect("feb clamp");
    assert_eq!(feb_due, NaiveDate::from_ymd_opt(2026, 2, 28).expect("date"));
    let apr_due = resolve_due_date_in_month(2026, 4, 31).expect("apr clamp");
    assert_eq!(apr_due, NaiveDate::from_ymd_opt(2026, 4, 30).expect("date"));

    // Remaining days inclusive
    let rem = remaining_days_in_current_month(NaiveDate::from_ymd_opt(2026, 10, 30).expect("date"))
        .expect("remaining");
    assert_eq!(rem, 2); // Oct 30 and Oct 31
}

#[tokio::test]
async fn health_endpoint_and_404_return_unified_json_envelope_with_correlation_id() {
    let app = build_app_router(&sample_dev_config(60));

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

    // 2. Unsafe inbound correlation ID (spaces / special chars) gets sanitized into new UUIDv7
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
}

async fn dummy_echo(
    ValidatedJson(payload): ValidatedJson<DummyCreatePayload>,
) -> AppResult<ApiResponse<DummyCreatePayload>> {
    if payload.account_name == "trigger_500" {
        return Err(AppError::internal(
            "FATAL SQL DETAIL: relation secret_table does not exist",
        ));
    }
    Ok(ApiResponse::created(payload, "Created", "corr-dummy"))
}

#[tokio::test]
async fn validated_json_and_internal_errors_preserve_contract_and_hide_secrets() {
    let app = Router::new()
        .route("/test-dto", post(dummy_echo))
        .layer(axum::middleware::from_fn(correlation_id_middleware));

    // 1. Malformed JSON -> 400 INVALID_JSON_PAYLOAD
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

    // 2. Validator rule violation -> 400 VALIDATION_ERROR with field details
    let short_req = Request::builder()
        .method("POST")
        .uri("/test-dto")
        .header("content-type", "application/json")
        .body(Body::from(r#"{"accountName":"ab"}"#))
        .expect("req");
    let r2 = app.clone().oneshot(short_req).await.expect("resp");
    assert_eq!(r2.status(), StatusCode::BAD_REQUEST);
    let j2: serde_json::Value =
        serde_json::from_slice(&to_bytes(r2.into_body(), 16384).await.expect("b")).expect("j");
    assert_eq!(j2["status"], "VALIDATION_ERROR");
    assert_eq!(j2["errors"][0]["field"], "account_name");

    // 3. Internal server error -> 500 INTERNAL_SERVER_ERROR without leaking SQL string!
    let internal_req = Request::builder()
        .method("POST")
        .uri("/test-dto")
        .header("content-type", "application/json")
        .body(Body::from(r#"{"accountName":"trigger_500"}"#))
        .expect("req");
    let r3 = app.oneshot(internal_req).await.expect("resp");
    assert_eq!(r3.status(), StatusCode::INTERNAL_SERVER_ERROR);
    let raw_str = String::from_utf8(to_bytes(r3.into_body(), 16384).await.expect("b").to_vec())
        .expect("utf8");
    assert!(
        !raw_str.contains("secret_table"),
        "Internal infrastructure error details must NEVER leak to client JSON!"
    );
}

#[tokio::test]
async fn l1_in_memory_rate_limiter_blocks_burst_with_429_json_envelope() {
    let app = build_app_router(&sample_dev_config(2));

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
