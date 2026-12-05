//! Comprehensive verification suite for FIN-203 Core Ledger:
//! - Deadlock-free ascending UUID `SELECT ... FOR UPDATE` lock ordering proof
//! - Exact Decimal balance calculator for INCOME, EXPENSE, TRANSFER + fee, BALANCE_ADJUSTMENT, PENDING/VOIDED
//! - Full lifecycle (create -> edit account/amount/tx_type EXPENSE->TRANSFER -> delete) proving
//!   `cached_balance == opening_balance + SUM(active COMPLETED history)` at every single step
//! - Idempotency-Key safe replay & payload-mismatch 409 rejection
//! - Live PostgreSQL FIN-203 E2E + concurrent bidirectional transfer deadlock stress test (in CI)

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
        transaction::{
            AdjustmentDirection, Transaction, TransactionSource, TransactionSplit,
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
        usecase::{
            balance_calculator::{
                compute_signed_effects, plan_create, plan_delete, plan_update, BalanceSpec,
            },
            TransactionUsecase,
        },
    },
    pkg::{
        cache::HybridCache,
        constants::{HEADER_IDEMPOTENCY_KEY, HEADER_WORKSPACE_ID},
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
use time::{macros::date, OffsetDateTime};
use tower::ServiceExt;
use uuid::Uuid;

#[derive(Default)]
struct MockLedgerState {
    memberships: HashMap<(Uuid, Uuid), ResolvedWorkspaceMembership>,
    accounts: HashMap<Uuid, (Uuid, Decimal, Decimal)>, // account_id -> (workspace_id, opening_balance, cached_balance)
    categories: HashMap<Uuid, (Uuid, CategoryKind)>,
    transactions: HashMap<Uuid, Transaction>,
    idempotency: HashMap<(Uuid, String), (String, Transaction)>,
    last_lock_order: Vec<Uuid>,
}

#[derive(Clone, Default)]
struct MockLedgerStore {
    inner: Arc<Mutex<MockLedgerState>>,
}

impl MockLedgerStore {
    fn grant(&self, user_id: Uuid, workspace_id: Uuid, role: WorkspaceRole) -> String {
        self.inner.lock().expect("lock").memberships.insert(
            (user_id, workspace_id),
            ResolvedWorkspaceMembership {
                workspace_id,
                role,
                base_currency: "IDR".to_string(),
            },
        );
        let secret = SecretString::from("fin203-jwt-secret-at-least-32-characters-long!");
        issue_access_token(user_id, Uuid::now_v7(), "ledger@velo.id", &secret, 900).expect("jwt")
    }

    fn seed_account(&self, workspace_id: Uuid, opening: Decimal) -> Uuid {
        let id = Uuid::now_v7();
        self.inner
            .lock()
            .expect("lock")
            .accounts
            .insert(id, (workspace_id, opening, opening));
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

    fn cached_balance(&self, account_id: Uuid) -> Decimal {
        self.inner
            .lock()
            .expect("lock")
            .accounts
            .get(&account_id)
            .expect("account")
            .2
    }

    /// Independent invariant verifier: recomputes `opening_balance + SUM(active COMPLETED history)`
    /// across EVERY account in the workspace and asserts exact equality with `cached_balance`.
    fn assert_all_balances_consistent_with_ledger(&self, workspace_id: Uuid) {
        let st = self.inner.lock().expect("lock");
        let mut expected: BTreeMap<Uuid, Decimal> = BTreeMap::new();
        for (&acc_id, &(ws_id, opening, _)) in &st.accounts {
            if ws_id == workspace_id {
                expected.insert(acc_id, opening);
            }
        }
        for tx in st.transactions.values() {
            if tx.workspace_id == workspace_id && tx.deleted_at.is_none() {
                let spec = BalanceSpec::from(tx);
                for (acc_id, delta) in compute_signed_effects(&spec) {
                    *expected.entry(acc_id).or_insert(Decimal::ZERO) += delta;
                }
            }
        }
        for (acc_id, exp_bal) in expected {
            let actual = st.accounts.get(&acc_id).expect("acc").2;
            assert_eq!(
                actual, exp_bal,
                "Balance drift on account {acc_id}: cached={actual}, recomputed={exp_bal}"
            );
        }
    }
}

impl WorkspaceMembershipResolver for MockLedgerStore {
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

fn verify_and_apply_plan(
    st: &mut MockLedgerState,
    workspace_id: Uuid,
    plan: &BalanceMutationPlan,
) -> AppResult<()> {
    // Assert deadlock-free strictly ascending UUID lock order
    assert!(
        plan.lock_account_ids_sorted.windows(2).all(|w| w[0] < w[1]),
        "lock_account_ids_sorted MUST be strictly ascending & deduplicated"
    );
    st.last_lock_order = plan.lock_account_ids_sorted.clone();

    for &acc_id in &plan.lock_account_ids_sorted {
        let Some(&(ws, _, _)) = st.accounts.get(&acc_id) else {
            return Err(AppError::not_found(
                ErrorReason::NotFound,
                "Rekening tidak ditemukan",
            ));
        };
        if ws != workspace_id {
            return Err(AppError::not_found(
                ErrorReason::NotFound,
                "Rekening tidak ditemukan pada workspace ini",
            ));
        }
    }

    for delta in &plan.deltas {
        if let Some((_, _, cached)) = st.accounts.get_mut(&delta.account_id) {
            *cached += delta.delta;
        }
    }
    Ok(())
}

impl TransactionStore for MockLedgerStore {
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
        idempotency: Option<IdempotencySpec>,
    ) -> AppResult<Transaction> {
        let mut st = self.inner.lock().expect("lock");
        if let Some(ref idem) = idempotency {
            if let Some((stored_hash, stored_tx)) =
                st.idempotency.get(&(idem.user_id, idem.key.clone()))
            {
                if *stored_hash != idem.request_hash {
                    return Err(AppError::conflict(
                        ErrorReason::DuplicateIdempotencyRequest,
                        "Idempotency-Key sudah digunakan untuk payload berbeda",
                    ));
                }
                return Ok(stored_tx.clone());
            }
        }

        verify_and_apply_plan(&mut st, record.workspace_id, &plan)?;
        let now = OffsetDateTime::now_utc();
        let d = record.data;
        let tx = Transaction {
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
        };
        st.transactions.insert(tx.id, tx.clone());
        if let Some(idem) = idempotency {
            st.idempotency
                .insert((idem.user_id, idem.key), (idem.request_hash, tx.clone()));
        }
        Ok(tx)
    }

    async fn update_transaction_atomic(
        &self,
        workspace_id: Uuid,
        transaction_id: Uuid,
        updated: TransactionMutationData,
        plan: BalanceMutationPlan,
    ) -> AppResult<Transaction> {
        let mut st = self.inner.lock().expect("lock");
        verify_and_apply_plan(&mut st, workspace_id, &plan)?;

        let tx = st
            .transactions
            .get_mut(&transaction_id)
            .filter(|t| t.workspace_id == workspace_id && t.deleted_at.is_none())
            .ok_or_else(|| {
                AppError::not_found(ErrorReason::NotFound, "Transaksi tidak ditemukan")
            })?;

        tx.tx_type = updated.tx_type;
        tx.status = updated.status;
        tx.transaction_date = updated.transaction_date;
        tx.posted_date = updated.posted_date;
        tx.account_id = updated.account_id;
        tx.destination_account_id = updated.destination_account_id;
        tx.category_id = updated.category_id;
        tx.amount = updated.amount;
        tx.adjustment_direction = updated.adjustment_direction;
        tx.fee_amount = updated.fee_amount;
        tx.fee_category_id = updated.fee_category_id;
        tx.description = updated.description;
        tx.notes = updated.notes;
        tx.payment_method = updated.payment_method;
        tx.updated_at = OffsetDateTime::now_utc();
        Ok(tx.clone())
    }

    async fn soft_delete_transaction_atomic(
        &self,
        workspace_id: Uuid,
        transaction_id: Uuid,
        plan: BalanceMutationPlan,
    ) -> AppResult<()> {
        let mut st = self.inner.lock().expect("lock");
        let is_active = st
            .transactions
            .get(&transaction_id)
            .is_some_and(|t| t.workspace_id == workspace_id && t.deleted_at.is_none());
        if !is_active {
            return Err(AppError::not_found(
                ErrorReason::NotFound,
                "Transaksi tidak ditemukan",
            ));
        }

        verify_and_apply_plan(&mut st, workspace_id, &plan)?;
        if let Some(tx) = st.transactions.get_mut(&transaction_id) {
            tx.deleted_at = Some(OffsetDateTime::now_utc());
        }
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
        Err(AppError::internal("not used in FIN-203 suite"))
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
        Err(AppError::internal("not used in FIN-203 suite"))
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

fn build_mock_ledger_router() -> (Router, MockLedgerStore) {
    let store = MockLedgerStore::default();
    let cache = HybridCache::l1_only();
    let secret = SecretString::from("fin203-jwt-secret-at-least-32-characters-long!");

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

#[test]
fn balance_calculator_guarantees_sorted_lock_order_and_exact_transfer_fee_math() {
    let id_low = Uuid::from_u128(1);
    let id_high = Uuid::from_u128(2);

    // Bidirectional transfers (low -> high and high -> low) produce IDENTICAL ascending lock order!
    let t_ab = BalanceSpec {
        tx_type: TransactionType::Transfer,
        status: TransactionStatus::Completed,
        account_id: id_low,
        destination_account_id: Some(id_high),
        amount: Decimal::new(20_000, 0),
        fee_amount: Decimal::new(1_000, 0),
        adjustment_direction: None,
    };
    let t_ba = BalanceSpec {
        account_id: id_high,
        destination_account_id: Some(id_low),
        ..t_ab
    };

    let plan_ab = plan_create(&t_ab);
    let plan_ba = plan_create(&t_ba);
    assert_eq!(plan_ab.lock_account_ids_sorted, vec![id_low, id_high]);
    assert_eq!(plan_ba.lock_account_ids_sorted, vec![id_low, id_high]);

    // Transfer Rp 20,000 + fee Rp 1,000 => src -= 21,000, dst += 20,000
    assert_eq!(plan_ab.deltas[0].account_id, id_low);
    assert_eq!(plan_ab.deltas[0].delta, Decimal::new(-21_000, 0));
    assert_eq!(plan_ab.deltas[1].account_id, id_high);
    assert_eq!(plan_ab.deltas[1].delta, Decimal::new(20_000, 0));

    // Pending transaction produces zero deltas; transitioning PENDING -> COMPLETED applies effect
    let pending_exp = BalanceSpec {
        tx_type: TransactionType::Expense,
        status: TransactionStatus::Pending,
        account_id: id_low,
        destination_account_id: None,
        amount: Decimal::new(50_000, 0),
        fee_amount: Decimal::ZERO,
        adjustment_direction: None,
    };
    assert!(plan_create(&pending_exp).deltas.is_empty());

    let completed_exp = BalanceSpec {
        status: TransactionStatus::Completed,
        ..pending_exp
    };
    let transition = plan_update(&pending_exp, &completed_exp);
    assert_eq!(transition.deltas[0].delta, Decimal::new(-50_000, 0));

    // Soft-delete reverses exact effect
    let del_plan = plan_delete(&t_ab);
    assert_eq!(del_plan.deltas[0].delta, Decimal::new(21_000, 0));
    assert_eq!(del_plan.deltas[1].delta, Decimal::new(-20_000, 0));

    // Balance adjustment INFLOW adds exact amount
    let adj_inflow = BalanceSpec {
        tx_type: TransactionType::BalanceAdjustment,
        status: TransactionStatus::Completed,
        account_id: id_low,
        destination_account_id: None,
        amount: Decimal::new(12_500, 0),
        fee_amount: Decimal::ZERO,
        adjustment_direction: Some(AdjustmentDirection::Inflow),
    };
    assert_eq!(
        plan_create(&adj_inflow).deltas[0].delta,
        Decimal::new(12_500, 0)
    );

    // Exercise domain enum parsing & as_str helpers
    assert_eq!(
        TransactionType::parse("INCOME"),
        Some(TransactionType::Income)
    );
    assert_eq!(
        TransactionType::parse("EXPENSE"),
        Some(TransactionType::Expense)
    );
    assert_eq!(
        TransactionType::parse("TRANSFER"),
        Some(TransactionType::Transfer)
    );
    assert_eq!(
        TransactionType::parse("REFUND"),
        Some(TransactionType::Refund)
    );
    assert_eq!(
        TransactionType::parse("BALANCE_ADJUSTMENT"),
        Some(TransactionType::BalanceAdjustment)
    );
    assert_eq!(TransactionType::parse("INVALID"), None);

    assert_eq!(
        TransactionStatus::parse("COMPLETED"),
        Some(TransactionStatus::Completed)
    );
    assert_eq!(
        TransactionStatus::parse("PENDING"),
        Some(TransactionStatus::Pending)
    );
    assert_eq!(
        TransactionStatus::parse("VOIDED"),
        Some(TransactionStatus::Voided)
    );
    assert_eq!(TransactionStatus::parse("NOPE"), None);

    assert_eq!(
        AdjustmentDirection::parse("INFLOW"),
        Some(AdjustmentDirection::Inflow)
    );
    assert_eq!(
        AdjustmentDirection::parse("OUTFLOW"),
        Some(AdjustmentDirection::Outflow)
    );
    assert_eq!(AdjustmentDirection::parse("BAD"), None);

    assert_eq!(
        TransactionSource::parse("MANUAL"),
        Some(TransactionSource::Manual)
    );
    assert_eq!(
        TransactionSource::parse("STATEMENT_IMPORT"),
        Some(TransactionSource::StatementImport)
    );
    assert_eq!(
        TransactionSource::parse("RECURRING_BILL"),
        Some(TransactionSource::RecurringBill)
    );
    assert_eq!(
        TransactionSource::parse("INVESTMENT"),
        Some(TransactionSource::Investment)
    );
    assert_eq!(TransactionSource::parse("UNKNOWN"), None);
    assert_eq!(
        TransactionSource::StatementImport.as_str(),
        "STATEMENT_IMPORT"
    );
    assert_eq!(TransactionSource::RecurringBill.as_str(), "RECURRING_BILL");
    assert_eq!(TransactionSource::Investment.as_str(), "INVESTMENT");

    // Exercise domain enum parsing & as_str helpers
    assert_eq!(
        TransactionType::parse("INCOME"),
        Some(TransactionType::Income)
    );
    assert_eq!(
        TransactionType::parse("EXPENSE"),
        Some(TransactionType::Expense)
    );
    assert_eq!(
        TransactionType::parse("TRANSFER"),
        Some(TransactionType::Transfer)
    );
    assert_eq!(
        TransactionType::parse("REFUND"),
        Some(TransactionType::Refund)
    );
    assert_eq!(
        TransactionType::parse("BALANCE_ADJUSTMENT"),
        Some(TransactionType::BalanceAdjustment)
    );
    assert_eq!(TransactionType::parse("INVALID"), None);

    assert_eq!(
        TransactionStatus::parse("COMPLETED"),
        Some(TransactionStatus::Completed)
    );
    assert_eq!(
        TransactionStatus::parse("PENDING"),
        Some(TransactionStatus::Pending)
    );
    assert_eq!(
        TransactionStatus::parse("VOIDED"),
        Some(TransactionStatus::Voided)
    );
    assert_eq!(TransactionStatus::parse("NOPE"), None);

    assert_eq!(
        AdjustmentDirection::parse("INFLOW"),
        Some(AdjustmentDirection::Inflow)
    );
    assert_eq!(
        AdjustmentDirection::parse("OUTFLOW"),
        Some(AdjustmentDirection::Outflow)
    );
    assert_eq!(AdjustmentDirection::parse("BAD"), None);

    assert_eq!(
        TransactionSource::parse("MANUAL"),
        Some(TransactionSource::Manual)
    );
    assert_eq!(
        TransactionSource::parse("STATEMENT_IMPORT"),
        Some(TransactionSource::StatementImport)
    );
    assert_eq!(
        TransactionSource::parse("RECURRING_BILL"),
        Some(TransactionSource::RecurringBill)
    );
    assert_eq!(
        TransactionSource::parse("INVESTMENT"),
        Some(TransactionSource::Investment)
    );
    assert_eq!(TransactionSource::parse("UNKNOWN"), None);
    assert_eq!(
        TransactionSource::StatementImport.as_str(),
        "STATEMENT_IMPORT"
    );
    assert_eq!(TransactionSource::RecurringBill.as_str(), "RECURRING_BILL");
    assert_eq!(TransactionSource::Investment.as_str(), "INVESTMENT");
}

#[tokio::test]
async fn ledger_full_lifecycle_type_conversion_idempotency_and_balance_consistency() {
    let (app, store) = build_mock_ledger_router();
    let owner_id = Uuid::now_v7();
    let viewer_id = Uuid::now_v7();
    let ws_id = Uuid::now_v7();

    let owner_jwt = store.grant(owner_id, ws_id, WorkspaceRole::Owner);
    let viewer_jwt = store.grant(viewer_id, ws_id, WorkspaceRole::Viewer);

    let seabank = store.seed_account(ws_id, Decimal::new(1_000_000, 0));
    let bca = store.seed_account(ws_id, Decimal::new(500_000, 0));
    let cash = store.seed_account(ws_id, Decimal::new(100_000, 0));

    let inc_cat = store.seed_category(ws_id, CategoryKind::Income);
    let exp_cat = store.seed_category(ws_id, CategoryKind::Expense);

    // 1. Validation rejections: self-transfer, zero amount, missing destination, wrong category kind, VIEWER 403
    let self_tx = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/transactions")
                .header(AUTHORIZATION, format!("Bearer {owner_jwt}"))
                .header(HEADER_WORKSPACE_ID, ws_id.to_string())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(format!(
                    r#"{{"txType":"TRANSFER","transactionDate":"2026-10-15","accountId":"{seabank}","destinationAccountId":"{seabank}","amount":"50000","description":"Self"}}"#
                )))
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(self_tx.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        read_json(self_tx).await["status"],
        "INVALID_SELF_TRANSFER_SAME_ACCOUNT"
    );

    let zero_amt = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/transactions")
                .header(AUTHORIZATION, format!("Bearer {owner_jwt}"))
                .header(HEADER_WORKSPACE_ID, ws_id.to_string())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(format!(
                    r#"{{"txType":"EXPENSE","transactionDate":"2026-10-15","accountId":"{seabank}","amount":"0","description":"Zero"}}"#
                )))
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(zero_amt.status(), StatusCode::BAD_REQUEST);

    for bad_body in [
        format!(
            r#"{{"txType":"TRANSFER","transactionDate":"2026-10-15","accountId":"{seabank}","amount":"5000","description":"No dst"}}"#
        ),
        format!(
            r#"{{"txType":"TRANSFER","transactionDate":"2026-10-15","accountId":"{seabank}","destinationAccountId":"{bca}","amount":"5000","feeAmount":"-10","description":"Neg fee"}}"#
        ),
        format!(
            r#"{{"txType":"TRANSFER","transactionDate":"2026-10-15","accountId":"{seabank}","destinationAccountId":"{bca}","amount":"5000","adjustmentDirection":"INFLOW","description":"Bad adj"}}"#
        ),
        format!(
            r#"{{"txType":"TRANSFER","transactionDate":"2026-10-15","accountId":"{seabank}","destinationAccountId":"{bca}","amount":"5000","feeAmount":"1000","feeCategoryId":"{inc_cat}","description":"Wrong fee cat"}}"#
        ),
        format!(
            r#"{{"txType":"EXPENSE","transactionDate":"2026-10-15","accountId":"{seabank}","destinationAccountId":"{bca}","amount":"5000","description":"Unexpected dst"}}"#
        ),
        format!(
            r#"{{"txType":"EXPENSE","transactionDate":"2026-10-15","accountId":"{seabank}","amount":"5000","feeAmount":"500","description":"Unexpected fee"}}"#
        ),
        format!(
            r#"{{"txType":"EXPENSE","transactionDate":"2026-10-15","accountId":"{seabank}","categoryId":"{inc_cat}","amount":"5000","description":"Kind mismatch"}}"#
        ),
        format!(
            r#"{{"txType":"BALANCE_ADJUSTMENT","transactionDate":"2026-10-15","accountId":"{seabank}","amount":"5000","description":"Missing adj dir"}}"#
        ),
    ] {
        let r = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/v1/transactions")
                    .header(AUTHORIZATION, format!("Bearer {owner_jwt}"))
                    .header(HEADER_WORKSPACE_ID, ws_id.to_string())
                    .header(CONTENT_TYPE, "application/json")
                    .body(Body::from(bad_body))
                    .expect("r"),
            )
            .await
            .expect("resp");
        assert_eq!(r.status(), StatusCode::BAD_REQUEST);
    }

    let viewer_denied = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/transactions")
                .header(AUTHORIZATION, format!("Bearer {viewer_jwt}"))
                .header(HEADER_WORKSPACE_ID, ws_id.to_string())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(format!(
                    r#"{{"txType":"EXPENSE","transactionDate":"2026-10-15","accountId":"{seabank}","amount":"10000","description":"No"}}"#
                )))
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(viewer_denied.status(), StatusCode::FORBIDDEN);

    // 2. INCOME +5,000,000 to SeaBank with Idempotency-Key -> replay returns same ID & does NOT double-credit!
    let income_payload = format!(
        r#"{{"txType":"INCOME","transactionDate":"2026-10-01","accountId":"{seabank}","categoryId":"{inc_cat}","amount":"5000000","description":"Gaji Oktober"}}"#
    );
    let inc_1 = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/transactions")
                .header(AUTHORIZATION, format!("Bearer {owner_jwt}"))
                .header(HEADER_WORKSPACE_ID, ws_id.to_string())
                .header(HEADER_IDEMPOTENCY_KEY, "idem-gaji-okt")
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(income_payload.clone()))
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(inc_1.status(), StatusCode::CREATED);
    let inc_id = read_json(inc_1).await["data"]["id"]
        .as_str()
        .expect("id")
        .to_string();

    let inc_replay = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/transactions")
                .header(AUTHORIZATION, format!("Bearer {owner_jwt}"))
                .header(HEADER_WORKSPACE_ID, ws_id.to_string())
                .header(HEADER_IDEMPOTENCY_KEY, "idem-gaji-okt")
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(income_payload))
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(inc_replay.status(), StatusCode::CREATED);
    assert_eq!(read_json(inc_replay).await["data"]["id"], inc_id);
    assert_eq!(store.cached_balance(seabank), Decimal::new(6_000_000, 0));
    store.assert_all_balances_consistent_with_ledger(ws_id);

    // Same Idempotency-Key with different payload -> 409 DUPLICATE_IDEMPOTENCY_REQUEST
    let idem_conflict = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/transactions")
                .header(AUTHORIZATION, format!("Bearer {owner_jwt}"))
                .header(HEADER_WORKSPACE_ID, ws_id.to_string())
                .header(HEADER_IDEMPOTENCY_KEY, "idem-gaji-okt")
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(format!(
                    r#"{{"txType":"INCOME","transactionDate":"2026-10-01","accountId":"{seabank}","categoryId":"{inc_cat}","amount":"9999999","description":"Tampered"}}"#
                )))
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(idem_conflict.status(), StatusCode::CONFLICT);
    assert_eq!(
        read_json(idem_conflict).await["status"],
        "DUPLICATE_IDEMPOTENCY_REQUEST"
    );

    // 3. TRANSFER Rp 20,000 + fee Rp 1,000 from SeaBank -> BCA
    let tf_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/transactions")
                .header(AUTHORIZATION, format!("Bearer {owner_jwt}"))
                .header(HEADER_WORKSPACE_ID, ws_id.to_string())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(format!(
                    r#"{{"txType":"TRANSFER","transactionDate":"2026-10-02","accountId":"{seabank}","destinationAccountId":"{bca}","amount":"20000","feeAmount":"1000","feeCategoryId":"{exp_cat}","description":"Transfer BCA"}}"#
                )))
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(tf_resp.status(), StatusCode::CREATED);
    assert_eq!(store.cached_balance(seabank), Decimal::new(5_979_000, 0));
    assert_eq!(store.cached_balance(bca), Decimal::new(520_000, 0));
    store.assert_all_balances_consistent_with_ledger(ws_id);

    // 4. Create EXPENSE 150,000 on SeaBank, then EDIT it into a TRANSFER 200,000 + fee 2,500 (BCA -> Cash)!
    let exp_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/transactions")
                .header(AUTHORIZATION, format!("Bearer {owner_jwt}"))
                .header(HEADER_WORKSPACE_ID, ws_id.to_string())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(format!(
                    r#"{{"txType":"EXPENSE","transactionDate":"2026-10-03","accountId":"{seabank}","categoryId":"{exp_cat}","amount":"150000","description":"Salah catat"}}"#
                )))
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(exp_resp.status(), StatusCode::CREATED);
    let mutating_tx_id = read_json(exp_resp).await["data"]["id"]
        .as_str()
        .expect("id")
        .to_string();
    assert_eq!(store.cached_balance(seabank), Decimal::new(5_829_000, 0));
    store.assert_all_balances_consistent_with_ledger(ws_id);

    let convert_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PATCH")
                .uri(format!("/api/v1/transactions/{mutating_tx_id}"))
                .header(AUTHORIZATION, format!("Bearer {owner_jwt}"))
                .header(HEADER_WORKSPACE_ID, ws_id.to_string())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(format!(
                    r#"{{"txType":"TRANSFER","accountId":"{bca}","destinationAccountId":"{cash}","amount":"200000","feeAmount":"2500","feeCategoryId":"{exp_cat}","description":"Tarik tunai ATM"}}"#
                )))
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(convert_resp.status(), StatusCode::OK);
    // SeaBank refunded +150k -> 5,979,000; BCA -202,500 -> 317,500; Cash +200,000 -> 300,000
    assert_eq!(store.cached_balance(seabank), Decimal::new(5_979_000, 0));
    assert_eq!(store.cached_balance(bca), Decimal::new(317_500, 0));
    assert_eq!(store.cached_balance(cash), Decimal::new(300_000, 0));
    store.assert_all_balances_consistent_with_ledger(ws_id);

    // 5. BALANCE_ADJUSTMENT (OUTFLOW 5,000) on Cash, then DELETE both converted transfer & adjustment
    let adj_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/transactions")
                .header(AUTHORIZATION, format!("Bearer {owner_jwt}"))
                .header(HEADER_WORKSPACE_ID, ws_id.to_string())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(format!(
                    r#"{{"txType":"BALANCE_ADJUSTMENT","adjustmentDirection":"OUTFLOW","transactionDate":"2026-10-04","accountId":"{cash}","amount":"5000","description":"Koreksi kas"}}"#
                )))
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(adj_resp.status(), StatusCode::CREATED);
    assert_eq!(store.cached_balance(cash), Decimal::new(295_000, 0));
    store.assert_all_balances_consistent_with_ledger(ws_id);

    let del_converted = app
        .clone()
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri(format!("/api/v1/transactions/{mutating_tx_id}"))
                .header(AUTHORIZATION, format!("Bearer {owner_jwt}"))
                .header(HEADER_WORKSPACE_ID, ws_id.to_string())
                .body(Body::empty())
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(del_converted.status(), StatusCode::OK);
    assert_eq!(store.cached_balance(bca), Decimal::new(520_000, 0));
    assert_eq!(store.cached_balance(cash), Decimal::new(95_000, 0));
    store.assert_all_balances_consistent_with_ledger(ws_id);
}

