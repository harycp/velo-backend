//! Comprehensive verification suite for FIN-402 Savings Goals & Virtual Account Envelopes:
//! - Virtual envelope balance guard: `SUM(allocated_amount on account X) <= X.cached_balance` (`GoalAllocationExceedsAccountBalance`)
//! - Strict single active Emergency Fund goal invariant per Workspace (`EmergencyFundGoalAlreadyExists`)
//! - Division-by-zero-safe projections (`planned_monthly_amount == 0`, 100% funded, overdue target_date, leap Feb clamping)
//! - Archiving a goal atomically releases its virtual envelopes back to free cash
//! - Live PostgreSQL FIN-402 E2E (gated by `TEST_DATABASE_URL`)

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
        account::{Account, AccountType},
        common::WorkspaceRole,
        goal::{evaluate_goal_projection, GoalTrackingStatus, SavingsGoal, SavingsGoalStatus},
    },
    modules::goal::{
        handler::http::routes as goal_routes,
        ports::{GoalAllocationRecord, GoalStore, NewGoalRecord, UpdateGoalPatch},
        usecase::GoalUsecase,
    },
    pkg::{
        cache::HybridCache,
        constants::{GOAL_MAX_PROJECTION_MONTHS, HEADER_WORKSPACE_ID},
        database::{
            postgres::{connect_pool, run_migrations},
            TxManager,
        },
        error::{AppError, AppResult, ErrorReason},
        mailer::{console::ConsoleMailer, AppMailer},
        middleware::{
            auth_guard::AuthGuardState,
            workspace_guard::{
                ResolvedWorkspaceMembership, WorkspaceGuardState, WorkspaceMembershipResolver,
            },
        },
        security::{google::GoogleHttpVerifier, jwt::issue_access_token},
        time::calendar::add_calendar_months,
    },
    AppInfra,
};

#[derive(Default)]
struct MockGoalState {
    memberships: HashMap<(Uuid, Uuid), ResolvedWorkspaceMembership>,
    accounts: Vec<Account>,
    goals: Vec<SavingsGoal>,
    allocations: Vec<GoalAllocationRecord>,
}

#[derive(Clone, Default)]
struct MockGoalStore {
    inner: Arc<Mutex<MockGoalState>>,
}

impl MockGoalStore {
    fn grant(&self, user_id: Uuid, workspace_id: Uuid, role: WorkspaceRole) -> String {
        self.inner.lock().expect("lock").memberships.insert(
            (user_id, workspace_id),
            ResolvedWorkspaceMembership {
                workspace_id,
                role,
                base_currency: "IDR".to_string(),
            },
        );
        let secret = SecretString::from("fin402-jwt-secret-key-at-least-32-characters!!");
        issue_access_token(user_id, Uuid::now_v7(), "goal@velo.id", &secret, 900).expect("jwt")
    }

    fn seed_account(
        &self,
        workspace_id: Uuid,
        institution_code: &str,
        name: &str,
        account_type: AccountType,
        cached_balance: Decimal,
    ) -> Uuid {
        let now = OffsetDateTime::now_utc();
        let id = Uuid::now_v7();
        self.inner.lock().expect("lock").accounts.push(Account {
            id,
            workspace_id,
            institution_code: institution_code.to_string(),
            parent_account_id: None,
            name: name.to_string(),
            account_type,
            account_number_clean: None,
            account_holder_name: None,
            opening_balance: cached_balance,
            opening_balance_date: Date::from_calendar_date(2026, Month::January, 1).unwrap(),
            cached_balance,
            credit_limit: None,
            notes: None,
            is_active: true,
            deleted_at: None,
            created_at: now,
            updated_at: now,
        });
        id
    }
}

impl WorkspaceMembershipResolver for MockGoalStore {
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

impl GoalStore for MockGoalStore {
    async fn create_goal(&self, record: NewGoalRecord) -> AppResult<SavingsGoal> {
        let now = OffsetDateTime::now_utc();
        let goal = SavingsGoal {
            id: record.id,
            workspace_id: record.workspace_id,
            created_by: record.created_by,
            name: record.name,
            target_amount: record.target_amount,
            planned_monthly_amount: record.planned_monthly_amount,
            target_date: record.target_date,
            priority: record.priority,
            is_emergency_fund: record.is_emergency_fund,
            status: SavingsGoalStatus::Active,
            notes: record.notes,
            created_at: now,
            updated_at: now,
        };
        self.inner.lock().expect("lock").goals.push(goal.clone());
        Ok(goal)
    }

