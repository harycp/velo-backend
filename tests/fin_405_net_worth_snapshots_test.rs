//! Comprehensive verification suite for FIN-405 Net Worth (Manual Assets, Liabilities & Auto-Snapshots):
//! - Negative `CREDIT_CARD`/`PAYLATER` balances add strictly to `totalCreditLiabilities` (never negative liquid cash)
//! - Real-Time Net Worth = Liquid Cash + Cached Investments + Manual Assets - Credit Liabilities - Other Liabilities
//! - Idempotent monthly snapshots (`UPSERT` per `(workspace_id, snapshot_month)`) + MoM trend (`Rp` & `%`, zero-safe)
//! - Background worker `capture_all_active_workspaces` across multiple workspaces
//! - Live PostgreSQL FIN-405 E2E (gated by `TEST_DATABASE_URL`)

use std::{
    collections::{BTreeMap, HashMap},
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
        investment::{AssetClass, InvestmentAsset, MarketProvider, MarketTickerQuote, PricingMode},
        net_worth::{
            build_net_worth_trend, compute_mom_delta, compute_net_worth_breakdown, Liability,
            LiabilityType, ManualAsset, ManualAssetCategory, NetWorthSnapshot,
        },
    },
    modules::net_worth::{
        handler::http::routes as net_worth_routes,
        ports::{
            NetWorthStore, NewLiabilityRecord, NewManualAssetRecord, UpdateLiabilityPatch,
            UpdateManualAssetPatch, UpsertNetWorthSnapshotRecord,
        },
        usecase::NetWorthUsecase,
    },
    pkg::{
        cache::HybridCache,
        constants::{CACHE_KEY_MARKET_PRICES_SNAPSHOT, HEADER_WORKSPACE_ID},
        database::{
            postgres::{connect_pool, run_migrations},
            TxManager,
        },
        error::{AppError, AppResult, ErrorReason},
        mailer::{console::ConsoleMailer, AppMailer},
        market_data::MarketPriceSnapshot,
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
struct MockNetWorthState {
    memberships: HashMap<(Uuid, Uuid), ResolvedWorkspaceMembership>,
    active_workspaces: Vec<Uuid>,
    accounts: Vec<Account>,
    investments: Vec<InvestmentAsset>,
    manual_assets: Vec<ManualAsset>,
    liabilities: Vec<Liability>,
    snapshots: Vec<NetWorthSnapshot>,
}

#[derive(Clone, Default)]
struct MockNetWorthStore {
    inner: Arc<Mutex<MockNetWorthState>>,
}

impl MockNetWorthStore {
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
        if !st.active_workspaces.contains(&workspace_id) {
            st.active_workspaces.push(workspace_id);
        }
        drop(st);
        let secret = SecretString::from("fin405-jwt-secret-key-at-least-32-characters!!");
        issue_access_token(user_id, Uuid::now_v7(), "nw@velo.id", &secret, 900).expect("jwt")
    }

    fn seed_account(
        &self,
        workspace_id: Uuid,
        name: &str,
        account_type: AccountType,
        cached_balance: i64,
    ) {
        let now = OffsetDateTime::now_utc();
        self.inner.lock().expect("lock").accounts.push(Account {
            id: Uuid::now_v7(),
            workspace_id,
            institution_code: "BCA".to_string(),
            parent_account_id: None,
            name: name.to_string(),
            account_type,
            account_number_clean: None,
            account_holder_name: None,
            opening_balance: Decimal::from(cached_balance),
            opening_balance_date: Date::from_calendar_date(2026, Month::January, 1).unwrap(),
            cached_balance: Decimal::from(cached_balance),
            credit_limit: None,
            notes: None,
            is_active: true,
            deleted_at: None,
            created_at: now,
            updated_at: now,
        });
    }

    fn seed_investment(&self, workspace_id: Uuid, ticker: &str, units: i64, avg_price: i64) {
        let now = OffsetDateTime::now_utc();
        self.inner
            .lock()
            .expect("lock")
            .investments
            .push(InvestmentAsset {
                id: Uuid::now_v7(),
                workspace_id,
                created_by: Uuid::now_v7(),
                name: ticker.to_string(),
                asset_class: AssetClass::Stock,
                pricing_mode: PricingMode::AutoTicker,
                ticker_symbol: Some(ticker.to_string()),
                manual_market_price: None,
                total_units: Decimal::from(units),
                total_cost_basis: Decimal::from(units * avg_price),
                average_buy_price: Decimal::from(avg_price),
                realized_pnl: Decimal::ZERO,
                total_dividends: Decimal::ZERO,
                notes: None,
                archived_at: None,
                created_at: now,
                updated_at: now,
            });
    }

    fn snapshot_count(&self, workspace_id: Uuid) -> usize {
        self.inner
            .lock()
            .expect("lock")
            .snapshots
            .iter()
            .filter(|s| s.workspace_id == workspace_id)
            .count()
    }
}

