//! Thin HTTP transport adapter for Core Ledger Transactions (`INCOME`, `EXPENSE`, `TRANSFER`, `BALANCE_ADJUSTMENT`).
//! Zero SQL, zero Redis, zero business logic.

use axum::{
    extract::{Path, Query, State},
    http::HeaderMap,
    routing::{get, post},
    Router,
};
use uuid::Uuid;

use crate::{
    domain::transaction::{
        BulkCategorizeRequest, BulkCategorizeResponse, CreateRefundRequest,
        CreateSplitTransactionRequest, CreateTransactionRequest, ListTransactionsQuery,
        ReimbursementSettlementResponse, SettleReimbursementRequest, SplitTransactionResponse,
        Transaction, TransactionListItem, TransactionSplit, UpdateTransactionRequest,
    },
    modules::transaction::usecase::{TransactionStore, TransactionUsecase},
    pkg::{
        constants::HEADER_IDEMPOTENCY_KEY,
        error::AppResult,
        middleware::{
            mount_workspace_routes, AuthGuardState, CorrelationId, WorkspaceCtx,
            WorkspaceGuardState, WorkspaceMembershipResolver,
        },
        response::ApiResponse,
        validator::ValidatedJson,
    },
};

pub fn routes<R: TransactionStore, G: WorkspaceMembershipResolver>(
    usecase: TransactionUsecase<R>,
    auth_guard: AuthGuardState,
    workspace_guard: WorkspaceGuardState<G>,
) -> Router {
    let router = Router::new()
        .route(
            "/api/v1/transactions",
            get(list_transactions::<R>).post(create_transaction::<R>),
        )
        .route("/api/v1/transactions/refund", post(create_refund::<R>))
        .route(
            "/api/v1/transactions/split",
            post(create_split_transaction::<R>),
        )
        .route(
            "/api/v1/transactions/bulk-categorize",
            post(bulk_categorize::<R>),
        )
        .route(
            "/api/v1/transactions/{transaction_id}",
            get(get_transaction::<R>)
                .patch(update_transaction::<R>)
                .delete(delete_transaction::<R>),
        )
        .route(
            "/api/v1/transactions/{transaction_id}/splits",
            get(list_transaction_splits::<R>),
        )
        .route(
            "/api/v1/transactions/{transaction_id}/settle-reimbursement",
            post(settle_reimbursement::<R>),
        );
    mount_workspace_routes(router, usecase, auth_guard, workspace_guard)
}

async fn create_transaction<R: TransactionStore>(
    corr_id: CorrelationId,
    headers: HeaderMap,
    WorkspaceCtx(ctx): WorkspaceCtx,
    State(usecase): State<TransactionUsecase<R>>,
    ValidatedJson(req): ValidatedJson<CreateTransactionRequest>,
) -> AppResult<ApiResponse<Transaction>> {
    let idempotency_key = headers
        .get(HEADER_IDEMPOTENCY_KEY)
        .and_then(|v| v.to_str().ok())
        .map(ToString::to_string);
    let created = usecase
        .create_transaction(&ctx, req, idempotency_key)
        .await?;
    Ok(ApiResponse::created(
        created,
        "Transaksi berhasil dicatat",
        corr_id.as_str(),
    ))
}

async fn get_transaction<R: TransactionStore>(
    corr_id: CorrelationId,
    WorkspaceCtx(ctx): WorkspaceCtx,
    Path(transaction_id): Path<Uuid>,
    State(usecase): State<TransactionUsecase<R>>,
) -> AppResult<ApiResponse<Transaction>> {
    let tx = usecase.get_transaction(&ctx, transaction_id).await?;
    Ok(ApiResponse::ok(
        tx,
        "Detail transaksi berhasil diambil",
        corr_id.as_str(),
    ))
}

async fn update_transaction<R: TransactionStore>(
    corr_id: CorrelationId,
    WorkspaceCtx(ctx): WorkspaceCtx,
    Path(transaction_id): Path<Uuid>,
    State(usecase): State<TransactionUsecase<R>>,
    ValidatedJson(req): ValidatedJson<UpdateTransactionRequest>,
) -> AppResult<ApiResponse<Transaction>> {
    let updated = usecase
        .update_transaction(&ctx, transaction_id, req)
        .await?;
    Ok(ApiResponse::ok(
        updated,
        "Transaksi berhasil diperbarui dan saldo rekening telah disesuaikan",
        corr_id.as_str(),
    ))
}

