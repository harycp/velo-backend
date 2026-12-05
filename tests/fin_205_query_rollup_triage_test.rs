//! Comprehensive verification suite for FIN-205:
//! - High-speed filtered ledger query (`GET /api/v1/transactions`) with zero N+1 batch split hydration
//! - Micro-Interest Rollup (`?collapseMicroInterest=true`) collapsing 31 daily SeaBank interest rows
//!   into 1 exact summary row without altering total monthly income or ending account balance
//! - Single-SQL Bulk Triage (`POST /api/v1/transactions/bulk-categorize`) with optional `createRule = true`
//! - Live PostgreSQL FIN-205 E2E verification (gated by TEST_DATABASE_URL, mandatory in CI)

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
        category::CategoryKind,
        common::WorkspaceRole,
        transaction::{
            Transaction, TransactionListItem, TransactionSource, TransactionSplit,
            TransactionStatus, TransactionType,
        },
    },
    modules::transaction::{
        handler::http::routes as transaction_routes,
        ports::{
            BalanceMutationPlan, CategoryLookup, IdempotencySpec, LearnedRuleUpsertSpec,
            NewSplitItemRecord, NewTransactionRecord, TransactionListFilter,
            TransactionMutationData, TransactionStore,
        },
        usecase::{list_transactions::collapse_micro_interest_items, TransactionUsecase},
    },
    pkg::{
        cache::HybridCache,
        constants::HEADER_WORKSPACE_ID,
        database::postgres::run_migrations,
        error::{AppError, AppResult},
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
use rust_decimal::Decimal;
use secrecy::SecretString;
use time::{Date, Month, OffsetDateTime};
use tower::ServiceExt;
use uuid::Uuid;

#[derive(Default)]
struct MockQueryState {
    memberships: HashMap<(Uuid, Uuid), ResolvedWorkspaceMembership>,
    categories: HashMap<Uuid, (Uuid, CategoryKind)>,
    transactions: Vec<Transaction>,
    splits: Vec<TransactionSplit>,
    learned_rules: Vec<LearnedRuleUpsertSpec>,
}

#[derive(Clone, Default)]
struct MockQueryStore {
    inner: Arc<Mutex<MockQueryState>>,
    split_batch_calls: Arc<AtomicUsize>,
}

impl MockQueryStore {
    fn grant(&self, user_id: Uuid, workspace_id: Uuid, role: WorkspaceRole) -> String {
        self.inner.lock().expect("lock").memberships.insert(
            (user_id, workspace_id),
            ResolvedWorkspaceMembership {
                workspace_id,
                role,
                base_currency: "IDR".to_string(),
            },
        );
        let secret = SecretString::from("fin205-jwt-secret-at-least-32-characters-long!");
        issue_access_token(user_id, Uuid::now_v7(), "qry@velo.id", &secret, 900).expect("jwt")
    }

    fn seed_category(&self, workspace_id: Uuid, kind: CategoryKind) -> Uuid {
        let id = Uuid::now_v7();
        self.inner
            .lock()
            .expect("lock")
            .categories
            .insert(id, (workspace_id, kind));
        id
    }

    fn push_tx(&self, tx: Transaction) {
        self.inner.lock().expect("lock").transactions.push(tx);
    }

    fn push_split(&self, sp: TransactionSplit) {
        self.inner.lock().expect("lock").splits.push(sp);
    }
}

impl WorkspaceMembershipResolver for MockQueryStore {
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

impl TransactionStore for MockQueryStore {
    async fn find_category_kind(
        &self,
        workspace_id: Uuid,
        category_id: Uuid,
    ) -> AppResult<Option<CategoryLookup>> {
        let st = self.inner.lock().expect("lock");
        Ok(st
            .categories
            .get(&category_id)
            .filter(|(ws, _)| *ws == workspace_id)
            .map(|&(_, kind)| CategoryLookup {
                id: category_id,
                kind,
            }))
    }

    async fn find_transaction_by_id(
        &self,
        workspace_id: Uuid,
        transaction_id: Uuid,
    ) -> AppResult<Option<Transaction>> {
        let st = self.inner.lock().expect("lock");
        Ok(st
            .transactions
            .iter()
            .find(|t| {
                t.workspace_id == workspace_id && t.id == transaction_id && t.deleted_at.is_none()
            })
            .cloned())
    }

    async fn create_transaction_atomic(
        &self,
        _record: NewTransactionRecord,
        _plan: BalanceMutationPlan,
        _idempotency: Option<IdempotencySpec>,
    ) -> AppResult<Transaction> {
        Err(AppError::internal("not used"))
    }

    async fn update_transaction_atomic(
        &self,
        _workspace_id: Uuid,
        _transaction_id: Uuid,
        _updated: TransactionMutationData,
        _plan: BalanceMutationPlan,
    ) -> AppResult<Transaction> {
        Err(AppError::internal("not used"))
    }

    async fn soft_delete_transaction_atomic(
        &self,
        _workspace_id: Uuid,
        _transaction_id: Uuid,
        _plan: BalanceMutationPlan,
    ) -> AppResult<()> {
        Ok(())
    }

    async fn sum_linked_refunds(
        &self,
        _workspace_id: Uuid,
        _original_tx_id: Uuid,
    ) -> AppResult<Decimal> {
        Ok(Decimal::ZERO)
    }

    async fn create_split_transaction_atomic(
        &self,
        _record: NewTransactionRecord,
        _splits: Vec<NewSplitItemRecord>,
        _plan: BalanceMutationPlan,
    ) -> AppResult<(Transaction, Vec<TransactionSplit>)> {
        Err(AppError::internal("not used"))
    }

    async fn list_splits_for_transaction(
        &self,
        _workspace_id: Uuid,
        _transaction_id: Uuid,
    ) -> AppResult<Vec<TransactionSplit>> {
        Ok(Vec::new())
    }

    async fn settle_reimbursement_atomic(
        &self,
        _original_tx_id: Uuid,
        _settlement_record: NewTransactionRecord,
        _settlement_amount: Decimal,
        _plan: BalanceMutationPlan,
    ) -> AppResult<(Transaction, Transaction)> {
        Err(AppError::internal("not used"))
    }

    async fn query_transactions(
        &self,
        workspace_id: Uuid,
        filter: &TransactionListFilter,
    ) -> AppResult<(Vec<Transaction>, u64)> {
        let st = self.inner.lock().expect("lock");
        let q_lower = filter
            .search_query
            .as_deref()
            .map(str::trim)
            .filter(|q| !q.is_empty())
            .map(str::to_ascii_lowercase);

        let mut matched: Vec<Transaction> = st
            .transactions
            .iter()
            .filter(|t| t.workspace_id == workspace_id && t.deleted_at.is_none())
            .filter(|t| filter.date_from.is_none_or(|d| t.transaction_date >= d))
            .filter(|t| filter.date_to.is_none_or(|d| t.transaction_date <= d))
            .filter(|t| {
                filter
                    .account_id
                    .is_none_or(|a| t.account_id == a || t.destination_account_id == Some(a))
            })
            .filter(|t| filter.category_id.is_none_or(|c| t.category_id == Some(c)))
            .filter(|t| filter.tx_type.is_none_or(|ty| t.tx_type == ty))
            .filter(|t| filter.status.is_none_or(|s| t.status == s))
            .filter(|t| {
                filter
                    .needs_category_review
                    .is_none_or(|flag| t.needs_category_review == flag)
            })
            .filter(|t| {
                q_lower.as_ref().is_none_or(|q| {
                    t.description.to_ascii_lowercase().contains(q)
                        || t.notes
                            .as_deref()
                            .is_some_and(|n| n.to_ascii_lowercase().contains(q))
                })
            })
            .cloned()
            .collect();

        matched.sort_by(|a, b| {
            b.transaction_date
                .cmp(&a.transaction_date)
                .then_with(|| b.created_at.cmp(&a.created_at))
                .then_with(|| b.id.cmp(&a.id))
        });

        let total = u64::try_from(matched.len()).unwrap_or(0);
        let offset = usize::try_from(filter.offset.unwrap_or(0)).unwrap_or(0);
        let limit = filter
            .limit
            .map(|l| usize::try_from(l).unwrap_or(usize::MAX))
            .unwrap_or(usize::MAX);
        let page = matched.into_iter().skip(offset).take(limit).collect();
        Ok((page, total))
    }

    async fn list_splits_by_transaction_ids(
        &self,
        workspace_id: Uuid,
        transaction_ids: &[Uuid],
    ) -> AppResult<Vec<TransactionSplit>> {
        self.split_batch_calls.fetch_add(1, Ordering::SeqCst);
        let st = self.inner.lock().expect("lock");
        Ok(st
            .splits
            .iter()
            .filter(|s| {
                s.workspace_id == workspace_id && transaction_ids.contains(&s.transaction_id)
            })
            .cloned()
            .collect())
    }

    async fn bulk_categorize_atomic(
        &self,
        workspace_id: Uuid,
        tx_ids: &[Uuid],
        category_id: Uuid,
        category_kind: CategoryKind,
        learned_rule: Option<LearnedRuleUpsertSpec>,
    ) -> AppResult<(u64, Option<Uuid>)> {
        let mut st = self.inner.lock().expect("lock");
        let mut updated: u64 = 0;
        for tx in &mut st.transactions {
            let kind_ok = match category_kind {
                CategoryKind::Income => tx.tx_type == TransactionType::Income,
                CategoryKind::Expense => {
                    matches!(
                        tx.tx_type,
                        TransactionType::Expense | TransactionType::Refund
                    )
                }
            };
            if tx.workspace_id == workspace_id
                && tx.deleted_at.is_none()
                && !tx.is_split
                && kind_ok
                && tx_ids.contains(&tx.id)
            {
                tx.category_id = Some(category_id);
                tx.needs_category_review = false;
                updated += 1;
            }
        }
        let rule_id = if let Some(rule) = learned_rule {
            let id = rule.id;
            st.learned_rules.push(rule);
            Some(id)
        } else {
            None
        };
        Ok((updated, rule_id))
    }
}

fn sample_tx(
    workspace_id: Uuid,
    account_id: Uuid,
    tx_type: TransactionType,
    date: Date,
    amount: Decimal,
    description: &str,
) -> Transaction {
    let now = OffsetDateTime::now_utc();
    Transaction {
        id: Uuid::now_v7(),
        workspace_id,
        created_by: Uuid::now_v7(),
        tx_type,
        status: TransactionStatus::Completed,
        transaction_date: date,
        posted_date: None,
        account_id,
        destination_account_id: None,
        category_id: None,
        amount,
        adjustment_direction: None,
        fee_amount: Decimal::ZERO,
        fee_category_id: None,
        description: description.to_string(),
        raw_bank_description: None,
        notes: None,
        payment_method: None,
        needs_category_review: false,
        is_split: false,
        is_micro_interest: false,
        is_reimbursable: false,
        reimbursed_amount: Decimal::ZERO,
        refund_of_transaction_id: None,
        source_type: TransactionSource::Manual,
        deleted_at: None,
        created_at: now,
        updated_at: now,
    }
}

fn build_mock_query_router() -> (Router, MockQueryStore) {
    let store = MockQueryStore::default();
    let cache = HybridCache::l1_only();
    let secret = SecretString::from("fin205-jwt-secret-at-least-32-characters-long!");

    let usecase = TransactionUsecase::new(store.clone());
    let auth_guard = AuthGuardState {
        jwt_access_secret: secret,
        cache: cache.clone(),
    };
    let ws_guard = WorkspaceGuardState {
        resolver: store.clone(),
        cache,
    };

    let router = transaction_routes(usecase, auth_guard, ws_guard)
        .layer(middleware::from_fn(correlation_id_middleware));
    (router, store)
}

async fn read_json(resp: axum::response::Response) -> serde_json::Value {
    let bytes = to_bytes(resp.into_body(), 128 * 1024).await.expect("bytes");
    serde_json::from_slice(&bytes).expect("json")
}

#[test]
fn micro_interest_rollup_collapses_31_seabank_rows_with_exact_total_income_preservation() {
    let ws_id = Uuid::now_v7();
    let seabank = Uuid::now_v7();
    let mut items = Vec::new();
    let mut expected_interest_sum = Decimal::ZERO;

    for day in 1..=31_u8 {
        let d = Date::from_calendar_date(2026, Month::October, day).expect("oct date");
        let daily_interest = Decimal::new(123456, 2); // Rp 1,234.56/day
        expected_interest_sum += daily_interest;
        let mut tx = sample_tx(
            ws_id,
            seabank,
            TransactionType::Income,
            d,
            daily_interest,
            "Savings Interest",
        );
        tx.is_micro_interest = true;
        items.push(TransactionListItem::from_single(tx, Vec::new()));
    }

    // Add 1 normal payroll income & 1 normal expense in the same month
    let payroll = sample_tx(
        ws_id,
        seabank,
        TransactionType::Income,
        Date::from_calendar_date(2026, Month::October, 25).expect("d"),
        Decimal::new(10_000_000, 0),
        "Payroll Oktober",
    );
    let coffee = sample_tx(
        ws_id,
        seabank,
        TransactionType::Expense,
        Date::from_calendar_date(2026, Month::October, 26).expect("d"),
        Decimal::new(35_000, 0),
        "Kopi Kenangan",
    );
    items.push(TransactionListItem::from_single(payroll, Vec::new()));
    items.push(TransactionListItem::from_single(coffee, Vec::new()));

    let raw_income: Decimal = items
        .iter()
        .filter(|i| i.transaction.tx_type == TransactionType::Income)
        .map(|i| i.transaction.amount)
        .sum();

    let rolled = collapse_micro_interest_items(items);
    assert_eq!(
        rolled.len(),
        3,
        "31 daily rows + 2 normal rows must become 3 rows"
    );

    let rolled_income: Decimal = rolled
        .iter()
        .filter(|i| i.transaction.tx_type == TransactionType::Income)
        .map(|i| i.transaction.amount)
        .sum();
    assert_eq!(
        rolled_income, raw_income,
        "Micro-interest rollup must preserve exact total monthly income"
    );

    let interest_row = rolled
        .iter()
        .find(|i| i.is_rolled_up_micro_interest)
        .expect("rolled interest row");
    assert_eq!(interest_row.rolled_up_count, 31);
    assert_eq!(interest_row.rolled_up_transaction_ids.len(), 31);
    assert_eq!(interest_row.transaction.amount, expected_interest_sum);
}

#[tokio::test]
async fn list_transactions_zero_n_plus_1_splits_filters_and_bulk_triage_with_rule() {
    let (app, store) = build_mock_query_router();
    let owner_id = Uuid::now_v7();
    let ws_id = Uuid::now_v7();
    let acc_id = Uuid::now_v7();
    let jwt = store.grant(owner_id, ws_id, WorkspaceRole::Owner);
    let exp_cat_1 = store.seed_category(ws_id, CategoryKind::Expense);
    let exp_cat_2 = store.seed_category(ws_id, CategoryKind::Expense);

    // 1. Seed 3 split transactions (2 child lines each) to prove single batch query (ZERO N+1!)
    for idx in 1..=3_u8 {
        let mut parent = sample_tx(
            ws_id,
            acc_id,
            TransactionType::Expense,
            Date::from_calendar_date(2026, Month::October, idx).expect("d"),
            Decimal::new(100_000, 0),
            &format!("Split #{idx}"),
        );
        parent.is_split = true;
        let pid = parent.id;
        store.push_tx(parent);
        for cat in [exp_cat_1, exp_cat_2] {
            store.push_split(TransactionSplit {
                id: Uuid::now_v7(),
                workspace_id: ws_id,
                transaction_id: pid,
                category_id: cat,
                amount: Decimal::new(50_000, 0),
                notes: None,
                is_reimbursable: false,
                created_at: OffsetDateTime::now_utc(),
            });
        }
    }

    // 2. Seed 4 uncategorized inbox transactions (`needs_category_review = true`)
    let mut uncat_ids = Vec::new();
    for idx in 10..=13_u8 {
        let mut tx = sample_tx(
            ws_id,
            acc_id,
            TransactionType::Expense,
            Date::from_calendar_date(2026, Month::October, idx).expect("d"),
            Decimal::new(25_000, 0),
            "QRIS WARUNG KOPI BARU",
        );
        tx.needs_category_review = true;
        uncat_ids.push(tx.id);
        store.push_tx(tx);
    }

    // 3. GET /api/v1/transactions?year=2026&month=10 hydrates all 3 splits in EXACTLY 1 batch query
    let list_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/transactions?year=2026&month=10&perPage=20")
                .header(AUTHORIZATION, format!("Bearer {jwt}"))
                .header(HEADER_WORKSPACE_ID, ws_id.to_string())
                .body(Body::empty())
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(list_resp.status(), StatusCode::OK);
    let list_json = read_json(list_resp).await;
    assert_eq!(list_json["meta"]["totalItems"], 7);
    assert_eq!(
        store.split_batch_calls.load(Ordering::SeqCst),
        1,
        "Must hydrate all split parents in ONE single batch query (zero N+1)"
    );
    let hydrated_splits = list_json["data"]
        .as_array()
        .expect("arr")
        .iter()
        .filter(|row| row["isSplit"] == true)
        .collect::<Vec<_>>();
    assert_eq!(hydrated_splits.len(), 3);
    assert_eq!(hydrated_splits[0]["splits"].as_array().expect("s").len(), 2);

    // 4. Filter triage inbox (`needsCategoryReview=true&q=warung`) -> returns 4 rows
    let inbox_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/transactions?needsCategoryReview=true&q=warung")
                .header(AUTHORIZATION, format!("Bearer {jwt}"))
                .header(HEADER_WORKSPACE_ID, ws_id.to_string())
                .body(Body::empty())
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(inbox_resp.status(), StatusCode::OK);
    assert_eq!(read_json(inbox_resp).await["meta"]["totalItems"], 4);

    // 5. Bulk categorize all 4 uncategorized transactions + createRule = true!
    let bulk_body = serde_json::json!({
        "transactionIds": uncat_ids,
        "categoryId": exp_cat_1,
        "createRule": true,
        "rulePattern": "WARUNG KOPI BARU",
        "canonicalMerchantName": "Warung Kopi Baru"
    });
    let bulk_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/transactions/bulk-categorize")
                .header(AUTHORIZATION, format!("Bearer {jwt}"))
                .header(HEADER_WORKSPACE_ID, ws_id.to_string())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(bulk_body.to_string()))
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(bulk_resp.status(), StatusCode::OK);
    let bulk_json = read_json(bulk_resp).await;
    assert_eq!(bulk_json["data"]["updatedCount"], 4);
    assert!(bulk_json["data"]["createdRuleId"].is_string());
    assert_eq!(store.inner.lock().expect("lock").learned_rules.len(), 1);

    // Triage inbox is now empty (0 items left!)
    let inbox_after = app
        .oneshot(
            Request::builder()
                .uri("/api/v1/transactions?needsCategoryReview=true")
                .header(AUTHORIZATION, format!("Bearer {jwt}"))
                .header(HEADER_WORKSPACE_ID, ws_id.to_string())
                .body(Body::empty())
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(read_json(inbox_after).await["meta"]["totalItems"], 0);
}

#[tokio::test]
async fn live_postgres_fin_205_rollup_and_bulk_triage_e2e() {
    let Ok(db_url) = std::env::var("TEST_DATABASE_URL") else {
        if std::env::var("CI").is_ok() {
            panic!("TEST_DATABASE_URL must be configured in CI environment");
        }
        eprintln!("SKIPPING live PostgreSQL FIN-205 E2E test (set TEST_DATABASE_URL to run)");
        return;
    };

    let db_secret = SecretString::from(db_url);
    run_migrations(&db_secret).await.expect("migrations");

    let cfg = AppConfig {
        app_name: "velo-fin205-e2e".to_string(),
        app_env: AppEnv::Development,
        http_host: "127.0.0.1".to_string(),
        http_port: 8080,
        cors_allowed_origins: vec!["http://localhost:3000".to_string()],
        rate_limit_per_minute: NonZeroU32::new(300).expect("300"),
        jwt_access_secret: SecretString::from("fin205-live-jwt-secret-at-least-32-chars!!"),
        database: DatabaseConfig {
            url: db_secret,
            direct_url: None,
            max_connections: 5,
            acquire_timeout_secs: 3,
            auto_migrate: false,
        },
        redis: RedisConfig { url: None },
        mailer: MailerConfig::console_default(),
        google_oauth: GoogleOAuthConfig::default(),
    };

    let infra = AppInfra::connect(&cfg).await.expect("connect");
    let pool = infra.db_pool.clone();
    let app = build_app_router_with_infra(&cfg, infra);

    let email = format!("fin205-{}@velo.test", Uuid::now_v7());
    let reg = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/auth/register")
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(format!(
                    r#"{{"email":"{email}","fullName":"FIN205 User","password":"StrongPassword123","clientPlatform":"ANDROID"}}"#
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

    let acc_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/accounts")
                .header(AUTHORIZATION, format!("Bearer {at}"))
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"institutionCode":"SEABANK","name":"SeaBank Rollup","accountType":"BANK","openingBalance":"1000000","openingBalanceDate":"2026-10-01"}"#,
                ))
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(acc_resp.status(), StatusCode::CREATED);
    let acc_id: Uuid = read_json(acc_resp).await["data"]["id"]
        .as_str()
        .expect("id")
        .parse()
        .expect("uuid");

    let exp_cat: Uuid = sqlx::query_scalar(
        "SELECT id FROM categories WHERE workspace_id = $1 AND slug = 'makan_luar_kafe'",
    )
    .bind(ws_id)
    .fetch_one(&pool)
    .await
    .expect("exp cat");

    // 1. Insert 31 daily SeaBank micro-interest rows via POST /api/v1/transactions
    for day in 1..=31_u8 {
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/v1/transactions")
                    .header(AUTHORIZATION, format!("Bearer {at}"))
                    .header(CONTENT_TYPE, "application/json")
                    .body(Body::from(format!(
                        r#"{{"txType":"INCOME","transactionDate":"2026-10-{day:02}","accountId":"{acc_id}","amount":"1000.00","description":"Savings Interest","isMicroInterest":true}}"#
                    )))
                    .expect("r"),
            )
            .await
            .expect("resp");
        assert_eq!(resp.status(), StatusCode::CREATED);
    }

    // 2. Insert 3 uncategorized expenses
    let mut uncat_ids = Vec::new();
    for day in 1..=3_u8 {
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/v1/transactions")
                    .header(AUTHORIZATION, format!("Bearer {at}"))
                    .header(CONTENT_TYPE, "application/json")
                    .body(Body::from(format!(
                        r#"{{"txType":"EXPENSE","transactionDate":"2026-10-{day:02}","accountId":"{acc_id}","amount":"20000","description":"KAFE BARU {day}","needsCategoryReview":true}}"#
                    )))
                    .expect("r"),
            )
            .await
            .expect("resp");
        assert_eq!(resp.status(), StatusCode::CREATED);
        let tid: Uuid = read_json(resp).await["data"]["id"]
            .as_str()
            .expect("id")
            .parse()
            .expect("uuid");
        uncat_ids.push(tid);
    }

    // 3. GET with collapseMicroInterest=true collapses 31 interest rows into 1 (total 1 + 3 = 4 rows)!
    let rolled_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(
                    "/api/v1/transactions?year=2026&month=10&collapseMicroInterest=true&perPage=20",
                )
                .header(AUTHORIZATION, format!("Bearer {at}"))
                .body(Body::empty())
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(rolled_resp.status(), StatusCode::OK);
    let rolled_json = read_json(rolled_resp).await;
    assert_eq!(rolled_json["meta"]["totalItems"], 4);
    let rolled_row = rolled_json["data"]
        .as_array()
        .expect("arr")
        .iter()
        .find(|r| r["isRolledUpMicroInterest"] == true)
        .expect("rolled row");
    assert_eq!(rolled_row["rolledUpCount"], 31);
    assert_eq!(rolled_row["amount"], "31000.0000");

    // 4. Bulk categorize 3 uncategorized rows + auto-create rule in PostgreSQL
    let bulk_body = serde_json::json!({
        "transactionIds": uncat_ids,
        "categoryId": exp_cat,
        "createRule": true,
        "rulePattern": "KAFE BARU",
        "canonicalMerchantName": "Kafe Baru"
    });
    let bulk_resp = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/transactions/bulk-categorize")
                .header(AUTHORIZATION, format!("Bearer {at}"))
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(bulk_body.to_string()))
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(bulk_resp.status(), StatusCode::OK);
    let bulk_json = read_json(bulk_resp).await;
    assert_eq!(bulk_json["data"]["updatedCount"], 3);
    assert!(bulk_json["data"]["createdRuleId"].is_string());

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