impl WorkspaceMembershipResolver for MockNetWorthStore {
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

impl NetWorthStore for MockNetWorthStore {
    async fn create_manual_asset(&self, record: NewManualAssetRecord) -> AppResult<ManualAsset> {
        let now = OffsetDateTime::now_utc();
        let asset = ManualAsset {
            id: record.id,
            workspace_id: record.workspace_id,
            created_by: record.created_by,
            name: record.name,
            asset_category: record.asset_category,
            estimated_value: record.estimated_value,
            acquisition_cost: record.acquisition_cost,
            valuation_date: record.valuation_date,
            notes: record.notes,
            archived_at: None,
            created_at: now,
            updated_at: now,
        };
        self.inner
            .lock()
            .expect("lock")
            .manual_assets
            .push(asset.clone());
        Ok(asset)
    }

    async fn list_manual_assets(
        &self,
        workspace_id: Uuid,
        include_archived: bool,
    ) -> AppResult<Vec<ManualAsset>> {
        Ok(self
            .inner
            .lock()
            .expect("lock")
            .manual_assets
            .iter()
            .filter(|a| {
                a.workspace_id == workspace_id && (include_archived || a.archived_at.is_none())
            })
            .cloned()
            .collect())
    }

    async fn find_manual_asset_by_id(
        &self,
        workspace_id: Uuid,
        asset_id: Uuid,
    ) -> AppResult<Option<ManualAsset>> {
        Ok(self
            .inner
            .lock()
            .expect("lock")
            .manual_assets
            .iter()
            .find(|a| a.workspace_id == workspace_id && a.id == asset_id)
            .cloned())
    }

    async fn update_manual_asset(
        &self,
        workspace_id: Uuid,
        asset_id: Uuid,
        patch: UpdateManualAssetPatch,
    ) -> AppResult<ManualAsset> {
        let mut st = self.inner.lock().expect("lock");
        let asset = st
            .manual_assets
            .iter_mut()
            .find(|a| a.workspace_id == workspace_id && a.id == asset_id)
            .ok_or_else(|| AppError::not_found(ErrorReason::NotFound, "Not found"))?;
        asset.name = patch.name;
        asset.asset_category = patch.asset_category;
        asset.estimated_value = patch.estimated_value;
        asset.acquisition_cost = patch.acquisition_cost;
        asset.valuation_date = patch.valuation_date;
        asset.notes = patch.notes;
        asset.updated_at = OffsetDateTime::now_utc();
        Ok(asset.clone())
    }

    async fn archive_manual_asset(&self, workspace_id: Uuid, asset_id: Uuid) -> AppResult<bool> {
        let mut st = self.inner.lock().expect("lock");
        if let Some(a) = st
            .manual_assets
            .iter_mut()
            .find(|a| a.workspace_id == workspace_id && a.id == asset_id && a.archived_at.is_none())
        {
            a.archived_at = Some(OffsetDateTime::now_utc());
            return Ok(true);
        }
        Ok(false)
    }

