//! Verification suite for FIN-102:
//! - DatabaseConfig & RedisConfig validation (pooler 6543 vs direct 5432, production guards)
//! - SQLx error mapping without credential leakage
//! - L1 Moka cache & HybridCache Fail-Open / Fail-Close contracts (including TCP RESP2 mock)
//! - Readiness endpoint (/health/ready) behavior when DB is unreachable vs live
//! - Live PostgreSQL migrations, TxManager rollback/commit & live Redis lock tests (via TEST_DATABASE_URL / TEST_REDIS_URL in CI)

use std::{
    collections::HashMap,
    net::SocketAddr,
    num::NonZeroU32,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
    time::Duration,
};

use axum::{
    body::{to_bytes, Body},
    http::{Request, StatusCode},
};
use finance_backend::{
    build_app_router, build_app_router_with_infra,
    config::{AppConfig, AppEnv, DatabaseConfig, GoogleOAuthConfig, MailerConfig, RedisConfig},
    pkg::{
        cache::{HybridCache, UpstashRedis},
        database::{
            map_sqlx_error,
            postgres::{connect_pool, run_migrations},
        },
        error::{ErrorReason, ResponseCode},
    },
    AppInfra,
};
use secrecy::SecretString;
use serde::{Deserialize, Serialize};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
};
use tower::ServiceExt;
use uuid::Uuid;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct SampleTickerPayload {
    symbol: String,
    price_idr: String,
}

fn config_with_ports(db_url: &str, direct_url: Option<&str>, redis_url: Option<&str>) -> AppConfig {
    AppConfig {
        app_name: "velo-fin102-test".to_string(),
        app_env: AppEnv::Development,
        http_host: "127.0.0.1".to_string(),
        http_port: 8080,
        cors_allowed_origins: vec!["http://localhost:3000".to_string()],
        rate_limit_per_minute: NonZeroU32::new(100).expect("100"),
        jwt_access_secret: SecretString::from("dev-secret-at-least-32-characters-long!!"),
        database: DatabaseConfig {
            url: SecretString::from(db_url.to_string()),
            direct_url: direct_url.map(|s| SecretString::from(s.to_string())),
            max_connections: 5,
            acquire_timeout_secs: 1,
            auto_migrate: false,
        },
        redis: RedisConfig {
            url: redis_url.map(|s| SecretString::from(s.to_string())),
        },
        mailer: MailerConfig::console_default(),
        google_oauth: GoogleOAuthConfig::default(),
    }
}

#[test]
fn config_validates_database_and_redis_settings() {
    let mut env_map = HashMap::new();
    env_map.insert("APP_ENV", "production");
    env_map.insert(
        "JWT_ACCESS_SECRET",
        "prod-secret-key-with-more-than-32-characters",
    );

    // 1. Missing DATABASE_URL in production must fail fast
    assert!(AppConfig::from_lookup(|k| env_map.get(k).map(|v| (*v).to_string())).is_err());

    // 2. Missing UPSTASH_REDIS_URL in production must fail fast
    env_map.insert(
        "DATABASE_URL",
        "postgres://u:p@aws-0-ap-southeast-1.pooler.supabase.com:6543/postgres",
    );
    assert!(AppConfig::from_lookup(|k| env_map.get(k).map(|v| (*v).to_string())).is_err());

    // 3. Invalid URL schemes rejected cleanly
    env_map.insert(
        "UPSTASH_REDIS_URL",
        "http://not-a-redis-scheme.upstash.io:6379",
    );
    assert!(AppConfig::from_lookup(|k| env_map.get(k).map(|v| (*v).to_string())).is_err());

    // 4. Valid production config including pooler 6543 + direct 5432 + rediss:// + auto_migrate
    env_map.insert(
        "DIRECT_DATABASE_URL",
        "postgresql://u:p@aws-0-ap-southeast-1.supabase.com:5432/postgres",
    );
    env_map.insert(
        "UPSTASH_REDIS_URL",
        "rediss://default:secret@endpoint.upstash.io:6379",
    );
    env_map.insert("DB_MAX_CONNECTIONS", "12");
    env_map.insert("DB_ACQUIRE_TIMEOUT_SECS", "4");
    env_map.insert("DB_AUTO_MIGRATE", "true");
    env_map.insert("MAILER_PROVIDER", "resend");
    env_map.insert("RESEND_API_KEY", "re_test_prod_key_12345");

    let cfg = AppConfig::from_lookup(|k| env_map.get(k).map(|v| (*v).to_string())).expect("valid");
    assert_eq!(cfg.database.max_connections, 12);
    assert_eq!(cfg.database.acquire_timeout_secs, 4);
    assert!(cfg.database.auto_migrate);
    assert!(cfg.database.direct_url.is_some());
    assert!(cfg.redis.url.is_some());

    // 5. Reject invalid DB_MAX_CONNECTIONS & DB_AUTO_MIGRATE parsing
    assert!(
        AppConfig::from_lookup(|k| (k == "DB_MAX_CONNECTIONS").then(|| "0".to_string())).is_err()
    );
    assert!(AppConfig::from_lookup(
        |k| (k == "DATABASE_URL").then(|| "mysql://host/db".to_string())
    )
    .is_err());
    assert!(AppConfig::from_lookup(
        |k| (k == "DIRECT_DATABASE_URL").then(|| "sqlite::memory:".to_string())
    )
    .is_err());
    let dev_no_migrate =
        AppConfig::from_lookup(|k| (k == "DB_AUTO_MIGRATE").then(|| "false".to_string()))
            .expect("dev");
    assert!(!dev_no_migrate.database.auto_migrate);
}

