//! Thin HTTP transport adapter for Private Cloudinary Image Attachments (`FIN-503`).
//! Zero SQL, zero Redis, zero business logic.

use axum::{
    extract::{Path, Query, State},
    routing::{delete, get, post},
    Router,
};
use uuid::Uuid;

use crate::{
    domain::attachment::{
        AttachmentWithSignedUrl, ConfirmAttachmentRequest, ListAttachmentsQuery,
        RequestUploadSignatureRequest, UploadSignatureResponse,
    },
    modules::attachment::usecase::{AttachmentStore, AttachmentUsecase},
    pkg::{
        error::AppResult,
        middleware::{
            mount_workspace_routes, AuthGuardState, CorrelationId, WorkspaceCtx,
            WorkspaceGuardState, WorkspaceMembershipResolver,
        },
        response::ApiResponse,
        storage::AttachmentStorage,
        validator::ValidatedJson,
    },
};

pub fn routes<R: AttachmentStore, S: AttachmentStorage, G: WorkspaceMembershipResolver>(
    usecase: AttachmentUsecase<R, S>,
    auth_guard: AuthGuardState,
    workspace_guard: WorkspaceGuardState<G>,
) -> Router {
    let router = Router::new()
        .route(
            "/api/v1/attachments/upload-signature",
            post(sign_upload::<R, S>),
        )
        .route(
            "/api/v1/attachments",
            get(list_attachments::<R, S>).post(confirm_attachment::<R, S>),
        )
        .route(
            "/api/v1/attachments/{attachment_id}",
            delete(delete_attachment::<R, S>),
        );
    mount_workspace_routes(router, usecase, auth_guard, workspace_guard)
}

async fn sign_upload<R: AttachmentStore, S: AttachmentStorage>(
    corr_id: CorrelationId,
    WorkspaceCtx(ctx): WorkspaceCtx,
    State(usecase): State<AttachmentUsecase<R, S>>,
    ValidatedJson(req): ValidatedJson<RequestUploadSignatureRequest>,
) -> AppResult<ApiResponse<UploadSignatureResponse>> {
    let signed = usecase.sign_upload(&ctx, req).await?;
    Ok(ApiResponse::ok(
        signed,
        "Parameter tanda tangan unggahan Cloudinary berhasil dibuat",
        corr_id.as_str(),
    ))
}

async fn list_attachments<R: AttachmentStore, S: AttachmentStorage>(
    corr_id: CorrelationId,
    WorkspaceCtx(ctx): WorkspaceCtx,
    Query(query): Query<ListAttachmentsQuery>,
    State(usecase): State<AttachmentUsecase<R, S>>,
) -> AppResult<ApiResponse<Vec<AttachmentWithSignedUrl>>> {
    let items = usecase.list_attachments(&ctx, query).await?;
    Ok(ApiResponse::ok(
        items,
        "Daftar lampiran privat berhasil diambil",
        corr_id.as_str(),
    ))
}

async fn confirm_attachment<R: AttachmentStore, S: AttachmentStorage>(
    corr_id: CorrelationId,
    WorkspaceCtx(ctx): WorkspaceCtx,
    State(usecase): State<AttachmentUsecase<R, S>>,
    ValidatedJson(req): ValidatedJson<ConfirmAttachmentRequest>,
) -> AppResult<ApiResponse<AttachmentWithSignedUrl>> {
    let confirmed = usecase.confirm_attachment(&ctx, req).await?;
    Ok(ApiResponse::created(
        confirmed,
        "Lampiran privat berhasil diverifikasi dan disimpan",
        corr_id.as_str(),
    ))
}

async fn delete_attachment<R: AttachmentStore, S: AttachmentStorage>(
    corr_id: CorrelationId,
    WorkspaceCtx(ctx): WorkspaceCtx,
    Path(attachment_id): Path<Uuid>,
    State(usecase): State<AttachmentUsecase<R, S>>,
) -> AppResult<ApiResponse<serde_json::Value>> {
    usecase.delete_attachment(&ctx, attachment_id).await?;
    Ok(ApiResponse::ok(
        serde_json::json!({ "deleted": true }),
        "Lampiran berhasil dihapus dari Cloudinary dan database",
        corr_id.as_str(),
    ))
}
