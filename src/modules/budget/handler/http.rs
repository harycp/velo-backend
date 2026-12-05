//! Thin HTTP transport adapter for Monthly Budgets, Copy-Previous & Burn-Rate Pacing (`FIN-401`).
//! Zero SQL, zero Redis, zero business logic.

use axum::{
    extract::{Path, State},
    routing::{delete, get, post},
    Json, Router,
};
use uuid::Uuid;

use crate::{
    domain::budget::{
        CopyPreviousBudgetsRequest, CopyPreviousBudgetsResponse, MonthlyBudget,
        MonthlyBudgetSummaryResponse, UpsertMonthlyBudgetsRequest,
    },
    modules::budget::usecase::{BudgetStore, BudgetUsecase},
    pkg::{
        error::AppResult,
        middleware::{
            mount_workspace_routes, AuthGuardState, CorrelationId, WorkspaceCtx,
            WorkspaceGuardState, WorkspaceMembershipResolver,
        },
        response::ApiResponse,
        validator::ValidatedJson,
    },
};

pub fn routes<R: BudgetStore, G: WorkspaceMembershipResolver>(
    usecase: BudgetUsecase<R>,
    auth_guard: AuthGuardState,
    workspace_guard: WorkspaceGuardState<G>,
) -> Router {
    let router = Router::new()
        .route(
            "/api/v1/budgets/{period_month}",
            get(get_budget_summary::<R>).put(upsert_budgets::<R>),
        )
        .route(
            "/api/v1/budgets/{period_month}/{category_id}",
            delete(delete_budget_item::<R>),
        )
        .route(
            "/api/v1/budgets/{period_month}/copy-previous",
            post(copy_previous_month::<R>),
        );
    mount_workspace_routes(router, usecase, auth_guard, workspace_guard)
}

async fn get_budget_summary<R: BudgetStore>(
    corr_id: CorrelationId,
    WorkspaceCtx(ctx): WorkspaceCtx,
    Path(period_month): Path<String>,
    State(usecase): State<BudgetUsecase<R>>,
) -> AppResult<ApiResponse<MonthlyBudgetSummaryResponse>> {
    let summary = usecase.get_budget_summary(&ctx, &period_month).await?;
    Ok(ApiResponse::ok(
        summary,
        "Ringkasan anggaran bulanan berhasil diambil",
        corr_id.as_str(),
    ))
}

async fn upsert_budgets<R: BudgetStore>(
    corr_id: CorrelationId,
    WorkspaceCtx(ctx): WorkspaceCtx,
    Path(period_month): Path<String>,
    State(usecase): State<BudgetUsecase<R>>,
    ValidatedJson(req): ValidatedJson<UpsertMonthlyBudgetsRequest>,
) -> AppResult<ApiResponse<Vec<MonthlyBudget>>> {
    let updated = usecase.upsert_budgets(&ctx, &period_month, req).await?;
    Ok(ApiResponse::ok(
        updated,
        "Anggaran bulanan berhasil disimpan",
        corr_id.as_str(),
    ))
}

async fn delete_budget_item<R: BudgetStore>(
    corr_id: CorrelationId,
    WorkspaceCtx(ctx): WorkspaceCtx,
    Path((period_month, category_id)): Path<(String, Uuid)>,
    State(usecase): State<BudgetUsecase<R>>,
) -> AppResult<ApiResponse<serde_json::Value>> {
    usecase
        .delete_budget_item(&ctx, &period_month, category_id)
        .await?;
    Ok(ApiResponse::ok(
        serde_json::json!({ "deleted": true }),
        "Kategori anggaran bulanan berhasil dihapus",
        corr_id.as_str(),
    ))
}

async fn copy_previous_month<R: BudgetStore>(
    corr_id: CorrelationId,
    WorkspaceCtx(ctx): WorkspaceCtx,
    Path(period_month): Path<String>,
    State(usecase): State<BudgetUsecase<R>>,
    body: Option<Json<CopyPreviousBudgetsRequest>>,
) -> AppResult<ApiResponse<CopyPreviousBudgetsResponse>> {
    let req = body.map(|Json(v)| v).unwrap_or_default();
    let result = usecase
        .copy_previous_month(&ctx, &period_month, req)
        .await?;
    Ok(ApiResponse::ok(
        result,
        "Anggaran dari bulan sebelumnya berhasil disalin",
        corr_id.as_str(),
    ))
}