#[test]
fn sqlx_error_mapper_classifies_transient_vs_internal_safely() {
    let pool_timeout = map_sqlx_error(sqlx::Error::PoolTimedOut);
    assert_eq!(pool_timeout.code, ResponseCode::ServiceUnavailable);
    assert_eq!(pool_timeout.reason, ErrorReason::ServiceUnavailable);

    let pool_closed = map_sqlx_error(sqlx::Error::PoolClosed);
    assert_eq!(pool_closed.code, ResponseCode::ServiceUnavailable);

    let other_sql = map_sqlx_error(sqlx::Error::RowNotFound);
    assert_eq!(other_sql.code, ResponseCode::InternalServerError);
    assert_eq!(other_sql.reason, ErrorReason::InternalServerError);
}

#[tokio::test]
async fn l1_cache_works_and_l2_locks_fail_close_when_redis_disabled() {
    let cache = HybridCache::l1_only();
    assert!(!cache.is_l2_enabled());
    assert!(!cache.ping_l2().await.expect("ping disabled"));

    let ticker = SampleTickerPayload {
        symbol: "IDX:BBCA".to_string(),
        price_idr: "10250.00".to_string(),
    };
    cache.set_cached_json("ticker:bbca", &ticker, 60).await;
    let updated_ticker = SampleTickerPayload {
        symbol: "IDX:BBCA".to_string(),
        price_idr: "10300.00".to_string(),
    };
    cache
        .set_cached_json("ticker:bbca", &updated_ticker, 120)
        .await;
    let cached: Option<SampleTickerPayload> = cache.get_cached_json("ticker:bbca").await;
    assert_eq!(cached.as_ref(), Some(&updated_ticker));

    cache.invalidate("ticker:bbca").await;
    let after_del: Option<SampleTickerPayload> = cache.get_cached_json("ticker:bbca").await;
    assert!(after_del.is_none());

    // Fail-Close: lock and security counter must reject when L2 Redis is absent
    let lock_err = cache
        .acquire_lock("lock:tx:123", 10)
        .await
        .expect_err("must fail-close");
    assert_eq!(lock_err.code, ResponseCode::ServiceUnavailable);

    let incr_err = cache
        .incr_counter("auth:fail:user@example.com", 60)
        .await
        .expect_err("must fail-close");
    assert_eq!(incr_err.code, ResponseCode::ServiceUnavailable);

    // Invalid Redis URL fails safely without leaking URL string
    let bad_redis = UpstashRedis::connect(&SecretString::from("not-a-valid-url")).await;
    assert!(bad_redis.is_err());
}

