//! Persistence and distributed-lock port traits for Statement Ingestion (`FIN-305` / `FIN-306`).
//! Decouples business usecases from SQL (`sqlx`) and Redis drivers.

use std::{collections::HashSet, future::Future};

use time::Date;
use uuid::Uuid;

use crate::{
    domain::{
        account::Account,
        category::{CategorizationRule, Category},
        common::{GlobalMerchantRule, Institution},
        statement_import::{ExistingTransactionCandidate, ImportBatch, ImportStagingRow},
        workspace::WorkspaceSettings,
    },
    pkg::{
        cache::{HybridCache, LockGuard},
        error::AppResult,
    },
};

/// Persistence contract for statement staging & reconciliation lookups.
pub trait StatementImportStore: Send + Sync {
    fn exists_active_batch_by_sha256(
        &self,
        workspace_id: Uuid,
        file_sha256: &str,
    ) -> impl Future<Output = AppResult<bool>> + Send;

    fn exists_active_batch_by_serial(
        &self,
        workspace_id: Uuid,
        institution_code: &str,
        serial_number: &str,
    ) -> impl Future<Output = AppResult<bool>> + Send;

    fn list_workspace_accounts(
        &self,
        workspace_id: Uuid,
    ) -> impl Future<Output = AppResult<Vec<Account>>> + Send;

    fn list_institutions(&self) -> impl Future<Output = AppResult<Vec<Institution>>> + Send;

    fn get_workspace_settings(
        &self,
        workspace_id: Uuid,
    ) -> impl Future<Output = AppResult<WorkspaceSettings>> + Send;

    fn list_workspace_categories(
        &self,
        workspace_id: Uuid,
    ) -> impl Future<Output = AppResult<Vec<Category>>> + Send;

    fn list_workspace_rules(
        &self,
        workspace_id: Uuid,
    ) -> impl Future<Output = AppResult<Vec<CategorizationRule>>> + Send;

    fn list_global_merchant_rules(
        &self,
    ) -> impl Future<Output = AppResult<Vec<GlobalMerchantRule>>> + Send;

    fn find_existing_fingerprints(
        &self,
        workspace_id: Uuid,
        account_id: Uuid,
        fingerprints: &[String],
    ) -> impl Future<Output = AppResult<HashSet<String>>> + Send;

    fn find_pairing_candidates(
        &self,
        workspace_id: Uuid,
        date_from: Date,
        date_to: Date,
    ) -> impl Future<Output = AppResult<Vec<ExistingTransactionCandidate>>> + Send;

    fn save_staged_batch(
        &self,
        batch: &ImportBatch,
        rows: &[ImportStagingRow],
    ) -> impl Future<Output = AppResult<()>> + Send;
}

/// Distributed lock abstraction for serializing per-workspace statement imports (`lock:import:{ws_id}`).
pub trait ImportLockProvider: Send + Sync {
    type Guard: Send + Sync;

    fn acquire_import_lock(
        &self,
        lock_key: &str,
        ttl_secs: u64,
    ) -> impl Future<Output = AppResult<Self::Guard>> + Send;

    fn release_import_lock(
        &self,
        guard: &Self::Guard,
    ) -> impl Future<Output = AppResult<()>> + Send;
}

/// Production lock adapter backed by Fail-Close Upstash Redis (`HybridCache`).
#[derive(Clone)]
pub struct HybridCacheLockProvider {
    cache: HybridCache,
}

impl HybridCacheLockProvider {
    #[must_use]
    pub const fn new(cache: HybridCache) -> Self {
        Self { cache }
    }
}

impl ImportLockProvider for HybridCacheLockProvider {
    type Guard = LockGuard;

    async fn acquire_import_lock(&self, lock_key: &str, ttl_secs: u64) -> AppResult<Self::Guard> {
        self.cache.acquire_lock(lock_key, ttl_secs).await
    }

    async fn release_import_lock(&self, guard: &Self::Guard) -> AppResult<()> {
        self.cache.release_lock(guard).await
    }
}
