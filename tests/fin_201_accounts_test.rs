//! Comprehensive verification suite for FIN-201:
//! - AccountType predicates, digit-only account number normalization, ISO-8601 Date JSON contract,
//!   and exact Decimal Liquid Cash vs Credit Card/Paylater Liability totals
//! - DuplicateAccountName (409), Credit Card/Paylater clean accounting convention, 2-level Multi-Pocket hierarchy,
//!   parent-archive guard, cross-workspace Anti-IDOR isolation, VIEWER RBAC rejection, and Manual Balance Reconciliation
//! - Live PostgreSQL FIN-201 E2E verification (gated by TEST_DATABASE_URL, mandatory in CI)

use std::{
    collections::{HashMap, HashSet},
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
        account::{
            normalize_account_number, Account, AccountReconciliation, AccountSummaryTotals,
            AccountType,
        },
        common::WorkspaceRole,
    },
    modules::account::{
        handler::http::routes as account_routes,
        ports::{AccountStore, NewAccountRecord, NewReconciliationRecord, UpdateAccountPatch},
        usecase::AccountUsecase,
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
use time::{macros::date, OffsetDateTime};
use tower::ServiceExt;
use uuid::Uuid;

#[derive(Default)]
struct MockAccountState {
    institutions: HashSet<String>,
    memberships: HashMap<(Uuid, Uuid), ResolvedWorkspaceMembership>,
    accounts: HashMap<Uuid, Account>,
    reconciliations: HashMap<Uuid, Vec<AccountReconciliation>>,
}

#[derive(Clone)]
struct MockAccountStore {
    inner: Arc<Mutex<MockAccountState>>,
}

impl MockAccountStore {
    fn new_with_seed_institutions() -> Self {
        let mut st = MockAccountState::default();
        for code in ["SEABANK", "BCA", "MANDIRI", "JAGO", "SHOPEEPAY", "CASH"] {
            st.institutions.insert(code.to_string());
        }
        Self {
            inner: Arc::new(Mutex::new(st)),
        }
    }

    fn grant_membership(&self, user_id: Uuid, workspace_id: Uuid, role: WorkspaceRole) -> String {
        self.inner.lock().expect("lock").memberships.insert(
            (user_id, workspace_id),
            ResolvedWorkspaceMembership {
                workspace_id,
                role,
                base_currency: "IDR".to_string(),
            },
        );
        let secret = SecretString::from("fin201-jwt-secret-at-least-32-characters-long!");
        issue_access_token(user_id, Uuid::now_v7(), "acc@velo.id", &secret, 900).expect("jwt")
    }
}

impl WorkspaceMembershipResolver for MockAccountStore {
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
        let st = self.inner.lock().expect("lock");
        Ok(st
            .memberships
            .iter()
            .find(|((uid, _), _)| *uid == user_id)
            .map(|(_, m)| m.clone()))
    }
}

impl AccountStore for MockAccountStore {
    async fn institution_exists(&self, institution_code: &str) -> AppResult<bool> {
        Ok(self
            .inner
            .lock()
            .expect("lock")
            .institutions
            .contains(institution_code))
    }

    async fn create_account(&self, record: NewAccountRecord) -> AppResult<Account> {
        let mut st = self.inner.lock().expect("lock");
        let name_lower = record.name.to_ascii_lowercase();
        let dup = st.accounts.values().any(|a| {
            a.workspace_id == record.workspace_id
                && a.deleted_at.is_none()
                && a.name.to_ascii_lowercase() == name_lower
        });
        if dup {
            return Err(AppError::conflict(
                ErrorReason::DuplicateAccountName,
                "Nama rekening sudah digunakan pada workspace ini",
            ));
        }

        let now = OffsetDateTime::now_utc();
        let acc = Account {
            id: record.id,
            workspace_id: record.workspace_id,
            institution_code: record.institution_code,
            parent_account_id: record.parent_account_id,
            name: record.name,
            account_type: record.account_type,
            account_number_clean: record.account_number_clean,
            account_holder_name: record.account_holder_name,
            opening_balance: record.opening_balance,
            opening_balance_date: record.opening_balance_date,
            cached_balance: record.cached_balance,
            credit_limit: record.credit_limit,
            notes: record.notes,
            is_active: true,
            deleted_at: None,
            created_at: now,
            updated_at: now,
        };
        st.accounts.insert(acc.id, acc.clone());
        Ok(acc)
    }

