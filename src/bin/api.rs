#![forbid(unsafe_code)]
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::todo,
    clippy::float_arithmetic
)]

use std::{net::SocketAddr, process::ExitCode};

use tokio::net::TcpListener;
use tracing_subscriber::{layer::SubscriberExt, util::SubscriberInitExt, EnvFilter};
use velo_backend::{
    build_app_router_with_infra,
    config::{AppConfig, AppEnv},
    modules::{
        net_worth::{
            repository::PostgresNetWorthRepository,
            usecase::{snapshot_worker::spawn_net_worth_snapshot_job, NetWorthUsecase},
        },
        statement_import::{
            repository::PostgresStatementImportRepository,
            usecase::cleanup_expired::{
                spawn_expired_import_cleanup_job, DEFAULT_IMPORT_CLEANUP_INTERVAL_SECS,
            },
        },
    },
    pkg::{
        constants::{DEFAULT_MARKET_SYNC_INTERVAL_SECS, DEFAULT_NET_WORTH_SNAPSHOT_INTERVAL_SECS},
        market_data::{
            sync_worker::{
                spawn_market_price_sync_job, MarketPriceSyncService, PostgresMarketTickerStore,
            },
            PublicMarketPriceFetcher,
        },
    },
    AppInfra,
};

fn init_tracing(app_env: AppEnv) {
    let env_filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new("info,tower_http=info"));

    if app_env.is_production() {
        tracing_subscriber::registry()
            .with(env_filter)
            .with(tracing_subscriber::fmt::layer().json())
            .init();
    } else {
        tracing_subscriber::registry()
            .with(env_filter)
            .with(tracing_subscriber::fmt::layer().compact())
            .init();
    }
}

async fn shutdown_signal() {
    let _ = tokio::signal::ctrl_c().await;
    tracing::info!("Received Ctrl+C signal, initiating graceful HTTP shutdown...");
}

#[tokio::main]
async fn main() -> ExitCode {
    let cfg = match AppConfig::from_env() {
        Ok(cfg) => cfg,
        Err(err) => {
            eprintln!("Startup configuration error: {err}");
            return ExitCode::FAILURE;
        }
    };

    init_tracing(cfg.app_env);

    let infra = match AppInfra::connect(&cfg).await {
        Ok(infra) => infra,
        Err(err) => {
            tracing::error!(error = %err, "Failed to initialize PostgreSQL / Upstash Redis infrastructure");
            return ExitCode::FAILURE;
        }
    };

    let bind_addr = cfg.bind_address();
    let listener = match TcpListener::bind(&bind_addr).await {
        Ok(listener) => listener,
        Err(err) => {
            tracing::error!(address = %bind_addr, error = %err, "Failed to bind TCP listener");
            return ExitCode::FAILURE;
        }
    };

    tracing::info!(
        service = %cfg.app_name,
        env = %cfg.app_env.as_str(),
        address = %bind_addr,
        redis_l2_enabled = infra.cache.is_l2_enabled(),
        "Finance Backend HTTP server listening"
    );

    let cleanup_repo =
        PostgresStatementImportRepository::new(infra.db_pool.clone(), infra.tx_manager.clone());
    let cleanup_handle =
        spawn_expired_import_cleanup_job(cleanup_repo, DEFAULT_IMPORT_CLEANUP_INTERVAL_SECS);

    let market_sync_handle = PublicMarketPriceFetcher::new_default().map(|fetcher| {
        let ticker_store = PostgresMarketTickerStore::new(infra.db_pool.clone());
        let sync_service = MarketPriceSyncService::new(ticker_store, fetcher, infra.cache.clone());
        spawn_market_price_sync_job(sync_service, DEFAULT_MARKET_SYNC_INTERVAL_SECS)
    });

    let nw_repo = PostgresNetWorthRepository::new(infra.db_pool.clone(), infra.tx_manager.clone());
    let nw_usecase = NetWorthUsecase::new(nw_repo, infra.cache.clone());
    let nw_snapshot_handle =
        spawn_net_worth_snapshot_job(nw_usecase, DEFAULT_NET_WORTH_SNAPSHOT_INTERVAL_SECS);

    let app = build_app_router_with_infra(&cfg, infra);
    let server = axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown_signal());

    if let Err(err) = server.await {
        cleanup_handle.abort();
        if let Some(handle) = market_sync_handle {
            handle.abort();
        }
        nw_snapshot_handle.abort();
        tracing::error!(error = %err, "HTTP server terminated with fatal error");
        return ExitCode::FAILURE;
    }

    cleanup_handle.abort();
    if let Some(handle) = market_sync_handle {
        handle.abort();
    }
    nw_snapshot_handle.abort();

    tracing::info!("Finance Backend shut down cleanly");
    ExitCode::SUCCESS
}
