//! Thin HTTP transport adapter for Workspace Categories (50/30/20) and Deterministic Categorization Rules.
//! Zero SQL, zero Redis, zero business logic.

use axum::{
    extract::{Path, Query, State},
    routing::{get, patch, post},
    Router,
};
use uuid::Uuid;

use crate::{
    domain::category::{
        CategorizationRule, Category, CreateCategoryRequest, CreateRuleRequest,
        EvaluateRuleRequest, ListCategoriesQuery, RuleEvaluationResult, UpdateCategoryRequest,
        UpdateRuleRequest,
    },
    modules::category::usecase::{CategoryStore, CategoryUsecase},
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

pub fn routes<R: CategoryStore, G: WorkspaceMembershipResolver>(
    usecase: CategoryUsecase<R>,
    auth_guard: AuthGuardState,
    workspace_guard: WorkspaceGuardState<G>,
) -> Router {
    let router = Router::new()
        .route(
            "/api/v1/categories",
            get(list_categories::<R>).post(create_category::<R>),
        )
        .route(
            "/api/v1/categories/{category_id}",
            get(get_category::<R>)
                .patch(update_category::<R>)
                .delete(archive_category::<R>),
        )
        .route(
            "/api/v1/categorization-rules",
            get(list_rules::<R>).post(create_rule::<R>),
        )
        .route(
            "/api/v1/categorization-rules/evaluate",
            post(evaluate_rule_preview::<R>),
        )
        .route(
            "/api/v1/categorization-rules/{rule_id}",
            patch(update_rule::<R>).delete(delete_rule::<R>),
        );
    mount_workspace_routes(router, usecase, auth_guard, workspace_guard)
}

async fn list_categories<R: CategoryStore>(
    corr_id: CorrelationId,
    WorkspaceCtx(ctx): WorkspaceCtx,
    Query(query): Query<ListCategoriesQuery>,
    State(usecase): State<CategoryUsecase<R>>,
) -> AppResult<ApiResponse<Vec<Category>>> {
    let items = usecase.list_categories(&ctx, query).await?;
    Ok(ApiResponse::ok(
        items,
        "Daftar kategori berhasil diambil",
        corr_id.as_str(),
    ))
}

async fn create_category<R: CategoryStore>(
    corr_id: CorrelationId,
    WorkspaceCtx(ctx): WorkspaceCtx,
    State(usecase): State<CategoryUsecase<R>>,
    ValidatedJson(req): ValidatedJson<CreateCategoryRequest>,
) -> AppResult<ApiResponse<Category>> {
    let created = usecase.create_category(&ctx, req).await?;
    Ok(ApiResponse::created(
        created,
        "Kategori berhasil dibuat",
        corr_id.as_str(),
    ))
}

async fn get_category<R: CategoryStore>(
    corr_id: CorrelationId,
    WorkspaceCtx(ctx): WorkspaceCtx,
    Path(category_id): Path<Uuid>,
    State(usecase): State<CategoryUsecase<R>>,
) -> AppResult<ApiResponse<Category>> {
    let cat = usecase.get_category(&ctx, category_id).await?;
    Ok(ApiResponse::ok(
        cat,
        "Detail kategori berhasil diambil",
        corr_id.as_str(),
    ))
}

async fn update_category<R: CategoryStore>(
    corr_id: CorrelationId,
    WorkspaceCtx(ctx): WorkspaceCtx,
    Path(category_id): Path<Uuid>,
    State(usecase): State<CategoryUsecase<R>>,
    ValidatedJson(req): ValidatedJson<UpdateCategoryRequest>,
) -> AppResult<ApiResponse<Category>> {
    let updated = usecase.update_category(&ctx, category_id, req).await?;
    Ok(ApiResponse::ok(
        updated,
        "Kategori berhasil diperbarui",
        corr_id.as_str(),
    ))
}

async fn archive_category<R: CategoryStore>(
    corr_id: CorrelationId,
    WorkspaceCtx(ctx): WorkspaceCtx,
    Path(category_id): Path<Uuid>,
    State(usecase): State<CategoryUsecase<R>>,
) -> AppResult<ApiResponse<serde_json::Value>> {
    usecase.archive_category(&ctx, category_id).await?;
    Ok(ApiResponse::ok(
        serde_json::json!({ "archived": true }),
        "Kategori berhasil diarsipkan",
        corr_id.as_str(),
    ))
}

async fn list_rules<R: CategoryStore>(
    corr_id: CorrelationId,
    WorkspaceCtx(ctx): WorkspaceCtx,
    State(usecase): State<CategoryUsecase<R>>,
) -> AppResult<ApiResponse<Vec<CategorizationRule>>> {
    let rules = usecase.list_rules(&ctx).await?;
    Ok(ApiResponse::ok(
        rules,
        "Daftar aturan kategorisasi berhasil diambil",
        corr_id.as_str(),
    ))
}

async fn create_rule<R: CategoryStore>(
    corr_id: CorrelationId,
    WorkspaceCtx(ctx): WorkspaceCtx,
    State(usecase): State<CategoryUsecase<R>>,
    ValidatedJson(req): ValidatedJson<CreateRuleRequest>,
) -> AppResult<ApiResponse<CategorizationRule>> {
    let created = usecase.create_rule(&ctx, req).await?;
    Ok(ApiResponse::created(
        created,
        "Aturan kategorisasi berhasil dibuat",
        corr_id.as_str(),
    ))
}

async fn update_rule<R: CategoryStore>(
    corr_id: CorrelationId,
    WorkspaceCtx(ctx): WorkspaceCtx,
    Path(rule_id): Path<Uuid>,
    State(usecase): State<CategoryUsecase<R>>,
    ValidatedJson(req): ValidatedJson<UpdateRuleRequest>,
) -> AppResult<ApiResponse<CategorizationRule>> {
    let updated = usecase.update_rule(&ctx, rule_id, req).await?;
    Ok(ApiResponse::ok(
        updated,
        "Aturan kategorisasi berhasil diperbarui",
        corr_id.as_str(),
    ))
}

async fn delete_rule<R: CategoryStore>(
    corr_id: CorrelationId,
    WorkspaceCtx(ctx): WorkspaceCtx,
    Path(rule_id): Path<Uuid>,
    State(usecase): State<CategoryUsecase<R>>,
) -> AppResult<ApiResponse<serde_json::Value>> {
    usecase.delete_rule(&ctx, rule_id).await?;
    Ok(ApiResponse::ok(
        serde_json::json!({ "deleted": true }),
        "Aturan kategorisasi berhasil dihapus",
        corr_id.as_str(),
    ))
}

async fn evaluate_rule_preview<R: CategoryStore>(
    corr_id: CorrelationId,
    WorkspaceCtx(ctx): WorkspaceCtx,
    State(usecase): State<CategoryUsecase<R>>,
    ValidatedJson(req): ValidatedJson<EvaluateRuleRequest>,
) -> AppResult<ApiResponse<RuleEvaluationResult>> {
    let result = usecase.evaluate_rule_preview(&ctx, req).await?;
    Ok(ApiResponse::ok(
        result,
        "Evaluasi aturan kategorisasi selesai",
        corr_id.as_str(),
    ))
}
