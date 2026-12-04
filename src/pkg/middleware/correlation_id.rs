//! Distributed tracing & correlation ID perimeter middleware.
//! Guarantees every inbound request and outbound response carries a safe `X-Correlation-ID`.

use axum::{
    extract::{FromRequestParts, Request},
    http::{header::HeaderName, request::Parts, HeaderValue},
    middleware::Next,
    response::Response,
};
use uuid::Uuid;

use crate::pkg::{
    constants::{HEADER_CORRELATION_ID, MAX_CORRELATION_ID_LEN},
    error::AppError,
};

tokio::task_local! {
    static TASK_CORRELATION_ID: String;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CorrelationId(pub String);

impl CorrelationId {
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Returns the active request's correlation ID, or generates a fallback UUIDv7 outside HTTP scope.
#[must_use]
pub fn current_correlation_id() -> String {
    TASK_CORRELATION_ID
        .try_with(Clone::clone)
        .unwrap_or_else(|_| Uuid::now_v7().to_string())
}

fn sanitize_or_generate_correlation_id(raw: Option<&str>) -> String {
    if let Some(candidate) = raw.map(str::trim) {
        let is_valid_len = !candidate.is_empty() && candidate.len() <= MAX_CORRELATION_ID_LEN;
        let is_safe_ascii = candidate
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '-' || ch == '_');
        if is_valid_len && is_safe_ascii {
            return candidate.to_string();
        }
    }
    Uuid::now_v7().to_string()
}

pub async fn correlation_id_middleware(mut req: Request, next: Next) -> Response {
    let inbound_raw = req
        .headers()
        .get(HEADER_CORRELATION_ID)
        .and_then(|v| v.to_str().ok());
    let correlation_id = sanitize_or_generate_correlation_id(inbound_raw);

    req.extensions_mut()
        .insert(CorrelationId(correlation_id.clone()));

    let span = tracing::info_span!(
        "http_request",
        correlation_id = %correlation_id,
        method = %req.method(),
        uri = %req.uri().path(),
    );

    let mut response = TASK_CORRELATION_ID
        .scope(correlation_id.clone(), async move {
            let _guard = span.enter();
            next.run(req).await
        })
        .await;

    if let Ok(header_val) = HeaderValue::from_str(&correlation_id) {
        let header_name = HeaderName::from_static(HEADER_CORRELATION_ID);
        response.headers_mut().insert(header_name, header_val);
    }

    response
}

impl<S> FromRequestParts<S> for CorrelationId
where
    S: Send + Sync,
{
    type Rejection = AppError;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        if let Some(existing) = parts.extensions.get::<Self>() {
            return Ok(existing.clone());
        }
        Ok(Self(current_correlation_id()))
    }
}
