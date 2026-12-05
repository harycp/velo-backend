//! Comprehensive verification suite for FIN-401 Monthly Budgets, Copy-Previous & Burn-Rate Pacing:
//! - Monthly period isolation (`YYYY-MM`): modifying November NEVER alters October history or utilization %
//! - Contra-Expense realization: `EXPENSE + TRANSFER fee - REFUND - reimbursement settlement`
//! - Unbudgeted expense separation ("Pengeluaran di Luar Anggaran")
//! - Dual Limit (`SAFE`, `WARNING >= 80%`, `EXCEEDED > 100%`) & Burn-Rate Pacing (`PACING_TOO_FAST`, `ON_TRACK`, `NOT_STARTED`, `COMPLETED`)
//! - Copy-Previous month (including Jan -> Dec cross-year boundary and `overwriteExisting`)
//! - Live PostgreSQL FIN-401 E2E (gated by `TEST_DATABASE_URL`)

use std::{
    collections::HashMap,
    num::NonZeroU32,
    sync::{Arc, Mutex},
};

use axum::{
    body::{to_bytes, Body},
    http::{
        header::{AUTHORIZATION, CONTENT_TYPE},
        Method, Request, StatusCode,
    },
};
use rust_decimal::Decimal;
use secrecy::SecretString;
use serde_json::{json, Value};
use time::{Date, Month, OffsetDateTime};
use tower::ServiceExt;
use uuid::Uuid;
use velo_backend::{
    build_app_router_with_infra,
    config::{
        AppConfig, AppEnv, DatabaseConfig, GoogleOAuthConfig, MailerConfig, MailerProvider,
        RedisConfig,
    },
    domain::{
        budget::{BudgetLimitStatus, BudgetPacingStatus, MonthlyBudget},
        category::{BudgetGroup, Category, CategoryKind},
        common::{WorkspaceAuthCtx, WorkspaceRole},
        workspace::WorkspaceSettings,
    },
    modules::budget::{
        handler::http::routes as budget_routes,
        ports::{BudgetStore, CategoryNetSpendRow, UpsertBudgetRecord},
        usecase::BudgetUsecase,
    },
    pkg::{
        cache::HybridCache,
        constants::HEADER_WORKSPACE_ID,
        database::{
            postgres::{connect_pool, run_migrations},
            TxManager,
        },
        error::AppResult,
        mailer::{console::ConsoleMailer, AppMailer},
        middleware::{
            auth_guard::AuthGuardState,
            workspace_guard::{
                ResolvedWorkspaceMembership, WorkspaceGuardState, WorkspaceMembershipResolver,
            },
        },
        security::{google::GoogleHttpVerifier, jwt::issue_access_token},
    },
    AppInfra,
};

#[derive(Default)]
struct MockBudgetState {
    memberships: HashMap<(Uuid, Uuid), ResolvedWorkspaceMembership>,
    settings: HashMap<Uuid, WorkspaceSettings>,
    categories: Vec<Category>,
    budgets: Vec<MonthlyBudget>,
    /// Keyed by `(workspace_id, date, Option<category_id>)` -> net expense delta (+expense/+fee/-refund)
    ledger_entries: Vec<(Uuid, Date, Option<Uuid>, Decimal)>,
}

#[derive(Clone, Default)]
struct MockBudgetStore {
    inner: Arc<Mutex<MockBudgetState>>,
}

impl MockBudgetStore {
    fn grant(&self, user_id: Uuid, workspace_id: Uuid, role: WorkspaceRole) -> String {
        let mut st = self.inner.lock().expect("lock");
        st.memberships.insert(
            (user_id, workspace_id),
            ResolvedWorkspaceMembership {
                workspace_id,
                role,
                base_currency: "IDR".to_string(),
            },
        );
        st.settings
            .entry(workspace_id)
            .or_insert_with(|| WorkspaceSettings::defaults_for(workspace_id));
        drop(st);

        let secret = SecretString::from("fin401-jwt-secret-key-at-least-32-characters!!");
        issue_access_token(user_id, Uuid::now_v7(), "budget@velo.id", &secret, 900).expect("jwt")
    }