    async fn list_goals(
        &self,
        workspace_id: Uuid,
        include_archived: bool,
    ) -> AppResult<Vec<SavingsGoal>> {
        Ok(self
            .inner
            .lock()
            .expect("lock")
            .goals
            .iter()
            .filter(|g| {
                g.workspace_id == workspace_id
                    && (include_archived || g.status != SavingsGoalStatus::Archived)
            })
            .cloned()
            .collect())
    }

    async fn find_goal_by_id(
        &self,
        workspace_id: Uuid,
        goal_id: Uuid,
    ) -> AppResult<Option<SavingsGoal>> {
        Ok(self
            .inner
            .lock()
            .expect("lock")
            .goals
            .iter()
            .find(|g| g.workspace_id == workspace_id && g.id == goal_id)
            .cloned())
    }

    async fn has_other_active_emergency_fund(
        &self,
        workspace_id: Uuid,
        exclude_goal_id: Option<Uuid>,
    ) -> AppResult<bool> {
        Ok(self.inner.lock().expect("lock").goals.iter().any(|g| {
            g.workspace_id == workspace_id
                && g.is_emergency_fund
                && g.status == SavingsGoalStatus::Active
                && exclude_goal_id != Some(g.id)
        }))
    }

    async fn update_goal(
        &self,
        workspace_id: Uuid,
        goal_id: Uuid,
        patch: UpdateGoalPatch,
    ) -> AppResult<SavingsGoal> {
        let mut st = self.inner.lock().expect("lock");
        let goal = st
            .goals
            .iter_mut()
            .find(|g| g.workspace_id == workspace_id && g.id == goal_id)
            .ok_or_else(|| AppError::not_found(ErrorReason::NotFound, "Not found"))?;
        goal.name = patch.name;
        goal.target_amount = patch.target_amount;
        goal.planned_monthly_amount = patch.planned_monthly_amount;
        goal.target_date = patch.target_date;
        goal.priority = patch.priority;
        goal.is_emergency_fund = patch.is_emergency_fund;
        goal.status = patch.status;
        goal.notes = patch.notes;
        goal.updated_at = OffsetDateTime::now_utc();
        Ok(goal.clone())
    }

    async fn archive_goal_and_release_allocations(
        &self,
        workspace_id: Uuid,
        goal_id: Uuid,
    ) -> AppResult<()> {
        let mut st = self.inner.lock().expect("lock");
        st.allocations
            .retain(|a| !(a.workspace_id == workspace_id && a.goal_id == goal_id));
        if let Some(goal) = st
            .goals
            .iter_mut()
            .find(|g| g.workspace_id == workspace_id && g.id == goal_id)
        {
            goal.status = SavingsGoalStatus::Archived;
            goal.updated_at = OffsetDateTime::now_utc();
        }
        Ok(())
    }

    async fn list_allocations_by_workspace(
        &self,
        workspace_id: Uuid,
    ) -> AppResult<Vec<GoalAllocationRecord>> {
        let st = self.inner.lock().expect("lock");
        Ok(st
            .allocations
            .iter()
            .filter(|a| {
                a.workspace_id == workspace_id
                    && st
                        .goals
                        .iter()
                        .any(|g| g.id == a.goal_id && g.status != SavingsGoalStatus::Archived)
            })
            .cloned()
            .collect())
    }

    async fn list_allocations_for_goal(
        &self,
        workspace_id: Uuid,
        goal_id: Uuid,
    ) -> AppResult<Vec<GoalAllocationRecord>> {
        Ok(self
            .inner
            .lock()
            .expect("lock")
            .allocations
            .iter()
            .filter(|a| a.workspace_id == workspace_id && a.goal_id == goal_id)
            .cloned()
            .collect())
    }

    async fn list_workspace_accounts(&self, workspace_id: Uuid) -> AppResult<Vec<Account>> {
        Ok(self
            .inner
            .lock()
            .expect("lock")
            .accounts
            .iter()
            .filter(|a| a.workspace_id == workspace_id)
            .cloned()
            .collect())
    }

