//! L2 Distributed Cache & Mutex Lock Adapter for Upstash Redis.
//! Enforces strict separation between Fail-Open auxiliary caching and Fail-Close distributed locking.

use std::{future::Future, time::Duration};

use redis::{
    aio::{ConnectionManager, ConnectionManagerConfig},
    AsyncCommands, Script, Value,
};
use secrecy::{ExposeSecret, SecretString};
use uuid::Uuid;

use crate::pkg::{
    constants::L2_COMMAND_TIMEOUT_MS,
    error::{AppError, AppResult, ErrorReason},
};

const LOCK_UNAVAILABLE_MSG: &str =
    "Layanan penguncian transaksi sedang tidak tersedia, silakan coba beberapa saat lagi";
const LOCK_CONTENTION_MSG: &str = "Permintaan serupa sedang diproses, silakan tunggu beberapa saat";

const LUA_RELEASE_LOCK: &str = r#"
if redis.call("GET", KEYS[1]) == ARGV[1] then
    return redis.call("DEL", KEYS[1])
else
    return 0
end
"#;

/// Ownership proof returned by `acquire_lock`. Only the holder with matching `token` can release it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LockGuard {
    key: String,
    token: String,
}

impl LockGuard {
    #[must_use]
    pub fn key(&self) -> &str {
        &self.key
    }

    #[must_use]
    pub fn token(&self) -> &str {
        &self.token
    }
}

#[derive(Clone)]
pub struct UpstashRedis {
    conn: Option<ConnectionManager>,
    command_timeout: Duration,
}

impl UpstashRedis {
    #[must_use]
    pub fn disabled() -> Self {
        Self {
            conn: None,
            command_timeout: Duration::from_millis(L2_COMMAND_TIMEOUT_MS),
        }
    }

    pub async fn connect(url: &SecretString) -> AppResult<Self> {
        Self::connect_with_timeout(url, Duration::from_millis(L2_COMMAND_TIMEOUT_MS)).await
    }

    pub async fn connect_with_timeout(url: &SecretString, timeout: Duration) -> AppResult<Self> {
        // Never leak connection URL credentials in error details.
        let client = redis::Client::open(url.expose_secret()).map_err(|_| {
            AppError::service_unavailable(LOCK_UNAVAILABLE_MSG, "Invalid Redis connection URL")
        })?;

        let cfg = ConnectionManagerConfig::new()
            .set_connection_timeout(timeout)
            .set_response_timeout(timeout)
            .set_number_of_retries(1);

        let manager =
            tokio::time::timeout(timeout, ConnectionManager::new_with_config(client, cfg))
                .await
                .map_err(|_| {
                    AppError::service_unavailable(LOCK_UNAVAILABLE_MSG, "Redis connect timeout")
                })?
                .map_err(|err| AppError::service_unavailable(LOCK_UNAVAILABLE_MSG, err))?;

        Ok(Self {
            conn: Some(manager),
            command_timeout: timeout,
        })
    }

    #[must_use]
    pub fn is_enabled(&self) -> bool {
        self.conn.is_some()
    }

    fn require_conn(&self) -> AppResult<ConnectionManager> {
        self.conn.clone().ok_or_else(|| {
            AppError::service_unavailable(LOCK_UNAVAILABLE_MSG, "Upstash Redis is not configured")
        })
    }

    async fn run_timed<F, T>(&self, fut: F) -> Result<T, String>
    where
        F: Future<Output = Result<T, redis::RedisError>>,
    {
        tokio::time::timeout(self.command_timeout, fut)
            .await
            .map_err(|_| "Redis command timed out".to_string())?
            .map_err(|err| err.to_string())
    }

    /// Verifies live Redis connectivity for readiness probes.
    /// Returns `Ok(false)` when L2 Redis is intentionally disabled, `Ok(true)` on PONG.
    pub async fn ping(&self) -> AppResult<bool> {
        let Some(mut conn) = self.conn.clone() else {
            return Ok(false);
        };

        let pong: String = self
            .run_timed(redis::cmd("PING").query_async(&mut conn))
            .await
            .map_err(|err| AppError::service_unavailable(LOCK_UNAVAILABLE_MSG, err))?;

        if pong.eq_ignore_ascii_case("PONG") {
            Ok(true)
        } else {
            Err(AppError::service_unavailable(
                LOCK_UNAVAILABLE_MSG,
                format!("Unexpected Redis PING response: {pong}"),
            ))
        }
    }

