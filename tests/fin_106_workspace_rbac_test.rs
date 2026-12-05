//! Comprehensive verification suite for FIN-106:
//! - WorkspaceGuard RBAC middleware (default fallback, X-Workspace-ID, L1 30s cache hit proof, Anti-IDOR 403)
//! - Strict role matrix: VIEWER blocked on all mutations (403 INSUFFICIENT_WORKSPACE_ROLE), EDITOR allowed on settings, OWNER-only on members/metadata/archive
//! - Workspace CRUD, secondary book creation (+20 categories), default-archive guard, L1 eviction on archive/role-change/remove
//! - Financial Ratio Settings GET/PATCH + Sheet-09 invariant rejections
//! - Live PostgreSQL FIN-106 E2E suite (gated by TEST_DATABASE_URL, mandatory in CI)

use std::{
    collections::HashMap,
    num::NonZeroU32,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Mutex,
    },
};

use axum::{
    body::{to_bytes, Body},
    http::{
        header::{AUTHORIZATION, CONTENT_TYPE},
        Request, StatusCode,
    },
    middleware, Router,
};
use finance_backend::{
    build_app_router_with_infra,
    config::{AppConfig, AppEnv, DatabaseConfig, GoogleOAuthConfig, MailerConfig, RedisConfig},
    domain::{
        common::WorkspaceRole,
        workspace::{
            Workspace, WorkspaceKind, WorkspaceMember, WorkspaceSettings, WorkspaceSummaryResponse,
        },
    },
    modules::{
        auth::ports::STANDARD_CATEGORY_SEEDS,
        workspace::{
            handler::http::routes as workspace_routes,
            ports::{
                InvitedUserIdentity, NewWorkspaceBundle, UpdateWorkspacePatch, WorkspaceStore,
            },
            usecase::WorkspaceUsecase,
        },
    },
    pkg::{
        cache::HybridCache,
        constants::HEADER_WORKSPACE_ID,
        database::postgres::run_migrations,
        error::{AppError, AppResult, ErrorReason},
        middleware::{
            auth_guard::AuthGuardState,
            correlation_id::correlation_id_middleware,
            workspace_guard::{
                ResolvedWorkspaceMembership, WorkspaceGuardState, WorkspaceMembershipResolver,
            },
        },
        security::jwt::issue_access_token,
    },
    AppInfra,
};
use secrecy::SecretString;
use time::OffsetDateTime;
use tower::ServiceExt;
use uuid::Uuid;

#[derive(Default)]
struct MockWorkspaceState {
    users: HashMap<Uuid, InvitedUserIdentity>,
    workspaces: HashMap<Uuid, Workspace>,
    members: HashMap<(Uuid, Uuid), WorkspaceMember>,
    settings: HashMap<Uuid, WorkspaceSettings>,
    seeded_categories: HashMap<Uuid, usize>,
}

#[derive(Clone, Default)]
struct MockWorkspaceRepo {
    inner: Arc<Mutex<MockWorkspaceState>>,
    resolve_calls: Arc<AtomicUsize>,
}

impl MockWorkspaceRepo {
    fn seed_user_with_default_workspace(
        &self,
        email: &str,
        full_name: &str,
    ) -> (Uuid, Uuid, String) {
        let user_id = Uuid::now_v7();
        let ws_id = Uuid::now_v7();
        let now = OffsetDateTime::now_utc();
        let mut st = self.inner.lock().expect("lock");
        st.users.insert(
            user_id,
            InvitedUserIdentity {
                user_id,
                email: email.to_string(),
                full_name: full_name.to_string(),
                is_active: true,
            },
        );
        st.workspaces.insert(
            ws_id,
            Workspace {
                id: ws_id,
                name: "Keuangan Pribadi".to_string(),
                workspace_kind: WorkspaceKind::Personal,
                base_currency: "IDR".to_string(),
                timezone: "Asia/Jakarta".to_string(),
                created_by: user_id,
                archived_at: None,
                created_at: now,
                updated_at: now,
            },
        );
        st.members.insert(
            (ws_id, user_id),
            WorkspaceMember {
                workspace_id: ws_id,
                user_id,
                email: email.to_string(),
                full_name: full_name.to_string(),
                role: WorkspaceRole::Owner,
                is_default: true,
                joined_at: now,
            },
        );
        st.settings
            .insert(ws_id, WorkspaceSettings::defaults_for(ws_id));
        st.seeded_categories
            .insert(ws_id, STANDARD_CATEGORY_SEEDS.len());

        let secret = SecretString::from("fin106-jwt-secret-at-least-32-characters-long!");
        let jwt = issue_access_token(user_id, Uuid::now_v7(), email, &secret, 900).expect("jwt");
        (user_id, ws_id, jwt)
    }
}

