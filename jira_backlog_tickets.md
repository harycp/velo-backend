# Engineering Jira Backlog — Personal Finance Backend (Rust)

> [!IMPORTANT]
> **Cara Kerja Per-Ticket (_Ticket-Driven Workflow_):**
> Dokumen ini adalah papan kontrol pengerjaan proyek (_Single Source of Truth Backlog_) yang memecah **[backend_master_plan.md](file:///C:/Users/Hary%20Capri/.gemini/antigravity/brain/0cb7ff85-2b8b-4439-b552-11221b70af93/backend_master_plan.md)** menjadi **25 tiket vertikal yang terukur (`FIN-101` s.d. `FIN-504`)** dalam **5 Epic**.
>
> - **Aturan Emas Eksekusi:** Kita mengerjakan **1 tiket pada satu waktu**. Sebuah tiket **DILARANG** ditandai `[x] DONE` sebelum `cargo check`, `cargo clippy`, unit test tiket tersebut, dan `tests/architecture_boundaries.rs` lulus **100% tanpa warning**.
> - Untuk memulai atau melanjutkan, cukup instruksikan: **"Kerjakan FIN-101"** (dan seterusnya).

---

## Peta Ketergantungan Antar-Tiket (_Ticket Dependency Graph_)

```mermaid
flowchart LR
    subgraph E1["EPIC 1: Foundation, Auth & Workspace"]
        T101["FIN-101\nCore Skeleton & Error Contract"] --> T102["FIN-102\nDB Pool, TxManager & L1/L2 Upstash"]
        T102 --> T103["FIN-103\nAuth & Workspace Migrations"]
        T103 --> T104["FIN-104\nCustom Auth (Login/Refresh/Cookie)"]
        T104 --> T105["FIN-105\nGoogle OAuth & $0 Mailer OTP"]
        T104 --> T106["FIN-106\nWorkspace RBAC & Settings"]
    end

    subgraph E2["EPIC 2: Core Ledger & Rules"]
        T106 --> T201["FIN-201\nAccounts, Pockets & Reconcile"]
        T201 --> T202["FIN-202\nCategories & Merchant Rules"]
        T202 --> T203["FIN-203\nCore Transactions & Transfers"]
        T203 --> T204["FIN-204\nRefunds, Splits & Talangan"]
        T204 --> T205["FIN-205\nLedger Filter, Rollup & Inbox"]
    end

    subgraph E3["EPIC 3: Multi-Bank Statement Engine"]
        T203 --> T301["FIN-301\nParser Trait & Checksum Gate"]
        T301 --> T302["FIN-302\nSeaBank PDF Parser"]
        T301 --> T303["FIN-303\nBCA PDF & CSV Parser"]
        T301 --> T304["FIN-304\nMandiri & Jago PDF Parsers"]
        T302 --> T305["FIN-305\nCross-Bank & ShopeePay Pairing"]
        T303 --> T305
        T305 --> T306["FIN-306\nStaging Workbench & UNNEST Commit"]
    end

    subgraph E4["EPIC 4: Planning, Wealth & Auto-Market"]
        T204 --> T401["FIN-401\nMonthly Budgets & Pacing"]
        T201 --> T402["FIN-402\nGoals & Virtual Envelopes"]
        T203 --> T403["FIN-403\nRecurring Bills & Detector"]
        T203 --> T404["FIN-404\nInvestments & Auto Market Sync"]
        T404 --> T405["FIN-405\nNet Worth & Monthly Snapshots"]
    end

    subgraph E5["EPIC 5: Analytics, Checks & Storage"]
        T401 --> T501["FIN-501\nDashboard, Safe-to-Spend & Ratios"]
        T402 --> T501
        T403 --> T501
        T405 --> T501
        T306 --> T502["FIN-502\n20+ Data Quality Checks"]
        T501 --> T502
        T203 --> T503["FIN-503\nCloudinary Private Attachments"]
        T502 --> T504["FIN-504\nHardening, OpenAPI & Docker"]
        T503 --> T504
    end
```

---

## Ringkasan Papan Status (_Master Sprint Board_)

| Key         | Judul Tiket                                                                    | Epic   | Prioritas | SP  | Blocked By   |   Status   |
| :---------- | :----------------------------------------------------------------------------- | :----- | :-------: | :-: | :----------- | :--------: |
| **FIN-101** | Bootstrap Cargo, Strict Lints, Config, Error/Response Contract & Boundary Test | EPIC-1 |    P0     |  3  | —            | `[ ] TODO` |
| **FIN-102** | Supabase PgPool (Supavisor-Safe), TxManager & Hybrid L1/L2 Upstash Cache       | EPIC-1 |    P0     |  3  | FIN-101      | `[ ] TODO` |
| **FIN-103** | Migrasi Inti: Users, Sessions, Workspaces, RBAC & Seed Institusi/Merchant      | EPIC-1 |    P0     |  3  | FIN-102      | `[ ] TODO` |
| **FIN-104** | Custom Auth Part 1: Register (+Auto Workspace), Login, Dual-Session & Logout   | EPIC-1 |    P0     |  5  | FIN-103      | `[ ] TODO` |
| **FIN-105** | Custom Auth Part 2: Google OAuth2, OTP Email & Reset Password (\$0 Mailer)     | EPIC-1 |    P1     |  3  | FIN-104      | `[ ] TODO` |
| **FIN-106** | Modul Workspace CRUD, Member RBAC Middleware & Financial Settings              | EPIC-1 |    P0     |  3  | FIN-104      | `[ ] TODO` |
| **FIN-201** | Modul Accounts, Multi-Pocket Hierarchy & Rekonsiliasi Saldo Manual             | EPIC-2 |    P0     |  3  | FIN-106      | `[ ] TODO` |
| **FIN-202** | Modul Categories (50/30/20) & Deterministic Categorization Rule Engine         | EPIC-2 |    P0     |  3  | FIN-201      | `[ ] TODO` |
| **FIN-203** | Core Ledger: Income, Expense, Transfer + Fee Atomik & Row-Lock Saldo           | EPIC-2 |    P0     |  5  | FIN-202      | `[ ] TODO` |
| **FIN-204** | Advanced Ledger: Contra-Expense Refund, Split Transaction & Talangan Teman     | EPIC-2 |    P1     |  5  | FIN-203      | `[ ] TODO` |
| **FIN-205** | Query Engine Transaksi, Micro-Interest Rollup & Bulk Triage `Uncategorized`    | EPIC-2 |    P1     |  3  | FIN-204      | `[ ] TODO` |
| **FIN-301** | Framework `StatementParser`, Zero-Retention PDF Gate & Checksum Verifier       | EPIC-3 |    P0     |  3  | FIN-203      | `[ ] TODO` |
| **FIN-302** | Adapter Parser PDF SeaBank + Suite Regresi                                     | EPIC-3 |    P0     |  5  | FIN-301      | `[ ] TODO` |
| **FIN-303** | Adapter Parser PDF & CSV BCA Tahapan (Sparse Saldo Reconstructor)              | EPIC-3 |    P0     |  5  | FIN-301      | `[ ] TODO` |
| **FIN-304** | Adapter Parser PDF Livin' Mandiri (Decrypt Password) & Bank Jago Pocket        | EPIC-3 |    P1     |  5  | FIN-301      | `[ ] TODO` |
| **FIN-305** | Mesin Pairing Cerdas: Self-Transfer, ShopeePay Transit Bridge & Adaptive Cash  | EPIC-3 |    P0     |  5  | FIN-302, 303 | `[ ] TODO` |
| **FIN-306** | Staging Workbench API, Auto-Create Account & Atomic `UNNEST` Batch Commit      | EPIC-3 |    P0     |  5  | FIN-305      | `[ ] TODO` |
| **FIN-401** | Modul Monthly Budgets, Copy-Previous & Burn-Rate Pacing Engine                 | EPIC-4 |    P1     |  3  | FIN-204      | `[ ] TODO` |
| **FIN-402** | Modul Savings Goals & Virtual Account Envelopes (`goal_allocations`)           | EPIC-4 |    P1     |  3  | FIN-201      | `[ ] TODO` |
| **FIN-403** | Modul Recurring Bills, Auto-Paid Matcher & Shadow Subscription Detector        | EPIC-4 |    P1     |  3  | FIN-203      | `[ ] TODO` |
| **FIN-404** | Modul Portofolio Investasi & Worker Auto-Sync Harga (Yahoo, CoinGecko, Gold)   | EPIC-4 |    P1     |  5  | FIN-203, 102 | `[ ] TODO` |
| **FIN-405** | Modul Net Worth (Aset Manual, Utang/Cicilan & Auto-Snapshot Akhir Bulan)       | EPIC-4 |    P1     |  3  | FIN-404      | `[ ] TODO` |
| **FIN-501** | Dashboard Executive Aggregator, Safe-to-Spend & 8 Financial Ratios (0–100)     | EPIC-5 |    P1     |  5  | FIN-401..405 | `[ ] TODO` |
| **FIN-502** | Mesin Diagnostik 20+ Pemeriksaan Kualitas Data & Integritas Rekonsiliasi       | EPIC-5 |    P1     |  3  | FIN-306, 501 | `[ ] TODO` |
| **FIN-503** | Modul Lampiran Privat Cloudinary (Foto Struk, Aset Fisik & Avatar)             | EPIC-5 |    P2     |  3  | FIN-203      | `[ ] TODO` |
| **FIN-504** | Production Hardening, OpenAPI Spec, Distroless Dockerfile & E2E Quota Audit    | EPIC-5 |    P1     |  3  | FIN-502, 503 | `[ ] TODO` |

_Total Estimasi: **95 Story Points** (25 Tiket)._

---

## EPIC 1: Core Skeleton, Guardrails, Custom Auth & Multi-Tenant Workspace

### `[FIN-101]` Bootstrap Cargo, Strict Lints, Config, Error/Response Contract & Boundary Test

- **Type:** Architecture / Foundation | **Priority:** P0 - Blocker | **Story Points:** 3 | **Blocked By:** None
- **Files & Layers Touched:**
  - Root: `Cargo.toml`, `clippy.toml`, `rustfmt.toml`, `.env.example`, `.gitignore`
  - Entry & Config: `src/lib.rs`, `src/bin/api.rs`, `src/config/mod.rs`, `src/pkg/constants/mod.rs`
  - Error & Response Contract: `src/pkg/error/{mod.rs, code.rs, reason.rs, payload.rs}`, `src/pkg/response/{mod.rs, envelope.rs}`
  - Perimeter Middleware & Time: `src/pkg/middleware/{mod.rs, correlation_id.rs, rate_limiter.rs}`, `src/pkg/time/{mod.rs, calendar.rs}`
  - Guardrail Test: `tests/architecture_boundaries.rs`
- **Deskripsi & Aturan Ketat:**
  Membangun pondasi proyek Rust dengan aturan `#![forbid(unsafe_code)]` dan `#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::todo, clippy::float_arithmetic)]`. Memisahkan secara tegas `ResponseCode` numerik (`code.rs`), `ErrorReason` enum (`reason.rs`), `AppError` (`payload.rs`), dan JSON wrapper `ApiResponse<T>` (`envelope.rs`). Memasang middleware `X-Correlation-ID` (UUIDv7), L1 in-memory rate-limiter (`governor`, **0 Upstash command**), helper kalender standar WIB (`Asia/Jakarta`), endpoint `GET /health`, dan _Graceful Shutdown_.
- **Acceptance Criteria (Definition of Done):**
  - [ ] `ResponseCode`, `ErrorReason`, `AppError`, dan `ApiResponse<T>` berada di file terpisah sesuai spesifikasi dan menghasilkan JSON `{ success, code, status, message, correlationId, data, meta, errors }` yang identik baik saat sukses (200/201) maupun error (4xx/5xx).
  - [ ] `src/config/mod.rs` memvalidasi seluruh env var saat startup dan membungkus kredensial sensitif dengan `secrecy::SecretString`.
  - [ ] `tests/architecture_boundaries.rs` otomatis memindai seluruh file di `src/domain/`, `src/modules/*/usecase/`, `src/modules/*/handler/`, dan `src/modules/*/repository/` serta menggagalkan test bila ditemukan import terlarang antar-layer.
  - [ ] `cargo check`, `cargo clippy --all-targets -- -D warnings`, dan `cargo test` hijau 100%.

---

### `[FIN-102]` Supabase PgPool (Supavisor-Safe), TxManager & Hybrid L1/L2 Upstash Cache

- **Type:** Infrastructure | **Priority:** P0 - Blocker | **Story Points:** 3 | **Blocked By:** `FIN-101`
- **Files & Layers Touched:**
  - Database: `src/pkg/database/{mod.rs, postgres.rs, tx_manager.rs}`, `migrations/0001_extensions_and_idempotency.sql`
  - Cache & Lock: `src/pkg/cache/{mod.rs, memory_l1.rs, upstash_l2.rs}`
  - Health Check: `src/bin/api.rs` (`GET /health/ready`)
- **Deskripsi & Aturan Ketat:**
  Mengonfigurasi `sqlx::PgPool` yang aman untuk Supabase Supavisor Transaction Pooler port `6543` (`.statement_cache_capacity(0)`), membangun abstraksi `TxManager` (_Unit of Work_) untuk transaksi atomik lintas repository di layer Usecase, tabel `idempotency_keys`, serta layer cache 2-tingkat: **L1 `moka`** di RAM Rust dan **L2 Upstash Redis** (mendukung _pipelining_, distributed lock `SET key token NX EX ttl` + _safe Lua unlock_, serta pembedaan tegas metode _Fail-Open_ vs _Fail-Close_).
- **Acceptance Criteria (Definition of Done):**
  - [ ] Koneksi PostgreSQL mendukung pemisahan `DATABASE_URL` (pooler `6543` dengan `statement_cache_capacity(0)`) dan `DIRECT_DATABASE_URL` (port `5432` untuk migrasi).
  - [ ] Adapter Upstash L2 memiliki fungsi `acquire_lock` / `release_lock` (Fail-Close untuk mutasi uang) dan `get_cached_json` / `set_cached_json` (Fail-Open jika Redis timeout/kuota habis).
  - [ ] Unit/integration test memverifikasi `TxManager` berhasil melakukan _rollback_ utuh bila langkah ke-2 gagal.

---

### `[FIN-103]` Migrasi Inti: Users, Sessions, Workspaces, RBAC & Seed Institusi/Merchant

- **Type:** Database Migration & Domain | **Priority:** P0 - Blocker | **Story Points:** 3 | **Blocked By:** `FIN-102`
- **Files & Layers Touched:**
  - Migrations: `migrations/0002_users_auth_workspaces.sql`, `migrations/0003_seed_institutions_and_merchants.sql`
  - Domain: `src/domain/{common.rs, auth.rs, workspace.rs}`
- **Deskripsi & Aturan Ketat:**
  Membuat tabel SQL murni (bebas ketergantungan `auth.users` Supabase): `users`, `user_sessions`, `workspaces`, `workspace_members` (`OWNER`, `EDITOR`, `VIEWER`), `workspace_settings`, `institutions`, dan `global_merchant_dictionary`. Mengisi data awal (_seed_) institusi finansial Indonesia (`SEABANK` kode switching `535`, `BCA` `014`, `MANDIRI` `008`, `JAGO` `542`, `BRI` `002`, `BNI` `009`, `SHOPEEPAY` dengan rule VA BCA `12208`, `GOPAY`, `OVO`, `DANA`, `CASH`) serta kamus awal merchant populer Indonesia (`KCI C ACCESS`, `PAKUAN NUSANTARA`, `IOTERA`, `PARKEE`, `INDOMARET`, `IDM `, `ALFA_`, `FMI `, `LWSN_`, `SPBU`, `SAVINGS INTEREST`, `BIAYA ADM`).
- **Acceptance Criteria (Definition of Done):**
  - [ ] Seluruh migrasi berjalan mulus (`sqlx migrate run`) dan bersifat idempoten pada data _seed_ (`ON CONFLICT DO NOTHING`).
  - [ ] Seluruh model & DTO di `src/domain/{common,auth,workspace}.rs` murni bebas dari import `sqlx`/`axum`, menggunakan `Decimal` untuk angka rasio, dan `#[serde(rename_all = "camelCase")]`.

---

### `[FIN-104]` Custom Auth Part 1: Register (+Auto Workspace), Login, Dual-Session & Logout

- **Type:** Feature / Security | **Priority:** P0 - Blocker | **Story Points:** 5 | **Blocked By:** `FIN-103`
- **Files & Layers Touched:**
  - Security & Guard: `src/pkg/security/{mod.rs, password.rs, jwt.rs}`, `src/pkg/middleware/auth_guard.rs`
  - Module Auth: `src/modules/auth/{mod.rs, handler/http.rs, usecase/{mod.rs, register.rs, login.rs, refresh_session.rs, logout.rs}, repository/postgres.rs}`
- **Deskripsi & Aturan Ketat:**
  Implementasi penuh `POST /api/v1/auth/register`, `POST /auth/login`, `POST /auth/refresh`, `POST /auth/logout`, dan `GET /auth/me`:
  1. Password di-hash menggunakan **Argon2id**.
  2. Saat registrasi sukses, dalam **1 transaksi atomik PostgreSQL** langsung membuat: `users` $\rightarrow$ 1 `workspaces` default (`"Keuangan Pribadi"`, `IDR`) $\rightarrow$ `workspace_members` (`OWNER`) $\rightarrow$ `workspace_settings` default $\rightarrow$ 19 `categories` standar dari template Excel + 1 kategori sistem `Belum Dikategorikan`!
  3. **Dual-Transport Session:** Jika header/body `clientPlatform == "WEB"`, _Refresh Token_ dikirim via `HttpOnly; Secure; SameSite=Lax` Cookie; untuk `DESKTOP` & `ANDROID`, dikembalikan di body JSON. _Refresh Token_ di-hash `SHA-256` di tabel `user_sessions` dengan rotasi token setiap refresh (_Reuse Detection_).
  4. _Login Brute-Force Limiter_ (maks 5 gagal / 15 menit per email) & daftar hitam `jti` saat logout disimpan di **Upstash Redis** menggunakan pipeline tunggal.
- **Acceptance Criteria (Definition of Done):**
  - [ ] Handler tipis (0 logika bisnis), Usecase berisi komentar alur Bahasa Inggris bernomor urut (0 import `axum`/`sqlx`), Repository 100% SQL terparameterisasi.
  - [ ] Middleware `auth_guard` mengekstrak `AuthenticatedUser` secara _Zero-Trust_ tanpa memukul Upstash pada pembacaan normal (hanya cek L1 cache / daftar cabut sesi).
  - [ ] Unit test Usecase & Handler mencakup skenario sukses, email duplikat (`DuplicateEmail`), password salah + terkunci _rate-limit_, rotasi refresh token, dan pencabutan sesi.

---

### `[FIN-105]` Custom Auth Part 2: Google OAuth2, OTP Email & Reset Password (\$0 Mailer)

- **Type:** Feature / Security | **Priority:** P1 - Critical | **Story Points:** 3 | **Blocked By:** `FIN-104`
- **Files & Layers Touched:**
  - Mailer Adapter: `src/pkg/mailer/{mod.rs, smtp.rs, resend.rs, console.rs}`
  - Module Auth: `src/modules/auth/usecase/{google_oauth.rs, send_otp.rs, verify_email.rs, forgot_password.rs, reset_password.rs}` + endpoints di `handler/http.rs`
- **Deskripsi & Aturan Ketat:**
  Menyediakan `trait Mailer` dengan 3 implementasi bebas biaya: `ConsoleMailer` (development lokal), `SmtpMailer` (`lettre` untuk Brevo Free 300 email/hari atau Gmail App Password), dan `ResendMailer`. Menyimpan kode OTP 6-digit (di-hash) & token reset password di Upstash Redis dengan TTL ketat (10 menit) + batas maksimal permintaan ulang (_cooldown_ 60 detik). Mendukung login/registrasi satu klik dengan Google ID Token / OAuth2 (`POST /api/v1/auth/google`) termasuk penautan akun otomatis bila email sudah terverifikasi.
- **Acceptance Criteria (Definition of Done):**
  - [ ] Kode OTP tidak pernah dicetak di log produksi (`ConsoleMailer` hanya aktif jika `APP_ENV=development`).
  - [ ] Percobaan tebak OTP salah > 5x otomatis menghanguskan OTP tersebut di Upstash Redis.
  - [ ] Setelah `reset_password` sukses, seluruh sesi aktif lama user di `user_sessions` otomatis di-_revoke_.

---

### `[FIN-106]` Modul Workspace CRUD, Member RBAC Middleware & Financial Settings

- **Type:** Feature / API | **Priority:** P0 - Blocker | **Story Points:** 3 | **Blocked By:** `FIN-104`
- **Files & Layers Touched:**
  - Middleware: `src/pkg/middleware/workspace_guard.rs`
  - Module Workspace: `src/modules/workspace/{mod.rs, handler/http.rs, usecase/{create_workspace.rs, list_workspaces.rs, manage_members.rs, update_settings.rs}, repository/postgres.rs}`
- **Deskripsi & Aturan Ketat:**
  Membangun middleware `WorkspaceGuard` yang membaca header `X-Workspace-ID` (atau fallback ke default workspace user jika tidak dikirim), memverifikasi keanggotaan user (dengan cache L1 singkat 30 detik agar tidak query ulang terus-menerus), dan menyuntikkan `WorkspaceAuthCtx { user_id, workspace_id, role, base_currency, correlation_id }` ke handler. Menyediakan endpoint CRUD Workspace (membuat buku kedua misal _Usaha Sampingan_ atau _Rumah Tangga_), undang/ubah role anggota (`OWNER`, `EDITOR`, `VIEWER`), serta `GET / PATCH /api/v1/workspaces/current/settings` untuk target rasio keuangan & mode tarik tunai adaptif.
- **Acceptance Criteria (Definition of Done):**
  - [ ] User dengan role `VIEWER` otomatis ditolak (`403 FORBIDDEN` / `ErrorReason::InsufficientWorkspaceRole`) pada seluruh endpoint mutasi (`POST`/`PATCH`/`PUT`/`DELETE`).
  - [ ] User yang bukan anggota workspace mendapat `403` / `404` tanpa membocorkan keberadaan workspace user lain (Anti-IDOR).
  - [ ] Unit test penuh untuk middleware RBAC dan pengaturan rasio keuangan.

---

## EPIC 2: Core Financial Ledger, Accounts, Categories & Learned Rules

### `[FIN-201]` Modul Accounts, Multi-Pocket Hierarchy & Rekonsiliasi Saldo Manual

- **Type:** Feature / API | **Priority:** P0 - Blocker | **Story Points:** 3 | **Blocked By:** `FIN-106`
- **Files & Layers Touched:**
  - Migration & Domain: `migrations/0004_accounts_categories_rules.sql`, `src/domain/account.rs`
  - Module Account: `src/modules/account/{mod.rs, handler/http.rs, usecase/{create_account.rs, list_accounts.rs, update_account.rs, archive_account.rs, reconcile_balance.rs}, repository/postgres.rs}`
- **Deskripsi & Aturan Ketat:**
  Mengangkat _Sheet 04 Accounts_ Excel ke multi-user Workspace: mendukung `BANK`, `EWALLET`, `CASH`, `CREDIT_CARD`, `PAYLATER`, dan `INVESTMENT_CASH`, termasuk `parent_account_id` untuk sub-kantong (Pocket Bank Jago / SeaBank). Normalisasi digit nomor rekening (`901768830616`, `5776733829`) untuk _auto-matching_ mutasi. Menyediakan ringkasan agregat _Total Kas Likuid_ vs _Total Utang Kartu Kredit/Paylater_, serta fitur pencocokan `Saldo Menurut Bank` (`POST /accounts/{id}/reconcile`) yang mencatat selisih di `account_reconciliations`.
- **Acceptance Criteria (Definition of Done):**
  - [ ] Menolak nama rekening kembar dalam 1 Workspace (`ErrorReason::DuplicateAccountName`).
  - [ ] Kartu Kredit / Paylater mengikuti konvensi akuntansi bersih: saldo awal `0`, transaksi belanja mengurangi saldo menjadi negatif (= kewajiban tagihan), dan bayar tagihan adalah `TRANSFER` masuk ke kartu tersebut.
  - [ ] Seluruh query di `account/repository/postgres.rs` mengunci `WHERE workspace_id = $1`.

---

### `[FIN-202]` Modul Categories (50/30/20) & Deterministic Categorization Rule Engine

- **Type:** Feature / API | **Priority:** P0 - Blocker | **Story Points:** 3 | **Blocked By:** `FIN-201`
- **Files & Layers Touched:**
  - Domain: `src/domain/category.rs`
  - Module Category: `src/modules/category/{mod.rs, handler/http.rs, usecase/{crud_category.rs, crud_rule.rs, evaluate_rules.rs}, repository/postgres.rs}`
- **Deskripsi & Aturan Ketat:**
  Mengelola kategori `INCOME` & `EXPENSE` (2 level: kategori induk & sub-kategori opsional) yang wajib memetakan pengeluaran ke kelompok 50/30/20 (`NEEDS` / Kebutuhan, `WANTS` / Keinginan, `DEBT_SERVICE` / Cicilan & Utang), serta melindungi kategori sistem `Belum Dikategorikan` (`is_uncategorized_bucket = true`) agar tidak bisa dihapus user. Membangun mesin pencocokan deterministik murni di Rust (`evaluate_rules`): mengevaluasi aturan Workspace user berdasarkan `priority` (`EXACT` $\rightarrow$ `STARTS_WITH` $\rightarrow$ `CONTAINS`, _case-insensitive_, bebas ReDoS) lalu jatuh ke `global_merchant_dictionary`.
- **Acceptance Criteria (Definition of Done):**
  - [ ] Menolak pembuatan kategori `EXPENSE` tanpa `budget_group` atau `INCOME` yang diberi `budget_group` (`ErrorReason::CategoryKindMismatch`).
  - [ ] Unit test membuktikan string nyata mutasi seperti `"QRIS IDM FIEV SPBU TAMAN"`, `"KCI C Access Topup"`, `"PAKUAN NUSANTARA"`, dan `"LWSN_6A35_STASIUN SUDIRMA"` terpetakan tepat ke kategori masing-masing dalam `< 1 ms`.

---

### `[FIN-203]` Core Ledger: Income, Expense, Transfer + Fee Atomik & Row-Lock Saldo

- **Type:** Feature / Core Ledger | **Priority:** P0 - Blocker | **Story Points:** 5 | **Blocked By:** `FIN-202`
- **Files & Layers Touched:**
  - Migration & Domain: `migrations/0005_transactions_and_splits.sql`, `src/domain/transaction.rs`
  - Module Transaction: `src/modules/transaction/{mod.rs, handler/http.rs, usecase/{create_transaction.rs, update_transaction.rs, delete_transaction.rs, balance_calculator.rs}, repository/postgres.rs}`
- **Deskripsi & Aturan Ketat:**
  Jantung utama pencatatan uang: `INCOME`, `EXPENSE`, `TRANSFER` (mendukung `fee_amount` + `fee_category_id` atomik, misal transfer Rp 20.000 + admin Rp 1.000 memotong rekening asal Rp 21.000 dan menambah rekening tujuan Rp 20.000), serta `BALANCE_ADJUSTMENT`.
  - **Keamanan Konkurensi:** Setiap mutasi wajib mengunci baris `accounts` terkait menggunakan `SELECT ... FOR UPDATE` dalam urutan UUID terurut (`min(src, dst)` dulu baru `max(src, dst)` untuk **mencegah Deadlock PostgreSQL** saat 2 transfer berlawanan arah jalan bersamaan!) serta mendukung header `Idempotency-Key`.
  - Saat transaksi di-_edit_ (misal nominal atau rekening asal diubah) atau di-_soft-delete_, efek saldo lama dibatalkan (_reverse_) dan efek baru diterapkan secara atomik.
- **Acceptance Criteria (Definition of Done):**
  - [ ] Urutan penguncian `SELECT ... FOR UPDATE` terurut berdasarkan `account_id` untuk menjamin bebas _deadlock_.
  - [ ] Menolak `TRANSFER` ke rekening yang sama (`InvalidSelfTransferSameAccount`) atau nominal `<= 0`.
  - [ ] Test skenario lengkap: buat, ubah rekening/nominal/jenis (misal dari `EXPENSE` diubah jadi `TRANSFER`), dan hapus transaksi — `cached_balance` seluruh rekening terbukti 100% konsisten dengan `opening_balance + SUM(riwayat)`.

---

### `[FIN-204]` Advanced Ledger: Contra-Expense Refund, Split Transaction & Talangan Teman

- **Type:** Feature / Core Ledger | **Priority:** P1 - Critical | **Story Points:** 5 | **Blocked By:** `FIN-203`
- **Files & Layers Touched:**
  - Module Transaction: `src/modules/transaction/usecase/{create_split.rs, link_refund.rs, settle_reimbursement.rs}` + perluasan `repository/postgres.rs` & `handler/http.rs`
- **Deskripsi & Aturan Ketat:**
  Menyelesaikan 3 skenario dunia nyata yang tidak mampu ditangani Excel:
  1. **Contra-Expense (`REFUND`):** Menambah saldo rekening penerima dan memotong _realisasi pengeluaran_ kategori terkait (bisa ditautkan opsional via `refund_of_transaction_id` ke transaksi belanja asli seperti _Refund Shopee_ / _Refund Traveloka_ dengan validasi total refund `<=` nominal belanja asli).
  2. **Split Transactions (`transaction_splits`):** Memecah 1 transaksi bank menjadi beberapa kategori pengeluaran/piutang dengan validasi ketat `SUM(splits.amount) == transaction.amount` (`SplitAmountSumMismatch`).
  3. **Talangan Teman (`is_reimbursable` & `POST /transactions/{id}/settle-reimbursement`):** Saat makan bersama Rp 235.000 dan ditalangi Rp 150.000 untuk teman, saldo bank tetap berkurang Rp 235.000, tetapi saat teman mentransfer ganti Rp 150.000 dan ditautkan ke pelunasan talangan, pengeluaran makan bersih pribadi terkoreksi menjadi Rp 85.000 tanpa memalsukan angka penghasilan!
- **Acceptance Criteria (Definition of Done):**
  - [ ] `REFUND` terbukti tidak menambah total `Pemasukan` bulanan dan tepat mengurangi realisasi `Pengeluaran` kategori terkait.
  - [ ] Pelunasan talangan menolak nominal melebihi sisa piutang (`ReimbursedExceedsTransactionAmount`).
  - [ ] Unit test komprehensif untuk ketiga alur beserta efek saldonya.

---

### `[FIN-205]` Query Engine Transaksi, Micro-Interest Rollup & Bulk Triage `Uncategorized`

- **Type:** Feature / API | **Priority:** P1 - Critical | **Story Points:** 3 | **Blocked By:** `FIN-204`
- **Files & Layers Touched:**
  - Module Transaction: `src/modules/transaction/usecase/{list_transactions.rs, bulk_categorize.rs}` + `repository/postgres.rs` + `handler/http.rs`
- **Deskripsi & Aturan Ketat:**
  Membangun endpoint pencarian & filter buku besar berkecepatan tinggi (`GET /api/v1/transactions` dengan filter rentang tanggal/bulan, `accountId`, `categoryId`, `txType`, `status`, `needsCategoryReview=true`, `q` teks deskripsi, dan pagination) termasuk mode `?collapseMicroInterest=true` yang menggulung baris bunga harian (`Savings Interest`) per rekening per bulan menjadi 1 ringkasan rapi. Menambahkan endpoint `POST /api/v1/transactions/bulk-categorize` untuk merapikan puluhan transaksi `Uncategorized` sekaligus dan (jika flag `createRule = true`) otomatis menyimpan aturan ke `categorization_rules`!
- **Acceptance Criteria (Definition of Done):**
  - [ ] Query `list_transactions` menggunakan indeks komposit tanpa $N+1$ query saat memuat rincian split.
  - [ ] Mode `collapseMicroInterest=true` berhasil menyatukan 31 baris bunga harian SeaBank tanpa mengubah perhitungan total pemasukan dan saldo akhir.
  - [ ] `bulk-categorize` memperbarui baris menggunakan `WHERE workspace_id = $1 AND id = ANY($2::uuid[])` dalam 1 eksekusi SQL.

---

## EPIC 3: Multi-Bank Statement Ingestion & Smart Reconciliation Engine

### `[FIN-301]` Framework `StatementParser`, Zero-Retention PDF Gate & Checksum Verifier

- **Type:** Parser Engine | **Priority:** P0 - Blocker | **Story Points:** 3 | **Blocked By:** `FIN-203`
- **Files & Layers Touched:**
  - Migration & Domain: `migrations/0006_statement_imports.sql`, `src/domain/statement_import.rs`
  - Parser Core: `src/pkg/parser/{mod.rs, pdf_extractor.rs, checksum.rs, fingerprint.rs}`
- **Deskripsi & Aturan Ketat:**
  Membangun pondasi ekstraksi mutasi bank _Zero-Retention_:
  1. Validasi ukuran maksimum (`10 MB`), verifikasi _magic bytes_ (`%PDF-` atau teks CSV), batas halaman PDF (`<= 100 halaman`), perhitungan hash `SHA-256` file, dan dekripsi PDF ber-password di RAM (`SecretString` langsung di-_zeroize_, buffer PDF tidak pernah menyentuh disk/Cloudinary!).
  2. Mendefinisikan `trait StatementParser` (`can_parse`, `parse`) yang menghasilkan `ParsedStatement { institution_code, serial_number, account_number, holder_name, period_start, period_end, starting_balance, total_incoming, total_outgoing, ending_balance, rows }`.
  3. **Mathematical Checksum Gate (`checksum.rs`):** Memverifikasi `starting_balance + SUM(incoming) - SUM(outgoing) == ending_balance` serta kecocokan per baris terhadap saldo berjalan. Membangkitkan `dedup_fingerprint` deterministik yang menyertakan `computed_end_balance` sehingga transaksi kembar sah di hari yang sama (seperti `2x PT INDOSAT Tbk 15.000` pada `26 OCT` SeaBank) **tidak pernah** hilang terbuang!
- **Acceptance Criteria (Definition of Done):**
  - [ ] Jika 1 Rupiah saja pada `rows` dimanipulasi sehingga tidak cocok dengan `ending_balance`, `checksum::verify` wajib mengembalikan `ErrorReason::StatementChecksumMismatch` lengkap dengan nomor baris pelanggar.
  - [ ] Dua transaksi identik pada tanggal yang sama dengan saldo akhir berbeda menghasilkan 2 `dedup_fingerprint` unik, tetapi tetap menghasilkan fingerprint yang 100% sama jika file yang sama diunggah ulang.

---

### `[FIN-302]` Adapter Parser PDF SeaBank + Suite Regresi

- **Type:** Parser Engine | **Priority:** P0 - Blocker | **Story Points:** 5 | **Blocked By:** `FIN-301`
- **Files & Layers Touched:**
  - Parser: `src/pkg/parser/seabank_pdf.rs`
  - Regression Tests: `tests/parser_regression/seabank_test.rs`
- **Deskripsi & Aturan Ketat:**
  Implementasi `SeaBankPdfParser` berdasarkan bedah forensik mutasi 13 halaman asli SeaBank:
  - Mengekstrak `S/N` (`S01-...`), nama pemilik, `SEABANK ACCOUNT`, rentang periode (`01 OCT 2026 to 31 OCT 2026` untuk menurunkan tahun pada tanggal baris `01 OCT`), dan tabel `ACCOUNT SUMMARY`.
  - Mem-parsing angka format titik ribuan Indonesia (`6.925.828` $\rightarrow$ `Decimal`).
  - Menentukan arah `OUTGOING` vs `INCOMING` menggunakan posisi koordinat X kolom **diperkuat** pembuktian delta `prev_balance` $\rightarrow$ `end_balance`.
  - Memecah sel `TRANSACTION` multi-baris secara cerdas: memisahkan nama merchant/penerima (`Hary Capri`, `Bubur Ayam Cirebon Pak He`, `ShopeePay`), informasi bank & rekening lawan (`JAGO 108795588359`, `BCA 5776733829`, `GoPay 085174183150`), sub-tipe (`Payment`, `Transfer`, `Interest`, `Cash Withdrawal`, `Top Up - eWallet`), dan catatan baris ke-3 (`Spotify`), termasuk menangani baris tanpa sub-tipe (`Others`).
- **Acceptance Criteria (Definition of Done):**
  - [ ] Lulus test regresi terhadap struktur seluruh variasi baris pada sampel SeaBank (bunga harian, QRIS multi-baris, transfer keluar/masuk, tarik tunai Indomaret, `Refund - Shopee`, `Top Up + Fee`, `ShopeePay + Spotify`, `Others`, dan transaksi kembar `PT INDOSAT Tbk`).
  - [ ] Total `incoming`, `outgoing`, dan `ending_balance` terverifikasi 100% akurat tanpa selisih Rp 1 pun.

---

### `[FIN-303]` Adapter Parser PDF & CSV BCA Tahapan (Sparse Saldo Reconstructor)

- **Type:** Parser Engine | **Priority:** P0 - Blocker | **Story Points:** 5 | **Blocked By:** `FIN-301`
- **Files & Layers Touched:**
  - Parser: `src/pkg/parser/{bca_pdf.rs, bca_csv.rs}`
  - Regression Tests: `tests/parser_regression/bca_test.rs`
- **Deskripsi & Aturan Ketat:**
  Implementasi `BcaPdfParser` & `BcaCsvParser` berdasarkan bedah forensik mutasi asli Rekening Tahapan BCA:
  - Mem-parsing angka format `en_US` koma ribuan + 2 desimal (`7,840,800.00` $\rightarrow$ `Decimal`) dan mendeteksi arah `OUTGOING` dari suffix `DB` pada kolom `MUTASI` (kosong = `INCOMING`).
  - **Sparse `SALDO` Reconstructor:** Menangani fakta bahwa BCA hanya mencetak angka `SALDO` pada baris transaksi **terakhir** di tanggal yang sama — menghitung `computed_end_balance` untuk setiap baris tengah dan memvalidasi kecocokannya tepat saat bertemu baris ber-`SALDO` di akhir tanggal tersebut!
  - Mengekstrak tanggal kejadian asli di dalam `KETERANGAN` (`TANGGAL :16/10` pada baris tanggal buku `17/10`), kode switching bank (`SWITCHING CR DR 535`, `BIF TRANSFER DR 002`), Virtual Account (`12208/SHOPEEPAY`, `22222/TRAVELOKA`), kode refund (`RFNDVA`), serta payroll (`PAYROLL`).
  - Memverifikasi 4 checksum footer halaman terakhir: `SALDO AWAL`, `MUTASI CR` + **jumlah transaksi CR**, `MUTASI DB` + **jumlah transaksi DB**, dan `SALDO AKHIR`!
- **Acceptance Criteria (Definition of Done):**
  - [ ] Lulus test regresi penuh termasuk kasus 4 transaksi di tanggal `17/10` di mana 3 baris pertama tidak memiliki kolom `SALDO`, 2 baris refund terpisah (`215,480.00` + `1,500.00`), dan validasi hitungan jumlah baris CR (`6`) & DB (`7`).
  - [ ] Mendukung ekspor CSV KlikBCA/myBCA dengan pengkodean UTF-8 maupun Windows-1252.

---

### `[FIN-304]` Adapter Parser PDF Livin' Mandiri (Decrypt Password) & Bank Jago Pocket

- **Type:** Parser Engine | **Priority:** P1 - Critical | **Story Points:** 5 | **Blocked By:** `FIN-301`
- **Files & Layers Touched:**
  - Parser: `src/pkg/parser/{mandiri_pdf.rs, jago_pdf.rs}`
  - Regression Tests: `tests/parser_regression/{mandiri_test.rs, jago_test.rs}`
- **Deskripsi & Aturan Ketat:**
  Implementasi parser gelombang pertama untuk **Livin' by Mandiri e-Statement PDF** (termasuk alur pengembalian `ErrorReason::PdfPasswordRequired` bila file terenkripsi dan password belum diberikan, atau `ErrorReason::InvalidPdfPassword` bila password `DDMMYYYY` salah, parsing timestamp WIB & format `+/- 150.000,00`) serta **Bank Jago Pocket History PDF** (mendukung ekstraksi nomor kantong spesifik, nama sumber/tujuan, dan validasi saldo akhir).
- **Acceptance Criteria (Definition of Done):**
  - [ ] File PDF terenkripsi tanpa password mengembalikan HTTP `422` dengan `status: "PDF_PASSWORD_REQUIRED"` (bukan `500` atau `UnsupportedStatementFormat`) sehingga UI bisa memunculkan input password PDF.
  - [ ] Lulus suite test regresi untuk fixture sintetik/tersanitasi Livin' Mandiri & Bank Jago lengkap dengan pemeriksaan checksum saldo.

---

### `[FIN-305]` Mesin Pairing Cerdas: Self-Transfer, ShopeePay Transit Bridge & Adaptive Cash

- **Type:** Business Logic / Usecase | **Priority:** P0 - Blocker | **Story Points:** 5 | **Blocked By:** `FIN-302`, `FIN-303`
- **Files & Layers Touched:**
  - Module Statement Import: `src/modules/statement_import/{mod.rs, usecase/{upload_statement.rs, pairing_engine.rs}}`
- **Deskripsi & Aturan Ketat:**
  Otak rekonsiliasi cerdas saat file diunggah (`POST /api/v1/imports/upload`):
  1. Memeriksa duplikasi file (`file_sha256` / `statement_serial_number`) & mengambil _distributed lock_ Upstash (`lock:import:{workspace_id}`).
  2. Mencocokkan nomor rekening di PDF ke `accounts` Workspace; jika belum terdaftar, menyiapkan proposal _Auto-Create Account_ beserta `opening_balance` dari `STARTING BALANCE` PDF!
  3. **3-Layer Pairing & Adaptive Routing:**
     - _Exact Dedup_: Menandai `SKIP` pada baris yang `dedup_fingerprint`-nya sudah ada di tabel `transactions`.
     - _Direct Cross-Bank Self-Transfer_: Memasangkan mutasi antar-rekening milik Workspace yang sama (contoh `SeaBank 16 Okt -208.000` $\leftrightarrow$ `BCA 17 Okt +208.000 SWITCHING CR DR 535`, jendela `±2 hari`) ke `linked_existing_tx_id` agar tidak tercatat dua kali!
     - _E-Wallet Transit Bridge_: Mendeteksi uang keluar ke VA E-Wallet (`12208/SHOPEEPAY`) yang diikuti uang masuk senilai persis sama di rekening bank lain dalam `≤ 24 jam` (contoh `Rp 5.820.000`, `Rp 600.000`, `Rp 218.000`) dan mengusulkan penggabungan sebagai `TRANSFER` langsung antar-bank!
     - _Fee Pairing_: Mengikat baris `Fee Rp 1.000` tepat di bawah baris transfer/top-up menjadi `fee_amount` pada induknya.
     - _Adaptive Cash/Top-Up Rule_: Jika `Cash Withdrawal` / `Top-Up E-Wallet` tidak punya akun `CASH`/`EWALLET` aktif di Workspace (dan bukan transit bridge), otomatis diusulkan sebagai `EXPENSE` sesuai mode adaptif!
- **Acceptance Criteria (Definition of Done):**
  - [ ] Mengunggah PDF SeaBank diikuti PDF BCA pada periode yang sama di unit test berhasil mendeteksi pasangan transfer `Rp 208.000` (beda 1 hari tanggal buku) dan ketiga jembatan transit ShopeePay (`218rb`, `600rb`, `5,82jt`) dengan akurasi 100%!
  - [ ] Tidak ada satu byte pun file PDF yang tersimpan ke disk maupun database setelah fungsi selesai.

---

### `[FIN-306]` Staging Workbench API, Auto-Create Account & Atomic `UNNEST` Batch Commit

- **Type:** Feature / API | **Priority:** P0 - Blocker | **Story Points:** 5 | **Blocked By:** `FIN-305`
- **Files & Layers Touched:**
  - Module Statement Import: `src/modules/statement_import/{handler/http.rs, usecase/{get_batch.rs, update_staging_rows.rs, commit_batch.rs, cleanup_expired.rs}, repository/postgres.rs}`
- **Deskripsi & Aturan Ketat:**
  Menyelesaikan alur kerja pratinjau dan penyimpanan akhir mutasi bank:
  - `GET /api/v1/imports/{batchId}` (melihat ringkasan & daftar baris staging dengan filter `needsReview`), `PATCH /imports/{batchId}/rows` (mengubah kategori/aksi baris & centang _"Simpan sebagai aturan otomatis"_), `DELETE /imports/{batchId}` (batal).
  - `POST /api/v1/imports/{batchId}/commit`: Dalam **1 transaksi ACID PostgreSQL** (+ kunci Upstash + `Idempotency-Key`):
    1. Jika rekening baru disetujui, buat entri `accounts` otomatis.
    2. Baris yang belum punya kategori tetap masuk dengan kategori sistem `Belum Dikategorikan` + `needs_category_review = true`.
    3. Eksekusi **bulk insert `UNNEST`** ke `transactions` dalam 1 round-trip SQL (super cepat untuk 300+ baris!).
    4. Tautkan pasangan transfer silang yang sudah ada (`MERGE_TRANSFER`) tanpa mendebet ganda.
    5. Perbarui `cached_balance` rekening, simpan `categorization_rules` baru, dan rekam checkpoint saldo akhir bank ke `account_reconciliations`.
- **Acceptance Criteria (Definition of Done):**
  - [ ] Commit 200 baris staging hanya mengeksekusi bulk SQL (`UNNEST`), selesai dalam `< 100 ms` lokal, dan 100% _rollback_ jika terjadi pelanggaran integritas.
  - [ ] Commit ulang `batchId` yang sama ditolak aman (`ErrorReason::ImportBatchNotStaged`).
  - [ ] Job pembersih menghapus batch `STAGED` yang lewat `expires_at` (48 jam) agar kuota 500 MB Supabase tetap bersih.

---

## EPIC 4: Budgeting, Virtual Savings Envelopes, Bills, Automated Investments & Net Worth

### `[FIN-401]` Modul Monthly Budgets, Copy-Previous & Burn-Rate Pacing Engine

- **Type:** Feature / API | **Priority:** P1 - Critical | **Story Points:** 3 | **Blocked By:** `FIN-204`
- **Files & Layers Touched:**
  - Migration & Domain: `migrations/0007_budgets_goals_bills.sql`, `src/domain/budget.rs`
  - Module Budget: `src/modules/budget/{mod.rs, handler/http.rs, usecase/{upsert_budgets.rs, copy_previous_month.rs, get_budget_summary.rs}, repository/postgres.rs}`
- **Deskripsi & Aturan Ketat:**
  Mengangkat _Sheet 03 Monthly Budget_ dengan isolasi periode bulanan (`YYYY-MM`, kalender 1 s.d. akhir bulan WIB). Menghitung realisasi bersih (`Pengeluaran + Fee - Refund - Talangan Terbayar`), memisahkan _Pengeluaran di Luar Anggaran_, mendukung salin cepat plafon dari bulan sebelumnya (`POST /budgets/{periodMonth}/copy-previous`), serta menghitung status ganda: status batas (`SAFE`, `WARNING` $\ge 80\%$, `EXCEEDED` $> 100\%$) dan **Burn-Rate Pacing** (`PACING_TOO_FAST` bila persentase pemakaian melampaui laju hari berjalan secara signifikan).
- **Acceptance Criteria (Definition of Done):**
  - [ ] Mengubah anggaran bulan November terbukti tidak mengubah riwayat anggaran dan persentase bulan Oktober.
  - [ ] Transaksi `REFUND` dan pelunasan `is_reimbursable` terbukti mengurangi angka realisasi kategori anggaran pada periode tersebut.

---

### `[FIN-402]` Modul Savings Goals & Virtual Account Envelopes (`goal_allocations`)

- **Type:** Feature / API | **Priority:** P1 - Critical | **Story Points:** 3 | **Blocked By:** `FIN-201`
- **Files & Layers Touched:**
  - Domain: `src/domain/goal.rs`
  - Module Goal: `src/modules/goal/{mod.rs, handler/http.rs, usecase/{crud_goal.rs, allocate_envelope.rs}, repository/postgres.rs}`
- **Deskripsi & Aturan Ketat:**
  Mengangkat _Sheet 06 Savings Goals_ sekaligus menambal celah Excel: memungkinkan 1 rekening bank (misal SeaBank) dibagi ke dalam beberapa _Virtual Envelopes_ (`goal_allocations`) dengan penjagaan bisnis ketat `SUM(allocated_amount pada rekening X) <= X.cached_balance` (`GoalAllocationExceedsAccountBalance`). Menghitung sisa kebutuhan dana, _Setoran Dibutuhkan / Bulan_, _Estimasi Tanggal Tercapai_, dan status (`ON_TRACK` / `BEHIND`), serta menjaga tepat maksimal 1 goal aktif bertanda `is_emergency_fund = true` per Workspace untuk rasio Dana Darurat.
- **Acceptance Criteria (Definition of Done):**
  - [ ] Menolak alokasi virtual yang totalnya melebihi saldo kas aktual di rekening penampung.
  - [ ] Perhitungan proyeksi tanggal tercapai dan kebutuhan setoran bulanan aman terhadap pembagian nol (`planned_monthly_amount == 0` atau target sudah tercapai 100%).

---

### `[FIN-403]` Modul Recurring Bills, Auto-Paid Matcher & Shadow Subscription Detector

- **Type:** Feature / API | **Priority:** P1 - Critical | **Story Points:** 3 | **Blocked By:** `FIN-203`
- **Files & Layers Touched:**
  - Domain: `src/domain/bill.rs`
  - Module Bill: `src/modules/bill/{mod.rs, handler/http.rs, usecase/{crud_bill.rs, list_upcoming_bills.rs, detect_subscriptions.rs}, repository/postgres.rs}`
- **Deskripsi & Aturan Ketat:**
  Mengangkat _Sheet 08 Bills & Subscriptions_: mendukung tagihan rutin `MONTHLY` & `YEARLY` (menangani tanggal jatuh tempo `29/30/31` pada bulan pendek seperti Februari secara presisi!), menghitung beban setara bulanan (`tahunan / 12`), menandai status otomatis `PAID` pada bulan berjalan bila ada transaksi bertaut `recurring_bill_id` atau cocok dengan `match_pattern`, serta endpoint pendeteksi **Shadow Subscriptions & Kenaikan Harga** dari histori mutasi berulang.
- **Acceptance Criteria (Definition of Done):**
  - [ ] Tagihan bertanggal jatuh tempo `31` otomatis jatuh pada `28/29 Februari` dan `30 April` tanpa error kalender.
  - [ ] Peringatan _Terlambat_ & _Segera Jatuh Tempo ($\le 7$ hari)_ dihitung akurat berdasarkan tanggal hari ini di zona waktu WIB.

---

### `[FIN-404]` Modul Portofolio Investasi & Worker Auto-Sync Harga (Yahoo, CoinGecko, Gold)

- **Type:** Feature & Background Worker | **Priority:** P1 - Critical | **Story Points:** 5 | **Blocked By:** `FIN-203`, `FIN-102`
- **Files & Layers Touched:**
  - Migration & Domain: `migrations/0008_investments_and_networth.sql`, `src/domain/investment.rs`
  - Market Data Providers: `src/pkg/market_data/{mod.rs, yahoo_finance.rs, coingecko.rs, spot_gold.rs, sync_worker.rs}`
  - Module Investment: `src/modules/investment/{mod.rs, handler/http.rs, usecase/{crud_asset.rs, record_trade.rs}, repository/postgres.rs}`
- **Deskripsi & Aturan Ketat:**
  Mengangkat _Sheet 07 Investments_ dengan presisi unit `NUMERIC(24, 8)`:
  1. Mencatat `BUY`, `SELL`, dan `DIVIDEND` secara kronologis; menghitung _Weighted Moving Average Cost Basis_, _Realized PnL_ saat `SELL` (menolak jual melebihi unit yang dimiliki: `InsufficientInvestmentUnits`), _Unrealized PnL_, dan secara atomik memotong/menambah saldo `settlement_account_id` di tabel `transactions`!
  2. **Auto-Sync Harga Publik (\$0 & Hemat Kuota):** Worker Tokio berjalan berkala tiap 30 menit menarik harga batch Kripto (CoinGecko), Saham IDX `.JK` & US + kurs `USDIDR=X` (Yahoo Finance), serta harga Emas Spot per gram IDR, menyimpannya ke tabel `market_tickers` + **1 JSON snapshot tunggal di Upstash L2** + **L1 `moka` cache** (prinsip **Fail-Open**: jika API eksternal gagal/limit, portofolio tetap tampil cepat memakai harga cache terakhir + fallback manual untuk SBN/Reksa Dana).
- **Acceptance Criteria (Definition of Done):**
  - [ ] Pembelian bertahap pada harga berbeda diikuti penjualan sebagian menghitung _Harga Rata-rata_, _Sisa Modal_, dan _Realized PnL_ yang sama persis dengan rumus akuntansi _Moving Average_.
  - [ ] Ribuan pembacaan portofolio user terbukti mengambil harga dari L1 `moka` / `market_tickers` dengan **0 panggilan langsung** ke API Yahoo/CoinGecko dari HTTP request user!

---

### `[FIN-405]` Modul Net Worth (Aset Manual, Utang/Cicilan & Auto-Snapshot Akhir Bulan)

- **Type:** Feature & Background Worker | **Priority:** P1 - Critical | **Story Points:** 3 | **Blocked By:** `FIN-404`
- **Files & Layers Touched:**
  - Domain: `src/domain/net_worth.rs`
  - Module Net Worth: `src/modules/net_worth/{mod.rs, handler/http.rs, usecase/{crud_manual_asset.rs, crud_liability.rs, get_net_worth.rs, snapshot_worker.rs}, repository/postgres.rs}`
- **Deskripsi & Aturan Ketat:**
  Mengangkat _Sheet 05 Net Worth_: CRUD `manual_assets` (Emas Fisik, Properti, Kendaraan) dan `liabilities` (KPR, Cicilan Kendaraan, KTA lengkap dengan sisa pokok, cicilan/bulan, sisa tenor). Menghitung _Real-Time Net Worth_ (`Kas & Setara Kas + Nilai Pasar Investasi + Aset Manual − Tagihan Kartu Kredit/Paylater − Sisa Pokok Utang Lain`) serta menjalankan _Background Worker_ otomatis perekam `net_worth_snapshots` bulanan untuk grafik tren pertumbuhan kekayaan bersih (`Rp` dan `%` MoM).
- **Acceptance Criteria (Definition of Done):**
  - [ ] Saldo negatif pada akun `CREDIT_CARD` / `PAYLATER` otomatis dihitung sebagai penambah `Total Kewajiban` (bukan pengurang aset kas negatif yang membingungkan).
  - [ ] Snapshot bulanan bersifat idempoten (`UPSERT` per `workspace_id, snapshot_month`).

---

## EPIC 5: Executive Dashboard, Financial Health Ratios, 20+ Diagnostics & Cloudinary

### `[FIN-501]` Dashboard Executive Aggregator, Safe-to-Spend & 8 Financial Ratios (0–100)

- **Type:** Feature / Analytics | **Priority:** P1 - Critical | **Story Points:** 5 | **Blocked By:** `FIN-401`, `FIN-402`, `FIN-403`, `FIN-405`
- **Files & Layers Touched:**
  - Domain: `src/domain/analytics.rs`
  - Module Analytics: `src/modules/analytics/{mod.rs, handler/http.rs, usecase/{get_dashboard.rs, get_financial_ratios.rs}, repository/postgres.rs}`
- **Deskripsi & Aturan Ketat:**
  Menggabungkan seluruh output _Sheet 01 Dashboard_, _Sheet 10 Financial Ratios_, dan _Sheet 12 Calc_ dalam query paralel super cepat (`tokio::try_join!`):
  1. **5 KPI Utama + Delta Bulan Lalu:** Pemasukan, Pengeluaran Bersih, Arus Kas Bersih, Savings Rate, dan Net Worth.
  2. **Metrik Baru "Safe-to-Spend" & Batas Aman Harian:** Kas likuid bebas setelah dikurangi alokasi tabungan virtual, sisa tagihan rutin bulan ini, dan sisa anggaran kebutuhan pokok, dibagi sisa hari bulan berjalan.
  3. **Data Grafik:** Arus Kas 12 Bulan, Tren Net Worth 12 Bulan, Alokasi Pengeluaran per Kategori, 6 Pengeluaran Terbesar vs Anggaran, Tagihan Terdekat, Progres Tujuan Tabungan, serta _Insight Teks Otomatis_.
  4. **8 Rasio Kesehatan Keuangan & Skor Komposit `0–100`:** Savings Rate, Dana Darurat (bulan terhadap rata-rata $N$ bulan pengeluaran), DSR Cicilan, Porsi Kebutuhan (+cicilan), Porsi Keinginan, Rasio Utang/Aset, Pertumbuhan Net Worth, dan Return Investasi (`Baik = 1`, `Waspada = 0.5`, `Kurang = 0`).
- **Acceptance Criteria (Definition of Done):**
  - [ ] Seluruh rasio aman terhadap pembagian nol (jika bulan baru belum ada pemasukan/pengeluaran, status kembali `NO_DATA` tanpa NaN/panic, persis seperti perilaku aman di Excel).
  - [ ] Eksekusi paralel `get_dashboard` teruji mengembalikan payload lengkap secara konsisten.

---

### `[FIN-502]` Mesin Diagnostik 20+ Pemeriksaan Kualitas Data & Integritas Rekonsiliasi

- **Type:** Feature / Diagnostics | **Priority:** P1 - Critical | **Story Points:** 3 | **Blocked By:** `FIN-306`, `FIN-501`
- **Files & Layers Touched:**
  - Domain: `src/domain/diagnostic.rs`
  - Module Diagnostic: `src/modules/diagnostic/{mod.rs, handler/http.rs, usecase/run_health_checks.rs, repository/postgres.rs}`
- **Deskripsi & Aturan Ketat:**
  Mengangkat _Sheet 11 Checks_ menjadi audit integritas otomatis (`GET /api/v1/diagnostics/checks`) yang mengembalikan status keseluruhan (`ALL_OK`, `HAS_WARNINGS`, `HAS_ERRORS`) beserta daftar temuan & panduan perbaikan:
  - **Level Error:** Selisih `cached_balance` rekening vs kalkulasi ulang `opening_balance + SUM(ledger)` (harus selalu `0`!), transaksi mutasi bank yang belum sempat dirapikan bila ada anomali.
  - **Level Warning / Perhatian:** Jumlah transaksi di inbox `Uncategorized` (`needs_category_review`), selisih saldo aplikasi vs `ENDING BALANCE` mutasi PDF terakhir (`account_reconciliations`), rekening non-kartu kredit bersaldo negatif, pengeluaran di luar anggaran, total anggaran melebihi pemasukan bulan ini, transaksi berstatus `PENDING`, transaksi bertanggal masa depan tidak wajar, serta tagihan rutin yang sudah lewat jatuh tempo.
- **Acceptance Criteria (Definition of Done):**
  - [ ] Setiap item pemeriksaan mengembalikan kode unik (`CHK_01`..`CHK_20`), tingkat keparahan (`ERROR` / `WARNING`), jumlah temuan, status (`OK` / `ACTION_NEEDED`), dan pesan cara memperbaiki.

---

### `[FIN-503]` Modul Lampiran Privat Cloudinary (Foto Struk, Aset Fisik & Avatar)

- **Type:** Feature / Storage Integration | **Priority:** P2 - High | **Story Points:** 3 | **Blocked By:** `FIN-203`
- **Files & Layers Touched:**
  - Migration & Domain: `migrations/0009_attachments.sql`, `src/domain/attachment.rs`
  - Storage Client: `src/pkg/storage/{mod.rs, cloudinary.rs}`
  - Module Attachment: `src/modules/attachment/{mod.rs, handler/http.rs, usecase/{sign_upload.rs, confirm_attachment.rs, delete_attachment.rs}, repository/postgres.rs}`
- **Deskripsi & Aturan Ketat:**
  Integrasi Cloudinary ramah kuota gratis (25 credits/bulan):
  1. `POST /api/v1/attachments/upload-signature`: Menghasilkan parameter _Signed Direct Upload_ (`type = authenticated`, `folder = workspaces/{ws_id}/receipts`, batas ukuran `2 MB`, ekstensi gambar saja — **menolak keras upload file `.pdf` ke Cloudinary!**).
  2. `POST /api/v1/attachments`: Memverifikasi signature balikan Cloudinary secara kriptografis sebelum menyimpan metadata `public_id` ke tabel `attachments` (tertaut ke `TRANSACTION`, `MANUAL_ASSET`, atau `USER_AVATAR`).
  3. Menghasilkan _Signed Delivery URL_ berbatas waktu (TTL 15 menit) saat detail transaksi/aset dibuka, dan menghapus aset di Cloudinary saat lampiran dihapus.
- **Acceptance Criteria (Definition of Done):**
  - [ ] Percobaan meminta signature untuk tipe `.pdf` ditolak (`400 BAD_REQUEST`) demi menjaga aturan privasi Zero-Retention PDF.
  - [ ] Verifikasi signature SHA-1/SHA-256 Cloudinary mencegah klien memalsukan `public_id` milik workspace lain.

---

### `[FIN-504]` Production Hardening, OpenAPI Spec, Distroless Dockerfile & E2E Quota Audit

- **Type:** DevOps / Quality Gate | **Priority:** P1 - Critical | **Story Points:** 3 | **Blocked By:** `FIN-501`, `FIN-502`, `FIN-503`
- **Files & Layers Touched:**
  - Deployment & Docs: `Dockerfile`, `.dockerignore`, `docs/openapi.json` (atau generator `utoipa`), `README.md`
  - E2E Verification: `tests/e2e_smoke_and_quota_test.rs`
- **Deskripsi & Aturan Ketat:**
  Tahap penguncian akhir kesiapan produksi sebelum diserahkan ke pengembangan Frontend Web, Desktop, dan Android:
  1. Multi-stage `Dockerfile` (`cargo-chef` + image runtime minimal `distroless` / `alpine` non-root user) dengan ukuran image `< 30 MB` dan pemakaian RAM idle `< 35 MB` agar aman di layanan hosting container gratis (Render / Koyeb / Fly).
  2. Dokumentasi kontrak API lengkap (`OpenAPI 3.1`) yang mendokumentasikan seluruh endpoint, DTO `camelCase`, header `X-Workspace-ID`, `Idempotency-Key`, dan seluruh kamus `ErrorReason`.
  3. Audit E2E akhir: memastikan `tests/architecture_boundaries.rs` lulus 100%, _test coverage_ logika bisnis $\ge 90\%$, dan penghitung command Redis membuktikan 100 request `GET` beruntun memakan **0 command Upstash**.
- **Acceptance Criteria (Definition of Done):**
  - [ ] Build container Docker berhasil dan binary menyala dengan non-root UID.
  - [ ] Seluruh test suite (`cargo test --workspace`) dan linter (`cargo clippy -- -D warnings`) hijau 100% tanpa satupun pengecualian.