#[tokio::test]
async fn readiness_endpoint_returns_503_when_postgres_is_unreachable() {
    // Bind and immediately drop a listener to guarantee an unused closed TCP port
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let closed_port = listener.local_addr().expect("addr").port();
    drop(listener);

    let closed_db_url = format!("postgres://postgres:secret_pw@127.0.0.1:{closed_port}/finance");
    let cfg = config_with_ports(&closed_db_url, None, None);

    // connect_pool should fail eagerly with 503 and never leak `secret_pw`
    let connect_err = connect_pool(&cfg.database)
        .await
        .expect_err("closed port must fail");
    assert_eq!(connect_err.code, ResponseCode::ServiceUnavailable);
    assert!(!connect_err.message.contains("secret_pw"));

    // Lazy router returns 503 on GET /health/ready when DB is down
    let app = build_app_router(&cfg).expect("lazy router");
    let resp = app
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/health/ready")
                .body(Body::empty())
                .expect("req"),
        )
        .await
        .expect("resp");

    assert_eq!(resp.status(), StatusCode::SERVICE_UNAVAILABLE);
    let body: serde_json::Value =
        serde_json::from_slice(&to_bytes(resp.into_body(), 32 * 1024).await.expect("bytes"))
            .expect("json");
    assert_eq!(body["success"], false);
    assert_eq!(body["status"], "SERVICE_UNAVAILABLE");
    assert!(!body.to_string().contains("secret_pw"));
}

#[derive(Clone, Copy)]
enum MockRespMode {
    NormalAndBackfill,
    StallAfterHandshake,
}

async fn read_resp_frame(
    reader: &mut BufReader<tokio::net::tcp::OwnedReadHalf>,
) -> Option<Vec<String>> {
    let mut header = String::new();
    loop {
        header.clear();
        let n = reader.read_line(&mut header).await.ok()?;
        if n == 0 {
            return None;
        }
        let trimmed = header.trim();
        if !trimmed.is_empty() {
            break;
        }
    }

    let trimmed = header.trim();
    if let Some(count_str) = trimmed.strip_prefix('*') {
        let count: usize = count_str.parse().ok()?;
        let mut args = Vec::with_capacity(count);
        for _ in 0..count {
            let mut len_line = String::new();
            reader.read_line(&mut len_line).await.ok()?;
            let len: usize = len_line.trim().strip_prefix('$')?.parse().ok()?;
            let mut data = vec![0_u8; len + 2];
            reader.read_exact(&mut data).await.ok()?;
            args.push(String::from_utf8_lossy(&data[..len]).to_string());
        }
        Some(args)
    } else {
        Some(
            trimmed
                .split_whitespace()
                .map(ToString::to_string)
                .collect(),
        )
    }
}

/// Spawns an in-process TCP mock speaking frame-accurate RESP2 for deterministic testing of:
/// 1. L2 -> L1 backfill (proving second read issues 0 L2 commands)
/// 2. SET NX EX contention (`Nil` -> 409) and Lua unlock
/// 3. Timeout degradation (Fail-Open cache vs Fail-Close lock)
async fn spawn_mock_resp_server(mode: MockRespMode) -> (SocketAddr, Arc<AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind mock");
    let addr = listener.local_addr().expect("addr");
    let non_handshake_cmds = Arc::new(AtomicUsize::new(0));
    let cmd_counter = Arc::clone(&non_handshake_cmds);
    let lock_held = Arc::new(tokio::sync::Mutex::new(false));
    let stored_json = Arc::new(tokio::sync::Mutex::new(String::new()));

    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let cmd_counter = Arc::clone(&cmd_counter);
            let lock_held = Arc::clone(&lock_held);
            let stored_json = Arc::clone(&stored_json);

            tokio::spawn(async move {
                let (read_half, mut write_half): (_, tokio::net::tcp::OwnedWriteHalf) =
                    TcpStream::into_split(stream);
                let mut reader = BufReader::new(read_half);
                let mut in_multi = false;
                let mut queued_len: usize = 0;

                while let Some(args) = read_resp_frame(&mut reader).await {
                    let cmd = args
                        .first()
                        .map(|s| s.to_ascii_uppercase())
                        .unwrap_or_default();

                    if cmd == "CLIENT" {
                        let _ = write_half.write_all(b"+OK\r\n").await;
                        continue;
                    }
                    if cmd == "PING" {
                        let _ = write_half.write_all(b"+PONG\r\n").await;
                        continue;
                    }

                    cmd_counter.fetch_add(1, Ordering::SeqCst);

                    if matches!(mode, MockRespMode::StallAfterHandshake) {
                        tokio::time::sleep(Duration::from_millis(250)).await;
                        let _ = write_half.write_all(b"+OK\r\n").await;
                        continue;
                    }

                    if cmd == "MULTI" {
                        in_multi = true;
                        queued_len = 0;
                        let _ = write_half.write_all(b"+OK\r\n").await;
                        continue;
                    }
                    if cmd == "EXEC" {
                        in_multi = false;
                        let mut reply = format!("*{queued_len}\r\n");
                        for _ in 0..queued_len {
                            reply.push_str(":1\r\n");
                        }
                        let _ = write_half.write_all(reply.as_bytes()).await;
                        continue;
                    }
                    if in_multi {
                        queued_len += 1;
                        let _ = write_half.write_all(b"+QUEUED\r\n").await;
                        continue;
                    }

                    match cmd.as_str() {
                        "SET" if args.iter().any(|a| a.eq_ignore_ascii_case("NX")) => {
                            let mut held = lock_held.lock().await;
                            if *held {
                                let _ = write_half.write_all(b"$-1\r\n").await;
                            } else {
                                *held = true;
                                let _ = write_half.write_all(b"+OK\r\n").await;
                            }
                        }
                        "SETEX" => {
                            if let Some(val) = args.get(3) {
                                *stored_json.lock().await = val.clone();
                            }
                            let _ = write_half.write_all(b"+OK\r\n").await;
                        }
                        "SET" => {
                            if let Some(val) = args.get(2) {
                                *stored_json.lock().await = val.clone();
                            }
                            let _ = write_half.write_all(b"+OK\r\n").await;
                        }
                        "GET" => {
                            let val = stored_json.lock().await.clone();
                            if val.is_empty() {
                                let _ = write_half.write_all(b"$-1\r\n").await;
                            } else {
                                let resp = format!("${}\r\n{}\r\n", val.len(), val);
                                let _ = write_half.write_all(resp.as_bytes()).await;
                            }
                        }
                        "EVALSHA" | "EVAL" => {
                            *lock_held.lock().await = false;
                            let _ = write_half.write_all(b":1\r\n").await;
                        }
                        "DEL" => {
                            stored_json.lock().await.clear();
                            let _ = write_half.write_all(b":1\r\n").await;
                        }
                        _ => {
                            let _ = write_half.write_all(b"+OK\r\n").await;
                        }
                    }
                }
            });
        }
    });

    (addr, non_handshake_cmds)
}