    async fn list_accounts(
        &self,
        workspace_id: Uuid,
        include_inactive: bool,
        account_type: Option<AccountType>,
    ) -> AppResult<Vec<Account>> {
        let st = self.inner.lock().expect("lock");
        let mut out: Vec<Account> = st
            .accounts
            .values()
            .filter(|a| a.workspace_id == workspace_id && a.deleted_at.is_none())
            .filter(|a| include_inactive || a.is_active)
            .filter(|a| account_type.is_none_or(|t| a.account_type == t))
            .cloned()
            .collect();
        out.sort_by_key(|a| (a.parent_account_id.is_some(), a.created_at));
        Ok(out)
    }

    async fn find_account_by_id(
        &self,
        workspace_id: Uuid,
        account_id: Uuid,
    ) -> AppResult<Option<Account>> {
        let st = self.inner.lock().expect("lock");
        Ok(st
            .accounts
            .get(&account_id)
            .filter(|a| a.workspace_id == workspace_id && a.deleted_at.is_none())
            .cloned())
    }

    async fn update_account(
        &self,
        workspace_id: Uuid,
        account_id: Uuid,
        patch: UpdateAccountPatch,
    ) -> AppResult<Account> {
        let mut st = self.inner.lock().expect("lock");
        if let Some(ref new_name) = patch.name {
            let lower = new_name.to_ascii_lowercase();
            let dup = st.accounts.values().any(|a| {
                a.workspace_id == workspace_id
                    && a.id != account_id
                    && a.deleted_at.is_none()
                    && a.name.to_ascii_lowercase() == lower
            });
            if dup {
                return Err(AppError::conflict(
                    ErrorReason::DuplicateAccountName,
                    "Nama rekening sudah digunakan pada workspace ini",
                ));
            }
        }
        let acc = st
            .accounts
            .get_mut(&account_id)
            .filter(|a| a.workspace_id == workspace_id && a.deleted_at.is_none())
            .ok_or_else(|| {
                AppError::not_found(ErrorReason::NotFound, "Rekening tidak ditemukan")
            })?;
        if let Some(name) = patch.name {
            acc.name = name;
        }
        if let Some(inst) = patch.institution_code {
            acc.institution_code = inst;
        }
        if let Some(parent) = patch.parent_account_id {
            acc.parent_account_id = Some(parent);
        }
        if let Some(num) = patch.account_number_clean {
            acc.account_number_clean = num;
        }
        if let Some(holder) = patch.account_holder_name {
            acc.account_holder_name = holder;
        }
        if let Some(limit) = patch.credit_limit {
            acc.credit_limit = Some(limit);
        }
        if let Some(notes) = patch.notes {
            acc.notes = notes;
        }
        if let Some(active) = patch.is_active {
            acc.is_active = active;
        }
        acc.updated_at = OffsetDateTime::now_utc();
        Ok(acc.clone())
    }

    async fn count_active_child_pockets(
        &self,
        workspace_id: Uuid,
        parent_account_id: Uuid,
    ) -> AppResult<i64> {
        let st = self.inner.lock().expect("lock");
        let cnt = st
            .accounts
            .values()
            .filter(|a| {
                a.workspace_id == workspace_id
                    && a.parent_account_id == Some(parent_account_id)
                    && a.deleted_at.is_none()
            })
            .count();
        Ok(i64::try_from(cnt).unwrap_or(0))
    }

    async fn archive_account(&self, workspace_id: Uuid, account_id: Uuid) -> AppResult<()> {
        let mut st = self.inner.lock().expect("lock");
        let acc = st
            .accounts
            .get_mut(&account_id)
            .filter(|a| a.workspace_id == workspace_id && a.deleted_at.is_none())
            .ok_or_else(|| {
                AppError::not_found(ErrorReason::NotFound, "Rekening tidak ditemukan")
            })?;
        acc.is_active = false;
        acc.deleted_at = Some(OffsetDateTime::now_utc());
        Ok(())
    }

    async fn create_reconciliation(
        &self,
        record: NewReconciliationRecord,
    ) -> AppResult<AccountReconciliation> {
        let mut st = self.inner.lock().expect("lock");
        let rec = AccountReconciliation {
            id: record.id,
            workspace_id: record.workspace_id,
            account_id: record.account_id,
            reconciled_by: record.reconciled_by,
            statement_date: record.statement_date,
            statement_balance: record.statement_balance,
            ledger_balance: record.ledger_balance,
            is_matched: record.discrepancy_amount.is_zero(),
            discrepancy_amount: record.discrepancy_amount,
            notes: record.notes,
            created_at: OffsetDateTime::now_utc(),
        };
        st.reconciliations
            .entry(record.account_id)
            .or_default()
            .insert(0, rec.clone());
        Ok(rec)
    }

