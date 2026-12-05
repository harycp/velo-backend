use rust_decimal::Decimal;
use uuid::Uuid;

use super::NetWorthUsecase;
use crate::{
    domain::{
        common::{trim_optional_string, WorkspaceAuthCtx},
        net_worth::{
            CreateLiabilityRequest, IncludeArchivedQuery, Liability, UpdateLiabilityRequest,
        },
    },
    modules::net_worth::ports::{NetWorthStore, NewLiabilityRecord, UpdateLiabilityPatch},
    pkg::{
        error::{AppError, AppResult, ErrorReason},
        security::rbac::require_writer,
    },
};

impl<R: NetWorthStore> NetWorthUsecase<R> {
    pub async fn list_liabilities(
        &self,
        ctx: &WorkspaceAuthCtx,
        query: IncludeArchivedQuery,
    ) -> AppResult<Vec<Liability>> {
        self.repo
            .list_liabilities(ctx.workspace_id, query.include_archived.unwrap_or(false))
            .await
    }

    pub async fn create_liability(
        &self,
        ctx: &WorkspaceAuthCtx,
        req: CreateLiabilityRequest,
    ) -> AppResult<Liability> {
        // 1. Enforce writer RBAC and validate loan principal, balance, installment, and interest bounds.
        require_writer(ctx)?;
        let name = req.name.trim().to_string();
        let remaining_balance = req.remaining_balance.unwrap_or(req.original_principal);
        let monthly_installment = req.monthly_installment.unwrap_or(Decimal::ZERO);
        validate_liability_fields(
            &name,
            req.original_principal,
            remaining_balance,
            monthly_installment,
            req.interest_rate_annual,
            req.due_day,
            req.remaining_tenor_months,
        )?;

        // 2. Persist liability record strictly inside ctx.workspace_id.
        self.repo
            .create_liability(NewLiabilityRecord {
                id: Uuid::now_v7(),
                workspace_id: ctx.workspace_id,
                created_by: ctx.user_id,
                name,
                liability_type: req.liability_type,
                lender_name: trim_optional_string(req.lender_name),
                original_principal: req.original_principal.round_dp(4),
                remaining_balance: remaining_balance.round_dp(4),
                monthly_installment: monthly_installment.round_dp(4),
                interest_rate_annual: req.interest_rate_annual.map(|r| r.round_dp(4)),
                due_day: req.due_day,
                remaining_tenor_months: req.remaining_tenor_months,
                notes: trim_optional_string(req.notes),
            })
            .await
    }

    pub async fn update_liability(
        &self,
        ctx: &WorkspaceAuthCtx,
        liability_id: Uuid,
        req: UpdateLiabilityRequest,
    ) -> AppResult<Liability> {
        // 1. Enforce writer RBAC and load existing liability inside ctx.workspace_id.
        require_writer(ctx)?;
        let Some(existing) = self
            .repo
            .find_liability_by_id(ctx.workspace_id, liability_id)
            .await?
        else {
            return Err(AppError::not_found(
                ErrorReason::NotFound,
                "Kewajiban/utang tidak ditemukan pada Workspace ini",
            ));
        };

        // 2. Merge patch fields and validate bounds.
        let name = req
            .name
            .map(|n| n.trim().to_string())
            .unwrap_or(existing.name);
        let original_principal = req
            .original_principal
            .unwrap_or(existing.original_principal);
        let remaining_balance = req.remaining_balance.unwrap_or(existing.remaining_balance);
        let monthly_installment = req
            .monthly_installment
            .unwrap_or(existing.monthly_installment);
        let interest_rate_annual = req.interest_rate_annual.or(existing.interest_rate_annual);
        let due_day = req.due_day.or(existing.due_day);
        let remaining_tenor_months = req
            .remaining_tenor_months
            .or(existing.remaining_tenor_months);

        validate_liability_fields(
            &name,
            original_principal,
            remaining_balance,
            monthly_installment,
            interest_rate_annual,
            due_day,
            remaining_tenor_months,
        )?;

        let lender_name = match req.lender_name {
            Some(raw) => trim_optional_string(Some(raw)),
            None => existing.lender_name,
        };
        let notes = match req.notes {
            Some(raw) => trim_optional_string(Some(raw)),
            None => existing.notes,
        };

        // 3. Persist updated remaining principal, installment, and tenor.
        self.repo
            .update_liability(
                ctx.workspace_id,
                liability_id,
                UpdateLiabilityPatch {
                    name,
                    liability_type: req.liability_type.unwrap_or(existing.liability_type),
                    lender_name,
                    original_principal: original_principal.round_dp(4),
                    remaining_balance: remaining_balance.round_dp(4),
                    monthly_installment: monthly_installment.round_dp(4),
                    interest_rate_annual: interest_rate_annual.map(|r| r.round_dp(4)),
                    due_day,
                    remaining_tenor_months,
                    is_active: req.is_active.unwrap_or(existing.is_active),
                    notes,
                },
            )
            .await
    }

    pub async fn archive_liability(
        &self,
        ctx: &WorkspaceAuthCtx,
        liability_id: Uuid,
    ) -> AppResult<()> {
        require_writer(ctx)?;
        let archived = self
            .repo
            .archive_liability(ctx.workspace_id, liability_id)
            .await?;
        if !archived {
            return Err(AppError::not_found(
                ErrorReason::NotFound,
                "Kewajiban/utang tidak ditemukan pada Workspace ini",
            ));
        }
        Ok(())
    }
}

fn validate_liability_fields(
    name: &str,
    original_principal: Decimal,
    remaining_balance: Decimal,
    monthly_installment: Decimal,
    interest_rate_annual: Option<Decimal>,
    due_day: Option<u8>,
    remaining_tenor_months: Option<i32>,
) -> AppResult<()> {
    if name.len() < 2 {
        return Err(AppError::bad_request(
            ErrorReason::ValidationError,
            "Nama kewajiban/utang minimal 2 karakter",
        ));
    }
    if original_principal <= Decimal::ZERO {
        return Err(AppError::bad_request(
            ErrorReason::ValidationError,
            "Pokok pinjaman awal harus lebih besar dari 0",
        ));
    }
    if remaining_balance < Decimal::ZERO || monthly_installment < Decimal::ZERO {
        return Err(AppError::bad_request(
            ErrorReason::ValidationError,
            "Sisa pokok dan cicilan bulanan tidak boleh bernilai negatif",
        ));
    }
    if interest_rate_annual.is_some_and(|r| r < Decimal::ZERO) {
        return Err(AppError::bad_request(
            ErrorReason::ValidationError,
            "Suku bunga tahunan tidak boleh bernilai negatif",
        ));
    }
    if due_day.is_some_and(|d| !(1..=31).contains(&d)) {
        return Err(AppError::bad_request(
            ErrorReason::InvalidCalendarPeriod,
            "Tanggal jatuh tempo cicilan harus antara 1 sampai 31",
        ));
    }
    if remaining_tenor_months.is_some_and(|t| t < 0) {
        return Err(AppError::bad_request(
            ErrorReason::ValidationError,
            "Sisa tenor tidak boleh bernilai negatif",
        ));
    }
    Ok(())
}
