//! Thin HTTP transport adapter for 22-Check Data Quality & Reconciliation Diagnostics (`FIN-502`).
//! Zero SQL, zero Redis, zero business logic.

use axum::{extract::State, routing::get, Router};

use crate::{
    domain::diagnostic::DiagnosticsReportResponse,
    modules::{
        bill::ports::BillStore,
        budget::ports::BudgetStore,
        diagnostic::usecase::{DiagnosticStore, DiagnosticUsecase},
        goal::ports::GoalStore,
    },
    pkg::{
        error::AppResult,
        middleware::{
            mount_workspace_routes, AuthGuardState, CorrelationId, WorkspaceCtx,
            WorkspaceGuardState, WorkspaceMembershipResolver,
        },
        response::ApiResponse,
    },
};

pub fn routes<D, B, L, G, M>(
    usecase: DiagnosticUsecase<D, B, L, G>,
    auth_guard: AuthGuardState,
    workspace_guard: WorkspaceGuardState<M>,
) -> Router
where
    D: DiagnosticStore,
    B: BudgetStore,
    L: BillStore,
    G: GoalStore,
    M: WorkspaceMembershipResolver,
{
    let router = Router::new().route(
        "/api/v1/diagnostics/checks",
        get(run_health_checks::<D, B, L, G>),
    );
    mount_workspace_routes(router, usecase, auth_guard, workspace_guard)
}

async fn run_health_checks<D, B, L, G>(
    corr_id: CorrelationId,
    WorkspaceCtx(ctx): WorkspaceCtx,
    State(usecase): State<DiagnosticUsecase<D, B, L, G>>,
) -> AppResult<ApiResponse<DiagnosticsReportResponse>>
where
    D: DiagnosticStore,
    B: BudgetStore,
    L: BillStore,
    G: GoalStore,
{
    let report = usecase.run_health_checks(&ctx).await?;
    Ok(ApiResponse::ok(
        report,
        "Pemeriksaan kualitas data & integritas buku besar selesai dijalankan",
        corr_id.as_str(),
    ))
}