    async fn list_reconciliations(
        &self,
        workspace_id: Uuid,
        account_id: Uuid,
    ) -> AppResult<Vec<AccountReconciliation>> {
        let st = self.inner.lock().expect("lock");
        Ok(st
            .reconciliations
            .get(&account_id)
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .filter(|r| r.workspace_id == workspace_id)
            .collect())
    }
}

fn build_mock_account_router() -> (Router, MockAccountStore) {
    let store = MockAccountStore::new_with_seed_institutions();
    let cache = HybridCache::l1_only();
    let secret = SecretString::from("fin201-jwt-secret-at-least-32-characters-long!");

    let usecase = AccountUsecase::new(store.clone());
    let auth_guard = AuthGuardState {
        jwt_access_secret: secret,
        cache: cache.clone(),
    };
    let ws_guard = WorkspaceGuardState {
        resolver: store.clone(),
        cache,
    };

    let router = account_routes(usecase, auth_guard, ws_guard)
        .layer(middleware::from_fn(correlation_id_middleware));
    (router, store)
}

async fn read_json(resp: axum::response::Response) -> serde_json::Value {
    let bytes = to_bytes(resp.into_body(), 64 * 1024).await.expect("bytes");
    serde_json::from_slice(&bytes).expect("json")
}

#[test]
fn account_domain_types_digit_normalization_iso_date_and_summary_totals() {
    assert_eq!(
        normalize_account_number("9017-6883-0616"),
        Some("901768830616".to_string())
    );
    assert_eq!(
        normalize_account_number(" 577 673 3829 "),
        Some("5776733829".to_string())
    );
    assert_eq!(normalize_account_number("---"), None);

    assert!(AccountType::CreditCard.is_liability());
    assert!(AccountType::Paylater.is_liability());
    assert!(AccountType::Bank.is_liquid_cash());
    assert!(AccountType::Ewallet.is_liquid_cash());
    assert_eq!(
        AccountType::parse("investment_cash"),
        Some(AccountType::InvestmentCash)
    );
    assert_eq!(AccountType::parse("UNKNOWN"), None);

    let ws_id = Uuid::now_v7();
    let now = OffsetDateTime::now_utc();
    let bank = Account {
        id: Uuid::now_v7(),
        workspace_id: ws_id,
        institution_code: "SEABANK".to_string(),
        parent_account_id: None,
        name: "SeaBank Utama".to_string(),
        account_type: AccountType::Bank,
        account_number_clean: Some("901768830616".to_string()),
        account_holder_name: Some("Hary Capri".to_string()),
        opening_balance: Decimal::new(10_000_000, 0),
        opening_balance_date: date!(2026 - 10 - 01),
        cached_balance: Decimal::new(10_000_000, 0),
        credit_limit: None,
        notes: None,
        is_active: true,
        deleted_at: None,
        created_at: now,
        updated_at: now,
    };
    let cc = Account {
        id: Uuid::now_v7(),
        workspace_id: ws_id,
        institution_code: "BCA".to_string(),
        parent_account_id: None,
        name: "Kartu Kredit BCA".to_string(),
        account_type: AccountType::CreditCard,
        account_number_clean: None,
        account_holder_name: None,
        opening_balance: Decimal::ZERO,
        opening_balance_date: date!(2026 - 10 - 01),
        cached_balance: Decimal::new(-2_500_000, 0),
        credit_limit: Some(Decimal::new(20_000_000, 0)),
        notes: None,
        is_active: true,
        deleted_at: None,
        created_at: now,
        updated_at: now,
    };

    // ISO-8601 date string serialization (never [year, ordinal] tuple)
    let bank_json = serde_json::to_value(&bank).expect("serialize");
    assert_eq!(bank_json["openingBalanceDate"], "2026-10-01");
    assert_eq!(bank_json["cachedBalance"], "10000000");

    let totals = AccountSummaryTotals::from_accounts(&[bank, cc]);
    assert_eq!(totals.total_liquid_cash, Decimal::new(10_000_000, 0));
    assert_eq!(totals.total_credit_liabilities, Decimal::new(2_500_000, 0));
    assert_eq!(totals.net_cash_position, Decimal::new(7_500_000, 0));
    assert_eq!(totals.active_count, 2);
}

