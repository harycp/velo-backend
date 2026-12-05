//! Pure domain entities and DTOs for multi-tenant Workspaces, Members RBAC, and Financial Settings.
//! All financial ratio targets strictly use `rust_decimal::Decimal` (never `f32`/`f64`).

use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use uuid::Uuid;
use validator::Validate;

use crate::domain::common::WorkspaceRole;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum WorkspaceKind {
    Personal,
    Business,
    Household,
}

impl WorkspaceKind {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Personal => "PERSONAL",
            Self::Business => "BUSINESS",
            Self::Household => "HOUSEHOLD",
        }
    }

    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "PERSONAL" => Some(Self::Personal),
            "BUSINESS" => Some(Self::Business),
            "HOUSEHOLD" => Some(Self::Household),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum UntrackedCashEwalletMode {
    Expense,
    PromptWallet,
}

impl UntrackedCashEwalletMode {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Expense => "EXPENSE",
            Self::PromptWallet => "PROMPT_WALLET",
        }
    }

    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "EXPENSE" => Some(Self::Expense),
            "PROMPT_WALLET" => Some(Self::PromptWallet),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Workspace {
    pub id: Uuid,
    pub name: String,
    pub workspace_kind: WorkspaceKind,
    pub base_currency: String,
    pub timezone: String,
    pub created_by: Uuid,
    #[serde(default, with = "time::serde::rfc3339::option")]
    pub archived_at: Option<OffsetDateTime>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    pub updated_at: OffsetDateTime,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceMember {
    pub workspace_id: Uuid,
    pub user_id: Uuid,
    pub email: String,
    pub full_name: String,
    pub role: WorkspaceRole,
    pub is_default: bool,
    #[serde(with = "time::serde::rfc3339")]
    pub joined_at: OffsetDateTime,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceSummaryResponse {
    pub id: Uuid,
    pub name: String,
    pub workspace_kind: WorkspaceKind,
    pub base_currency: String,
    pub timezone: String,
    pub role: WorkspaceRole,
    pub is_default: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceSettings {
    pub workspace_id: Uuid,
    pub untracked_cash_ewallet_mode: UntrackedCashEwalletMode,
    #[serde(with = "rust_decimal::serde::str")]
    pub target_savings_rate: Decimal,
    pub target_emergency_fund_months: u8,
    #[serde(with = "rust_decimal::serde::str")]
    pub max_dsr_ratio: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub budget_warning_threshold: Decimal,
    pub avg_expense_window_months: u8,
    #[serde(with = "rust_decimal::serde::str")]
    pub max_needs_ratio: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub max_wants_ratio: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub max_debt_to_asset_ratio: Decimal,
}

impl WorkspaceSettings {
    /// Canonical Sheet-09 defaults: 20% savings, 6 months emergency fund, 30% max DSR,
    /// 80% budget warning, 3-month rolling expense average, 50/30 Needs/Wants, 50% max debt-to-asset.
    #[must_use]
    pub fn defaults_for(workspace_id: Uuid) -> Self {
        Self {
            workspace_id,
            untracked_cash_ewallet_mode: UntrackedCashEwalletMode::Expense,
            target_savings_rate: Decimal::new(2000, 4),
            target_emergency_fund_months: 6,
            max_dsr_ratio: Decimal::new(3000, 4),
            budget_warning_threshold: Decimal::new(8000, 4),
            avg_expense_window_months: 3,
            max_needs_ratio: Decimal::new(5000, 4),
            max_wants_ratio: Decimal::new(3000, 4),
            max_debt_to_asset_ratio: Decimal::new(5000, 4),
        }
    }

    /// Validates all domain ratio invariants matching PostgreSQL CHECK constraints.
    pub fn validate_invariants(&self) -> Result<(), &'static str> {
        let zero = Decimal::ZERO;
        let one = Decimal::ONE;

        let unit_ratios = [
            (
                self.target_savings_rate,
                "targetSavingsRate harus di antara 0 dan 1",
            ),
            (self.max_dsr_ratio, "maxDsrRatio harus di antara 0 dan 1"),
            (
                self.max_needs_ratio,
                "maxNeedsRatio harus di antara 0 dan 1",
            ),
            (
                self.max_wants_ratio,
                "maxWantsRatio harus di antara 0 dan 1",
            ),
            (
                self.max_debt_to_asset_ratio,
                "maxDebtToAssetRatio harus di antara 0 dan 1",
            ),
        ];

        for (value, err_msg) in unit_ratios {
            if value < zero || value > one {
                return Err(err_msg);
            }
        }

        if self.budget_warning_threshold <= zero || self.budget_warning_threshold > one {
            return Err("budgetWarningThreshold harus > 0 dan <= 1");
        }
        if !(1..=36).contains(&self.target_emergency_fund_months) {
            return Err("targetEmergencyFundMonths harus antara 1 sampai 36 bulan");
        }
        if !(1..=12).contains(&self.avg_expense_window_months) {
            return Err("avgExpenseWindowMonths harus antara 1 sampai 12 bulan");
        }

        Ok(())
    }
}

#[derive(Debug, Clone, Deserialize, Validate)]
#[serde(rename_all = "camelCase")]
pub struct CreateWorkspaceRequest {
    #[validate(length(
        min = 2,
        max = 100,
        message = "Nama workspace harus antara 2 sampai 100 karakter"
    ))]
    pub name: String,
    pub workspace_kind: WorkspaceKind,
    #[validate(length(
        equal = 3,
        message = "Kode mata uang dasar harus 3 huruf ISO-4217 (misal IDR)"
    ))]
    pub base_currency: Option<String>,
    #[validate(length(min = 3, max = 64, message = "Zona waktu tidak valid"))]
    pub timezone: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Validate)]