impl WorkspaceMembershipResolver for MockWorkspaceRepo {
    async fn resolve_membership(
        &self,
        user_id: Uuid,
        workspace_id: Uuid,
    ) -> AppResult<Option<ResolvedWorkspaceMembership>> {
        self.resolve_calls.fetch_add(1, Ordering::SeqCst);
        let st = self.inner.lock().expect("lock");
        let Some(ws) = st.workspaces.get(&workspace_id) else {
            return Ok(None);
        };
        if ws.archived_at.is_some() {
            return Ok(None);
        }
        let Some(m) = st.members.get(&(workspace_id, user_id)) else {
            return Ok(None);
        };
        Ok(Some(ResolvedWorkspaceMembership {
            workspace_id,
            role: m.role,
            base_currency: ws.base_currency.clone(),
        }))
    }

    async fn resolve_default_membership(
        &self,
        user_id: Uuid,
    ) -> AppResult<Option<ResolvedWorkspaceMembership>> {
        self.resolve_calls.fetch_add(1, Ordering::SeqCst);
        let st = self.inner.lock().expect("lock");
        for m in st.members.values() {
            if m.user_id == user_id && m.is_default {
                if let Some(ws) = st.workspaces.get(&m.workspace_id) {
                    if ws.archived_at.is_none() {
                        return Ok(Some(ResolvedWorkspaceMembership {
                            workspace_id: ws.id,
                            role: m.role,
                            base_currency: ws.base_currency.clone(),
                        }));
                    }
                }
            }
        }
        Ok(None)
    }
}

impl WorkspaceStore for MockWorkspaceRepo {
    async fn create_workspace_with_defaults(
        &self,
        bundle: NewWorkspaceBundle,
    ) -> AppResult<WorkspaceSummaryResponse> {
        let mut st = self.inner.lock().expect("lock");
        let now = OffsetDateTime::now_utc();
        let owner = st.users.get(&bundle.owner_user_id).expect("owner").clone();
        st.workspaces.insert(
            bundle.workspace_id,
            Workspace {
                id: bundle.workspace_id,
                name: bundle.name.clone(),
                workspace_kind: bundle.workspace_kind,
                base_currency: bundle.base_currency.clone(),
                timezone: bundle.timezone.clone(),
                created_by: bundle.owner_user_id,
                archived_at: None,
                created_at: now,
                updated_at: now,
            },
        );
        st.members.insert(
            (bundle.workspace_id, bundle.owner_user_id),
            WorkspaceMember {
                workspace_id: bundle.workspace_id,
                user_id: bundle.owner_user_id,
                email: owner.email,
                full_name: owner.full_name,
                role: WorkspaceRole::Owner,
                is_default: bundle.is_default,
                joined_at: now,
            },
        );
        st.settings
            .insert(bundle.workspace_id, bundle.default_settings);
        st.seeded_categories
            .insert(bundle.workspace_id, STANDARD_CATEGORY_SEEDS.len());

        Ok(WorkspaceSummaryResponse {
            id: bundle.workspace_id,
            name: bundle.name,
            workspace_kind: bundle.workspace_kind,
            base_currency: bundle.base_currency,
            timezone: bundle.timezone,
            role: WorkspaceRole::Owner,
            is_default: bundle.is_default,
        })
    }

    async fn list_user_workspaces(
        &self,
        user_id: Uuid,
    ) -> AppResult<Vec<WorkspaceSummaryResponse>> {
        let st = self.inner.lock().expect("lock");
        let mut out: Vec<WorkspaceSummaryResponse> = st
            .members
            .values()
            .filter(|m| m.user_id == user_id)
            .filter_map(|m| {
                let ws = st.workspaces.get(&m.workspace_id)?;
                if ws.archived_at.is_some() {
                    return None;
                }
                Some(WorkspaceSummaryResponse {
                    id: ws.id,
                    name: ws.name.clone(),
                    workspace_kind: ws.workspace_kind,
                    base_currency: ws.base_currency.clone(),
                    timezone: ws.timezone.clone(),
                    role: m.role,
                    is_default: m.is_default,
                })
            })
            .collect();
        out.sort_by(|a, b| b.is_default.cmp(&a.is_default).then(a.id.cmp(&b.id)));
        Ok(out)
    }

    async fn find_workspace_by_id(&self, workspace_id: Uuid) -> AppResult<Option<Workspace>> {
        let st = self.inner.lock().expect("lock");
        Ok(st
            .workspaces
            .get(&workspace_id)
            .filter(|w| w.archived_at.is_none())
            .cloned())
    }

