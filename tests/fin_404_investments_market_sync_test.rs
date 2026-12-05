//! Comprehensive verification suite for FIN-404 Investments & Auto Market Price Sync:
//! - Exact Weighted Moving Average Cost Basis, Realized PnL, Dividend tracking & `InsufficientInvestmentUnits`
//! - Real HTTP parsing for Yahoo Finance (IDX `.JK`, US equities, `USDIDR=X`), CoinGecko batch IDR,
//!   and Spot Gold (`GC=F` troy oz -> IDR per gram) using ZERO floating-point primitives
//! - Fail-Open background sync worker writing 1 JSON snapshot to L1 `moka` / L2 cache
//! - Zero outbound Yahoo/CoinGecko API calls during 100+ user portfolio reads!
//! - Live PostgreSQL FIN-404 E2E including atomic cash settlement account balance mutation (`TEST_DATABASE_URL`)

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
    extract::{Path as AxumPath, State},
    http::{
        header::{AUTHORIZATION, CONTENT_TYPE},
        Method, Request, StatusCode,
    },
    routing::get,
    Json, Router,
};
use rust_decimal::Decimal;
use secrecy::SecretString;
use serde_json::{json, Value};
use time::OffsetDateTime;
use tokio::net::TcpListener;
use tower::ServiceExt;
use uuid::Uuid;
use velo_backend::{
    build_app_router_with_infra,
    config::{
        AppConfig, AppEnv, DatabaseConfig, GoogleOAuthConfig, MailerConfig, MailerProvider,
        RedisConfig,
    },
    domain::{
        common::WorkspaceRole,
        investment::{
            apply_moving_average_trade, InvestmentAsset, InvestmentTradeType,
            InvestmentTransaction, MarketTickerQuote, MovingAverageError, MovingAveragePosition,
        },
    },
    modules::investment::{
        handler::http::routes as investment_routes,
        ports::{
            InvestmentStore, NewInvestmentAssetRecord, RecordTradeCommand,
            UpdateInvestmentAssetPatch,
        },
        usecase::InvestmentUsecase,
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
        market_data::{
            coingecko::CoinGeckoClient,
            spot_gold::gold_oz_usd_to_gram_idr,
            sync_worker::{MarketPriceSyncService, MarketTickerStore},
            yahoo_finance::YahooFinanceClient,
            PublicMarketPriceFetcher,
        },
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
struct MockInvState {
    memberships: HashMap<(Uuid, Uuid), ResolvedWorkspaceMembership>,
    accounts: HashMap<Uuid, Decimal>,
    assets: Vec<InvestmentAsset>,
    trades: Vec<InvestmentTransaction>,
    tickers: HashMap<String, MarketTickerQuote>,
}

#[derive(Clone, Default)]
struct MockInvStore {
    inner: Arc<Mutex<MockInvState>>,
}

impl MockInvStore {
    fn grant(&self, user_id: Uuid, workspace_id: Uuid, role: WorkspaceRole) -> String {
        self.inner.lock().expect("lock").memberships.insert(
            (user_id, workspace_id),
            ResolvedWorkspaceMembership {
                workspace_id,
                role,
                base_currency: "IDR".to_string(),
            },
        );
        let secret = SecretString::from("fin404-jwt-secret-key-at-least-32-characters!!");
        issue_access_token(user_id, Uuid::now_v7(), "inv@velo.id", &secret, 900).expect("jwt")
    }

    fn seed_account(&self, opening: i64) -> Uuid {
        let id = Uuid::now_v7();
        self.inner
            .lock()
            .expect("lock")
            .accounts
            .insert(id, Decimal::from(opening));
        id
    }

    fn account_balance(&self, id: Uuid) -> Decimal {
        *self.inner.lock().expect("lock").accounts.get(&id).unwrap()
    }
}

impl WorkspaceMembershipResolver for MockInvStore {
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

impl MarketTickerStore for MockInvStore {
    async fn list_active_ticker_symbols(&self) -> AppResult<Vec<String>> {
        let mut syms: Vec<String> = self
            .inner
            .lock()
            .expect("lock")
            .assets
            .iter()
            .filter(|a| a.archived_at.is_none())
            .filter_map(|a| a.ticker_symbol.clone())
            .collect();
        syms.sort();
        syms.dedup();
        Ok(syms)
    }

    async fn upsert_ticker_quotes(&self, quotes: &[MarketTickerQuote]) -> AppResult<()> {
        let mut st = self.inner.lock().expect("lock");
        for q in quotes {
            st.tickers.insert(q.symbol.clone(), q.clone());
        }
        Ok(())
    }

    async fn record_ticker_errors(&self, errors: &[(String, String)]) -> AppResult<()> {
        let mut st = self.inner.lock().expect("lock");
        for (sym, msg) in errors {
            if let Some(existing) = st.tickers.get_mut(sym) {
                existing.last_error = Some(msg.clone());
            }
        }
        Ok(())
    }

    async fn list_all_ticker_quotes(&self) -> AppResult<Vec<MarketTickerQuote>> {
        Ok(self
            .inner
            .lock()
            .expect("lock")
            .tickers
            .values()
            .cloned()
            .collect())
    }
}

impl InvestmentStore for MockInvStore {
    async fn create_asset(&self, record: NewInvestmentAssetRecord) -> AppResult<InvestmentAsset> {
        let now = OffsetDateTime::now_utc();
        let asset = InvestmentAsset {
            id: record.id,
            workspace_id: record.workspace_id,
            created_by: record.created_by,
            name: record.name,
            asset_class: record.asset_class,
            pricing_mode: record.pricing_mode,
            ticker_symbol: record.ticker_spec.map(|s| s.symbol),
            manual_market_price: record.manual_market_price,
            total_units: Decimal::ZERO,
            total_cost_basis: Decimal::ZERO,
            average_buy_price: Decimal::ZERO,
            realized_pnl: Decimal::ZERO,
            total_dividends: Decimal::ZERO,
            notes: record.notes,
            archived_at: None,
            created_at: now,
            updated_at: now,
        };
        self.inner.lock().expect("lock").assets.push(asset.clone());
        Ok(asset)
    }

    async fn list_assets(
        &self,
        workspace_id: Uuid,
        include_archived: bool,
    ) -> AppResult<Vec<InvestmentAsset>> {
        Ok(self
            .inner
            .lock()
            .expect("lock")
            .assets
            .iter()
            .filter(|a| {
                a.workspace_id == workspace_id && (include_archived || a.archived_at.is_none())
            })
            .cloned()
            .collect())
    }

    async fn find_asset_by_id(
        &self,
        workspace_id: Uuid,
        asset_id: Uuid,
    ) -> AppResult<Option<InvestmentAsset>> {
        Ok(self
            .inner
            .lock()
            .expect("lock")
            .assets
            .iter()
            .find(|a| a.workspace_id == workspace_id && a.id == asset_id)
            .cloned())
    }

    async fn update_asset(
        &self,
        workspace_id: Uuid,
        asset_id: Uuid,
        patch: UpdateInvestmentAssetPatch,
    ) -> AppResult<InvestmentAsset> {
        let mut st = self.inner.lock().expect("lock");
        let asset = st
            .assets
            .iter_mut()
            .find(|a| a.workspace_id == workspace_id && a.id == asset_id)
            .ok_or_else(|| AppError::not_found(ErrorReason::NotFound, "Not found"))?;
        asset.name = patch.name;
        asset.pricing_mode = patch.pricing_mode;
        asset.ticker_symbol = patch.ticker_spec.map(|s| s.symbol);
        asset.manual_market_price = patch.manual_market_price;
        asset.notes = patch.notes;
        asset.updated_at = OffsetDateTime::now_utc();
        Ok(asset.clone())
    }

    async fn archive_asset(&self, workspace_id: Uuid, asset_id: Uuid) -> AppResult<bool> {
        let mut st = self.inner.lock().expect("lock");
        if let Some(asset) = st
            .assets
            .iter_mut()
            .find(|a| a.workspace_id == workspace_id && a.id == asset_id && a.archived_at.is_none())
        {
            asset.archived_at = Some(OffsetDateTime::now_utc());
            return Ok(true);
        }
        Ok(false)
    }

    async fn list_asset_transactions(
        &self,
        workspace_id: Uuid,
        asset_id: Uuid,
    ) -> AppResult<Vec<InvestmentTransaction>> {
        Ok(self
            .inner
            .lock()
            .expect("lock")
            .trades
            .iter()
            .filter(|t| t.workspace_id == workspace_id && t.asset_id == asset_id)
            .cloned()
            .collect())
    }

    async fn record_trade_atomic(
        &self,
        cmd: RecordTradeCommand,
    ) -> AppResult<(InvestmentTransaction, InvestmentAsset)> {
        let mut st = self.inner.lock().expect("lock");
        let idx = st
            .assets
            .iter()
            .position(|a| {
                a.workspace_id == cmd.workspace_id
                    && a.id == cmd.asset_id
                    && a.archived_at.is_none()
            })
            .ok_or_else(|| AppError::not_found(ErrorReason::NotFound, "Aset tidak ditemukan"))?;

        let cur = MovingAveragePosition {
            total_units: st.assets[idx].total_units,
            total_cost_basis: st.assets[idx].total_cost_basis,
            average_buy_price: st.assets[idx].average_buy_price,
            realized_pnl: st.assets[idx].realized_pnl,
            total_dividends: st.assets[idx].total_dividends,
        };
        let outcome = apply_moving_average_trade(
            cur,
            cmd.trade_type,
            cmd.units,
            cmd.price_per_unit,
            cmd.gross_amount,
            cmd.fee_amount,
        )
        .map_err(|e| match e {
            MovingAverageError::InsufficientUnits => AppError::unprocessable(
                ErrorReason::InsufficientInvestmentUnits,
                "Unit tidak cukup",
                None,
            ),
            _ => AppError::bad_request(ErrorReason::ValidationError, "Input transaksi tidak valid"),
        })?;

        let mut linked_cash_tx_id = None;
        if let Some(acct_id) = cmd.settlement_account_id {
            let bal = st
                .accounts
                .get_mut(&acct_id)
                .ok_or_else(|| AppError::not_found(ErrorReason::NotFound, "Rekening tidak ada"))?;
            match cmd.trade_type {
                InvestmentTradeType::Buy => *bal -= outcome.cash_settlement_amount,
                InvestmentTradeType::Sell | InvestmentTradeType::Dividend => {
                    *bal += outcome.cash_settlement_amount;
                }
            }
            linked_cash_tx_id = Some(Uuid::now_v7());
        }

        let asset = &mut st.assets[idx];
        asset.total_units = outcome.next_position.total_units;
        asset.total_cost_basis = outcome.next_position.total_cost_basis;
        asset.average_buy_price = outcome.next_position.average_buy_price;
        asset.realized_pnl = outcome.next_position.realized_pnl;
        asset.total_dividends = outcome.next_position.total_dividends;
        asset.updated_at = OffsetDateTime::now_utc();
        let updated_asset = asset.clone();

        let tx = InvestmentTransaction {
            id: cmd.trade_id,
            workspace_id: cmd.workspace_id,
            asset_id: cmd.asset_id,
            created_by: cmd.created_by,
            trade_type: cmd.trade_type,
            trade_date: cmd.trade_date,
            units: outcome.units,
            price_per_unit: outcome.price_per_unit,
            gross_amount: outcome.gross_amount,
            fee_amount: outcome.fee_amount,
            realized_pnl_delta: outcome.realized_pnl_delta,
            settlement_account_id: cmd.settlement_account_id,
            linked_cash_tx_id,
            notes: cmd.notes,
            created_at: OffsetDateTime::now_utc(),
        };
        st.trades.push(tx.clone());
        Ok((tx, updated_asset))
    }

    async fn list_ticker_quotes(&self, symbols: &[String]) -> AppResult<Vec<MarketTickerQuote>> {
        let st = self.inner.lock().expect("lock");
        Ok(symbols
            .iter()
            .filter_map(|s| st.tickers.get(s).cloned())
            .collect())
    }
}

async fn json_body(resp: axum::response::Response) -> Value {
    let bytes = to_bytes(resp.into_body(), 2 * 1024 * 1024).await.unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

#[test]
fn moving_average_buy_sell_dividend_exact_accounting_and_insufficient_units() {
    let mut pos = MovingAveragePosition {
        total_units: Decimal::ZERO,
        total_cost_basis: Decimal::ZERO,
        average_buy_price: Decimal::ZERO,
        realized_pnl: Decimal::ZERO,
        total_dividends: Decimal::ZERO,
    };

    // 1. Buy 100 units @ Rp 9,000 + Rp 15,000 fee -> cost = 915,000, avg = 9,150.0000
    let b1 = apply_moving_average_trade(
        pos,
        InvestmentTradeType::Buy,
        Some(Decimal::from(100)),
        Some(Decimal::from(9_000)),
        None,
        Decimal::from(15_000),
    )
    .unwrap();
    pos = b1.next_position;
    assert_eq!(pos.total_units, Decimal::from(100));
    assert_eq!(pos.total_cost_basis, Decimal::from(915_000));
    assert_eq!(pos.average_buy_price, Decimal::from(9_150));

    // 2. Buy 100 units @ Rp 11,000 + Rp 15,000 fee -> units = 200, cost = 2,030,000, avg = 10,150.0000
    let b2 = apply_moving_average_trade(
        pos,
        InvestmentTradeType::Buy,
        Some(Decimal::from(100)),
        Some(Decimal::from(11_000)),
        None,
        Decimal::from(15_000),
    )
    .unwrap();
    pos = b2.next_position;
    assert_eq!(pos.total_units, Decimal::from(200));
    assert_eq!(pos.total_cost_basis, Decimal::from(2_030_000));
    assert_eq!(pos.average_buy_price, Decimal::from(10_150));

    // 3. Partial Sell 80 units @ Rp 12,000 - Rp 20,000 fee:
    //    Net proceeds = 940,000; Cost of sold = 80 * 10,150 = 812,000; Realized PnL = +128,000!
    //    Remaining = 120 units, cost basis = 1,218,000, avg = 10,150.0000!
    let s1 = apply_moving_average_trade(
        pos,
        InvestmentTradeType::Sell,
        Some(Decimal::from(80)),
        Some(Decimal::from(12_000)),
        None,
        Decimal::from(20_000),
    )
    .unwrap();
    pos = s1.next_position;
    assert_eq!(s1.realized_pnl_delta, Decimal::from(128_000));
    assert_eq!(pos.total_units, Decimal::from(120));
    assert_eq!(pos.total_cost_basis, Decimal::from(1_218_000));
    assert_eq!(pos.average_buy_price, Decimal::from(10_150));
    assert_eq!(pos.realized_pnl, Decimal::from(128_000));

    // 4. Oversell (121 > 120 units) strictly rejected with InsufficientUnits
    let err = apply_moving_average_trade(
        pos,
        InvestmentTradeType::Sell,
        Some(Decimal::from(121)),
        Some(Decimal::from(12_000)),
        None,
        Decimal::ZERO,
    )
    .unwrap_err();
    assert_eq!(err, MovingAverageError::InsufficientUnits);

    // 5. Dividend Rp 50,000 - Rp 5,000 tax -> +45,000 dividends, units unchanged
    let div = apply_moving_average_trade(
        pos,
        InvestmentTradeType::Dividend,
        None,
        None,
        Some(Decimal::from(50_000)),
        Decimal::from(5_000),
    )
    .unwrap();
    pos = div.next_position;
    assert_eq!(pos.total_dividends, Decimal::from(45_000));
    assert_eq!(pos.total_units, Decimal::from(120));

    // 6. Full exit consumes exact remaining cost basis with 0 rounding dust
    let s2 = apply_moving_average_trade(
        pos,
        InvestmentTradeType::Sell,
        Some(Decimal::from(120)),
        Some(Decimal::from(10_000)),
        None,
        Decimal::ZERO,
    )
    .unwrap();
    assert_eq!(s2.next_position.total_units, Decimal::ZERO);
    assert_eq!(s2.next_position.total_cost_basis, Decimal::ZERO);
    assert_eq!(s2.next_position.average_buy_price, Decimal::ZERO);
    assert_eq!(s2.realized_pnl_delta, Decimal::from(-18_000));

    // 7. Spot gold exact troy-ounce conversion check (zero floats)
    let gold_idr = gold_oz_usd_to_gram_idr(Decimal::from(2_650), Decimal::from(16_000));
    assert_eq!(gold_idr, Decimal::from_str_exact("1363191.6545").unwrap());
}

#[derive(Clone)]
struct MockMarketServerState {
    hits: Arc<AtomicUsize>,
    fail_all: Arc<std::sync::atomic::AtomicBool>,
}

async fn mock_yahoo(
    State(st): State<MockMarketServerState>,
    AxumPath(symbol): AxumPath<String>,
) -> (StatusCode, Json<Value>) {
    st.hits.fetch_add(1, Ordering::SeqCst);
    if st.fail_all.load(Ordering::SeqCst) {
        return (
            StatusCode::TOO_MANY_REQUESTS,
            Json(json!({ "error": "rate_limited" })),
        );
    }
    let price = match symbol.as_str() {
        "USDIDR=X" => json!(16000),
        "BBCA.JK" => json!(9850),
        "AAPL" => json!(225.5),
        "GC=F" => json!(2650),
        _ => return (StatusCode::NOT_FOUND, Json(json!({}))),
    };
    (
        StatusCode::OK,
        Json(json!({
            "chart": {
                "result": [{
                    "meta": {
                        "regularMarketPrice": price
                    }
                }]
            }
        })),
    )
}

async fn mock_coingecko(State(st): State<MockMarketServerState>) -> (StatusCode, Json<Value>) {
    st.hits.fetch_add(1, Ordering::SeqCst);
    if st.fail_all.load(Ordering::SeqCst) {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({ "error": "down" })),
        );
    }
    (
        StatusCode::OK,
        Json(json!({
            "bitcoin": { "idr": 1500000000 }
        })),
    )
}

#[tokio::test]
async fn market_sync_worker_real_http_fail_open_and_zero_user_api_calls() {
    // 1. Boot local mock HTTP server simulating Yahoo Finance & CoinGecko APIs
    let api_hits = Arc::new(AtomicUsize::new(0));
    let fail_all = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let server_state = MockMarketServerState {
        hits: api_hits.clone(),
        fail_all: fail_all.clone(),
    };
    let mock_router = Router::new()
        .route("/yahoo/{symbol}", get(mock_yahoo))
        .route("/coingecko", get(mock_coingecko))
        .with_state(server_state);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server_handle = tokio::spawn(async move {
        let _ = axum::serve(listener, mock_router).await;
    });

    let ws_id = Uuid::now_v7();
    let owner_id = Uuid::now_v7();
    let viewer_id = Uuid::now_v7();
    let secret = SecretString::from("fin404-jwt-secret-key-at-least-32-characters!!");

    let store = MockInvStore::default();
    let owner_token = store.grant(owner_id, ws_id, WorkspaceRole::Owner);
    let viewer_token = store.grant(viewer_id, ws_id, WorkspaceRole::Viewer);
    let rdn_id = store.seed_account(50_000_000);

    let cache = HybridCache::l1_only();
    let uc = InvestmentUsecase::new(store.clone(), cache.clone());
    let app = investment_routes(
        uc,
        AuthGuardState {
            jwt_access_secret: secret,
            cache: cache.clone(),
        },
        WorkspaceGuardState {
            resolver: store.clone(),
            cache: cache.clone(),
        },
    );

    // 2. Create 5 diverse assets: IDX Stock, US Stock, Crypto BTC, Spot Gold, and Manual SBN
    let create_asset = |payload: Value| {
        let app = app.clone();
        let tok = owner_token.clone();
        async move {
            let resp = app
                .oneshot(
                    Request::builder()
                        .method(Method::POST)
                        .uri("/api/v1/investments/assets")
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

    let bbca_id = create_asset(json!({
        "name": "Bank Central Asia",
        "assetClass": "STOCK",
        "pricingMode": "AUTO_TICKER",
        "tickerSymbol": "IDX:BBCA"
    }))
    .await;
    let aapl_id = create_asset(json!({
        "name": "Apple Inc",
        "assetClass": "STOCK",
        "pricingMode": "AUTO_TICKER",
        "tickerSymbol": "US:AAPL"
    }))
    .await;
    let btc_id = create_asset(json!({
        "name": "Bitcoin",
        "assetClass": "CRYPTO",
        "pricingMode": "AUTO_TICKER",
        "tickerSymbol": "CRYPTO:BTC"
    }))
    .await;
    let gold_id = create_asset(json!({
        "name": "Emas Antam",
        "assetClass": "GOLD",
        "pricingMode": "AUTO_TICKER",
        "tickerSymbol": "METAL:XAU_GRAM_IDR"
    }))
    .await;
    let _sbn_id = create_asset(json!({
        "name": "SBN ORI026",
        "assetClass": "BOND_SBN",
        "pricingMode": "MANUAL",
        "manualMarketPrice": "1000000"
    }))
    .await;

    // 3. Record BUY trades with settlement account deduction + fractional 8-dp crypto units
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri(format!("/api/v1/investments/assets/{bbca_id}/trades"))
                .header(AUTHORIZATION, format!("Bearer {owner_token}"))
                .header(HEADER_WORKSPACE_ID, ws_id.to_string())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "tradeType": "BUY",
                        "tradeDate": "2026-10-01",
                        "units": "1000",
                        "pricePerUnit": "9000",
                        "feeAmount": "15000",
                        "settlementAccountId": rdn_id
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::CREATED);
    // RDN balance reduced atomically by 9,015,000 -> 40,985,000
    assert_eq!(store.account_balance(rdn_id), Decimal::from(40_985_000));

    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri(format!("/api/v1/investments/assets/{btc_id}/trades"))
                .header(AUTHORIZATION, format!("Bearer {owner_token}"))
                .header(HEADER_WORKSPACE_ID, ws_id.to_string())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "tradeType": "BUY",
                        "tradeDate": "2026-10-02",
                        "units": "0.01000000",
                        "pricePerUnit": "1400000000",
                        "feeAmount": "0"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::CREATED);

    // Oversell rejected with 422 INSUFFICIENT_INVESTMENT_UNITS
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri(format!("/api/v1/investments/assets/{bbca_id}/trades"))
                .header(AUTHORIZATION, format!("Bearer {owner_token}"))
                .header(HEADER_WORKSPACE_ID, ws_id.to_string())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "tradeType": "SELL",
                        "tradeDate": "2026-10-05",
                        "units": "2000",
                        "pricePerUnit": "9850"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        json_body(resp).await["status"],
        "INSUFFICIENT_INVESTMENT_UNITS"
    );

    // 4. Run 1 background sync cycle against mock Yahoo + CoinGecko server
    let yahoo = YahooFinanceClient::with_base_url(&format!("http://{addr}/yahoo")).unwrap();
    let coingecko =
        CoinGeckoClient::with_endpoint_url(&format!("http://{addr}/coingecko")).unwrap();
    let fetcher = PublicMarketPriceFetcher::with_clients(yahoo, coingecko);
    let sync_svc = MarketPriceSyncService::new(store.clone(), fetcher, cache);

    let report = sync_svc.sync_once(OffsetDateTime::now_utc()).await.unwrap();
    assert_eq!(report.updated_count, 5); // FX:USDIDR + IDX:BBCA + US:AAPL + METAL:XAU_GRAM_IDR + CRYPTO:BTC
    assert_eq!(report.error_count, 0);
    assert_eq!(report.cached_snapshot_size, 5);

    let hits_after_sync = api_hits.load(Ordering::SeqCst);
    assert!(hits_after_sync > 0);

    // 5. AC #2: 100 consecutive user portfolio reads make ZERO calls to Yahoo/CoinGecko!
    for _ in 0..100 {
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::GET)
                    .uri("/api/v1/investments")
                    .header(AUTHORIZATION, format!("Bearer {viewer_token}"))
                    .header(HEADER_WORKSPACE_ID, ws_id.to_string())
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
    }
    assert_eq!(
        api_hits.load(Ordering::SeqCst),
        hits_after_sync,
        "HTTP user reads MUST NEVER hit Yahoo or CoinGecko directly!"
    );

    // Verify exact cached valuation math for BBCA, AAPL, BTC, and Spot Gold
    let port_json = json_body(
        app.clone()
            .oneshot(
                Request::builder()
                    .method(Method::GET)
                    .uri("/api/v1/investments")
                    .header(AUTHORIZATION, format!("Bearer {owner_token}"))
                    .header(HEADER_WORKSPACE_ID, ws_id.to_string())
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    let assets = port_json["data"]["assets"].as_array().unwrap();
    let bbca_val = assets
        .iter()
        .find(|a| a["id"] == bbca_id.to_string())
        .unwrap();
    assert_eq!(bbca_val["priceSource"], "CACHED_TICKER");
    assert_eq!(
        Decimal::from_str_exact(bbca_val["marketValue"].as_str().unwrap()).unwrap(),
        Decimal::from(9_850_000) // 1000 * 9850
    );
    assert_eq!(
        Decimal::from_str_exact(bbca_val["unrealizedPnl"].as_str().unwrap()).unwrap(),
        Decimal::from(835_000) // 9,850,000 - 9,015,000
    );

    let aapl_val = assets
        .iter()
        .find(|a| a["id"] == aapl_id.to_string())
        .unwrap();
    assert_eq!(
        Decimal::from_str_exact(aapl_val["currentUnitPrice"].as_str().unwrap()).unwrap(),
        Decimal::from(3_608_000) // 225.5 * 16,000
    );

    let gold_val = assets
        .iter()
        .find(|a| a["id"] == gold_id.to_string())
        .unwrap();
    assert_eq!(
        Decimal::from_str_exact(gold_val["currentUnitPrice"].as_str().unwrap()).unwrap(),
        Decimal::from_str_exact("1363191.6545").unwrap()
    );

    // 6. Fail-Open Resilience: external APIs return 429/503 -> sync preserves cached prices!
    fail_all.store(true, Ordering::SeqCst);
    let fail_report = sync_svc.sync_once(OffsetDateTime::now_utc()).await.unwrap();
    assert_eq!(fail_report.updated_count, 0);
    assert!(fail_report.error_count > 0);
    assert_eq!(fail_report.cached_snapshot_size, 5); // All 5 last-known prices preserved!

    let resilient_resp = app
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri(format!("/api/v1/investments/assets/{bbca_id}"))
                .header(AUTHORIZATION, format!("Bearer {owner_token}"))
                .header(HEADER_WORKSPACE_ID, ws_id.to_string())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resilient_resp.status(), StatusCode::OK);
    let detail_json = json_body(resilient_resp).await;
    assert_eq!(
        Decimal::from_str_exact(
            detail_json["data"]["valuation"]["marketValue"]
                .as_str()
                .unwrap()
        )
        .unwrap(),
        Decimal::from(9_850_000)
    );
    assert_eq!(
        detail_json["data"]["transactions"]
            .as_array()
            .unwrap()
            .len(),
        1
    );

    server_handle.abort();
}

#[tokio::test]
async fn live_postgres_fin_404_investments_atomic_settlement_and_sync_e2e() {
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
        .expect("run migrations for FIN-404 E2E");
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
            "fin-404-e2e-jwt-secret-key-at-least-32-chars!!".to_string(),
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

    let email = format!("fin404_{}@example.com", Uuid::now_v7());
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
                            "fullName": "FIN 404 Tester",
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
                            "institutionCode": "BCA",
                            "name": "RDN BCA",
                            "accountType": "INVESTMENT_CASH",
                            "openingBalance": "20000000.00",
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

    let asset = json_body(
        app.clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/v1/investments/assets")
                    .header(AUTHORIZATION, format!("Bearer {token}"))
                    .header(HEADER_WORKSPACE_ID, &ws_id)
                    .header(CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        json!({
                            "name": "BBCA",
                            "assetClass": "STOCK",
                            "pricingMode": "AUTO_TICKER",
                            "tickerSymbol": "IDX:BBCA",
                            "manualMarketPrice": "9800.00"
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    let asset_id = asset["data"]["id"].as_str().unwrap().to_string();

    let buy_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri(format!("/api/v1/investments/assets/{asset_id}/trades"))
                .header(AUTHORIZATION, format!("Bearer {token}"))
                .header(HEADER_WORKSPACE_ID, &ws_id)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "tradeType": "BUY",
                        "tradeDate": "2026-10-05",
                        "units": "1000",
                        "pricePerUnit": "9000.00",
                        "feeAmount": "15000.00",
                        "settlementAccountId": acct_id
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(buy_resp.status(), StatusCode::CREATED);
    let buy_json = json_body(buy_resp).await;
    assert!(buy_json["data"]["transaction"]["linkedCashTxId"].is_string());

    // Confirm RDN BCA cached_balance dropped atomically from 20,000,000 to 10,985,000!
    let acct_after = json_body(
        app.oneshot(
            Request::builder()
                .method(Method::GET)
                .uri(format!("/api/v1/accounts/{acct_id}"))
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
        Decimal::from_str_exact(acct_after["data"]["cachedBalance"].as_str().unwrap()).unwrap(),
        Decimal::from(10_985_000)
    );
}
