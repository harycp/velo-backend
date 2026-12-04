//! Strongly-typed startup configuration with secret redaction (`SecretString`).
//! Fails fast at process boot if any invariant or production secret rule is violated.

use std::{env, num::NonZeroU32};

use secrecy::{ExposeSecret, SecretString};

use crate::pkg::{
    constants::{
        DEFAULT_APP_NAME, DEFAULT_HTTP_HOST, DEFAULT_HTTP_PORT, DEFAULT_RATE_LIMIT_PER_MINUTE,
        MIN_PRODUCTION_SECRET_LEN,
    },
    error::{AppError, AppResult, ErrorReason},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppEnv {
    Development,
    Staging,
    Production,
}

impl AppEnv {
    pub fn parse(raw: &str) -> AppResult<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "dev" | "development" | "local" => Ok(Self::Development),
            "staging" => Ok(Self::Staging),
            "prod" | "production" => Ok(Self::Production),
            other => Err(AppError::bad_request(
                ErrorReason::ValidationError,
                format!("Nilai APP_ENV '{other}' tidak dikenali (gunakan development|staging|production)"),
            )),
        }
    }

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Development => "development",
            Self::Staging => "staging",
            Self::Production => "production",
        }
    }

    #[must_use]
    pub const fn is_production(self) -> bool {
        matches!(self, Self::Production)
    }
}

#[derive(Debug, Clone)]
pub struct AppConfig {
    pub app_name: String,
    pub app_env: AppEnv,
    pub http_host: String,
    pub http_port: u16,
    pub cors_allowed_origins: Vec<String>,
    pub rate_limit_per_minute: NonZeroU32,
    pub jwt_access_secret: SecretString,
}

impl AppConfig {
    pub fn from_env() -> AppResult<Self> {
        let _ = dotenvy::dotenv();
        Self::from_lookup(|key| env::var(key).ok())
    }

    pub fn from_lookup<F>(mut get_var: F) -> AppResult<Self>
    where
        F: FnMut(&str) -> Option<String>,
    {
        let app_name = get_var("APP_NAME")
            .filter(|v| !v.trim().is_empty())
            .unwrap_or_else(|| DEFAULT_APP_NAME.to_string());

        let app_env = match get_var("APP_ENV") {
            Some(raw) => AppEnv::parse(&raw)?,
            None => AppEnv::Development,
        };

        let http_host = get_var("HTTP_HOST")
            .filter(|v| !v.trim().is_empty())
            .unwrap_or_else(|| DEFAULT_HTTP_HOST.to_string());

        let http_port = match get_var("HTTP_PORT") {
            Some(raw) => raw.trim().parse::<u16>().map_err(|_| {
                AppError::bad_request(
                    ErrorReason::ValidationError,
                    format!("HTTP_PORT '{raw}' harus berupa angka port 1..=65535"),
                )
            })?,
            None => DEFAULT_HTTP_PORT,
        };
        if http_port == 0 {
            return Err(AppError::bad_request(
                ErrorReason::ValidationError,
                "HTTP_PORT tidak boleh bernilai 0",
            ));
        }

        let rate_raw = match get_var("RATE_LIMIT_PER_MINUTE") {
            Some(raw) => raw.trim().parse::<u32>().map_err(|_| {
                AppError::bad_request(
                    ErrorReason::ValidationError,
                    "RATE_LIMIT_PER_MINUTE harus berupa bilangan bulat positif",
                )
            })?,
            None => DEFAULT_RATE_LIMIT_PER_MINUTE,
        };
        let rate_limit_per_minute = NonZeroU32::new(rate_raw).ok_or_else(|| {
            AppError::bad_request(
                ErrorReason::ValidationError,
                "RATE_LIMIT_PER_MINUTE harus lebih besar dari 0",
            )
        })?;

        let cors_allowed_origins = get_var("CORS_ALLOWED_ORIGINS")
            .unwrap_or_else(|| "http://localhost:3000".to_string())
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .collect::<Vec<_>>();

        let secret_raw = match get_var("JWT_ACCESS_SECRET") {
            Some(val) if !val.trim().is_empty() => val,
            _ if app_env.is_production() => {
                return Err(AppError::bad_request(
                    ErrorReason::ValidationError,
                    "JWT_ACCESS_SECRET wajib dikonfigurasi pada environment production",
                ));
            }
            _ => "dev-only-change-me-at-least-32-characters-long".to_string(),
        };

        if app_env.is_production() && secret_raw.len() < MIN_PRODUCTION_SECRET_LEN {
            return Err(AppError::bad_request(
                ErrorReason::ValidationError,
                format!(
                    "JWT_ACCESS_SECRET pada production minimal harus {MIN_PRODUCTION_SECRET_LEN} karakter"
                ),
            ));
        }

        let jwt_access_secret = SecretString::from(secret_raw);
        // Touch expose_secret only during validation if needed; Debug on SecretString prints `[REDACTED]`.
        let _ = jwt_access_secret.expose_secret().len();

        Ok(Self {
            app_name,
            app_env,
            http_host,
            http_port,
            cors_allowed_origins,
            rate_limit_per_minute,
            jwt_access_secret,
        })
    }

    #[must_use]
    pub fn bind_address(&self) -> String {
        format!("{}:{}", self.http_host, self.http_port)
    }
}
