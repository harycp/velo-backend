//! Multi-Tenant Workspace RBAC Guard Middleware & Extractor.
//! Resolves `X-Workspace-ID` (or user's default workspace) with a 30-second L1 RAM cache (0 Upstash commands),
//! enforces Anti-IDOR 403 for non-members, blocks `VIEWER` mutations with 403 `INSUFFICIENT_WORKSPACE_ROLE`,
//! and injects `WorkspaceAuthCtx` into downstream handlers.

use std::future::Future;

use axum::{
    extract::{FromRequestParts, Request, State},
    http::{request::Parts, Method},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    Router,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{
    domain::common::{AuthenticatedUser, WorkspaceAuthCtx, WorkspaceRole},
    pkg::{
        cache::HybridCache,
        constants::{
            CACHE_PREFIX_WORKSPACE_DEFAULT, CACHE_PREFIX_WORKSPACE_MEMBER, HEADER_WORKSPACE_ID,
            WORKSPACE_MEMBERSHIP_CACHE_TTL_SECS,
        },
        error::{AppError, AppResult, ErrorReason},
        middleware::{
            auth_guard::{auth_guard_middleware, AuthGuardState},
            correlation_id::CorrelationId,
        },
    },
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedWorkspaceMembership {
    pub workspace_id: Uuid,
    pub role: WorkspaceRole,
    pub base_currency: String,
}

pub trait WorkspaceMembershipResolver: Send + Sync + Clone + 'static {
    fn resolve_membership(
        &self,
        user_id: Uuid,
        workspace_id: Uuid,
    ) -> impl Future<Output = AppResult<Option<ResolvedWorkspaceMembership>>> + Send;

    fn resolve_default_membership(
        &self,
        user_id: Uuid,
    ) -> impl Future<Output = AppResult<Option<ResolvedWorkspaceMembership>>> + Send;
}

#[derive(Clone)]
pub struct WorkspaceGuardState<R: WorkspaceMembershipResolver> {
    pub resolver: R,
    pub cache: HybridCache,
}

fn is_mutation_method(method: &Method) -> bool {
    matches!(
        *method,
        Method::POST | Method::PUT | Method::PATCH | Method::DELETE
    )
}

fn parse_optional_workspace_header(req: &Request) -> AppResult<Option<Uuid>> {
    let Some(raw_header) = req.headers().get(HEADER_WORKSPACE_ID) else {
        return Ok(None);
    };
    let raw_str = raw_header.to_str().map_err(|_| {
        AppError::bad_request(
            ErrorReason::ValidationError,
            "Header X-Workspace-ID tidak valid",
        )
    })?;
    let trimmed = raw_str.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let parsed = Uuid::parse_str(trimmed).map_err(|_| {
        AppError::bad_request(
            ErrorReason::ValidationError,
            "Header X-Workspace-ID harus berupa UUID yang valid",
        )
    })?;
    Ok(Some(parsed))
}

async fn resolve_with_l1_cache<R: WorkspaceMembershipResolver>(
    state: &WorkspaceGuardState<R>,
    user_id: Uuid,
    requested_workspace_id: Option<Uuid>,
) -> AppResult<ResolvedWorkspaceMembership> {
    let cache_key = match requested_workspace_id {
        Some(ws_id) => format!("{CACHE_PREFIX_WORKSPACE_MEMBER}{user_id}:{ws_id}"),
        None => format!("{CACHE_PREFIX_WORKSPACE_DEFAULT}{user_id}"),
    };

    if let Some(cached) = state
        .cache
        .get_l1_json::<ResolvedWorkspaceMembership>(&cache_key)
        .await
    {
        return Ok(cached);
    }

    let resolved = match requested_workspace_id {
        Some(ws_id) => state.resolver.resolve_membership(user_id, ws_id).await?,
        None => state.resolver.resolve_default_membership(user_id).await?,
    };

    let Some(membership) = resolved else {
        // Anti-IDOR: return generic 403 without disclosing whether workspace_id exists
        return Err(AppError::forbidden(
            ErrorReason::WorkspaceAccessDenied,
            "Anda tidak memiliki akses ke workspace ini",
        ));
    };

    state
        .cache
        .set_l1_json(&cache_key, &membership, WORKSPACE_MEMBERSHIP_CACHE_TTL_SECS)
        .await;
    Ok(membership)
}

/// Immediately evicts cached RBAC entries for a user/workspace pair in L1 RAM after role/membership changes.
pub async fn invalidate_workspace_membership_cache(
    cache: &HybridCache,
    user_id: Uuid,
    workspace_id: Uuid,
) {
    cache
        .invalidate_l1(&format!(
            "{CACHE_PREFIX_WORKSPACE_MEMBER}{user_id}:{workspace_id}"
        ))
        .await;
    cache
        .invalidate_l1(&format!("{CACHE_PREFIX_WORKSPACE_DEFAULT}{user_id}"))
        .await;
}

pub async fn workspace_guard_middleware<R: WorkspaceMembershipResolver>(
    State(state): State<WorkspaceGuardState<R>>,
    mut req: Request,
    next: Next,
) -> Response {
    let Some(auth_user) = req.extensions().get::<AuthenticatedUser>().cloned() else {
        return AppError::unauthorized(ErrorReason::Unauthorized, "Sesi pengguna tidak ditemukan")
            .into_response();
    };

    let requested_ws_id = match parse_optional_workspace_header(&req) {
        Ok(id) => id,
        Err(err) => return err.into_response(),
    };

    let membership = match resolve_with_l1_cache(&state, auth_user.user_id, requested_ws_id).await {
        Ok(m) => m,
        Err(err) => return err.into_response(),
    };

    if is_mutation_method(req.method()) && !membership.role.can_write() {
        return AppError::forbidden(
            ErrorReason::InsufficientWorkspaceRole,
            "Peran VIEWER hanya memiliki akses baca dan tidak dapat mengubah data workspace",
        )
        .into_response();
    }

    let correlation_id = req
        .extensions()
        .get::<CorrelationId>()
        .map(|c| c.as_str().to_string())
        .unwrap_or_default();

    req.extensions_mut().insert(WorkspaceAuthCtx {
        user_id: auth_user.user_id,
        session_id: auth_user.session_id,
        workspace_id: membership.workspace_id,
        role: membership.role,
        base_currency: membership.base_currency,
        correlation_id,
    });

    next.run(req).await
}

/// Wraps a workspace-scoped `Router<S>` with `auth_guard` (outer) and `workspace_guard` (inner)
/// in the exact required order, eliminating duplicated layer wiring across feature handlers.
pub fn mount_workspace_routes<S, G>(
    router: Router<S>,
    state: S,
    auth_guard: AuthGuardState,
    workspace_guard: WorkspaceGuardState<G>,
) -> Router
where
    S: Clone + Send + Sync + 'static,
    G: WorkspaceMembershipResolver,
{
    router
        .route_layer(middleware::from_fn_with_state(
            workspace_guard,
            workspace_guard_middleware::<G>,
        ))
        .route_layer(middleware::from_fn_with_state(
            auth_guard,
            auth_guard_middleware,
        ))
        .with_state(state)
}

/// Verified workspace context extractor for workspace-scoped handlers (`WorkspaceCtx(WorkspaceAuthCtx)`).
#[derive(Debug, Clone)]
pub struct WorkspaceCtx(pub WorkspaceAuthCtx);

impl<S> FromRequestParts<S> for WorkspaceCtx
where
    S: Send + Sync,
{
    type Rejection = AppError;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        parts
            .extensions
            .get::<WorkspaceAuthCtx>()
            .cloned()
            .map(Self)
            .ok_or_else(|| {
                AppError::forbidden(
                    ErrorReason::WorkspaceAccessDenied,
                    "Konteks workspace tidak ditemukan",
                )
            })
    }
}
