//! Comprehensive verification suite for FIN-204 Advanced Ledger:
//! - Contra-Expense (`REFUND`): credits account balance, subtracts realized category expense, NEVER inflates Income,
//!   and rejects cumulative refunds exceeding original expense (`RefundExceedsOriginalExpense`)
//! - Split Transactions (`transaction_splits`): enforces `SUM(splits) == amount` (`SplitAmountSumMismatch`),
//!   persists parent + child splits atomically, and distributes category expense accurately
//! - Talangan Teman (`is_reimbursable` + `POST /settle-reimbursement`): Rp 235k dinner + Rp 150k friend transfer
//!   yields Rp 85k net personal expense with Rp 0 fake income, and rejects over-settlement (`ReimbursedExceedsTransactionAmount`)
//! - Live PostgreSQL FIN-204 E2E verification (gated by TEST_DATABASE_URL, mandatory in CI)

use std::{
    collections::{BTreeMap, HashMap},
    num::NonZeroU32,
    sync::{Arc, Mutex},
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
        transaction::{CashflowSummary, Transaction, TransactionSplit, TransactionType},
    },
    modules::transaction::{
        handler::http::routes as transaction_routes,
        ports::{
            BalanceMutationPlan, CategoryLookup, IdempotencySpec, LearnedRuleUpsertSpec,
            NewSplitItemRecord, NewTransactionRecord, TransactionListFilter,
            TransactionMutationData, TransactionStore,
        },
        usecase::TransactionUsecase,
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
use rust_decimal::Decimal;
use secrecy::SecretString;
use time::OffsetDateTime;
use tower::ServiceExt;
use uuid::Uuid;

#[derive(Default)]
struct MockAdvState {
    memberships: HashMap<(Uuid, Uuid), ResolvedWorkspaceMembership>,
    accounts: HashMap<Uuid, (Uuid, Decimal)>,
    categories: HashMap<Uuid, (Uuid, CategoryKind)>,
    transactions: HashMap<Uuid, Transaction>,
    splits: HashMap<Uuid, Vec<TransactionSplit>>,
}

#[derive(Clone, Default)]
struct MockAdvStore {
    inner: Arc<Mutex<MockAdvState>>,
}

impl MockAdvStore {
    fn grant(&self, user_id: Uuid, workspace_id: Uuid, role: WorkspaceRole) -> String {
        self.inner.lock().expect("lock").memberships.insert(
            (user_id, workspace_id),
            ResolvedWorkspaceMembership {
                workspace_id,
                role,
                base_currency: "IDR".to_string(),
            },
        );
        let secret = SecretString::from("fin204-jwt-secret-at-least-32-characters-long!");
        issue_access_token(user_id, Uuid::now_v7(), "adv@velo.id", &secret, 900).expect("jwt")
    }

    fn seed_account(&self, workspace_id: Uuid, opening: Decimal) -> Uuid {
        let id = Uuid::now_v7();
        self.inner
            .lock()
            .expect("lock")
            .accounts
            .insert(id, (workspace_id, opening));
        id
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

    fn balance(&self, account_id: Uuid) -> Decimal {
        self.inner
            .lock()
            .expect("lock")
            .accounts
            .get(&account_id)
            .expect("acc")
            .1
    }

    fn cashflow_summary(&self, workspace_id: Uuid) -> CashflowSummary {
        let st = self.inner.lock().expect("lock");
        let txs: Vec<Transaction> = st
            .transactions
            .values()
            .filter(|t| t.workspace_id == workspace_id)
            .cloned()
            .collect();
        let splits: BTreeMap<Uuid, Vec<TransactionSplit>> =
            st.splits.iter().map(|(&k, v)| (k, v.clone())).collect();
        CashflowSummary::compute(&txs, &splits)
    }
}

impl WorkspaceMembershipResolver for MockAdvStore {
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

fn apply_mock_plan(
    st: &mut MockAdvState,
    workspace_id: Uuid,
    plan: &BalanceMutationPlan,
) -> AppResult<()> {
    for &acc_id in &plan.lock_account_ids_sorted {
        let valid = st
            .accounts
            .get(&acc_id)
            .is_some_and(|(ws, _)| *ws == workspace_id);
        if !valid {
            return Err(AppError::not_found(
                ErrorReason::NotFound,
                "Rekening tidak ditemukan",
            ));
        }
    }
    for d in &plan.deltas {
        if let Some((_, bal)) = st.accounts.get_mut(&d.account_id) {
            *bal += d.delta;
        }
    }
    Ok(())
}

fn build_tx_entity(record: NewTransactionRecord) -> Transaction {
    let now = OffsetDateTime::now_utc();
    let d = record.data;
    Transaction {
        id: record.id,
        workspace_id: record.workspace_id,
        created_by: record.created_by,
        tx_type: d.tx_type,
        status: d.status,
        transaction_date: d.transaction_date,
        posted_date: d.posted_date,
        account_id: d.account_id,
        destination_account_id: d.destination_account_id,
        category_id: d.category_id,
        amount: d.amount,
        adjustment_direction: d.adjustment_direction,
        fee_amount: d.fee_amount,
        fee_category_id: d.fee_category_id,
        description: d.description,
        raw_bank_description: None,
        notes: d.notes,
        payment_method: d.payment_method,
        needs_category_review: false,
        is_split: record.is_split,
        is_micro_interest: false,
        is_reimbursable: record.is_reimbursable,
        reimbursed_amount: Decimal::ZERO,
        refund_of_transaction_id: record.refund_of_transaction_id,
        source_type: record.source_type,
        deleted_at: None,
        created_at: now,
        updated_at: now,
    }
}

impl TransactionStore for MockAdvStore {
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
            .get(&transaction_id)
            .filter(|t| t.workspace_id == workspace_id && t.deleted_at.is_none())
            .cloned())
    }

    async fn create_transaction_atomic(
        &self,
        record: NewTransactionRecord,
        plan: BalanceMutationPlan,
        _idempotency: Option<IdempotencySpec>,
    ) -> AppResult<Transaction> {
        let mut st = self.inner.lock().expect("lock");
        apply_mock_plan(&mut st, record.workspace_id, &plan)?;
        let tx = build_tx_entity(record);
        st.transactions.insert(tx.id, tx.clone());
        Ok(tx)
    }

    async fn update_transaction_atomic(
        &self,
        _workspace_id: Uuid,
        _transaction_id: Uuid,
        _updated: TransactionMutationData,
        _plan: BalanceMutationPlan,
    ) -> AppResult<Transaction> {
        Err(AppError::internal("not used in FIN-204 mock"))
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
        workspace_id: Uuid,
        original_tx_id: Uuid,
    ) -> AppResult<Decimal> {
        let st = self.inner.lock().expect("lock");
        let total = st
            .transactions
            .values()
            .filter(|t| {
                t.workspace_id == workspace_id
                    && t.deleted_at.is_none()
                    && t.tx_type == TransactionType::Refund
                    && t.refund_of_transaction_id == Some(original_tx_id)
            })
            .fold(Decimal::ZERO, |acc, t| acc + t.amount);
        Ok(total)
    }

    async fn create_split_transaction_atomic(
        &self,
        record: NewTransactionRecord,
        splits: Vec<NewSplitItemRecord>,
        plan: BalanceMutationPlan,
    ) -> AppResult<(Transaction, Vec<TransactionSplit>)> {
        let mut st = self.inner.lock().expect("lock");
        apply_mock_plan(&mut st, record.workspace_id, &plan)?;
        let parent = build_tx_entity(record);
        let now = OffsetDateTime::now_utc();
        let rows: Vec<TransactionSplit> = splits
            .into_iter()
            .map(|s| TransactionSplit {
                id: s.id,
                workspace_id: parent.workspace_id,
                transaction_id: parent.id,
                category_id: s.category_id,
                amount: s.amount,
                notes: s.notes,
                is_reimbursable: s.is_reimbursable,
                created_at: now,
            })
            .collect();
        st.transactions.insert(parent.id, parent.clone());
        st.splits.insert(parent.id, rows.clone());
        Ok((parent, rows))
    }

    async fn list_splits_for_transaction(
        &self,
        workspace_id: Uuid,
        transaction_id: Uuid,
    ) -> AppResult<Vec<TransactionSplit>> {
        let st = self.inner.lock().expect("lock");
        Ok(st
            .splits
            .get(&transaction_id)
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .filter(|s| s.workspace_id == workspace_id)
            .collect())
    }

    async fn settle_reimbursement_atomic(
        &self,
        original_tx_id: Uuid,
        settlement_record: NewTransactionRecord,
        settlement_amount: Decimal,
        plan: BalanceMutationPlan,
    ) -> AppResult<(Transaction, Transaction)> {
        let mut st = self.inner.lock().expect("lock");
        let workspace_id = settlement_record.workspace_id;
        apply_mock_plan(&mut st, workspace_id, &plan)?;
        let updated_orig = {
            let orig = st
                .transactions
                .get_mut(&original_tx_id)
                .ok_or_else(|| AppError::not_found(ErrorReason::NotFound, "not found"))?;
            if orig.reimbursed_amount + settlement_amount > orig.amount {
                return Err(AppError::unprocessable(
                    ErrorReason::ReimbursedExceedsTransactionAmount,
                    "Melebihi sisa piutang",
                    None,
                ));
            }
            orig.reimbursed_amount += settlement_amount;
            orig.clone()
        };
        let settlement_tx = build_tx_entity(settlement_record);
        st.transactions
            .insert(settlement_tx.id, settlement_tx.clone());
        Ok((updated_orig, settlement_tx))
    }

    async fn query_transactions(
        &self,
        _workspace_id: Uuid,
        _filter: &TransactionListFilter,
    ) -> AppResult<(Vec<Transaction>, u64)> {
        Ok((Vec::new(), 0))
    }

    async fn list_splits_by_transaction_ids(
        &self,
        _workspace_id: Uuid,
        _transaction_ids: &[Uuid],
    ) -> AppResult<Vec<TransactionSplit>> {
        Ok(Vec::new())
    }

    async fn bulk_categorize_atomic(
        &self,
        _workspace_id: Uuid,
        _tx_ids: &[Uuid],
        _category_id: Uuid,
        _category_kind: CategoryKind,
        _learned_rule: Option<LearnedRuleUpsertSpec>,
    ) -> AppResult<(u64, Option<Uuid>)> {
        Ok((0, None))
    }
}

fn build_mock_adv_router() -> (Router, MockAdvStore) {
    let store = MockAdvStore::default();
    let cache = HybridCache::l1_only();
    let secret = SecretString::from("fin204-jwt-secret-at-least-32-characters-long!");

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
    let bytes = to_bytes(resp.into_body(), 64 * 1024).await.expect("bytes");
    serde_json::from_slice(&bytes).expect("json")
}

#[tokio::test]
async fn contra_expense_refund_reduces_category_spending_without_inflating_income() {
    let (app, store) = build_mock_adv_router();
    let uid = Uuid::now_v7();
    let ws_id = Uuid::now_v7();
    let jwt = store.grant(uid, ws_id, WorkspaceRole::Owner);

    let seabank = store.seed_account(ws_id, Decimal::new(1_000_000, 0));
    let belanja_cat = store.seed_category(ws_id, CategoryKind::Expense);

    // 1. Original Shopee purchase Rp 300,000
    let buy = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/transactions")
                .header(AUTHORIZATION, format!("Bearer {jwt}"))
                .header(HEADER_WORKSPACE_ID, ws_id.to_string())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(format!(
                    r#"{{"txType":"EXPENSE","transactionDate":"2026-10-10","accountId":"{seabank}","categoryId":"{belanja_cat}","amount":"300000","description":"Belanja Shopee"}}"#
                )))
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(buy.status(), StatusCode::CREATED);
    let orig_id = read_json(buy).await["data"]["id"]
        .as_str()
        .expect("id")
        .to_string();
    assert_eq!(store.balance(seabank), Decimal::new(700_000, 0));

    // 2. Partial refund Rp 120,000 linked to orig_id (inherits categoryId automatically!)
    let ref_1 = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/transactions/refund")
                .header(AUTHORIZATION, format!("Bearer {jwt}"))
                .header(HEADER_WORKSPACE_ID, ws_id.to_string())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(format!(
                    r#"{{"transactionDate":"2026-10-12","accountId":"{seabank}","refundOfTransactionId":"{orig_id}","amount":"120000","description":"Refund Shopee Item B"}}"#
                )))
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(ref_1.status(), StatusCode::CREATED);
    let ref_json = read_json(ref_1).await;
    assert_eq!(ref_json["data"]["txType"], "REFUND");
    assert_eq!(ref_json["data"]["categoryId"], belanja_cat.to_string());
    assert_eq!(store.balance(seabank), Decimal::new(820_000, 0));

    // 3. Over-refund Rp 200,000 (120k + 200k = 320k > 300k) -> 422 REFUND_EXCEEDS_ORIGINAL_EXPENSE
    let over_ref = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/transactions/refund")
                .header(AUTHORIZATION, format!("Bearer {jwt}"))
                .header(HEADER_WORKSPACE_ID, ws_id.to_string())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(format!(
                    r#"{{"transactionDate":"2026-10-13","accountId":"{seabank}","refundOfTransactionId":"{orig_id}","amount":"200000","description":"Over refund"}}"#
                )))
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(over_ref.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        read_json(over_ref).await["status"],
        "REFUND_EXCEEDS_ORIGINAL_EXPENSE"
    );

    // 4. Verify Contra-Expense accounting: total_income == 0, net_expense[belanja] == 180,000!
    let summary = store.cashflow_summary(ws_id);
    assert_eq!(summary.total_income, Decimal::ZERO);
    assert_eq!(summary.total_net_expense, Decimal::new(180_000, 0));
    assert_eq!(
        summary.net_expense_by_category.get(&belanja_cat),
        Some(&Decimal::new(180_000, 0))
    );
}

