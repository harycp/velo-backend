mod archive_account;
mod create_account;
mod list_accounts;
mod reconcile_balance;
mod update_account;

use rust_decimal::Decimal;
use uuid::Uuid;

pub use crate::modules::account::ports::AccountStore;
use crate::{
    domain::{account::AccountType, common::WorkspaceAuthCtx},
    pkg::error::{AppError, AppResult, ErrorReason},
};

#[derive(Clone)]
pub struct AccountUsecase<R: AccountStore> {
    pub(crate) repo: R,
}

impl<R: AccountStore> AccountUsecase<R> {
    #[must_use]
    pub const fn new(repo: R) -> Self {
        Self { repo }
    }

    pub(crate) fn require_writer(ctx: &WorkspaceAuthCtx) -> AppResult<()> {
        if !ctx.role.can_write() {
            return Err(AppError::forbidden(
                ErrorReason::InsufficientWorkspaceRole,
                "Peran VIEWER tidak dapat mengubah rekening workspace",
            ));
        }
        Ok(())
    }

    pub(crate) fn trim_optional(raw: Option<String>) -> Option<String> {
        raw.map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
    }

    pub(crate) async fn validate_institution(&self, raw_code: &str) -> AppResult<String> {
        let code = raw_code.trim().to_ascii_uppercase();
        if !self.repo.institution_exists(&code).await? {
            return Err(AppError::bad_request(
                ErrorReason::ValidationError,
                format!("Kode institusi '{code}' tidak terdaftar atau tidak aktif"),
            ));
        }
        Ok(code)
    }

    pub(crate) fn validate_credit_limit(
        account_type: AccountType,
        credit_limit: Option<Decimal>,
    ) -> AppResult<()> {
        let Some(limit) = credit_limit else {
            return Ok(());
        };
        if !account_type.is_liability() {
            return Err(AppError::bad_request(
                ErrorReason::ValidationError,
                "creditLimit hanya berlaku untuk rekening bertipe CREDIT_CARD atau PAYLATER",
            ));
        }
        if limit < Decimal::ZERO {
            return Err(AppError::bad_request(
                ErrorReason::ValidationError,
                "creditLimit tidak boleh bernilai negatif",
            ));
        }
        Ok(())
    }

    pub(crate) async fn validate_parent_pocket(
        &self,
        workspace_id: Uuid,
        self_account_id: Option<Uuid>,
        parent_id: Uuid,
    ) -> AppResult<()> {
        if self_account_id == Some(parent_id) {
            return Err(AppError::bad_request(
                ErrorReason::ValidationError,
                "Rekening tidak dapat menjadi induk (parent) bagi dirinya sendiri",
            ));
        }

        let parent = self
            .repo
            .find_account_by_id(workspace_id, parent_id)
            .await?
            .ok_or_else(|| {
                AppError::not_found(
                    ErrorReason::NotFound,
                    "Rekening induk (parentAccountId) tidak ditemukan pada workspace ini",
                )
            })?;

        if parent.parent_account_id.is_some() {
            return Err(AppError::bad_request(
                ErrorReason::ValidationError,
                "Hierarki kantong maksimal 2 tingkat (sub-kantong tidak dapat menjadi induk)",
            ));
        }

        Ok(())
    }
}
