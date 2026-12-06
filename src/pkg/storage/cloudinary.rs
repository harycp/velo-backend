//! Cloudinary $0 Free-Tier Signed Direct Upload, Callback SHA-256 Verification,
//! Authenticated Private Delivery URLs (15-min TTL), and Asset Destroy Client (`FIN-503`).
//! Strictly zero unsafe code and zero new cryptographic dependencies (uses `sha2` + `hex`).

use std::{collections::BTreeMap, future::Future, time::Duration};

use secrecy::{ExposeSecret, SecretString};
use sha2::{Digest, Sha256};
use time::OffsetDateTime;

use crate::{
    config::CloudinaryConfig,
    domain::attachment::{AllowedImageFormat, UploadSignatureResponse},
    pkg::{
        constants::{
            ATTACHMENT_SIGNED_URL_TTL_SECS, CLOUDINARY_API_BASE_URL, CLOUDINARY_DELIVERY_BASE_URL,
            EXTERNAL_HTTP_TIMEOUT_SECS, MAX_ATTACHMENT_IMAGE_BYTES,
        },
        error::{AppError, AppResult},
    },
};

const ALLOWED_FORMATS_CSV: &str = "jpg,jpeg,png,webp";

/// Storage abstraction so attachment usecases remain 100% unit-testable without live Cloudinary credentials.
pub trait AttachmentStorage: Send + Sync + Clone + 'static {
    fn sign_direct_upload(
        &self,
        folder: &str,
        public_id: &str,
        now: OffsetDateTime,
    ) -> AppResult<UploadSignatureResponse>;

    fn verify_callback_signature(
        &self,
        public_id: &str,
        cloudinary_version: &str,
        provided_signature: &str,
    ) -> AppResult<bool>;

    fn generate_signed_delivery_url(
        &self,
        public_id: &str,
        cloudinary_version: &str,
        format: AllowedImageFormat,
        now: OffsetDateTime,
    ) -> AppResult<(String, OffsetDateTime)>;

    fn destroy_asset(&self, public_id: &str) -> impl Future<Output = AppResult<()>> + Send;
}

#[derive(Clone)]
struct CloudinaryCredentials {
    cloud_name: String,
    api_key: String,
    api_secret: SecretString,
}

#[derive(Clone)]
pub struct CloudinaryClient {
    creds: Option<CloudinaryCredentials>,
    api_base_url: String,
    delivery_base_url: String,
    http: reqwest::Client,
}

impl CloudinaryClient {
    /// Builds a client from validated `CloudinaryConfig` (or disabled if credentials are omitted).
    pub fn from_config(cfg: &CloudinaryConfig) -> AppResult<Self> {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(EXTERNAL_HTTP_TIMEOUT_SECS))
            .user_agent("velo-finance-backend/0.1")
            .build()
            .map_err(|err| {
                AppError::internal(format!("Failed to build Cloudinary HTTP client: {err}"))
            })?;

        let creds = match (&cfg.cloud_name, &cfg.api_key, &cfg.api_secret) {
            (Some(cn), Some(ak), Some(sec)) => Some(CloudinaryCredentials {
                cloud_name: cn.clone(),
                api_key: ak.clone(),
                api_secret: sec.clone(),
            }),
            _ => None,
        };

