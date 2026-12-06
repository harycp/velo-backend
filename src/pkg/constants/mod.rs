//! Centralized application constants. Zero magic strings or numbers inline.

pub const HEADER_CORRELATION_ID: &str = "x-correlation-id";
pub const HEADER_WORKSPACE_ID: &str = "x-workspace-id";
pub const HEADER_IDEMPOTENCY_KEY: &str = "idempotency-key";

pub const DEFAULT_APP_NAME: &str = "velo-backend";
pub const DEFAULT_HTTP_HOST: &str = "127.0.0.1";
pub const DEFAULT_HTTP_PORT: u16 = 8080;

/// Maximum JSON request body size for standard API endpoints (256 KiB).
pub const MAX_JSON_BODY_BYTES: usize = 256 * 1024;

/// Maximum bank statement upload size enforced at transport perimeter (10 MiB).
pub const MAX_STATEMENT_UPLOAD_BYTES: usize = 10 * 1024 * 1024;

/// Maximum PDF pages accepted by the Zero-Retention statement extractor.
pub const MAX_STATEMENT_PDF_PAGES: usize = 100;

/// Maximum decompressed content stream bytes allowed per PDF page (zip-bomb defense).
pub const MAX_PDF_PAGE_DECOMPRESSED_BYTES: usize = 16 * 1024 * 1024;

/// Default TTL for staged statement import batches before automatic cleanup (48 hours).
pub const IMPORT_BATCH_TTL_HOURS: i64 = 48;

/// Upstash distributed lock prefix for per-workspace statement imports.
pub const CACHE_PREFIX_IMPORT_LOCK: &str = "lock:import:";

/// Default L1 in-memory per-IP rate limit (requests per minute). Costs 0 Redis commands.
pub const DEFAULT_RATE_LIMIT_PER_MINUTE: u32 = 120;

/// Minimum required secret length for production cryptographic keys.
pub const MIN_PRODUCTION_SECRET_LEN: usize = 32;

/// Maximum length accepted for inbound `X-Correlation-ID` headers before regenerating.
pub const MAX_CORRELATION_ID_LEN: usize = 64;

/// Default PostgreSQL pool size. Supabase Free pooler allows far more, but a small pool keeps RAM low.
pub const DEFAULT_DB_MAX_CONNECTIONS: u32 = 10;

/// Default time to wait for a free pooled connection before failing with 503.
pub const DEFAULT_DB_ACQUIRE_TIMEOUT_SECS: u64 = 5;

/// Maximum number of entries kept in the in-process L1 cache.
pub const L1_CACHE_MAX_ENTRIES: u64 = 10_000;

/// TTL used when a value read from Upstash L2 is copied into L1 (remaining L2 TTL is unknown).
pub const L1_BACKFILL_TTL_SECS: u64 = 60;

/// Hard timeout for a single Upstash command so a slow network never hangs a request.
pub const L2_COMMAND_TIMEOUT_MS: u64 = 2_000;

/// Access JWT lifetime (15 minutes).
pub const ACCESS_TOKEN_TTL_SECS: u64 = 15 * 60;

/// Refresh session lifetime (30 days).
pub const REFRESH_TOKEN_TTL_SECS: u64 = 30 * 24 * 60 * 60;

/// Cookie name used to carry HttpOnly refresh tokens for Web clients.
pub const REFRESH_COOKIE_NAME: &str = "velo_refresh_token";

/// Maximum consecutive failed password logins allowed before temporary lockout.
pub const LOGIN_MAX_FAILED_ATTEMPTS: i64 = 5;

/// Brute-force login lockout window (15 minutes).
pub const LOGIN_LOCKOUT_WINDOW_SECS: u64 = 15 * 60;

/// Redis / L1 key prefix for revoked session IDs (`jti`/`sid`).
pub const CACHE_PREFIX_SESSION_REVOKED: &str = "session:revoked:";

/// Redis key prefix for per-email login brute-force counters.
pub const CACHE_PREFIX_LOGIN_FAIL: &str = "auth:login_fail:";

/// Default workspace provisioned automatically on user registration.
pub const DEFAULT_PERSONAL_WORKSPACE_NAME: &str = "Keuangan Pribadi";
pub const DEFAULT_BASE_CURRENCY: &str = "IDR";
pub const DEFAULT_TIMEZONE_WIB: &str = "Asia/Jakarta";

