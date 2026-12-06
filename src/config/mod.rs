//! Strongly-typed startup configuration with secret redaction (`SecretString`).
//! Fails fast at process boot if any invariant or production secret rule is violated.

use std::{env, num::NonZeroU32, str::FromStr};

use secrecy::{ExposeSecret, SecretString};

use crate::pkg::{
    constants::{
        DEFAULT_APP_NAME, DEFAULT_DB_ACQUIRE_TIMEOUT_SECS, DEFAULT_DB_MAX_CONNECTIONS,
        DEFAULT_HTTP_HOST, DEFAULT_HTTP_PORT, DEFAULT_MAIL_FROM, DEFAULT_RATE_LIMIT_PER_MINUTE,
        DEFAULT_SMTP_PORT, MIN_PRODUCTION_SECRET_LEN,
    },
    error::{AppError, AppResult, ErrorReason},
};

const DEV_DEFAULT_JWT_SECRET: &str = "dev-only-change-me-at-least-32-characters-long";
const DEV_DEFAULT_DATABASE_URL: &str = "postgres://postgres:postgres@127.0.0.1:5432/postgres";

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
                format!(
                    "Nilai APP_ENV '{other}' tidak dikenali (gunakan development|staging|production)"
                ),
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
pub struct DatabaseConfig {
    pub url: SecretString,
    pub direct_url: Option<SecretString>,
    pub max_connections: u32,
    pub acquire_timeout_secs: u64,
    pub auto_migrate: bool,
}

#[derive(Debug, Clone)]
pub struct RedisConfig {
    pub url: Option<SecretString>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MailerProvider {
    Console,
    Smtp,
    Resend,
}

impl MailerProvider {
    pub fn parse(raw: &str) -> AppResult<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "console" => Ok(Self::Console),
            "smtp" => Ok(Self::Smtp),
            "resend" => Ok(Self::Resend),
            other => Err(AppError::bad_request(
                ErrorReason::ValidationError,
                format!("MAILER_PROVIDER '{other}' tidak dikenali (gunakan console|smtp|resend)"),
            )),
        }
    }
}

#[derive(Debug, Clone)]
pub struct MailerConfig {
    pub provider: MailerProvider,
    pub from_address: String,
    pub smtp_host: Option<String>,
    pub smtp_port: u16,
    pub smtp_username: Option<String>,
    pub smtp_password: Option<SecretString>,
    pub resend_api_key: Option<SecretString>,
}

