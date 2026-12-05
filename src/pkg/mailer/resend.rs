//! Resend HTTP API Mailer adapter ($0 Free Tier: 3,000 emails/month).

use std::time::Duration;

use reqwest::Client;
use secrecy::{ExposeSecret, SecretString};
use serde::Serialize;

use crate::pkg::{
    constants::{EXTERNAL_HTTP_TIMEOUT_SECS, RESEND_EMAILS_URL},
    error::{AppError, AppResult},
    mailer::EmailMessage,
};

const MAIL_DELIVERY_ERR: &str = "Gagal mengirim email verifikasi, silakan coba beberapa saat lagi";

#[derive(Serialize)]
struct ResendPayload<'a> {
    from: &'a str,
    to: [&'a str; 1],
    subject: &'a str,
    text: &'a str,
}

#[derive(Clone)]
pub struct ResendMailer {
    client: Client,
    endpoint_url: String,
    from_address: String,
    api_key: SecretString,
}

impl ResendMailer {
    pub fn new(from_address: String, api_key: SecretString) -> AppResult<Self> {
        Self::with_endpoint(RESEND_EMAILS_URL.to_string(), from_address, api_key)
    }

    pub fn with_endpoint(
        endpoint_url: String,
        from_address: String,
        api_key: SecretString,
    ) -> AppResult<Self> {
        let client = Client::builder()
            .timeout(Duration::from_secs(EXTERNAL_HTTP_TIMEOUT_SECS))
            .build()
            .map_err(|err| AppError::internal(format!("Failed to build HTTP client: {err}")))?;

        Ok(Self {
            client,
            endpoint_url,
            from_address,
            api_key,
        })
    }

    pub async fn send(&self, msg: &EmailMessage) -> AppResult<()> {
        let payload = ResendPayload {
            from: &self.from_address,
            to: [&msg.to],
            subject: &msg.subject,
            text: &msg.text_body,
        };

        let resp = self
            .client
            .post(&self.endpoint_url)
            .bearer_auth(self.api_key.expose_secret())
            .json(&payload)
            .send()
            .await
            .map_err(|err| AppError::service_unavailable(MAIL_DELIVERY_ERR, err))?;

        if !resp.status().is_success() {
            let status = resp.status();
            let err_body = resp.text().await.unwrap_or_default();
            return Err(AppError::service_unavailable(
                MAIL_DELIVERY_ERR,
                format!("Resend API returned HTTP {status}: {err_body}"),
            ));
        }

        Ok(())
    }
}