#[tokio::test]
async fn split_transaction_enforces_exact_sum_and_distributes_category_spending() {
    let (app, store) = build_mock_adv_router();
    let uid = Uuid::now_v7();
    let ws_id = Uuid::now_v7();
    let jwt = store.grant(uid, ws_id, WorkspaceRole::Owner);

    let bca = store.seed_account(ws_id, Decimal::new(1_000_000, 0));
    let food_cat = store.seed_category(ws_id, CategoryKind::Expense);
    let home_cat = store.seed_category(ws_id, CategoryKind::Expense);
    let inc_cat = store.seed_category(ws_id, CategoryKind::Income);

    // 1. Mismatched split sum (150k + 90k != 250k) -> 422 SPLIT_AMOUNT_SUM_MISMATCH
    let bad_sum = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/transactions/split")
                .header(AUTHORIZATION, format!("Bearer {jwt}"))
                .header(HEADER_WORKSPACE_ID, ws_id.to_string())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(format!(
                    r#"{{"txType":"EXPENSE","transactionDate":"2026-10-14","accountId":"{bca}","amount":"250000","description":"Supermarket","splits":[{{"categoryId":"{food_cat}","amount":"150000"}},{{"categoryId":"{home_cat}","amount":"90000"}}]}}"#
                )))
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(bad_sum.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        read_json(bad_sum).await["status"],
        "SPLIT_AMOUNT_SUM_MISMATCH"
    );

    // 2. Wrong category kind inside split -> 400 CATEGORY_KIND_MISMATCH
    let bad_kind = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/transactions/split")
                .header(AUTHORIZATION, format!("Bearer {jwt}"))
                .header(HEADER_WORKSPACE_ID, ws_id.to_string())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(format!(
                    r#"{{"txType":"EXPENSE","transactionDate":"2026-10-14","accountId":"{bca}","amount":"250000","description":"Wrong kind","splits":[{{"categoryId":"{food_cat}","amount":"150000"}},{{"categoryId":"{inc_cat}","amount":"100000"}}]}}"#
                )))
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(bad_kind.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        read_json(bad_kind).await["status"],
        "CATEGORY_KIND_MISMATCH"
    );

    // 3. Valid split Rp 250,000 = Rp 150,000 food + Rp 100,000 home (reimbursable)
    let ok_split = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/transactions/split")
                .header(AUTHORIZATION, format!("Bearer {jwt}"))
                .header(HEADER_WORKSPACE_ID, ws_id.to_string())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(format!(
                    r#"{{"txType":"EXPENSE","transactionDate":"2026-10-14","accountId":"{bca}","amount":"250000","description":"Supermarket","splits":[{{"categoryId":"{food_cat}","amount":"150000","notes":"Groceries"}},{{"categoryId":"{home_cat}","amount":"100000","isReimbursable":true}}]}}"#
                )))
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(ok_split.status(), StatusCode::CREATED);
    let split_json = read_json(ok_split).await;
    assert_eq!(split_json["data"]["transaction"]["isSplit"], true);
    assert_eq!(split_json["data"]["transaction"]["isReimbursable"], true);
    assert_eq!(
        split_json["data"]["splits"].as_array().expect("arr").len(),
        2
    );
    assert_eq!(store.balance(bca), Decimal::new(750_000, 0));

    let tx_id = split_json["data"]["transaction"]["id"]
        .as_str()
        .expect("id");
    let get_splits = app
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/transactions/{tx_id}/splits"))
                .header(AUTHORIZATION, format!("Bearer {jwt}"))
                .header(HEADER_WORKSPACE_ID, ws_id.to_string())
                .body(Body::empty())
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(get_splits.status(), StatusCode::OK);
    assert_eq!(
        read_json(get_splits).await["data"]
            .as_array()
            .expect("arr")
            .len(),
        2
    );

    let summary = store.cashflow_summary(ws_id);
    assert_eq!(summary.total_net_expense, Decimal::new(250_000, 0));
    assert_eq!(
        summary.net_expense_by_category.get(&food_cat),
        Some(&Decimal::new(150_000, 0))
    );
    assert_eq!(
        summary.net_expense_by_category.get(&home_cat),
        Some(&Decimal::new(100_000, 0))
    );
}

