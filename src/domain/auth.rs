//! Pure domain entities and transport DTOs for custom authentication & multi-platform sessions.
//! Passwords and raw refresh tokens are redacted in `Debug` implementations to prevent log leakage.

use std::fmt;

use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use uuid::Uuid;
use validator::Validate;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ClientPlatform {
    Web,
    Desktop,
    Android,
}

impl ClientPlatform {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Web => "WEB",
            Self::Desktop => "DESKTOP",
            Self::Android => "ANDROID",
        }
    }

    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "WEB" => Some(Self::Web),
            "DESKTOP" => Some(Self::Desktop),
            "ANDROID" => Some(Self::Android),
            _ => None,
        }
    }

    /// Web clients receive Refresh Tokens in `HttpOnly` cookies (anti-XSS);
    /// Desktop and Android clients receive them in JSON responses for OS Keychain / Keystore storage.
    #[must_use]
    pub const fn uses_http_only_cookie(self) -> bool {
        matches!(self, Self::Web)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct User {
    pub id: Uuid,
    pub email: String,
    pub full_name: String,
    pub avatar_public_id: Option<String>,
    #[serde(default, with = "time::serde::rfc3339::option")]
    pub email_verified_at: Option<OffsetDateTime>,
    pub is_active: bool,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    pub updated_at: OffsetDateTime,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UserSession {
    pub id: Uuid,
    pub user_id: Uuid,
    pub client_platform: ClientPlatform,
    pub user_agent: Option<String>,
    pub ip_address: Option<String>,
    #[serde(with = "time::serde::rfc3339")]
    pub expires_at: OffsetDateTime,
    #[serde(default, with = "time::serde::rfc3339::option")]
    pub revoked_at: Option<OffsetDateTime>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
}

#[derive(Clone, Deserialize, Validate)]
#[serde(rename_all = "camelCase")]
pub struct RegisterRequest {
    #[validate(email(message = "Format email tidak valid"))]
    #[validate(length(max = 255, message = "Email maksimal 255 karakter"))]
    pub email: String,
    #[validate(length(
        min = 2,
        max = 120,
        message = "Nama lengkap harus antara 2 sampai 120 karakter"
    ))]
    pub full_name: String,
    #[validate(length(
        min = 8,
        max = 128,
        message = "Password minimal 8 dan maksimal 128 karakter"
    ))]
    pub password: String,
    pub client_platform: ClientPlatform,
}

impl fmt::Debug for RegisterRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RegisterRequest")
            .field("email", &self.email)
            .field("full_name", &self.full_name)
            .field("password", &"[REDACTED]")
            .field("client_platform", &self.client_platform)
            .finish()
    }
}

#[derive(Clone, Deserialize, Validate)]
#[serde(rename_all = "camelCase")]
pub struct LoginRequest {
    #[validate(email(message = "Format email tidak valid"))]
    pub email: String,
    #[validate(length(min = 1, max = 128, message = "Password wajib diisi"))]
    pub password: String,
    pub client_platform: ClientPlatform,
}

impl fmt::Debug for LoginRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LoginRequest")
            .field("email", &self.email)
            .field("password", &"[REDACTED]")
            .field("client_platform", &self.client_platform)
            .finish()
    }
}

#[derive(Clone, Deserialize, Validate)]
#[serde(rename_all = "camelCase")]
pub struct RefreshTokenRequest {
    pub refresh_token: Option<String>,
    pub client_platform: ClientPlatform,
}

impl fmt::Debug for RefreshTokenRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RefreshTokenRequest")
            .field("refresh_token", &"[REDACTED]")
            .field("client_platform", &self.client_platform)
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UserProfileResponse {
    pub id: Uuid,
    pub email: String,
    pub full_name: String,
    pub avatar_url: Option<String>,
    pub email_verified: bool,
}

impl From<&User> for UserProfileResponse {
    fn from(user: &User) -> Self {
        Self {
            id: user.id,
            email: user.email.clone(),
            full_name: user.full_name.clone(),
            avatar_url: None,
            email_verified: user.email_verified_at.is_some(),
        }
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthTokenResponse {
    pub access_token: String,
    pub access_token_expires_in_secs: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub refresh_token: Option<String>,
    pub default_workspace_id: Uuid,
    pub user: UserProfileResponse,
}

impl fmt::Debug for AuthTokenResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AuthTokenResponse")
            .field("access_token", &"[REDACTED]")
            .field(
                "access_token_expires_in_secs",
                &self.access_token_expires_in_secs,
            )
            .field("refresh_token", &"[REDACTED]")
            .field("default_workspace_id", &self.default_workspace_id)
            .field("user", &self.user)
            .finish()
    }
}

/// Verified identity attributes returned by a Google OAuth2 ID Token verifier.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GoogleUserClaims {
    pub subject_id: String,
    pub email: String,
    pub full_name: String,
    pub email_verified: bool,
}

#[derive(Clone, Deserialize, Validate)]
#[serde(rename_all = "camelCase")]
pub struct VerifyEmailOtpRequest {
    #[validate(length(equal = 6, message = "Kode OTP wajib terdiri dari 6 digit"))]
    pub otp_code: String,
}

impl fmt::Debug for VerifyEmailOtpRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VerifyEmailOtpRequest")
            .field("otp_code", &"[REDACTED]")
            .finish()
    }
}

#[derive(Debug, Clone, Deserialize, Validate)]
#[serde(rename_all = "camelCase")]
pub struct ForgotPasswordRequest {
    #[validate(email(message = "Format email tidak valid"))]
    pub email: String,
}

#[derive(Clone, Deserialize, Validate)]
#[serde(rename_all = "camelCase")]
pub struct ResetPasswordRequest {
    #[validate(email(message = "Format email tidak valid"))]
    pub email: String,
    #[validate(length(equal = 6, message = "Kode OTP wajib terdiri dari 6 digit"))]
    pub otp_code: String,
    #[validate(length(
        min = 8,
        max = 128,
        message = "Password baru minimal 8 dan maksimal 128 karakter"
    ))]
    pub new_password: String,
}

impl fmt::Debug for ResetPasswordRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ResetPasswordRequest")
            .field("email", &self.email)
            .field("otp_code", &"[REDACTED]")
            .field("new_password", &"[REDACTED]")
            .finish()
    }
}

#[derive(Clone, Deserialize, Validate)]
#[serde(rename_all = "camelCase")]
pub struct GoogleLoginRequest {
    #[validate(length(min = 10, max = 4096, message = "Token Google tidak valid"))]
    pub id_token: String,
    pub client_platform: ClientPlatform,
}

impl fmt::Debug for GoogleLoginRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GoogleLoginRequest")
            .field("id_token", &"[REDACTED]")
            .field("client_platform", &self.client_platform)
            .finish()
    }
}