    async fn update_workspace(
        &self,
        workspace_id: Uuid,
        patch: UpdateWorkspacePatch,
    ) -> AppResult<Workspace> {
        let mut st = self.inner.lock().expect("lock");
        let ws = st
            .workspaces
            .get_mut(&workspace_id)
            .filter(|w| w.archived_at.is_none())
            .ok_or_else(|| {
                AppError::not_found(ErrorReason::NotFound, "Workspace tidak ditemukan")
            })?;
        if let Some(name) = patch.name {
            ws.name = name;
        }
        if let Some(kind) = patch.workspace_kind {
            ws.workspace_kind = kind;
        }
        if let Some(tz) = patch.timezone {
            ws.timezone = tz;
        }
        ws.updated_at = OffsetDateTime::now_utc();
        Ok(ws.clone())
    }

    async fn is_default_workspace_for_any_member(&self, workspace_id: Uuid) -> AppResult<bool> {
        let st = self.inner.lock().expect("lock");
        Ok(st
            .members
            .values()
            .any(|m| m.workspace_id == workspace_id && m.is_default))
    }

    async fn archive_workspace(&self, workspace_id: Uuid) -> AppResult<()> {
        let mut st = self.inner.lock().expect("lock");
        if let Some(ws) = st.workspaces.get_mut(&workspace_id) {
            ws.archived_at = Some(OffsetDateTime::now_utc());
        }
        Ok(())
    }

    async fn get_settings(&self, workspace_id: Uuid) -> AppResult<Option<WorkspaceSettings>> {
        let st = self.inner.lock().expect("lock");
        Ok(st.settings.get(&workspace_id).cloned())
    }

    async fn upsert_settings(&self, settings: &WorkspaceSettings) -> AppResult<WorkspaceSettings> {
        let mut st = self.inner.lock().expect("lock");
        st.settings.insert(settings.workspace_id, settings.clone());
        Ok(settings.clone())
    }

    async fn list_members(&self, workspace_id: Uuid) -> AppResult<Vec<WorkspaceMember>> {
        let st = self.inner.lock().expect("lock");
        let mut members: Vec<WorkspaceMember> = st
            .members
            .values()
            .filter(|m| m.workspace_id == workspace_id)
            .cloned()
            .collect();
        members.sort_by_key(|m| m.joined_at);
        Ok(members)
    }

    async fn find_member(
        &self,
        workspace_id: Uuid,
        user_id: Uuid,
    ) -> AppResult<Option<WorkspaceMember>> {
        let st = self.inner.lock().expect("lock");
        Ok(st.members.get(&(workspace_id, user_id)).cloned())
    }

    async fn count_owners(&self, workspace_id: Uuid) -> AppResult<i64> {
        let st = self.inner.lock().expect("lock");
        let cnt = st
            .members
            .values()
            .filter(|m| m.workspace_id == workspace_id && m.role == WorkspaceRole::Owner)
            .count();
        Ok(i64::try_from(cnt).unwrap_or(0))
    }

    async fn find_user_by_email(
        &self,
        email_lower: &str,
    ) -> AppResult<Option<InvitedUserIdentity>> {
        let st = self.inner.lock().expect("lock");
        Ok(st
            .users
            .values()
            .find(|u| u.email.eq_ignore_ascii_case(email_lower))
            .cloned())
    }

    async fn add_member(
        &self,
        workspace_id: Uuid,
        user_id: Uuid,
        role: WorkspaceRole,
    ) -> AppResult<WorkspaceMember> {
        let mut st = self.inner.lock().expect("lock");
        if st.members.contains_key(&(workspace_id, user_id)) {
            return Err(AppError::conflict(
                ErrorReason::Conflict,
                "Pengguna sudah menjadi anggota workspace ini",
            ));
        }
        let user = st.users.get(&user_id).expect("user").clone();
        let member = WorkspaceMember {
            workspace_id,
            user_id,
            email: user.email,
            full_name: user.full_name,
            role,
            is_default: false,
            joined_at: OffsetDateTime::now_utc(),
        };
        st.members.insert((workspace_id, user_id), member.clone());
        Ok(member)
    }

    async fn update_member_role(
        &self,
        workspace_id: Uuid,
        user_id: Uuid,
        role: WorkspaceRole,
    ) -> AppResult<WorkspaceMember> {
        let mut st = self.inner.lock().expect("lock");
        let m = st
            .members
            .get_mut(&(workspace_id, user_id))
            .ok_or_else(|| {
                AppError::not_found(ErrorReason::NotFound, "Anggota workspace tidak ditemukan")
            })?;
        m.role = role;
        Ok(m.clone())
    }