    async fn upsert_allocation_atomic(
        &self,
        workspace_id: Uuid,
        goal_id: Uuid,
        account_id: Uuid,
        allocated_amount: Decimal,
        notes: Option<String>,
    ) -> AppResult<()> {
        let mut st = self.inner.lock().expect("lock");
        let acct = st
            .accounts
            .iter()
            .find(|a| a.workspace_id == workspace_id && a.id == account_id)
            .cloned()
            .ok_or_else(|| {
                AppError::not_found(ErrorReason::NotFound, "Rekening tidak ditemukan")
            })?;

        if acct.deleted_at.is_some() || !acct.is_active || !acct.account_type.is_liquid_cash() {
            return Err(AppError::unprocessable(
                ErrorReason::ValidationError,
                "Rekening bukan kas likuid aktif",
                None,
            ));
        }

        if allocated_amount.is_zero() {
            st.allocations.retain(|a| {
                !(a.workspace_id == workspace_id
                    && a.goal_id == goal_id
                    && a.account_id == account_id)
            });
            return Ok(());
        }

        let other_allocated: Decimal = st
            .allocations
            .iter()
            .filter(|a| {
                a.workspace_id == workspace_id
                    && a.account_id == account_id
                    && a.goal_id != goal_id
                    && st
                        .goals
                        .iter()
                        .any(|g| g.id == a.goal_id && g.status != SavingsGoalStatus::Archived)
            })
            .map(|a| a.allocated_amount)
            .sum();

        if other_allocated + allocated_amount > acct.cached_balance {
            return Err(AppError::unprocessable(
                ErrorReason::GoalAllocationExceedsAccountBalance,
                "Total alokasi virtual melebihi saldo rekening",
                None,
            ));
        }

        let now = OffsetDateTime::now_utc();
        if let Some(existing) = st.allocations.iter_mut().find(|a| {
            a.workspace_id == workspace_id && a.goal_id == goal_id && a.account_id == account_id
        }) {
            existing.allocated_amount = allocated_amount;
            existing.notes = notes;
            existing.updated_at = now;
        } else {
            st.allocations.push(GoalAllocationRecord {
                id: Uuid::now_v7(),
                workspace_id,
                goal_id,
                account_id,
                allocated_amount,
                notes,
                updated_at: now,
            });
        }
        Ok(())
    }
}

async fn json_body(resp: axum::response::Response) -> Value {
    let bytes = to_bytes(resp.into_body(), 2 * 1024 * 1024).await.unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

fn sample_goal(target_amount: i64, planned_monthly: i64, target_date: Option<Date>) -> SavingsGoal {
    let now = OffsetDateTime::now_utc();
    SavingsGoal {
        id: Uuid::now_v7(),
        workspace_id: Uuid::now_v7(),
        created_by: Uuid::now_v7(),
        name: "Test Goal".to_string(),
        target_amount: Decimal::from(target_amount),
        planned_monthly_amount: Decimal::from(planned_monthly),
        target_date,
        priority: 1,
        is_emergency_fund: false,
        status: SavingsGoalStatus::Active,
        notes: None,
        created_at: now,
        updated_at: now,
    }
}

#[test]
fn goal_projections_safe_against_zero_plan_100_percent_and_month_end_clamping() {
    let as_of = Date::from_calendar_date(2026, Month::January, 31).unwrap();
    let add_fn = |d, m| add_calendar_months(d, m).ok();

    // 1. planned_monthly_amount == 0 -> safe None projection, NO divide-by-zero panic
    let g_zero = sample_goal(
        12_000_000,
        0,
        Some(Date::from_calendar_date(2026, Month::July, 31).unwrap()),
    );
    let p_zero = evaluate_goal_projection(
        &g_zero,
        Decimal::from(6_000_000),
        as_of,
        GOAL_MAX_PROJECTION_MONTHS,
        add_fn,
    );
    assert_eq!(p_zero.remaining_amount, Decimal::from(6_000_000));
    assert_eq!(p_zero.progress_percent, Decimal::new(5000, 2));
    assert_eq!(
        p_zero.required_monthly_contribution,
        Some(Decimal::new(100_000_000, 2))
    );
    assert_eq!(p_zero.months_to_completion, None);
    assert_eq!(p_zero.estimated_completion_date, None);
    assert_eq!(p_zero.tracking_status, GoalTrackingStatus::Behind);

    // 2. Target already 100% funded (even with planned_monthly == 0) -> Completed immediately!
    let p_full = evaluate_goal_projection(
        &g_zero,
        Decimal::from(12_000_000),
        as_of,
        GOAL_MAX_PROJECTION_MONTHS,
        add_fn,
    );
    assert_eq!(p_full.remaining_amount, Decimal::ZERO);
    assert_eq!(p_full.progress_percent, Decimal::new(10000, 2));
    assert_eq!(p_full.required_monthly_contribution, Some(Decimal::ZERO));
    assert_eq!(p_full.months_to_completion, Some(0));
    assert_eq!(p_full.estimated_completion_date, Some(as_of));
    assert_eq!(p_full.tracking_status, GoalTrackingStatus::Completed);

    // 3. Jan 31 + 1 month clamps safely to Feb 28 (non-leap) and hits ON_TRACK!
    let g_fast = sample_goal(
        5_000_000,
        5_000_000,
        Some(Date::from_calendar_date(2026, Month::March, 1).unwrap()),
    );
    let p_fast = evaluate_goal_projection(
        &g_fast,
        Decimal::ZERO,
        as_of,
        GOAL_MAX_PROJECTION_MONTHS,
        add_fn,
    );
    assert_eq!(p_fast.months_to_completion, Some(1));
    assert_eq!(
        p_fast.estimated_completion_date,
        Some(Date::from_calendar_date(2026, Month::February, 28).unwrap())
    );
    assert_eq!(p_fast.tracking_status, GoalTrackingStatus::OnTrack);

    // 4. Overdue target date (< as_of) clamps remaining months to 1 (no div-by-zero) and marks BEHIND
    let g_overdue = sample_goal(
        4_000_000,
        1_000_000,
        Some(Date::from_calendar_date(2025, Month::December, 31).unwrap()),
    );
    let p_overdue = evaluate_goal_projection(
        &g_overdue,
        Decimal::from(1_000_000),
        as_of,
        GOAL_MAX_PROJECTION_MONTHS,
        add_fn,
    );
    assert_eq!(
        p_overdue.required_monthly_contribution,
        Some(Decimal::new(300_000_000, 2))
    );
    assert_eq!(p_overdue.tracking_status, GoalTrackingStatus::Behind);
}

#[tokio::test]
async fn goals_virtual_envelopes_http_e2e_balance_cap_emergency_fund_and_archive() {
    let ws_id = Uuid::now_v7();
    let owner_id = Uuid::now_v7();
    let viewer_id = Uuid::now_v7();
    let secret = SecretString::from("fin402-jwt-secret-key-at-least-32-characters!!");

    let store = MockGoalStore::default();
    let owner_token = store.grant(owner_id, ws_id, WorkspaceRole::Owner);
    let viewer_token = store.grant(viewer_id, ws_id, WorkspaceRole::Viewer);

    let seabank_id = store.seed_account(
        ws_id,
        "SEABANK",
        "SeaBank Utama",
        AccountType::Bank,
        Decimal::from(10_000_000),
    );
    let cc_id = store.seed_account(
        ws_id,
        "BCA",
        "Kartu Kredit BCA",
        AccountType::CreditCard,
        Decimal::from(-1_500_000),
    );

    let uc = GoalUsecase::new(store.clone());
    let app = goal_routes(
        uc,
        AuthGuardState {
            jwt_access_secret: secret,
            cache: HybridCache::l1_only(),
        },
        WorkspaceGuardState {
            resolver: store,
            cache: HybridCache::l1_only(),
        },
    );

    // 1. VIEWER blocked on POST /api/v1/goals
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v1/goals")
                .header(AUTHORIZATION, format!("Bearer {viewer_token}"))
                .header(HEADER_WORKSPACE_ID, ws_id.to_string())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "name": "Dana Darurat", "targetAmount": "30000000" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);

    // 2. Create Emergency Fund Goal A (201 Created)
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v1/goals")
                .header(AUTHORIZATION, format!("Bearer {owner_token}"))
                .header(HEADER_WORKSPACE_ID, ws_id.to_string())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "name": "Dana Darurat 6 Bulan",
                        "targetAmount": "30000000.00",
                        "plannedMonthlyAmount": "2000000.00",
                        "targetDate": "2028-01-01",
                        "priority": 1,
                        "isEmergencyFund": true
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::CREATED);
    let goal_a_id = json_body(resp).await["data"]["id"]
        .as_str()
        .unwrap()
        .to_string();

