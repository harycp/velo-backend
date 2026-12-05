//! Comprehensive verification suite for FIN-202:
//! - Strict 50/30/20 CategoryKind vs BudgetGroup invariant (`CategoryKindMismatch`)
//! - Protected system `Belum Dikategorikan` bucket (`ProtectedSystemCategory`), DuplicateCategoryName, 2-level hierarchy
//! - Pure deterministic ReDoS-free rule evaluation on real Indonesian bank statement descriptions (< 1 ms):
//!   "QRIS IDM FIEV SPBU TAMAN", "KCI C Access Topup", "PAKUAN NUSANTARA", "LWSN_6A35_STASIUN SUDIRMA", "SAVINGS INTEREST"
//! - Workspace user-learned rule precedence over Global Merchant Dictionary & Fallback Uncategorized
//! - Live PostgreSQL FIN-202 E2E verification (gated by TEST_DATABASE_URL, mandatory in CI)

use std::{
    collections::HashMap,
    num::NonZeroU32,
    sync::{Arc, Mutex},
    time::Instant,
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
        category::{
            BudgetGroup, CategorizationRule, Category, CategoryKind, RuleDirection, RuleMatchSource,
        },
        common::{GlobalMerchantRule, MerchantMatchOperator, WorkspaceRole},
    },
    modules::{
        auth::ports::STANDARD_CATEGORY_SEEDS,
        category::{
            handler::http::routes as category_routes,
            ports::{
                CategoryStore, NewCategoryRecord, NewRuleRecord, UpdateCategoryPatch,
                UpdateRulePatch,
            },
            usecase::{evaluate_rules::evaluate_description, CategoryUsecase},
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

fn sample_indonesian_global_rules() -> Vec<GlobalMerchantRule> {
    vec![
        GlobalMerchantRule {
            id: Uuid::now_v7(),
            priority: 10,
            match_operator: MerchantMatchOperator::Contains,
            pattern_upper: "SAVINGS INTEREST".to_string(),
            direction: "INCOMING".to_string(),
            canonical_merchant_name: "Bunga Tabungan Harian".to_string(),
            suggested_tx_type: "INCOME".to_string(),
            suggested_category_slug: "dividen_bunga".to_string(),
            is_micro_interest: true,
        },
        GlobalMerchantRule {
            id: Uuid::now_v7(),
            priority: 35,
            match_operator: MerchantMatchOperator::Contains,
            pattern_upper: "IDM ".to_string(),
            direction: "OUTGOING".to_string(),
            canonical_merchant_name: "Indomaret".to_string(),
            suggested_tx_type: "EXPENSE".to_string(),
            suggested_category_slug: "makanan_minuman".to_string(),
            is_micro_interest: false,
        },
        GlobalMerchantRule {
            id: Uuid::now_v7(),
            priority: 40,
            match_operator: MerchantMatchOperator::Contains,
            pattern_upper: "KCI C ACCESS".to_string(),
            direction: "OUTGOING".to_string(),
            canonical_merchant_name: "Commuter Line (KRL)".to_string(),
            suggested_tx_type: "EXPENSE".to_string(),
            suggested_category_slug: "transportasi".to_string(),
            is_micro_interest: false,
        },
        GlobalMerchantRule {
            id: Uuid::now_v7(),
            priority: 40,
            match_operator: MerchantMatchOperator::Contains,
            pattern_upper: "PAKUAN NUSANTARA".to_string(),
            direction: "OUTGOING".to_string(),
            canonical_merchant_name: "Parkir Pakuan Nusantara".to_string(),
            suggested_tx_type: "EXPENSE".to_string(),
            suggested_category_slug: "transportasi".to_string(),
            is_micro_interest: false,
        },
        GlobalMerchantRule {
            id: Uuid::now_v7(),
            priority: 40,
            match_operator: MerchantMatchOperator::Contains,
            pattern_upper: "SPBU".to_string(),
            direction: "OUTGOING".to_string(),
            canonical_merchant_name: "SPBU BBM".to_string(),
            suggested_tx_type: "EXPENSE".to_string(),
            suggested_category_slug: "transportasi".to_string(),
            is_micro_interest: false,
        },
        GlobalMerchantRule {
            id: Uuid::now_v7(),
            priority: 50,
            match_operator: MerchantMatchOperator::Contains,
            pattern_upper: "LWSN_".to_string(),
            direction: "OUTGOING".to_string(),
            canonical_merchant_name: "Lawson".to_string(),
            suggested_tx_type: "EXPENSE".to_string(),
            suggested_category_slug: "makanan_minuman".to_string(),
            is_micro_interest: false,
        },
    ]
}

fn seed_standard_categories_for(workspace_id: Uuid) -> Vec<Category> {
    let now = OffsetDateTime::now_utc();
    STANDARD_CATEGORY_SEEDS
        .iter()
        .map(|s| Category {
            id: Uuid::now_v7(),
            workspace_id,
            parent_id: None,
            slug: Some(s.slug.to_string()),
            name: s.name.to_string(),
            kind: CategoryKind::parse(s.kind).expect("kind"),
            budget_group: s.budget_group.and_then(BudgetGroup::parse),
            is_system_default: true,
            is_uncategorized_bucket: s.is_uncategorized_bucket,
            icon_slug: None,
            color_hex: None,
            sort_order: s.sort_order,
            archived_at: None,
            created_at: now,
            updated_at: now,
        })
        .collect()
}

#[derive(Default)]
struct MockCategoryState {
    memberships: HashMap<(Uuid, Uuid), ResolvedWorkspaceMembership>,
    categories: HashMap<Uuid, Category>,
    rules: HashMap<Uuid, CategorizationRule>,
    global_rules: Vec<GlobalMerchantRule>,
}

#[derive(Clone)]
struct MockCategoryStore {
    inner: Arc<Mutex<MockCategoryState>>,
}

impl MockCategoryStore {
    fn new() -> Self {
        Self {
            inner: Arc::new(Mutex::new(MockCategoryState {
                global_rules: sample_indonesian_global_rules(),
                ..MockCategoryState::default()
            })),
        }
    }

    fn seed_workspace(&self, user_id: Uuid, workspace_id: Uuid, role: WorkspaceRole) -> String {
        let mut st = self.inner.lock().expect("lock");
        st.memberships.insert(
            (user_id, workspace_id),
            ResolvedWorkspaceMembership {
                workspace_id,
                role,
                base_currency: "IDR".to_string(),
            },
        );
        if !st
            .categories
            .values()
            .any(|c| c.workspace_id == workspace_id)
        {
            for cat in seed_standard_categories_for(workspace_id) {
                st.categories.insert(cat.id, cat);
            }
        }
        let secret = SecretString::from("fin202-jwt-secret-at-least-32-characters-long!");
        issue_access_token(user_id, Uuid::now_v7(), "cat@velo.id", &secret, 900).expect("jwt")
    }

    fn find_category_id_by_slug(&self, workspace_id: Uuid, slug: &str) -> Uuid {
        self.inner
            .lock()
            .expect("lock")
            .categories
            .values()
            .find(|c| c.workspace_id == workspace_id && c.slug.as_deref() == Some(slug))
            .expect("seeded slug")
            .id
    }
}

impl WorkspaceMembershipResolver for MockCategoryStore {
    async fn resolve_membership(
        &self,
        user_id: Uuid,
        workspace_id: Uuid,
    ) -> AppResult<Option<ResolvedWorkspaceMembership>> {
        Ok(self
            .inner
            .lock()
            .expect("lock")
            .memberships
            .get(&(user_id, workspace_id))
            .cloned())
    }

    async fn resolve_default_membership(
        &self,
        user_id: Uuid,
    ) -> AppResult<Option<ResolvedWorkspaceMembership>> {
        Ok(self
            .inner
            .lock()
            .expect("lock")
            .memberships
            .iter()
            .find(|((uid, _), _)| *uid == user_id)
            .map(|(_, m)| m.clone()))
    }
}

impl CategoryStore for MockCategoryStore {
    async fn create_category(&self, record: NewCategoryRecord) -> AppResult<Category> {
        let mut st = self.inner.lock().expect("lock");
        let name_lower = record.name.to_ascii_lowercase();
        let dup = st.categories.values().any(|c| {
            c.workspace_id == record.workspace_id
                && c.kind == record.kind
                && c.archived_at.is_none()
                && c.name.to_ascii_lowercase() == name_lower
        });
        if dup {
            return Err(AppError::conflict(
                ErrorReason::DuplicateCategoryName,
                "Nama kategori sudah digunakan untuk jenis yang sama di workspace ini",
            ));
        }

        let now = OffsetDateTime::now_utc();
        let cat = Category {
            id: record.id,
            workspace_id: record.workspace_id,
            parent_id: record.parent_id,
            slug: None,
            name: record.name,
            kind: record.kind,
            budget_group: record.budget_group,
            is_system_default: false,
            is_uncategorized_bucket: false,
            icon_slug: record.icon_slug,
            color_hex: record.color_hex,
            sort_order: record.sort_order,
            archived_at: None,
            created_at: now,
            updated_at: now,
        };
        st.categories.insert(cat.id, cat.clone());
        Ok(cat)
    }

    async fn list_categories(
        &self,
        workspace_id: Uuid,
        kind: Option<CategoryKind>,
        include_archived: bool,
    ) -> AppResult<Vec<Category>> {
        let st = self.inner.lock().expect("lock");
        let mut out: Vec<Category> = st
            .categories
            .values()
            .filter(|c| c.workspace_id == workspace_id)
            .filter(|c| include_archived || c.archived_at.is_none())
            .filter(|c| kind.is_none_or(|k| c.kind == k))
            .cloned()
            .collect();
        out.sort_by_key(|c| (c.sort_order, c.name.clone()));
        Ok(out)
    }

    async fn find_category_by_id(
        &self,
        workspace_id: Uuid,
        category_id: Uuid,
    ) -> AppResult<Option<Category>> {
        let st = self.inner.lock().expect("lock");
        Ok(st
            .categories
            .get(&category_id)
            .filter(|c| c.workspace_id == workspace_id && c.archived_at.is_none())
            .cloned())
    }

    async fn update_category(
        &self,
        workspace_id: Uuid,
        category_id: Uuid,
        patch: UpdateCategoryPatch,
    ) -> AppResult<Category> {
        let mut st = self.inner.lock().expect("lock");
        let cat = st
            .categories
            .get_mut(&category_id)
            .filter(|c| c.workspace_id == workspace_id && c.archived_at.is_none())
            .ok_or_else(|| {
                AppError::not_found(ErrorReason::NotFound, "Kategori tidak ditemukan")
            })?;
        if let Some(p) = patch.parent_id {
            cat.parent_id = Some(p);
        }
        if let Some(n) = patch.name {
            cat.name = n;
        }
        if let Some(bg) = patch.budget_group {
            cat.budget_group = Some(bg);
        }
        if let Some(icon) = patch.icon_slug {
            cat.icon_slug = icon;
        }
        if let Some(color) = patch.color_hex {
            cat.color_hex = color;
        }
        if let Some(order) = patch.sort_order {
            cat.sort_order = order;
        }
        cat.updated_at = OffsetDateTime::now_utc();
        Ok(cat.clone())
    }

    async fn count_active_subcategories(
        &self,
        workspace_id: Uuid,
        parent_id: Uuid,
    ) -> AppResult<i64> {
        let st = self.inner.lock().expect("lock");
        let cnt = st
            .categories
            .values()
            .filter(|c| {
                c.workspace_id == workspace_id
                    && c.parent_id == Some(parent_id)
                    && c.archived_at.is_none()
            })
            .count();
        Ok(i64::try_from(cnt).unwrap_or(0))
    }

    async fn archive_category(&self, workspace_id: Uuid, category_id: Uuid) -> AppResult<()> {
        let mut st = self.inner.lock().expect("lock");
        let cat = st
            .categories
            .get_mut(&category_id)
            .filter(|c| c.workspace_id == workspace_id && c.archived_at.is_none())
            .ok_or_else(|| {
                AppError::not_found(ErrorReason::NotFound, "Kategori tidak ditemukan")
            })?;
        cat.archived_at = Some(OffsetDateTime::now_utc());
        Ok(())
    }

    async fn create_rule(&self, record: NewRuleRecord) -> AppResult<CategorizationRule> {
        let mut st = self.inner.lock().expect("lock");
        let now = OffsetDateTime::now_utc();
        let rule = CategorizationRule {
            id: record.id,
            workspace_id: record.workspace_id,
            priority: record.priority,
            match_operator: record.match_operator,
            pattern_upper: record.pattern_upper,
            direction: record.direction,
            canonical_merchant_name: record.canonical_merchant_name,
            target_category_id: record.target_category_id,
            is_active: true,
            created_by: record.created_by,
            created_at: now,
            updated_at: now,
        };
        st.rules.insert(rule.id, rule.clone());
        Ok(rule)
    }

    async fn list_rules(&self, workspace_id: Uuid) -> AppResult<Vec<CategorizationRule>> {
        let st = self.inner.lock().expect("lock");
        let mut out: Vec<CategorizationRule> = st
            .rules
            .values()
            .filter(|r| r.workspace_id == workspace_id)
            .cloned()
            .collect();
        out.sort_by_key(|r| (r.priority, r.id));
        Ok(out)
    }

    async fn find_rule_by_id(
        &self,
        workspace_id: Uuid,
        rule_id: Uuid,
    ) -> AppResult<Option<CategorizationRule>> {
        let st = self.inner.lock().expect("lock");
        Ok(st
            .rules
            .get(&rule_id)
            .filter(|r| r.workspace_id == workspace_id)
            .cloned())
    }

    async fn update_rule(
        &self,
        workspace_id: Uuid,
        rule_id: Uuid,
        patch: UpdateRulePatch,
    ) -> AppResult<CategorizationRule> {
        let mut st = self.inner.lock().expect("lock");
        let rule = st
            .rules
            .get_mut(&rule_id)
            .filter(|r| r.workspace_id == workspace_id)
            .ok_or_else(|| {
                AppError::not_found(ErrorReason::NotFound, "Aturan kategorisasi tidak ditemukan")
            })?;
        if let Some(p) = patch.priority {
            rule.priority = p;
        }
        if let Some(op) = patch.match_operator {
            rule.match_operator = op;
        }
        if let Some(pat) = patch.pattern_upper {
            rule.pattern_upper = pat;
        }
        if let Some(dir) = patch.direction {
            rule.direction = dir;
        }
        if let Some(name) = patch.canonical_merchant_name {
            rule.canonical_merchant_name = name;
        }
        if let Some(target) = patch.target_category_id {
            rule.target_category_id = target;
        }
        if let Some(active) = patch.is_active {
            rule.is_active = active;
        }
        rule.updated_at = OffsetDateTime::now_utc();
        Ok(rule.clone())
    }

    async fn delete_rule(&self, workspace_id: Uuid, rule_id: Uuid) -> AppResult<()> {
        let mut st = self.inner.lock().expect("lock");
        let exists = st
            .rules
            .get(&rule_id)
            .is_some_and(|r| r.workspace_id == workspace_id);
        if !exists {
            return Err(AppError::not_found(
                ErrorReason::NotFound,
                "Aturan kategorisasi tidak ditemukan",
            ));
        }
        st.rules.remove(&rule_id);
        Ok(())
    }

    async fn list_global_merchant_rules(&self) -> AppResult<Vec<GlobalMerchantRule>> {
        Ok(self.inner.lock().expect("lock").global_rules.clone())
    }
}

fn build_mock_category_router() -> (Router, MockCategoryStore) {
    let store = MockCategoryStore::new();
    let cache = HybridCache::l1_only();
    let secret = SecretString::from("fin202-jwt-secret-at-least-32-characters-long!");

    let usecase = CategoryUsecase::new(store.clone());
    let auth_guard = AuthGuardState {
        jwt_access_secret: secret,
        cache: cache.clone(),
    };
    let ws_guard = WorkspaceGuardState {
        resolver: store.clone(),
        cache,
    };

    let router = category_routes(usecase, auth_guard, ws_guard)
        .layer(middleware::from_fn(correlation_id_middleware));
    (router, store)
}

async fn read_json(resp: axum::response::Response) -> serde_json::Value {
    let bytes = to_bytes(resp.into_body(), 64 * 1024).await.expect("bytes");
    serde_json::from_slice(&bytes).expect("json")
}

#[test]
fn deterministic_rule_engine_matches_real_indonesian_statements_sub_millisecond() {
    let ws_id = Uuid::now_v7();
    let categories = seed_standard_categories_for(ws_id);
    let global_rules = sample_indonesian_global_rules();

    let cases = [
        (
            "QRIS IDM FIEV SPBU TAMAN",
            RuleDirection::Outgoing,
            "makanan_minuman",
            "Indomaret",
            false,
        ),
        (
            "KCI C Access Topup",
            RuleDirection::Outgoing,
            "transportasi",
            "Commuter Line (KRL)",
            false,
        ),
        (
            "PAKUAN NUSANTARA",
            RuleDirection::Outgoing,
            "transportasi",
            "Parkir Pakuan Nusantara",
            false,
        ),
        (
            "LWSN_6A35_STASIUN SUDIRMA",
            RuleDirection::Outgoing,
            "makanan_minuman",
            "Lawson",
            false,
        ),
        (
            "Savings Interest 2026-10-15",
            RuleDirection::Incoming,
            "dividen_bunga",
            "Bunga Tabungan Harian",
            true,
        ),
    ];

    for (raw_desc, dir, expected_slug, expected_merchant, expected_micro) in cases {
        let start = Instant::now();
        let mut last_res = None;
        for _ in 0..50 {
            last_res = Some(evaluate_description(
                raw_desc,
                dir,
                &[],
                &global_rules,
                &categories,
            ));
        }
        let avg_micros = start.elapsed().as_micros() / 50;
        let res = last_res.expect("result");

        assert!(res.matched, "Expected `{raw_desc}` to match");
        assert_eq!(res.source, RuleMatchSource::GlobalMerchantDictionary);
        assert_eq!(res.category_slug.as_deref(), Some(expected_slug));
        assert_eq!(
            res.canonical_merchant_name.as_deref(),
            Some(expected_merchant)
        );
        assert_eq!(res.is_micro_interest, expected_micro);
        assert!(!res.needs_category_review);
        assert!(res.category_id.is_some());
        assert!(
            avg_micros < 1_000,
            "Average evaluation of `{raw_desc}` took {avg_micros}us (must be < 1000us / 1ms)"
        );
    }

    // Unrecognized merchant falls back to protected `Belum Dikategorikan` with needs_category_review = true
    let fallback = evaluate_description(
        "WARUNG MISTERIUS 99",
        RuleDirection::Outgoing,
        &[],
        &global_rules,
        &categories,
    );
    assert!(!fallback.matched);
    assert_eq!(fallback.source, RuleMatchSource::FallbackUncategorized);
    assert_eq!(fallback.category_slug.as_deref(), Some("uncategorized"));
    assert!(fallback.needs_category_review);
}

#[tokio::test]
async fn categories_50_30_20_invariants_system_protection_and_workspace_rule_override() {
    let (app, store) = build_mock_category_router();
    let owner_id = Uuid::now_v7();
    let ws_id = Uuid::now_v7();
    let jwt = store.seed_workspace(owner_id, ws_id, WorkspaceRole::Owner);
    let uncat_id = store.find_category_id_by_slug(ws_id, "uncategorized");

    // 1. Reject EXPENSE without budgetGroup -> 400 CATEGORY_KIND_MISMATCH
    let bad_expense = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/categories")
                .header(AUTHORIZATION, format!("Bearer {jwt}"))
                .header(HEADER_WORKSPACE_ID, ws_id.to_string())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"name":"Jajan","kind":"EXPENSE"}"#))
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(bad_expense.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        read_json(bad_expense).await["status"],
        "CATEGORY_KIND_MISMATCH"
    );

    // 2. Reject INCOME with budgetGroup -> 400 CATEGORY_KIND_MISMATCH
    let bad_income = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/categories")
                .header(AUTHORIZATION, format!("Bearer {jwt}"))
                .header(HEADER_WORKSPACE_ID, ws_id.to_string())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"name":"Royalti","kind":"INCOME","budgetGroup":"WANTS"}"#,
                ))
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(bad_income.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        read_json(bad_income).await["status"],
        "CATEGORY_KIND_MISMATCH"
    );

    // 3. Protect system `Belum Dikategorikan` bucket from deletion -> 403 PROTECTED_SYSTEM_CATEGORY
    let del_uncat = app
        .clone()
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri(format!("/api/v1/categories/{uncat_id}"))
                .header(AUTHORIZATION, format!("Bearer {jwt}"))
                .header(HEADER_WORKSPACE_ID, ws_id.to_string())
                .body(Body::empty())
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(del_uncat.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        read_json(del_uncat).await["status"],
        "PROTECTED_SYSTEM_CATEGORY"
    );

    // 4. Create custom EXPENSE category (`Jajan Kantor`, WANTS, #FF9900) + duplicate rejection (409)
    let custom_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/categories")
                .header(AUTHORIZATION, format!("Bearer {jwt}"))
                .header(HEADER_WORKSPACE_ID, ws_id.to_string())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r##"{"name":"Jajan Kantor","kind":"EXPENSE","budgetGroup":"WANTS","colorHex":"#FF9900"}"##,
                ))
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(custom_resp.status(), StatusCode::CREATED);
    let custom_cat_id = read_json(custom_resp).await["data"]["id"]
        .as_str()
        .expect("id")
        .to_string();

    let dup_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/categories")
                .header(AUTHORIZATION, format!("Bearer {jwt}"))
                .header(HEADER_WORKSPACE_ID, ws_id.to_string())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"name":"jajan kantor","kind":"EXPENSE","budgetGroup":"WANTS"}"#,
                ))
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(dup_resp.status(), StatusCode::CONFLICT);
    assert_eq!(
        read_json(dup_resp).await["status"],
        "DUPLICATE_CATEGORY_NAME"
    );

    // 5. Create Workspace User-Learned Rule overriding global `IDM ` -> maps to `Jajan Kantor`!
    let rule_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/categorization-rules")
                .header(AUTHORIZATION, format!("Bearer {jwt}"))
                .header(HEADER_WORKSPACE_ID, ws_id.to_string())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(format!(
                    r#"{{"priority":10,"matchOperator":"CONTAINS","pattern":"IDM ","direction":"OUTGOING","canonicalMerchantName":"Indomaret Kantor","targetCategoryId":"{custom_cat_id}"}}"#
                )))
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(rule_resp.status(), StatusCode::CREATED);
    let rule_id = read_json(rule_resp).await["data"]["id"]
        .as_str()
        .expect("rid")
        .to_string();

    let eval_override = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/categorization-rules/evaluate")
                .header(AUTHORIZATION, format!("Bearer {jwt}"))
                .header(HEADER_WORKSPACE_ID, ws_id.to_string())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"description":"QRIS IDM FIEV SPBU TAMAN","direction":"OUTGOING"}"#,
                ))
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(eval_override.status(), StatusCode::OK);
    let eval_json = read_json(eval_override).await;
    assert_eq!(eval_json["data"]["source"], "WORKSPACE_RULE");
    assert_eq!(eval_json["data"]["categoryId"], custom_cat_id);
    assert_eq!(
        eval_json["data"]["canonicalMerchantName"],
        "Indomaret Kantor"
    );

    // 6. Delete workspace rule -> next evaluation falls back cleanly to Global Indonesian Merchant Dictionary!
    let del_rule = app
        .clone()
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri(format!("/api/v1/categorization-rules/{rule_id}"))
                .header(AUTHORIZATION, format!("Bearer {jwt}"))
                .header(HEADER_WORKSPACE_ID, ws_id.to_string())
                .body(Body::empty())
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(del_rule.status(), StatusCode::OK);

    let eval_global = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/categorization-rules/evaluate")
                .header(AUTHORIZATION, format!("Bearer {jwt}"))
                .header(HEADER_WORKSPACE_ID, ws_id.to_string())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"description":"QRIS IDM FIEV SPBU TAMAN","direction":"OUTGOING"}"#,
                ))
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(eval_global.status(), StatusCode::OK);
    let global_json = read_json(eval_global).await;
    assert_eq!(global_json["data"]["source"], "GLOBAL_MERCHANT_DICTIONARY");
    assert_eq!(global_json["data"]["categorySlug"], "makanan_minuman");
    assert_eq!(global_json["data"]["canonicalMerchantName"], "Indomaret");

    // 7. Full Category CRUD edge cases: GET, PATCH (valid + empty no-op + bad color), sub-category + parent-archive guard, rule list & update
    let get_cat = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/categories/{custom_cat_id}"))
                .header(AUTHORIZATION, format!("Bearer {jwt}"))
                .header(HEADER_WORKSPACE_ID, ws_id.to_string())
                .body(Body::empty())
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(get_cat.status(), StatusCode::OK);

    let bad_color = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PATCH")
                .uri(format!("/api/v1/categories/{custom_cat_id}"))
                .header(AUTHORIZATION, format!("Bearer {jwt}"))
                .header(HEADER_WORKSPACE_ID, ws_id.to_string())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(r##"{"colorHex":"#ZZZZZZ"}"##))
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(bad_color.status(), StatusCode::BAD_REQUEST);

    let empty_patch = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PATCH")
                .uri(format!("/api/v1/categories/{custom_cat_id}"))
                .header(AUTHORIZATION, format!("Bearer {jwt}"))
                .header(HEADER_WORKSPACE_ID, ws_id.to_string())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{}"#))
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(empty_patch.status(), StatusCode::BAD_REQUEST);

    let ok_patch = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PATCH")
                .uri(format!("/api/v1/categories/{custom_cat_id}"))
                .header(AUTHORIZATION, format!("Bearer {jwt}"))
                .header(HEADER_WORKSPACE_ID, ws_id.to_string())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r##"{"name":"Jajan & Kopi","budgetGroup":"WANTS","iconSlug":"coffee","colorHex":"#AA5500","sortOrder":40}"##,
                ))
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(ok_patch.status(), StatusCode::OK);

    // Create sub-category under custom_cat_id -> blocks parent archive (409); archiving child first succeeds!
    let sub_cat = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/categories")
                .header(AUTHORIZATION, format!("Bearer {jwt}"))
                .header(HEADER_WORKSPACE_ID, ws_id.to_string())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(format!(
                    r#"{{"parentId":"{custom_cat_id}","name":"Kopi Susu","kind":"EXPENSE","budgetGroup":"WANTS"}}"#
                )))
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(sub_cat.status(), StatusCode::CREATED);
    let sub_cat_id = read_json(sub_cat).await["data"]["id"]
        .as_str()
        .expect("sid")
        .to_string();

    // 3rd-level grandchild rejected (400) & parent-uncategorized rejected (400)
    let grandchild = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/categories")
                .header(AUTHORIZATION, format!("Bearer {jwt}"))
                .header(HEADER_WORKSPACE_ID, ws_id.to_string())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(format!(
                    r#"{{"parentId":"{sub_cat_id}","name":"Es Kopi","kind":"EXPENSE","budgetGroup":"WANTS"}}"#
                )))
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(grandchild.status(), StatusCode::BAD_REQUEST);

    let parent_archive_blocked = app
        .clone()
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri(format!("/api/v1/categories/{custom_cat_id}"))
                .header(AUTHORIZATION, format!("Bearer {jwt}"))
                .header(HEADER_WORKSPACE_ID, ws_id.to_string())
                .body(Body::empty())
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(parent_archive_blocked.status(), StatusCode::CONFLICT);

    // Rule create -> list -> PATCH -> delete
    let rule_2 = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/categorization-rules")
                .header(AUTHORIZATION, format!("Bearer {jwt}"))
                .header(HEADER_WORKSPACE_ID, ws_id.to_string())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(format!(
                    r#"{{"matchOperator":"STARTS_WITH","pattern":"KOPKEN","targetCategoryId":"{sub_cat_id}"}}"#
                )))
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(rule_2.status(), StatusCode::CREATED);
    let rule_2_id = read_json(rule_2).await["data"]["id"]
        .as_str()
        .expect("r2")
        .to_string();

    let list_rules = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/categorization-rules")
                .header(AUTHORIZATION, format!("Bearer {jwt}"))
                .header(HEADER_WORKSPACE_ID, ws_id.to_string())
                .body(Body::empty())
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(list_rules.status(), StatusCode::OK);

    let patch_rule = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PATCH")
                .uri(format!("/api/v1/categorization-rules/{rule_2_id}"))
                .header(AUTHORIZATION, format!("Bearer {jwt}"))
                .header(HEADER_WORKSPACE_ID, ws_id.to_string())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(format!(
                    r#"{{"priority":5,"matchOperator":"EXACT","pattern":"KOPKEN JKT","direction":"OUTGOING","canonicalMerchantName":"Kopi Kenangan","targetCategoryId":"{custom_cat_id}","isActive":false}}"#
                )))
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(patch_rule.status(), StatusCode::OK);

    let archive_sub = app
        .clone()
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri(format!("/api/v1/categories/{sub_cat_id}"))
                .header(AUTHORIZATION, format!("Bearer {jwt}"))
                .header(HEADER_WORKSPACE_ID, ws_id.to_string())
                .body(Body::empty())
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(archive_sub.status(), StatusCode::OK);

    let archive_parent = app
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri(format!("/api/v1/categories/{custom_cat_id}"))
                .header(AUTHORIZATION, format!("Bearer {jwt}"))
                .header(HEADER_WORKSPACE_ID, ws_id.to_string())
                .body(Body::empty())
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(archive_parent.status(), StatusCode::OK);
}