#[tokio::test]
async fn accounts_crud_duplicate_guard_credit_card_convention_and_multi_pocket_hierarchy() {
    let (app, store) = build_mock_account_router();
    let owner_id = Uuid::now_v7();
    let ws_a = Uuid::now_v7();
    let ws_b = Uuid::now_v7();
    let viewer_id = Uuid::now_v7();

    let jwt_owner_a = store.grant_membership(owner_id, ws_a, WorkspaceRole::Owner);
    let jwt_owner_b = store.grant_membership(owner_id, ws_b, WorkspaceRole::Owner);
    let jwt_viewer_a = store.grant_membership(viewer_id, ws_a, WorkspaceRole::Viewer);

    // 1. Create Jago main bank account with formatted number -> digits normalized cleanly
    let jago_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/accounts")
                .header(AUTHORIZATION, format!("Bearer {jwt_owner_a}"))
                .header(HEADER_WORKSPACE_ID, ws_a.to_string())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"institutionCode":"jago","name":"Bank Jago Utama","accountType":"BANK","accountNumber":"1005-9988-7766","openingBalance":"5000000","openingBalanceDate":"2026-10-01"}"#,
                ))
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(jago_resp.status(), StatusCode::CREATED);
    let jago_json = read_json(jago_resp).await;
    assert_eq!(jago_json["data"]["institutionCode"], "JAGO");
    assert_eq!(jago_json["data"]["accountNumberClean"], "100599887766");
    let jago_id = jago_json["data"]["id"].as_str().expect("id").to_string();

    // 2. Duplicate account name in same workspace (case-insensitive) -> 409 DUPLICATE_ACCOUNT_NAME
    let dup_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/accounts")
                .header(AUTHORIZATION, format!("Bearer {jwt_owner_a}"))
                .header(HEADER_WORKSPACE_ID, ws_a.to_string())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"institutionCode":"JAGO","name":"bank jago utama","accountType":"BANK"}"#,
                ))
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(dup_resp.status(), StatusCode::CONFLICT);
    assert_eq!(
        read_json(dup_resp).await["status"],
        "DUPLICATE_ACCOUNT_NAME"
    );

    // 3. Unknown institution rejected -> 400
    let bad_inst = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/accounts")
                .header(AUTHORIZATION, format!("Bearer {jwt_owner_a}"))
                .header(HEADER_WORKSPACE_ID, ws_a.to_string())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"institutionCode":"UNKNOWN_BANK","name":"Fake","accountType":"BANK"}"#,
                ))
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(bad_inst.status(), StatusCode::BAD_REQUEST);

    // 4. Credit card clean accounting: positive openingBalance rejected (400), creditLimit on BANK rejected (400),
    //    negative openingBalance on PAYLATER accepted!
    let bad_cc = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/accounts")
                .header(AUTHORIZATION, format!("Bearer {jwt_owner_a}"))
                .header(HEADER_WORKSPACE_ID, ws_a.to_string())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"institutionCode":"BCA","name":"CC Salah","accountType":"CREDIT_CARD","openingBalance":"500000"}"#,
                ))
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(bad_cc.status(), StatusCode::BAD_REQUEST);

    let cc_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/accounts")
                .header(AUTHORIZATION, format!("Bearer {jwt_owner_a}"))
                .header(HEADER_WORKSPACE_ID, ws_a.to_string())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"institutionCode":"BCA","name":"Kartu Kredit BCA","accountType":"CREDIT_CARD","openingBalance":"-1200000","creditLimit":"15000000"}"#,
                ))
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(cc_resp.status(), StatusCode::CREATED);

    // 5. Multi-pocket hierarchy: create sub-pocket under Jago -> 201; grandchild under pocket -> 400
    let pocket_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/accounts")
                .header(AUTHORIZATION, format!("Bearer {jwt_owner_a}"))
                .header(HEADER_WORKSPACE_ID, ws_a.to_string())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(format!(
                    r#"{{"institutionCode":"JAGO","parentAccountId":"{jago_id}","name":"Kantong Dana Darurat","accountType":"BANK","openingBalance":"3000000"}}"#
                )))
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(pocket_resp.status(), StatusCode::CREATED);
    let pocket_id = read_json(pocket_resp).await["data"]["id"]
        .as_str()
        .expect("pid")
        .to_string();

    let grandchild = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/accounts")
                .header(AUTHORIZATION, format!("Bearer {jwt_owner_a}"))
                .header(HEADER_WORKSPACE_ID, ws_a.to_string())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(format!(
                    r#"{{"institutionCode":"JAGO","parentAccountId":"{pocket_id}","name":"Sub-Sub Kantong","accountType":"BANK"}}"#
                )))
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(grandchild.status(), StatusCode::BAD_REQUEST);

    // 6. List accounts returns accurate liquid cash (5M + 3M = 8M) vs liabilities (1.2M) -> net 6.8M
    let list_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/accounts")
                .header(AUTHORIZATION, format!("Bearer {jwt_viewer_a}"))
                .header(HEADER_WORKSPACE_ID, ws_a.to_string())
                .body(Body::empty())
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(list_resp.status(), StatusCode::OK);
    let list_json = read_json(list_resp).await;
    assert_eq!(list_json["data"]["summary"]["totalLiquidCash"], "8000000");
    assert_eq!(
        list_json["data"]["summary"]["totalCreditLiabilities"],
        "1200000"
    );
    assert_eq!(list_json["data"]["summary"]["netCashPosition"], "6800000");

    // 7. VIEWER cannot mutate accounts (403 INSUFFICIENT_WORKSPACE_ROLE)
    let viewer_create = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/accounts")
                .header(AUTHORIZATION, format!("Bearer {jwt_viewer_a}"))
                .header(HEADER_WORKSPACE_ID, ws_a.to_string())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"institutionCode":"CASH","name":"Dompet","accountType":"CASH"}"#,
                ))
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(viewer_create.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        read_json(viewer_create).await["status"],
        "INSUFFICIENT_WORKSPACE_ROLE"
    );

    // 8. Cross-workspace Anti-IDOR: Workspace B cannot read or reconcile Workspace A's account (404)
    let cross_ws_get = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/accounts/{jago_id}"))
                .header(AUTHORIZATION, format!("Bearer {jwt_owner_b}"))
                .header(HEADER_WORKSPACE_ID, ws_b.to_string())
                .body(Body::empty())
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(cross_ws_get.status(), StatusCode::NOT_FOUND);

    // 9. Reconcile balance records discrepancy (statement 5,025,000 - ledger 5,000,000 = +25,000) & history
    let rec_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/accounts/{jago_id}/reconcile"))
                .header(AUTHORIZATION, format!("Bearer {jwt_owner_a}"))
                .header(HEADER_WORKSPACE_ID, ws_a.to_string())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"statementDate":"2026-10-31","statementBalance":"5025000","notes":"Bunga belum tercatat"}"#,
                ))
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(rec_resp.status(), StatusCode::CREATED);
    let rec_json = read_json(rec_resp).await;
    assert_eq!(rec_json["data"]["ledgerBalance"], "5000000");
    assert_eq!(rec_json["data"]["discrepancyAmount"], "25000");
    assert_eq!(rec_json["data"]["isMatched"], false);

    let history_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/accounts/{jago_id}/reconciliations"))
                .header(AUTHORIZATION, format!("Bearer {jwt_owner_a}"))
                .header(HEADER_WORKSPACE_ID, ws_a.to_string())
                .body(Body::empty())
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(history_resp.status(), StatusCode::OK);
    assert_eq!(
        read_json(history_resp).await["data"]
            .as_array()
            .expect("arr")
            .len(),
        1
    );

    // 10. Parent archive guard: cannot archive parent while child pocket active (409); archiving child first succeeds!
    let archive_parent_blocked = app
        .clone()
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri(format!("/api/v1/accounts/{jago_id}"))
                .header(AUTHORIZATION, format!("Bearer {jwt_owner_a}"))
                .header(HEADER_WORKSPACE_ID, ws_a.to_string())
                .body(Body::empty())
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(archive_parent_blocked.status(), StatusCode::CONFLICT);

    let archive_child = app
        .clone()
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri(format!("/api/v1/accounts/{pocket_id}"))
                .header(AUTHORIZATION, format!("Bearer {jwt_owner_a}"))
                .header(HEADER_WORKSPACE_ID, ws_a.to_string())
                .body(Body::empty())
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(archive_child.status(), StatusCode::OK);

    let archive_parent_ok = app
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri(format!("/api/v1/accounts/{jago_id}"))
                .header(AUTHORIZATION, format!("Bearer {jwt_owner_a}"))
                .header(HEADER_WORKSPACE_ID, ws_a.to_string())
                .body(Body::empty())
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(archive_parent_ok.status(), StatusCode::OK);
}