    // 3. Second active Emergency Fund goal MUST be rejected (409 EMERGENCY_FUND_GOAL_ALREADY_EXISTS)
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v1/goals")
                .header(AUTHORIZATION, format!("Bearer {owner_token}"))
                .header(HEADER_WORKSPACE_ID, ws_id.to_string())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "name": "Dana Darurat Cadangan",
                        "targetAmount": "10000000.00",
                        "isEmergencyFund": true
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
        "EMERGENCY_FUND_GOAL_ALREADY_EXISTS"
    );

    // 4. Create Goal B (plannedMonthlyAmount = 0 -> safe null estimatedCompletionDate)
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v1/goals")
                .header(AUTHORIZATION, format!("Bearer {owner_token}"))
                .header(HEADER_WORKSPACE_ID, ws_id.to_string())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "name": "DP Rumah",
                        "targetAmount": "50000000.00",
                        "plannedMonthlyAmount": "0"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::CREATED);
    let goal_b_json = json_body(resp).await;
    let goal_b_id = goal_b_json["data"]["id"].as_str().unwrap().to_string();
    assert!(goal_b_json["data"]["estimatedCompletionDate"].is_null());

    // 5. Split 1 bank account (SeaBank Rp 10,000,000) into 2 Virtual Envelopes: 6M + 4M = 10M (OK!)
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::PUT)
                .uri(format!("/api/v1/goals/{goal_a_id}/allocations"))
                .header(AUTHORIZATION, format!("Bearer {owner_token}"))
                .header(HEADER_WORKSPACE_ID, ws_id.to_string())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "accountId": seabank_id, "allocatedAmount": "6000000.00" }).to_string(),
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
                .method(Method::PUT)
                .uri(format!("/api/v1/goals/{goal_b_id}/allocations"))
                .header(AUTHORIZATION, format!("Bearer {owner_token}"))
                .header(HEADER_WORKSPACE_ID, ws_id.to_string())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "accountId": seabank_id, "allocatedAmount": "4000000.00" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    // 6. Attempt to over-allocate SeaBank by Rp 1 (6M + 4,000,001 > 10M) -> 422 GOAL_ALLOCATION_EXCEEDS_ACCOUNT_BALANCE!
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::PUT)
                .uri(format!("/api/v1/goals/{goal_b_id}/allocations"))
                .header(AUTHORIZATION, format!("Bearer {owner_token}"))
                .header(HEADER_WORKSPACE_ID, ws_id.to_string())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "accountId": seabank_id, "allocatedAmount": "4000001.00" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        json_body(resp).await["status"],
        "GOAL_ALLOCATION_EXCEEDS_ACCOUNT_BALANCE"
    );

    // Reject allocating inside a CREDIT_CARD liability account
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::PUT)
                .uri(format!("/api/v1/goals/{goal_b_id}/allocations"))
                .header(AUTHORIZATION, format!("Bearer {owner_token}"))
                .header(HEADER_WORKSPACE_ID, ws_id.to_string())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "accountId": cc_id, "allocatedAmount": "100000.00" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::UNPROCESSABLE_ENTITY);

    // 7. GET /api/v1/goals shows exact free cash = 0 on SeaBank and emergencyFundAllocated = 6,000,000
    let list_json = json_body(
        app.clone()
            .oneshot(
                Request::builder()
                    .method(Method::GET)
                    .uri("/api/v1/goals")
                    .header(AUTHORIZATION, format!("Bearer {viewer_token}"))
                    .header(HEADER_WORKSPACE_ID, ws_id.to_string())
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(
        Decimal::from_str_exact(
            list_json["data"]["summary"]["emergencyFundAllocated"]
                .as_str()
                .unwrap()
        )
        .unwrap(),
        Decimal::from(6_000_000)
    );
    assert_eq!(
        Decimal::from_str_exact(
            list_json["data"]["accountEnvelopes"][0]["freeCashBalance"]
                .as_str()
                .unwrap()
        )
        .unwrap(),
        Decimal::ZERO
    );

    // 8. Archive Goal A -> frees its 6,000,000 virtual envelope AND allows a new active Emergency Fund!
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::DELETE)
                .uri(format!("/api/v1/goals/{goal_a_id}"))
                .header(AUTHORIZATION, format!("Bearer {owner_token}"))
                .header(HEADER_WORKSPACE_ID, ws_id.to_string())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    // Now Goal B can safely expand its SeaBank envelope to 9,000,000!
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::PUT)
                .uri(format!("/api/v1/goals/{goal_b_id}/allocations"))
                .header(AUTHORIZATION, format!("Bearer {owner_token}"))
                .header(HEADER_WORKSPACE_ID, ws_id.to_string())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "accountId": seabank_id, "allocatedAmount": "9000000.00" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    // And a brand new active Emergency Fund goal succeeds now!
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v1/goals")
                .header(AUTHORIZATION, format!("Bearer {owner_token}"))
                .header(HEADER_WORKSPACE_ID, ws_id.to_string())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "name": "Dana Darurat Baru",
                        "targetAmount": "20000000.00",
                        "isEmergencyFund": true
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::CREATED);

    // Remove Goal B's SeaBank envelope via DELETE /allocations/{account_id}
    let resp = app
        .oneshot(
            Request::builder()
                .method(Method::DELETE)
                .uri(format!(
                    "/api/v1/goals/{goal_b_id}/allocations/{seabank_id}"
                ))
                .header(AUTHORIZATION, format!("Bearer {owner_token}"))
                .header(HEADER_WORKSPACE_ID, ws_id.to_string())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(
        Decimal::from_str_exact(
            json_body(resp).await["data"]["allocatedAmount"]
                .as_str()
                .unwrap()
        )
        .unwrap(),
        Decimal::ZERO
    );
}

