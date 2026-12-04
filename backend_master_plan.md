# Personal Finance Multi-User Platform — Backend Master Plan v2.0 (Final Locked Blueprint)

> [!IMPORTANT]
> **Status Dokumen: LOCKED BLUEPRINT (Hasil Sinkronisasi Penuh `/grill-me`).**
> Dokumen ini adalah cetak biru arsitektur backend **Multi-User Cross-Platform** (**Web-first**, siap untuk **Desktop/Tauri** & **Android**) menggunakan **Rust**, **PostgreSQL (Supabase)**, **Upstash Redis**, dan **Cloudinary**, yang dirancang khusus agar sanggup berjalan **100% Zero-Budget (\$0/bulan)** tanpa mengorbankan standar keamanan perbankan, keakuratan akuntansi, maupun kemurnian **Clean Architecture**.

---

## 1. Ringkasan Keputusan Arsitektur yang Dikunci (_Locked Decisions_)

Seluruh cabang desain telah diputuskan dan dikunci sebagai fondasi mutlak sebelum penulisan kode:

| Dimensi Arsitektur               | Keputusan Final yang Dikunci                                                                                                                                   | Alasan Teknis & Penghematan Biaya (\$0 Stack)                                                                                                                                                                                                                                                                  |
| :------------------------------- | :------------------------------------------------------------------------------------------------------------------------------------------------------------- | :------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **Target Produk & Tenancy**      | **Multi-User SaaS Berbasis `Workspace`** (`workspaces` + `workspace_members`)                                                                                  | Saat user daftar, otomatis dibuatkan 1 _Workspace Pribadi_. Siap dipakai user umum untuk memisahkan _Buku Pribadi vs Buku Usaha/Freelance_ atau _Buku Bersama Pasangan_ tanpa merombak tabel.                                                                                                                  |
| **Autentikasi & Sesi**           | **Custom Auth Mandiri di Rust** (`Argon2id` + `Google OAuth2` + **Dual-Transport Session**: `HttpOnly Cookie` untuk Web & `Bearer/JSON` untuk Desktop/Android) | **Zero Vendor Lock-in** terhadap `auth.users` Supabase. Mudah dipindah ke VPS/Neon/RDS kapan saja. Email OTP/Reset memakai `trait Mailer` (cetak di konsol saat dev, **Brevo/Gmail SMTP/Resend \$0** di produksi).                                                                                             |
| **Kebijakan File PDF Bank**      | **100% Zero-Retention In-Memory Parsing**                                                                                                                      | PDF mutasi **hanya dibaca di RAM Rust** lalu langsung dihapus detik itu juga. Menghemat **100% kuota storage** Supabase/Cloudinary sekaligus menghilangkan risiko bocornya alamat/gaji/no. rekening user!                                                                                                      |
| **Cakupan Parser Bank (Wave 1)** | **SeaBank (PDF)**, **BCA (PDF & CSV)**, **Livin' Mandiri (PDF)**, **Bank Jago (PDF)**                                                                          | Mencakup bank digital & konvensional paling dominan di Indonesia beserta dukungan dekripsi _password_ PDF _in-memory_ (seperti `DDMMYYYY` Mandiri).                                                                                                                                                            |
| **Kebijakan Commit Mutasi**      | **Fleksibel dengan Inbox `Uncategorized`** + **Auto-Propose Pembuatan Rekening**                                                                               | User baru bisa langsung upload PDF tanpa daftar rekening manual dulu (sistem baca No. Rekening & Saldo Awal dari PDF). Baris QRIS asing masuk status `needs_category_review = true` agar saldo langsung akurat tanpa memaksa user mengedit puluhan baris di awal.                                              |
| **Mode Tarik Tunai & Top-Up**    | **Adaptif per Workspace** (_Mode Praktis_ vs _Mode Detail_)                                                                                                    | Default dicatat langsung sebagai `EXPENSE` agar user yang malas mencatat uang receh tidak mengalami _"Saldo Tunai Semu"_ puluhan juta (kecuali transit antar-bank seperti `BCA -> ShopeePay -> SeaBank` tetap jadi `TRANSFER`). Otomatis jadi `TRANSFER` bila user mengaktifkan akun `CASH`/`EWALLET` terkait. |
| **Periode & Mata Uang**          | **Kalender Standar (`Tanggal 1 – Akhir Bulan`, WIB `Asia/Jakarta`)** & **1 Mata Uang Dasar per Workspace** (default `IDR`)                                     | Universal untuk seluruh pengguna tanpa kerumitan tanggal gajian tidak tetap maupun API kurs valas harian per transaksi.                                                                                                                                                                                        |
| **Kategorisasi Otomatis**        | **100% Deterministik (\$0, Tanpa LLM API)**                                                                                                                    | Prioritas: (1) _User-Learned Rules_ per Workspace $\rightarrow$ (2) _Global Indonesian Merchant Dictionary_ $\rightarrow$ (3) Masuk inbox `Uncategorized`.                                                                                                                                                     |
| **Harga Pasar Investasi**        | **Auto-Sync API Publik Gratis + Fallback Manual**                                                                                                              | Worker Rust menarik harga Kripto (**CoinGecko**), Saham IDX `.JK` & US (**Yahoo Finance**), dan **Emas Spot IDR** secara _batched_ ke cache bersama (_Fail-Open_), sedangkan Reksa Dana/SBN/Deposito memakai input manual.                                                                                     |
| **Strategi Upstash Redis**       | **Hybrid L1 Rust RAM (`moka` + `governor`) + L2 Upstash Redis (\$0 / 500k cmd/bln)**                                                                           | **KRITIS:** Mencegah jebolnya kuota 500.000 command/bulan Upstash akibat _spam request_ / bot, sambil tetap menikmati _distributed lock_, OTP TTL, dan _session revocation_ lintas instance.                                                                                                                   |
| **Cloudinary (\$0 Tier)**        | **Foto Struk Transaksi, Foto Aset Fisik, Avatar Profil**                                                                                                       | Menggunakan _Signed Direct Upload_ (`authenticated` private delivery) + batas kompresi ukuran agar hemat dari jatah 25 kredit/bulan Cloudinary.                                                                                                                                                                |
| **Struktur Kode Rust**           | **Feature-Modular Single Crate** + **Automated Architecture Boundary Test**                                                                                    | Rapi per fitur (`src/modules/<feature>/{handler, usecase, repository}`), kompilasi cepat, hemat RAM, dan dijaga otomatis oleh test pemindai _import_ terlarang.                                                                                                                                                |