    async fn create_liability(&self, record: NewLiabilityRecord) -> AppResult<Liability> {
        let now = OffsetDateTime::now_utc();
        let liab = Liability {
            id: record.id,
            workspace_id: record.workspace_id,
            created_by: record.created_by,
            name: record.name,
            liability_type: record.liability_type,
            lender_name: record.lender_name,
            original_principal: record.original_principal,
            remaining_balance: record.remaining_balance,
            monthly_installment: record.monthly_installment,
            interest_rate_annual: record.interest_rate_annual,
            due_day: record.due_day,
            remaining_tenor_months: record.remaining_tenor_months,
            notes: record.notes,
            is_active: true,
            archived_at: None,
            created_at: now,
            updated_at: now,
        };
        self.inner
            .lock()
            .expect("lock")
            .liabilities
            .push(liab.clone());
        Ok(liab)
    }

    async fn list_liabilities(
        &self,
        workspace_id: Uuid,
        include_archived: bool,
    ) -> AppResult<Vec<Liability>> {
        Ok(self
            .inner
            .lock()
            .expect("lock")
            .liabilities
            .iter()
            .filter(|l| {
                l.workspace_id == workspace_id && (include_archived || l.archived_at.is_none())
            })
            .cloned()
            .collect())
    }

    async fn find_liability_by_id(
        &self,
        workspace_id: Uuid,
        liability_id: Uuid,
    ) -> AppResult<Option<Liability>> {
        Ok(self
            .inner
            .lock()
            .expect("lock")
            .liabilities
            .iter()
            .find(|l| l.workspace_id == workspace_id && l.id == liability_id)
            .cloned())
    }

    async fn update_liability(
        &self,
        workspace_id: Uuid,
        liability_id: Uuid,
        patch: UpdateLiabilityPatch,
    ) -> AppResult<Liability> {
        let mut st = self.inner.lock().expect("lock");
        let liab = st
            .liabilities
            .iter_mut()
            .find(|l| l.workspace_id == workspace_id && l.id == liability_id)
            .ok_or_else(|| AppError::not_found(ErrorReason::NotFound, "Not found"))?;
        liab.name = patch.name;
        liab.liability_type = patch.liability_type;
        liab.lender_name = patch.lender_name;
        liab.original_principal = patch.original_principal;
        liab.remaining_balance = patch.remaining_balance;
        liab.monthly_installment = patch.monthly_installment;
        liab.interest_rate_annual = patch.interest_rate_annual;
        liab.due_day = patch.due_day;
        liab.remaining_tenor_months = patch.remaining_tenor_months;
        liab.is_active = patch.is_active;
        liab.notes = patch.notes;
        liab.updated_at = OffsetDateTime::now_utc();
        Ok(liab.clone())
    }

    async fn archive_liability(&self, workspace_id: Uuid, liability_id: Uuid) -> AppResult<bool> {
        let mut st = self.inner.lock().expect("lock");
        if let Some(l) = st.liabilities.iter_mut().find(|l| {
            l.workspace_id == workspace_id && l.id == liability_id && l.archived_at.is_none()
        }) {
            l.is_active = false;
            l.archived_at = Some(OffsetDateTime::now_utc());
            return Ok(true);
        }
        Ok(false)
    }

    async fn list_workspace_accounts(&self, workspace_id: Uuid) -> AppResult<Vec<Account>> {
        Ok(self
            .inner
            .lock()
            .expect("lock")
            .accounts
            .iter()
            .filter(|a| a.workspace_id == workspace_id && a.is_active && a.deleted_at.is_none())
            .cloned()
            .collect())
    }

    async fn list_active_investments(&self, workspace_id: Uuid) -> AppResult<Vec<InvestmentAsset>> {
        Ok(self
            .inner
            .lock()
            .expect("lock")
            .investments
            .iter()
            .filter(|i| i.workspace_id == workspace_id && i.archived_at.is_none())
            .cloned()
            .collect())
    }

    async fn list_ticker_quotes(&self, _symbols: &[String]) -> AppResult<Vec<MarketTickerQuote>> {
        Ok(Vec::new())
    }

    async fn list_recent_snapshots(
        &self,
        workspace_id: Uuid,
        limit: u32,
    ) -> AppResult<Vec<NetWorthSnapshot>> {
        let mut list: Vec<NetWorthSnapshot> = self
            .inner
            .lock()
            .expect("lock")
            .snapshots
            .iter()
            .filter(|s| s.workspace_id == workspace_id)
            .cloned()
            .collect();
        list.sort_by(|a, b| b.snapshot_month.cmp(&a.snapshot_month));
        list.truncate(usize::try_from(limit).unwrap_or(12));
        Ok(list)
    }