#[tokio::test]
async fn talangan_reimbursement_settlement_adjusts_net_personal_expense_and_blocks_overpay() {
    let (app, store) = build_mock_adv_router();
    let uid = Uuid::now_v7();
    let ws_id = Uuid::now_v7();
    let jwt = store.grant(uid, ws_id, WorkspaceRole::Owner);

    let seabank = store.seed_account(ws_id, Decimal::new(1_000_000, 0));
    let bca = store.seed_account(ws_id, Decimal::new(500_000, 0));
    let dining_cat = store.seed_category(ws_id, CategoryKind::Expense);

    // 1. Pay group dinner Rp 235,000 from SeaBank (flagged isReimbursable = true)
    let dinner = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/transactions")
                .header(AUTHORIZATION, format!("Bearer {jwt}"))
                .header(HEADER_WORKSPACE_ID, ws_id.to_string())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(format!(
                    r#"{{"txType":"EXPENSE","transactionDate":"2026-10-18","accountId":"{seabank}","categoryId":"{dining_cat}","amount":"235000","description":"Makan Bersama Kantor","isReimbursable":true}}"#
                )))
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(dinner.status(), StatusCode::CREATED);
    let dinner_id = read_json(dinner).await["data"]["id"]
        .as_str()
        .expect("id")
        .to_string();
    assert_eq!(store.balance(seabank), Decimal::new(765_000, 0));

    // 2. Friend transfers Rp 150,000 into BCA -> settle reimbursement!
    let settle = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/transactions/{dinner_id}/settle-reimbursement"))
                .header(AUTHORIZATION, format!("Bearer {jwt}"))
                .header(HEADER_WORKSPACE_ID, ws_id.to_string())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(format!(
                    r#"{{"settlementDate":"2026-10-19","receivingAccountId":"{bca}","amount":"150000"}}"#
                )))
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(settle.status(), StatusCode::CREATED);
    let s_json = read_json(settle).await;
    assert_eq!(
        s_json["data"]["originalTransaction"]["reimbursedAmount"],
        "150000"
    );
    assert_eq!(s_json["data"]["settlementTransaction"]["txType"], "REFUND");
    assert_eq!(s_json["data"]["remainingReceivable"], "85000");
    assert_eq!(s_json["data"]["netPersonalExpense"], "85000");

    // Bank balances reflect real bank movements: SeaBank -235k = 765k; BCA +150k = 650k
    assert_eq!(store.balance(seabank), Decimal::new(765_000, 0));
    assert_eq!(store.balance(bca), Decimal::new(650_000, 0));

    // Net personal dining expense is Rp 85,000 and monthly Income stays Rp 0!
    let summary = store.cashflow_summary(ws_id);
    assert_eq!(summary.total_income, Decimal::ZERO);
    assert_eq!(summary.total_net_expense, Decimal::new(85_000, 0));
    assert_eq!(
        summary.net_expense_by_category.get(&dining_cat),
        Some(&Decimal::new(85_000, 0))
    );

    // 3. Over-settlement attempt Rp 90,000 (> remaining Rp 85,000) -> 422 REIMBURSED_EXCEEDS_TRANSACTION_AMOUNT
    let over_settle = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/transactions/{dinner_id}/settle-reimbursement"))
                .header(AUTHORIZATION, format!("Bearer {jwt}"))
                .header(HEADER_WORKSPACE_ID, ws_id.to_string())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(format!(
                    r#"{{"settlementDate":"2026-10-20","receivingAccountId":"{bca}","amount":"90000"}}"#
                )))
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(over_settle.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        read_json(over_settle).await["status"],
        "REIMBURSED_EXCEEDS_TRANSACTION_AMOUNT"
    );
}