impl MailerConfig {
    #[must_use]
    pub fn console_default() -> Self {
        Self {
            provider: MailerProvider::Console,
            from_address: DEFAULT_MAIL_FROM.to_string(),
            smtp_host: None,
            smtp_port: DEFAULT_SMTP_PORT,
            smtp_username: None,
            smtp_password: None,
            resend_api_key: None,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct GoogleOAuthConfig {
    pub client_id: Option<String>,
}

/// Optional Cloudinary ($0 Free Tier) configuration with fail-fast partial-config guard.
#[derive(Debug, Clone, Default)]
pub struct CloudinaryConfig {
    pub cloud_name: Option<String>,
    pub api_key: Option<String>,
    pub api_secret: Option<SecretString>,
}

impl CloudinaryConfig {
    pub fn from_env() -> AppResult<Self> {
        let _ = dotenvy::dotenv();
        Self::from_lookup(|k| env::var(k).ok())
    }

    pub fn from_lookup(mut get_var: impl FnMut(&str) -> Option<String>) -> AppResult<Self> {
        let cloud_name = get_var("CLOUDINARY_CLOUD_NAME").filter(|v| !v.trim().is_empty());
        let api_key = get_var("CLOUDINARY_API_KEY").filter(|v| !v.trim().is_empty());
        let api_secret = get_var("CLOUDINARY_API_SECRET")
            .filter(|v| !v.trim().is_empty())
            .map(SecretString::from);

        let present_count = usize::from(cloud_name.is_some())
            + usize::from(api_key.is_some())
            + usize::from(api_secret.is_some());
        if present_count > 0 && present_count < 3 {
            return Err(AppError::bad_request(
                ErrorReason::ValidationError,
                "Konfigurasi Cloudinary tidak lengkap: CLOUDINARY_CLOUD_NAME, CLOUDINARY_API_KEY, dan CLOUDINARY_API_SECRET wajib diisi bersamaan",
            ));
        }

        Ok(Self {
            cloud_name,
            api_key,
            api_secret,
        })
    }

    #[must_use]
    pub const fn is_configured(&self) -> bool {
        self.cloud_name.is_some() && self.api_key.is_some() && self.api_secret.is_some()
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
    pub database: DatabaseConfig,
    pub redis: RedisConfig,
    pub mailer: MailerConfig,
    pub google_oauth: GoogleOAuthConfig,
}

fn parse_positive_var<T>(raw_opt: Option<String>, key: &str, default: T) -> AppResult<T>
where
    T: FromStr + PartialOrd + From<u8>,
{
    let Some(raw) = raw_opt.filter(|v| !v.trim().is_empty()) else {
        return Ok(default);
    };
    let parsed = raw.trim().parse::<T>().map_err(|_| {
        AppError::bad_request(
            ErrorReason::ValidationError,
            format!("{key} harus berupa bilangan bulat positif"),
        )
    })?;
    if parsed <= T::from(0) {
        return Err(AppError::bad_request(
            ErrorReason::ValidationError,
            format!("{key} harus lebih besar dari 0"),
        ));
    }
    Ok(parsed)
}

fn parse_bool_var(raw_opt: Option<String>, default: bool) -> bool {
    match raw_opt.as_deref().map(str::trim) {
        Some("true" | "1" | "yes") => true,
        Some("false" | "0" | "no") => false,
        _ => default,
    }
}

fn validate_url_scheme(url: &str, key: &str, allowed_schemes: &[&str]) -> AppResult<()> {
    let trimmed = url.trim();
    if allowed_schemes
        .iter()
        .any(|scheme| trimmed.starts_with(scheme))
    {
        return Ok(());
    }
    Err(AppError::bad_request(
        ErrorReason::ValidationError,
        format!(
            "{key} harus diawali dengan salah satu skema: {}",
            allowed_schemes.join(", ")
        ),
    ))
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

        let http_port = parse_positive_var(get_var("HTTP_PORT"), "HTTP_PORT", DEFAULT_HTTP_PORT)?;
        let rate_raw = parse_positive_var(
            get_var("RATE_LIMIT_PER_MINUTE"),
            "RATE_LIMIT_PER_MINUTE",
            DEFAULT_RATE_LIMIT_PER_MINUTE,
        )?;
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

        let secret_raw = match get_var("JWT_ACCESS_SECRET").filter(|v| !v.trim().is_empty()) {
            Some(val) => val,
            None if app_env.is_production() => {
                return Err(AppError::bad_request(
                    ErrorReason::ValidationError,
                    "JWT_ACCESS_SECRET wajib dikonfigurasi pada environment production",
                ));
            }
            None => DEV_DEFAULT_JWT_SECRET.to_string(),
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
        let _ = jwt_access_secret.expose_secret().len();

        let db_url_raw = match get_var("DATABASE_URL").filter(|v| !v.trim().is_empty()) {
            Some(val) => val,
            None if app_env.is_production() => {
                return Err(AppError::bad_request(
                    ErrorReason::ValidationError,
                    "DATABASE_URL wajib dikonfigurasi pada environment production",
                ));
            }
            None => DEV_DEFAULT_DATABASE_URL.to_string(),
        };
        validate_url_scheme(
            &db_url_raw,
            "DATABASE_URL",
            &["postgres://", "postgresql://"],
        )?;

        let direct_url = match get_var("DIRECT_DATABASE_URL").filter(|v| !v.trim().is_empty()) {
            Some(val) => {
                validate_url_scheme(
                    &val,
                    "DIRECT_DATABASE_URL",
                    &["postgres://", "postgresql://"],
                )?;
                Some(SecretString::from(val))
            }
            None => None,
        };

        let max_connections = parse_positive_var(
            get_var("DB_MAX_CONNECTIONS"),
            "DB_MAX_CONNECTIONS",
            DEFAULT_DB_MAX_CONNECTIONS,
        )?;
        let acquire_timeout_secs = parse_positive_var(
            get_var("DB_ACQUIRE_TIMEOUT_SECS"),
            "DB_ACQUIRE_TIMEOUT_SECS",
            DEFAULT_DB_ACQUIRE_TIMEOUT_SECS,
        )?;
        let auto_migrate = parse_bool_var(get_var("DB_AUTO_MIGRATE"), false);

        let redis_url = match get_var("UPSTASH_REDIS_URL").filter(|v| !v.trim().is_empty()) {
            Some(val) => {
                validate_url_scheme(&val, "UPSTASH_REDIS_URL", &["redis://", "rediss://"])?;
                Some(SecretString::from(val))
            }
            None if app_env.is_production() => {
                return Err(AppError::bad_request(
                    ErrorReason::ValidationError,
                    "UPSTASH_REDIS_URL wajib dikonfigurasi pada environment production",
                ));
            }
            None => None,
        };

        let mailer_provider = match get_var("MAILER_PROVIDER").filter(|v| !v.trim().is_empty()) {
            Some(raw) => MailerProvider::parse(&raw)?,
            None => MailerProvider::Console,
        };
        if app_env.is_production() && mailer_provider == MailerProvider::Console {
            return Err(AppError::bad_request(
                ErrorReason::ValidationError,
                "MAILER_PROVIDER=console dilarang pada production (gunakan smtp atau resend)",
            ));
        }

        let mail_from_address = get_var("MAIL_FROM_ADDRESS")
            .filter(|v| !v.trim().is_empty())
            .unwrap_or_else(|| DEFAULT_MAIL_FROM.to_string());
        let smtp_host = get_var("SMTP_HOST").filter(|v| !v.trim().is_empty());
        let smtp_port = parse_positive_var(get_var("SMTP_PORT"), "SMTP_PORT", DEFAULT_SMTP_PORT)?;
        let smtp_username = get_var("SMTP_USERNAME").filter(|v| !v.trim().is_empty());
        let smtp_password = get_var("SMTP_PASSWORD")
            .filter(|v| !v.trim().is_empty())
            .map(SecretString::from);
        let resend_api_key = get_var("RESEND_API_KEY")
            .filter(|v| !v.trim().is_empty())
            .map(SecretString::from);

        if mailer_provider == MailerProvider::Smtp
            && (smtp_host.is_none() || smtp_username.is_none() || smtp_password.is_none())
        {
            return Err(AppError::bad_request(
                ErrorReason::ValidationError,
                "SMTP_HOST, SMTP_USERNAME, dan SMTP_PASSWORD wajib diisi saat MAILER_PROVIDER=smtp",
            ));
        }
        if mailer_provider == MailerProvider::Resend && resend_api_key.is_none() {
            return Err(AppError::bad_request(
                ErrorReason::ValidationError,
                "RESEND_API_KEY wajib diisi saat MAILER_PROVIDER=resend",
            ));
        }

        let google_client_id = get_var("GOOGLE_CLIENT_ID").filter(|v| !v.trim().is_empty());

        Ok(Self {
            app_name,
            app_env,
            http_host,
            http_port,
            cors_allowed_origins,
            rate_limit_per_minute,
            jwt_access_secret,
            database: DatabaseConfig {
                url: SecretString::from(db_url_raw),
                direct_url,
                max_connections,
                acquire_timeout_secs,
                auto_migrate,
            },
            redis: RedisConfig { url: redis_url },
            mailer: MailerConfig {
                provider: mailer_provider,
                from_address: mail_from_address,
                smtp_host,
                smtp_port,
                smtp_username,
                smtp_password,
                resend_api_key,
            },
            google_oauth: GoogleOAuthConfig {
                client_id: google_client_id,
            },
        })
    }

    #[must_use]
    pub fn bind_address(&self) -> String {
        format!("{}:{}", self.http_host, self.http_port)
    }
}
