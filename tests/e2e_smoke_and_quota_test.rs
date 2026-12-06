//! FIN-504 Production Hardening, OpenAPI 3.1 Parity & Zero-Upstash-Quota E2E Audit:
//! 1. Spins up a real TCP mock Redis RESP2 server, wires a genuine `UpstashRedis` + `HybridCache`,
//!    and proves **100 consecutive hot HTTP `GET` requests consume exactly 0 Upstash Redis commands**.
//! 2. Verifies `docs/openapi.json` is valid OpenAPI 3.1.0, covers 100% of `ErrorReason` variants
//!    from `src/pkg/error/reason.rs`, and covers 100% of HTTP routes registered in `src/modules/*/handler/http.rs`.
//! 3. Verifies `Dockerfile` and `.dockerignore` production hardening invariants (cargo-chef,
//!    distroless static runtime, non-root user, zero baked secrets/PDFs).

use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    fs,
    path::Path,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Mutex,
    },
};

use axum::{
    body::{to_bytes, Body},
    http::{header::AUTHORIZATION, Method, Request, StatusCode},
    routing::get,
    Json, Router,
};
use rust_decimal::Decimal;
use secrecy::SecretString;
use serde_json::{json, Value};
use time::{Date, Month, OffsetDateTime};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
};
use tower::ServiceExt;
use uuid::Uuid;
use velo_backend::{
    domain::{
        account::{Account, AccountReconciliation, AccountType},
        common::WorkspaceRole,
        investment::{
            AssetClass, InvestmentAsset, InvestmentTransaction, MarketProvider, MarketTickerQuote,
            PricingMode,
        },
    },
    modules::{
        account::{
            handler::http::routes as account_routes,
            ports::{AccountStore, NewAccountRecord, NewReconciliationRecord, UpdateAccountPatch},
            usecase::AccountUsecase,
        },
        investment::{
            handler::http::routes as investment_routes,
            ports::{
                InvestmentStore, NewInvestmentAssetRecord, RecordTradeCommand,
                UpdateInvestmentAssetPatch,
            },
            usecase::InvestmentUsecase,
        },
    },
    pkg::{
        cache::{HybridCache, UpstashRedis},
        constants::{
            CACHE_KEY_MARKET_PRICES_SNAPSHOT, HEADER_WORKSPACE_ID, MARKET_PRICES_CACHE_TTL_SECS,
            MARKET_PRICES_L1_TTL_SECS,
        },
        error::{AppError, AppResult},
        market_data::MarketPriceSnapshot,
        middleware::{
            auth_guard::AuthGuardState,
            workspace_guard::{
                ResolvedWorkspaceMembership, WorkspaceGuardState, WorkspaceMembershipResolver,
            },
        },
        security::jwt::issue_access_token,
    },
};

// ============================================================================
// Minimal In-Process Mock Redis RESP2 TCP Server (Exact L2 Command Counter)
// ============================================================================

async fn read_resp_command<R: AsyncBufReadExt + Unpin>(reader: &mut R) -> Option<Vec<String>> {
    let mut header = String::new();
    let n = reader.read_line(&mut header).await.ok()?;
    if n == 0 {
        return None;
    }
    let trimmed = header.trim_end_matches(['\r', '\n']);
    let Some(count_str) = trimmed.strip_prefix('*') else {
        // Inline command fallback (e.g. `PING\r\n`)
        return Some(trimmed.split_whitespace().map(ToOwned::to_owned).collect());
    };
    let arg_count: usize = count_str.parse().ok()?;
    let mut args = Vec::with_capacity(arg_count);
    for _ in 0..arg_count {
        let mut len_line = String::new();
        reader.read_line(&mut len_line).await.ok()?;
        let len: usize = len_line
            .trim_end_matches(['\r', '\n'])
            .strip_prefix('$')?
            .parse()
            .ok()?;
        let mut buf = vec![0_u8; len + 2];
        reader.read_exact(&mut buf).await.ok()?;
        buf.truncate(len);
        args.push(String::from_utf8_lossy(&buf).into_owned());
    }
    Some(args)
}

