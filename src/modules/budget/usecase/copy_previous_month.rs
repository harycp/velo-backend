use std::collections::HashSet;

use uuid::Uuid;

use super::BudgetUsecase;
use crate::domain::budget::{CopyPreviousBudgetsRequest, CopyPreviousBudgetsResponse};
use crate::domain::category::CategoryKind;
use crate::domain::common::WorkspaceAuthCtx;
use crate::modules::budget::ports::{BudgetStore, UpsertBudgetRecord};
use crate::pkg::error::{AppError, AppResult, ErrorReason};
use crate::pkg::security::rbac;
use crate::pkg::time::calendar;

impl<R: BudgetStore> BudgetUsecase<R> {
    pub async fn copy_previous_month(
        &self,
        ctx: &WorkspaceAuthCtx,
        raw_target_period: &str,
        req: CopyPreviousBudgetsRequest,
    ) -> AppResult<CopyPreviousBudgetsResponse> {
        // 1. Enforce writer RBAC and resolve both target and immediately preceding YYYY-MM periods.
        rbac::require_writer(ctx)?;
        let (year, month, _, _) = calendar::parse_period_month(raw_target_period)?;
        let target_period_month = calendar::format_period_month(year, month);
        let (_, _, source_period_month) = calendar::previous_period_month(year, month)?;

        // 2. Load previous month budgets and verify there is at least one ceiling to copy.
        let prev_budgets = self
            .repo
            .list_monthly_budgets(ctx.workspace_id, &source_period_month)
            .await?;
        if prev_budgets.is_empty() {
            return Err(AppError::not_found(
                ErrorReason::NotFound,
                format!("Tidak ada anggaran pada bulan sebelumnya ({source_period_month}) untuk disalin"),
            ));
        }

        // 3. Filter strictly to currently active EXPENSE categories and honor overwrite_existing flag.
        let active_expense_ids: HashSet<Uuid> = self
            .repo
            .list_workspace_categories(ctx.workspace_id)
            .await?
            .into_iter()
            .filter(|c| c.archived_at.is_none() && c.kind == CategoryKind::Expense)
            .map(|c| c.id)
            .collect();

        let overwrite = req.overwrite_existing.unwrap_or(false);
        let existing_target_ids: HashSet<Uuid> = if overwrite {
            HashSet::new()
        } else {
            self.repo
                .list_monthly_budgets(ctx.workspace_id, &target_period_month)
                .await?
                .into_iter()
                .map(|b| b.category_id)
                .collect()
        };

        let mut to_upsert = Vec::new();
        let mut skipped_existing_count: usize = 0;

        for prev in prev_budgets {
            if !active_expense_ids.contains(&prev.category_id) {
                continue;
            }
            if existing_target_ids.contains(&prev.category_id) {
                skipped_existing_count = skipped_existing_count.saturating_add(1);
                continue;
            }
            to_upsert.push(UpsertBudgetRecord {
                id: Uuid::now_v7(),
                workspace_id: ctx.workspace_id,
                category_id: prev.category_id,
                period_month: target_period_month.clone(),
                planned_amount: prev.planned_amount,
                notes: prev.notes,
                created_by: ctx.user_id,
            });
        }

        // 4. Bulk upsert copied ceilings into target_period_month; source month stays immutable.
        let copied_count = to_upsert.len();
        if !to_upsert.is_empty() {
            let _ = self
                .repo
                .upsert_monthly_budgets(ctx.workspace_id, &to_upsert)
                .await?;
        }

        Ok(CopyPreviousBudgetsResponse {
            source_period_month,
            target_period_month,
            copied_count,
            skipped_existing_count,
        })
    }
}
