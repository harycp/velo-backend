//! Comprehensive verification suite for FIN-403 Recurring Bills, Auto-Paid Matcher & Shadow Subscriptions:
//! - Due day 31 clamps accurately to Feb 28 (non-leap), Feb 29 (leap), and Apr 30 with zero calendar errors
//! - Monthly equivalent calculation (`YEARLY / 12`)
//! - WIB Overdue (< 0d), DueSoon (<= 7d), Upcoming (> 7d), and Auto-Paid (`recurring_bill_id` + `match_pattern`)
//! - Shadow Subscription & Price Increase detector from 6-month historical expenses
//! - Live PostgreSQL FIN-403 E2E (gated by `TEST_DATABASE_URL`)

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
        bill::{BillPaymentStatus, ListBillsQuery, RecurringBill},
        common::{WorkspaceAuthCtx, WorkspaceRole},
    },
    modules::bill::{
        handler::http::routes as bill_routes,
        ports::{BillExpenseSample, BillStore, NewBillRecord, UpdateBillPatch},
        usecase::BillUsecase,
    },
    pkg::{
        cache::HybridCache,
        constants::HEADER_WORKSPACE_ID,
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
    },
    AppInfra,
};

#[derive(Default)]
struct MockBillState {
    memberships: HashMap<(Uuid, Uuid), ResolvedWorkspaceMembership>,
    bills: Vec<RecurringBill>,
    expenses: Vec<(Uuid, BillExpenseSample)>,
}

#[derive(Clone, Default)]
struct MockBillStore {
    inner: Arc<Mutex<MockBillState>>,
}

impl MockBillStore {
    fn grant(&self, user_id: Uuid, workspace_id: Uuid, role: WorkspaceRole) -> String {
        self.inner.lock().expect("lock").memberships.insert(
            (user_id, workspace_id),
            ResolvedWorkspaceMembership {
                workspace_id,
                role,
                base_currency: "IDR".to_string(),
            },
        );
        let secret = SecretString::from("fin403-jwt-secret-key-at-least-32-characters!!");
        issue_access_token(user_id, Uuid::now_v7(), "bill@velo.id", &secret, 900).expect("jwt")
    }

    fn seed_expense(
        &self,
        workspace_id: Uuid,
        date: Date,
        amount: i64,
        description: &str,
        raw_bank_description: Option<&str>,
        recurring_bill_id: Option<Uuid>,
    ) {
        self.inner.lock().expect("lock").expenses.push((
            workspace_id,
            BillExpenseSample {
                id: Uuid::now_v7(),
                transaction_date: date,
                amount: Decimal::from(amount),
                description: description.to_string(),
                raw_bank_description: raw_bank_description.map(ToString::to_string),
                category_id: None,
                recurring_bill_id,
            },
        ));
    }
}

impl WorkspaceMembershipResolver for MockBillStore {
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

impl BillStore for MockBillStore {
    async fn create_bill(&self, record: NewBillRecord) -> AppResult<RecurringBill> {
        let now = OffsetDateTime::now_utc();
        let bill = RecurringBill {
            id: record.id,
            workspace_id: record.workspace_id,
            created_by: record.created_by,
            name: record.name,
            category_id: record.category_id,
            account_id: record.account_id,
            expected_amount: record.expected_amount,
            frequency: record.frequency,
            due_day: record.due_day,
            due_month: record.due_month,
            match_pattern: record.match_pattern,
            auto_pay: record.auto_pay,
            is_active: true,
            notes: record.notes,
            created_at: now,
            updated_at: now,
        };
        self.inner.lock().expect("lock").bills.push(bill.clone());
        Ok(bill)
    }

    async fn list_bills(
        &self,
        workspace_id: Uuid,
        include_inactive: bool,
    ) -> AppResult<Vec<RecurringBill>> {
        Ok(self
            .inner
            .lock()
            .expect("lock")
            .bills
            .iter()
            .filter(|b| b.workspace_id == workspace_id && (include_inactive || b.is_active))
            .cloned()
            .collect())
    }

    async fn find_bill_by_id(
        &self,
        workspace_id: Uuid,
        bill_id: Uuid,
    ) -> AppResult<Option<RecurringBill>> {
        Ok(self
            .inner
            .lock()
            .expect("lock")
            .bills
            .iter()
            .find(|b| b.workspace_id == workspace_id && b.id == bill_id)
            .cloned())
    }

