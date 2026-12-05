//! Thin HTTP transport adapter for Multi-Tenant Workspace CRUD, RBAC Member Management,
//! and Financial Ratio Settings. Zero SQL, zero Redis, zero business logic.

use axum::{
    extract::{Path, State},
    middleware,
    routing::{get, patch},
    Router,
};
use uuid::Uuid;

use crate::{
    domain::workspace::{
        CreateWorkspaceRequest, InviteWorkspaceMemberRequest, UpdateWorkspaceMemberRoleRequest,
        UpdateWorkspaceRequest, UpdateWorkspaceSettingsRequest, Workspace, WorkspaceMember,
        WorkspaceSettings, WorkspaceSummaryResponse,
    },
    modules::workspace::usecase::{WorkspaceStore, WorkspaceUsecase},
    pkg::{
        error::AppResult,
        middleware::{
            auth_guard::{auth_guard_middleware, AuthGuardState, AuthUser},
            correlation_id::CorrelationId,
            workspace_guard::{
                workspace_guard_middleware, WorkspaceCtx, WorkspaceGuardState,
                WorkspaceMembershipResolver,
            },
        },
        response::ApiResponse,
        validator::ValidatedJson,
    },
};

pub fn routes<R: WorkspaceStore, G: WorkspaceMembershipResolver>(
    usecase: WorkspaceUsecase<R>,
    auth_guard: AuthGuardState,
    workspace_guard: WorkspaceGuardState<G>,
) -> Router {
    let user_level_routes = Router::new()
        .route(
            "/api/v1/workspaces",
            get(list_workspaces::<R>).post(create_workspace::<R>),
        )
        .route_layer(middleware::from_fn_with_state(
            auth_guard.clone(),
            auth_guard_middleware,
        ));

    // Axum runs outer layers first: auth_guard (outer) -> workspace_guard (inner) -> handler
    let workspace_scoped_routes = Router::new()
        .route(
            "/api/v1/workspaces/current",
            get(get_current_workspace::<R>)
                .patch(update_current_workspace::<R>)
                .delete(archive_current_workspace::<R>),
        )
        .route(
            "/api/v1/workspaces/current/settings",
            get(get_settings::<R>).patch(update_settings::<R>),
        )
        .route(
            "/api/v1/workspaces/current/members",
            get(list_members::<R>).post(invite_member::<R>),
        )
        .route(
            "/api/v1/workspaces/current/members/{member_user_id}",
            patch(update_member_role::<R>).delete(remove_member::<R>),
        )
        .route_layer(middleware::from_fn_with_state(
            workspace_guard,
            workspace_guard_middleware::<G>,
        ))
        .route_layer(middleware::from_fn_with_state(
            auth_guard,
            auth_guard_middleware,
        ));

    user_level_routes
        .merge(workspace_scoped_routes)
        .with_state(usecase)
}

async fn list_workspaces<R: WorkspaceStore>(
    corr_id: CorrelationId,
    AuthUser(auth_user): AuthUser,
    State(usecase): State<WorkspaceUsecase<R>>,
) -> AppResult<ApiResponse<Vec<WorkspaceSummaryResponse>>> {
    let list = usecase.list_user_workspaces(&auth_user).await?;
    Ok(ApiResponse::ok(
        list,
        "Daftar workspace berhasil diambil",
        corr_id.as_str(),
    ))
}

async fn create_workspace<R: WorkspaceStore>(
    corr_id: CorrelationId,
    AuthUser(auth_user): AuthUser,
    State(usecase): State<WorkspaceUsecase<R>>,
    ValidatedJson(req): ValidatedJson<CreateWorkspaceRequest>,
) -> AppResult<ApiResponse<WorkspaceSummaryResponse>> {
    let created = usecase.create_workspace(&auth_user, req).await?;
    Ok(ApiResponse::created(
        created,
        "Workspace baru berhasil dibuat beserta 20 kategori standar",
        corr_id.as_str(),
    ))
}

async fn get_current_workspace<R: WorkspaceStore>(
    corr_id: CorrelationId,
    WorkspaceCtx(ctx): WorkspaceCtx,
    State(usecase): State<WorkspaceUsecase<R>>,
) -> AppResult<ApiResponse<Workspace>> {
    let ws = usecase.get_current_workspace(&ctx).await?;
    Ok(ApiResponse::ok(
        ws,
        "Detail workspace berhasil diambil",
        corr_id.as_str(),
    ))
}