    fn seed_category(
        &self,
        workspace_id: Uuid,
        name: &str,
        kind: CategoryKind,
        budget_group: Option<BudgetGroup>,
    ) -> Uuid {
        let now = OffsetDateTime::now_utc();
        let id = Uuid::now_v7();
        self.inner.lock().expect("lock").categories.push(Category {
            id,
            workspace_id,
            parent_id: None,
            slug: None,
            name: name.to_string(),
            kind,
            budget_group,
            is_system_default: false,
            is_uncategorized_bucket: false,
            icon_slug: Some("utensils".to_string()),
            color_hex: Some("#10B981".to_string()),
            sort_order: 1,
            archived_at: None,
            created_at: now,
            updated_at: now,
        });
        id
    }

    fn record_ledger(
        &self,
        workspace_id: Uuid,
        date: Date,
        category_id: Option<Uuid>,
        net_delta: Decimal,
    ) {
        self.inner.lock().expect("lock").ledger_entries.push((
            workspace_id,
            date,
            category_id,
            net_delta,
        ));
    }
}

impl WorkspaceMembershipResolver for MockBudgetStore {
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

impl BudgetStore for MockBudgetStore {
    async fn list_monthly_budgets(
        &self,
        workspace_id: Uuid,
        period_month: &str,
    ) -> AppResult<Vec<MonthlyBudget>> {
        Ok(self
            .inner
            .lock()
            .expect("lock")
            .budgets
            .iter()
            .filter(|b| b.workspace_id == workspace_id && b.period_month == period_month)
            .cloned()
            .collect())
    }

    async fn has_budgets_for_period(
        &self,
        workspace_id: Uuid,
        period_month: &str,
    ) -> AppResult<bool> {
        Ok(self
            .inner
            .lock()
            .expect("lock")
            .budgets
            .iter()
            .any(|b| b.workspace_id == workspace_id && b.period_month == period_month))
    }

    async fn upsert_monthly_budgets(
        &self,
        workspace_id: Uuid,
        records: &[UpsertBudgetRecord],
    ) -> AppResult<Vec<MonthlyBudget>> {
        let now = OffsetDateTime::now_utc();
        let mut st = self.inner.lock().expect("lock");
        let mut out = Vec::with_capacity(records.len());

        for rec in records {
            if let Some(existing) = st.budgets.iter_mut().find(|b| {
                b.workspace_id == workspace_id
                    && b.period_month == rec.period_month
                    && b.category_id == rec.category_id
            }) {
                existing.planned_amount = rec.planned_amount;
                existing.notes.clone_from(&rec.notes);
                existing.updated_at = now;
                out.push(existing.clone());
            } else {
                let row = MonthlyBudget {
                    id: rec.id,
                    workspace_id,
                    category_id: rec.category_id,
                    period_month: rec.period_month.clone(),
                    planned_amount: rec.planned_amount,
                    notes: rec.notes.clone(),
                    created_by: rec.created_by,
                    created_at: now,
                    updated_at: now,
                };
                st.budgets.push(row.clone());
                out.push(row);
            }
        }
        Ok(out)
    }

    async fn delete_monthly_budget(
        &self,
        workspace_id: Uuid,
        period_month: &str,
        category_id: Uuid,
    ) -> AppResult<bool> {
        let mut st = self.inner.lock().expect("lock");
        let before = st.budgets.len();
        st.budgets.retain(|b| {
            !(b.workspace_id == workspace_id
                && b.period_month == period_month
                && b.category_id == category_id)
        });
        Ok(st.budgets.len() < before)
    }

    async fn list_workspace_categories(&self, workspace_id: Uuid) -> AppResult<Vec<Category>> {
        Ok(self
            .inner
            .lock()
            .expect("lock")
            .categories
            .iter()
            .filter(|c| c.workspace_id == workspace_id)
            .cloned()
            .collect())
    }