        Ok(Self {
            creds,
            api_base_url: CLOUDINARY_API_BASE_URL.to_string(),
            delivery_base_url: CLOUDINARY_DELIVERY_BASE_URL.to_string(),
            http,
        })
    }

    /// Reads optional `CLOUDINARY_*` env vars cleanly (returns disabled client if absent/invalid in tests).
    #[must_use]
    pub fn from_env_or_disabled() -> Self {
        let cfg = CloudinaryConfig::from_env().unwrap_or_default();
        Self::from_config(&cfg).unwrap_or_else(|_| Self::disabled())
    }

    #[must_use]
    pub fn disabled() -> Self {
        Self {
            creds: None,
            api_base_url: CLOUDINARY_API_BASE_URL.to_string(),
            delivery_base_url: CLOUDINARY_DELIVERY_BASE_URL.to_string(),
            http: reqwest::Client::new(),
        }
    }

    /// Constructor with custom endpoints for deterministic local HTTP mock tests.
    pub fn with_endpoints(
        cloud_name: impl Into<String>,
        api_key: impl Into<String>,
        api_secret: SecretString,
        api_base_url: impl Into<String>,
        delivery_base_url: impl Into<String>,
    ) -> AppResult<Self> {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(EXTERNAL_HTTP_TIMEOUT_SECS))
            .build()
            .map_err(|err| AppError::internal(format!("Cloudinary HTTP init failed: {err}")))?;
        Ok(Self {
            creds: Some(CloudinaryCredentials {
                cloud_name: cloud_name.into(),
                api_key: api_key.into(),
                api_secret,
            }),
            api_base_url: api_base_url.into().trim_end_matches('/').to_string(),
            delivery_base_url: delivery_base_url.into().trim_end_matches('/').to_string(),
            http,
        })
    }

    fn require_creds(&self) -> AppResult<&CloudinaryCredentials> {
        self.creds.as_ref().ok_or_else(|| {
            AppError::service_unavailable(
                "Layanan penyimpanan lampiran Cloudinary belum dikonfigurasi pada server ini",
                "Cloudinary credentials are not configured",
            )
        })
    }
}

/// Computes canonical Cloudinary SHA-256 hex signature over alphabetically sorted `key=value` params.
#[must_use]
pub fn compute_cloudinary_sha256_signature(
    params: &BTreeMap<&str, String>,
    api_secret: &SecretString,
) -> String {
    let mut payload = params
        .iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join("&");
    payload.push_str(api_secret.expose_secret());
    let digest = Sha256::digest(payload.as_bytes());
    hex::encode(digest)
}

/// Constant-time ASCII byte comparison preventing signature timing side-channels.
#[must_use]
pub fn constant_time_eq_hex(a: &str, b: &str) -> bool {
    let a_bytes = a.trim().as_bytes();
    let b_bytes = b.trim().as_bytes();
    if a_bytes.len() != b_bytes.len() {
        return false;
    }
    let mut diff: u8 = 0;
    for (&x, &y) in a_bytes.iter().zip(b_bytes.iter()) {
        diff |= x.to_ascii_lowercase() ^ y.to_ascii_lowercase();
    }
    diff == 0
}

/// Pure safe URL-safe Base64 encoder (RFC 4648 §5, no padding) for Cloudinary `s--<8chars>--` URL tokens.
#[must_use]
fn encode_base64url_prefix_8(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::with_capacity(8);
    // First 6 bytes produce exactly 8 Base64URL characters (48 bits = 8 * 6 bits).
    let mut idx = 0;
    while idx + 2 < bytes.len() && out.len() < 8 {
        let b0 = usize::from(bytes[idx]);
        let b1 = usize::from(bytes[idx + 1]);
        let b2 = usize::from(bytes[idx + 2]);
        let triple = (b0 << 16) | (b1 << 8) | b2;

        out.push(char::from(ALPHABET[(triple >> 18) & 0x3F]));
        out.push(char::from(ALPHABET[(triple >> 12) & 0x3F]));
        out.push(char::from(ALPHABET[(triple >> 6) & 0x3F]));
        out.push(char::from(ALPHABET[triple & 0x3F]));
        idx += 3;
    }
    out
}