#[serde(rename_all = "camelCase")]
pub struct UpdateWorkspaceSettingsRequest {
    pub untracked_cash_ewallet_mode: Option<UntrackedCashEwalletMode>,
    #[serde(default, with = "rust_decimal::serde::str_option")]
    pub target_savings_rate: Option<Decimal>,
    #[validate(range(min = 1, max = 36))]
    pub target_emergency_fund_months: Option<u8>,
    #[serde(default, with = "rust_decimal::serde::str_option")]
    pub max_dsr_ratio: Option<Decimal>,
    #[serde(default, with = "rust_decimal::serde::str_option")]
    pub budget_warning_threshold: Option<Decimal>,
    #[validate(range(min = 1, max = 12))]
    pub avg_expense_window_months: Option<u8>,
    #[serde(default, with = "rust_decimal::serde::str_option")]
    pub max_needs_ratio: Option<Decimal>,
    #[serde(default, with = "rust_decimal::serde::str_option")]
    pub max_wants_ratio: Option<Decimal>,
    #[serde(default, with = "rust_decimal::serde::str_option")]
    pub max_debt_to_asset_ratio: Option<Decimal>,
}

#[derive(Debug, Clone, Deserialize, Validate)]
#[serde(rename_all = "camelCase")]
pub struct UpdateWorkspaceRequest {
    #[validate(length(
        min = 2,
        max = 100,
        message = "Nama workspace harus antara 2 sampai 100 karakter"
    ))]
    pub name: Option<String>,
    pub workspace_kind: Option<WorkspaceKind>,
    #[validate(length(min = 3, max = 64, message = "Zona waktu tidak valid"))]
    pub timezone: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Validate)]
#[serde(rename_all = "camelCase")]
pub struct InviteWorkspaceMemberRequest {
    #[validate(email(message = "Format email anggota tidak valid"))]
    pub email: String,
    pub role: WorkspaceRole,
}

#[derive(Debug, Clone, Deserialize, Validate)]
#[serde(rename_all = "camelCase")]
pub struct UpdateWorkspaceMemberRoleRequest {
    pub role: WorkspaceRole,
}