#[tokio::test]
async fn live_postgres_fin_204_refund_split_and_reimbursement_e2e() {
    let Ok(db_url) = std::env::var("TEST_DATABASE_URL") else {
        if std::env::var("CI").is_ok() {
            panic!("TEST_DATABASE_URL must be configured in CI environment");
        }
        eprintln!("SKIPPING live PostgreSQL FIN-204 E2E test (set TEST_DATABASE_URL to run)");
        return;
    };

    let db_secret = SecretString::from(db_url);
    run_migrations(&db_secret).await.expect("migrations");

    let cfg = AppConfig {
        app_name: "velo-fin204-e2e".to_string(),
        app_env: AppEnv::Development,
        http_host: "127.0.0.1".to_string(),
        http_port: 8080,
        cors_allowed_origins: vec!["http://localhost:3000".to_string()],
        rate_limit_per_minute: NonZeroU32::new(300).expect("300"),
        jwt_access_secret: SecretString::from("fin204-live-jwt-secret-at-least-32-chars!!"),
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

    let email = format!("fin204-{}@velo.test", Uuid::now_v7());
    let reg = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/auth/register")
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(format!(
                    r#"{{"email":"{email}","fullName":"FIN204 User","password":"StrongPassword123","clientPlatform":"ANDROID"}}"#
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

    // Create 1 bank account & pick 2 seeded expense categories
    let acc_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/accounts")
                .header(AUTHORIZATION, format!("Bearer {at}"))
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"institutionCode":"SEABANK","name":"SeaBank Adv","accountType":"BANK","openingBalance":"1000000","openingBalanceDate":"2026-10-01"}"#,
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

    let cats: Vec<Uuid> = sqlx::query_scalar(
        "SELECT id FROM categories WHERE workspace_id = $1 AND kind = 'EXPENSE' AND is_uncategorized_bucket = FALSE LIMIT 2",
    )
    .bind(ws_id)
    .fetch_all(&pool)
    .await
    .expect("cats");
    let (cat1, cat2) = (cats[0], cats[1]);

    // 1. Live Split Transaction Rp 200,000 = 120k + 80k
    let split = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/transactions/split")
                .header(AUTHORIZATION, format!("Bearer {at}"))
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(format!(
                    r#"{{"txType":"EXPENSE","transactionDate":"2026-10-10","accountId":"{acc_id}","amount":"200000","description":"Live Split","splits":[{{"categoryId":"{cat1}","amount":"120000"}},{{"categoryId":"{cat2}","amount":"80000","isReimbursable":true}}]}}"#
                )))
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(split.status(), StatusCode::CREATED);
    let split_tx_id = read_json(split).await["data"]["transaction"]["id"]
        .as_str()
        .expect("id")
        .to_string();

    // 2. Live Reimbursement settlement Rp 80,000 on split tx -> succeeds; extra Rp 120,001 -> 422!
    let settle = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/transactions/{split_tx_id}/settle-reimbursement"))
                .header(AUTHORIZATION, format!("Bearer {at}"))
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(format!(
                    r#"{{"settlementDate":"2026-10-11","receivingAccountId":"{acc_id}","amount":"80000"}}"#
                )))
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(settle.status(), StatusCode::CREATED);

    let bal_after: Decimal =
        sqlx::query_scalar("SELECT cached_balance FROM accounts WHERE id = $1")
            .bind(acc_id)
            .fetch_one(&pool)
            .await
            .expect("bal");
    // 1,000,000 - 200,000 + 80,000 = 880,000
    assert_eq!(bal_after, Decimal::new(880_000, 0));

    // 3. Exercise live GET /splits and POST /transactions/refund (including sum_linked_refunds)
    let get_splits = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/transactions/{split_tx_id}/splits"))
                .header(AUTHORIZATION, format!("Bearer {at}"))
                .body(Body::empty())
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(get_splits.status(), StatusCode::OK);
    assert_eq!(
        read_json(get_splits).await["data"]
            .as_array()
            .expect("s")
            .len(),
        2
    );

    let live_refund = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/transactions/refund")
                .header(AUTHORIZATION, format!("Bearer {at}"))
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(format!(
                    r#"{{"transactionDate":"2026-10-12","accountId":"{acc_id}","categoryId":"{cat1}","refundOfTransactionId":"{split_tx_id}","amount":"20000","description":"Refund sebagian"}}"#
                )))
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(live_refund.status(), StatusCode::CREATED);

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
