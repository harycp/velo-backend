use rust_decimal::Decimal;
use uuid::Uuid;

use super::GoalUsecase;
use crate::{
    domain::{
        common::{trim_optional_string, WorkspaceAuthCtx},
        goal::{AllocateGoalEnvelopeRequest, GoalProgressView, SavingsGoalStatus},
    },
    modules::goal::ports::GoalStore,
    pkg::{
        error::{AppError, AppResult, ErrorReason},
        security::rbac::require_writer,
    },
};

impl<R: GoalStore> GoalUsecase<R> {
    pub async fn allocate_envelope(
        &self,
        ctx: &WorkspaceAuthCtx,
        goal_id: Uuid,
        req: AllocateGoalEnvelopeRequest,
    ) -> AppResult<GoalProgressView> {
        // 1. Enforce writer RBAC and reject negative virtual envelope amounts.
        require_writer(ctx)?;
        if req.allocated_amount < Decimal::ZERO {
            return Err(AppError::bad_request(
                ErrorReason::ValidationError,
                "Nominal alokasi amplop virtual tidak boleh bernilai negatif",
            ));
        }

        // 2. Verify target goal exists inside ctx.workspace_id and is not archived.
        let Some(goal) = self.repo.find_goal_by_id(ctx.workspace_id, goal_id).await? else {
            return Err(AppError::not_found(
                ErrorReason::NotFound,
                "Target tabungan tidak ditemukan pada Workspace ini",
            ));
        };
        if goal.status == SavingsGoalStatus::Archived {
            return Err(AppError::unprocessable(
                ErrorReason::ValidationError,
                "Target tabungan yang sudah diarsipkan tidak dapat menerima alokasi dana",
                None,
            ));
        }

        // 3. Atomically lock the bank account row (`FOR UPDATE`), enforce
        //    `SUM(allocated_amount on account X) <= X.cached_balance`, and upsert/delete envelope.
        self.repo
            .upsert_allocation_atomic(
                ctx.workspace_id,
                goal_id,
                req.account_id,
                req.allocated_amount,
                trim_optional_string(req.notes),
            )
            .await?;

        // 4. Return freshly computed GoalProgressView reflecting updated virtual envelopes.
        self.get_goal(ctx, goal_id).await
    }

    pub async fn remove_envelope(
        &self,
        ctx: &WorkspaceAuthCtx,
        goal_id: Uuid,
        account_id: Uuid,
    ) -> AppResult<GoalProgressView> {
        self.allocate_envelope(
            ctx,
            goal_id,
            AllocateGoalEnvelopeRequest {
                account_id,
                allocated_amount: Decimal::ZERO,
                notes: None,
            },
        )
        .await
    }
}