async fn start_mock_redis_server() -> (u16, Arc<AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let command_counter = Arc::new(AtomicUsize::new(0));
    let kv: Arc<Mutex<HashMap<String, String>>> = Arc::new(Mutex::new(HashMap::new()));

    let counter_clone = command_counter.clone();
    tokio::spawn(async move {
        while let Ok((socket, _)) = listener.accept().await {
            let counter = counter_clone.clone();
            let store = kv.clone();
            tokio::spawn(async move {
                let (read_half, mut write_half) = socket.into_split();
                let mut reader = BufReader::new(read_half);
                while let Some(args) = read_resp_command(&mut reader).await {
                    let Some(cmd) = args.first().map(|s| s.to_ascii_uppercase()) else {
                        break;
                    };
                    let reply: Vec<u8> = match cmd.as_str() {
                        "PING" => b"+PONG\r\n".to_vec(),
                        "CLIENT" => b"+OK\r\n".to_vec(),
                        "GET" => {
                            counter.fetch_add(1, Ordering::SeqCst);
                            let key = args.get(1).cloned().unwrap_or_default();
                            match store.lock().unwrap().get(&key).cloned() {
                                Some(val) => format!("${}\r\n{val}\r\n", val.len()).into_bytes(),
                                None => b"$-1\r\n".to_vec(),
                            }
                        }
                        "SETEX" => {
                            counter.fetch_add(1, Ordering::SeqCst);
                            if args.len() >= 4 {
                                store
                                    .lock()
                                    .unwrap()
                                    .insert(args[1].clone(), args[3].clone());
                            }
                            b"+OK\r\n".to_vec()
                        }
                        "SET" => {
                            counter.fetch_add(1, Ordering::SeqCst);
                            if args.len() >= 3 {
                                store
                                    .lock()
                                    .unwrap()
                                    .insert(args[1].clone(), args[2].clone());
                            }
                            b"+OK\r\n".to_vec()
                        }
                        "DEL" => {
                            counter.fetch_add(1, Ordering::SeqCst);
                            let removed = args
                                .get(1)
                                .and_then(|k| store.lock().unwrap().remove(k))
                                .is_some();
                            format!(":{}\r\n", usize::from(removed)).into_bytes()
                        }
                        _ => {
                            counter.fetch_add(1, Ordering::SeqCst);
                            b"+OK\r\n".to_vec()
                        }
                    };
                    if write_half.write_all(&reply).await.is_err() {
                        break;
                    }
                }
            });
        }
    });

    (port, command_counter)
}

// ============================================================================
// Lightweight In-Memory Stores for 100-GET Quota Audit Router
// ============================================================================

#[derive(Clone)]
struct StaticMembershipResolver {
    membership: ResolvedWorkspaceMembership,
}

impl WorkspaceMembershipResolver for StaticMembershipResolver {
    async fn resolve_membership(
        &self,
        _user_id: Uuid,
        workspace_id: Uuid,
    ) -> AppResult<Option<ResolvedWorkspaceMembership>> {
        Ok((workspace_id == self.membership.workspace_id).then(|| self.membership.clone()))
    }

    async fn resolve_default_membership(
        &self,
        _user_id: Uuid,
    ) -> AppResult<Option<ResolvedWorkspaceMembership>> {
        Ok(Some(self.membership.clone()))
    }
}

#[derive(Clone)]
struct StubAccountStore {
    accounts: Vec<Account>,
}