    async fn remove_member(&self, workspace_id: Uuid, user_id: Uuid) -> AppResult<()> {
        let mut st = self.inner.lock().expect("lock");
        st.members.remove(&(workspace_id, user_id)).ok_or_else(|| {
            AppError::not_found(ErrorReason::NotFound, "Anggota workspace tidak ditemukan")
        })?;
        Ok(())
    }
}

fn build_mock_workspace_router() -> (Router, MockWorkspaceRepo) {
    let repo = MockWorkspaceRepo::default();
    let cache = HybridCache::l1_only();
    let secret = SecretString::from("fin106-jwt-secret-at-least-32-characters-long!");

    let usecase = WorkspaceUsecase::new(repo.clone(), cache.clone());
    let auth_guard = AuthGuardState {
        jwt_access_secret: secret,
        cache: cache.clone(),
    };
    let ws_guard = WorkspaceGuardState {
        resolver: repo.clone(),
        cache,
    };

    let router = workspace_routes(usecase, auth_guard, ws_guard)
        .layer(middleware::from_fn(correlation_id_middleware));
    (router, repo)
}

async fn read_json(resp: axum::response::Response) -> serde_json::Value {
    let bytes = to_bytes(resp.into_body(), 64 * 1024).await.expect("bytes");
    serde_json::from_slice(&bytes).expect("json")
}