async fn update_current_workspace<R: WorkspaceStore>(
    corr_id: CorrelationId,
    WorkspaceCtx(ctx): WorkspaceCtx,
    State(usecase): State<WorkspaceUsecase<R>>,
    ValidatedJson(req): ValidatedJson<UpdateWorkspaceRequest>,
) -> AppResult<ApiResponse<Workspace>> {
    let updated = usecase.update_current_workspace(&ctx, req).await?;
    Ok(ApiResponse::ok(
        updated,
        "Workspace berhasil diperbarui",
        corr_id.as_str(),
    ))
}

async fn archive_current_workspace<R: WorkspaceStore>(
    corr_id: CorrelationId,
    WorkspaceCtx(ctx): WorkspaceCtx,
    State(usecase): State<WorkspaceUsecase<R>>,
) -> AppResult<ApiResponse<serde_json::Value>> {
    usecase.archive_current_workspace(&ctx).await?;
    Ok(ApiResponse::ok(
        serde_json::json!({ "archived": true }),
        "Workspace berhasil diarsipkan",
        corr_id.as_str(),
    ))
}

async fn get_settings<R: WorkspaceStore>(
    corr_id: CorrelationId,
    WorkspaceCtx(ctx): WorkspaceCtx,
    State(usecase): State<WorkspaceUsecase<R>>,
) -> AppResult<ApiResponse<WorkspaceSettings>> {
    let settings = usecase.get_settings(&ctx).await?;
    Ok(ApiResponse::ok(
        settings,
        "Pengaturan rasio keuangan berhasil diambil",
        corr_id.as_str(),
    ))
}

async fn update_settings<R: WorkspaceStore>(
    corr_id: CorrelationId,
    WorkspaceCtx(ctx): WorkspaceCtx,
    State(usecase): State<WorkspaceUsecase<R>>,
    ValidatedJson(req): ValidatedJson<UpdateWorkspaceSettingsRequest>,
) -> AppResult<ApiResponse<WorkspaceSettings>> {
    let updated = usecase.update_settings(&ctx, req).await?;
    Ok(ApiResponse::ok(
        updated,
        "Pengaturan rasio keuangan berhasil diperbarui",
        corr_id.as_str(),
    ))
}

async fn list_members<R: WorkspaceStore>(
    corr_id: CorrelationId,
    WorkspaceCtx(ctx): WorkspaceCtx,
    State(usecase): State<WorkspaceUsecase<R>>,
) -> AppResult<ApiResponse<Vec<WorkspaceMember>>> {
    let members = usecase.list_members(&ctx).await?;
    Ok(ApiResponse::ok(
        members,
        "Daftar anggota workspace berhasil diambil",
        corr_id.as_str(),
    ))
}

async fn invite_member<R: WorkspaceStore>(
    corr_id: CorrelationId,
    WorkspaceCtx(ctx): WorkspaceCtx,
    State(usecase): State<WorkspaceUsecase<R>>,
    ValidatedJson(req): ValidatedJson<InviteWorkspaceMemberRequest>,
) -> AppResult<ApiResponse<WorkspaceMember>> {
    let member = usecase.invite_member(&ctx, req).await?;
    Ok(ApiResponse::created(
        member,
        "Anggota baru berhasil ditambahkan ke workspace",
        corr_id.as_str(),
    ))
}

async fn update_member_role<R: WorkspaceStore>(
    corr_id: CorrelationId,
    WorkspaceCtx(ctx): WorkspaceCtx,
    Path(member_user_id): Path<Uuid>,
    State(usecase): State<WorkspaceUsecase<R>>,
    ValidatedJson(req): ValidatedJson<UpdateWorkspaceMemberRoleRequest>,
) -> AppResult<ApiResponse<WorkspaceMember>> {
    let updated = usecase
        .update_member_role(&ctx, member_user_id, req)
        .await?;
    Ok(ApiResponse::ok(
        updated,
        "Peran anggota workspace berhasil diperbarui",
        corr_id.as_str(),
    ))
}

async fn remove_member<R: WorkspaceStore>(
    corr_id: CorrelationId,
    WorkspaceCtx(ctx): WorkspaceCtx,
    Path(member_user_id): Path<Uuid>,
    State(usecase): State<WorkspaceUsecase<R>>,
) -> AppResult<ApiResponse<serde_json::Value>> {
    usecase.remove_member(&ctx, member_user_id).await?;
    Ok(ApiResponse::ok(
        serde_json::json!({ "removed": true }),
        "Anggota berhasil dihapus dari workspace",
        corr_id.as_str(),
    ))
}