/// Email OTP & password reset lifecycle settings.
pub const OTP_TTL_SECS: u64 = 10 * 60;
pub const OTP_RESEND_COOLDOWN_SECS: u64 = 60;
pub const OTP_MAX_VERIFY_ATTEMPTS: u8 = 5;

pub const CACHE_PREFIX_EMAIL_OTP: &str = "auth:otp:email:";
pub const CACHE_PREFIX_EMAIL_OTP_COOLDOWN: &str = "auth:otp:email_cd:";
pub const CACHE_PREFIX_RESET_OTP: &str = "auth:otp:reset:";
pub const CACHE_PREFIX_RESET_OTP_COOLDOWN: &str = "auth:otp:reset_cd:";

/// Mailer & external HTTP adapter defaults.
pub const DEFAULT_SMTP_PORT: u16 = 587;
pub const DEFAULT_MAIL_FROM: &str = "Velo Finance <noreply@velo.local>";
pub const EXTERNAL_HTTP_TIMEOUT_SECS: u64 = 10;
pub const GOOGLE_TOKENINFO_URL: &str = "https://oauth2.googleapis.com/tokeninfo";
pub const RESEND_EMAILS_URL: &str = "https://api.resend.com/emails";

/// Workspace RBAC L1 cache TTL (30 seconds; 0 Upstash commands on hot requests).
pub const WORKSPACE_MEMBERSHIP_CACHE_TTL_SECS: u64 = 30;
pub const CACHE_PREFIX_WORKSPACE_MEMBER: &str = "ws:member:";
pub const CACHE_PREFIX_WORKSPACE_DEFAULT: &str = "ws:default:";

/// Burn-rate pacing tolerance above elapsed calendar-day pace in basis points (1000 bps = 10.00%).
pub const BUDGET_PACING_TOLERANCE_BPS: i64 = 1000;

/// Maximum calendar months projected forward for savings goal completion date estimates (100 years).
pub const GOAL_MAX_PROJECTION_MONTHS: u32 = 1200;

/// Upcoming recurring bill "Due Soon" warning window in calendar days (WIB).
pub const BILL_DUE_SOON_DAYS: i64 = 7;

/// Historical lookback window in days for shadow subscription & price-hike detection (~6 months).
pub const SHADOW_SUBSCRIPTION_LOOKBACK_DAYS: i64 = 185;

/// Single shared L1/L2 JSON snapshot cache key for all public market ticker prices (1 Redis key total).
pub const CACHE_KEY_MARKET_PRICES_SNAPSHOT: &str = "market:prices:snapshot";

/// L1 in-process RAM TTL for market price snapshot (5 minutes — ensures multi-instance freshness).
pub const MARKET_PRICES_L1_TTL_SECS: u64 = 5 * 60;

/// L2 Upstash Redis TTL for market price snapshot (45 minutes — outlives the 30-minute refresh cycle).
pub const MARKET_PRICES_CACHE_TTL_SECS: u64 = 45 * 60;

/// Background market price sync worker cadence (30 minutes).
pub const DEFAULT_MARKET_SYNC_INTERVAL_SECS: u64 = 30 * 60;

/// Background monthly Net Worth auto-snapshot worker cadence (6 hours; idempotent UPSERT).
pub const DEFAULT_NET_WORTH_SNAPSHOT_INTERVAL_SECS: u64 = 6 * 60 * 60;

/// Public market data API base endpoints ($0 free public APIs).
pub const YAHOO_FINANCE_CHART_BASE_URL: &str = "https://query1.finance.yahoo.com/v8/finance/chart";
pub const COINGECKO_SIMPLE_PRICE_URL: &str = "https://api.coingecko.com/api/v3/simple/price";
pub const CANONICAL_FX_USDIDR_SYMBOL: &str = "FX:USDIDR";
pub const CANONICAL_GOLD_GRAM_IDR_SYMBOL: &str = "METAL:XAU_GRAM_IDR";

/// Cloudinary private attachment constraints ($0 Free Tier: 25 credits/month, images only, max 2 MiB).
pub const MAX_ATTACHMENT_IMAGE_BYTES: u32 = 2 * 1024 * 1024;
pub const ATTACHMENT_SIGNED_URL_TTL_SECS: i64 = 15 * 60;
pub const CLOUDINARY_API_BASE_URL: &str = "https://api.cloudinary.com/v1_1";
pub const CLOUDINARY_DELIVERY_BASE_URL: &str = "https://res.cloudinary.com";
