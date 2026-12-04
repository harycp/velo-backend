//! Transport-level JSON parser & struct validator (`ValidatedJson<T>`).
//! Converts both malformed JSON syntax and declarative `validator` errors into our unified `AppError` envelope.

use axum::{
    extract::{rejection::JsonRejection, FromRequest, Request},
    Json,
};
use serde::de::DeserializeOwned;
use validator::Validate;

use crate::pkg::error::{AppError, ErrorReason, FieldViolation};

#[derive(Debug, Clone, Copy, Default)]
pub struct ValidatedJson<T>(pub T);

impl<S, T> FromRequest<S> for ValidatedJson<T>
where
    S: Send + Sync,
    T: DeserializeOwned + Validate,
{
    type Rejection = AppError;

    async fn from_request(req: Request, state: &S) -> Result<Self, Self::Rejection> {
        let Json(payload) = Json::<T>::from_request(req, state).await.map_err(|rej| {
            let msg = match rej {
                JsonRejection::BytesRejection(_) => {
                    "Ukuran payload melebihi batas maksimum yang diizinkan".to_string()
                }
                JsonRejection::MissingJsonContentType(_) => {
                    "Header Content-Type wajib berupa application/json".to_string()
                }
                _ => "Format body JSON tidak valid atau terdapat tipe data yang salah".to_string(),
            };
            if matches!(rej, JsonRejection::BytesRejection(_)) {
                AppError::payload_too_large(msg)
            } else {
                AppError::bad_request(ErrorReason::InvalidJsonPayload, msg)
            }
        })?;

        payload.validate().map_err(|validation_errs| {
            let mut violations = Vec::new();
            for (field, field_errs) in validation_errs.field_errors() {
                for err in field_errs {
                    let msg = err.message.as_ref().map_or_else(
                        || format!("Nilai kolom '{field}' tidak memenuhi aturan"),
                        ToString::to_string,
                    );
                    violations.push(FieldViolation::new(field.to_string(), msg));
                }
            }
            AppError::validation(violations)
        })?;

        Ok(Self(payload))
    }
}