---

## 2. Rekayasa Kuota "Zero-Budget (\$0/Bulan)" — Cara Agar Free Tier Tidak Jebol

> [!WARNING]
> **Analisis Kritis Kuota Upstash Free Tier (500.000 Commands/Bulan):**
> `500.000 commands / 30 hari` hanya setara **`~16.666 commands/hari`** (`~11,5 commands/menit`). Jika _Rate Limiter_ global atau pengecekan sesi memukul Upstash pada **setiap** HTTP `GET` request (3 command per request), maka hanya dengan 150 user aktif (atau 1 serangan scanner bot selama 10 menit!), kuota 500.000 command Upstash akan **habis total dalam hitungan hari**!

Untuk menjamin seluruh stack **\$0** berjalan mulus untuk ratusan hingga ribuan user tanpa menyentuh kartu kredit, backend wajib menerapkan **Arsitektur Penghematan Kuota 4-Lapis**:

### 2.1 Pembagian Tugas L1 (RAM Rust — 0 Command) vs L2 (Upstash Redis — Hemat Kuota)

| Kebutuhan Sistem                                          | Disimpan di Mana?                                                                                                       | Estimasi Konsumsi Kuota Upstash             | Alasan Kritis                                                                                                                                                       |
| :-------------------------------------------------------- | :---------------------------------------------------------------------------------------------------------------------- | :------------------------------------------ | :------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| **Global & Per-IP HTTP Rate Limiting** (Anti-DDoS / Bot)  | **L1 Rust RAM (`governor`)**                                                                                            | **0 command / bulan**                       | Bot yang menembak 50.000 request sampah langsung ditolak di memori Rust tanpa memotong 1 pun kuota Upstash!                                                         |
| **Verifikasi Access Token JWT (15 menit)**                | **Stateless EdDSA/HMAC di RAM** + L1 Cache Blacklist                                                                    | **0 command** pada request normal           | Jangan query Redis di setiap request! Upstash hanya ditulis (`SETEX session:revoked:{jti} 900 1`) saat user klik _Logout_ / _Ganti Password_.                       |
| **OTP Email, Reset Password & Brute-Force Login Counter** | **L2 Upstash Redis** (`pipeline`: `INCR` + `EXPIRE`)                                                                    | ~2.000 – 10.000 cmd / bulan                 | Hanya terpanggil saat proses Login gagal / minta OTP. Otomatis terhapus bersih oleh TTL Redis tanpa mengotori PostgreSQL.                                           |
| **Distributed Lock Mutasi Finansial & Import PDF**        | **L2 Upstash Redis** (`SET lock:ws:{id} token NX EX 30` + Lua release)                                                  | ~5.000 – 20.000 cmd / bulan                 | Mencegah _double-submit_ saat _commit_ ratusan baris PDF mutasi atau pengurangan saldo bersamaan.                                                                   |
| **Cache Harga Saham, Kripto & Emas**                      | **L1 Rust RAM (`moka`, TTL 5 mnt)** + **L2 Upstash (1 JSON Key tunggal, refresh tiap 30 mnt)** + Tabel `market_tickers` | Hanya **~1.440 cmd / bulan** (`48x sehari`) | Semua ticker populer digabung dalam **1 key JSON terkompresi** di Upstash sehingga seluruh pembacaan harga dari ribuan user dilayani oleh L1 RAM (`0 ms`, `0 cmd`)! |
| **Total Proyeksi Pemakaian Upstash**                      | —                                                                                                                       | **< 35.000 / 500.000 cmd (< 7% kuota!)**    | **Sangat aman, cepat, dan mustahil jebol oleh trafik baca!**                                                                                                        |

### 2.2 Pengamanan Kuota Supabase Free (500 MB DB + Anti-Pause 7 Hari) & Cloudinary (25 Credits)

1. **Supabase 500 MB Storage:** Karena PDF mutasi **tidak disimpan** dan foto struk masuk ke Cloudinary, database murni hanya menyimpan teks & angka. Satu baris transaksi beserta indeksnya hanya memakan `~400–500 bytes` — artinya **500 MB sanggup menampung $\pm$ 800.000 s.d. 1.000.000 transaksi finansial**! Staging mutasi yang batal di-_commit_ (`status = 'STAGED'`) otomatis dihapus bersih setelah 48 jam oleh _cleanup job_ agar tidak menumpuk sampah.
2. **Anti-Sleep Supabase Free Tier:** Supabase mematikan DB gratis jika 7 hari tanpa aktivitas. _Background Scheduler_ di dalam binary Rust yang memperbarui `market_tickers` setiap beberapa jam secara otomatis menjaga database tetap menyala 24/7.
3. **Cloudinary 25 Credits/Bulan:** Backend membatasi tanda tangan upload (`max_bytes = 2_097_152` / 2 MB, format `webp/jpg/png`) dan menyimpan dimensi standar tanpa memanggil URL _dynamic transformation_ berantai berulang-ulang.
4. **Email \$0 Tanpa Biaya Domain:** Modul `pkg::mailer` menyediakan adapter **SMTP Standar (`lettre`)** yang langsung kompatibel dengan **Brevo Free Tier (300 email/hari = 9.000 email/bulan gratis)** atau **Gmail App Password**, serta adapter **Resend API (3.000 email/bulan gratis)** dan **Console Logger** untuk lokal.

---

## 3. Hasil Bedah Forensik: Excel 12-Sheet & Mutasi Asli (SeaBank, BCA, Mandiri, Jago)

### 3.1 Transformasi 12 Sheet Excel ke Modul Aplikasi Multi-User

Seluruh 12 sheet pada template Excel Anda diangkat penuh ke backend sekaligus memperbaiki keterbatasan struktural _spreadsheet_:

- **Monthly Budget Historis:** Anggaran dikunci per bulan (`period_month`, misal `2026-10`, `2026-11`) dengan fitur _Copy dari Bulan Lalu_ + indikator **Burn-Rate Pacing** (peringatan dini jika laju belanja minggu ke-1 terlalu ngebut dibanding persentase hari bulan berjalan).
- **Virtual Savings Envelopes (`goal_allocations`):** Memperbaiki kelemahan `Rekening Penampung` Excel — satu rekening bunga tinggi (misal SeaBank) kini dapat dibagi secara virtual ke beberapa target tabungan (_Dana Darurat_, _Gadget_, _Liburan_) tanpa hitung ganda, ditambah metrik **Safe-to-Spend** harian.
- **Tipe `REFUND` (_Contra-Expense_) & `Split / Talangan Teman`:** _Refund Shopee_ (`Rp 52.515`) dan _Refund Traveloka_ (`Rp 216.980`) otomatis memotong realisasi pengeluaran kategori belanja (bukan menggelembungkan Pemasukan!), sementara fitur `is_reimbursable` memisahkan porsi uang talangan makan bersama teman agar laporan pengeluaran pribadi tetap murni.
- **Micro-Interest Rollup:** 31 baris bunga harian SeaBank (`Savings Interest` Rp 100–400/hari) ditandai `is_micro_interest = true` sehingga endpoint transaksi mendukung penggulungan (_rollup_) menjadi 1 baris ringkas di tampilan harian tanpa merusak kecocokan saldo akhir mutasi.

### 3.2 Matriks Forensik 4 Bank Gelombang Pertama & Penanganan Jebakannya

Dari pembedahan dokumen asli Oktober 2026 Anda, berikut aturan ketat yang dikunci untuk keempat parser gelombang pertama:

| Bank & Format               | Karakteristik & Jebakan Nyata di File Mutasi                                                                                                                                                                                                                                                                                                                | Solusi Deterministik di `pkg::parser` Rust                                                                                                                                                                                                                                                                                                                                     |
| :-------------------------- | :---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | :----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **SeaBank (PDF)**           | • Pemisah ribuan titik tanpa desimal (`6.925.828`).<br>• Tanggal baris tanpa tahun (`01 OCT`).<br>• Kolom `OUTGOING` & `INCOMING` sejajar angka sebelum `END BALANCE`.<br>• Ada transaksi identik di hari sama (`26 OCT: 2x PT INDOSAT Tbk 15.000`).<br>• Nama langganan tersembunyi di baris ke-3 (`ShopeePay \n Payment \n Spotify`).                     | • Tahun diambil dari header `ACCOUNT SUMMARY (01 OCT 2026 to 31 OCT 2026)`.<br>• Validasi ganda: koordinat X kolom **DAN** bukti matematika `prev_balance + in - out == end_balance` serta kecocokan dengan `STARTING/ENDING BALANCE`.<br>• `dedup_fingerprint` menyertakan `computed_end_balance` sehingga pembelian ke-2 Rp 15.000 tidak pernah terbuang sebagai duplikat!   |
| **BCA Tahapan (PDF & CSV)** | • **Kebalikan SeaBank:** pemisah ribuan koma + 2 desimal (`7,840,800.00`).<br>• Satu kolom `MUTASI` dengan akhiran `DB` untuk keluar, kosong untuk masuk.<br>• **Kolom `SALDO` BOLONG (Sparse):** hanya muncul di baris transaksi **terakhir** pada tanggal yang sama!<br>• Tanggal buku berbeda dengan tanggal kejadian (`17/10` memuat `TANGGAL :16/10`). | • Parser angka khusus `en_US` (`32,551.00`) agar tidak membengkak 100x.<br>• Saldo berjalan direkonstruksi untuk baris tengah dan diverifikasi ketat terhadap saldo akhir tiap tanggal + 4 checksum footer (`SALDO AWAL`, `MUTASI CR` + jumlah baris CR, `MUTASI DB` + jumlah baris DB, `SALDO AKHIR`).<br>• Menyimpan `transaction_date` (`16/10`) & `posted_date` (`17/10`). |
| **Livin' Mandiri (PDF)**    | • Sering terkunci **Password PDF** (umumnya tanggal lahir `DDMMYYYY`).<br>• Memuat jam lengkap (`DD MMM YYYY HH:MM:SS WIB`).<br>• Nominal bertanda `+` / `-` dengan format Indonesia (`150.000,00`).                                                                                                                                                        | • Endpoint upload menerima `pdfPassword` opsional dalam `secrecy::SecretString` (dekripsi di RAM via `lopdf`, langsung _zeroize_, tidak pernah di-log/disimpan).<br>• Verifikasi saldo per baris dari awal hingga akhir periode.                                                                                                                                               |
| **Bank Jago (PDF)**         | • Mutasi diekspor **per Kantong (Pocket)** dengan nomor rekening berbeda per kantong (contoh `JAGO 108795588359` di mutasi SeaBank Anda).<br>• Memuat kolom Sumber/Tujuan & Rincian Transaksi.                                                                                                                                                              | • Mendukung struktur `parent_account_id` pada tabel `accounts` sehingga beberapa PDF Pocket Jago milik user dapat dipetakan ke masing-masing Kantong di bawah 1 institusi Bank Jago.                                                                                                                                                                                           |

### 3.3 Deteksi Cerdas Transfer Silang & Jembatan E-Wallet (_Cross-Bank & Transit Pairing_)

1. **Direct Cross-Bank Pairing:** Mencocokkan `SeaBank 16 OCT -208.000 ke BCA 5776733829` dengan `BCA 17/10 +208.000 SWITCHING CR DR 535 HARY CAPRI` (toleransi selisih tanggal buku `±2 hari`, kecocokan kode switching bank `535`/`014`/`008`/`542`, nama pemilik, atau nomor rekening terdaftar) menjadi **1 transaksi `TRANSFER` tunggal**.
2. **Transit Wallet Bridge Pairing:** Mengenali pola penghematan biaya admin (`BCA 28/10 -5.820.000 ke VA 12208/SHOPEEPAY` + `SeaBank 28 OCT +5.820.000 dari ShopeePay` dalam jendela `≤ 24 jam`) dan menawarkan penggabungan otomatis sebagai **`TRANSFER` langsung `BCA` $\rightarrow$ `SeaBank`** di meja staging!

---

## 4. Desain Database Relasional Lengkap (PostgreSQL — Pure SQL, Portable)

### 4.1 Entity-Relationship Diagram (ERD)

