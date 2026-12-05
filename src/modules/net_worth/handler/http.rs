//! Thin HTTP transport adapter for Net Worth, Manual Assets, Liabilities & Monthly Snapshots (`FIN-405`).
//! Zero SQL, zero Redis, zero business logic.

use axum::{
    extract::{Path, Query, State},
    routing::{get, patch, post},
    Json, Router,
};
use uuid::Uuid;

use crate::{
    domain::net_worth::{
        CreateLiabilityRequest, CreateManualAssetRequest, GetNetWorthQuery, IncludeArchivedQuery,
        Liability, ManualAsset, NetWorthSnapshot, NetWorthSummaryResponse, RecordSnapshotRequest,
        UpdateLiabilityRequest, UpdateManualAssetRequest,
    },
    modules::net_worth::usecase::{NetWorthStore, NetWorthUsecase},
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

pub fn routes<R: NetWorthStore, G: WorkspaceMembershipResolver>(
    usecase: NetWorthUsecase<R>,
    auth_guard: AuthGuardState,
    workspace_guard: WorkspaceGuardState<G>,
) -> Router {
    let router = Router::new()
        .route("/api/v1/net-worth", get(get_net_worth::<R>))
        .route("/api/v1/net-worth/snapshots", post(record_snapshot::<R>))
        .route(
            "/api/v1/net-worth/manual-assets",
            get(list_manual_assets::<R>).post(create_manual_asset::<R>),
        )
        .route(
            "/api/v1/net-worth/manual-assets/{asset_id}",
            patch(update_manual_asset::<R>).delete(archive_manual_asset::<R>),
        )
        .route(
            "/api/v1/net-worth/liabilities",
            get(list_liabilities::<R>).post(create_liability::<R>),
        )
        .route(
            "/api/v1/net-worth/liabilities/{liability_id}",
            patch(update_liability::<R>).delete(archive_liability::<R>),
        );
    mount_workspace_routes(router, usecase, auth_guard, workspace_guard)
}

async fn get_net_worth<R: NetWorthStore>(
    corr_id: CorrelationId,
    WorkspaceCtx(ctx): WorkspaceCtx,
    Query(query): Query<GetNetWorthQuery>,
    State(usecase): State<NetWorthUsecase<R>>,
) -> AppResult<ApiResponse<NetWorthSummaryResponse>> {
    let summary = usecase.get_net_worth(&ctx, query).await?;
    Ok(ApiResponse::ok(
        summary,
        "Ringkasan kekayaan bersih (Net Worth) berhasil diambil",
        corr_id.as_str(),
    ))
}

async fn record_snapshot<R: NetWorthStore>(
    corr_id: CorrelationId,
    WorkspaceCtx(ctx): WorkspaceCtx,
    State(usecase): State<NetWorthUsecase<R>>,
    body: Option<Json<RecordSnapshotRequest>>,
) -> AppResult<ApiResponse<NetWorthSnapshot>> {
    let req = body.map(|Json(v)| v).unwrap_or_default();
    let snap = usecase.record_snapshot(&ctx, req).await?;
    Ok(ApiResponse::ok(
        snap,
        "Snapshot bulanan kekayaan bersih berhasil direkam",
        corr_id.as_str(),
    ))
}

async fn list_manual_assets<R: NetWorthStore>(
    corr_id: CorrelationId,
    WorkspaceCtx(ctx): WorkspaceCtx,
    Query(query): Query<IncludeArchivedQuery>,
    State(usecase): State<NetWorthUsecase<R>>,
) -> AppResult<ApiResponse<Vec<ManualAsset>>> {
    let items = usecase.list_manual_assets(&ctx, query).await?;
    Ok(ApiResponse::ok(
        items,
        "Daftar aset manual berhasil diambil",
        corr_id.as_str(),
    ))
}

async fn create_manual_asset<R: NetWorthStore>(
    corr_id: CorrelationId,
    WorkspaceCtx(ctx): WorkspaceCtx,
    State(usecase): State<NetWorthUsecase<R>>,
    ValidatedJson(req): ValidatedJson<CreateManualAssetRequest>,
) -> AppResult<ApiResponse<ManualAsset>> {
    let created = usecase.create_manual_asset(&ctx, req).await?;
    Ok(ApiResponse::created(
        created,
        "Aset manual berhasil ditambahkan",
        corr_id.as_str(),
    ))
}

async fn update_manual_asset<R: NetWorthStore>(
    corr_id: CorrelationId,
    WorkspaceCtx(ctx): WorkspaceCtx,
    Path(asset_id): Path<Uuid>,
    State(usecase): State<NetWorthUsecase<R>>,
    ValidatedJson(req): ValidatedJson<UpdateManualAssetRequest>,
) -> AppResult<ApiResponse<ManualAsset>> {
    let updated = usecase.update_manual_asset(&ctx, asset_id, req).await?;
    Ok(ApiResponse::ok(
        updated,
        "Aset manual berhasil diperbarui",
        corr_id.as_str(),
    ))
}

async fn archive_manual_asset<R: NetWorthStore>(
    corr_id: CorrelationId,
    WorkspaceCtx(ctx): WorkspaceCtx,
    Path(asset_id): Path<Uuid>,
    State(usecase): State<NetWorthUsecase<R>>,
) -> AppResult<ApiResponse<serde_json::Value>> {
    usecase.archive_manual_asset(&ctx, asset_id).await?;
    Ok(ApiResponse::ok(
        serde_json::json!({ "archived": true }),
        "Aset manual berhasil diarsipkan",
        corr_id.as_str(),
    ))
}

async fn list_liabilities<R: NetWorthStore>(
    corr_id: CorrelationId,
    WorkspaceCtx(ctx): WorkspaceCtx,
    Query(query): Query<IncludeArchivedQuery>,
    State(usecase): State<NetWorthUsecase<R>>,
) -> AppResult<ApiResponse<Vec<Liability>>> {
    let items = usecase.list_liabilities(&ctx, query).await?;
    Ok(ApiResponse::ok(
        items,
        "Daftar kewajiban & cicilan berhasil diambil",
        corr_id.as_str(),
    ))
}

async fn create_liability<R: NetWorthStore>(
    corr_id: CorrelationId,
    WorkspaceCtx(ctx): WorkspaceCtx,
    State(usecase): State<NetWorthUsecase<R>>,
    ValidatedJson(req): ValidatedJson<CreateLiabilityRequest>,
) -> AppResult<ApiResponse<Liability>> {
    let created = usecase.create_liability(&ctx, req).await?;
    Ok(ApiResponse::created(
        created,
        "Kewajiban/utang berhasil ditambahkan",
        corr_id.as_str(),
    ))
}

async fn update_liability<R: NetWorthStore>(
    corr_id: CorrelationId,
    WorkspaceCtx(ctx): WorkspaceCtx,
    Path(liability_id): Path<Uuid>,
    State(usecase): State<NetWorthUsecase<R>>,
    ValidatedJson(req): ValidatedJson<UpdateLiabilityRequest>,
) -> AppResult<ApiResponse<Liability>> {
    let updated = usecase.update_liability(&ctx, liability_id, req).await?;
    Ok(ApiResponse::ok(
        updated,
        "Kewajiban/utang berhasil diperbarui",
        corr_id.as_str(),
    ))
}

async fn archive_liability<R: NetWorthStore>(
    corr_id: CorrelationId,
    WorkspaceCtx(ctx): WorkspaceCtx,
    Path(liability_id): Path<Uuid>,
    State(usecase): State<NetWorthUsecase<R>>,
) -> AppResult<ApiResponse<serde_json::Value>> {
    usecase.archive_liability(&ctx, liability_id).await?;
    Ok(ApiResponse::ok(
        serde_json::json!({ "archived": true }),
        "Kewajiban/utang berhasil diarsipkan",
        corr_id.as_str(),
    ))
}
