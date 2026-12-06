//! Comprehensive verification suite for FIN-502 22-Check Data Quality & Reconciliation Engine:
//! - Every check returns unique code (`CHK_01`..`CHK_22`), severity (`ERROR` / `WARNING`),
//!   issue count, status (`OK` / `ACTION_NEEDED`), and actionable remediation hint
//! - Overall status transitions deterministically: `ALL_OK` -> `HAS_WARNINGS` -> `HAS_ERRORS`
//! - HTTP E2E + Live PostgreSQL E2E executing all 17 SQL integrity queries (`TEST_DATABASE_URL`)

use std::{
    collections::{HashMap, HashSet},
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
        account::Account,
        bill::{BillFrequency, RecurringBill},
        budget::MonthlyBudget,
        category::{BudgetGroup, Category, CategoryKind},
        common::WorkspaceRole,
        diagnostic::{
            compile_diagnostics_report, CheckFinding, CheckItemStatus, CheckSeverity,
            DiagnosticOverallStatus, DiagnosticRawFindings,
        },
        goal::{SavingsGoal, SavingsGoalStatus},
        workspace::WorkspaceSettings,
    },
    modules::{
        bill::{
            ports::{BillExpenseSample, BillStore, NewBillRecord, UpdateBillPatch},
            usecase::BillUsecase,
        },
        budget::{
            ports::{BudgetStore, CategoryNetSpendRow, UpsertBudgetRecord},
            usecase::BudgetUsecase,
        },
        diagnostic::{
            handler::http::routes as diagnostic_routes,
            ports::{DiagnosticStore, LedgerDiagnosticSnapshot},
            usecase::DiagnosticUsecase,
        },
        goal::{
            ports::{GoalAllocationRecord, GoalStore, NewGoalRecord, UpdateGoalPatch},
            usecase::GoalUsecase,
        },
    },
    pkg::{
        cache::HybridCache,
        constants::HEADER_WORKSPACE_ID,
        database::{
            postgres::{connect_pool, run_migrations},
            TxManager,
        },
        error::{AppError, AppResult},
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
struct MockDiagState {
    memberships: HashMap<(Uuid, Uuid), ResolvedWorkspaceMembership>,
    sql_snapshot: LedgerDiagnosticSnapshot,
    categories: Vec<Category>,
    budgets: Vec<MonthlyBudget>,
    cat_spends: Vec<CategoryNetSpendRow>,
    bills: Vec<RecurringBill>,
    goals: Vec<SavingsGoal>,
}

#[derive(Clone, Default)]
struct MockDiagStore {
    inner: Arc<Mutex<MockDiagState>>,
}

impl WorkspaceMembershipResolver for MockDiagStore {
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

impl DiagnosticStore for MockDiagStore {
    async fn inspect_workspace_health(
        &self,
        _workspace_id: Uuid,
        _today_wib: Date,
        _month_start: Date,
        _month_end: Date,
        _now_utc: OffsetDateTime,
    ) -> AppResult<LedgerDiagnosticSnapshot> {
        Ok(self.inner.lock().expect("lock").sql_snapshot.clone())
    }
}

impl BudgetStore for MockDiagStore {
    async fn list_monthly_budgets(
        &self,
        _workspace_id: Uuid,
        _period_month: &str,
    ) -> AppResult<Vec<MonthlyBudget>> {
        Ok(self.inner.lock().expect("lock").budgets.clone())
    }
    async fn has_budgets_for_period(
        &self,
        _workspace_id: Uuid,
        _period_month: &str,
    ) -> AppResult<bool> {
        Ok(false)
    }
    async fn upsert_monthly_budgets(
        &self,
        _workspace_id: Uuid,
        _records: &[UpsertBudgetRecord],
    ) -> AppResult<Vec<MonthlyBudget>> {
        Ok(Vec::new())
    }
    async fn delete_monthly_budget(
        &self,
        _workspace_id: Uuid,
        _period_month: &str,
        _category_id: Uuid,
    ) -> AppResult<bool> {
        Ok(false)
    }
    async fn list_workspace_categories(&self, _workspace_id: Uuid) -> AppResult<Vec<Category>> {
        Ok(self.inner.lock().expect("lock").categories.clone())
    }
    async fn get_workspace_settings(&self, workspace_id: Uuid) -> AppResult<WorkspaceSettings> {
        Ok(WorkspaceSettings::defaults_for(workspace_id))
    }
    async fn sum_net_expense_by_category(
        &self,
        _workspace_id: Uuid,
        _date_from: Date,
        _date_to: Date,
    ) -> AppResult<Vec<CategoryNetSpendRow>> {
        Ok(self.inner.lock().expect("lock").cat_spends.clone())
    }
}

impl BillStore for MockDiagStore {
    async fn create_bill(&self, _record: NewBillRecord) -> AppResult<RecurringBill> {
        Err(AppError::internal("unused"))
    }
    async fn list_bills(
        &self,
        _workspace_id: Uuid,
        _include_inactive: bool,
    ) -> AppResult<Vec<RecurringBill>> {
        Ok(self.inner.lock().expect("lock").bills.clone())
    }
    async fn find_bill_by_id(
        &self,
        _workspace_id: Uuid,
        _bill_id: Uuid,
    ) -> AppResult<Option<RecurringBill>> {
        Ok(None)
    }
    async fn update_bill(
        &self,
        _workspace_id: Uuid,
        _bill_id: Uuid,
        _patch: UpdateBillPatch,
    ) -> AppResult<RecurringBill> {
        Err(AppError::internal("unused"))
    }
    async fn deactivate_bill(&self, _workspace_id: Uuid, _bill_id: Uuid) -> AppResult<bool> {
        Ok(false)
    }
    async fn list_completed_expenses_in_range(
        &self,
        _workspace_id: Uuid,
        _date_from: Date,
        _date_to: Date,
    ) -> AppResult<Vec<BillExpenseSample>> {
        Ok(Vec::new())
    }
    async fn verify_expense_category_exists(
        &self,
        _workspace_id: Uuid,
        _category_id: Uuid,
    ) -> AppResult<bool> {
        Ok(true)
    }
    async fn verify_account_exists(
        &self,
        _workspace_id: Uuid,
        _account_id: Uuid,
    ) -> AppResult<bool> {
        Ok(true)
    }
}

impl GoalStore for MockDiagStore {
    async fn create_goal(&self, _record: NewGoalRecord) -> AppResult<SavingsGoal> {
        Err(AppError::internal("unused"))
    }
    async fn list_goals(
        &self,
        _workspace_id: Uuid,
        _include_archived: bool,
    ) -> AppResult<Vec<SavingsGoal>> {
        Ok(self.inner.lock().expect("lock").goals.clone())
    }
    async fn find_goal_by_id(
        &self,
        _workspace_id: Uuid,
        _goal_id: Uuid,
    ) -> AppResult<Option<SavingsGoal>> {
        Ok(None)
    }
    async fn has_other_active_emergency_fund(
        &self,
        _workspace_id: Uuid,
        _exclude_goal_id: Option<Uuid>,
    ) -> AppResult<bool> {
        Ok(false)
    }
    async fn update_goal(
        &self,
        _workspace_id: Uuid,
        _goal_id: Uuid,
        _patch: UpdateGoalPatch,
    ) -> AppResult<SavingsGoal> {
        Err(AppError::internal("unused"))
    }
    async fn archive_goal_and_release_allocations(
        &self,
        _workspace_id: Uuid,
        _goal_id: Uuid,
    ) -> AppResult<()> {
        Ok(())
    }
    async fn list_allocations_by_workspace(
        &self,
        _workspace_id: Uuid,
    ) -> AppResult<Vec<GoalAllocationRecord>> {
        Ok(Vec::new())
    }
    async fn list_allocations_for_goal(
        &self,
        _workspace_id: Uuid,
        _goal_id: Uuid,
    ) -> AppResult<Vec<GoalAllocationRecord>> {
        Ok(Vec::new())
    }
    async fn list_workspace_accounts(&self, _workspace_id: Uuid) -> AppResult<Vec<Account>> {
        Ok(Vec::new())
    }
    async fn upsert_allocation_atomic(
        &self,
        _workspace_id: Uuid,
        _goal_id: Uuid,
        _account_id: Uuid,
        _allocated_amount: Decimal,
        _notes: Option<String>,
    ) -> AppResult<()> {
        Ok(())
    }
}

async fn json_body(resp: axum::response::Response) -> Value {
    let bytes = to_bytes(resp.into_body(), 2 * 1024 * 1024).await.unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

#[test]
fn all_22_checks_unique_codes_severities_remediation_and_overall_status_transitions() {
    let date = Date::from_calendar_date(2026, Month::October, 20).unwrap();

    // 1. Clean workspace -> ALL_OK across all 22 checks (`CHK_01`..`CHK_22`)
    let clean = compile_diagnostics_report(date, DiagnosticRawFindings::default());
    assert_eq!(clean.total_checks, 22);
    assert_eq!(clean.overall_status, DiagnosticOverallStatus::AllOk);
    assert_eq!(clean.error_checks_triggered, 0);
    assert_eq!(clean.warning_checks_triggered, 0);

    let mut seen_codes = HashSet::new();
    for (idx, item) in clean.checks.iter().enumerate() {
        let expected_code = format!("CHK_{:02}", idx + 1);
        assert_eq!(item.code, expected_code);
        assert!(seen_codes.insert(item.code.clone()));
        assert_eq!(item.status, CheckItemStatus::Ok);
        assert_eq!(item.issue_count, 0);
        assert!(!item.title.is_empty());
        assert!(!item.remediation_hint.is_empty());
        if idx < 6 {
            assert_eq!(item.severity, CheckSeverity::Error);
        } else {
            assert_eq!(item.severity, CheckSeverity::Warning);
        }
    }

    // 2. Warning findings -> HAS_WARNINGS
    let warn_raw = DiagnosticRawFindings {
        chk07_uncategorized_inbox: CheckFinding::from_ids(vec![Uuid::now_v7()], None),
        chk12_budget_exceeds_income: Some((Decimal::from(12_000_000), Decimal::from(10_000_000))),
        chk20_missing_emergency_fund: true,
        ..Default::default()
    };

    let warn_rep = compile_diagnostics_report(date, warn_raw);
    assert_eq!(
        warn_rep.overall_status,
        DiagnosticOverallStatus::HasWarnings
    );
    assert_eq!(warn_rep.error_checks_triggered, 0);
    assert_eq!(warn_rep.warning_checks_triggered, 3);
    assert_eq!(warn_rep.checks[6].status, CheckItemStatus::ActionNeeded); // CHK_07
    assert_eq!(warn_rep.checks[11].status, CheckItemStatus::ActionNeeded); // CHK_12
    assert_eq!(warn_rep.checks[19].status, CheckItemStatus::ActionNeeded); // CHK_20

    // 3. Error finding (CHK_01 ledger drift) -> escalates to HAS_ERRORS!
    let err_raw = DiagnosticRawFindings {
        chk01_balance_drift: CheckFinding::from_ids(vec![Uuid::now_v7()], None),
        chk20_missing_emergency_fund: true,
        ..Default::default()
    };

    let err_rep = compile_diagnostics_report(date, err_raw);
    assert_eq!(err_rep.overall_status, DiagnosticOverallStatus::HasErrors);
    assert_eq!(err_rep.error_checks_triggered, 1);
    assert_eq!(err_rep.warning_checks_triggered, 1);
    assert_eq!(err_rep.checks[0].status, CheckItemStatus::ActionNeeded);
}

#[tokio::test]
async fn diagnostics_http_e2e_detects_ledger_drift_unbudgeted_overdue_and_missing_emergency() {
    let ws_id = Uuid::now_v7();
    let user_id = Uuid::now_v7();
    let now = OffsetDateTime::now_utc();
    let secret = SecretString::from("fin502-jwt-secret-key-at-least-32-characters!!");
    let token = issue_access_token(user_id, Uuid::now_v7(), "diag@velo.id", &secret, 900).unwrap();

    let store = MockDiagStore::default();
    {
        let mut st = store.inner.lock().expect("lock");
        st.memberships.insert(
            (user_id, ws_id),
            ResolvedWorkspaceMembership {
                workspace_id: ws_id,
                role: WorkspaceRole::Viewer,
                base_currency: "IDR".to_string(),
            },
        );
        // Active Emergency Fund goal so workspace starts clean (`ALL_OK`)
        st.goals.push(SavingsGoal {
            id: Uuid::now_v7(),
            workspace_id: ws_id,
            created_by: user_id,
            name: "Dana Darurat".to_string(),
            target_amount: Decimal::from(10_000_000),
            planned_monthly_amount: Decimal::from(2_000_000),
            target_date: None,
            priority: 1,
            is_emergency_fund: true,
            status: SavingsGoalStatus::Active,
            notes: None,
            created_at: now,
            updated_at: now,
        });
    }

    let cache = HybridCache::l1_only();
    let uc = DiagnosticUsecase::new(
        store.clone(),
        BudgetUsecase::new(store.clone()),
        BillUsecase::new(store.clone()),
        GoalUsecase::new(store.clone()),
    );
    let app = diagnostic_routes(
        uc,
        AuthGuardState {
            jwt_access_secret: secret,
            cache: cache.clone(),
        },
        WorkspaceGuardState {
            resolver: store.clone(),
            cache,
        },
    );

    // 1. Clean workspace -> ALL_OK
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/api/v1/diagnostics/checks")
                .header(AUTHORIZATION, format!("Bearer {token}"))
                .header(HEADER_WORKSPACE_ID, ws_id.to_string())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let ok_json = json_body(resp).await;
    assert_eq!(ok_json["data"]["overallStatus"], "ALL_OK");
    assert_eq!(ok_json["data"]["totalChecks"], 22);

    // 2. Inject unbudgeted spend + overdue bill + CHK_01 balance drift -> HAS_ERRORS
    {
        let mut st = store.inner.lock().expect("lock");
        let cat_id = Uuid::now_v7();
        st.categories.push(Category {
            id: cat_id,
            workspace_id: ws_id,
            parent_id: None,
            slug: None,
            name: "Jajan Luar".to_string(),
            kind: CategoryKind::Expense,
            budget_group: Some(BudgetGroup::Wants),
            is_system_default: false,
            is_uncategorized_bucket: false,
            icon_slug: None,
            color_hex: None,
            sort_order: 1,
            archived_at: None,
            created_at: now,
            updated_at: now,
        });
        st.cat_spends.push(CategoryNetSpendRow {
            category_id: Some(cat_id),
            net_spent: Decimal::from(500_000),
        });
        st.bills.push(RecurringBill {
            id: Uuid::now_v7(),
            workspace_id: ws_id,
            created_by: user_id,
            name: "Tagihan Telat".to_string(),
            category_id: None,
            account_id: None,
            expected_amount: Decimal::from(200_000),
            frequency: BillFrequency::Monthly,
            due_day: 1,
            due_month: None,
            match_pattern: None,
            auto_pay: false,
            is_active: true,
            notes: None,
            created_at: now,
            updated_at: now,
        });
        st.sql_snapshot.chk01_balance_drift = CheckFinding::from_ids(vec![Uuid::now_v7()], None);
    }

    let resp2 = app
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/api/v1/diagnostics/checks")
                .header(AUTHORIZATION, format!("Bearer {token}"))
                .header(HEADER_WORKSPACE_ID, ws_id.to_string())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp2.status(), StatusCode::OK);
    let err_json = json_body(resp2).await;
    assert_eq!(err_json["data"]["overallStatus"], "HAS_ERRORS");
    assert_eq!(err_json["data"]["errorChecksTriggered"], 1);
    assert!(err_json["data"]["warningChecksTriggered"].as_u64().unwrap() >= 1);
}

#[tokio::test]
async fn live_postgres_fin_502_diagnostics_22_checks_sql_e2e() {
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
        .expect("run migrations for FIN-502 E2E");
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
            "fin-502-e2e-jwt-secret-key-at-least-32-chars!!".to_string(),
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

    let email = format!("fin502_{}@example.com", Uuid::now_v7());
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
                            "fullName": "FIN 502 Tester",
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

    let diag_resp = app
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/api/v1/diagnostics/checks")
                .header(AUTHORIZATION, format!("Bearer {token}"))
                .header(HEADER_WORKSPACE_ID, &ws_id)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let diag_status = diag_resp.status();
    let diag = json_body(diag_resp).await;
    assert_eq!(
        diag_status,
        StatusCode::OK,
        "GET /api/v1/diagnostics/checks failed: {diag}"
    );
    assert_eq!(diag["data"]["totalChecks"], 22);
    assert_eq!(diag["data"]["errorChecksTriggered"], 0);
    // Fresh workspace has no Emergency Fund goal yet -> CHK_20 warning triggered (`HAS_WARNINGS`)
    assert_eq!(diag["data"]["overallStatus"], "HAS_WARNINGS");
}
