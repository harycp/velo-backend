//! Unified JSON response envelope enforced across Web, Desktop, and Android clients.

use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use serde::Serialize;

use crate::pkg::{
    error::{AppError, FieldViolation, ResponseCode, SuccessReason},
    middleware::correlation_id::current_correlation_id,
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PaginationMeta {
    pub page: u32,
    pub per_page: u32,
    pub total_items: u64,
    pub total_pages: u32,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ApiResponse<T: Serialize> {
    pub success: bool,
    pub code: u16,
    pub status: serde_json::Value,
    pub message: String,
    pub correlation_id: String,
    pub data: Option<T>,
    pub meta: Option<PaginationMeta>,
    pub errors: Option<Vec<FieldViolation>>,
}

impl<T: Serialize> ApiResponse<T> {
    fn success_envelope(
        code: ResponseCode,
        reason: SuccessReason,
        data: T,
        meta: Option<PaginationMeta>,
        message: impl Into<String>,
        correlation_id: impl Into<String>,
    ) -> Self {
        Self {
            success: true,
            code: code.as_u16(),
            status: serde_json::Value::String(reason.as_str().to_string()),
            message: message.into(),
            correlation_id: correlation_id.into(),
            data: Some(data),
            meta,
            errors: None,
        }
    }

    #[must_use]
    pub fn ok(data: T, message: impl Into<String>, correlation_id: impl Into<String>) -> Self {
        Self::success_envelope(
            ResponseCode::Ok,
            SuccessReason::Ok,
            data,
            None,
            message,
            correlation_id,
        )
    }

    #[must_use]
    pub fn ok_paginated(
        data: T,
        meta: PaginationMeta,
        message: impl Into<String>,
        correlation_id: impl Into<String>,
    ) -> Self {
        Self::success_envelope(
            ResponseCode::Ok,
            SuccessReason::Ok,
            data,
            Some(meta),
            message,
            correlation_id,
        )
    }

    #[must_use]
    pub fn created(data: T, message: impl Into<String>, correlation_id: impl Into<String>) -> Self {
        Self::success_envelope(
            ResponseCode::Created,
            SuccessReason::Created,
            data,
            None,
            message,
            correlation_id,
        )
    }
}

impl<T: Serialize> IntoResponse for ApiResponse<T> {
    fn into_response(self) -> Response {
        let http_status =
            StatusCode::from_u16(self.code).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
        (http_status, Json(self)).into_response()
    }
}

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        let correlation_id = current_correlation_id();
        let code_u16 = self.code.as_u16();
        let http_status =
            StatusCode::from_u16(code_u16).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);

        if let Some(ref src) = self.internal_source {
            if http_status.is_server_error() {
                tracing::error!(
                    correlation_id = %correlation_id,
                    status = ?self.reason,
                    internal_error = %src,
                    "Unhandled server error converted to safe client envelope"
                );
            } else {
                tracing::warn!(
                    correlation_id = %correlation_id,
                    status = ?self.reason,
                    internal_error = %src,
                    "Client error carried internal diagnostic context"
                );
            }
        }

        let status_val = serde_json::to_value(self.reason)
            .unwrap_or_else(|_| serde_json::Value::String("INTERNAL_SERVER_ERROR".to_string()));

        let body = ApiResponse::<()> {
            success: false,
            code: code_u16,
            status: status_val,
            message: self.message,
            correlation_id,
            data: None,
            meta: None,
            errors: self.details,
        };

        (http_status, Json(body)).into_response()
    }
}