```mermaid
erDiagram
    USERS ||--o{ USER_SESSIONS : "authenticates"
    USERS ||--o{ WORKSPACE_MEMBERS : "joins"
    WORKSPACES ||--o{ WORKSPACE_MEMBERS : "grants RBAC"
    WORKSPACES ||--|| WORKSPACE_SETTINGS : "configures"

    INSTITUTIONS ||--o{ ACCOUNTS : "identifies bank"
    WORKSPACES ||--o{ ACCOUNTS : "owns"
    ACCOUNTS ||--o{ ACCOUNTS : "sub-pocket"
    WORKSPACES ||--o{ CATEGORIES : "owns"
    CATEGORIES ||--o{ CATEGORIES : "sub-category"
    WORKSPACES ||--o{ CATEGORIZATION_RULES : "learns"

    ACCOUNTS ||--o{ TRANSACTIONS : "source / primary"
    ACCOUNTS ||--o{ TRANSACTIONS : "destination"
    CATEGORIES ||--o{ TRANSACTIONS : "classifies"
    TRANSACTIONS ||--o{ TRANSACTION_SPLITS : "breaks down"
    TRANSACTIONS ||--o{ TRANSACTIONS : "refund_of"
    RECURRING_BILLS ||--o{ TRANSACTIONS : "settles"
    INVESTMENT_TRANSACTIONS ||--o| TRANSACTIONS : "cash leg"

    ACCOUNTS ||--o{ IMPORT_BATCHES : "stages for"
    IMPORT_BATCHES ||--o{ IMPORT_STAGING_ROWS : "holds preview"
    ACCOUNTS ||--o{ ACCOUNT_RECONCILIATIONS : "audits balance"

    WORKSPACES ||--o{ MONTHLY_BUDGETS : "allocates"
    WORKSPACES ||--o{ SAVINGS_GOALS : "plans"
    SAVINGS_GOALS ||--o{ GOAL_ALLOCATIONS : "virtual slices"
    ACCOUNTS ||--o{ GOAL_ALLOCATIONS : "funds"

    WORKSPACES ||--o{ INVESTMENT_ASSETS : "portfolios"
    MARKET_TICKERS ||--o{ INVESTMENT_ASSETS : "prices (auto)"
    INVESTMENT_ASSETS ||--o{ INVESTMENT_TRANSACTIONS : "trades"

    WORKSPACES ||--o{ MANUAL_ASSETS : "declares"
    WORKSPACES ||--o{ LIABILITIES : "tracks debt"
    WORKSPACES ||--o{ NET_WORTH_SNAPSHOTS : "records monthly"
    WORKSPACES ||--o{ ATTACHMENTS : "links Cloudinary"
```

### 4.2 Spesifikasi Tabel, Relasi & Constraint PostgreSQL

Seluruh Primary Key menggunakan **`UUID` (UUIDv7 di-generate di Rust: `Uuid::now_v7()`)**, seluruh nilai uang menggunakan **`NUMERIC(19, 4)`** (wajib lewat `rust_decimal::Decimal`), dan seluruh timestamp menggunakan **`TIMESTAMPTZ`**.

#### 1. Layer Identity, Custom Auth & Multi-Tenant Workspace

- **`users`**
  - `id UUID PRIMARY KEY`, `email VARCHAR(255) NOT NULL`, `full_name VARCHAR(120) NOT NULL`
  - `password_hash TEXT` _(Nullable bagi user yang daftar murni lewat Google OAuth; di-hash dengan `Argon2id`)_
  - `google_subject_id VARCHAR(128) UNIQUE`
  - `avatar_public_id VARCHAR(255)` _(Cloudinary)_
  - `email_verified_at TIMESTAMPTZ`, `is_active BOOLEAN NOT NULL DEFAULT TRUE`
  - `created_at TIMESTAMPTZ`, `updated_at TIMESTAMPTZ`
  - `CREATE UNIQUE INDEX uq_users_email_lower ON users (LOWER(email));`
- **`user_sessions`** _(Mendukung Dual-Transport Refresh Token Rotation & Revocation)_
  - `id UUID PRIMARY KEY` _(dipakai sebagai `sid`/`jti`)_, `user_id UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE`
  - `refresh_token_hash CHAR(64) NOT NULL UNIQUE` _(SHA-256 dari opaque token; token asli tidak pernah disimpan mentah!)_
  - `client_platform VARCHAR(20) NOT NULL CHECK (client_platform IN ('WEB', 'DESKTOP', 'ANDROID'))`
  - `user_agent VARCHAR(255)`, `ip_address INET`
  - `expires_at TIMESTAMPTZ NOT NULL`, `revoked_at TIMESTAMPTZ`, `created_at TIMESTAMPTZ`
- **`workspaces`** & **`workspace_members`**
  - `workspaces`: `id UUID PRIMARY KEY`, `name VARCHAR(100) NOT NULL`, `workspace_kind VARCHAR(20) NOT NULL DEFAULT 'PERSONAL'` (`PERSONAL`, `BUSINESS`, `HOUSEHOLD`), `base_currency CHAR(3) NOT NULL DEFAULT 'IDR'`, `timezone VARCHAR(64) NOT NULL DEFAULT 'Asia/Jakarta'`, `created_by UUID NOT NULL REFERENCES users(id)`, `archived_at TIMESTAMPTZ`.
  - `workspace_members`: `workspace_id UUID REFERENCES workspaces(id) ON DELETE CASCADE`, `user_id UUID REFERENCES users(id) ON DELETE CASCADE`, `role VARCHAR(16) NOT NULL CHECK (role IN ('OWNER', 'EDITOR', 'VIEWER'))`, `joined_at TIMESTAMPTZ`, `PRIMARY KEY (workspace_id, user_id)`.
- **`workspace_settings`** _(Parameter Kesehatan Keuangan per Buku — dari Sheet 09 Excel)_
  - `workspace_id UUID PRIMARY KEY REFERENCES workspaces(id) ON DELETE CASCADE`
  - `untracked_cash_ewallet_mode VARCHAR(24) NOT NULL DEFAULT 'EXPENSE' CHECK (untracked_cash_ewallet_mode IN ('EXPENSE', 'PROMPT_WALLET'))` _(Mengatur mode Adaptif Tarik Tunai & Top-Up)_
  - `target_savings_rate NUMERIC(5,4) DEFAULT 0.2000`, `target_emergency_fund_months SMALLINT DEFAULT 6`, `max_dsr_ratio NUMERIC(5,4) DEFAULT 0.3000`, `budget_warning_threshold NUMERIC(5,4) DEFAULT 0.8000`, `avg_expense_window_months SMALLINT DEFAULT 3`, `max_needs_ratio NUMERIC(5,4) DEFAULT 0.5000`, `max_wants_ratio NUMERIC(5,4) DEFAULT 0.3000`, `max_debt_to_asset_ratio NUMERIC(5,4) DEFAULT 0.5000`.

#### 2. Layer Institusi, Rekening, Kategori & Kamus Aturan

