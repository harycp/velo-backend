//! Expired Staging Batch Cleanup Usecase & Background Task (`FIN-306`).
//! Deletes un-committed `STAGED` batches past their 48-hour `expires_at` TTL so the 500 MB
//! Supabase Free Tier database stays permanently lean.

use std::time::Duration;

use time::OffsetDateTime;
use tokio::task::JoinHandle;

use crate::{
    modules::statement_import::{
        ports::{ImportLockProvider, StatementImportStore},
        usecase::StatementImportUsecase,
    },
    pkg::error::AppResult,
};

/// Default interval between periodic expired-staging cleanup sweeps (6 hours).
pub const DEFAULT_IMPORT_CLEANUP_INTERVAL_SECS: u64 = 6 * 60 * 60;

impl<R: StatementImportStore, L: ImportLockProvider> StatementImportUsecase<R, L> {
    /// Delete all `STAGED` batches whose `expires_at <= now` across workspaces.
    pub async fn cleanup_expired_batches(&self, now: OffsetDateTime) -> AppResult<u64> {
        self.repo.delete_expired_staged_batches(now).await
    }
}

/// Spawn a lightweight periodic Tokio task that sweeps expired `STAGED` import batches.
/// Costs 0 Upstash Redis commands and automatically helps keep Supabase Free Tier active.
pub fn spawn_expired_import_cleanup_job<R: StatementImportStore>(
    repo: R,
    interval_secs: u64,
) -> JoinHandle<()> {
    let period = Duration::from_secs(interval_secs.max(60));
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(period);
        // Skip immediate tick on boot so startup stays instant.
        ticker.tick().await;
        loop {
            ticker.tick().await;
            match repo
                .delete_expired_staged_batches(OffsetDateTime::now_utc())
                .await
            {
                Ok(deleted) if deleted > 0 => {
                    tracing::info!(
                        deleted_batches = deleted,
                        "Cleaned up expired STAGED statement import batches"
                    );
                }
                Ok(_) => {}
                Err(err) => {
                    tracing::warn!(
                        error = %err,
                        "Periodic expired statement import cleanup sweep failed"
                    );
                }
            }
        }
    })
}
