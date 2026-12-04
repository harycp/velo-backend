//! Structured application error payload (`AppError`) returned across Usecase and Repository layers.
//! Internal infrastructure causes (`internal_source`) are logged server-side and never serialized to clients.

use std::fmt;

use serde::Serialize;

use crate::pkg::error::{code::ResponseCode, reason::ErrorReason};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FieldViolation {
    pub field: String,
    pub message: String,
}

impl FieldViolation {
    #[must_use]
    pub fn new(field: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            field: field.into(),
            message: message.into(),
        }
    }
}

#[derive(Debug)]
pub struct AppError {
    pub code: ResponseCode,
    pub reason: ErrorReason,
    pub message: String,
    pub details: Option<Vec<FieldViolation>>,
    pub(crate) internal_source: Option<String>,
}

pub type AppResult<T> = Result<T, AppError>;

impl fmt::Display for AppError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "[{:?} {}] {}",
            self.reason,
            self.code.as_u16(),
            self.message
        )
    }
}

impl std::error::Error for AppError {}

impl AppError {
    fn of(code: ResponseCode, reason: ErrorReason, message: impl Into<String>) -> Self {
        Self {
            code,
            reason,
            message: message.into(),
            details: None,
            internal_source: None,
        }
    }

    #[must_use]
    pub fn bad_request(reason: ErrorReason, message: impl Into<String>) -> Self {
        Self::of(ResponseCode::BadRequest, reason, message)
    }

    #[must_use]
    pub fn validation(details: Vec<FieldViolation>) -> Self {
        let mut err = Self::of(
            ResponseCode::BadRequest,
            ErrorReason::ValidationError,
            "Data input tidak valid, periksa kembali kolom yang ditandai",
        );
        err.details = Some(details);
        err
    }

    #[must_use]
    pub fn unauthorized(reason: ErrorReason, message: impl Into<String>) -> Self {
        Self::of(ResponseCode::Unauthorized, reason, message)
    }

    #[must_use]
    pub fn forbidden(reason: ErrorReason, message: impl Into<String>) -> Self {
        Self::of(ResponseCode::Forbidden, reason, message)
    }

    #[must_use]
    pub fn not_found(reason: ErrorReason, message: impl Into<String>) -> Self {
        Self::of(ResponseCode::NotFound, reason, message)
    }

    #[must_use]
    pub fn conflict(reason: ErrorReason, message: impl Into<String>) -> Self {
        Self::of(ResponseCode::Conflict, reason, message)
    }

    #[must_use]
    pub fn payload_too_large(message: impl Into<String>) -> Self {
        Self::of(
            ResponseCode::PayloadTooLarge,
            ErrorReason::PayloadTooLarge,
            message,
        )
    }

    #[must_use]
    pub fn unprocessable(
        reason: ErrorReason,
        message: impl Into<String>,
        details: Option<Vec<FieldViolation>>,
    ) -> Self {
        let mut err = Self::of(ResponseCode::UnprocessableEntity, reason, message);
        err.details = details;
        err
    }

    #[must_use]
    pub fn rate_limited(message: impl Into<String>) -> Self {
        Self::of(
            ResponseCode::TooManyRequests,
            ErrorReason::RateLimitExceeded,
            message,
        )
    }

    #[must_use]
    pub fn service_unavailable(message: impl Into<String>, source_err: impl fmt::Display) -> Self {
        let mut err = Self::of(
            ResponseCode::ServiceUnavailable,
            ErrorReason::ServiceUnavailable,
            message,
        );
        err.internal_source = Some(source_err.to_string());
        err
    }

    #[must_use]
    pub fn internal(source_err: impl fmt::Display) -> Self {
        let mut err = Self::of(
            ResponseCode::InternalServerError,
            ErrorReason::InternalServerError,
            "Terjadi kendala pada sistem internal, silakan coba beberapa saat lagi",
        );
        err.internal_source = Some(source_err.to_string());
        err
    }
}
