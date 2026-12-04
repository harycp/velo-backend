use crate::{
    domain::system::{DependencyHealthStatus, SystemReadinessReport},
    modules::system::usecase::SystemUsecase,
    pkg::error::AppResult,
};

impl SystemUsecase {
    pub async fn get_readiness(&self) -> AppResult<SystemReadinessReport> {
        // 1. Verify PostgreSQL connectivity (Fail-Close: readiness fails if primary database is unreachable)
        self.repo.ping_postgres().await?;

        // 2. Verify Upstash L2 Redis connectivity when configured (Fail-Close on configured lock store)
        let redis_status = if self.repo.ping_redis().await? {
            DependencyHealthStatus::Up
        } else {
            DependencyHealthStatus::Disabled
        };

        // 3. Assemble readiness telemetry
        Ok(SystemReadinessReport {
            ready: true,
            postgres: DependencyHealthStatus::Up,
            redis: redis_status,
        })
    }
}
