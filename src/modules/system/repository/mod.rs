//! Infrastructure connectivity probes for system readiness.
//! Repository layer only: isolates SQLx & Redis interactions from Usecase and Handler.

use sqlx::PgPool;

use crate::pkg::{cache::HybridCache, database::map_sqlx_error, error::AppResult};

#[derive(Clone)]
pub struct SystemRepository {
    db_pool: PgPool,
    cache: HybridCache,
}

impl SystemRepository {
    #[must_use]
    pub fn new(db_pool: PgPool, cache: HybridCache) -> Self {
        Self { db_pool, cache }
    }

    pub async fn ping_postgres(&self) -> AppResult<()> {
        sqlx::query("SELECT 1")
            .execute(&self.db_pool)
            .await
            .map_err(map_sqlx_error)?;
        Ok(())
    }

    pub async fn ping_redis(&self) -> AppResult<bool> {
        self.cache.ping_l2().await
    }
}
