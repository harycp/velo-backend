# Velo Personal Finance Backend (`velo-backend`)

Enterprise-grade, multi-user, cross-platform (**Web**, **Desktop/Tauri**, **Android**) Personal Finance backend built in **Rust** (`axum` + `tokio` + `sqlx`) under **100% Zero-Budget ($0 Free Tier)** infrastructure constraints.

## Architecture & Engineering Guarantees

- **Strict Feature-Modular Clean Architecture** (`src/domain/`, `src/modules/<feature>/{handler, usecase, repository, ports}`, `src/pkg/`) enforced automatically by [`tests/architecture_boundaries.rs`](tests/architecture_boundaries.rs).
- **Exact Financial Arithmetic:** Zero `f32`/`f64` anywhere in `src/` (`#![deny(clippy::float_arithmetic)]`); all balances, budgets, multi-currency conversions, and moving-average investment calculations use `rust_decimal::Decimal` (`NUMERIC(18, 2)` / `NUMERIC(24, 8)`).
- **Safety & Panics Forbidden:** `#![forbid(unsafe_code)]`, `#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::todo)]`, plus `CatchPanicLayer` and graceful `SIGINT`/`SIGTERM` shutdown.
- **Multi-Tenant Security:** Zero-trust JWT access tokens (`15m`) + rotating `HttpOnly` refresh token cookies (`30d`), `X-Workspace-ID` isolation, RBAC (`OWNER`, `EDITOR`, `VIEWER`), and PostgreSQL Row-Level Security (RLS) across workspace tables.
- **Zero-Retention Bank Statements:** Password-protected Indonesian bank statement PDFs (BCA, Mandiri, BNI, BRI, SeaBank, Jago, GoPay, OVO, DANA, ShopeePay, CSV/OFX) are decrypted and parsed strictly in-memory (`lopdf`) and **never** written to disk or object storage; raw files are dropped immediately after staging.
- **Zero-Budget L1+L2 Hybrid Cache:** In-process `moka` (L1) sits in front of Upstash Redis (L2). Hot authenticated `GET` endpoints execute with **0 Upstash Redis commands** per request, keeping monthly usage far under the 500k free-tier ceiling.
- **Private Image-Only Attachments:** Cloudinary Signed Direct Upload (`type=authenticated`, `jpg/jpeg/png/webp`, max `2 MiB`) with cryptographic SHA-256 callback verification and 15-minute signed delivery URLs. `.pdf` uploads are strictly rejected (`400 DISALLOWED_ATTACHMENT_FILE_TYPE`).

## $0 Free-Tier Stack

| Component | Recommended Free-Tier Provider | Purpose |
| :--- | :--- | :--- |
| **Compute** | Render / Koyeb / Fly.io (512 MB RAM) | Distroless Rust binary (`< 30 MB` image, `< 35 MB` idle RAM) |
| **Database** | Supabase PostgreSQL (500 MB) | Supavisor Transaction Pooler (`6543`) + Direct (`5432`) migrations |
| **Cache / Locks** | Upstash Redis (500k cmds/month, TLS) | L2 cache (session revocation, idempotency, import locks, market snapshot) |
| **Transactional Email** | Brevo SMTP (300/day) or Resend (3k/mo) | Email verification OTP & password reset |
| **Private Images** | Cloudinary (25 credits/month) | Receipt photos, manual asset photos, user avatars (`type=authenticated`) |
| **Market Prices** | Yahoo Finance + CoinGecko + Spot Gold | Periodic 30-min background worker (0 external calls on user `GET`) |

## Quick Start (Local Development)

1. Copy `.env.example` to `.env` and fill in your PostgreSQL (`DATABASE_URL` / `DIRECT_DATABASE_URL`) and optional Upstash/Cloudinary/SMTP credentials:
   ```bash
   cp .env.example .env
   ```
2. Run migrations (either set `DB_AUTO_MIGRATE=true` on first boot or run `sqlx migrate run`).
3. Start the HTTP API server:
   ```bash
   cargo run --bin api
   ```
4. Verify health:
   ```bash
   curl http://127.0.0.1:8080/health
   curl http://127.0.0.1:8080/health/ready
   ```

## Docker Build & Deployment

Build the production static distroless container (runs as non-root UID `65532`):

```bash
docker build -t velo-backend:latest .
docker images velo-backend:latest
```

Run with environment variables injected at runtime (never bake `.env` into the image):

```bash
docker run --rm -p 8080:8080 \
  -e APP_ENV=production \
  -e HTTP_HOST=0.0.0.0 \
  -e HTTP_PORT=8080 \
  -e JWT_ACCESS_SECRET="replace-with-at-least-32-character-secret" \
  -e DATABASE_URL="postgres://..." \
  -e DIRECT_DATABASE_URL="postgres://..." \
  -e UPSTASH_REDIS_URL="rediss://..." \
  -e MAILER_PROVIDER=smtp \
  -e MAIL_FROM_ADDRESS="Velo Finance <noreply@example.com>" \
  -e SMTP_HOST="smtp-relay.brevo.com" \
  -e SMTP_PORT=587 \
  -e SMTP_USERNAME="..." \
  -e SMTP_PASSWORD="..." \
  -e CLOUDINARY_CLOUD_NAME="..." \
  -e CLOUDINARY_API_KEY="..." \
  -e CLOUDINARY_API_SECRET="..." \
  velo-backend:latest
```

## API Contract (OpenAPI 3.1)

The complete OpenAPI 3.1.0 specification covering all 15 modules, 58 paths, request/response envelopes (`camelCase`), required headers (`X-Workspace-ID`, `Idempotency-Key`, `X-Correlation-ID`), and the full `ErrorReason` enum is located at:

- [`docs/openapi.json`](docs/openapi.json)

## Quality Gates & Verification

```bash
# 1. Formatting
cargo fmt --all -- --check

# 2. Strict Clippy (0 warnings)
cargo clippy --all-targets -- -D warnings

# 3. Dependency advisories, bans & license audit
cargo deny check advisories bans sources

# 4. Zero code duplication (0 clones)
npx --yes jscpd@4 src/

# 5. Full test suite (unit + architecture boundaries + HTTP E2E + Zero-Redis quota audit)
cargo test --workspace
```

> **Optional Live PostgreSQL E2E:** Set `TEST_DATABASE_URL=postgres://...` before running `cargo test --workspace` to execute all live PostgreSQL integration and RLS tests against a real database.