impl AccountStore for StubAccountStore {
    async fn institution_exists(&self, _: &str) -> AppResult<bool> {
        Ok(true)
    }
    async fn create_account(&self, _: NewAccountRecord) -> AppResult<Account> {
        Err(AppError::internal("unused in quota smoke test"))
    }
    async fn list_accounts(
        &self,
        _: Uuid,
        _: bool,
        _: Option<AccountType>,
    ) -> AppResult<Vec<Account>> {
        Ok(self.accounts.clone())
    }
    async fn find_account_by_id(&self, _: Uuid, _: Uuid) -> AppResult<Option<Account>> {
        Ok(self.accounts.first().cloned())
    }
    async fn update_account(&self, _: Uuid, _: Uuid, _: UpdateAccountPatch) -> AppResult<Account> {
        Err(AppError::internal("unused in quota smoke test"))
    }
    async fn count_active_child_pockets(&self, _: Uuid, _: Uuid) -> AppResult<i64> {
        Ok(0)
    }
    async fn archive_account(&self, _: Uuid, _: Uuid) -> AppResult<()> {
        Ok(())
    }
    async fn create_reconciliation(
        &self,
        _: NewReconciliationRecord,
    ) -> AppResult<AccountReconciliation> {
        Err(AppError::internal("unused in quota smoke test"))
    }
    async fn list_reconciliations(
        &self,
        _: Uuid,
        _: Uuid,
    ) -> AppResult<Vec<AccountReconciliation>> {
        Ok(Vec::new())
    }
}

#[derive(Clone)]
struct StubInvestmentStore {
    assets: Vec<InvestmentAsset>,
}

impl InvestmentStore for StubInvestmentStore {
    async fn create_asset(&self, _: NewInvestmentAssetRecord) -> AppResult<InvestmentAsset> {
        Err(AppError::internal("unused in quota smoke test"))
    }
    async fn list_assets(&self, _: Uuid, _: bool) -> AppResult<Vec<InvestmentAsset>> {
        Ok(self.assets.clone())
    }
    async fn find_asset_by_id(&self, _: Uuid, _: Uuid) -> AppResult<Option<InvestmentAsset>> {
        Ok(self.assets.first().cloned())
    }
    async fn update_asset(
        &self,
        _: Uuid,
        _: Uuid,
        _: UpdateInvestmentAssetPatch,
    ) -> AppResult<InvestmentAsset> {
        Err(AppError::internal("unused in quota smoke test"))
    }
    async fn archive_asset(&self, _: Uuid, _: Uuid) -> AppResult<bool> {
        Ok(true)
    }
    async fn list_asset_transactions(
        &self,
        _: Uuid,
        _: Uuid,
    ) -> AppResult<Vec<InvestmentTransaction>> {
        Ok(Vec::new())
    }
    async fn record_trade_atomic(
        &self,
        _: RecordTradeCommand,
    ) -> AppResult<(InvestmentTransaction, InvestmentAsset)> {
        Err(AppError::internal("unused in quota smoke test"))
    }
    async fn list_ticker_quotes(&self, _: &[String]) -> AppResult<Vec<MarketTickerQuote>> {
        Ok(Vec::new())
    }
}