- **`institutions`** _(Global Seeded)_: `code VARCHAR(32) PRIMARY KEY` (`SEABANK`, `BCA`, `MANDIRI`, `JAGO`, `BRI`, `BNI`, `SHOPEEPAY`, `GOPAY`, `OVO`, `DANA`, `CASH`, dll.), `name`, `kind`, `switching_code VARCHAR(8)`, `va_prefixes JSONB`.
- **`accounts`**:
  - `id UUID PRIMARY KEY`, `workspace_id UUID NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE`, `institution_code VARCHAR(32) NOT NULL REFERENCES institutions(code)`, `parent_account_id UUID REFERENCES accounts(id)` _(untuk Kantong/Pocket Jago)_
  - `name VARCHAR(100) NOT NULL`, `account_type VARCHAR(24) NOT NULL CHECK (account_type IN ('BANK', 'EWALLET', 'CASH', 'CREDIT_CARD', 'PAYLATER', 'INVESTMENT_CASH'))`
  - `account_number_clean VARCHAR(50)`, `account_holder_name VARCHAR(120)`
  - `opening_balance NUMERIC(19,4) NOT NULL DEFAULT 0`, `opening_balance_date DATE NOT NULL`
  - `cached_balance NUMERIC(19,4) NOT NULL DEFAULT 0`, `credit_limit NUMERIC(19,4)`
  - `is_active BOOLEAN NOT NULL DEFAULT TRUE`, `deleted_at TIMESTAMPTZ`
  - `UNIQUE (workspace_id, LOWER(name)) WHERE deleted_at IS NULL`
- **`categories`**:
  - `id UUID PRIMARY KEY`, `workspace_id UUID NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE`, `parent_id UUID REFERENCES categories(id)`
  - `name VARCHAR(80) NOT NULL`, `kind VARCHAR(16) NOT NULL CHECK (kind IN ('INCOME', 'EXPENSE'))`
  - `budget_group VARCHAR(24) CHECK ((kind = 'INCOME' AND budget_group IS NULL) OR (kind = 'EXPENSE' AND budget_group IN ('NEEDS', 'WANTS', 'DEBT_SERVICE')))`
  - `is_uncategorized_bucket BOOLEAN NOT NULL DEFAULT FALSE` _(1 kategori sistem per workspace untuk menampung mutasi asing sementara)_
  - `icon_slug VARCHAR(50)`, `color_hex CHAR(7)`, `sort_order SMALLINT`, `archived_at TIMESTAMPTZ`
- **`global_merchant_dictionary`** _(Seeded terpusat untuk semua user)_ & **`categorization_rules`** _(Spesifik per `workspace_id`)_:
  - Menyimpan pencocokan deterministik (`CONTAINS` / `STARTS_WITH` / `EXACT`, case-insensitive) dari deskripsi bank (`PAKUAN NUSANTARA`, `KCI C ACCESS`, `FMI `, `IDM `, `LWSN_`, `ALFA_`, `SAVINGS INTEREST`, `BIAYA ADM`) ke nama merchant bersih & kategori.

#### 3. Layer Buku Besar (`transactions` & `transaction_splits`)

- **`transactions`**:
  - `id UUID PRIMARY KEY`, `workspace_id UUID NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE`, `created_by UUID NOT NULL REFERENCES users(id)`
  - `tx_type VARCHAR(24) NOT NULL CHECK (tx_type IN ('INCOME', 'EXPENSE', 'TRANSFER', 'REFUND', 'BALANCE_ADJUSTMENT'))`
  - `status VARCHAR(16) NOT NULL DEFAULT 'COMPLETED' CHECK (status IN ('COMPLETED', 'PENDING', 'VOIDED'))`
  - `transaction_date DATE NOT NULL`, `posted_date DATE`
  - `account_id UUID NOT NULL REFERENCES accounts(id)`, `destination_account_id UUID REFERENCES accounts(id)`
  - `category_id UUID REFERENCES categories(id)`
  - `amount NUMERIC(19,4) NOT NULL CHECK (amount > 0)`
  - `adjustment_direction VARCHAR(8)` _(Hanya `INFLOW`/`OUTFLOW` jika `BALANCE_ADJUSTMENT`)_
  - `fee_amount NUMERIC(19,4) NOT NULL DEFAULT 0 CHECK (fee_amount >= 0)`, `fee_category_id UUID REFERENCES categories(id)`
  - `description VARCHAR(255) NOT NULL`, `raw_bank_description TEXT`, `notes TEXT`, `payment_method VARCHAR(32)`
  - `needs_category_review BOOLEAN NOT NULL DEFAULT FALSE` _(Inbox mutasi yang belum dikenali!)_
  - `is_split BOOLEAN NOT NULL DEFAULT FALSE`, `is_micro_interest BOOLEAN NOT NULL DEFAULT FALSE`
  - `is_reimbursable BOOLEAN NOT NULL DEFAULT FALSE`, `reimbursed_amount NUMERIC(19,4) NOT NULL DEFAULT 0`
  - `refund_of_transaction_id UUID REFERENCES transactions(id)`
  - `recurring_bill_id UUID REFERENCES recurring_bills(id)`, `investment_tx_id UUID REFERENCES investment_transactions(id)`
  - `import_batch_id UUID REFERENCES import_batches(id)`, `source_type VARCHAR(24) NOT NULL DEFAULT 'MANUAL'`
  - `dedup_fingerprint CHAR(64)`, `deleted_at TIMESTAMPTZ`
  - **DB Invariants:**
    - `CHECK ((tx_type = 'TRANSFER' AND destination_account_id IS NOT NULL AND destination_account_id <> account_id) OR (tx_type <> 'TRANSFER' AND destination_account_id IS NULL))`
    - `CREATE UNIQUE INDEX uq_tx_dedup ON transactions(account_id, dedup_fingerprint) WHERE dedup_fingerprint IS NOT NULL AND deleted_at IS NULL;`
    - `CREATE INDEX idx_tx_ws_review ON transactions(workspace_id, transaction_date DESC) WHERE needs_category_review = TRUE AND deleted_at IS NULL;`

#### 4. Layer Staging Mutasi Bank & Rekonsiliasi