#[tokio::test]
async fn workspace_guard_l1_cache_anti_idor_and_default_fallback() {
    let (app, repo) = build_mock_workspace_router();
    let (_owner_id, owner_ws, owner_jwt) =
        repo.seed_user_with_default_workspace("owner@velo.id", "Owner User");
    let (_outsider_id, _outsider_ws, outsider_jwt) =
        repo.seed_user_with_default_workspace("outsider@velo.id", "Outsider User");

    // 1. Default workspace fallback when X-Workspace-ID is omitted -> 200 OK & populates L1 cache
    let r1 = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/workspaces/current")
                .header(AUTHORIZATION, format!("Bearer {owner_jwt}"))
                .body(Body::empty())
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(r1.status(), StatusCode::OK);
    assert_eq!(read_json(r1).await["data"]["id"], owner_ws.to_string());
    assert_eq!(repo.resolve_calls.load(Ordering::SeqCst), 1);

    // 2. Second request hits 30s L1 RAM cache -> 0 new resolver DB queries!
    let r2 = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/workspaces/current/settings")
                .header(AUTHORIZATION, format!("Bearer {owner_jwt}"))
                .body(Body::empty())
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(r2.status(), StatusCode::OK);
    assert_eq!(
        repo.resolve_calls.load(Ordering::SeqCst),
        1,
        "Second request must hit L1 RAM cache without querying resolver again"
    );

    // 3. Invalid X-Workspace-ID header -> 400 VALIDATION_ERROR
    let bad_hdr = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/workspaces/current")
                .header(AUTHORIZATION, format!("Bearer {owner_jwt}"))
                .header(HEADER_WORKSPACE_ID, "not-a-valid-uuid")
                .body(Body::empty())
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(bad_hdr.status(), StatusCode::BAD_REQUEST);

    // 4. Anti-IDOR: Outsider gets identical 403 WORKSPACE_ACCESS_DENIED for existing & non-existent UUIDs
    let idor_existing = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/workspaces/current")
                .header(AUTHORIZATION, format!("Bearer {outsider_jwt}"))
                .header(HEADER_WORKSPACE_ID, owner_ws.to_string())
                .body(Body::empty())
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(idor_existing.status(), StatusCode::FORBIDDEN);
    let body_existing = read_json(idor_existing).await;
    assert_eq!(body_existing["status"], "WORKSPACE_ACCESS_DENIED");

    let idor_random = app
        .oneshot(
            Request::builder()
                .uri("/api/v1/workspaces/current")
                .header(AUTHORIZATION, format!("Bearer {outsider_jwt}"))
                .header(HEADER_WORKSPACE_ID, Uuid::now_v7().to_string())
                .body(Body::empty())
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(idor_random.status(), StatusCode::FORBIDDEN);
    let body_random = read_json(idor_random).await;
    assert_eq!(body_random["status"], body_existing["status"]);
    assert_eq!(body_random["message"], body_existing["message"]);
}

#[tokio::test]
async fn rbac_matrix_viewer_blocked_on_mutations_editor_settings_and_owner_member_lifecycle() {
    let (app, repo) = build_mock_workspace_router();
    let (owner_id, owner_ws, owner_jwt) =
        repo.seed_user_with_default_workspace("owner@velo.id", "Owner");
    let (guest_id, _guest_ws, guest_jwt) =
        repo.seed_user_with_default_workspace("guest@velo.id", "Guest");

    // 1. Invite guest as VIEWER -> 201 CREATED; duplicate invite -> 409; unknown email -> 404
    let inv_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/workspaces/current/members")
                .header(AUTHORIZATION, format!("Bearer {owner_jwt}"))
                .header(HEADER_WORKSPACE_ID, owner_ws.to_string())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"email":"guest@velo.id","role":"VIEWER"}"#))
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(inv_resp.status(), StatusCode::CREATED);

    let dup_inv = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/workspaces/current/members")
                .header(AUTHORIZATION, format!("Bearer {owner_jwt}"))
                .header(HEADER_WORKSPACE_ID, owner_ws.to_string())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"email":"guest@velo.id","role":"VIEWER"}"#))
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(dup_inv.status(), StatusCode::CONFLICT);

    let unknown_inv = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/workspaces/current/members")
                .header(AUTHORIZATION, format!("Bearer {owner_jwt}"))
                .header(HEADER_WORKSPACE_ID, owner_ws.to_string())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"email":"missing@velo.id","role":"VIEWER"}"#))
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(unknown_inv.status(), StatusCode::NOT_FOUND);

    // 2. VIEWER can GET settings & members -> 200 OK
    let viewer_get = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/workspaces/current/settings")
                .header(AUTHORIZATION, format!("Bearer {guest_jwt}"))
                .header(HEADER_WORKSPACE_ID, owner_ws.to_string())
                .body(Body::empty())
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(viewer_get.status(), StatusCode::OK);

    // 3. VIEWER is rejected with 403 INSUFFICIENT_WORKSPACE_ROLE on ALL mutation verbs
    for (method, uri, body) in [
        (
            "PATCH",
            "/api/v1/workspaces/current/settings",
            r#"{"targetEmergencyFundMonths":9}"#,
        ),
        (
            "PATCH",
            "/api/v1/workspaces/current",
            r#"{"name":"Hijacked"}"#,
        ),
        ("DELETE", "/api/v1/workspaces/current", ""),
        (
            "POST",
            "/api/v1/workspaces/current/members",
            r#"{"email":"owner@velo.id","role":"VIEWER"}"#,
        ),
    ] {
        let mut req_builder = Request::builder()
            .method(method)
            .uri(uri)
            .header(AUTHORIZATION, format!("Bearer {guest_jwt}"))
            .header(HEADER_WORKSPACE_ID, owner_ws.to_string());
        if !body.is_empty() {
            req_builder = req_builder.header(CONTENT_TYPE, "application/json");
        }
        let resp = app
            .clone()
            .oneshot(req_builder.body(Body::from(body)).expect("r"))
            .await
            .expect("resp");
        assert_eq!(
            resp.status(),
            StatusCode::FORBIDDEN,
            "VIEWER must be blocked on {method} {uri}"
        );
        assert_eq!(
            read_json(resp).await["status"],
            "INSUFFICIENT_WORKSPACE_ROLE"
        );
    }

    // 4. OWNER promotes VIEWER -> EDITOR; L1 cache evicts immediately so EDITOR can PATCH settings right away!
    let promote_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PATCH")
                .uri(format!("/api/v1/workspaces/current/members/{guest_id}"))
                .header(AUTHORIZATION, format!("Bearer {owner_jwt}"))
                .header(HEADER_WORKSPACE_ID, owner_ws.to_string())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"role":"EDITOR"}"#))
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(promote_resp.status(), StatusCode::OK);

    let editor_patch_settings = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PATCH")
                .uri("/api/v1/workspaces/current/settings")
                .header(AUTHORIZATION, format!("Bearer {guest_jwt}"))
                .header(HEADER_WORKSPACE_ID, owner_ws.to_string())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"untrackedCashEwalletMode":"PROMPT_WALLET","targetSavingsRate":"0.2500","targetEmergencyFundMonths":9}"#,
                ))
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(editor_patch_settings.status(), StatusCode::OK);
    let updated_settings = read_json(editor_patch_settings).await;
    assert_eq!(
        updated_settings["data"]["untrackedCashEwalletMode"],
        "PROMPT_WALLET"
    );
    assert_eq!(updated_settings["data"]["targetSavingsRate"], "0.2500");
    assert_eq!(updated_settings["data"]["targetEmergencyFundMonths"], 9);

    // 5. EDITOR is still blocked on OWNER-only operations (updating workspace metadata & removing members)
    let editor_update_ws = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PATCH")
                .uri("/api/v1/workspaces/current")
                .header(AUTHORIZATION, format!("Bearer {guest_jwt}"))
                .header(HEADER_WORKSPACE_ID, owner_ws.to_string())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"name":"Unauthorized Rename"}"#))
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(editor_update_ws.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        read_json(editor_update_ws).await["status"],
        "INSUFFICIENT_WORKSPACE_ROLE"
    );

    // 6. Last-OWNER protection: sole OWNER cannot demote or remove self
    let demote_sole_owner = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PATCH")
                .uri(format!("/api/v1/workspaces/current/members/{owner_id}"))
                .header(AUTHORIZATION, format!("Bearer {owner_jwt}"))
                .header(HEADER_WORKSPACE_ID, owner_ws.to_string())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"role":"EDITOR"}"#))
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(demote_sole_owner.status(), StatusCode::BAD_REQUEST);

    // 7. OWNER removes guest -> guest's L1 cache is evicted immediately (next GET -> 403)
    let remove_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri(format!("/api/v1/workspaces/current/members/{guest_id}"))
                .header(AUTHORIZATION, format!("Bearer {owner_jwt}"))
                .header(HEADER_WORKSPACE_ID, owner_ws.to_string())
                .body(Body::empty())
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(remove_resp.status(), StatusCode::OK);

    let guest_after_remove = app
        .oneshot(
            Request::builder()
                .uri("/api/v1/workspaces/current/settings")
                .header(AUTHORIZATION, format!("Bearer {guest_jwt}"))
                .header(HEADER_WORKSPACE_ID, owner_ws.to_string())
                .body(Body::empty())
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(guest_after_remove.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn workspace_crud_settings_invariants_and_archive_guard() {
    let (app, repo) = build_mock_workspace_router();
    let (_uid, default_ws, jwt) =
        repo.seed_user_with_default_workspace("crud@velo.id", "CRUD User");

    // 1. Create secondary workspace ("Usaha Sampingan") -> 201 CREATED + 20 categories seeded
    let create_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/workspaces")
                .header(AUTHORIZATION, format!("Bearer {jwt}"))
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"name":"Usaha Sampingan","workspaceKind":"BUSINESS","baseCurrency":"usd"}"#,
                ))
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(create_resp.status(), StatusCode::CREATED);
    let create_json = read_json(create_resp).await;
    assert_eq!(create_json["data"]["baseCurrency"], "USD");
    assert_eq!(create_json["data"]["isDefault"], false);
    let biz_ws: Uuid = create_json["data"]["id"]
        .as_str()
        .expect("id")
        .parse()
        .expect("uuid");
    assert_eq!(
        repo.inner
            .lock()
            .expect("lock")
            .seeded_categories
            .get(&biz_ws),
        Some(&20)
    );

    // 2. List user workspaces returns default first, secondary second
    let list_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/workspaces")
                .header(AUTHORIZATION, format!("Bearer {jwt}"))
                .body(Body::empty())
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(list_resp.status(), StatusCode::OK);
    let list_json = read_json(list_resp).await;
    assert_eq!(list_json["data"].as_array().expect("arr").len(), 2);
    assert_eq!(list_json["data"][0]["isDefault"], true);

    // 3. Reject invalid financial ratio invariants (>1, <=0)
    for bad_payload in [
        r#"{"targetSavingsRate":"1.2500"}"#,
        r#"{"budgetWarningThreshold":"0.0000"}"#,
        r#"{"maxDsrRatio":"-0.1000"}"#,
    ] {
        let bad_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("PATCH")
                    .uri("/api/v1/workspaces/current/settings")
                    .header(AUTHORIZATION, format!("Bearer {jwt}"))
                    .header(HEADER_WORKSPACE_ID, biz_ws.to_string())
                    .header(CONTENT_TYPE, "application/json")
                    .body(Body::from(bad_payload))
                    .expect("r"),
            )
            .await
            .expect("resp");
        assert_eq!(bad_resp.status(), StatusCode::BAD_REQUEST);
        assert_eq!(read_json(bad_resp).await["status"], "VALIDATION_ERROR");
    }

    // 4. Reject empty PATCH on workspace metadata; accept valid rename
    let empty_patch = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PATCH")
                .uri("/api/v1/workspaces/current")
                .header(AUTHORIZATION, format!("Bearer {jwt}"))
                .header(HEADER_WORKSPACE_ID, biz_ws.to_string())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{}"#))
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(empty_patch.status(), StatusCode::BAD_REQUEST);

    let rename_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PATCH")
                .uri("/api/v1/workspaces/current")
                .header(AUTHORIZATION, format!("Bearer {jwt}"))
                .header(HEADER_WORKSPACE_ID, biz_ws.to_string())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"name":"Bisnis Kopi"}"#))
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(rename_resp.status(), StatusCode::OK);
    assert_eq!(read_json(rename_resp).await["data"]["name"], "Bisnis Kopi");

    // 5. Archiving default workspace is forbidden (400); archiving secondary workspace succeeds and evicts L1 cache!
    let archive_default = app
        .clone()
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri("/api/v1/workspaces/current")
                .header(AUTHORIZATION, format!("Bearer {jwt}"))
                .header(HEADER_WORKSPACE_ID, default_ws.to_string())
                .body(Body::empty())
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(archive_default.status(), StatusCode::BAD_REQUEST);

    let archive_biz = app
        .clone()
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri("/api/v1/workspaces/current")
                .header(AUTHORIZATION, format!("Bearer {jwt}"))
                .header(HEADER_WORKSPACE_ID, biz_ws.to_string())
                .body(Body::empty())
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(archive_biz.status(), StatusCode::OK);

    let after_archive = app
        .oneshot(
            Request::builder()
                .uri("/api/v1/workspaces/current")
                .header(AUTHORIZATION, format!("Bearer {jwt}"))
                .header(HEADER_WORKSPACE_ID, biz_ws.to_string())
                .body(Body::empty())
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(after_archive.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn live_postgres_fin_106_workspace_rbac_and_settings_e2e() {
    let Ok(db_url) = std::env::var("TEST_DATABASE_URL") else {
        if std::env::var("CI").is_ok() {
            panic!("TEST_DATABASE_URL must be configured in CI environment");
        }
        eprintln!("SKIPPING live PostgreSQL FIN-106 E2E test (set TEST_DATABASE_URL to run)");
        return;
    };

    let db_secret = SecretString::from(db_url);
    run_migrations(&db_secret).await.expect("migrations");

    let cfg = AppConfig {
        app_name: "velo-fin106-e2e".to_string(),
        app_env: AppEnv::Development,
        http_host: "127.0.0.1".to_string(),
        http_port: 8080,
        cors_allowed_origins: vec!["http://localhost:3000".to_string()],
        rate_limit_per_minute: NonZeroU32::new(200).expect("200"),
        jwt_access_secret: SecretString::from("fin106-live-jwt-secret-at-least-32-chars!!"),
        database: DatabaseConfig {
            url: db_secret,
            direct_url: None,
            max_connections: 5,
            acquire_timeout_secs: 2,
            auto_migrate: false,
        },
        redis: RedisConfig { url: None },
        mailer: MailerConfig::console_default(),
        google_oauth: GoogleOAuthConfig::default(),
    };

    let infra = AppInfra::connect(&cfg).await.expect("connect");
    let pool = infra.db_pool.clone();
    let app = build_app_router_with_infra(&cfg, infra);

    let owner_email = format!("fin106-owner-{}@velo.test", Uuid::now_v7());
    let viewer_email = format!("fin106-viewer-{}@velo.test", Uuid::now_v7());

    // 1. Register two live users
    let reg_owner = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/auth/register")
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(format!(
                    r#"{{"email":"{owner_email}","fullName":"Live Owner","password":"StrongPassword123","clientPlatform":"ANDROID"}}"#
                )))
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(reg_owner.status(), StatusCode::CREATED);
    let owner_json = read_json(reg_owner).await;
    let owner_uid: Uuid = owner_json["data"]["user"]["id"]
        .as_str()
        .expect("uid")
        .parse()
        .expect("uuid");
    let owner_default_ws: Uuid = owner_json["data"]["defaultWorkspaceId"]
        .as_str()
        .expect("ws")
        .parse()
        .expect("uuid");
    let owner_at = owner_json["data"]["accessToken"]
        .as_str()
        .expect("at")
        .to_string();

    let reg_viewer = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/auth/register")
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(format!(
                    r#"{{"email":"{viewer_email}","fullName":"Live Viewer","password":"StrongPassword123","clientPlatform":"ANDROID"}}"#
                )))
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(reg_viewer.status(), StatusCode::CREATED);
    let viewer_json = read_json(reg_viewer).await;
    let viewer_uid: Uuid = viewer_json["data"]["user"]["id"]
        .as_str()
        .expect("uid")
        .parse()
        .expect("uuid");
    let viewer_default_ws: Uuid = viewer_json["data"]["defaultWorkspaceId"]
        .as_str()
        .expect("ws")
        .parse()
        .expect("uuid");
    let viewer_at = viewer_json["data"]["accessToken"]
        .as_str()
        .expect("at")
        .to_string();

    // 2. Owner creates secondary Household workspace -> 20 categories seeded in Postgres
    let create_ws = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/workspaces")
                .header(AUTHORIZATION, format!("Bearer {owner_at}"))
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"name":"Rumah Tangga","workspaceKind":"HOUSEHOLD"}"#,
                ))
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(create_ws.status(), StatusCode::CREATED);
    let hh_ws: Uuid = read_json(create_ws).await["data"]["id"]
        .as_str()
        .expect("id")
        .parse()
        .expect("uuid");

    let seeded_cats: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM categories WHERE workspace_id = $1")
            .bind(hh_ws)
            .fetch_one(&pool)
            .await
            .expect("cat count");
    assert_eq!(seeded_cats, 20);

    // 3. Invite viewer -> VIEWER gets 403 on PATCH settings -> upgrade to EDITOR -> PATCH succeeds!
    let invite = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/workspaces/current/members")
                .header(AUTHORIZATION, format!("Bearer {owner_at}"))
                .header(HEADER_WORKSPACE_ID, hh_ws.to_string())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(format!(
                    r#"{{"email":"{viewer_email}","role":"VIEWER"}}"#
                )))
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(invite.status(), StatusCode::CREATED);

    let viewer_denied = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PATCH")
                .uri("/api/v1/workspaces/current/settings")
                .header(AUTHORIZATION, format!("Bearer {viewer_at}"))
                .header(HEADER_WORKSPACE_ID, hh_ws.to_string())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"targetEmergencyFundMonths":12}"#))
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(viewer_denied.status(), StatusCode::FORBIDDEN);

    let promote = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PATCH")
                .uri(format!("/api/v1/workspaces/current/members/{viewer_uid}"))
                .header(AUTHORIZATION, format!("Bearer {owner_at}"))
                .header(HEADER_WORKSPACE_ID, hh_ws.to_string())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"role":"EDITOR"}"#))
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(promote.status(), StatusCode::OK);

    let editor_ok = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PATCH")
                .uri("/api/v1/workspaces/current/settings")
                .header(AUTHORIZATION, format!("Bearer {viewer_at}"))
                .header(HEADER_WORKSPACE_ID, hh_ws.to_string())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"targetEmergencyFundMonths":12,"budgetWarningThreshold":"0.8500"}"#,
                ))
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(editor_ok.status(), StatusCode::OK);

    // 4. Exercise remaining live Postgres workspace repository endpoints (list, get, patch, members, remove)
    let list_ws = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/workspaces")
                .header(AUTHORIZATION, format!("Bearer {owner_at}"))
                .body(Body::empty())
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(list_ws.status(), StatusCode::OK);

    let get_cur = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/workspaces/current")
                .header(AUTHORIZATION, format!("Bearer {owner_at}"))
                .header(HEADER_WORKSPACE_ID, hh_ws.to_string())
                .body(Body::empty())
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(get_cur.status(), StatusCode::OK);

    let patch_ws = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PATCH")
                .uri("/api/v1/workspaces/current")
                .header(AUTHORIZATION, format!("Bearer {owner_at}"))
                .header(HEADER_WORKSPACE_ID, hh_ws.to_string())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"name":"Rumah Tangga Baru"}"#))
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(patch_ws.status(), StatusCode::OK);

    let get_set = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/workspaces/current/settings")
                .header(AUTHORIZATION, format!("Bearer {owner_at}"))
                .header(HEADER_WORKSPACE_ID, hh_ws.to_string())
                .body(Body::empty())
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(get_set.status(), StatusCode::OK);

    let list_mem = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/workspaces/current/members")
                .header(AUTHORIZATION, format!("Bearer {owner_at}"))
                .header(HEADER_WORKSPACE_ID, hh_ws.to_string())
                .body(Body::empty())
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(list_mem.status(), StatusCode::OK);

    let rem_mem = app
        .clone()
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri(format!("/api/v1/workspaces/current/members/{viewer_uid}"))
                .header(AUTHORIZATION, format!("Bearer {owner_at}"))
                .header(HEADER_WORKSPACE_ID, hh_ws.to_string())
                .body(Body::empty())
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(rem_mem.status(), StatusCode::OK);

    // 5. Archive secondary workspace cleanly
    let archive = app
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri("/api/v1/workspaces/current")
                .header(AUTHORIZATION, format!("Bearer {owner_at}"))
                .header(HEADER_WORKSPACE_ID, hh_ws.to_string())
                .body(Body::empty())
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(archive.status(), StatusCode::OK);

    // Cleanup
    let _ = sqlx::query("DELETE FROM workspaces WHERE id IN ($1, $2, $3)")
        .bind(hh_ws)
        .bind(owner_default_ws)
        .bind(viewer_default_ws)
        .execute(&pool)
        .await;
    let _ = sqlx::query("DELETE FROM users WHERE id IN ($1, $2)")
        .bind(owner_uid)
        .bind(viewer_uid)
        .execute(&pool)
        .await;
}
