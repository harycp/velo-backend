//! Thin HTTP transport adapter for system health & readiness probes.

use axum::{extract::State, routing::get, Router};

use crate::{
    domain::system::{SystemHealthReport, SystemReadinessReport},
    modules::system::usecase::SystemUsecase,
    pkg::{
        error::{AppError, AppResult, ErrorReason},
        middleware::correlation_id::CorrelationId,
        response::ApiResponse,
    },
};

pub fn routes(usecase: SystemUsecase) -> Router {
    Router::new()
        .route("/health", get(health_check))
        .route("/health/ready", get(readiness_check))
        .with_state(usecase)
}

async fn health_check(
    corr_id: CorrelationId,
    State(usecase): State<SystemUsecase>,
) -> AppResult<ApiResponse<SystemHealthReport>> {
    let report = usecase.get_health();
    Ok(ApiResponse::ok(
        report,
        "Layanan aktif dan berjalan normal",
        corr_id.as_str(),
    ))
}

async fn readiness_check(
    corr_id: CorrelationId,
    State(usecase): State<SystemUsecase>,
) -> AppResult<ApiResponse<SystemReadinessReport>> {
    let report = usecase.get_readiness().await?;
    Ok(ApiResponse::ok(
        report,
        "Seluruh dependensi siap melayani permintaan",
        corr_id.as_str(),
    ))
}

pub async fn fallback_not_found() -> AppError {
    AppError::not_found(
        ErrorReason::NotFound,
        "Endpoint HTTP yang diminta tidak ditemukan",
    )
}