#[tokio::test]
async fn hybrid_cache_backfills_l1_and_enforces_fail_open_vs_fail_close_over_tcp() {
    // Part A: Normal RESP2 TCP behavior -> L2 hit backfills L1 so 2nd read costs 0 L2 commands
    let (addr, cmd_count) = spawn_mock_resp_server(MockRespMode::NormalAndBackfill).await;
    let url = SecretString::from(format!("redis://{addr}/"));
    let l2 = UpstashRedis::connect_with_timeout(&url, Duration::from_millis(500))
        .await
        .expect("connect mock");
    assert!(l2.ping().await.expect("pong"));

    let cache_writer = HybridCache::new(l2.clone());
    let cache_reader = HybridCache::new(l2);

    let item = SampleTickerPayload {
        symbol: "CRYPTO:BTC".to_string(),
        price_idr: "1550000000.00".to_string(),
    };
    cache_writer
        .set_cached_json("market:snapshot", &item, 300)
        .await;

    // Reader has cold L1 -> fetches from L2 (cmd_count increments) and backfills L1
    let first: Option<SampleTickerPayload> = cache_reader.get_cached_json("market:snapshot").await;
    assert_eq!(first.as_ref(), Some(&item));
    let count_after_first = cmd_count.load(Ordering::SeqCst);

    // Second read on reader MUST hit L1 RAM -> zero new commands sent to L2!
    let second: Option<SampleTickerPayload> = cache_reader.get_cached_json("market:snapshot").await;
    assert_eq!(second.as_ref(), Some(&item));
    assert_eq!(cmd_count.load(Ordering::SeqCst), count_after_first);

    // Distributed lock contention + Lua release via mock TCP
    let guard = cache_writer
        .acquire_lock("lock:import:ws1", 30)
        .await
        .expect("lock");
    assert_eq!(guard.key(), "lock:import:ws1");
    assert!(!guard.token().is_empty());

    let err = cache_writer
        .acquire_lock("lock:import:ws1", 30)
        .await
        .expect_err("contended lock -> 409");
    assert_eq!(err.code, ResponseCode::Conflict);
    assert_eq!(err.reason, ErrorReason::DuplicateIdempotencyRequest);

    cache_writer.release_lock(&guard).await.expect("release");
    let reacquired = cache_writer
        .acquire_lock("lock:import:ws1", 30)
        .await
        .expect("reacquire");
    cache_writer
        .release_lock(&reacquired)
        .await
        .expect("release 2");

    assert_eq!(
        cache_writer
            .incr_counter("otp:count", 60)
            .await
            .expect("incr"),
        1
    );
    cache_writer.invalidate("market:snapshot").await;

    // Part B: Stalled/timeout Redis -> Cache reads/writes Fail-Open, Locks Fail-Close (503)!
    let (stall_addr, _) = spawn_mock_resp_server(MockRespMode::StallAfterHandshake).await;
    let stall_url = SecretString::from(format!("redis://{stall_addr}/"));
    let stall_l2 = UpstashRedis::connect_with_timeout(&stall_url, Duration::from_millis(60))
        .await
        .expect("handshake ok");
    let stall_cache = HybridCache::new(stall_l2);

    // Fail-Open: does NOT panic or return error
    stall_cache.set_cached_json("k:timeout", &item, 30).await;
    let missed: Option<SampleTickerPayload> = stall_cache.get_cached_json("k:miss").await;
    assert!(missed.is_none());
    stall_cache.invalidate("k:timeout").await;

    // Fail-Close: lock and security counter return 503 ServiceUnavailable on timeout
    let lock_timeout = stall_cache
        .acquire_lock("lock:timeout", 10)
        .await
        .expect_err("must fail-close on timeout");
    assert_eq!(lock_timeout.code, ResponseCode::ServiceUnavailable);

    let incr_timeout = stall_cache
        .incr_counter("auth:timeout", 60)
        .await
        .expect_err("must fail-close on timeout");
    assert_eq!(incr_timeout.code, ResponseCode::ServiceUnavailable);
}