- **`import_batches`**:
  - `id UUID PRIMARY KEY`, `workspace_id UUID NOT NULL`, `uploaded_by UUID NOT NULL`
  - `account_id UUID REFERENCES accounts(id)` _(Nullable saat status `STAGED` bila rekening belum pernah ada — dilengkapi `proposed_account_name`, `detected_account_number`, `detected_opening_balance` untuk auto-create rekening saat Commit!)_
  - `institution_code VARCHAR(32) NOT NULL`, `file_format VARCHAR(12) NOT NULL`, `file_sha256 CHAR(64) NOT NULL`, `statement_serial_number VARCHAR(100)`
  - `period_start DATE NOT NULL`, `period_end DATE NOT NULL`
  - `statement_starting_balance NUMERIC(19,4) NOT NULL`, `statement_total_incoming NUMERIC(19,4) NOT NULL`, `statement_total_outgoing NUMERIC(19,4) NOT NULL`, `statement_ending_balance NUMERIC(19,4) NOT NULL`
  - `status VARCHAR(20) NOT NULL CHECK (status IN ('STAGED', 'COMMITTED', 'DISCARDED'))`, `expires_at TIMESTAMPTZ NOT NULL` _(48 jam untuk auto-cleanup kuota DB)_.
- **`import_staging_rows`**: Menyimpan baris pratinjau hasil ekstraksi, `computed_end_balance`, `dedup_fingerprint`, `match_kind` (`NEW_ENTRY`, `EXACT_DUPLICATE`, `CROSS_BANK_SELF_TRANSFER`, `TRANSIT_BRIDGE_TRANSFER`, `ADAPTIVE_CASH_OR_TOPUP`, `REFUND_CANDIDATE`), `linked_existing_tx_id`, `proposed_tx_type`, `proposed_category_id`, `needs_review BOOLEAN`, dan `resolution_action` (`IMPORT`, `SKIP`, `MERGE_TRANSFER`).
- **`account_reconciliations`**: Mencatat titik rekonsiliasi saldo akhir mutasi bank vs saldo buku besar aplikasi (`discrepancy_amount`).

#### 5. Layer Investasi (Auto Market Ticker + Manual), Anggaran, Goals, Tagihan & Lampiran

- **`market_tickers`** _(Global Shared Price Cache lintas seluruh Workspace — Hemat API & DB!)_:
  - `symbol VARCHAR(32) PRIMARY KEY` _(misal `IDX:BBCA`, `US:AAPL`, `CRYPTO:BTC`, `METAL:XAU_GRAM_IDR`)_
  - `provider VARCHAR(20) NOT NULL CHECK (provider IN ('YAHOO', 'COINGECKO', 'SPOT_GOLD'))`
  - `quote_currency CHAR(3) NOT NULL`, `price_in_quote NUMERIC(24,8) NOT NULL`, `price_in_idr NUMERIC(24,4) NOT NULL`
  - `fetched_at TIMESTAMPTZ NOT NULL`, `last_error TEXT`
- **`investment_assets`**:
  - `id UUID PRIMARY KEY`, `workspace_id UUID NOT NULL`, `name VARCHAR(120) NOT NULL`, `asset_class VARCHAR(24) NOT NULL` (`STOCK`, `CRYPTO`, `GOLD`, `MUTUAL_FUND`, `BOND_SBN`, `DEPOSIT`, `OTHER`)
  - `pricing_mode VARCHAR(16) NOT NULL CHECK (pricing_mode IN ('AUTO_TICKER', 'MANUAL'))`
  - `ticker_symbol VARCHAR(32) REFERENCES market_tickers(symbol)` _(diisi jika `AUTO_TICKER`)_
  - `manual_market_price NUMERIC(19,4)` _(dipakai jika `MANUAL` atau fallback)_
  - `total_units NUMERIC(24,8) NOT NULL DEFAULT 0`, `total_cost_basis NUMERIC(19,4) NOT NULL DEFAULT 0`, `average_buy_price NUMERIC(19,4) NOT NULL DEFAULT 0`, `realized_pnl NUMERIC(19,4) NOT NULL DEFAULT 0`.
- **`investment_transactions`**: Riwayat `BUY`, `SELL`, `DIVIDEND` beserta `settlement_account_id` yang otomatis membuat transaksi kas tertaut.
- **`monthly_budgets`**, **`savings_goals`**, **`goal_allocations`**, **`recurring_bills`**, **`manual_assets`**, **`liabilities`**, **`net_worth_snapshots`**, **`attachments`** _(Cloudinary metadata)_, **`idempotency_keys`**.

---

## 5. Arsitektur Kode Rust, Layering Ketat, Response Code & Styling Rules

### 5.1 Struktur Direktori Final (Feature-Modular Clean Architecture)

