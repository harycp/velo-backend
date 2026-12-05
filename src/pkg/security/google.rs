//! Google OAuth2 ID Token verification adapter.
//! Validates audience (`aud`), verified email flag, and expiration against Google's tokeninfo endpoint.

use std::{future::Future, time::Duration};

use reqwest::Client;
use serde::Deserialize;
use time::OffsetDateTime;

use crate::{
    domain::auth::GoogleUserClaims,
    pkg::{
        constants::{EXTERNAL_HTTP_TIMEOUT_SECS, GOOGLE_TOKENINFO_URL},
        error::{AppError, AppResult, ErrorReason},
    },
};

pub trait GoogleTokenVerifier: Send + Sync + Clone + 'static {
    fn verify_id_token(
        &self,
        id_token: &str,
    ) -> impl Future<Output = AppResult<GoogleUserClaims>> + Send;
}

#[derive(Debug, Deserialize)]
struct GoogleTokenInfoResponse {
    sub: Option<String>,
    aud: Option<String>,
    email: Option<String>,
    email_verified: Option<serde_json::Value>,
    name: Option<String>,
    exp: Option<String>,
}

#[derive(Clone)]
pub struct GoogleHttpVerifier {
    client: Client,
    tokeninfo_url: String,
    expected_client_id: Option<String>,
}

impl GoogleHttpVerifier {
    pub fn new(expected_client_id: Option<String>) -> AppResult<Self> {
        Self::with_endpoint(GOOGLE_TOKENINFO_URL.to_string(), expected_client_id)
    }

    pub fn with_endpoint(
        tokeninfo_url: String,
        expected_client_id: Option<String>,
    ) -> AppResult<Self> {
        let client = Client::builder()
            .timeout(Duration::from_secs(EXTERNAL_HTTP_TIMEOUT_SECS))
            .build()
            .map_err(|err| {
                AppError::internal(format!("Failed to build Google HTTP client: {err}"))
            })?;

        Ok(Self {
            client,
            tokeninfo_url,
            expected_client_id,
        })
    }
}

fn is_json_truthy(val: Option<&serde_json::Value>) -> bool {
    match val {
        Some(serde_json::Value::Bool(b)) => *b,
        Some(serde_json::Value::String(s)) => s.eq_ignore_ascii_case("true"),
        _ => false,
    }
}

impl GoogleTokenVerifier for GoogleHttpVerifier {
    async fn verify_id_token(&self, id_token: &str) -> AppResult<GoogleUserClaims> {
        let Some(ref expected_aud) = self.expected_client_id else {
            return Err(AppError::service_unavailable(
                "Login Google belum dikonfigurasi pada server ini",
                "GOOGLE_CLIENT_ID is not set",
            ));
        };

        let resp = self
            .client
            .get(&self.tokeninfo_url)
            .query(&[("id_token", id_token)])
            .send()
            .await
            .map_err(|err| {
                AppError::service_unavailable(
                    "Layanan verifikasi Google sedang tidak dapat dihubungi",
                    err,
                )
            })?;

        if !resp.status().is_success() {
            return Err(AppError::unauthorized(
                ErrorReason::InvalidOrExpiredToken,
                "Token Google tidak valid atau sudah kadaluarsa",
            ));
        }

        let payload: GoogleTokenInfoResponse = resp.json().await.map_err(|err| {
            AppError::service_unavailable("Respon verifikasi Google tidak valid", err)
        })?;

        if payload.aud.as_deref() != Some(expected_aud.as_str()) {
            return Err(AppError::unauthorized(
                ErrorReason::InvalidOrExpiredToken,
                "Token Google tidak ditujukan untuk aplikasi ini",
            ));
        }

        if let Some(exp_str) = payload.exp.as_deref() {
            let exp_unix = exp_str.parse::<i64>().unwrap_or(0);
            if exp_unix <= OffsetDateTime::now_utc().unix_timestamp() {
                return Err(AppError::unauthorized(
                    ErrorReason::InvalidOrExpiredToken,
                    "Token Google sudah kadaluarsa",
                ));
            }
        }

        if !is_json_truthy(payload.email_verified.as_ref()) {
            return Err(AppError::forbidden(
                ErrorReason::EmailNotVerified,
                "Email akun Google Anda belum terverifikasi",
            ));
        }

        let subject_id = payload
            .sub
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| {
                AppError::unauthorized(
                    ErrorReason::InvalidOrExpiredToken,
                    "Identitas subjek Google tidak ditemukan",
                )
            })?;
        let email = payload
            .email
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| {
                AppError::unauthorized(
                    ErrorReason::InvalidOrExpiredToken,
                    "Email akun Google tidak tersedia",
                )
            })?;

        let full_name = payload
            .name
            .map(|n| n.trim().to_string())
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| {
                email
                    .split('@')
                    .next()
                    .unwrap_or("Pengguna Velo")
                    .to_string()
            });

        Ok(GoogleUserClaims {
            subject_id,
            email,
            full_name,
            email_verified: true,
        })
    }
}
