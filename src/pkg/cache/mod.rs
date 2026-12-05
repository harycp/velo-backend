//! Two-tier Hybrid Cache & Distributed Lock facade.
//! - L1 (`moka`): in-process RAM cache (0 Upstash Redis commands on hot hits).
//! - L2 (`upstash_l2`): shared Redis cache (Fail-Open) + distributed locks (Fail-Close).

pub mod memory_l1;
pub mod upstash_l2;

use serde::{de::DeserializeOwned, Serialize};

use crate::pkg::{
    constants::{L1_BACKFILL_TTL_SECS, L1_CACHE_MAX_ENTRIES},
    error::AppResult,
};
pub use memory_l1::MemoryCache;
pub use upstash_l2::{LockGuard, UpstashRedis};

#[derive(Clone)]
pub struct HybridCache {
    l1: MemoryCache,
    l2: UpstashRedis,
}

impl HybridCache {
    #[must_use]
    pub fn new(l2: UpstashRedis) -> Self {
        Self {
            l1: MemoryCache::new(L1_CACHE_MAX_ENTRIES),
            l2,
        }
    }

    #[must_use]
    pub fn l1_only() -> Self {
        Self::new(UpstashRedis::disabled())
    }

    #[must_use]
    pub fn is_l2_enabled(&self) -> bool {
        self.l2.is_enabled()
    }

    /// Reads JSON from L1 RAM first; on L1 miss, falls back to L2 Upstash (Fail-Open) and
    /// backfills L1 so subsequent reads cost zero Upstash commands.
    pub async fn get_cached_json<T: DeserializeOwned>(&self, key: &str) -> Option<T> {
        if let Some(raw_l1) = self.l1.get_str(key).await {
            if let Ok(parsed) = serde_json::from_str::<T>(&raw_l1) {
                return Some(parsed);
            }
            self.l1.invalidate(key).await;
        }

        let raw_l2 = self.l2.get_str(key).await?;
        match serde_json::from_str::<T>(&raw_l2) {
            Ok(parsed) => {
                self.l1.set_str(key, raw_l2, L1_BACKFILL_TTL_SECS).await;
                Some(parsed)
            }
            Err(err) => {
                tracing::warn!(cache_key = %key, error = %err, "Failed to deserialize L2 cached JSON");
                None
            }
        }
    }

    /// Writes JSON into both L1 and L2 (Fail-Open if L2 is unavailable or timed out).
    pub async fn set_cached_json<T: Serialize>(&self, key: &str, value: &T, ttl_secs: u64) {
        self.set_cached_json_split_ttl(key, value, ttl_secs, ttl_secs)
            .await;
    }

    /// Writes JSON with distinct TTLs for L1 RAM vs L2 Upstash (e.g. 5m L1 + 45m L2 for market prices).
    pub async fn set_cached_json_split_ttl<T: Serialize>(
        &self,
        key: &str,
        value: &T,
        l1_ttl_secs: u64,
        l2_ttl_secs: u64,
    ) {
        let Ok(json) = serde_json::to_string(value) else {
            tracing::warn!(cache_key = %key, "Failed to serialize value for cache");
            return;
        };

        self.l1.set_str(key, json.clone(), l1_ttl_secs).await;
        self.l2.set_str_ex(key, &json, l2_ttl_secs).await;
    }

    pub async fn invalidate(&self, key: &str) {
        self.l1.invalidate(key).await;
        self.l2.del(key).await;
    }

    /// Checks strictly L1 RAM without consuming any Upstash L2 commands (used by hot-path JWT auth guard).
    pub async fn contains_in_l1(&self, key: &str) -> bool {
        self.l1.get_str(key).await.is_some()
    }

    /// Reads JSON strictly from L1 RAM (0 Upstash L2 commands; ideal for short-lived RBAC membership cache).
    pub async fn get_l1_json<T: DeserializeOwned>(&self, key: &str) -> Option<T> {
        let raw = self.l1.get_str(key).await?;
        match serde_json::from_str::<T>(&raw) {
            Ok(val) => Some(val),
            Err(_) => {
                self.l1.invalidate(key).await;
                None
            }
        }
    }

    /// Writes JSON strictly into L1 RAM with explicit TTL (0 Upstash L2 commands).
    pub async fn set_l1_json<T: Serialize>(&self, key: &str, value: &T, ttl_secs: u64) {
        if let Ok(json) = serde_json::to_string(value) {
            self.l1.set_str(key, json, ttl_secs).await;
        }
    }

    /// Invalidates an entry strictly in L1 RAM (0 Upstash L2 commands).
    pub async fn invalidate_l1(&self, key: &str) {
        self.l1.invalidate(key).await;
    }

    /// Writes a short marker into both L1 and L2 (Fail-Open) for immediate revocation tracking.
    pub async fn mark_flag(&self, key: &str, ttl_secs: u64) {
        self.l1.set_str(key, "1".to_string(), ttl_secs).await;
        self.l2.set_str_ex(key, "1", ttl_secs).await;
    }

    /// Increments an atomic TTL-bounded counter in L2 Redis (e.g., OTP/login brute-force guard).
    pub async fn incr_counter(&self, key: &str, ttl_secs: u64) -> AppResult<i64> {
        self.l2.incr_with_ttl(key, ttl_secs).await
    }

    /// Acquires a strict Fail-Close distributed lock in L2 Redis.
    pub async fn acquire_lock(&self, lock_key: &str, ttl_secs: u64) -> AppResult<LockGuard> {
        self.l2.acquire_lock(lock_key, ttl_secs).await
    }

    /// Safely releases a distributed lock owned by `guard`.
    pub async fn release_lock(&self, guard: &LockGuard) -> AppResult<()> {
        self.l2.release_lock(guard).await
    }

    /// Readiness probe helper (`Ok(false)` when Redis L2 is disabled, `Ok(true)` on PONG).
    pub async fn ping_l2(&self) -> AppResult<bool> {
        self.l2.ping().await
    }
}
