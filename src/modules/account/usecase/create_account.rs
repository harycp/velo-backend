use rust_decimal::Decimal;
use uuid::Uuid;

use crate::{
    domain::{
        account::{normalize_account_number, Account, CreateAccountRequest},
        common::WorkspaceAuthCtx,
    },
    modules::account::{
        ports::{AccountStore, NewAccountRecord},
        usecase::AccountUsecase,
    },
    pkg::{
        error::{AppError, AppResult, ErrorReason},
        time::calendar::today_wib,
    },
};

impl<R: AccountStore> AccountUsecase<R> {
    pub async fn create_account(
        &self,
        ctx: &WorkspaceAuthCtx,
        req: CreateAccountRequest,
    ) -> AppResult<Account> {
        // 1. Enforce writer permission (OWNER or EDITOR)
        Self::require_writer(ctx)?;

        // 2. Validate seeded institution code and optional credit_limit rules
        let institution_code = self.validate_institution(&req.institution_code).await?;
        Self::validate_credit_limit(req.account_type, req.credit_limit)?;

        // 3. Enforce Credit Card / Paylater clean liability convention (opening_balance <= 0, default 0)
        let opening_balance = req.opening_balance.unwrap_or(Decimal::ZERO);
        if req.account_type.is_liability() && opening_balance > Decimal::ZERO {
            return Err(AppError::bad_request(
                ErrorReason::ValidationError,
                "Saldo awal CREDIT_CARD/PAYLATER harus 0 atau negatif (nilai negatif menandakan tagihan berjalan)",
            ));
        }

        // 4. Verify optional parent account belongs to the same workspace and is a top-level account
        if let Some(parent_id) = req.parent_account_id {
            self.validate_parent_pocket(ctx.workspace_id, None, parent_id)
                .await?;
        }

        // 5. Normalize account number digits for bank statement auto-matching and persist account
        let account_number_clean = req
            .account_number
            .as_deref()
            .and_then(normalize_account_number);
        let record = NewAccountRecord {
            id: Uuid::now_v7(),
            workspace_id: ctx.workspace_id,
            institution_code,
            parent_account_id: req.parent_account_id,
            name: req.name.trim().to_string(),
            account_type: req.account_type,
            account_number_clean,
            account_holder_name: Self::trim_optional(req.account_holder_name),
            opening_balance,
            opening_balance_date: req.opening_balance_date.unwrap_or_else(today_wib),
            cached_balance: opening_balance,
            credit_limit: req.credit_limit,
            notes: Self::trim_optional(req.notes),
        };

        self.repo.create_account(record).await
    }
}
