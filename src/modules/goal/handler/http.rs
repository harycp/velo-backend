//! Thin HTTP transport adapter for Savings Goals & Virtual Account Envelopes (`FIN-402`).
//! Zero SQL, zero Redis, zero business logic.

use axum::{
    extract::{Path, Query, State},
    routing::{delete, get, put},
    Router,
};
use uuid::Uuid;

use crate::{
    domain::goal::{
        AllocateGoalEnvelopeRequest, CreateGoalRequest, GoalListResponse, GoalProgressView,
        ListGoalsQuery, UpdateGoalRequest,
    },
    modules::goal::usecase::{GoalStore, GoalUsecase},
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

pub fn routes<R: GoalStore, G: WorkspaceMembershipResolver>(
    usecase: GoalUsecase<R>,
    auth_guard: AuthGuardState,
    workspace_guard: WorkspaceGuardState<G>,
) -> Router {
    let router = Router::new()
        .route("/api/v1/goals", get(list_goals::<R>).post(create_goal::<R>))
        .route(
            "/api/v1/goals/{goal_id}",
            get(get_goal::<R>)
                .patch(update_goal::<R>)
                .delete(archive_goal::<R>),
        )
        .route(
            "/api/v1/goals/{goal_id}/allocations",
            put(allocate_envelope::<R>),
        )
        .route(
            "/api/v1/goals/{goal_id}/allocations/{account_id}",
            delete(remove_envelope::<R>),
        );
    mount_workspace_routes(router, usecase, auth_guard, workspace_guard)
}

async fn list_goals<R: GoalStore>(
    corr_id: CorrelationId,
    WorkspaceCtx(ctx): WorkspaceCtx,
    Query(query): Query<ListGoalsQuery>,
    State(usecase): State<GoalUsecase<R>>,
) -> AppResult<ApiResponse<GoalListResponse>> {
    let result = usecase.list_goals(&ctx, query).await?;
    Ok(ApiResponse::ok(
        result,
        "Daftar target tabungan berhasil diambil",
        corr_id.as_str(),
    ))
}

async fn create_goal<R: GoalStore>(
    corr_id: CorrelationId,
    WorkspaceCtx(ctx): WorkspaceCtx,
    State(usecase): State<GoalUsecase<R>>,
    ValidatedJson(req): ValidatedJson<CreateGoalRequest>,
) -> AppResult<ApiResponse<GoalProgressView>> {
    let created = usecase.create_goal(&ctx, req).await?;
    Ok(ApiResponse::created(
        created,
        "Target tabungan berhasil dibuat",
        corr_id.as_str(),
    ))
}

async fn get_goal<R: GoalStore>(
    corr_id: CorrelationId,
    WorkspaceCtx(ctx): WorkspaceCtx,
    Path(goal_id): Path<Uuid>,
    State(usecase): State<GoalUsecase<R>>,
) -> AppResult<ApiResponse<GoalProgressView>> {
    let goal = usecase.get_goal(&ctx, goal_id).await?;
    Ok(ApiResponse::ok(
        goal,
        "Detail target tabungan berhasil diambil",
        corr_id.as_str(),
    ))
}

async fn update_goal<R: GoalStore>(
    corr_id: CorrelationId,
    WorkspaceCtx(ctx): WorkspaceCtx,
    Path(goal_id): Path<Uuid>,
    State(usecase): State<GoalUsecase<R>>,
    ValidatedJson(req): ValidatedJson<UpdateGoalRequest>,
) -> AppResult<ApiResponse<GoalProgressView>> {
    let updated = usecase.update_goal(&ctx, goal_id, req).await?;
    Ok(ApiResponse::ok(
        updated,
        "Target tabungan berhasil diperbarui",
        corr_id.as_str(),
    ))
}

async fn archive_goal<R: GoalStore>(
    corr_id: CorrelationId,
    WorkspaceCtx(ctx): WorkspaceCtx,
    Path(goal_id): Path<Uuid>,
    State(usecase): State<GoalUsecase<R>>,
) -> AppResult<ApiResponse<serde_json::Value>> {
    usecase.archive_goal(&ctx, goal_id).await?;
    Ok(ApiResponse::ok(
        serde_json::json!({ "archived": true }),
        "Target tabungan berhasil diarsipkan dan alokasi amplop dilepaskan",
        corr_id.as_str(),
    ))
}

async fn allocate_envelope<R: GoalStore>(
    corr_id: CorrelationId,
    WorkspaceCtx(ctx): WorkspaceCtx,
    Path(goal_id): Path<Uuid>,
    State(usecase): State<GoalUsecase<R>>,
    ValidatedJson(req): ValidatedJson<AllocateGoalEnvelopeRequest>,
) -> AppResult<ApiResponse<GoalProgressView>> {
    let updated = usecase.allocate_envelope(&ctx, goal_id, req).await?;
    Ok(ApiResponse::ok(
        updated,
        "Alokasi amplop virtual berhasil diperbarui",
        corr_id.as_str(),
    ))
}

async fn remove_envelope<R: GoalStore>(
    corr_id: CorrelationId,
    WorkspaceCtx(ctx): WorkspaceCtx,
    Path((goal_id, account_id)): Path<(Uuid, Uuid)>,
    State(usecase): State<GoalUsecase<R>>,
) -> AppResult<ApiResponse<GoalProgressView>> {
    let updated = usecase.remove_envelope(&ctx, goal_id, account_id).await?;
    Ok(ApiResponse::ok(
        updated,
        "Alokasi amplop virtual berhasil dilepaskan",
        corr_id.as_str(),
    ))
}