#[tokio::test]
async fn zero_upstash_redis_commands_across_100_consecutive_get_requests() {
    let (redis_port, l2_commands) = start_mock_redis_server().await;
    let redis_url = SecretString::from(format!("redis://127.0.0.1:{redis_port}"));
    let l2 = UpstashRedis::connect(&redis_url).await.unwrap();
    let cache = HybridCache::new(l2);
    assert!(cache.is_l2_enabled());
    assert!(cache.ping_l2().await.unwrap());

    // Simulate background 30-min market sync publishing 1 JSON snapshot (proves counter tracks real L2 calls)
    let now = OffsetDateTime::now_utc();
    let mut quotes = BTreeMap::new();
    quotes.insert(
        "IDX:BBCA".to_string(),
        MarketTickerQuote {
            symbol: "IDX:BBCA".to_string(),
            provider: MarketProvider::Yahoo,
            quote_currency: "IDR".to_string(),
            price_in_quote: Decimal::new(10_000, 0),
            price_in_idr: Decimal::new(10_000, 0),
            fetched_at: now,
            last_error: None,
        },
    );
    let snapshot = MarketPriceSnapshot {
        synced_at: now,
        quotes,
    };
    cache
        .set_cached_json_split_ttl(
            CACHE_KEY_MARKET_PRICES_SNAPSHOT,
            &snapshot,
            MARKET_PRICES_L1_TTL_SECS,
            MARKET_PRICES_CACHE_TTL_SECS,
        )
        .await;
    assert_eq!(
        l2_commands.load(Ordering::SeqCst),
        1,
        "Expected exactly 1 SETEX command when background sync writes market snapshot to L2"
    );

    let ws_id = Uuid::now_v7();
    let user_id = Uuid::now_v7();
    let jwt_secret = SecretString::from("fin-504-quota-audit-secret-at-least-32-chars".to_string());
    let token =
        issue_access_token(user_id, Uuid::now_v7(), "audit@velo.test", &jwt_secret, 900).unwrap();

    let auth_guard = AuthGuardState {
        jwt_access_secret: jwt_secret,
        cache: cache.clone(),
    };
    let ws_guard = WorkspaceGuardState {
        resolver: StaticMembershipResolver {
            membership: ResolvedWorkspaceMembership {
                workspace_id: ws_id,
                base_currency: "IDR".to_string(),
                role: WorkspaceRole::Owner,
            },
        },
        cache: cache.clone(),
    };

    let account_uc = AccountUsecase::new(StubAccountStore {
        accounts: vec![Account {
            id: Uuid::now_v7(),
            workspace_id: ws_id,
            institution_code: "BCA".to_string(),
            parent_account_id: None,
            name: "BCA Main".to_string(),
            account_type: AccountType::Bank,
            account_number_clean: Some("1234567890".to_string()),
            account_holder_name: Some("Audit User".to_string()),
            opening_balance: Decimal::new(15_000_000, 0),
            opening_balance_date: Date::from_calendar_date(2026, Month::January, 1).unwrap(),
            cached_balance: Decimal::new(15_000_000, 0),
            credit_limit: None,
            notes: None,
            is_active: true,
            created_at: now,
            updated_at: now,
            deleted_at: None,
        }],
    });
    let investment_uc = InvestmentUsecase::new(
        StubInvestmentStore {
            assets: vec![InvestmentAsset {
                id: Uuid::now_v7(),
                workspace_id: ws_id,
                created_by: user_id,
                name: "Bank Central Asia".to_string(),
                asset_class: AssetClass::Stock,
                pricing_mode: PricingMode::AutoTicker,
                ticker_symbol: Some("IDX:BBCA".to_string()),
                manual_market_price: None,
                total_units: Decimal::new(1_000, 0),
                total_cost_basis: Decimal::new(9_000_000, 0),
                average_buy_price: Decimal::new(9_000, 0),
                realized_pnl: Decimal::ZERO,
                total_dividends: Decimal::ZERO,
                notes: None,
                archived_at: None,
                created_at: now,
                updated_at: now,
            }],
        },
        cache,
    );

    let app = Router::new()
        .route("/health", get(|| async { Json(json!({ "status": "OK" })) }))
        .merge(account_routes(
            account_uc,
            auth_guard.clone(),
            ws_guard.clone(),
        ))
        .merge(investment_routes(investment_uc, auth_guard, ws_guard));

    // Reset L2 counter BEFORE running 100 consecutive hot GET requests
    l2_commands.store(0, Ordering::SeqCst);

    let paths = [
        "/health",
        "/api/v1/accounts",
        "/api/v1/investments",
        "/api/v1/accounts",
        "/api/v1/investments",
    ];

    for i in 0..100_usize {
        let uri = paths[i % paths.len()];
        let req = Request::builder()
            .method(Method::GET)
            .uri(uri)
            .header(AUTHORIZATION, format!("Bearer {token}"))
            .header(HEADER_WORKSPACE_ID, ws_id.to_string())
            .body(Body::empty())
            .unwrap();

        let resp = app.clone().oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK, "GET #{i} ({uri}) failed");

        if uri == "/api/v1/investments" && i == 2 {
            // Confirm investment valuation really used our L1 cached IDX:BBCA price (1,000 * 10,000 = 10,000,000)
            let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
            let body: Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(body["data"]["summary"]["totalMarketValue"], "10000000");
        }
    }

    assert_eq!(
        l2_commands.load(Ordering::SeqCst),
        0,
        "100 consecutive hot GET requests MUST consume 0 Upstash Redis L2 commands!"
    );
}