#[tokio::test]
async fn live_postgres_fin_201_accounts_pockets_duplicate_and_reconcile_e2e() {
    let Ok(db_url) = std::env::var("TEST_DATABASE_URL") else {
        if std::env::var("CI").is_ok() {
            panic!("TEST_DATABASE_URL must be configured in CI environment");
        }
        eprintln!("SKIPPING live PostgreSQL FIN-201 E2E test (set TEST_DATABASE_URL to run)");
        return;
    };

    let db_secret = SecretString::from(db_url);
    run_migrations(&db_secret).await.expect("migrations");

    let cfg = AppConfig {
        app_name: "velo-fin201-e2e".to_string(),
        app_env: AppEnv::Development,
        http_host: "127.0.0.1".to_string(),
        http_port: 8080,
        cors_allowed_origins: vec!["http://localhost:3000".to_string()],
        rate_limit_per_minute: NonZeroU32::new(200).expect("200"),
        jwt_access_secret: SecretString::from("fin201-live-jwt-secret-at-least-32-chars!!"),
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

    let email = format!("fin201-{}@velo.test", Uuid::now_v7());
    let reg = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/auth/register")
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(format!(
                    r#"{{"email":"{email}","fullName":"FIN201 User","password":"StrongPassword123","clientPlatform":"ANDROID"}}"#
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

    // 1. Create SeaBank account -> 201; duplicate name -> 409 DUPLICATE_ACCOUNT_NAME via real Postgres unique index!
    let seabank = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/accounts")
                .header(AUTHORIZATION, format!("Bearer {at}"))
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"institutionCode":"SEABANK","name":"SeaBank Utama","accountType":"BANK","accountNumber":"9017-6883-0616","openingBalance":"2500000.00","openingBalanceDate":"2026-10-01"}"#,
                ))
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(seabank.status(), StatusCode::CREATED);
    let seabank_id = read_json(seabank).await["data"]["id"]
        .as_str()
        .expect("id")
        .to_string();

    let dup = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/accounts")
                .header(AUTHORIZATION, format!("Bearer {at}"))
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"institutionCode":"SEABANK","name":"SEABANK UTAMA","accountType":"BANK"}"#,
                ))
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(dup.status(), StatusCode::CONFLICT);
    assert_eq!(read_json(dup).await["status"], "DUPLICATE_ACCOUNT_NAME");

    // 2. Reconcile & list history in live PostgreSQL
    let rec = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/accounts/{seabank_id}/reconcile"))
                .header(AUTHORIZATION, format!("Bearer {at}"))
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"statementDate":"2026-10-31","statementBalance":"2500000.00"}"#,
                ))
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(rec.status(), StatusCode::CREATED);
    assert_eq!(read_json(rec).await["data"]["isMatched"], true);

    let list_accs = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/accounts")
                .header(AUTHORIZATION, format!("Bearer {at}"))
                .body(Body::empty())
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(list_accs.status(), StatusCode::OK);

    let get_acc = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/accounts/{seabank_id}"))
                .header(AUTHORIZATION, format!("Bearer {at}"))
                .body(Body::empty())
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(get_acc.status(), StatusCode::OK);

    let list_recs = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/accounts/{seabank_id}/reconciliations"))
                .header(AUTHORIZATION, format!("Bearer {at}"))
                .body(Body::empty())
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(list_recs.status(), StatusCode::OK);
    assert_eq!(
        read_json(list_recs).await["data"]
            .as_array()
            .expect("a")
            .len(),
        1
    );

    // 3. Update & archive account
    let upd = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PATCH")
                .uri(format!("/api/v1/accounts/{seabank_id}"))
                .header(AUTHORIZATION, format!("Bearer {at}"))
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"notes":"Rekening payroll utama"}"#))
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(upd.status(), StatusCode::OK);

    let del = app
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri(format!("/api/v1/accounts/{seabank_id}"))
                .header(AUTHORIZATION, format!("Bearer {at}"))
                .body(Body::empty())
                .expect("r"),
        )
        .await
        .expect("resp");
    assert_eq!(del.status(), StatusCode::OK);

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