#[tokio::test]
async fn live_postgres_fin_203_concurrent_bidirectional_transfers_no_deadlock_and_consistency() {
    let Ok(db_url) = std::env::var("TEST_DATABASE_URL") else {
        if std::env::var("CI").is_ok() {
            panic!("TEST_DATABASE_URL must be configured in CI environment");
        }
        eprintln!("SKIPPING live PostgreSQL FIN-203 E2E test (set TEST_DATABASE_URL to run)");
        return;
    };

    let db_secret = SecretString::from(db_url);
    run_migrations(&db_secret).await.expect("migrations");

    let cfg = AppConfig {
        app_name: "velo-fin203-e2e".to_string(),
        app_env: AppEnv::Development,
        http_host: "127.0.0.1".to_string(),
        http_port: 8080,
        cors_allowed_origins: vec!["http://localhost:3000".to_string()],
        rate_limit_per_minute: NonZeroU32::new(500).expect("500"),
        jwt_access_secret: SecretString::from("fin203-live-jwt-secret-at-least-32-chars!!"),
        database: DatabaseConfig {
            url: db_secret,
            direct_url: None,
            max_connections: 10,
            acquire_timeout_secs: 5,
            auto_migrate: false,
        },
        redis: RedisConfig { url: None },
        mailer: MailerConfig::console_default(),
        google_oauth: GoogleOAuthConfig::default(),
    };

    let infra = AppInfra::connect(&cfg).await.expect("connect");
    let pool = infra.db_pool.clone();
    let app = build_app_router_with_infra(&cfg, infra);

    let email = format!("fin203-{}@velo.test", Uuid::now_v7());
    let reg = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/auth/register")
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(format!(
                    r#"{{"email":"{email}","fullName":"FIN203 User","password":"StrongPassword123","clientPlatform":"ANDROID"}}"#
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

    // Create 2 accounts: SeaBank (1,000,000) & BCA (1,000,000)
    let acc_a_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/accounts")
                .header(AUTHORIZATION, format!("Bearer {at}"))
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"institutionCode":"SEABANK","name":"SeaBank Lock","accountType":"BANK","openingBalance":"1000000","openingBalanceDate":"2026-10-01"}"#,
                ))
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(acc_a_resp.status(), StatusCode::CREATED);
    let acc_a: Uuid = read_json(acc_a_resp).await["data"]["id"]
        .as_str()
        .expect("id")
        .parse()
        .expect("uuid");

    let acc_b_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/accounts")
                .header(AUTHORIZATION, format!("Bearer {at}"))
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"institutionCode":"BCA","name":"BCA Lock","accountType":"BANK","openingBalance":"1000000","openingBalanceDate":"2026-10-01"}"#,
                ))
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(acc_b_resp.status(), StatusCode::CREATED);
    let acc_b: Uuid = read_json(acc_b_resp).await["data"]["id"]
        .as_str()
        .expect("id")
        .parse()
        .expect("uuid");

    // Fire 10 concurrent bidirectional transfers (5x A->B 10,000 + fee 1,000; 5x B->A 10,000 + fee 1,000)
    // Sorted `ORDER BY id ASC FOR UPDATE` must complete with ZERO PostgreSQL deadlocks!
    let mut handles = Vec::new();
    for i in 0..10 {
        let app_clone = app.clone();
        let token = at.clone();
        let (src, dst) = if i % 2 == 0 {
            (acc_a, acc_b)
        } else {
            (acc_b, acc_a)
        };
        handles.push(tokio::spawn(async move {
            let resp = app_clone
                .oneshot(
                    Request::builder()
                        .method("POST")
                        .uri("/api/v1/transactions")
                        .header(AUTHORIZATION, format!("Bearer {token}"))
                        .header(CONTENT_TYPE, "application/json")
                        .body(Body::from(format!(
                            r#"{{"txType":"TRANSFER","transactionDate":"2026-10-10","accountId":"{src}","destinationAccountId":"{dst}","amount":"10000","feeAmount":"1000","description":"Concurrent {i}"}}"#
                        )))
                        .expect("r"),
                )
                .await
                .expect("resp");
            assert_eq!(resp.status(), StatusCode::CREATED);
        }));
    }
    for h in handles {
        h.await.expect("concurrent transfer task");
    }

    // Both accounts started at 1,000,000, sent 5x(10k+1k) = -55k, received 5x10k = +50k -> both MUST equal 995,000!
    let bal_a: Decimal = sqlx::query_scalar("SELECT cached_balance FROM accounts WHERE id = $1")
        .bind(acc_a)
        .fetch_one(&pool)
        .await
        .expect("bal a");
    let bal_b: Decimal = sqlx::query_scalar("SELECT cached_balance FROM accounts WHERE id = $1")
        .bind(acc_b)
        .fetch_one(&pool)
        .await
        .expect("bal b");
    assert_eq!(bal_a, Decimal::new(995_000, 0));
    assert_eq!(bal_b, Decimal::new(995_000, 0));

    // Verify Idempotency-Key replay in live PostgreSQL does NOT double-debit
    let live_idem_key = format!("live-idem-{}", Uuid::now_v7());
    let idem_body = format!(
        r#"{{"txType":"EXPENSE","transactionDate":"2026-10-12","accountId":"{acc_a}","amount":"5000","description":"Kopi"}}"#
    );
    let r1 = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/transactions")
                .header(AUTHORIZATION, format!("Bearer {at}"))
                .header(HEADER_IDEMPOTENCY_KEY, &live_idem_key)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(idem_body.clone()))
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(r1.status(), StatusCode::CREATED);
    let tx_id = read_json(r1).await["data"]["id"]
        .as_str()
        .expect("id")
        .to_string();

    let r2 = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/transactions")
                .header(AUTHORIZATION, format!("Bearer {at}"))
                .header(HEADER_IDEMPOTENCY_KEY, &live_idem_key)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(idem_body))
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(r2.status(), StatusCode::CREATED);
    assert_eq!(read_json(r2).await["data"]["id"], tx_id);
    let bal_a_mid: Decimal =
        sqlx::query_scalar("SELECT cached_balance FROM accounts WHERE id = $1")
            .bind(acc_a)
            .fetch_one(&pool)
            .await
            .expect("bal a mid");
    assert_eq!(bal_a_mid, Decimal::new(990_000, 0));

    // Verify GET & PATCH transaction in live PostgreSQL before soft-delete
    let get_tx = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/transactions/{tx_id}"))
                .header(AUTHORIZATION, format!("Bearer {at}"))
                .body(Body::empty())
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(get_tx.status(), StatusCode::OK);

    let patch_tx = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PATCH")
                .uri(format!("/api/v1/transactions/{tx_id}"))
                .header(AUTHORIZATION, format!("Bearer {at}"))
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"amount":"15000","description":"Kopi + Roti"}"#,
                ))
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(patch_tx.status(), StatusCode::OK);
    let bal_a_patched: Decimal =
        sqlx::query_scalar("SELECT cached_balance FROM accounts WHERE id = $1")
            .bind(acc_a)
            .fetch_one(&pool)
            .await
            .expect("bal a patched");
    assert_eq!(bal_a_patched, Decimal::new(980_000, 0));

    // Verify GET & PATCH transaction in live PostgreSQL before soft-delete
    let get_tx = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/transactions/{tx_id}"))
                .header(AUTHORIZATION, format!("Bearer {at}"))
                .body(Body::empty())
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(get_tx.status(), StatusCode::OK);

    let patch_tx = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PATCH")
                .uri(format!("/api/v1/transactions/{tx_id}"))
                .header(AUTHORIZATION, format!("Bearer {at}"))
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"amount":"15000","description":"Kopi + Roti"}"#,
                ))
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(patch_tx.status(), StatusCode::OK);
    let bal_a_patched: Decimal =
        sqlx::query_scalar("SELECT cached_balance FROM accounts WHERE id = $1")
            .bind(acc_a)
            .fetch_one(&pool)
            .await
            .expect("bal a patched");
    assert_eq!(bal_a_patched, Decimal::new(980_000, 0));

    // Soft-delete restores bal_a back to 995,000
    let del = app
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri(format!("/api/v1/transactions/{tx_id}"))
                .header(AUTHORIZATION, format!("Bearer {at}"))
                .body(Body::empty())
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(del.status(), StatusCode::OK);
    let bal_a_after: Decimal =
        sqlx::query_scalar("SELECT cached_balance FROM accounts WHERE id = $1")
            .bind(acc_a)
            .fetch_one(&pool)
            .await
            .expect("bal a after");
    assert_eq!(bal_a_after, Decimal::new(995_000, 0));

    let _ = date!(2026 - 10 - 12);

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
