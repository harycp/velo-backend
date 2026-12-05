mod crud_category;
mod crud_rule;
pub mod evaluate_rules;

pub use crate::modules::category::ports::CategoryStore;
use crate::{
    domain::{
        category::{is_valid_color_hex, is_valid_kind_budget_group, BudgetGroup, CategoryKind},
        common::WorkspaceAuthCtx,
    },
    pkg::{
        error::{AppError, AppResult, ErrorReason},
        security::rbac,
    },
};

#[derive(Clone)]
pub struct CategoryUsecase<R: CategoryStore> {
    pub(crate) repo: R,
}

impl<R: CategoryStore> CategoryUsecase<R> {
    #[must_use]
    pub const fn new(repo: R) -> Self {
        Self { repo }
    }

    pub(crate) fn require_writer(ctx: &WorkspaceAuthCtx) -> AppResult<()> {
        rbac::require_writer(ctx)
    }

    pub(crate) fn validate_kind_and_budget_group(
        kind: CategoryKind,
        budget_group: Option<BudgetGroup>,
    ) -> AppResult<()> {
        if !is_valid_kind_budget_group(kind, budget_group) {
            return Err(AppError::bad_request(
                ErrorReason::CategoryKindMismatch,
                match kind {
                    CategoryKind::Income => {
                        "Kategori INCOME tidak boleh memiliki budgetGroup (50/30/20)"
                    }
                    CategoryKind::Expense => {
                        "Kategori EXPENSE wajib memiliki budgetGroup (NEEDS, WANTS, atau DEBT_SERVICE)"
                    }
                },
            ));
        }
        Ok(())
    }

    pub(crate) fn validate_optional_color(color: Option<&str>) -> AppResult<()> {
        if let Some(hex) = color {
            if !is_valid_color_hex(hex) {
                return Err(AppError::bad_request(
                    ErrorReason::ValidationError,
                    "colorHex harus menggunakan format 6 digit heksadesimal #RRGGBB",
                ));
            }
        }
        Ok(())
    }

    pub(crate) fn trim_optional(raw: Option<String>) -> Option<String> {
        raw.map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
    }
}
