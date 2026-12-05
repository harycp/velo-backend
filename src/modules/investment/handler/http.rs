//! Thin HTTP transport adapter for Investment Portfolio & Moving Average Trades (`FIN-404`).
//! Zero SQL, zero Redis, zero direct external market API calls on HTTP request paths.

use axum::{
    extract::{Path, Query, State},
    routing::{get, post},
    Router,
};
use uuid::Uuid;

use crate::{
    domain::investment::{
        CreateInvestmentAssetRequest, InvestmentAssetDetailResponse, InvestmentAssetValuation,
        InvestmentPortfolioResponse, ListInvestmentsQuery, RecordInvestmentTradeRequest,
        RecordTradeResponse, UpdateInvestmentAssetRequest,
    },
    modules::investment::usecase::{InvestmentStore, InvestmentUsecase},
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

pub fn routes<R: InvestmentStore, G: WorkspaceMembershipResolver>(
    usecase: InvestmentUsecase<R>,
    auth_guard: AuthGuardState,
    workspace_guard: WorkspaceGuardState<G>,
) -> Router {
    let router = Router::new()
        .route("/api/v1/investments", get(get_portfolio::<R>))
        .route("/api/v1/investments/assets", post(create_asset::<R>))
        .route(
            "/api/v1/investments/assets/{asset_id}",
            get(get_asset_detail::<R>)
                .patch(update_asset::<R>)
                .delete(archive_asset::<R>),
        )
        .route(
            "/api/v1/investments/assets/{asset_id}/trades",
            post(record_trade::<R>),
        );
    mount_workspace_routes(router, usecase, auth_guard, workspace_guard)
}

async fn get_portfolio<R: InvestmentStore>(
    corr_id: CorrelationId,
    WorkspaceCtx(ctx): WorkspaceCtx,
    Query(query): Query<ListInvestmentsQuery>,
    State(usecase): State<InvestmentUsecase<R>>,
) -> AppResult<ApiResponse<InvestmentPortfolioResponse>> {
    let portfolio = usecase.get_portfolio(&ctx, query).await?;
    Ok(ApiResponse::ok(
        portfolio,
        "Portofolio investasi berhasil diambil",
        corr_id.as_str(),
    ))
}

async fn create_asset<R: InvestmentStore>(
    corr_id: CorrelationId,
    WorkspaceCtx(ctx): WorkspaceCtx,
    State(usecase): State<InvestmentUsecase<R>>,
    ValidatedJson(req): ValidatedJson<CreateInvestmentAssetRequest>,
) -> AppResult<ApiResponse<InvestmentAssetValuation>> {
    let created = usecase.create_asset(&ctx, req).await?;
    Ok(ApiResponse::created(
        created,
        "Aset investasi berhasil ditambahkan",
        corr_id.as_str(),
    ))
}

async fn get_asset_detail<R: InvestmentStore>(
    corr_id: CorrelationId,
    WorkspaceCtx(ctx): WorkspaceCtx,
    Path(asset_id): Path<Uuid>,
    State(usecase): State<InvestmentUsecase<R>>,
) -> AppResult<ApiResponse<InvestmentAssetDetailResponse>> {
    let detail = usecase.get_asset_detail(&ctx, asset_id).await?;
    Ok(ApiResponse::ok(
        detail,
        "Detail aset investasi berhasil diambil",
        corr_id.as_str(),
    ))
}

async fn update_asset<R: InvestmentStore>(
    corr_id: CorrelationId,
    WorkspaceCtx(ctx): WorkspaceCtx,
    Path(asset_id): Path<Uuid>,
    State(usecase): State<InvestmentUsecase<R>>,
    ValidatedJson(req): ValidatedJson<UpdateInvestmentAssetRequest>,
) -> AppResult<ApiResponse<InvestmentAssetValuation>> {
    let updated = usecase.update_asset(&ctx, asset_id, req).await?;
    Ok(ApiResponse::ok(
        updated,
        "Aset investasi berhasil diperbarui",
        corr_id.as_str(),
    ))
}

async fn archive_asset<R: InvestmentStore>(
    corr_id: CorrelationId,
    WorkspaceCtx(ctx): WorkspaceCtx,
    Path(asset_id): Path<Uuid>,
    State(usecase): State<InvestmentUsecase<R>>,
) -> AppResult<ApiResponse<serde_json::Value>> {
    usecase.archive_asset(&ctx, asset_id).await?;
    Ok(ApiResponse::ok(
        serde_json::json!({ "archived": true }),
        "Aset investasi berhasil diarsipkan",
        corr_id.as_str(),
    ))
}

async fn record_trade<R: InvestmentStore>(
    corr_id: CorrelationId,
    WorkspaceCtx(ctx): WorkspaceCtx,
    Path(asset_id): Path<Uuid>,
    State(usecase): State<InvestmentUsecase<R>>,
    ValidatedJson(req): ValidatedJson<RecordInvestmentTradeRequest>,
) -> AppResult<ApiResponse<RecordTradeResponse>> {
    let recorded = usecase.record_trade(&ctx, asset_id, req).await?;
    Ok(ApiResponse::created(
        recorded,
        "Transaksi investasi berhasil dicatat",
        corr_id.as_str(),
    ))
}
