//! Shared domain value types (`Money` decimal alias, pagination parameters, sort order).
//! Strictly pure: zero HTTP or database dependencies.

use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use validator::Validate;

/// Canonical fixed-point monetary representation across the entire platform.
/// Serialized as exact string in DTOs via `rust_decimal::serde::str` to preserve precision in JS clients.
pub type Money = Decimal;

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
