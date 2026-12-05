use uuid::Uuid;

use crate::{
    domain::{
        account::{normalize_account_number, Account, UpdateAccountRequest},
        common::WorkspaceAuthCtx,
    },
    modules::account::{
        ports::{AccountStore, UpdateAccountPatch},
        usecase::AccountUsecase,
    },
    pkg::error::{AppError, AppResult, ErrorReason},
};

impl<R: AccountStore> AccountUsecase<R> {
    pub async fn update_account(
        &self,
        ctx: &WorkspaceAuthCtx,
        account_id: Uuid,
        req: UpdateAccountRequest,
    ) -> AppResult<Account> {
        // 1. Enforce writer permission and load existing account scoped to ctx.workspace_id
        Self::require_writer(ctx)?;
        let existing = self
            .repo
            .find_account_by_id(ctx.workspace_id, account_id)
            .await?
            .ok_or_else(|| {
                AppError::not_found(ErrorReason::NotFound, "Rekening tidak ditemukan")
            })?;

        // 2. Reject empty no-op PATCH payloads
        let has_any_change = req.name.is_some()
            || req.institution_code.is_some()
            || req.parent_account_id.is_some()
            || req.account_number.is_some()
            || req.account_holder_name.is_some()
            || req.credit_limit.is_some()
            || req.notes.is_some()
            || req.is_active.is_some();
        if !has_any_change {
            return Err(AppError::bad_request(
                ErrorReason::ValidationError,
                "Minimal satu field perubahan rekening harus diisi",
            ));
        }

        // 3. Validate updated institution, credit_limit, and multi-pocket parent hierarchy
        let institution_code = match req.institution_code {
            Some(ref code) => Some(self.validate_institution(code).await?),
            None => None,
        };
        Self::validate_credit_limit(existing.account_type, req.credit_limit)?;
        if let Some(parent_id) = req.parent_account_id {
            self.validate_parent_pocket(ctx.workspace_id, Some(account_id), parent_id)
                .await?;
        }

        // 4. Normalize digits on account_number if provided and persist update
        let patch = UpdateAccountPatch {
            name: req.name.map(|n| n.trim().to_string()),
            institution_code,
            parent_account_id: req.parent_account_id,
            account_number_clean: req.account_number.as_deref().map(normalize_account_number),
            account_holder_name: req
                .account_holder_name
                .map(|v| Self::trim_optional(Some(v))),
            credit_limit: req.credit_limit,
            notes: req.notes.map(|v| Self::trim_optional(Some(v))),
            is_active: req.is_active,
        };

        self.repo
            .update_account(ctx.workspace_id, account_id, patch)
            .await
    }
}
