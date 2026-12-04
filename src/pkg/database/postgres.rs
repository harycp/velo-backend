//! PostgreSQL pool construction (Supabase Supavisor-safe) and embedded migrations.

use std::time::Duration;

use secrecy::{ExposeSecret, SecretString};
use sqlx::{
    migrate::Migrator,
    postgres::{PgConnectOptions, PgPoolOptions},
    PgPool,
};

use crate::{
    config::DatabaseConfig,
    pkg::{
        database::map_sqlx_error,
        error::{AppError, AppResult},
    },
};

static MIGRATOR: Migrator = sqlx::migrate!("./migrations");

fn connect_options(url: &SecretString) -> AppResult<PgConnectOptions> {
    // Never echo the parse error: it can contain the connection string (and its password).
    let options = url
        .expose_secret()
        .parse::<PgConnectOptions>()
        .map_err(|_| AppError::internal("Invalid PostgreSQL connection URL"))?;

    // shortcut: statement cache disabled because Supavisor transaction mode (port 6543) cannot keep
    // named prepared statements across pooled connections; re-enable for direct-only deployments.
    Ok(options.statement_cache_capacity(0))
}

fn pool_options(cfg: &DatabaseConfig) -> PgPoolOptions {
    PgPoolOptions::new()
        .max_connections(cfg.max_connections)
        .acquire_timeout(Duration::from_secs(cfg.acquire_timeout_secs))
}

/// Opens the application pool eagerly so misconfiguration fails at boot, not on the first user request.
pub async fn connect_pool(cfg: &DatabaseConfig) -> AppResult<PgPool> {
    pool_options(cfg)
        .connect_with(connect_options(&cfg.url)?)
        .await
        .map_err(map_sqlx_error)
}

/// Builds a pool that connects on first use (tests and tooling that may never touch the database).
pub fn connect_pool_lazy(cfg: &DatabaseConfig) -> AppResult<PgPool> {
    Ok(pool_options(cfg).connect_lazy_with(connect_options(&cfg.url)?))
}

/// Applies pending migrations through a direct (non-pooled) connection. Safe on multiple instances:
/// sqlx serializes concurrent runs with a PostgreSQL advisory lock.
pub async fn run_migrations(direct_url: &SecretString) -> AppResult<()> {
    let pool = PgPoolOptions::new()
        .max_connections(1)
        .connect_with(connect_options(direct_url)?)
        .await
        .map_err(map_sqlx_error)?;

    let outcome = MIGRATOR.run(&pool).await.map_err(AppError::internal);
    pool.close().await;
    outcome
}
