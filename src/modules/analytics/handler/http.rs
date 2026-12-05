//! Thin HTTP transport adapter for Executive Dashboard, Safe-to-Spend & 8 Financial Ratios (`FIN-501`).
//! Zero SQL, zero Redis, zero business logic.

use axum::{
    extract::{Query, State},
    routing::get,
    Router,
};

use crate::{
    domain::analytics::{
        AnalyticsPeriodQuery, ExecutiveDashboardResponse, FinancialRatiosResponse,
    },
    modules::{
        analytics::usecase::{AnalyticsStore, AnalyticsUsecase},
        bill::ports::BillStore,
        goal::ports::GoalStore,
        investment::ports::InvestmentStore,
        net_worth::ports::NetWorthStore,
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

pub fn routes<A, B, G, I, N, M>(
    usecase: AnalyticsUsecase<A, B, G, I, N>,
    auth_guard: AuthGuardState,
    workspace_guard: WorkspaceGuardState<M>,
) -> Router
where
    A: AnalyticsStore,
    B: BillStore,
    G: GoalStore,
    I: InvestmentStore,
    N: NetWorthStore,
    M: WorkspaceMembershipResolver,
{
    let router = Router::new()
        .route(
            "/api/v1/analytics/dashboard",
            get(get_dashboard::<A, B, G, I, N>),
        )
        .route("/api/v1/analytics/ratios", get(get_ratios::<A, B, G, I, N>));
    mount_workspace_routes(router, usecase, auth_guard, workspace_guard)
}

async fn get_dashboard<A, B, G, I, N>(
    corr_id: CorrelationId,
    WorkspaceCtx(ctx): WorkspaceCtx,
    Query(query): Query<AnalyticsPeriodQuery>,
    State(usecase): State<AnalyticsUsecase<A, B, G, I, N>>,
) -> AppResult<ApiResponse<ExecutiveDashboardResponse>>
where
    A: AnalyticsStore,
    B: BillStore,
    G: GoalStore,
    I: InvestmentStore,
    N: NetWorthStore,
{
    let dashboard = usecase.get_dashboard(&ctx, query).await?;
    Ok(ApiResponse::ok(
        dashboard,
        "Dashboard eksekutif berhasil dimuat",
        corr_id.as_str(),
    ))
}

async fn get_ratios<A, B, G, I, N>(
    corr_id: CorrelationId,
    WorkspaceCtx(ctx): WorkspaceCtx,
    Query(query): Query<AnalyticsPeriodQuery>,
    State(usecase): State<AnalyticsUsecase<A, B, G, I, N>>,
) -> AppResult<ApiResponse<FinancialRatiosResponse>>
where
    A: AnalyticsStore,
    B: BillStore,
    G: GoalStore,
    I: InvestmentStore,
    N: NetWorthStore,
{
    let ratios = usecase.get_financial_ratios(&ctx, query).await?;
    Ok(ApiResponse::ok(
        ratios,
        "Rasio kesehatan keuangan berhasil dihitung",
        corr_id.as_str(),
    ))
}