#[tokio::test]
async fn live_postgres_fin_202_categories_and_real_global_merchant_evaluation_e2e() {
    let Ok(db_url) = std::env::var("TEST_DATABASE_URL") else {
        if std::env::var("CI").is_ok() {
            panic!("TEST_DATABASE_URL must be configured in CI environment");
        }
        eprintln!("SKIPPING live PostgreSQL FIN-202 E2E test (set TEST_DATABASE_URL to run)");
        return;
    };

    let db_secret = SecretString::from(db_url);
    run_migrations(&db_secret).await.expect("migrations");

    let cfg = AppConfig {
        app_name: "velo-fin202-e2e".to_string(),
        app_env: AppEnv::Development,
        http_host: "127.0.0.1".to_string(),
        http_port: 8080,
        cors_allowed_origins: vec!["http://localhost:3000".to_string()],
        rate_limit_per_minute: NonZeroU32::new(200).expect("200"),
        jwt_access_secret: SecretString::from("fin202-live-jwt-secret-at-least-32-chars!!"),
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

    let email = format!("fin202-{}@velo.test", Uuid::now_v7());
    let reg = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/auth/register")
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(format!(
                    r#"{{"email":"{email}","fullName":"FIN202 User","password":"StrongPassword123","clientPlatform":"ANDROID"}}"#
                )))
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(reg.status(), StatusCode::CREATED);
    let reg_json = read_json(reg).await;
    let uid: Uuid = reg_json["data"]["user"]["id"]
        .as_str()
        .expect("uid")
        .parse()
        .expect("uuid");
    let ws_id: Uuid = reg_json["data"]["defaultWorkspaceId"]
        .as_str()
        .expect("ws")
        .parse()
        .expect("uuid");
    let at = reg_json["data"]["accessToken"]
        .as_str()
        .expect("at")
        .to_string();

    // 1. Evaluate all 4 real bank statement strings directly against live Postgres seeded global_merchant_dictionary!
    for (desc, expected_slug) in [
        ("QRIS IDM FIEV SPBU TAMAN", "makanan_minuman"),
        ("KCI C Access Topup", "transportasi"),
        ("PAKUAN NUSANTARA", "transportasi"),
        ("LWSN_6A35_STASIUN SUDIRMA", "makanan_minuman"),
    ] {
        let eval_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/v1/categorization-rules/evaluate")
                    .header(AUTHORIZATION, format!("Bearer {at}"))
                    .header(CONTENT_TYPE, "application/json")
                    .body(Body::from(format!(
                        r#"{{"description":"{desc}","direction":"OUTGOING"}}"#
                    )))
                    .expect("r"),
            )
            .await
            .expect("resp");
        assert_eq!(eval_resp.status(), StatusCode::OK);
        let j = read_json(eval_resp).await;
        assert_eq!(j["data"]["categorySlug"], expected_slug, "desc={desc}");
        assert_eq!(j["data"]["needsCategoryReview"], false);
    }

    // 2. Verify list categories returns 20 seeded categories and protects `uncategorized`
    let list_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/categories")
                .header(AUTHORIZATION, format!("Bearer {at}"))
                .body(Body::empty())
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(list_resp.status(), StatusCode::OK);
    let list_json = read_json(list_resp).await;
    let cats = list_json["data"].as_array().expect("arr");
    assert_eq!(cats.len(), 20);
    let uncat_id = cats
        .iter()
        .find(|c| c["isUncategorizedBucket"] == true)
        .expect("uncat")["id"]
        .as_str()
        .expect("id");

    let del_uncat = app
        .clone()
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri(format!("/api/v1/categories/{uncat_id}"))
                .header(AUTHORIZATION, format!("Bearer {at}"))
                .body(Body::empty())
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(del_uncat.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        read_json(del_uncat).await["status"],
        "PROTECTED_SYSTEM_CATEGORY"
    );

    // 3. Exercise full live Postgres Category & CategorizationRule CRUD
    let created_cat = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/categories")
                .header(AUTHORIZATION, format!("Bearer {at}"))
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r##"{"name":"Langganan Cloud","kind":"EXPENSE","budgetGroup":"WANTS","iconSlug":"cloud","colorHex":"#112233"}"##,
                ))
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(created_cat.status(), StatusCode::CREATED);
    let cat_id = read_json(created_cat).await["data"]["id"]
        .as_str()
        .expect("cid")
        .to_string();

    let get_c = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/categories/{cat_id}"))
                .header(AUTHORIZATION, format!("Bearer {at}"))
                .body(Body::empty())
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(get_c.status(), StatusCode::OK);

    let patch_c = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PATCH")
                .uri(format!("/api/v1/categories/{cat_id}"))
                .header(AUTHORIZATION, format!("Bearer {at}"))
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r##"{"name":"Cloud & Hosting","colorHex":"#445566"}"##,
                ))
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(patch_c.status(), StatusCode::OK);

    let create_r = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/categorization-rules")
                .header(AUTHORIZATION, format!("Bearer {at}"))
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(format!(
                    r#"{{"priority":15,"matchOperator":"CONTAINS","pattern":"DIGITALOCEAN","direction":"OUTGOING","canonicalMerchantName":"DigitalOcean","targetCategoryId":"{cat_id}"}}"#
                )))
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(create_r.status(), StatusCode::CREATED);
    let rule_id = read_json(create_r).await["data"]["id"]
        .as_str()
        .expect("rid")
        .to_string();

    let list_r = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/categorization-rules")
                .header(AUTHORIZATION, format!("Bearer {at}"))
                .body(Body::empty())
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(list_r.status(), StatusCode::OK);
    assert_eq!(
        read_json(list_r).await["data"].as_array().expect("a").len(),
        1
    );

    let patch_r = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PATCH")
                .uri(format!("/api/v1/categorization-rules/{rule_id}"))
                .header(AUTHORIZATION, format!("Bearer {at}"))
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"priority":12,"canonicalMerchantName":"DigitalOcean Cloud"}"#,
                ))
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(patch_r.status(), StatusCode::OK);

    let del_r = app
        .clone()
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri(format!("/api/v1/categorization-rules/{rule_id}"))
                .header(AUTHORIZATION, format!("Bearer {at}"))
                .body(Body::empty())
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(del_r.status(), StatusCode::OK);

    let del_c = app
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri(format!("/api/v1/categories/{cat_id}"))
                .header(AUTHORIZATION, format!("Bearer {at}"))
                .body(Body::empty())
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(del_c.status(), StatusCode::OK);

    // Cleanup
    let _ = sqlx::query("DELETE FROM workspaces WHERE id = $1")
        .bind(ws_id)
        .execute(&pool)
        .await;
    let _ = sqlx::query("DELETE FROM users WHERE id = $1")
        .bind(uid)
        .execute(&pool)
        .await;
}