    // --- FAIL-OPEN AUXILIARY CACHE METHODS ---

    pub async fn get_str(&self, key: &str) -> Option<String> {
        let mut conn = self.conn.clone()?;
        match self.run_timed(conn.get::<_, Option<String>>(key)).await {
            Ok(val) => val,
            Err(err) => {
                tracing::warn!(redis_key = %key, error = %err, "Upstash L2 GET failed (Fail-Open)");
                None
            }
        }
    }

    pub async fn set_str_ex(&self, key: &str, value: &str, ttl_secs: u64) {
        let Some(mut conn) = self.conn.clone() else {
            return;
        };
        let ttl = ttl_secs.max(1);
        if let Err(err) = self
            .run_timed(conn.set_ex::<_, _, ()>(key, value, ttl))
            .await
        {
            tracing::warn!(redis_key = %key, error = %err, "Upstash L2 SETEX failed (Fail-Open)");
        }
    }

    pub async fn del(&self, key: &str) {
        let Some(mut conn) = self.conn.clone() else {
            return;
        };
        if let Err(err) = self.run_timed(conn.del::<_, i64>(key)).await {
            tracing::warn!(redis_key = %key, error = %err, "Upstash L2 DEL failed (Fail-Open)");
        }
    }

    // --- ATOMIC PIPELINED COUNTER (SECURITY / OTP / BRUTE-FORCE) ---

    /// Increments a key and attaches `ttl_secs` expiry in a single pipelined round-trip.
    /// Fails closed if Redis is configured but unreachable.
    pub async fn incr_with_ttl(&self, key: &str, ttl_secs: u64) -> AppResult<i64> {
        let mut conn = self.require_conn()?;

        let ttl_i64 = i64::try_from(ttl_secs.max(1)).unwrap_or(i64::MAX);
        let mut pipe = redis::pipe();
        pipe.atomic().incr(key, 1_i64).expire(key, ttl_i64).ignore();

        let (count,): (i64,) = self
            .run_timed(pipe.query_async(&mut conn))
            .await
            .map_err(|err| AppError::service_unavailable(LOCK_UNAVAILABLE_MSG, err))?;

        Ok(count)
    }

    // --- FAIL-CLOSE DISTRIBUTED MUTATION LOCKS ---

    /// Acquires an exclusive distributed lock (`SET key token NX EX ttl`).
    /// Strictly Fail-Close: errors if Redis is unavailable, and returns 409 Conflict if already locked.
    pub async fn acquire_lock(&self, lock_key: &str, ttl_secs: u64) -> AppResult<LockGuard> {
        let mut conn = self.require_conn()?;

        let token = Uuid::now_v7().to_string();
        let ttl = ttl_secs.max(1);

        let reply: Value = self
            .run_timed(
                redis::cmd("SET")
                    .arg(lock_key)
                    .arg(&token)
                    .arg("NX")
                    .arg("EX")
                    .arg(ttl)
                    .query_async(&mut conn),
            )
            .await
            .map_err(|err| AppError::service_unavailable(LOCK_UNAVAILABLE_MSG, err))?;

        match reply {
            Value::Okay => Ok(LockGuard {
                key: lock_key.to_string(),
                token,
            }),
            Value::Nil => Err(AppError::conflict(
                ErrorReason::DuplicateIdempotencyRequest,
                LOCK_CONTENTION_MSG,
            )),
            other => Err(AppError::service_unavailable(
                LOCK_UNAVAILABLE_MSG,
                format!("Unexpected Redis SET NX reply: {other:?}"),
            )),
        }
    }

    /// Safely releases a distributed lock using an atomic Lua compare-and-delete script.
    /// Guarantees a slow worker never deletes a lock later acquired by another worker.
    pub async fn release_lock(&self, guard: &LockGuard) -> AppResult<()> {
        let mut conn = self.require_conn()?;

        let script = Script::new(LUA_RELEASE_LOCK);
        let _: i64 = self
            .run_timed(
                script
                    .key(&guard.key)
                    .arg(&guard.token)
                    .invoke_async(&mut conn),
            )
            .await
            .map_err(|err| AppError::service_unavailable(LOCK_UNAVAILABLE_MSG, err))?;

        Ok(())
    }
}