impl AttachmentStorage for CloudinaryClient {
    fn sign_direct_upload(
        &self,
        folder: &str,
        public_id: &str,
        now: OffsetDateTime,
    ) -> AppResult<UploadSignatureResponse> {
        let creds = self.require_creds()?;
        let timestamp = now.unix_timestamp();

        let mut params = BTreeMap::new();
        params.insert("allowed_formats", ALLOWED_FORMATS_CSV.to_string());
        params.insert("folder", folder.to_string());
        params.insert("public_id", public_id.to_string());
        params.insert("timestamp", timestamp.to_string());
        params.insert("type", "authenticated".to_string());

        let signature = compute_cloudinary_sha256_signature(&params, &creds.api_secret);

        Ok(UploadSignatureResponse {
            upload_url: format!("{}/{}/image/upload", self.api_base_url, creds.cloud_name),
            cloud_name: creds.cloud_name.clone(),
            api_key: creds.api_key.clone(),
            timestamp,
            folder: folder.to_string(),
            public_id: public_id.to_string(),
            resource_type: "image".to_string(),
            delivery_type: "authenticated".to_string(),
            allowed_formats: ALLOWED_FORMATS_CSV.to_string(),
            max_bytes: MAX_ATTACHMENT_IMAGE_BYTES,
            signature,
            signature_algorithm: "sha256".to_string(),
        })
    }

    fn verify_callback_signature(
        &self,
        public_id: &str,
        cloudinary_version: &str,
        provided_signature: &str,
    ) -> AppResult<bool> {
        let creds = self.require_creds()?;
        let mut params = BTreeMap::new();
        params.insert("public_id", public_id.to_string());
        params.insert("version", cloudinary_version.to_string());

        let expected = compute_cloudinary_sha256_signature(&params, &creds.api_secret);
        Ok(constant_time_eq_hex(&expected, provided_signature))
    }

    fn generate_signed_delivery_url(
        &self,
        public_id: &str,
        cloudinary_version: &str,
        format: AllowedImageFormat,
        now: OffsetDateTime,
    ) -> AppResult<(String, OffsetDateTime)> {
        let creds = self.require_creds()?;
        let expires_at = now + time::Duration::seconds(ATTACHMENT_SIGNED_URL_TTL_SECS);
        let exp_unix = expires_at.unix_timestamp();

        // Standard Cloudinary `s--<8-char-base64url(sha256)>--` authenticated delivery signature
        // plus explicit 15-minute expiry token so URLs expire predictably.
        let to_sign = format!(
            "{public_id}.{}{}",
            format.as_str(),
            creds.api_secret.expose_secret()
        );
        let digest = Sha256::digest(to_sign.as_bytes());
        let sig_token = encode_base64url_prefix_8(&digest);

        let url = format!(
            "{}/{}/image/authenticated/s--{sig_token}--/v{cloudinary_version}/{public_id}.{}?exp={exp_unix}",
            self.delivery_base_url,
            creds.cloud_name,
            format.as_str()
        );

        Ok((url, expires_at))
    }

    async fn destroy_asset(&self, public_id: &str) -> AppResult<()> {
        let creds = self.require_creds()?;
        let timestamp = OffsetDateTime::now_utc().unix_timestamp();

        let mut params = BTreeMap::new();
        params.insert("public_id", public_id.to_string());
        params.insert("timestamp", timestamp.to_string());
        params.insert("type", "authenticated".to_string());
        let signature = compute_cloudinary_sha256_signature(&params, &creds.api_secret);

        let url = format!("{}/{}/image/destroy", self.api_base_url, creds.cloud_name);
        let form = [
            ("public_id", public_id.to_string()),
            ("timestamp", timestamp.to_string()),
            ("type", "authenticated".to_string()),
            ("api_key", creds.api_key.clone()),
            ("signature", signature),
            ("signature_algorithm", "sha256".to_string()),
        ];

        let resp = self
            .http
            .post(&url)
            .form(&form)
            .send()
            .await
            .map_err(|err| {
                AppError::internal(format!("Cloudinary destroy request failed: {err}"))
            })?;

        if !resp.status().is_success() {
            return Err(AppError::service_unavailable(
                "Layanan Cloudinary menolak penghapusan aset untuk sementara",
                format!(
                    "Cloudinary destroy returned HTTP {}",
                    resp.status().as_u16()
                ),
            ));
        }

        Ok(())
    }
}