    async fn upsert_snapshot(
        &self,
        record: UpsertNetWorthSnapshotRecord,
    ) -> AppResult<NetWorthSnapshot> {
        let now = OffsetDateTime::now_utc();
        let mut st = self.inner.lock().expect("lock");
        if let Some(existing) = st.snapshots.iter_mut().find(|s| {
            s.workspace_id == record.workspace_id && s.snapshot_month == record.snapshot_month
        }) {
            existing.total_liquid_cash = record.total_liquid_cash;
            existing.total_investments = record.total_investments;
            existing.total_manual_assets = record.total_manual_assets;
            existing.total_assets = record.total_assets;
            existing.total_credit_liabilities = record.total_credit_liabilities;
            existing.total_other_liabilities = record.total_other_liabilities;
            existing.total_liabilities = record.total_liabilities;
            existing.net_worth = record.net_worth;
            existing.updated_at = now;
            return Ok(existing.clone());
        }

        let snap = NetWorthSnapshot {
            id: record.id,
            workspace_id: record.workspace_id,
            snapshot_month: record.snapshot_month,
            total_liquid_cash: record.total_liquid_cash,
            total_investments: record.total_investments,
            total_manual_assets: record.total_manual_assets,
            total_assets: record.total_assets,
            total_credit_liabilities: record.total_credit_liabilities,
            total_other_liabilities: record.total_other_liabilities,
            total_liabilities: record.total_liabilities,
            net_worth: record.net_worth,
            created_at: now,
            updated_at: now,
        };
        st.snapshots.push(snap.clone());
        Ok(snap)
    }