```text
finance-backend/
├── Cargo.toml
├── clippy.toml                         # Larangan keras unwrap, expect, float_arithmetic
├── rustfmt.toml
├── migrations/                         # Pure SQL migrations (sqlx) — bebas lock-in Supabase
├── src/
│   ├── bin/
│   │   └── api.rs                      # Bootstrap Config, DB Pool, Upstash Pool, Tokio Cron Jobs, Axum Router
│   ├── lib.rs
│   ├── config/
│   │   └── mod.rs                      # Validasi env ketat saat startup (Secrets dibungkus secrecy::SecretString)
│   ├── domain/                         # LAYER 1: MURNI STRUCT, ENUM, DTO & INVARIANTS (0 Infra/HTTP/SQL!)
│   │   ├── mod.rs
│   │   ├── common.rs                   # WorkspaceAuthCtx, Pagination, CalendarPeriod
│   │   ├── auth.rs
│   │   ├── workspace.rs
│   │   ├── account.rs
│   │   ├── category.rs
│   │   ├── transaction.rs
│   │   ├── statement_import.rs
│   │   ├── budget.rs
│   │   ├── goal.rs
│   │   ├── investment.rs
│   │   ├── net_worth.rs
│   │   ├── bill.rs
│   │   ├── analytics.rs
│   │   ├── diagnostic.rs
│   │   └── attachment.rs
│   ├── modules/                        # Modul Fitur Privat — Setiap modul patuh 3 sub-folder!
│   │   ├── mod.rs
│   │   ├── auth/                       # Register, Login, Refresh, Logout, Google OAuth, OTP/Reset
│   │   │   ├── handler/
│   │   │   ├── usecase/
│   │   │   └── repository/
│   │   ├── workspace/                  # CRUD Workspace, Members RBAC, Settings
│   │   │   ├── handler/
│   │   │   ├── usecase/
│   │   │   └── repository/
│   │   ├── account/                    # {handler, usecase, repository}
│   │   ├── category/                   # {handler, usecase, repository}
│   │   ├── transaction/                # {handler, usecase, repository}
│   │   ├── statement_import/           # {handler, usecase, repository}
│   │   ├── budget/                     # {handler, usecase, repository}
│   │   ├── goal/                       # {handler, usecase, repository}
│   │   ├── investment/                 # {handler, usecase, repository}
│   │   ├── net_worth/                  # {handler, usecase, repository}
│   │   ├── bill/                       # {handler, usecase, repository}
│   │   ├── analytics/                  # Dashboard, Safe-to-Spend, 8 Financial Ratios
│   │   ├── diagnostic/                 # 20 Data Health & Reconciliation Checks
│   │   └── attachment/                 # Cloudinary Signed Upload & Private Read URL
│   └── pkg/                            # Paket Fondasi Teknis & Kontrak Terpusat
│       ├── constants/
│       │   └── mod.rs                  # Konstanta global UPPER_SNAKE_CASE (0 magic values!)
│       ├── error/                      # WAJIB TERPISAH DI FILE MASING-MASING!
│       │   ├── mod.rs
│       │   ├── code.rs                 # ResponseCode numerik (200, 201, 400, 401, 403, 404, 409, 422, 429, 500)
│       │   ├── reason.rs               # ErrorReason enum (SCREAMING_SNAKE_CASE tunggal seluruh aplikasi)
│       │   └── payload.rs              # AppError, FieldViolation, AppResult<T>, constructors
│       ├── response/
│       │   ├── mod.rs
│       │   └── envelope.rs             # ApiResponse<T> & konversi tunggal ke axum::response::Response
│       ├── middleware/
│       │   ├── correlation_id.rs       # X-Correlation-ID UUIDv7
│       │   ├── auth_guard.rs           # Dual-Transport (Cookie / Bearer) -> AuthUser extractor
│       │   ├── workspace_guard.rs      # Verifikasi akses X-Workspace-ID & Role (VIEWER/EDITOR/OWNER)
│       │   └── rate_limiter.rs         # L1 governor in-memory rate limit (0 Upstash command!)
│       ├── database/
│       │   ├── postgres.rs             # PgPool dengan statement_cache_capacity(0) untuk Supavisor
│       │   └── tx_manager.rs           # Atomic Transaction / Unit-of-Work bagi Usecase
│       ├── cache/
│       │   ├── memory_l1.rs            # moka in-process cache
│       │   └── upstash_l2.rs           # Redis client hemat kuota (Pipeline, Lock NX, OTP TTL, Fail-Open)
│       ├── parser/                     # Trait StatementParser + Checksum Verifier
│       │   ├── mod.rs
│       │   ├── checksum.rs
│       │   ├── seabank_pdf.rs
│       │   ├── bca_pdf.rs
│       │   ├── bca_csv.rs
│       │   ├── mandiri_pdf.rs
│       │   └── jago_pdf.rs
│       ├── market_data/                # Downstream Market Price Providers (Fail-Open)
│       │   ├── mod.rs
│       │   ├── yahoo_finance.rs        # IDX (.JK), US Stocks, USDIDR, Gold Futures
│       │   ├── coingecko.rs            # Batch Crypto Prices
│       │   └── sync_worker.rs          # Tokio periodic job -> L2 Upstash + market_tickers DB
│       ├── mailer/                     # Trait Mailer ($0 SMTP Brevo/Gmail, Resend, ConsoleDev)
│       │   └── mod.rs
│       ├── storage/
│       │   └── cloudinary.rs           # Signed Upload & Signed Delivery URL generator
│       ├── security/
│       │   ├── password.rs             # Argon2id hasher & verifier
│       │   └── jwt.rs                  # Access JWT + Opaque Refresh Token SHA-256 generator
│       └── time/
│           └── calendar.rs             # Otoritas waktu eksplisit WIB (Asia/Jakarta) & batas bulan
└── tests/
    ├── architecture_boundaries.rs      # CI Gate: Gagal otomatis jika ada pelanggaran import antar layer!
    └── parser_regression/              # Test presisi PDF/CSV bank & deteksi checksum rusak
```

---

### 5.2 Aturan Ketat Per Layer (Zero Compromise)

1. **`domain/` (Murni Data & Tipe Domain):**
   - Hanya berisi struct, enum, DTO Request/Response (`#[serde(rename_all = "camelCase")]`), dan validasi field (`#[derive(Validate)]`).
   - **DILARANG KERAS** meng-import `axum`, `sqlx`, `redis`, `reqwest`, `lopdf`, atau kode HTTP/DB apa pun.
   - Setiap nominal uang dan persentase wajib bertipe `rust_decimal::Decimal`. Field opsional wajib `Option<T>`.

2. **`pkg/error/` & `pkg/response/` (Kontrak Terpusat di File Terpisah):**
   - `code.rs`: Hanya mendefinisikan enum `ResponseCode` (`Ok = 200`, `Created = 201`, `BadRequest = 400`, `Unauthorized = 401`, `Forbidden = 403`, `NotFound = 404`, `Conflict = 409`, `UnprocessableEntity = 422`, `TooManyRequests = 429`, `InternalServerError = 500`, `ServiceUnavailable = 503`).
   - `reason.rs`: Satu-satunya tempat mendefinisikan enum `ErrorReason` (contoh: `InvalidCredentials`, `EmailNotVerified`, `WorkspaceAccessDenied`, `DuplicateAccountName`, `InvalidSelfTransferSameAccount`, `SplitAmountSumMismatch`, `UnsupportedStatementFormat`, `PdfPasswordRequired`, `InvalidPdfPassword`, `StatementAlreadyImported`, `StatementChecksumMismatch`, `InsufficientInvestmentUnits`, dll.). **Dilarang menulis string kode error manual di Usecase/Handler!**
   - `payload.rs`: `AppError` yang menyembunyikan `internal_source` (error SQL/jaringan dicatat ke `tracing::error!` lengkap dengan `correlation_id`, tidak pernah bocor ke JSON client).
   - `envelope.rs`: Membungkus seluruh output sukses maupun gagal dalam kontrak baku `{ success, code, status, message, correlationId, data, meta, errors }`.

3. **`pkg/middleware/` (Pertahanan Perimeter):**
   - Semua autentikasi token (Cookie Web / Bearer Mobile), pengecekan keanggotaan & role Workspace (`X-Workspace-ID` $\rightarrow$ `WorkspaceAuthCtx { user_id, workspace_id, role, correlation_id }`), serta _rate limiting_ **wajib selesai di Middleware**, tidak pernah dicampur ke dalam logika Usecase.
   - **Zero-Trust Identity:** `user_id` dan `workspace_id` tidak pernah dibaca dari body JSON.

