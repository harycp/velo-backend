//! Thin HTTP transport adapter for Bank Statement Ingestion & Staging Workbench (`FIN-305`/`FIN-306`).
//! Zero SQL, zero Redis, zero business logic.
//! Route-level 10 MiB+ multipart body limit applies strictly to `POST /api/v1/imports/upload`
//! so standard JSON endpoints remain protected at `MAX_JSON_BODY_BYTES` (256 KiB).

use axum::{
    extract::{DefaultBodyLimit, Multipart, Path, Query, State},
    http::HeaderMap,
    routing::{get, patch, post},
    Router,
};
use secrecy::SecretString;
use uuid::Uuid;

use crate::{
    domain::statement_import::{
        CommitBatchRequest, CommitBatchResponse, DiscardBatchResponse, GetImportBatchQuery,
        UpdateStagingRowsRequest, UploadStatementResponse,
    },
    modules::statement_import::{
        ports::{ImportLockProvider, StatementImportStore},
        usecase::{upload_statement::UploadStatementInput, StatementImportUsecase},
    },
    pkg::{
        constants::{HEADER_IDEMPOTENCY_KEY, MAX_STATEMENT_UPLOAD_BYTES},
        error::{
            payload::{AppError, AppResult},
            reason::ErrorReason,
        },
        middleware::{
            mount_workspace_routes, AuthGuardState, CorrelationId, WorkspaceCtx,
            WorkspaceGuardState, WorkspaceMembershipResolver,
        },
        response::ApiResponse,
        validator::ValidatedJson,
    },
};

/// Allow 256 KiB of multipart boundary/metadata overhead on top of the 10 MiB statement file cap.
const MULTIPART_UPLOAD_BODY_LIMIT: usize = MAX_STATEMENT_UPLOAD_BYTES + 256 * 1024;

pub fn routes<R: StatementImportStore, L: ImportLockProvider, G: WorkspaceMembershipResolver>(
    usecase: StatementImportUsecase<R, L>,
    auth_guard: AuthGuardState,
    workspace_guard: WorkspaceGuardState<G>,
) -> Router {
    let upload_route = Router::new()
        .route("/api/v1/imports/upload", post(upload_statement::<R, L>))
        .layer(DefaultBodyLimit::max(MULTIPART_UPLOAD_BODY_LIMIT));

    let workbench_routes = Router::new()
        .route(
            "/api/v1/imports/{batch_id}",
            get(get_batch::<R, L>).delete(discard_batch::<R, L>),
        )
        .route(
            "/api/v1/imports/{batch_id}/rows",
            patch(update_staging_rows::<R, L>),
        )
        .route(
            "/api/v1/imports/{batch_id}/commit",
            post(commit_batch::<R, L>),
        );

    mount_workspace_routes(
        upload_route.merge(workbench_routes),
        usecase,
        auth_guard,
        workspace_guard,
    )
}

async fn upload_statement<R: StatementImportStore, L: ImportLockProvider>(
    corr_id: CorrelationId,
    WorkspaceCtx(ctx): WorkspaceCtx,
    State(usecase): State<StatementImportUsecase<R, L>>,
    mut multipart: Multipart,
) -> AppResult<ApiResponse<UploadStatementResponse>> {
    let mut raw_bytes: Option<Vec<u8>> = None;
    let mut filename = String::from("statement.pdf");
    let mut pdf_password: Option<SecretString> = None;
    let mut explicit_account_id: Option<Uuid> = None;

    while let Some(field) = multipart.next_field().await.map_err(|err| {
        AppError::bad_request(
            ErrorReason::BadRequest,
            format!("Gagal membaca payload multipart upload: {err}"),
        )
    })? {
        let field_name = field.name().unwrap_or_default().to_string();
        match field_name.as_str() {
            "file" => {
                if let Some(name) = field.file_name() {
                    filename = name.to_string();
                }
                let data = field.bytes().await.map_err(|_| {
                    AppError::payload_too_large("Ukuran file mutasi melebihi batas maksimum 10 MB")
                })?;
                raw_bytes = Some(data.to_vec());
            }
            "pdfPassword" | "pdf_password" => {
                let txt = field.text().await.map_err(|_| {
                    AppError::bad_request(ErrorReason::BadRequest, "Field pdfPassword tidak valid")
                })?;
                if !txt.is_empty() {
                    pdf_password = Some(SecretString::from(txt));
                }
            }
            "accountId" | "account_id" => {
                let txt = field.text().await.map_err(|_| {
                    AppError::bad_request(ErrorReason::BadRequest, "Field accountId tidak valid")
                })?;
                let trimmed = txt.trim();
                if !trimmed.is_empty() {
                    let parsed = Uuid::parse_str(trimmed).map_err(|_| {
                        AppError::bad_request(
                            ErrorReason::ValidationError,
                            "Format accountId harus berupa UUID yang valid",
                        )
                    })?;
                    explicit_account_id = Some(parsed);
                }
            }
            _ => {}
        }
    }

    let bytes = raw_bytes.ok_or_else(|| {
        AppError::bad_request(
            ErrorReason::ValidationError,
            "Field multipart `file` wajib disertakan",
        )
    })?;

    let staged = usecase
        .upload_statement(
            &ctx,
            UploadStatementInput {
                raw_bytes: bytes,
                filename,
                pdf_password,
                explicit_account_id,
            },
        )
        .await?;

    Ok(ApiResponse::created(
        staged,
        "Mutasi bank berhasil diekstrak dan masuk ke meja staging",
        corr_id.as_str(),
    ))
}

