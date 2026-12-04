#![forbid(unsafe_code)]
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::todo,
    clippy::float_arithmetic
)]

use std::{net::SocketAddr, process::ExitCode};

use finance_backend::{
    build_app_router_with_infra,
    config::{AppConfig, AppEnv},
    AppInfra,
};
use tokio::net::TcpListener;
use tracing_subscriber::{layer::SubscriberExt, util::SubscriberInitExt, EnvFilter};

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

    let app = build_app_router_with_infra(&cfg, infra);
    let server = axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown_signal());

    if let Err(err) = server.await {
        tracing::error!(error = %err, "HTTP server terminated with fatal error");
        return ExitCode::FAILURE;
    }

    tracing::info!("Finance Backend shut down cleanly");
    ExitCode::SUCCESS
}