async fn delete_transaction<R: TransactionStore>(
    corr_id: CorrelationId,
    WorkspaceCtx(ctx): WorkspaceCtx,
    Path(transaction_id): Path<Uuid>,
    State(usecase): State<TransactionUsecase<R>>,
) -> AppResult<ApiResponse<serde_json::Value>> {
    usecase.delete_transaction(&ctx, transaction_id).await?;
    Ok(ApiResponse::ok(
        serde_json::json!({ "deleted": true }),
        "Transaksi berhasil dihapus dan saldo rekening telah dikembalikan",
        corr_id.as_str(),
    ))
}

async fn create_refund<R: TransactionStore>(
    corr_id: CorrelationId,
    WorkspaceCtx(ctx): WorkspaceCtx,
    State(usecase): State<TransactionUsecase<R>>,
    ValidatedJson(req): ValidatedJson<CreateRefundRequest>,
) -> AppResult<ApiResponse<Transaction>> {
    let refund = usecase.create_refund(&ctx, req).await?;
    Ok(ApiResponse::created(
        refund,
        "Transaksi refund (Contra-Expense) berhasil dicatat",
        corr_id.as_str(),
    ))
}

async fn create_split_transaction<R: TransactionStore>(
    corr_id: CorrelationId,
    WorkspaceCtx(ctx): WorkspaceCtx,
    State(usecase): State<TransactionUsecase<R>>,
    ValidatedJson(req): ValidatedJson<CreateSplitTransactionRequest>,
) -> AppResult<ApiResponse<SplitTransactionResponse>> {
    let split = usecase.create_split_transaction(&ctx, req).await?;
    Ok(ApiResponse::created(
        split,
        "Transaksi split berhasil dicatat secara atomik",
        corr_id.as_str(),
    ))
}

async fn list_transaction_splits<R: TransactionStore>(
    corr_id: CorrelationId,
    WorkspaceCtx(ctx): WorkspaceCtx,
    Path(transaction_id): Path<Uuid>,
    State(usecase): State<TransactionUsecase<R>>,
) -> AppResult<ApiResponse<Vec<TransactionSplit>>> {
    let splits = usecase
        .list_transaction_splits(&ctx, transaction_id)
        .await?;
    Ok(ApiResponse::ok(
        splits,
        "Rincian split transaksi berhasil diambil",
        corr_id.as_str(),
    ))
}

async fn settle_reimbursement<R: TransactionStore>(
    corr_id: CorrelationId,
    WorkspaceCtx(ctx): WorkspaceCtx,
    Path(transaction_id): Path<Uuid>,
    State(usecase): State<TransactionUsecase<R>>,
    ValidatedJson(req): ValidatedJson<SettleReimbursementRequest>,
) -> AppResult<ApiResponse<ReimbursementSettlementResponse>> {
    let settled = usecase
        .settle_reimbursement(&ctx, transaction_id, req)
        .await?;
    Ok(ApiResponse::created(
        settled,
        "Pelunasan talangan berhasil dicatat tanpa memalsukan pemasukan",
        corr_id.as_str(),
    ))
}

async fn list_transactions<R: TransactionStore>(
    corr_id: CorrelationId,
    WorkspaceCtx(ctx): WorkspaceCtx,
    Query(query): Query<ListTransactionsQuery>,
    State(usecase): State<TransactionUsecase<R>>,
) -> AppResult<ApiResponse<Vec<TransactionListItem>>> {
    let (items, meta) = usecase.list_transactions(&ctx, query).await?;
    Ok(ApiResponse::ok_paginated(
        items,
        meta,
        "Daftar transaksi berhasil diambil",
        corr_id.as_str(),
    ))
}

async fn bulk_categorize<R: TransactionStore>(
    corr_id: CorrelationId,
    WorkspaceCtx(ctx): WorkspaceCtx,
    State(usecase): State<TransactionUsecase<R>>,
    ValidatedJson(req): ValidatedJson<BulkCategorizeRequest>,
) -> AppResult<ApiResponse<BulkCategorizeResponse>> {
    let result = usecase.bulk_categorize(&ctx, req).await?;
    Ok(ApiResponse::ok(
        result,
        "Kategorisasi massal transaksi berhasil diproses",
        corr_id.as_str(),
    ))
}
