//! Shared domain value types (`Money` decimal alias, RBAC identity context, institutions, pagination).
//! Strictly pure: zero HTTP, database, or cache framework dependencies.

use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use uuid::Uuid;
use validator::Validate;

/// Canonical ISO-8601 `YYYY-MM-DD` serde adapter for `time::Date` (and `Option<Date>`),
/// ensuring JSON payloads always exchange human-readable date strings instead of `[year, ordinal]` tuples.
pub mod iso_date {
    use serde::{Deserialize, Deserializer, Serializer};
    use time::{format_description::FormatItem, macros::format_description, Date};

    const ISO_DATE_FMT: &[FormatItem<'_>] = format_description!("[year]-[month]-[day]");

    pub fn serialize<S>(date: &Date, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let formatted = date
            .format(ISO_DATE_FMT)
            .map_err(serde::ser::Error::custom)?;
        serializer.serialize_str(&formatted)
    }

    pub fn deserialize<'de, D>(deserializer: D) -> Result<Date, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = String::deserialize(deserializer)?;
        Date::parse(&raw, ISO_DATE_FMT).map_err(serde::de::Error::custom)
    }

    pub mod option {
        use super::{Date, ISO_DATE_FMT};
        use serde::{Deserialize, Deserializer, Serializer};

        pub fn serialize<S>(date: &Option<Date>, serializer: S) -> Result<S::Ok, S::Error>
        where
            S: Serializer,
        {
            match date {
                Some(d) => {
                    let formatted = d.format(ISO_DATE_FMT).map_err(serde::ser::Error::custom)?;
                    serializer.serialize_some(&formatted)
                }
                None => serializer.serialize_none(),
            }
        }

        pub fn deserialize<'de, D>(deserializer: D) -> Result<Option<Date>, D::Error>
        where
            D: Deserializer<'de>,
        {
            let opt = Option::<String>::deserialize(deserializer)?;
            opt.map(|raw| Date::parse(&raw, ISO_DATE_FMT).map_err(serde::de::Error::custom))
                .transpose()
        }
    }
}

/// Canonical fixed-point monetary representation across the entire platform.
/// Serialized as exact string in DTOs via `rust_decimal::serde::str` to preserve precision in JS clients.
pub type Money = Decimal;

/// Trims an optional text input and collapses whitespace-only values to `None`.
#[must_use]
pub fn trim_optional_string(raw: Option<String>) -> Option<String> {
    raw.map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum SortOrder {
    Asc,
    Desc,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Validate)]
#[serde(rename_all = "camelCase")]
pub struct PaginationQuery {
    #[validate(range(min = 1, max = 10_000))]
    pub page: Option<u32>,
    #[validate(range(min = 1, max = 200))]
    pub per_page: Option<u32>,
}

impl PaginationQuery {
    #[must_use]
    pub fn normalized_page(&self) -> u32 {
        self.page.unwrap_or(1).max(1)
    }

    #[must_use]
    pub fn normalized_per_page(&self) -> u32 {
        self.per_page.unwrap_or(20).clamp(1, 200)
    }

    #[must_use]
    pub fn sql_offset(&self) -> u64 {
        let p = u64::from(self.normalized_page().saturating_sub(1));
        let size = u64::from(self.normalized_per_page());
        p.saturating_mul(size)
    }
}

/// Verified user session identity extracted strictly by authentication middleware (Zero-Trust).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthenticatedUser {
    pub user_id: Uuid,
    pub session_id: Uuid,
    pub email: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum WorkspaceRole {
    Owner,
    Editor,
    Viewer,
}

impl WorkspaceRole {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Owner => "OWNER",
            Self::Editor => "EDITOR",
            Self::Viewer => "VIEWER",
        }
    }

    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "OWNER" => Some(Self::Owner),
            "EDITOR" => Some(Self::Editor),
            "VIEWER" => Some(Self::Viewer),
            _ => None,
        }
    }

    #[must_use]
    pub const fn can_write(self) -> bool {
        matches!(self, Self::Owner | Self::Editor)
    }

    #[must_use]
    pub const fn can_manage_members(self) -> bool {
        matches!(self, Self::Owner)
    }
}

/// Verified workspace-scoped request context propagated from middleware -> handler -> usecase.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceAuthCtx {
    pub user_id: Uuid,
    pub session_id: Uuid,
    pub workspace_id: Uuid,
    pub role: WorkspaceRole,
    pub base_currency: String,
    pub correlation_id: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum InstitutionKind {
    Bank,
    DigitalBank,
    Ewallet,
    Cash,
    CreditCardIssuer,
    Investment,
}

impl InstitutionKind {
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "BANK" => Some(Self::Bank),
            "DIGITAL_BANK" => Some(Self::DigitalBank),
            "EWALLET" => Some(Self::Ewallet),
            "CASH" => Some(Self::Cash),
            "CREDIT_CARD_ISSUER" => Some(Self::CreditCardIssuer),
            "INVESTMENT" => Some(Self::Investment),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Institution {
    pub code: String,
    pub name: String,
    pub kind: InstitutionKind,
    pub switching_bank_code: Option<String>,
    pub va_routing_rules: serde_json::Value,
    pub is_active: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum MerchantMatchOperator {
    Exact,
    StartsWith,
    Contains,
}

impl MerchantMatchOperator {
    #[must_use]
    pub fn matches(self, haystack_upper: &str, pattern_upper: &str) -> bool {
        match self {
            Self::Exact => haystack_upper == pattern_upper,
            Self::StartsWith => haystack_upper.starts_with(pattern_upper),
            Self::Contains => haystack_upper.contains(pattern_upper),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GlobalMerchantRule {
    pub id: Uuid,
    pub priority: i16,
    pub match_operator: MerchantMatchOperator,
    pub pattern_upper: String,
    pub direction: String,
    pub canonical_merchant_name: String,
    pub suggested_tx_type: String,
    pub suggested_category_slug: String,
    pub is_micro_interest: bool,
}
