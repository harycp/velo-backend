//! Thin HTTP transport adapter for Workspace-scoped Accounts, Multi-Pocket Hierarchy,
//! and Manual Balance Reconciliation. Zero SQL, zero Redis, zero business logic.

use axum::{
    extract::{Path, Query, State},
    middleware,
    routing::{get, post},
    Router,
};
use uuid::Uuid;

use crate::{
    domain::account::{
        Account, AccountListResponse, AccountReconciliation, CreateAccountRequest,
        ListAccountsQuery, ReconcileAccountRequest, UpdateAccountRequest,
    },
    modules::account::usecase::{AccountStore, AccountUsecase},
    pkg::{
        error::AppResult,
        middleware::{
            auth_guard::{auth_guard_middleware, AuthGuardState},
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

pub fn routes<R: AccountStore, G: WorkspaceMembershipResolver>(
    usecase: AccountUsecase<R>,
    auth_guard: AuthGuardState,
    workspace_guard: WorkspaceGuardState<G>,
) -> Router {
    Router::new()
        .route(
            "/api/v1/accounts",
            get(list_accounts::<R>).post(create_account::<R>),
        )
        .route(
            "/api/v1/accounts/{account_id}",
            get(get_account::<R>)
                .patch(update_account::<R>)
                .delete(archive_account::<R>),
        )
        .route(
            "/api/v1/accounts/{account_id}/reconcile",
            post(reconcile_balance::<R>),
        )
        .route(
            "/api/v1/accounts/{account_id}/reconciliations",
            get(list_reconciliations::<R>),
        )
        .route_layer(middleware::from_fn_with_state(
            workspace_guard,
            workspace_guard_middleware::<G>,
        ))
        .route_layer(middleware::from_fn_with_state(
            auth_guard,
            auth_guard_middleware,
        ))
        .with_state(usecase)
}

async fn list_accounts<R: AccountStore>(
    corr_id: CorrelationId,
    WorkspaceCtx(ctx): WorkspaceCtx,
    Query(query): Query<ListAccountsQuery>,
    State(usecase): State<AccountUsecase<R>>,
) -> AppResult<ApiResponse<AccountListResponse>> {
    let result = usecase.list_accounts(&ctx, query).await?;
    Ok(ApiResponse::ok(
        result,
        "Daftar rekening berhasil diambil",
        corr_id.as_str(),
    ))
}

async fn create_account<R: AccountStore>(
    corr_id: CorrelationId,
    WorkspaceCtx(ctx): WorkspaceCtx,
    State(usecase): State<AccountUsecase<R>>,
    ValidatedJson(req): ValidatedJson<CreateAccountRequest>,
) -> AppResult<ApiResponse<Account>> {
    let created = usecase.create_account(&ctx, req).await?;
    Ok(ApiResponse::created(
        created,
        "Rekening berhasil dibuat",
        corr_id.as_str(),
    ))
}

async fn get_account<R: AccountStore>(
    corr_id: CorrelationId,
    WorkspaceCtx(ctx): WorkspaceCtx,
    Path(account_id): Path<Uuid>,
    State(usecase): State<AccountUsecase<R>>,
) -> AppResult<ApiResponse<Account>> {
    let account = usecase.get_account(&ctx, account_id).await?;
    Ok(ApiResponse::ok(
        account,
        "Detail rekening berhasil diambil",
        corr_id.as_str(),
    ))
}

async fn update_account<R: AccountStore>(
    corr_id: CorrelationId,
    WorkspaceCtx(ctx): WorkspaceCtx,
    Path(account_id): Path<Uuid>,
    State(usecase): State<AccountUsecase<R>>,
    ValidatedJson(req): ValidatedJson<UpdateAccountRequest>,
) -> AppResult<ApiResponse<Account>> {
    let updated = usecase.update_account(&ctx, account_id, req).await?;
    Ok(ApiResponse::ok(
        updated,
        "Rekening berhasil diperbarui",
        corr_id.as_str(),
    ))
}

async fn archive_account<R: AccountStore>(
    corr_id: CorrelationId,
    WorkspaceCtx(ctx): WorkspaceCtx,
    Path(account_id): Path<Uuid>,
    State(usecase): State<AccountUsecase<R>>,
) -> AppResult<ApiResponse<serde_json::Value>> {
    usecase.archive_account(&ctx, account_id).await?;
    Ok(ApiResponse::ok(
        serde_json::json!({ "archived": true }),
        "Rekening berhasil diarsipkan",
        corr_id.as_str(),
    ))
}

async fn reconcile_balance<R: AccountStore>(
    corr_id: CorrelationId,
    WorkspaceCtx(ctx): WorkspaceCtx,
    Path(account_id): Path<Uuid>,
    State(usecase): State<AccountUsecase<R>>,
    ValidatedJson(req): ValidatedJson<ReconcileAccountRequest>,
) -> AppResult<ApiResponse<AccountReconciliation>> {
    let rec = usecase.reconcile_balance(&ctx, account_id, req).await?;
    Ok(ApiResponse::created(
        rec,
        "Rekonsiliasi saldo rekening berhasil dicatat",
        corr_id.as_str(),
    ))
}

async fn list_reconciliations<R: AccountStore>(
    corr_id: CorrelationId,
    WorkspaceCtx(ctx): WorkspaceCtx,
    Path(account_id): Path<Uuid>,
    State(usecase): State<AccountUsecase<R>>,
) -> AppResult<ApiResponse<Vec<AccountReconciliation>>> {
    let history = usecase.list_reconciliations(&ctx, account_id).await?;
    Ok(ApiResponse::ok(
        history,
        "Riwayat rekonsiliasi saldo berhasil diambil",
        corr_id.as_str(),
    ))
}
