//! Centralized application constants. Zero magic strings or numbers inline.

pub const HEADER_CORRELATION_ID: &str = "x-correlation-id";
pub const HEADER_WORKSPACE_ID: &str = "x-workspace-id";
pub const HEADER_IDEMPOTENCY_KEY: &str = "idempotency-key";

pub const DEFAULT_APP_NAME: &str = "finance-backend";
pub const DEFAULT_HTTP_HOST: &str = "127.0.0.1";
pub const DEFAULT_HTTP_PORT: u16 = 8080;

/// Maximum JSON request body size for standard API endpoints (256 KiB).
pub const MAX_JSON_BODY_BYTES: usize = 256 * 1024;

/// Maximum bank statement upload size enforced at transport perimeter (10 MiB).
pub const MAX_STATEMENT_UPLOAD_BYTES: usize = 10 * 1024 * 1024;

/// Default L1 in-memory per-IP rate limit (requests per minute). Costs 0 Redis commands.
pub const DEFAULT_RATE_LIMIT_PER_MINUTE: u32 = 120;

/// Minimum required secret length for production cryptographic keys.
pub const MIN_PRODUCTION_SECRET_LEN: usize = 32;

/// Maximum length accepted for inbound `X-Correlation-ID` headers before regenerating.
pub const MAX_CORRELATION_ID_LEN: usize = 64;
