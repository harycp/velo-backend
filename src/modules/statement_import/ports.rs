//! Persistence and distributed-lock port traits for Statement Ingestion (`FIN-305` / `FIN-306`).
//! Decouples business usecases from SQL (`sqlx`) and Redis drivers.

use std::{collections::HashSet, future::Future};

use rust_decimal::Decimal;
use time::{Date, OffsetDateTime};
use uuid::Uuid;

use crate::{
    domain::{
        account::{Account, AccountType},
        category::{CategorizationRule, Category},
        common::{GlobalMerchantRule, Institution},
        statement_import::{
            CommitBatchResponse, ExistingTransactionCandidate, ImportBatch, ImportStagingRow,
            StagingResolutionAction,
        },
        transaction::TransactionType,
        workspace::WorkspaceSettings,
    },
    modules::transaction::ports::{AccountDelta, IdempotencySpec, LearnedRuleUpsertSpec},
    pkg::{
        cache::{HybridCache, LockGuard},
        error::AppResult,
    },
};

/// Single staging row mutation persisted by `update_staging_rows`.
#[derive(Debug, Clone)]
pub struct StagingRowUpdateRecord {
    pub row_id: Uuid,
    pub proposed_tx_type: TransactionType,
    pub proposed_category_id: Option<Uuid>,
    pub proposed_destination_account_id: Option<Uuid>,
    pub cleaned_description: String,
    pub notes: Option<String>,
    pub needs_review: bool,
    pub resolution_action: StagingResolutionAction,
    pub save_as_rule: bool,
}

/// Auto-created account specification executed atomically during `commit_batch_atomic`.
#[derive(Debug, Clone)]
pub struct AutoCreateAccountSpec {
    pub id: Uuid,
    pub institution_code: String,
    pub name: String,
    pub account_type: AccountType,
    pub account_number_clean: Option<String>,
    pub account_holder_name: Option<String>,
    pub opening_balance: Decimal,
    pub opening_balance_date: Date,
}

/// Single transaction row inserted via bulk PostgreSQL `UNNEST` in 1 SQL round-trip.
#[derive(Debug, Clone)]
pub struct BulkImportTransactionRow {
    pub id: Uuid,
    pub tx_type: TransactionType,
    pub transaction_date: Date,
    pub posted_date: Option<Date>,
    pub account_id: Uuid,
    pub destination_account_id: Option<Uuid>,
    pub category_id: Option<Uuid>,
    pub amount: Decimal,
    pub fee_amount: Decimal,
    pub description: String,
    pub raw_bank_description: String,
    pub notes: Option<String>,
    pub needs_category_review: bool,
    pub is_micro_interest: bool,
    pub dedup_fingerprint: String,
}

/// Existing single-leg transaction upgraded in place into a two-legged `TRANSFER` during commit.
#[derive(Debug, Clone)]
pub struct MergeTransferUpgradeRow {
    pub existing_tx_id: Uuid,
    pub source_account_id: Uuid,
    pub destination_account_id: Uuid,
    pub fee_amount: Decimal,
}

/// Complete atomic commit execution plan passed from `commit_batch` usecase to repository.
#[derive(Debug, Clone)]
pub struct CommitBatchPlan {
    pub workspace_id: Uuid,
    pub committed_by: Uuid,
    pub batch_id: Uuid,
    pub target_account_id: Uuid,
    pub auto_create_account: Option<AutoCreateAccountSpec>,
    pub lock_account_ids_sorted: Vec<Uuid>,
    pub account_deltas: Vec<AccountDelta>,
    pub bulk_inserts: Vec<BulkImportTransactionRow>,
    pub merge_transfers: Vec<MergeTransferUpgradeRow>,
    pub skipped_rows_count: usize,
    pub learned_rules: Vec<LearnedRuleUpsertSpec>,
    pub reconciliation_id: Uuid,
    pub statement_date: Date,
    pub statement_ending_balance: Decimal,
    pub now: OffsetDateTime,
}

/// Persistence contract for statement staging, workbench updates, atomic `UNNEST` commit,
/// cancellation, and 48-hour expiry cleanup.
pub trait StatementImportStore: Send + Sync + Clone + 'static {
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

    fn find_batch_by_id(
        &self,
        workspace_id: Uuid,
        batch_id: Uuid,
    ) -> impl Future<Output = AppResult<Option<ImportBatch>>> + Send;

    fn list_staging_rows(
        &self,
        workspace_id: Uuid,
        batch_id: Uuid,
    ) -> impl Future<Output = AppResult<Vec<ImportStagingRow>>> + Send;

    fn update_staging_rows(
        &self,
        workspace_id: Uuid,
        batch_id: Uuid,
        updates: &[StagingRowUpdateRecord],
    ) -> impl Future<Output = AppResult<()>> + Send;

    fn discard_staged_batch(
        &self,
        workspace_id: Uuid,
        batch_id: Uuid,
    ) -> impl Future<Output = AppResult<bool>> + Send;

    fn find_idempotent_commit_replay(
        &self,
        spec: &IdempotencySpec,
    ) -> impl Future<Output = AppResult<Option<CommitBatchResponse>>> + Send;

    fn commit_batch_atomic(
        &self,
        plan: CommitBatchPlan,
        idempotency: Option<IdempotencySpec>,
    ) -> impl Future<Output = AppResult<CommitBatchResponse>> + Send;

    fn delete_expired_staged_batches(
        &self,
        now: OffsetDateTime,
    ) -> impl Future<Output = AppResult<u64>> + Send;
}

/// Distributed lock abstraction for serializing per-workspace statement imports (`lock:import:{ws_id}`).
pub trait ImportLockProvider: Send + Sync + Clone + 'static {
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
/// When Redis L2 is explicitly disabled (e.g. local dev without Redis), falls back to a no-op guard
/// so local API endpoints work smoothly while production with `REDIS_URL` strictly enforces Fail-Close.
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
    type Guard = Option<LockGuard>;

    async fn acquire_import_lock(&self, lock_key: &str, ttl_secs: u64) -> AppResult<Self::Guard> {
        if !self.cache.is_l2_enabled() {
            return Ok(None);
        }
        let guard = self.cache.acquire_lock(lock_key, ttl_secs).await?;
        Ok(Some(guard))
    }

    async fn release_import_lock(&self, guard: &Self::Guard) -> AppResult<()> {
        if let Some(lock) = guard {
            self.cache.release_lock(lock).await?;
        }
        Ok(())
    }
}
