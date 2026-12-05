use rust_decimal::Decimal;
use uuid::Uuid;

use super::BillUsecase;
use crate::domain::bill::{BillFrequency, CreateBillRequest, RecurringBill, UpdateBillRequest};
use crate::domain::common::{trim_optional_string, WorkspaceAuthCtx};
use crate::modules::bill::ports::{BillStore, NewBillRecord, UpdateBillPatch};
use crate::pkg::error::{AppError, AppResult, ErrorReason};
use crate::pkg::security::rbac::require_writer;

impl<R: BillStore> BillUsecase<R> {
    pub async fn get_bill(
        &self,
        ctx: &WorkspaceAuthCtx,
        bill_id: Uuid,
    ) -> AppResult<RecurringBill> {
        self.repo
            .find_bill_by_id(ctx.workspace_id, bill_id)
            .await?
            .ok_or_else(|| {
                AppError::not_found(
                    ErrorReason::NotFound,
                    "Tagihan rutin tidak ditemukan pada Workspace ini",
                )
            })
    }

    pub async fn create_bill(
        &self,
        ctx: &WorkspaceAuthCtx,
        req: CreateBillRequest,
    ) -> AppResult<RecurringBill> {
        // 1. Enforce writer RBAC and validate schedule & positive amount invariants.
        require_writer(ctx)?;
        let name = req.name.trim().to_string();
        validate_bill_fields(
            &name,
            req.expected_amount,
            req.frequency,
            req.due_day,
            req.due_month,
        )?;

        // 2. Verify optional category & account references belong to ctx.workspace_id.
        self.validate_optional_refs(ctx.workspace_id, req.category_id, req.account_id)
            .await?;

        // 3. Persist the recurring bill.
        self.repo
            .create_bill(NewBillRecord {
                id: Uuid::now_v7(),
                workspace_id: ctx.workspace_id,
                created_by: ctx.user_id,
                name,
                category_id: req.category_id,
                account_id: req.account_id,
                expected_amount: req.expected_amount,
                frequency: req.frequency,
                due_day: req.due_day,
                due_month: req.due_month,
                match_pattern: trim_optional_string(req.match_pattern),
                auto_pay: req.auto_pay.unwrap_or(false),
                notes: trim_optional_string(req.notes),
            })
            .await
    }

    pub async fn update_bill(
        &self,
        ctx: &WorkspaceAuthCtx,
        bill_id: Uuid,
        req: UpdateBillRequest,
    ) -> AppResult<RecurringBill> {
        // 1. Enforce writer RBAC and load existing bill strictly scoped to ctx.workspace_id.
        require_writer(ctx)?;
        let existing = self.get_bill(ctx, bill_id).await?;

        // 2. Merge patch fields and validate schedule invariants.
        let name = req
            .name
            .map(|n| n.trim().to_string())
            .unwrap_or(existing.name);
        let expected_amount = req.expected_amount.unwrap_or(existing.expected_amount);
        let frequency = req.frequency.unwrap_or(existing.frequency);
        let due_day = req.due_day.unwrap_or(existing.due_day);
        let due_month = match frequency {
            BillFrequency::Monthly => None,
            BillFrequency::Yearly => req.due_month.or(existing.due_month),
        };
        validate_bill_fields(&name, expected_amount, frequency, due_day, due_month)?;

        let category_id = req.category_id.or(existing.category_id);
        let account_id = req.account_id.or(existing.account_id);
        self.validate_optional_refs(ctx.workspace_id, category_id, account_id)
            .await?;

        let match_pattern = match req.match_pattern {
            Some(raw) => trim_optional_string(Some(raw)),
            None => existing.match_pattern,
        };
        let notes = match req.notes {
            Some(raw) => trim_optional_string(Some(raw)),
            None => existing.notes,
        };

        // 3. Persist updated bill configuration.
        self.repo
            .update_bill(
                ctx.workspace_id,
                bill_id,
                UpdateBillPatch {
                    name,
                    category_id,
                    account_id,
                    expected_amount,
                    frequency,
                    due_day,
                    due_month,
                    match_pattern,
                    auto_pay: req.auto_pay.unwrap_or(existing.auto_pay),
                    is_active: req.is_active.unwrap_or(existing.is_active),
                    notes,
                },
            )
            .await
    }

    pub async fn deactivate_bill(&self, ctx: &WorkspaceAuthCtx, bill_id: Uuid) -> AppResult<()> {
        // 1. Enforce writer RBAC and deactivate bill strictly inside ctx.workspace_id.
        require_writer(ctx)?;
        let changed = self.repo.deactivate_bill(ctx.workspace_id, bill_id).await?;
        if !changed {
            return Err(AppError::not_found(
                ErrorReason::NotFound,
                "Tagihan rutin tidak ditemukan pada Workspace ini",
            ));
        }
        Ok(())
    }

    async fn validate_optional_refs(
        &self,
        workspace_id: Uuid,
        category_id: Option<Uuid>,
        account_id: Option<Uuid>,
    ) -> AppResult<()> {
        if let Some(cid) = category_id {
            if !self
                .repo
                .verify_expense_category_exists(workspace_id, cid)
                .await?
            {
                return Err(AppError::unprocessable(
                    ErrorReason::CategoryKindMismatch,
                    "Kategori tagihan harus berupa kategori EXPENSE aktif pada Workspace ini",
                    None,
                ));
            }
        }
        if let Some(aid) = account_id {
            if !self.repo.verify_account_exists(workspace_id, aid).await? {
                return Err(AppError::not_found(
                    ErrorReason::NotFound,
                    "Rekening pembayaran tagihan tidak ditemukan pada Workspace ini",
                ));
            }
        }
        Ok(())
    }
}

fn validate_bill_fields(
    name: &str,
    expected_amount: Decimal,
    frequency: BillFrequency,
    due_day: u8,
    due_month: Option<u8>,
) -> AppResult<()> {
    if name.len() < 2 {
        return Err(AppError::bad_request(
            ErrorReason::ValidationError,
            "Nama tagihan rutin minimal 2 karakter",
        ));
    }
    if expected_amount <= Decimal::ZERO {
        return Err(AppError::bad_request(
            ErrorReason::ValidationError,
            "Nominal tagihan rutin harus lebih besar dari 0",
        ));
    }
    if !(1..=31).contains(&due_day) {
        return Err(AppError::bad_request(
            ErrorReason::InvalidCalendarPeriod,
            "Tanggal jatuh tempo harus berada di antara 1 sampai 31",
        ));
    }
    match (frequency, due_month) {
        (BillFrequency::Monthly, Some(_)) => Err(AppError::bad_request(
            ErrorReason::ValidationError,
            "Tagihan bulanan (MONTHLY) tidak boleh mengisi dueMonth",
        )),
        (BillFrequency::Yearly, None) => Err(AppError::bad_request(
            ErrorReason::ValidationError,
            "Tagihan tahunan (YEARLY) wajib mengisi dueMonth (1 sampai 12)",
        )),
        (BillFrequency::Yearly, Some(m)) if !(1..=12).contains(&m) => Err(AppError::bad_request(
            ErrorReason::InvalidCalendarPeriod,
            "Bulan jatuh tempo tahunan (dueMonth) harus 1 sampai 12",
        )),
        _ => Ok(()),
    }
}