#[tokio::test]
async fn live_postgres_fin_402_virtual_envelopes_for_update_and_emergency_guard_e2e() {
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
        .expect("run migrations for FIN-402 E2E");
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
            "fin-402-e2e-jwt-secret-key-at-least-32-chars!!".to_string(),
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

    let email = format!("fin402_{}@example.com", Uuid::now_v7());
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
                            "fullName": "FIN 402 Tester",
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
                            "name": "SeaBank Tabungan",
                            "accountType": "BANK",
                            "openingBalance": "10000000.00",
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

    let g1 = json_body(
        app.clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/v1/goals")
                    .header(AUTHORIZATION, format!("Bearer {token}"))
                    .header(HEADER_WORKSPACE_ID, &ws_id)
                    .header(CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        json!({
                            "name": "Dana Darurat",
                            "targetAmount": "25000000.00",
                            "plannedMonthlyAmount": "2500000.00",
                            "isEmergencyFund": true
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    let g1_id = g1["data"]["id"].as_str().unwrap().to_string();

    let g2 = json_body(
        app.clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/v1/goals")
                    .header(AUTHORIZATION, format!("Bearer {token}"))
                    .header(HEADER_WORKSPACE_ID, &ws_id)
                    .header(CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        json!({
                            "name": "Liburan Jepang",
                            "targetAmount": "15000000.00",
                            "plannedMonthlyAmount": "0"
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    let g2_id = g2["data"]["id"].as_str().unwrap().to_string();

    // Allocate 7M to g1 -> OK, then 4M to g2 -> REJECTED (7M + 4M > 10M)!
    let r1 = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::PUT)
                .uri(format!("/api/v1/goals/{g1_id}/allocations"))
                .header(AUTHORIZATION, format!("Bearer {token}"))
                .header(HEADER_WORKSPACE_ID, &ws_id)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "accountId": acct_id, "allocatedAmount": "7000000.00" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r1.status(), StatusCode::OK);

    let r2 = app
        .oneshot(
            Request::builder()
                .method(Method::PUT)
                .uri(format!("/api/v1/goals/{g2_id}/allocations"))
                .header(AUTHORIZATION, format!("Bearer {token}"))
                .header(HEADER_WORKSPACE_ID, &ws_id)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "accountId": acct_id, "allocatedAmount": "4000000.00" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r2.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        json_body(r2).await["status"],
        "GOAL_ALLOCATION_EXCEEDS_ACCOUNT_BALANCE"
    );
}
