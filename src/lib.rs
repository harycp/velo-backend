#![forbid(unsafe_code)]
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::todo,
    clippy::float_arithmetic
)]

pub mod config;
pub mod domain;
pub mod modules;
pub mod pkg;

use axum::{
    extract::DefaultBodyLimit,
    http::{HeaderValue, Method},
    middleware,
    response::IntoResponse,
    Router,
};
use tower_http::{catch_panic::CatchPanicLayer, cors::CorsLayer};

use crate::{
    config::AppConfig,
    modules::system::{
        handler::http::{fallback_not_found, routes as system_routes},
        usecase::SystemUsecase,
    },
    pkg::{
        constants::{
            HEADER_CORRELATION_ID, HEADER_IDEMPOTENCY_KEY, HEADER_WORKSPACE_ID, MAX_JSON_BODY_BYTES,
        },
        error::AppError,
        middleware::{
            correlation_id::correlation_id_middleware,
            rate_limiter::{rate_limit_middleware, IpRateLimiter},
        },
    },
};

/// Constructs the complete Axum HTTP application router with all perimeter middlewares attached.
pub fn build_app_router(cfg: &AppConfig) -> Router {
    let system_usecase = SystemUsecase::new(cfg.app_name.clone(), cfg.app_env.as_str());
    let rate_limiter = IpRateLimiter::per_minute(cfg.rate_limit_per_minute);

    let allowed_origins = cfg
        .cors_allowed_origins
        .iter()
        .filter_map(|origin| HeaderValue::from_str(origin).ok())
        .collect::<Vec<_>>();

    let cors_layer = CorsLayer::new()
        .allow_origin(allowed_origins)
        .allow_methods([
            Method::GET,
            Method::POST,
            Method::PUT,
            Method::PATCH,
            Method::DELETE,
            Method::OPTIONS,
        ])
        .allow_headers([
            axum::http::header::AUTHORIZATION,
            axum::http::header::CONTENT_TYPE,
            axum::http::header::ACCEPT,
            axum::http::HeaderName::from_static(HEADER_CORRELATION_ID),
            axum::http::HeaderName::from_static(HEADER_WORKSPACE_ID),
            axum::http::HeaderName::from_static(HEADER_IDEMPOTENCY_KEY),
        ])
        .expose_headers([axum::http::HeaderName::from_static(HEADER_CORRELATION_ID)])
        .allow_credentials(true);

    let panic_layer = CatchPanicLayer::custom(|_| {
        AppError::internal("Caught unexpected panic inside HTTP worker").into_response()
    });

    Router::new()
        .merge(system_routes(system_usecase))
        .fallback(fallback_not_found)
        .layer(DefaultBodyLimit::max(MAX_JSON_BODY_BYTES))
        .layer(middleware::from_fn_with_state(
            rate_limiter,
            rate_limit_middleware,
        ))
        .layer(cors_layer)
        .layer(panic_layer)
        .layer(middleware::from_fn(correlation_id_middleware))
}