fn pascal_to_screaming_snake(input: &str) -> String {
    let mut out = String::with_capacity(input.len() + 8);
    for (idx, ch) in input.chars().enumerate() {
        if ch.is_ascii_uppercase() && idx > 0 {
            out.push('_');
        }
        out.push(ch.to_ascii_uppercase());
    }
    out
}

#[test]
fn openapi_spec_and_production_hardening_contract_audit() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));

    // 1. Parse and validate OpenAPI 3.1.0 specification
    let openapi_raw = fs::read_to_string(root.join("docs/openapi.json")).unwrap();
    let openapi: Value = serde_json::from_str(&openapi_raw).unwrap();
    assert_eq!(openapi["openapi"], "3.1.0");

    // 2. Verify 100% parity between Rust `ErrorReason` variants and OpenAPI `ErrorReason.enum`
    let reason_src = fs::read_to_string(root.join("src/pkg/error/reason.rs")).unwrap();
    let mut in_error_enum = false;
    let mut rust_reasons = BTreeSet::new();
    for line in reason_src.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("pub enum ErrorReason") {
            in_error_enum = true;
            continue;
        }
        if in_error_enum {
            if trimmed == "}" {
                break;
            }
            if trimmed.is_empty() || trimmed.starts_with("//") {
                continue;
            }
            let variant = trimmed.trim_end_matches(',').trim();
            if !variant.is_empty() {
                rust_reasons.insert(pascal_to_screaming_snake(variant));
            }
        }
    }
    assert!(
        rust_reasons.len() >= 45,
        "Expected all ErrorReason variants parsed"
    );

    let openapi_reasons: BTreeSet<String> = openapi["components"]["schemas"]["ErrorReason"]["enum"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_string())
        .collect();
    assert_eq!(
        rust_reasons, openapi_reasons,
        "docs/openapi.json ErrorReason enum drifted from src/pkg/error/reason.rs!"
    );

    // 3. Verify 100% of HTTP routes registered in `src/modules/*/handler/http.rs` exist in OpenAPI `paths`
    let openapi_paths: BTreeSet<String> = openapi["paths"]
        .as_object()
        .unwrap()
        .keys()
        .cloned()
        .collect();

    let mut rust_routes = BTreeSet::new();
    for entry in fs::read_dir(root.join("src/modules")).unwrap() {
        let path = entry.unwrap().path().join("handler/http.rs");
        if !path.exists() {
            continue;
        }
        let content = fs::read_to_string(&path).unwrap();
        for segment in content.split('"').skip(1).step_by(2) {
            if segment == "/health" || segment == "/health/ready" || segment.starts_with("/api/v1/")
            {
                rust_routes.insert(segment.to_string());
            }
        }
    }

    let missing_from_openapi: Vec<_> = rust_routes.difference(&openapi_paths).cloned().collect();
    assert!(
        missing_from_openapi.is_empty(),
        "Routes missing from docs/openapi.json: {missing_from_openapi:?}"
    );
    assert!(
        openapi_paths.len() >= 55,
        "Expected >= 55 documented API paths, found {}",
        openapi_paths.len()
    );

    // 4. Verify Dockerfile production hardening invariants
    let dockerfile = fs::read_to_string(root.join("Dockerfile")).unwrap();
    assert!(
        dockerfile.contains("cargo-chef"),
        "Dockerfile must use cargo-chef"
    );
    assert!(
        dockerfile.contains("gcr.io/distroless/static-debian12:nonroot"),
        "Dockerfile must use distroless nonroot runtime"
    );
    assert!(
        dockerfile.contains("USER nonroot:nonroot"),
        "Dockerfile must run as nonroot user"
    );
    assert!(
        dockerfile.contains("target-feature=+crt-static"),
        "Dockerfile must build static musl binary for distroless/static"
    );
    assert!(
        !dockerfile.contains("COPY .env"),
        "Dockerfile must NEVER copy .env secrets"
    );

    // 5. Verify .dockerignore excludes secrets, target, and bank statement PDFs
    let dockerignore = fs::read_to_string(root.join(".dockerignore")).unwrap();
    assert!(dockerignore.contains(".env"));
    assert!(dockerignore.contains("target/"));
    assert!(dockerignore.contains("*.pdf"));
}