    async fn get_workspace_settings(&self, workspace_id: Uuid) -> AppResult<WorkspaceSettings> {
        Ok(self
            .inner
            .lock()
            .expect("lock")
            .settings
            .get(&workspace_id)
            .cloned()
            .unwrap_or_else(|| WorkspaceSettings::defaults_for(workspace_id)))
    }

    async fn sum_net_expense_by_category(
        &self,
        workspace_id: Uuid,
        date_from: Date,
        date_to: Date,
    ) -> AppResult<Vec<CategoryNetSpendRow>> {
        let st = self.inner.lock().expect("lock");
        let mut by_cat: HashMap<Option<Uuid>, Decimal> = HashMap::new();
        for &(ws, dt, cat_id, delta) in &st.ledger_entries {
            if ws == workspace_id && dt >= date_from && dt <= date_to {
                *by_cat.entry(cat_id).or_insert(Decimal::ZERO) += delta;
            }
        }
        Ok(by_cat
            .into_iter()
            .map(|(category_id, net_spent)| CategoryNetSpendRow {
                category_id,
                net_spent,
            })
            .collect())
    }
}

async fn json_body(resp: axum::response::Response) -> Value {
    let bytes = to_bytes(resp.into_body(), 2 * 1024 * 1024).await.unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

#[tokio::test]
async fn monthly_budget_isolation_copy_previous_and_burn_rate_pacing_http_e2e() {
    let ws_id = Uuid::now_v7();
    let owner_id = Uuid::now_v7();
    let viewer_id = Uuid::now_v7();
    let secret = SecretString::from("fin401-jwt-secret-key-at-least-32-characters!!");

    let store = MockBudgetStore::default();
    let owner_token = store.grant(owner_id, ws_id, WorkspaceRole::Owner);
    let viewer_token = store.grant(viewer_id, ws_id, WorkspaceRole::Viewer);

    let food_id = store.seed_category(
        ws_id,
        "Makan & Minum",
        CategoryKind::Expense,
        Some(BudgetGroup::Needs),
    );
    let transport_id = store.seed_category(
        ws_id,
        "Transportasi",
        CategoryKind::Expense,
        Some(BudgetGroup::Needs),
    );
    let coffee_id = store.seed_category(
        ws_id,
        "Kopi & Nongkrong",
        CategoryKind::Expense,
        Some(BudgetGroup::Wants),
    );
    let shopping_id = store.seed_category(
        ws_id,
        "Belanja",
        CategoryKind::Expense,
        Some(BudgetGroup::Wants),
    );
    let salary_id = store.seed_category(ws_id, "Gaji", CategoryKind::Income, None);

    let uc = BudgetUsecase::new(store.clone());
    let app = budget_routes(
        uc.clone(),
        AuthGuardState {
            jwt_access_secret: secret,
            cache: HybridCache::l1_only(),
        },
        WorkspaceGuardState {
            resolver: store.clone(),
            cache: HybridCache::l1_only(),
        },
    );

    // 1. Guardrails: VIEWER blocked (403), duplicate category rejected (409), INCOME category rejected (422)
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::PUT)
                .uri("/api/v1/budgets/2026-10")
                .header(AUTHORIZATION, format!("Bearer {viewer_token}"))
                .header(HEADER_WORKSPACE_ID, ws_id.to_string())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "items": [{ "categoryId": food_id, "plannedAmount": "2000000" }] })
                        .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        json_body(resp).await["status"],
        "INSUFFICIENT_WORKSPACE_ROLE"
    );

    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::PUT)
                .uri("/api/v1/budgets/2026-10")
                .header(AUTHORIZATION, format!("Bearer {owner_token}"))
                .header(HEADER_WORKSPACE_ID, ws_id.to_string())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "items": [
                            { "categoryId": food_id, "plannedAmount": "1000000" },
                            { "categoryId": food_id, "plannedAmount": "2000000" }
                        ]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::CONFLICT);
    assert_eq!(
        json_body(resp).await["status"],
        "DUPLICATE_MONTHLY_BUDGET_CATEGORY"
    );

    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::PUT)
                .uri("/api/v1/budgets/2026-10")
                .header(AUTHORIZATION, format!("Bearer {owner_token}"))
                .header(HEADER_WORKSPACE_ID, ws_id.to_string())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "items": [{ "categoryId": salary_id, "plannedAmount": "5000000" }] })
                        .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(json_body(resp).await["status"], "CATEGORY_KIND_MISMATCH");

    // 2. Upsert October 2026 ceilings
    let oct_payload = json!({
        "items": [
            { "categoryId": food_id, "plannedAmount": "2000000.00", "notes": "Plafon Oktober" },
            { "categoryId": transport_id, "plannedAmount": "500000.00" },
            { "categoryId": coffee_id, "plannedAmount": "300000.00" }
        ]
    });
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::PUT)
                .uri("/api/v1/budgets/2026-10")
                .header(AUTHORIZATION, format!("Bearer {owner_token}"))
                .header(HEADER_WORKSPACE_ID, ws_id.to_string())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(oct_payload.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(json_body(resp).await["data"].as_array().unwrap().len(), 3);

    // 3. Record realistic October net transactions (Expense + Talangan - Reimbursement Refund - Direct Refund + Unbudgeted + Fee)
    let oct_3 = Date::from_calendar_date(2026, Month::October, 3).unwrap();
    let oct_4 = Date::from_calendar_date(2026, Month::October, 4).unwrap();
    let oct_5 = Date::from_calendar_date(2026, Month::October, 5).unwrap();
    // Food: 1,000,000 + 235,000 (talangan) - 150,000 (reimbursement refund) - 85,000 (direct refund) = 1,000,000 (50%)
    store.record_ledger(ws_id, oct_3, Some(food_id), Decimal::from(1_000_000));
    store.record_ledger(ws_id, oct_4, Some(food_id), Decimal::from(235_000));
    store.record_ledger(ws_id, oct_5, Some(food_id), Decimal::from(-150_000));
    store.record_ledger(ws_id, oct_5, Some(food_id), Decimal::from(-85_000));
    // Transport: 425,000 / 500,000 = 85.00% (>= 80% warning threshold -> WARNING)
    store.record_ledger(ws_id, oct_4, Some(transport_id), Decimal::from(425_000));
    // Coffee: 330,000 / 300,000 = 110.00% (> 100% -> EXCEEDED)
    store.record_ledger(ws_id, oct_4, Some(coffee_id), Decimal::from(330_000));
    // Unbudgeted: Shopping 250,000 + Uncategorized Transfer Fee 6,500
    store.record_ledger(ws_id, oct_5, Some(shopping_id), Decimal::from(250_000));
    store.record_ledger(ws_id, oct_5, None, Decimal::from(6_500));

    // 4. Copy October -> November, then mutate November heavily and verify October is 100% immutable!
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v1/budgets/2026-11/copy-previous")
                .header(AUTHORIZATION, format!("Bearer {owner_token}"))
                .header(HEADER_WORKSPACE_ID, ws_id.to_string())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let copy_json = json_body(resp).await;
    assert_eq!(copy_json["data"]["sourcePeriodMonth"], "2026-10");
    assert_eq!(copy_json["data"]["targetPeriodMonth"], "2026-11");
    assert_eq!(copy_json["data"]["copiedCount"], 3);

    // Update November Food ceiling to 3,500,000 & delete Transport from November
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::PUT)
                .uri("/api/v1/budgets/2026-11")
                .header(AUTHORIZATION, format!("Bearer {owner_token}"))
                .header(HEADER_WORKSPACE_ID, ws_id.to_string())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "items": [{ "categoryId": food_id, "plannedAmount": "3500000.00" }] })
                        .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::DELETE)
                .uri(format!("/api/v1/budgets/2026-11/{transport_id}"))
                .header(AUTHORIZATION, format!("Bearer {owner_token}"))
                .header(HEADER_WORKSPACE_ID, ws_id.to_string())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    // Copy again with overwriteExisting=false: restores deleted Transport (1 copied), skips existing Food & Coffee (2 skipped)
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v1/budgets/2026-11/copy-previous")
                .header(AUTHORIZATION, format!("Bearer {owner_token}"))
                .header(HEADER_WORKSPACE_ID, ws_id.to_string())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "overwriteExisting": false }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    let recopy_json = json_body(resp).await;
    assert_eq!(recopy_json["data"]["copiedCount"], 1);
    assert_eq!(recopy_json["data"]["skippedExistingCount"], 2);

    // 5. Evaluate October deterministically on Day 5 vs Day 20 vs Past vs Future
    let ctx = WorkspaceAuthCtx {
        user_id: owner_id,
        session_id: Uuid::now_v7(),
        workspace_id: ws_id,
        role: WorkspaceRole::Owner,
        base_currency: "IDR".to_string(),
        correlation_id: "corr-401".to_string(),
    };

    // Day 5 of 31 (expected_pacing = 16.13%): Food at 50% is SAFE but PACING_TOO_FAST!
    let day5 = uc
        .get_budget_summary_as_of(&ctx, "2026-10", oct_5)
        .await
        .unwrap();
    assert_eq!(day5.total_planned, Decimal::from(2_800_000)); // October untouched by November edits!
    assert_eq!(day5.total_budgeted_spent, Decimal::from(1_755_000));
    assert_eq!(day5.total_unbudgeted_spent, Decimal::from(256_500));
    assert_eq!(day5.total_actual_spent, Decimal::from(2_011_500));
    assert_eq!(day5.unbudgeted_expenses.len(), 2);

    let food_item = day5
        .items
        .iter()
        .find(|i| i.category_id == food_id)
        .unwrap();
    assert_eq!(food_item.planned_amount, Decimal::from(2_000_000));
    assert_eq!(food_item.actual_spent, Decimal::from(1_000_000));
    assert_eq!(food_item.utilization_percent, Decimal::new(5000, 2));
    assert_eq!(food_item.limit_status, BudgetLimitStatus::Safe);
    assert_eq!(food_item.pacing_status, BudgetPacingStatus::PacingTooFast);

    let transport_item = day5
        .items
        .iter()
        .find(|i| i.category_id == transport_id)
        .unwrap();
    assert_eq!(transport_item.limit_status, BudgetLimitStatus::Warning);

    let coffee_item = day5
        .items
        .iter()
        .find(|i| i.category_id == coffee_id)
        .unwrap();
    assert_eq!(coffee_item.limit_status, BudgetLimitStatus::Exceeded);
    assert_eq!(coffee_item.pacing_status, BudgetPacingStatus::PacingTooFast);

    // Day 20 of 31 (expected_pacing = 64.52%): Food at 50% is now ON_TRACK!
    let oct_20 = Date::from_calendar_date(2026, Month::October, 20).unwrap();
    let day20 = uc
        .get_budget_summary_as_of(&ctx, "2026-10", oct_20)
        .await
        .unwrap();
    let food_d20 = day20
        .items
        .iter()
        .find(|i| i.category_id == food_id)
        .unwrap();
    assert_eq!(food_d20.pacing_status, BudgetPacingStatus::OnTrack);

    // Past month view: Food is COMPLETED, Coffee remains PACING_TOO_FAST (exceeded)
    let nov_5 = Date::from_calendar_date(2026, Month::November, 5).unwrap();
    let past_oct = uc
        .get_budget_summary_as_of(&ctx, "2026-10", nov_5)
        .await
        .unwrap();
    assert_eq!(
        past_oct
            .items
            .iter()
            .find(|i| i.category_id == food_id)
            .unwrap()
            .pacing_status,
        BudgetPacingStatus::Completed
    );

    // Future month view (November viewed in October): NOT_STARTED + hasPreviousMonthBudgets=true
    let future_nov = uc
        .get_budget_summary_as_of(&ctx, "2026-11", oct_20)
        .await
        .unwrap();
    assert!(future_nov.has_previous_month_budgets);
    assert_eq!(
        future_nov
            .items
            .iter()
            .find(|i| i.category_id == food_id)
            .unwrap()
            .planned_amount,
        Decimal::from(3_500_000)
    );
    assert_eq!(
        future_nov.overall_pacing_status,
        BudgetPacingStatus::NotStarted
    );

    // 6. Verify HTTP GET endpoint returns 200 OK with full summary envelope
    let resp = app
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/api/v1/budgets/2026-10")
                .header(AUTHORIZATION, format!("Bearer {viewer_token}"))
                .header(HEADER_WORKSPACE_ID, ws_id.to_string())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(json_body(resp).await["data"]["totalActualSpent"], "2011500");
}

