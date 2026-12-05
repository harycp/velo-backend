//! Thin HTTP transport adapter for Recurring Bills, Auto-Paid Matcher & Shadow Subscriptions (`FIN-403`).
//! Zero SQL, zero Redis, zero business logic.

use axum::{
    extract::{Path, Query, State},
    routing::get,
    Router,
};
use uuid::Uuid;

use crate::domain::bill::{
    BillScheduleResponse, CreateBillRequest, ListBillsQuery, RecurringBill,
    ShadowSubscriptionsResponse, UpdateBillRequest,
};
use crate::modules::bill::usecase::{BillStore, BillUsecase};
use crate::pkg::error::AppResult;
use crate::pkg::middleware::{
    mount_workspace_routes, AuthGuardState, CorrelationId, WorkspaceCtx, WorkspaceGuardState,
    WorkspaceMembershipResolver,
};
use crate::pkg::response::ApiResponse;
use crate::pkg::validator::ValidatedJson;

pub fn routes<R: BillStore, G: WorkspaceMembershipResolver>(
    usecase: BillUsecase<R>,
    auth_guard: AuthGuardState,
    workspace_guard: WorkspaceGuardState<G>,
) -> Router {
    let router = Router::new()
        .route("/api/v1/bills", get(list_bills::<R>).post(create_bill::<R>))
        .route(
            "/api/v1/bills/shadow-subscriptions",
            get(detect_subscriptions::<R>),
        )
        .route(
            "/api/v1/bills/{bill_id}",
            get(get_bill::<R>)
                .patch(update_bill::<R>)
                .delete(deactivate_bill::<R>),
        );
    mount_workspace_routes(router, usecase, auth_guard, workspace_guard)
}

async fn list_bills<R: BillStore>(
    corr_id: CorrelationId,
    WorkspaceCtx(ctx): WorkspaceCtx,
    Query(query): Query<ListBillsQuery>,
    State(usecase): State<BillUsecase<R>>,
) -> AppResult<ApiResponse<BillScheduleResponse>> {
    let schedule = usecase.list_bills(&ctx, query).await?;
    Ok(ApiResponse::ok(
        schedule,
        "Jadwal tagihan rutin berhasil diambil",
        corr_id.as_str(),
    ))
}

async fn detect_subscriptions<R: BillStore>(
    corr_id: CorrelationId,
    WorkspaceCtx(ctx): WorkspaceCtx,
    State(usecase): State<BillUsecase<R>>,
) -> AppResult<ApiResponse<ShadowSubscriptionsResponse>> {
    let report = usecase.detect_subscriptions(&ctx).await?;
    Ok(ApiResponse::ok(
        report,
        "Deteksi langganan tersembunyi & kenaikan harga berhasil dijalankan",
        corr_id.as_str(),
    ))
}

async fn create_bill<R: BillStore>(
    corr_id: CorrelationId,
    WorkspaceCtx(ctx): WorkspaceCtx,
    State(usecase): State<BillUsecase<R>>,
    ValidatedJson(req): ValidatedJson<CreateBillRequest>,
) -> AppResult<ApiResponse<RecurringBill>> {
    let created = usecase.create_bill(&ctx, req).await?;
    Ok(ApiResponse::created(
        created,
        "Tagihan rutin berhasil ditambahkan",
        corr_id.as_str(),
    ))
}

async fn get_bill<R: BillStore>(
    corr_id: CorrelationId,
    WorkspaceCtx(ctx): WorkspaceCtx,
    Path(bill_id): Path<Uuid>,
    State(usecase): State<BillUsecase<R>>,
) -> AppResult<ApiResponse<RecurringBill>> {
    let bill = usecase.get_bill(&ctx, bill_id).await?;
    Ok(ApiResponse::ok(
        bill,
        "Detail tagihan rutin berhasil diambil",
        corr_id.as_str(),
    ))
}

async fn update_bill<R: BillStore>(
    corr_id: CorrelationId,
    WorkspaceCtx(ctx): WorkspaceCtx,
    Path(bill_id): Path<Uuid>,
    State(usecase): State<BillUsecase<R>>,
    ValidatedJson(req): ValidatedJson<UpdateBillRequest>,
) -> AppResult<ApiResponse<RecurringBill>> {
    let updated = usecase.update_bill(&ctx, bill_id, req).await?;
    Ok(ApiResponse::ok(
        updated,
        "Tagihan rutin berhasil diperbarui",
        corr_id.as_str(),
    ))
}

async fn deactivate_bill<R: BillStore>(
    corr_id: CorrelationId,
    WorkspaceCtx(ctx): WorkspaceCtx,
    Path(bill_id): Path<Uuid>,
    State(usecase): State<BillUsecase<R>>,
) -> AppResult<ApiResponse<serde_json::Value>> {
    usecase.deactivate_bill(&ctx, bill_id).await?;
    Ok(ApiResponse::ok(
        serde_json::json!({ "deactivated": true }),
        "Tagihan rutin berhasil dinonaktifkan",
        corr_id.as_str(),
    ))
}