4. **`modules/*/handler/` (Thin Protocol Adapter):**
   - Tugasnya **hanya 4 baris logis**: terima `WorkspaceAuthCtx`, validasi format input (`ValidatedJson` / `Multipart`), panggil fungsi `usecase`, kembalikan `ApiResponse`.
   - **DILARANG KERAS** ada `sqlx`, `redis`, kalkulasi uang, atau percabangan aturan bisnis di dalam `handler/`.

5. **`modules/*/usecase/` (100% Alur Logika Bisnis Murni):**
   - Satu file per aksi bisnis (`upload_statement.rs`, `commit_statement.rs`, `create_transaction.rs`, `buy_investment_asset.rs`).
   - Setiap fungsi multi-langkah wajib didokumentasikan dengan **komentar alur Bahasa Inggris bernomor urut** (`// 1. Acquire Upstash distributed lock...`, `// 2. Verify running balance...`).
   - **DILARANG KERAS** meng-import `axum`, `http::StatusCode`, `Multipart`, maupun menulis query SQL mentah! Usecase berkomunikasi lewat trait/abstraksi `Repository`, `TxManager`, `StatementParser`, `CacheStore`, dan `Mailer`.

6. **`modules/*/repository/` (Murni Persistensi Data & Isolasi Workspace):**
   - Hanya mengeksekusi query `sqlx` terparameterisasi dan memetakan baris tabel ke tipe `domain`.
   - **Hukum Anti-IDOR:** Setiap fungsi baca/tulis pada entitas keuangan **WAJIB** menerima parameter `workspace_id: Uuid` dan menyertakan `WHERE workspace_id = $1` di SQL!
   - Bulk insert ratusan baris mutasi wajib menggunakan **`UNNEST($1::uuid[], ...)`** dalam **1 round-trip SQL**, bukan `for` loop query satu per satu ke Supabase!

---

### 5.3 Aturan Code Styling & Guardrails Kualitas Rust

- **Compiler Lints Ketat di `src/lib.rs`:**
  ```rust
  #![forbid(unsafe_code)]
  #![deny(
      clippy::unwrap_used,
      clippy::expect_used,
      clippy::panic,
      clippy::todo,
      clippy::float_arithmetic
  )]
  ```
- **Flat Control Flow:** Gunakan _early return_ (`?` dan `let ... else { return Err(...); };`) di bagian atas fungsi; hindari bersarang lebih dari 2 tingkat indentasi.
- **Redaksi Rahasia Otomatis:** Password user, password PDF bank, JWT secret, Upstash token, dan Cloudinary secret wajib bertipe `secrecy::SecretString` sehingga mustahil tercetak ke log server.
- **Target Test & Boundary Check:**
  1. `tests/architecture_boundaries.rs` memverifikasi 0 kebocoran import antar layer.
  2. Unit test pada seluruh kalkulasi finansial (`Moving Average Cost Basis`, `Financial Ratios`, `Burn-Rate Pacing`, `Transfer Pairing`, `Refund Offset`).
  3. Regression test untuk keempat parser mutasi bank (`SeaBank`, `BCA PDF`, `BCA CSV`, `Mandiri PDF`, `Jago PDF`) termasuk uji mutasi rusak yang wajib melempar `ErrorReason::StatementChecksumMismatch`.

---

## 6. Urutan Tahap Pembangunan Backend (_Execution Phases_)

```mermaid
flowchart TD
    F1["Fase 1: Core Engine, Custom Auth & Workspace\n• Setup Cargo, Lints, Error/Response Contract, Architecture Test\n• Migrations 01-02 (Users, Sessions, Workspaces, RBAC, Settings)\n• Custom Auth (Argon2id, Dual Cookie/Bearer, Google OAuth, Mailer + Upstash OTP)\n• Auto-provision Default Personal Workspace & Seed Kategori Standar"]
    F2["Fase 2: Core Financial Ledger & Adaptive Accounts\n• Modul Institutions, Accounts (termasuk Sub-Pocket) & Categories/Rules\n• Modul Transactions (Income, Expense, Transfer+Fee, Refund, Splits, Talangan)\n• Inbox 'Uncategorized' (bulk categorize + auto-create learned rule)\n• Rekonsiliasi Saldo Rekening"]
    F3["Fase 3: Multi-Bank Statement Ingestion Engine\n• Trait StatementParser + Mathematical Checksum Verifier\n• Adapter: SeaBank PDF, BCA PDF & CSV, Livin' Mandiri PDF (decrypt), Jago PDF\n• Dedup Fingerprint + Cross-Bank Self-Transfer & ShopeePay Bridge Detector\n• Adaptive Cash/E-Wallet Mode + Staging Workbench & Atomic UNNEST Commit"]
    F4["Fase 4: Budgeting, Goals, Bills & Automated Investments\n• Monthly Budgets (Copy Previous + Burn-Rate Pacing)\n• Savings Goals dengan Virtual Envelopes & Recurring Bills\n• Modul Investments + Tokio Worker Auto-Sync (Yahoo/CoinGecko/Gold -> L2/L1 Cache)\n• Modul Net Worth (Manual Assets, Liabilities, Monthly Auto-Snapshot)"]
    F5["Fase 5: Analytics Dashboard, Health Checks & Cloudinary\n• Endpoint Dashboard Utama + Safe-to-Spend + 8 Financial Ratios (Skor 0-100)\n• Endpoint 20+ Diagnostics Checks (Data Quality & Balance Discrepancy)\n• Modul Attachments (Cloudinary Signed Upload & Private URL)"]

    F1 --> F2 --> F3 --> F4 --> F5
```

---

## 7. Siap Masuk ke Implementasi

Seluruh spesifikasi bisnis, skema relasional 20+ tabel, strategi penghematan kuota **\$0 Free Tier** (Supabase + Upstash + Cloudinary + SMTP), mesin pembaca mutasi 4 bank utama, serta aturan disiplin kode Rust telah terkunci utuh tanpa celah yang menggantung.

Begitu Anda memberi lampu hijau (misalnya _"Mulai Fase 1"_), kita dapat langsung mengeksekusi pembangunan bertahap mulai dari pondasi proyek Rust secara presisi sesuai blueprint ini.