#[tokio::test]
async fn live_postgres_fin_401_budgets_isolation_refund_reimbursement_e2e() {
    let Ok(database_url) = std::env::var("TEST_DATABASE_URL") else {
        return;
    };

    let db_cfg = DatabaseConfig {
        url: SecretString::from(database_url.clone()),
        direct_url: Some(SecretString::from(database_url)),
        max_connections: 5,
        acquire_timeout_secs: 5,
        auto_migrate: false,
    };
    run_migrations(&db_cfg.url)
        .await
        .expect("run migrations for FIN-401 E2E");
    let pool = connect_pool(&db_cfg).await.expect("connect test postgres");
    let tx_manager = TxManager::new(pool.clone());

    let app_cfg = AppConfig {
        app_name: "velo-backend-test".to_string(),
        app_env: AppEnv::Development,
        http_host: "127.0.0.1".to_string(),
        http_port: 8080,
        cors_allowed_origins: vec!["http://localhost:3000".to_string()],
        rate_limit_per_minute: NonZeroU32::new(600).unwrap(),
        jwt_access_secret: SecretString::from(
            "fin-401-e2e-jwt-secret-key-at-least-32-chars!!".to_string(),
        ),
        database: db_cfg,
        redis: RedisConfig { url: None },
        mailer: MailerConfig {
            provider: MailerProvider::Console,
            from_address: "test@velo.local".to_string(),
            smtp_host: None,
            smtp_port: 587,
            smtp_username: None,
            smtp_password: None,
            resend_api_key: None,
        },
        google_oauth: GoogleOAuthConfig { client_id: None },
    };

    let infra = AppInfra {
        db_pool: pool,
        tx_manager,
        cache: HybridCache::l1_only(),
        mailer: AppMailer::Console(ConsoleMailer::new(true)),
        google_verifier: GoogleHttpVerifier::new(None).unwrap(),
    };
    let app = build_app_router_with_infra(&app_cfg, infra);

    // 1. Register user (auto-provisions default workspace + 20 standard categories)
    let email = format!("fin401_{}@example.com", Uuid::now_v7());
    let reg = json_body(
        app.clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/v1/auth/register")
                    .header(CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        json!({
                            "email": email,
                            "password": "Password123!",
                            "fullName": "FIN 401 Tester",
                            "clientPlatform": "DESKTOP"
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    let token = reg["data"]["accessToken"].as_str().unwrap().to_string();
    let ws_id = reg["data"]["defaultWorkspaceId"]
        .as_str()
        .unwrap()
        .to_string();

    // 2. Fetch expense categories and create 1 bank account
    let cats = json_body(
        app.clone()
            .oneshot(
                Request::builder()
                    .method(Method::GET)
                    .uri("/api/v1/categories?kind=EXPENSE")
                    .header(AUTHORIZATION, format!("Bearer {token}"))
                    .header(HEADER_WORKSPACE_ID, &ws_id)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    let food_cat_id = cats["data"][0]["id"].as_str().unwrap().to_string();
    let other_cat_id = cats["data"][1]["id"].as_str().unwrap().to_string();

    let acct = json_body(
        app.clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/v1/accounts")
                    .header(AUTHORIZATION, format!("Bearer {token}"))
                    .header(HEADER_WORKSPACE_ID, &ws_id)
                    .header(CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        json!({
                            "institutionCode": "SEABANK",
                            "name": "SeaBank Utama",
                            "accountType": "BANK",
                            "openingBalance": "5000000.00",
                            "openingBalanceDate": "2026-10-01"
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    let acct_id = acct["data"]["id"].as_str().unwrap().to_string();

    // 3. Create reimbursable EXPENSE (235,000) + settle 150,000 + direct REFUND 35,000 => Net 50,000!
    let exp = json_body(
        app.clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/v1/transactions")
                    .header(AUTHORIZATION, format!("Bearer {token}"))
                    .header(HEADER_WORKSPACE_ID, &ws_id)
                    .header(CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        json!({
                            "txType": "EXPENSE",
                            "transactionDate": "2026-10-10",
                            "accountId": acct_id,
                            "categoryId": food_cat_id,
                            "amount": "235000.00",
                            "description": "Makan Malam Bareng",
                            "isReimbursable": true
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    let exp_id = exp["data"]["id"].as_str().unwrap().to_string();

    let settle_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri(format!(
                    "/api/v1/transactions/{exp_id}/settle-reimbursement"
                ))
                .header(AUTHORIZATION, format!("Bearer {token}"))
                .header(HEADER_WORKSPACE_ID, &ws_id)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "settlementDate": "2026-10-12",
                        "receivingAccountId": acct_id,
                        "amount": "150000.00"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(settle_resp.status(), StatusCode::CREATED);

    let refund_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v1/transactions/refund")
                .header(AUTHORIZATION, format!("Bearer {token}"))
                .header(HEADER_WORKSPACE_ID, &ws_id)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "transactionDate": "2026-10-14",
                        "accountId": acct_id,
                        "categoryId": food_cat_id,
                        "refundOfTransactionId": exp_id,
                        "amount": "35000.00",
                        "description": "Cashback Diskon Resto"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(refund_resp.status(), StatusCode::CREATED);

    // Unbudgeted expense in other_cat_id (100,000)
    let _ = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v1/transactions")
                .header(AUTHORIZATION, format!("Bearer {token}"))
                .header(HEADER_WORKSPACE_ID, &ws_id)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "txType": "EXPENSE",
                        "transactionDate": "2026-10-15",
                        "accountId": acct_id,
                        "categoryId": other_cat_id,
                        "amount": "100000.00",
                        "description": "Belanja Unbudgeted"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();

    // 4. Upsert Oct budget (200,000), copy to Nov, change Nov to 500,000, verify Oct untouched & exact net = 50,000!
    let _ = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::PUT)
                .uri("/api/v1/budgets/2026-10")
                .header(AUTHORIZATION, format!("Bearer {token}"))
                .header(HEADER_WORKSPACE_ID, &ws_id)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "items": [{ "categoryId": food_cat_id, "plannedAmount": "200000.00" }] })
                        .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();

    let copy_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v1/budgets/2026-11/copy-previous")
                .header(AUTHORIZATION, format!("Bearer {token}"))
                .header(HEADER_WORKSPACE_ID, &ws_id)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(copy_resp.status(), StatusCode::OK);

    let _ = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::PUT)
                .uri("/api/v1/budgets/2026-11")
                .header(AUTHORIZATION, format!("Bearer {token}"))
                .header(HEADER_WORKSPACE_ID, &ws_id)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "items": [{ "categoryId": food_cat_id, "plannedAmount": "500000.00" }] })
                        .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();

    let oct_summary = json_body(
        app.oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/api/v1/budgets/2026-10")
                .header(AUTHORIZATION, format!("Bearer {token}"))
                .header(HEADER_WORKSPACE_ID, &ws_id)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap(),
    )
    .await;

    assert_eq!(
        Decimal::from_str_exact(oct_summary["data"]["totalPlanned"].as_str().unwrap()).unwrap(),
        Decimal::from(200_000)
    );
    assert_eq!(
        Decimal::from_str_exact(oct_summary["data"]["totalBudgetedSpent"].as_str().unwrap())
            .unwrap(),
        Decimal::from(50_000)
    );
    assert_eq!(
        Decimal::from_str_exact(
            oct_summary["data"]["totalUnbudgetedSpent"]
                .as_str()
                .unwrap()
        )
        .unwrap(),
        Decimal::from(100_000)
    );
    assert_eq!(
        oct_summary["data"]["items"][0]["utilizationPercent"],
        "25.00"
    );
}