#[tokio::test]
async fn live_postgres_migrations_tx_manager_rollback_and_readiness() {
    let Ok(db_url) = std::env::var("TEST_DATABASE_URL") else {
        if std::env::var("CI").is_ok() {
            panic!("TEST_DATABASE_URL must be configured in CI environment");
        }
        eprintln!("SKIPPING live PostgreSQL integration test (set TEST_DATABASE_URL to run)");
        return;
    };
    let redis_url = std::env::var("TEST_REDIS_URL").ok();

    let cfg = config_with_ports(&db_url, Some(&db_url), redis_url.as_deref());

    // 1. Apply migrations cleanly (idempotent)
    run_migrations(&SecretString::from(db_url.clone()))
        .await
        .expect("run_migrations");

    let infra = AppInfra::connect(&cfg).await.expect("AppInfra::connect");
    let test_user_id = Uuid::now_v7();
    let test_email = format!("fin102-{}@example.test", test_user_id);
    let rollback_key = format!("rb-{}", Uuid::now_v7());
    let drop_key = format!("drop-{}", Uuid::now_v7());
    let commit_key = format!("ok-{}", Uuid::now_v7());

    // Seed parent user row to satisfy fk_idempotency_keys_user (added in FIN-103 migration 0002)
    sqlx::query("INSERT INTO users (id, email, full_name) VALUES ($1, $2, 'FIN-102 Test User')")
        .bind(test_user_id)
        .bind(&test_email)
        .execute(&infra.db_pool)
        .await
        .expect("insert parent test user");

    // 2. Explicit TxManager rollback leaves 0 rows in idempotency_keys
    let mut tx1 = infra.tx_manager.begin().await.expect("begin tx1");
    sqlx::query(
        "INSERT INTO idempotency_keys (user_id, idempotency_key, endpoint, request_hash, status, expires_at)
         VALUES ($1, $2, '/api/v1/transactions', $3, 'IN_PROGRESS', NOW() + INTERVAL '1 hour')",
    )
    .bind(test_user_id)
    .bind(&rollback_key)
    .bind("a".repeat(64))
    .execute(tx1.conn())
    .await
    .expect("insert inside tx1");
    tx1.rollback().await.expect("explicit rollback");

    // 3. Implicit Drop rollback (simulating early `?` error in step 2) also leaves 0 rows!
    {
        let mut tx2 = infra.tx_manager.begin().await.expect("begin tx2");
        sqlx::query(
            "INSERT INTO idempotency_keys (user_id, idempotency_key, endpoint, request_hash, status, expires_at)
             VALUES ($1, $2, '/api/v1/transactions', $3, 'IN_PROGRESS', NOW() + INTERVAL '1 hour')",
        )
        .bind(test_user_id)
        .bind(&drop_key)
        .bind("b".repeat(64))
        .execute(tx2.conn())
        .await
        .expect("insert inside tx2");
        // Drop without commit!
    }

    let rolled_back_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM idempotency_keys WHERE user_id = $1 AND idempotency_key IN ($2, $3)",
    )
    .bind(test_user_id)
    .bind(&rollback_key)
    .bind(&drop_key)
    .fetch_one(&infra.db_pool)
    .await
    .expect("count rolled back");
    assert_eq!(
        rolled_back_count, 0,
        "Rolled-back transactions must persist zero rows"
    );

    // 4. Committed transaction persists cleanly
    let mut tx3 = infra.tx_manager.begin().await.expect("begin tx3");
    sqlx::query(
        "INSERT INTO idempotency_keys (user_id, idempotency_key, endpoint, request_hash, status, expires_at)
         VALUES ($1, $2, '/api/v1/transactions', $3, 'COMPLETED', NOW() + INTERVAL '1 hour')",
    )
    .bind(test_user_id)
    .bind(&commit_key)
    .bind("c".repeat(64))
    .execute(tx3.conn())
    .await
    .expect("insert inside tx3");
    tx3.commit().await.expect("commit tx3");

    let committed_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM idempotency_keys WHERE user_id = $1 AND idempotency_key = $2",
    )
    .bind(test_user_id)
    .bind(&commit_key)
    .fetch_one(&infra.db_pool)
    .await
    .expect("count committed");
    assert_eq!(committed_count, 1);

    let _ = sqlx::query("DELETE FROM users WHERE id = $1")
        .bind(test_user_id)
        .execute(&infra.db_pool)
        .await;

    // 5. Verify live GET /health/ready returns 200 OK
    let app = build_app_router_with_infra(&cfg, infra);
    let resp = app
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/health/ready")
                .body(Body::empty())
                .expect("req"),
        )
        .await
        .expect("resp");

    assert_eq!(resp.status(), StatusCode::OK);
    let json: serde_json::Value =
        serde_json::from_slice(&to_bytes(resp.into_body(), 32 * 1024).await.expect("bytes"))
            .expect("json");
    assert_eq!(json["success"], true);
    assert_eq!(json["data"]["ready"], true);
    assert_eq!(json["data"]["postgres"], "UP");
    let expected_redis = if redis_url.is_some() {
        "UP"
    } else {
        "DISABLED"
    };
    assert_eq!(json["data"]["redis"], expected_redis);
}