    async fn list_active_workspace_ids(&self) -> AppResult<Vec<Uuid>> {
        Ok(self.inner.lock().expect("lock").active_workspaces.clone())
    }
}

async fn json_body(resp: axum::response::Response) -> Value {
    let bytes = to_bytes(resp.into_body(), 2 * 1024 * 1024).await.unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

#[test]
fn net_worth_credit_card_liability_classification_and_mom_trend_math() {
    let ws = Uuid::now_v7();
    let now = OffsetDateTime::now_utc();
    let date = Date::from_calendar_date(2026, Month::October, 1).unwrap();

    let mk_acct = |name: &str, kind: AccountType, bal: i64| Account {
        id: Uuid::now_v7(),
        workspace_id: ws,
        institution_code: "BCA".to_string(),
        parent_account_id: None,
        name: name.to_string(),
        account_type: kind,
        account_number_clean: None,
        account_holder_name: None,
        opening_balance: Decimal::from(bal),
        opening_balance_date: date,
        cached_balance: Decimal::from(bal),
        credit_limit: None,
        notes: None,
        is_active: true,
        deleted_at: None,
        created_at: now,
        updated_at: now,
    };

    let accounts = vec![
        mk_acct("SeaBank", AccountType::Bank, 20_000_000),
        mk_acct("Kartu Kredit BCA", AccountType::CreditCard, -3_500_000),
        mk_acct("SPayLater", AccountType::Paylater, -500_000),
    ];
    let manual_assets = vec![ManualAsset {
        id: Uuid::now_v7(),
        workspace_id: ws,
        created_by: Uuid::now_v7(),
        name: "Emas Antam Fisik".to_string(),
        asset_category: ManualAssetCategory::PhysicalGold,
        estimated_value: Decimal::from(100_000_000),
        acquisition_cost: Some(Decimal::from(80_000_000)),
        valuation_date: date,
        notes: None,
        archived_at: None,
        created_at: now,
        updated_at: now,
    }];
    let liabilities = vec![Liability {
        id: Uuid::now_v7(),
        workspace_id: ws,
        created_by: Uuid::now_v7(),
        name: "KPR Rumah".to_string(),
        liability_type: LiabilityType::Mortgage,
        lender_name: Some("Bank Mandiri".to_string()),
        original_principal: Decimal::from(100_000_000),
        remaining_balance: Decimal::from(50_000_000),
        monthly_installment: Decimal::from(3_200_000),
        interest_rate_annual: Some(Decimal::new(675, 2)),
        due_day: Some(15),
        remaining_tenor_months: Some(24),
        notes: None,
        is_active: true,
        archived_at: None,
        created_at: now,
        updated_at: now,
    }];

    // AC #1: Credit card & Paylater negative balances increase total_credit_liabilities (+4M),
    // leaving total_liquid_cash untouched at 20M!
    let nw = compute_net_worth_breakdown(
        &accounts,
        Decimal::from(15_000_000),
        &manual_assets,
        &liabilities,
    );
    assert_eq!(nw.total_liquid_cash, Decimal::from(20_000_000));
    assert_eq!(nw.total_investments, Decimal::from(15_000_000));
    assert_eq!(nw.total_manual_assets, Decimal::from(100_000_000));
    assert_eq!(nw.total_assets, Decimal::from(135_000_000));
    assert_eq!(nw.total_credit_liabilities, Decimal::from(4_000_000));
    assert_eq!(nw.total_other_liabilities, Decimal::from(50_000_000));
    assert_eq!(nw.total_liabilities, Decimal::from(54_000_000));
    assert_eq!(nw.total_monthly_installments, Decimal::from(3_200_000));
    assert_eq!(nw.net_worth, Decimal::from(81_000_000));

    // Safe MoM growth calculations (zero prior -> None %, negative prior -> +50.00%)
    let (diff_zero, pct_zero) = compute_mom_delta(Decimal::from(5_000_000), Decimal::ZERO);
    assert_eq!(diff_zero, Decimal::from(5_000_000));
    assert_eq!(pct_zero, None);

    let (diff_neg, pct_neg) =
        compute_mom_delta(Decimal::from(-5_000_000), Decimal::from(-10_000_000));
    assert_eq!(diff_neg, Decimal::from(5_000_000));
    assert_eq!(pct_neg, Some(Decimal::new(5000, 2)));

    let trend = build_net_worth_trend(&[
        NetWorthSnapshot {
            id: Uuid::now_v7(),
            workspace_id: ws,
            snapshot_month: "2026-09".to_string(),
            total_liquid_cash: Decimal::from(10_000_000),
            total_investments: Decimal::ZERO,
            total_manual_assets: Decimal::ZERO,
            total_assets: Decimal::from(10_000_000),
            total_credit_liabilities: Decimal::ZERO,
            total_other_liabilities: Decimal::ZERO,
            total_liabilities: Decimal::ZERO,
            net_worth: Decimal::from(10_000_000),
            created_at: now,
            updated_at: now,
        },
        NetWorthSnapshot {
            id: Uuid::now_v7(),
            workspace_id: ws,
            snapshot_month: "2026-10".to_string(),
            total_liquid_cash: Decimal::from(12_500_000),
            total_investments: Decimal::ZERO,
            total_manual_assets: Decimal::ZERO,
            total_assets: Decimal::from(12_500_000),
            total_credit_liabilities: Decimal::ZERO,
            total_other_liabilities: Decimal::ZERO,
            total_liabilities: Decimal::ZERO,
            net_worth: Decimal::from(12_500_000),
            created_at: now,
            updated_at: now,
        },
    ]);
    assert_eq!(trend[0].mom_change_amount, None);
    assert_eq!(trend[1].mom_change_amount, Some(Decimal::from(2_500_000)));
    assert_eq!(trend[1].mom_change_percent, Some(Decimal::new(2500, 2)));
}

#[tokio::test]
async fn net_worth_http_e2e_crud_idempotent_upsert_snapshots_and_worker() {
    let ws_id = Uuid::now_v7();
    let owner_id = Uuid::now_v7();
    let viewer_id = Uuid::now_v7();
    let secret = SecretString::from("fin405-jwt-secret-key-at-least-32-characters!!");

    let store = MockNetWorthStore::default();
    let owner_token = store.grant(owner_id, ws_id, WorkspaceRole::Owner);
    let viewer_token = store.grant(viewer_id, ws_id, WorkspaceRole::Viewer);

    store.seed_account(ws_id, "SeaBank", AccountType::Bank, 20_000_000);
    store.seed_account(ws_id, "CC BCA", AccountType::CreditCard, -3_500_000);
    store.seed_investment(ws_id, "IDX:BBCA", 1_000, 9_000);

    // Pre-warm L1 cache snapshot with IDX:BBCA = Rp 10,000 -> market value = 10,000,000!
    let cache = HybridCache::l1_only();
    let mut quotes = BTreeMap::new();
    quotes.insert(
        "IDX:BBCA".to_string(),
        MarketTickerQuote {
            symbol: "IDX:BBCA".to_string(),
            provider: MarketProvider::Yahoo,
            quote_currency: "IDR".to_string(),
            price_in_quote: Decimal::from(10_000),
            price_in_idr: Decimal::from(10_000),
            fetched_at: OffsetDateTime::now_utc(),
            last_error: None,
        },
    );
    cache
        .set_l1_json(
            CACHE_KEY_MARKET_PRICES_SNAPSHOT,
            &MarketPriceSnapshot {
                synced_at: OffsetDateTime::now_utc(),
                quotes,
            },
            3600,
        )
        .await;

    let uc = NetWorthUsecase::new(store.clone(), cache.clone());
    let app = net_worth_routes(
        uc.clone(),
        AuthGuardState {
            jwt_access_secret: secret,
            cache: cache.clone(),
        },
        WorkspaceGuardState {
            resolver: store.clone(),
            cache,
        },
    );

    // 1. VIEWER blocked on mutations (403)
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v1/net-worth/manual-assets")
                .header(AUTHORIZATION, format!("Bearer {viewer_token}"))
                .header(HEADER_WORKSPACE_ID, ws_id.to_string())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "name": "Motor",
                        "assetCategory": "VEHICLE",
                        "estimatedValue": "25000000"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);

    // 2. Create manual asset (Motor Rp 25M) and liability (Cicilan Motor Rp 11.5M)
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v1/net-worth/manual-assets")
                .header(AUTHORIZATION, format!("Bearer {owner_token}"))
                .header(HEADER_WORKSPACE_ID, ws_id.to_string())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "name": "Motor Honda PCX",
                        "assetCategory": "VEHICLE",
                        "estimatedValue": "25000000.00",
                        "acquisitionCost": "33000000.00",
                        "valuationDate": "2026-09-30"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::CREATED);
    let asset_id = json_body(resp).await["data"]["id"]
        .as_str()
        .unwrap()
        .to_string();

    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v1/net-worth/liabilities")
                .header(AUTHORIZATION, format!("Bearer {owner_token}"))
                .header(HEADER_WORKSPACE_ID, ws_id.to_string())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "name": "Cicilan Motor",
                        "liabilityType": "AUTO_LOAN",
                        "lenderName": "FIFGROUP",
                        "originalPrincipal": "20000000.00",
                        "remainingBalance": "11500000.00",
                        "monthlyInstallment": "1250000.00",
                        "dueDay": 10,
                        "remainingTenorMonths": 10
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::CREATED);
    let liab_id = json_body(resp).await["data"]["id"]
        .as_str()
        .unwrap()
        .to_string();

    // 3. Record 2026-09 snapshot:
    //    Assets = 20M cash + 10M BBCA + 25M motor = 55M
    //    Liabilities = 3.5M CC + 11.5M cicilan = 15M -> Net Worth = 40,000,000!
    let snap_sep = json_body(
        app.clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/v1/net-worth/snapshots")
                    .header(AUTHORIZATION, format!("Bearer {owner_token}"))
                    .header(HEADER_WORKSPACE_ID, ws_id.to_string())
                    .header(CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        json!({ "snapshotMonth": "2026-09" }).to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(
        Decimal::from_str_exact(snap_sep["data"]["netWorth"].as_str().unwrap()).unwrap(),
        Decimal::from(40_000_000)
    );
    assert_eq!(
        Decimal::from_str_exact(snap_sep["data"]["totalCreditLiabilities"].as_str().unwrap())
            .unwrap(),
        Decimal::from(3_500_000)
    );

    // 4. Update liability remaining balance down by 10M (11.5M -> 1.5M) -> Net Worth jumps to 50M (+25.00% MoM)!
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::PATCH)
                .uri(format!("/api/v1/net-worth/liabilities/{liab_id}"))
                .header(AUTHORIZATION, format!("Bearer {owner_token}"))
                .header(HEADER_WORKSPACE_ID, ws_id.to_string())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "remainingBalance": "1500000.00" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    // 5. AC #2: Run background worker TWICE for 2026-10 -> strictly idempotent UPSERT (only 2 snapshots total: Sep & Oct)!
    let oct_31 = Date::from_calendar_date(2026, Month::October, 31).unwrap();
    assert_eq!(uc.capture_all_active_workspaces(oct_31).await.unwrap(), 1);
    assert_eq!(uc.capture_all_active_workspaces(oct_31).await.unwrap(), 1);
    assert_eq!(store.snapshot_count(ws_id), 2);

    // 6. GET /api/v1/net-worth returns live Net Worth = 50M, MoM = +10M (+25.00%), and 2 trend points!
    let nw_json = json_body(
        app.clone()
            .oneshot(
                Request::builder()
                    .method(Method::GET)
                    .uri("/api/v1/net-worth?trendMonths=12")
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
        Decimal::from_str_exact(nw_json["data"]["breakdown"]["netWorth"].as_str().unwrap())
            .unwrap(),
        Decimal::from(50_000_000)
    );
    assert_eq!(nw_json["data"]["trend"].as_array().unwrap().len(), 2);
    assert_eq!(nw_json["data"]["trend"][1]["momChangePercent"], "25.00");

    // Archive manual asset cleanly
    let resp = app
        .oneshot(
            Request::builder()
                .method(Method::DELETE)
                .uri(format!("/api/v1/net-worth/manual-assets/{asset_id}"))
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
async fn live_postgres_fin_405_net_worth_credit_card_and_idempotent_snapshot_e2e() {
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
        .expect("run migrations for FIN-405 E2E");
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
            "fin-405-e2e-jwt-secret-key-at-least-32-chars!!".to_string(),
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

    let email = format!("fin405_{}@example.com", Uuid::now_v7());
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
                            "fullName": "FIN 405 Tester",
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

    // Bank 15M + Credit Card -2M
    let _ = app
        .clone()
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
                        "openingBalance": "15000000.00",
                        "openingBalanceDate": "2026-10-01"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();

    let _ = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v1/accounts")
                .header(AUTHORIZATION, format!("Bearer {token}"))
                .header(HEADER_WORKSPACE_ID, &ws_id)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "institutionCode": "BCA",
                        "name": "CC BCA",
                        "accountType": "CREDIT_CARD",
                        "openingBalance": "-2000000.00",
                        "openingBalanceDate": "2026-10-01",
                        "creditLimit": "20000000.00"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();

    // Trigger idempotent snapshot twice for 2026-10
    for _ in 0..2 {
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/v1/net-worth/snapshots")
                    .header(AUTHORIZATION, format!("Bearer {token}"))
                    .header(HEADER_WORKSPACE_ID, &ws_id)
                    .header(CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        json!({ "snapshotMonth": "2026-10" }).to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
    }

    let summary = json_body(
        app.oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/api/v1/net-worth")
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
        Decimal::from_str_exact(
            summary["data"]["breakdown"]["totalLiquidCash"]
                .as_str()
                .unwrap()
        )
        .unwrap(),
        Decimal::from(15_000_000)
    );
    assert_eq!(
        Decimal::from_str_exact(
            summary["data"]["breakdown"]["totalCreditLiabilities"]
                .as_str()
                .unwrap()
        )
        .unwrap(),
        Decimal::from(2_000_000)
    );
    assert_eq!(
        Decimal::from_str_exact(summary["data"]["breakdown"]["netWorth"].as_str().unwrap())
            .unwrap(),
        Decimal::from(13_000_000)
    );
    assert_eq!(summary["data"]["trend"].as_array().unwrap().len(), 1);
}