    async fn update_bill(
        &self,
        workspace_id: Uuid,
        bill_id: Uuid,
        patch: UpdateBillPatch,
    ) -> AppResult<RecurringBill> {
        let mut st = self.inner.lock().expect("lock");
        let bill = st
            .bills
            .iter_mut()
            .find(|b| b.workspace_id == workspace_id && b.id == bill_id)
            .ok_or_else(|| AppError::not_found(ErrorReason::NotFound, "Not found"))?;
        bill.name = patch.name;
        bill.category_id = patch.category_id;
        bill.account_id = patch.account_id;
        bill.expected_amount = patch.expected_amount;
        bill.frequency = patch.frequency;
        bill.due_day = patch.due_day;
        bill.due_month = patch.due_month;
        bill.match_pattern = patch.match_pattern;
        bill.auto_pay = patch.auto_pay;
        bill.is_active = patch.is_active;
        bill.notes = patch.notes;
        bill.updated_at = OffsetDateTime::now_utc();
        Ok(bill.clone())
    }

    async fn deactivate_bill(&self, workspace_id: Uuid, bill_id: Uuid) -> AppResult<bool> {
        let mut st = self.inner.lock().expect("lock");
        if let Some(bill) = st
            .bills
            .iter_mut()
            .find(|b| b.workspace_id == workspace_id && b.id == bill_id)
        {
            bill.is_active = false;
            return Ok(true);
        }
        Ok(false)
    }