async fn get_batch<R: StatementImportStore, L: ImportLockProvider>(
    corr_id: CorrelationId,
    WorkspaceCtx(ctx): WorkspaceCtx,
    Path(batch_id): Path<Uuid>,
    Query(query): Query<GetImportBatchQuery>,
    State(usecase): State<StatementImportUsecase<R, L>>,
) -> AppResult<ApiResponse<UploadStatementResponse>> {
    let data = usecase
        .get_batch(&ctx, batch_id, query.needs_review)
        .await?;
    Ok(ApiResponse::ok(
        data,
        "Data meja staging mutasi berhasil diambil",
        corr_id.as_str(),
    ))
}

async fn update_staging_rows<R: StatementImportStore, L: ImportLockProvider>(
    corr_id: CorrelationId,
    WorkspaceCtx(ctx): WorkspaceCtx,
    Path(batch_id): Path<Uuid>,
    State(usecase): State<StatementImportUsecase<R, L>>,
    ValidatedJson(req): ValidatedJson<UpdateStagingRowsRequest>,
) -> AppResult<ApiResponse<UploadStatementResponse>> {
    let updated = usecase.update_staging_rows(&ctx, batch_id, req).await?;
    Ok(ApiResponse::ok(
        updated,
        "Perubahan baris staging berhasil disimpan",
        corr_id.as_str(),
    ))
}

async fn discard_batch<R: StatementImportStore, L: ImportLockProvider>(
    corr_id: CorrelationId,
    WorkspaceCtx(ctx): WorkspaceCtx,
    Path(batch_id): Path<Uuid>,
    State(usecase): State<StatementImportUsecase<R, L>>,
) -> AppResult<ApiResponse<DiscardBatchResponse>> {
    let discarded = usecase.discard_batch(&ctx, batch_id).await?;
    Ok(ApiResponse::ok(
        discarded,
        "Batch staging mutasi berhasil dibatalkan",
        corr_id.as_str(),
    ))
}

async fn commit_batch<R: StatementImportStore, L: ImportLockProvider>(
    corr_id: CorrelationId,
    headers: HeaderMap,
    WorkspaceCtx(ctx): WorkspaceCtx,
    Path(batch_id): Path<Uuid>,
    State(usecase): State<StatementImportUsecase<R, L>>,
    ValidatedJson(req): ValidatedJson<CommitBatchRequest>,
) -> AppResult<ApiResponse<CommitBatchResponse>> {
    let idempotency_key = headers
        .get(HEADER_IDEMPOTENCY_KEY)
        .and_then(|v| v.to_str().ok())
        .map(ToString::to_string);
    let committed = usecase
        .commit_batch(&ctx, batch_id, req, idempotency_key)
        .await?;
    Ok(ApiResponse::ok(
        committed,
        "Seluruh mutasi berhasil disimpan secara atomik ke buku besar",
        corr_id.as_str(),
    ))
}