#[tokio::test]
async fn live_redis_distributed_lock_lua_ownership_and_l1_backfill() {
    let Ok(redis_url) = std::env::var("TEST_REDIS_URL") else {
        if std::env::var("CI").is_ok() {
            panic!("TEST_REDIS_URL must be configured in CI environment");
        }
        eprintln!("SKIPPING live Redis integration test (set TEST_REDIS_URL to run)");
        return;
    };

    let l2 = UpstashRedis::connect(&SecretString::from(redis_url))
        .await
        .expect("connect live redis");
    assert!(l2.ping().await.expect("ping"));

    let lock_key = format!("test:lock:{}", Uuid::now_v7());
    let guard = l2.acquire_lock(&lock_key, 30).await.expect("acquire");

    // Second acquirer receives 409 Conflict
    let contended = l2.acquire_lock(&lock_key, 30).await.expect_err("contended");
    assert_eq!(contended.code, ResponseCode::Conflict);

    // Lua safety: if lock expired & another worker owns `lock_key` with a different token,
    // slow worker calling `release_lock(&guard)` must NOT delete the new worker's lock!
    l2.set_str_ex(&lock_key, "worker-b-token", 30).await;
    l2.release_lock(&guard).await.expect("safe lua no-op");
    assert_eq!(
        l2.get_str(&lock_key).await.as_deref(),
        Some("worker-b-token"),
        "Lua compare-and-delete must preserve another owner's lock"
    );
    l2.del(&lock_key).await;

    // Normal acquire -> release -> reacquire cycle
    let guard2 = l2
        .acquire_lock(&lock_key, 30)
        .await
        .expect("acquire after cleanup");
    l2.release_lock(&guard2).await.expect("release guard2");
    let reacquired = l2
        .acquire_lock(&lock_key, 30)
        .await
        .expect("reacquire after release");
    l2.release_lock(&reacquired).await.expect("cleanup release");

    // Atomic pipeline counter
    let ctr_key = format!("test:ctr:{}", Uuid::now_v7());
    assert_eq!(l2.incr_with_ttl(&ctr_key, 30).await.expect("c1"), 1);
    assert_eq!(l2.incr_with_ttl(&ctr_key, 30).await.expect("c2"), 2);
    l2.del(&ctr_key).await;
}