    async fn list_completed_expenses_in_range(
        &self,
        workspace_id: Uuid,
        date_from: Date,
        date_to: Date,
    ) -> AppResult<Vec<BillExpenseSample>> {
        Ok(self
            .inner
            .lock()
            .expect("lock")
            .expenses
            .iter()
            .filter(|(ws, e)| {
                *ws == workspace_id
                    && e.transaction_date >= date_from
                    && e.transaction_date <= date_to
            })
            .map(|(_, e)| e.clone())
            .collect())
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

async fn json_body(resp: axum::response::Response) -> Value {
    let bytes = to_bytes(resp.into_body(), 2 * 1024 * 1024).await.unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

#[tokio::test]
async fn due_day_31_clamps_feb_leap_april_wib_warnings_autopaid_and_shadow_subscriptions() {
    let ws_id = Uuid::now_v7();
    let owner_id = Uuid::now_v7();
    let viewer_id = Uuid::now_v7();
    let secret = SecretString::from("fin403-jwt-secret-key-at-least-32-characters!!");

    let store = MockBillStore::default();
    let owner_token = store.grant(owner_id, ws_id, WorkspaceRole::Owner);
    let viewer_token = store.grant(viewer_id, ws_id, WorkspaceRole::Viewer);

    let uc = BillUsecase::new(store.clone());
    let app = bill_routes(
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

    // 1. Validation & RBAC guardrails
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v1/bills")
                .header(AUTHORIZATION, format!("Bearer {viewer_token}"))
                .header(HEADER_WORKSPACE_ID, ws_id.to_string())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "name": "Blocked Bill",
                        "expectedAmount": "100000",
                        "frequency": "MONTHLY",
                        "dueDay": 10
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);

    // YEARLY without dueMonth rejected (400)
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v1/bills")
                .header(AUTHORIZATION, format!("Bearer {owner_token}"))
                .header(HEADER_WORKSPACE_ID, ws_id.to_string())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "name": "Pajak STNK",
                        "expectedAmount": "1200000",
                        "frequency": "YEARLY",
                        "dueDay": 31
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);

    // 2. Create 4 realistic bills (including due_day=31 monthly and due_day=31 yearly in Feb!)
    let create_bill = |payload: Value| {
        let app = app.clone();
        let tok = owner_token.clone();
        async move {
            let resp = app
                .oneshot(
                    Request::builder()
                        .method(Method::POST)
                        .uri("/api/v1/bills")
                        .header(AUTHORIZATION, format!("Bearer {tok}"))
                        .header(HEADER_WORKSPACE_ID, ws_id.to_string())
                        .header(CONTENT_TYPE, "application/json")
                        .body(Body::from(payload.to_string()))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::CREATED);
            Uuid::parse_str(json_body(resp).await["data"]["id"].as_str().unwrap()).unwrap()
        }
    };

    let rent_id = create_bill(json!({
        "name": "Sewa Apartemen",
        "expectedAmount": "3000000.00",
        "frequency": "MONTHLY",
        "dueDay": 31,
        "matchPattern": "APARTEMEN"
    }))
    .await;
    let biznet_id = create_bill(json!({
        "name": "Internet Biznet",
        "expectedAmount": "375000.00",
        "frequency": "MONTHLY",
        "dueDay": 10,
        "matchPattern": "BIZNET"
    }))
    .await;
    let netflix_id = create_bill(json!({
        "name": "Netflix",
        "expectedAmount": "186000.00",
        "frequency": "MONTHLY",
        "dueDay": 18,
        "matchPattern": "NETFLIX"
    }))
    .await;
    let stnk_id = create_bill(json!({
        "name": "Pajak STNK Tahunan",
        "expectedAmount": "1200000.00",
        "frequency": "YEARLY",
        "dueDay": 31,
        "dueMonth": 2
    }))
    .await;

    let ctx = WorkspaceAuthCtx {
        user_id: owner_id,
        session_id: Uuid::now_v7(),
        workspace_id: ws_id,
        role: WorkspaceRole::Owner,
        base_currency: "IDR".to_string(),
        correlation_id: "corr-403".to_string(),
    };

    // 3. AC #1 & #2: Evaluate Feb 2026 (non-leap) as of 2026-02-15 WIB
    let feb_15 = Date::from_calendar_date(2026, Month::February, 15).unwrap();
    let feb_schedule = uc
        .list_bills_as_of(
            &ctx,
            ListBillsQuery {
                year: Some(2026),
                month: Some(2),
                include_inactive: Some(false),
            },
            feb_15,
        )
        .await
        .unwrap();

    // Monthly equivalent = 3,000,000 + 375,000 + 186,000 + (1,200,000 / 12 = 100,000) = 3,661,000
    assert_eq!(
        feb_schedule.summary.total_monthly_equivalent,
        Decimal::new(366_100_000, 2)
    );
    assert_eq!(feb_schedule.summary.overdue_count, 1); // Biznet due Feb 10 (-5d)
    assert_eq!(feb_schedule.summary.due_soon_count, 1); // Netflix due Feb 18 (+3d <= 7d)

    let rent = feb_schedule
        .bills
        .iter()
        .find(|b| b.bill.id == rent_id)
        .unwrap();
    assert_eq!(
        rent.due_date_in_period,
        Some(Date::from_calendar_date(2026, Month::February, 28).unwrap())
    );
    assert_eq!(rent.payment_status, BillPaymentStatus::Upcoming);

    let stnk = feb_schedule
        .bills
        .iter()
        .find(|b| b.bill.id == stnk_id)
        .unwrap();
    assert_eq!(
        stnk.due_date_in_period,
        Some(Date::from_calendar_date(2026, Month::February, 28).unwrap())
    );
    assert_eq!(stnk.monthly_equivalent, Decimal::new(10_000_000, 2));

    let biznet = feb_schedule
        .bills
        .iter()
        .find(|b| b.bill.id == biznet_id)
        .unwrap();
    assert_eq!(biznet.payment_status, BillPaymentStatus::Overdue);
    assert_eq!(biznet.days_until_due, -5);

    let netflix = feb_schedule
        .bills
        .iter()
        .find(|b| b.bill.id == netflix_id)
        .unwrap();
    assert_eq!(netflix.payment_status, BillPaymentStatus::DueSoon);
    assert_eq!(netflix.days_until_due, 3);

    // 4. Leap Feb 2028 -> day 31 clamps to 2028-02-29; April 2026 -> clamps to 2026-04-30!
    let leap_feb = uc
        .list_bills_as_of(
            &ctx,
            ListBillsQuery {
                year: Some(2028),
                month: Some(2),
                include_inactive: Some(false),
            },
            Date::from_calendar_date(2028, Month::February, 20).unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        leap_feb
            .bills
            .iter()
            .find(|b| b.bill.id == rent_id)
            .unwrap()
            .due_date_in_period,
        Some(Date::from_calendar_date(2028, Month::February, 29).unwrap())
    );

    let apr_2026 = uc
        .list_bills_as_of(
            &ctx,
            ListBillsQuery {
                year: Some(2026),
                month: Some(4),
                include_inactive: Some(false),
            },
            Date::from_calendar_date(2026, Month::April, 10).unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        apr_2026
            .bills
            .iter()
            .find(|b| b.bill.id == rent_id)
            .unwrap()
            .due_date_in_period,
        Some(Date::from_calendar_date(2026, Month::April, 30).unwrap())
    );
    assert_eq!(
        apr_2026
            .bills
            .iter()
            .find(|b| b.bill.id == stnk_id)
            .unwrap()
            .payment_status,
        BillPaymentStatus::NotDueThisMonth
    );

    // 5. Auto-Paid Matcher: Biznet matched via pattern in raw_bank_description, Netflix via explicit FK
    store.seed_expense(
        ws_id,
        Date::from_calendar_date(2026, Month::February, 9).unwrap(),
        375_000,
        "Pembayaran Internet Rumah",
        Some("TRSF E-BANKING DB PT SUPRA PRIMATAMA BIZNET"),
        None,
    );
    store.seed_expense(
        ws_id,
        Date::from_calendar_date(2026, Month::February, 14).unwrap(),
        186_000,
        "Langganan Streaming",
        None,
        Some(netflix_id),
    );

    let feb_paid = uc
        .list_bills_as_of(
            &ctx,
            ListBillsQuery {
                year: Some(2026),
                month: Some(2),
                include_inactive: Some(false),
            },
            feb_15,
        )
        .await
        .unwrap();
    assert_eq!(feb_paid.summary.paid_count, 2);
    assert_eq!(feb_paid.summary.overdue_count, 0);
    assert_eq!(feb_paid.summary.due_soon_count, 0);

    // 6. Shadow Subscription & Price Hike Detector over 6-month history
    let as_of_apr = Date::from_calendar_date(2026, Month::April, 20).unwrap();
    // Untracked Shadow Subscription: SPOTIFY PREMIUM with a price increase (54,990 -> 59,990)
    store.seed_expense(
        ws_id,
        Date::from_calendar_date(2026, Month::February, 5).unwrap(),
        54_990,
        "SPOTIFY PREMIUM INV-202602",
        None,
        None,
    );
    store.seed_expense(
        ws_id,
        Date::from_calendar_date(2026, Month::March, 6).unwrap(),
        54_990,
        "SPOTIFY PREMIUM INV-202603",
        None,
        None,
    );
    store.seed_expense(
        ws_id,
        Date::from_calendar_date(2026, Month::April, 5).unwrap(),
        59_990,
        "SPOTIFY PREMIUM INV-202604",
        None,
        None,
    );
    // Tracked bill NETFLIX experiencing a price hike (186,000 -> 199,000)
    store.seed_expense(
        ws_id,
        Date::from_calendar_date(2026, Month::March, 18).unwrap(),
        186_000,
        "NETFLIX.COM SUBSCRIPTION",
        None,
        Some(netflix_id),
    );
    store.seed_expense(
        ws_id,
        Date::from_calendar_date(2026, Month::April, 18).unwrap(),
        199_000,
        "NETFLIX.COM SUBSCRIPTION",
        None,
        Some(netflix_id),
    );

    let shadows = uc
        .detect_subscriptions_as_of(&ctx, as_of_apr)
        .await
        .unwrap();
    assert_eq!(shadows.shadow_count, 1);
    assert_eq!(shadows.price_hike_count, 2);
    assert_eq!(
        shadows.estimated_monthly_shadow_spend,
        Decimal::new(5_999_000, 2)
    );
    assert_eq!(shadows.candidates[0].normalized_merchant, "SPOTIFY PREMIUM");
    assert!(!shadows.candidates[0].is_tracked_bill);
    assert!(shadows.candidates[0].price_increased);
    assert_eq!(
        shadows.candidates[0].price_change_amount,
        Decimal::new(500_000, 2)
    );

    // 7. Verify HTTP GET /shadow-subscriptions + PATCH + DELETE endpoints
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/api/v1/bills/shadow-subscriptions")
                .header(AUTHORIZATION, format!("Bearer {viewer_token}"))
                .header(HEADER_WORKSPACE_ID, ws_id.to_string())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    let resp = app
        .oneshot(
            Request::builder()
                .method(Method::DELETE)
                .uri(format!("/api/v1/bills/{stnk_id}"))
                .header(AUTHORIZATION, format!("Bearer {owner_token}"))
                .header(HEADER_WORKSPACE_ID, ws_id.to_string())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
}

#[tokio::test]
async fn live_postgres_fin_403_bills_and_shadow_subscriptions_e2e() {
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
        .expect("run migrations for FIN-403 E2E");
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
            "fin-403-e2e-jwt-secret-key-at-least-32-chars!!".to_string(),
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

    let email = format!("fin403_{}@example.com", Uuid::now_v7());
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
                            "fullName": "FIN 403 Tester",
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

    let created = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v1/bills")
                .header(AUTHORIZATION, format!("Bearer {token}"))
                .header(HEADER_WORKSPACE_ID, &ws_id)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "name": "Listrik PLN",
                        "expectedAmount": "450000.00",
                        "frequency": "MONTHLY",
                        "dueDay": 31,
                        "matchPattern": "PLN"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(created.status(), StatusCode::CREATED);

    let feb = json_body(
        app.oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/api/v1/bills?year=2026&month=2")
                .header(AUTHORIZATION, format!("Bearer {token}"))
                .header(HEADER_WORKSPACE_ID, &ws_id)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap(),
    )
    .await;
    assert_eq!(feb["data"]["bills"][0]["dueDateInPeriod"], "2026-02-28");
}
