use std::collections::{HashMap, HashSet};

use rust_decimal::Decimal;
use uuid::Uuid;

use super::BudgetUsecase;
use crate::{
    domain::{
        budget::{MonthlyBudget, UpsertMonthlyBudgetsRequest},
        category::CategoryKind,
        common::{trim_optional_string, WorkspaceAuthCtx},
    },
    modules::budget::ports::{BudgetStore, UpsertBudgetRecord},
    pkg::{
        error::{AppError, AppResult, ErrorReason},
        security::rbac::require_writer,
        time::calendar::{format_period_month, parse_period_month},
    },
};

impl<R: BudgetStore> BudgetUsecase<R> {
    pub async fn upsert_budgets(
        &self,
        ctx: &WorkspaceAuthCtx,
        raw_period_month: &str,
        req: UpsertMonthlyBudgetsRequest,
    ) -> AppResult<Vec<MonthlyBudget>> {
        // 1. Enforce writer RBAC permission and canonical YYYY-MM period format.
        require_writer(ctx)?;
        let (year, month, _, _) = parse_period_month(raw_period_month)?;
        let period_month = format_period_month(year, month);

        // 2. Reject duplicate category entries within the same batch payload and negative ceilings.
        let mut seen_categories = HashSet::with_capacity(req.items.len());
        for item in &req.items {
            if !seen_categories.insert(item.category_id) {
                return Err(AppError::conflict(
                    ErrorReason::DuplicateMonthlyBudgetCategory,
                    "Kategori yang sama tidak boleh muncul lebih dari satu kali dalam satu bulan anggaran",
                ));
            }
            if item.planned_amount < Decimal::ZERO {
                return Err(AppError::bad_request(
                    ErrorReason::ValidationError,
                    "Plafon anggaran (plannedAmount) tidak boleh bernilai negatif",
                ));
            }
        }

        // 3. Verify every referenced category belongs to this workspace, is active, and is EXPENSE.
        let categories = self
            .repo
            .list_workspace_categories(ctx.workspace_id)
            .await?;
        let cat_map: HashMap<Uuid, _> = categories.into_iter().map(|c| (c.id, c)).collect();

        let mut records = Vec::with_capacity(req.items.len());
        for item in req.items {
            let Some(category) = cat_map.get(&item.category_id) else {
                return Err(AppError::not_found(
                    ErrorReason::NotFound,
                    "Kategori anggaran tidak ditemukan pada Workspace ini",
                ));
            };
            if category.archived_at.is_some() {
                return Err(AppError::unprocessable(
                    ErrorReason::ValidationError,
                    format!(
                        "Kategori '{}' sudah diarsipkan dan tidak dapat diberi anggaran baru",
                        category.name
                    ),
                    None,
                ));
            }
            if category.kind != CategoryKind::Expense {
                return Err(AppError::unprocessable(
                    ErrorReason::CategoryKindMismatch,
                    format!(
                        "Kategori '{}' bertipe INCOME; anggaran bulanan hanya berlaku untuk kategori EXPENSE",
                        category.name
                    ),
                    None,
                ));
            }

            records.push(UpsertBudgetRecord {
                id: Uuid::now_v7(),
                workspace_id: ctx.workspace_id,
                category_id: item.category_id,
                period_month: period_month.clone(),
                planned_amount: item.planned_amount,
                notes: trim_optional_string(item.notes),
                created_by: ctx.user_id,
            });
        }

        // 4. Persist all category ceilings atomically for this isolated period_month.
        self.repo
            .upsert_monthly_budgets(ctx.workspace_id, &records)
            .await
    }

    pub async fn delete_budget_item(
        &self,
        ctx: &WorkspaceAuthCtx,
        raw_period_month: &str,
        category_id: Uuid,
    ) -> AppResult<()> {
        // 1. Enforce writer RBAC permission and canonical YYYY-MM period format.
        require_writer(ctx)?;
        let (year, month, _, _) = parse_period_month(raw_period_month)?;
        let period_month = format_period_month(year, month);

        // 2. Delete only the targeted period_month row without touching other months.
        let deleted = self
            .repo
            .delete_monthly_budget(ctx.workspace_id, &period_month, category_id)
            .await?;
        if !deleted {
            return Err(AppError::not_found(
                ErrorReason::NotFound,
                "Anggaran kategori pada periode tersebut tidak ditemukan",
            ));
        }

        Ok(())
    }
}
