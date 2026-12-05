//! Pure domain entities, 50/30/20 invariants, and DTOs for Categories & Deterministic Rules.
//! Strictly free of HTTP, SQL, or Redis imports.

use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use uuid::Uuid;
use validator::Validate;

use crate::domain::common::MerchantMatchOperator;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum CategoryKind {
    Income,
    Expense,
}

impl CategoryKind {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Income => "INCOME",
            Self::Expense => "EXPENSE",
        }
    }

    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "INCOME" => Some(Self::Income),
            "EXPENSE" => Some(Self::Expense),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum BudgetGroup {
    Needs,
    Wants,
    DebtService,
}

impl BudgetGroup {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Needs => "NEEDS",
            Self::Wants => "WANTS",
            Self::DebtService => "DEBT_SERVICE",
        }
    }

    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "NEEDS" => Some(Self::Needs),
            "WANTS" => Some(Self::Wants),
            "DEBT_SERVICE" => Some(Self::DebtService),
            _ => None,
        }
    }
}

/// Validates the strict 50/30/20 rule:
/// - `INCOME` categories MUST NOT have a `budget_group`.
/// - `EXPENSE` categories MUST have one of `NEEDS`, `WANTS`, or `DEBT_SERVICE`.
#[must_use]
pub const fn is_valid_kind_budget_group(
    kind: CategoryKind,
    budget_group: Option<BudgetGroup>,
) -> bool {
    match kind {
        CategoryKind::Income => budget_group.is_none(),
        CategoryKind::Expense => budget_group.is_some(),
    }
}

/// Validates optional `#RRGGBB` hex color strings.
#[must_use]
pub fn is_valid_color_hex(raw: &str) -> bool {
    let bytes = raw.as_bytes();
    bytes.len() == 7 && bytes[0] == b'#' && bytes[1..].iter().all(u8::is_ascii_hexdigit)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum RuleDirection {
    Incoming,
    Outgoing,
    Any,
}

impl RuleDirection {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Incoming => "INCOMING",
            Self::Outgoing => "OUTGOING",
            Self::Any => "ANY",
        }
    }

    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "INCOMING" => Some(Self::Incoming),
            "OUTGOING" => Some(Self::Outgoing),
            "ANY" => Some(Self::Any),
            _ => None,
        }
    }

    #[must_use]
    pub const fn matches(self, tx_direction: Self) -> bool {
        matches!(self, Self::Any)
            || matches!(tx_direction, Self::Any)
            || (matches!(self, Self::Incoming) && matches!(tx_direction, Self::Incoming))
            || (matches!(self, Self::Outgoing) && matches!(tx_direction, Self::Outgoing))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum RuleMatchSource {
    WorkspaceRule,
    GlobalMerchantDictionary,
    FallbackUncategorized,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Category {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub parent_id: Option<Uuid>,
    pub slug: Option<String>,
    pub name: String,
    pub kind: CategoryKind,
    pub budget_group: Option<BudgetGroup>,
    pub is_system_default: bool,
    pub is_uncategorized_bucket: bool,
    pub icon_slug: Option<String>,
    pub color_hex: Option<String>,
    pub sort_order: i16,
    #[serde(default, with = "time::serde::rfc3339::option")]
    pub archived_at: Option<OffsetDateTime>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    pub updated_at: OffsetDateTime,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CategorizationRule {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub priority: i16,
    pub match_operator: MerchantMatchOperator,
    pub pattern_upper: String,
    pub direction: RuleDirection,
    pub canonical_merchant_name: Option<String>,
    pub target_category_id: Uuid,
    pub is_active: bool,
    pub created_by: Uuid,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    pub updated_at: OffsetDateTime,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RuleEvaluationResult {
    pub matched: bool,
    pub source: RuleMatchSource,
    pub category_id: Option<Uuid>,
    pub category_slug: Option<String>,
    pub category_name: Option<String>,
    pub canonical_merchant_name: Option<String>,
    pub suggested_tx_type: Option<String>,
    pub is_micro_interest: bool,
    pub needs_category_review: bool,
    pub matched_rule_id: Option<Uuid>,
}

#[derive(Debug, Clone, Deserialize, Validate)]
#[serde(rename_all = "camelCase")]
pub struct CreateCategoryRequest {
    pub parent_id: Option<Uuid>,
    #[validate(length(
        min = 2,
        max = 80,
        message = "Nama kategori harus antara 2 sampai 80 karakter"
    ))]
    pub name: String,
    pub kind: CategoryKind,
    pub budget_group: Option<BudgetGroup>,
    #[validate(length(max = 50, message = "Icon slug maksimal 50 karakter"))]
    pub icon_slug: Option<String>,
    #[validate(length(equal = 7, message = "Warna kategori harus format #RRGGBB"))]
    pub color_hex: Option<String>,
    pub sort_order: Option<i16>,
}

#[derive(Debug, Clone, Deserialize, Validate)]
#[serde(rename_all = "camelCase")]
pub struct UpdateCategoryRequest {
    pub parent_id: Option<Uuid>,
    #[validate(length(
        min = 2,
        max = 80,
        message = "Nama kategori harus antara 2 sampai 80 karakter"
    ))]
    pub name: Option<String>,
    pub budget_group: Option<BudgetGroup>,
    #[validate(length(max = 50, message = "Icon slug maksimal 50 karakter"))]
    pub icon_slug: Option<String>,
    #[validate(length(equal = 7, message = "Warna kategori harus format #RRGGBB"))]
    pub color_hex: Option<String>,
    pub sort_order: Option<i16>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ListCategoriesQuery {
    pub kind: Option<CategoryKind>,
    pub include_archived: Option<bool>,
}

#[derive(Debug, Clone, Deserialize, Validate)]
#[serde(rename_all = "camelCase")]
pub struct CreateRuleRequest {
    pub priority: Option<i16>,
    pub match_operator: MerchantMatchOperator,
    #[validate(length(
        min = 1,
        max = 200,
        message = "Pola pencocokan harus antara 1 sampai 200 karakter"
    ))]
    pub pattern: String,
    pub direction: Option<RuleDirection>,
    #[validate(length(max = 120, message = "Nama merchant maksimal 120 karakter"))]
    pub canonical_merchant_name: Option<String>,
    pub target_category_id: Uuid,
}

#[derive(Debug, Clone, Deserialize, Validate)]
#[serde(rename_all = "camelCase")]
pub struct UpdateRuleRequest {
    pub priority: Option<i16>,
    pub match_operator: Option<MerchantMatchOperator>,
    #[validate(length(
        min = 1,
        max = 200,
        message = "Pola pencocokan harus antara 1 sampai 200 karakter"
    ))]
    pub pattern: Option<String>,
    pub direction: Option<RuleDirection>,
    #[validate(length(max = 120, message = "Nama merchant maksimal 120 karakter"))]
    pub canonical_merchant_name: Option<String>,
    pub target_category_id: Option<Uuid>,
    pub is_active: Option<bool>,
}

#[derive(Debug, Clone, Deserialize, Validate)]
#[serde(rename_all = "camelCase")]
pub struct EvaluateRuleRequest {
    #[validate(length(min = 1, max = 500, message = "Deskripsi transaksi wajib diisi"))]
    pub description: String,
    pub direction: RuleDirection,
}
