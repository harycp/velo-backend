//! In-process L1 RAM cache backed by `moka::future::Cache`.
//! Serves hot reads (market prices, workspace RBAC) in nanoseconds with 0 Upstash Redis commands.

use std::time::{Duration, Instant};

use moka::{future::Cache, Expiry};

#[derive(Debug, Clone)]
struct CachedEntry {
    value: String,
    ttl: Duration,
}

struct PerEntryExpiry;

impl Expiry<String, CachedEntry> for PerEntryExpiry {
    fn expire_after_create(
        &self,
        _key: &String,
        value: &CachedEntry,
        _created_at: Instant,
    ) -> Option<Duration> {
        Some(value.ttl)
    }

    fn expire_after_update(
        &self,
        _key: &String,
        value: &CachedEntry,
        _updated_at: Instant,
        _duration_until_expiry: Option<Duration>,
    ) -> Option<Duration> {
        Some(value.ttl)
    }
}

#[derive(Clone)]
pub struct MemoryCache {
    inner: Cache<String, CachedEntry>,
}

impl MemoryCache {
    #[must_use]
    pub fn new(max_capacity: u64) -> Self {
        let inner = Cache::builder()
            .max_capacity(max_capacity)
            .expire_after(PerEntryExpiry)
            .build();
        Self { inner }
    }

    pub async fn get_str(&self, key: &str) -> Option<String> {
        self.inner.get(key).await.map(|entry| entry.value)
    }

    pub async fn set_str(&self, key: &str, value: String, ttl_secs: u64) {
        let ttl = Duration::from_secs(ttl_secs.max(1));
        self.inner
            .insert(key.to_string(), CachedEntry { value, ttl })
            .await;
    }

    pub async fn invalidate(&self, key: &str) {
        self.inner.invalidate(key).await;
    }
}
