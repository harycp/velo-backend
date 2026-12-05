-- FIN-103: Core identity, custom auth sessions, multi-tenant workspaces, RBAC,
-- workspace financial ratio settings, financial institutions, and global merchant dictionary.
-- Pure PostgreSQL schema with zero lock-in to Supabase proprietary auth.users.

CREATE TABLE IF NOT EXISTS users (
    id                 UUID          PRIMARY KEY,
    email              VARCHAR(255)  NOT NULL,
    full_name          VARCHAR(120)  NOT NULL,
    password_hash      TEXT,
    google_subject_id  VARCHAR(128),
    avatar_public_id   VARCHAR(255),
    email_verified_at  TIMESTAMPTZ,
    is_active          BOOLEAN       NOT NULL DEFAULT TRUE,
    created_at         TIMESTAMPTZ   NOT NULL DEFAULT NOW(),
    updated_at         TIMESTAMPTZ   NOT NULL DEFAULT NOW()
);

CREATE UNIQUE INDEX IF NOT EXISTS uq_users_email_lower
    ON users (LOWER(email));

CREATE UNIQUE INDEX IF NOT EXISTS uq_users_google_subject_id
    ON users (google_subject_id)
    WHERE google_subject_id IS NOT NULL;

ALTER TABLE users ENABLE ROW LEVEL SECURITY;

-- Wire deferred foreign key from FIN-102 idempotency_keys now that users exists.
DO $$
BEGIN
    IF NOT EXISTS (
        SELECT 1
        FROM pg_constraint
        WHERE conname = 'fk_idempotency_keys_user'
    ) THEN
        ALTER TABLE idempotency_keys
            ADD CONSTRAINT fk_idempotency_keys_user
            FOREIGN KEY (user_id) REFERENCES users(id) ON DELETE CASCADE;
    END IF;
END $$;

CREATE TABLE IF NOT EXISTS user_sessions (
    id                  UUID         PRIMARY KEY,
    user_id             UUID         NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    refresh_token_hash  CHAR(64)     NOT NULL UNIQUE,
    client_platform     VARCHAR(20)  NOT NULL CHECK (client_platform IN ('WEB', 'DESKTOP', 'ANDROID')),
    user_agent          VARCHAR(255),
    ip_address          VARCHAR(64),
    expires_at          TIMESTAMPTZ  NOT NULL,
    revoked_at          TIMESTAMPTZ,
    created_at          TIMESTAMPTZ  NOT NULL DEFAULT NOW()
);

CREATE INDEX IF NOT EXISTS idx_user_sessions_user_active
    ON user_sessions (user_id, expires_at DESC)
    WHERE revoked_at IS NULL;

ALTER TABLE user_sessions ENABLE ROW LEVEL SECURITY;

CREATE TABLE IF NOT EXISTS workspaces (
    id              UUID          PRIMARY KEY,
    name            VARCHAR(100)  NOT NULL,
    workspace_kind  VARCHAR(20)   NOT NULL DEFAULT 'PERSONAL'
                    CHECK (workspace_kind IN ('PERSONAL', 'BUSINESS', 'HOUSEHOLD')),
    base_currency   CHAR(3)       NOT NULL DEFAULT 'IDR',
    timezone        VARCHAR(64)   NOT NULL DEFAULT 'Asia/Jakarta',
    created_by      UUID          NOT NULL REFERENCES users(id),
    archived_at     TIMESTAMPTZ,
    created_at      TIMESTAMPTZ   NOT NULL DEFAULT NOW(),
    updated_at      TIMESTAMPTZ   NOT NULL DEFAULT NOW()
);

CREATE INDEX IF NOT EXISTS idx_workspaces_created_by
    ON workspaces (created_by)
    WHERE archived_at IS NULL;

ALTER TABLE workspaces ENABLE ROW LEVEL SECURITY;

CREATE TABLE IF NOT EXISTS workspace_members (
    workspace_id  UUID         NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    user_id       UUID         NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    role          VARCHAR(16)  NOT NULL CHECK (role IN ('OWNER', 'EDITOR', 'VIEWER')),
    is_default    BOOLEAN      NOT NULL DEFAULT FALSE,
    joined_at     TIMESTAMPTZ  NOT NULL DEFAULT NOW(),
    PRIMARY KEY (workspace_id, user_id)
);

CREATE INDEX IF NOT EXISTS idx_workspace_members_user_id
    ON workspace_members (user_id);

CREATE UNIQUE INDEX IF NOT EXISTS uq_workspace_members_user_default
    ON workspace_members (user_id)
    WHERE is_default = TRUE;

ALTER TABLE workspace_members ENABLE ROW LEVEL SECURITY;

CREATE TABLE IF NOT EXISTS workspace_settings (
    workspace_id                  UUID           PRIMARY KEY REFERENCES workspaces(id) ON DELETE CASCADE,
    untracked_cash_ewallet_mode   VARCHAR(24)    NOT NULL DEFAULT 'EXPENSE'
                                  CHECK (untracked_cash_ewallet_mode IN ('EXPENSE', 'PROMPT_WALLET')),
    target_savings_rate           NUMERIC(5, 4)  NOT NULL DEFAULT 0.2000
                                  CHECK (target_savings_rate >= 0 AND target_savings_rate <= 1),
    target_emergency_fund_months  SMALLINT       NOT NULL DEFAULT 6
                                  CHECK (target_emergency_fund_months BETWEEN 1 AND 36),
    max_dsr_ratio                 NUMERIC(5, 4)  NOT NULL DEFAULT 0.3000
                                  CHECK (max_dsr_ratio >= 0 AND max_dsr_ratio <= 1),
    budget_warning_threshold      NUMERIC(5, 4)  NOT NULL DEFAULT 0.8000
                                  CHECK (budget_warning_threshold > 0 AND budget_warning_threshold <= 1),
    avg_expense_window_months     SMALLINT       NOT NULL DEFAULT 3
                                  CHECK (avg_expense_window_months BETWEEN 1 AND 12),
    max_needs_ratio               NUMERIC(5, 4)  NOT NULL DEFAULT 0.5000
                                  CHECK (max_needs_ratio >= 0 AND max_needs_ratio <= 1),
    max_wants_ratio               NUMERIC(5, 4)  NOT NULL DEFAULT 0.3000
                                  CHECK (max_wants_ratio >= 0 AND max_wants_ratio <= 1),
    max_debt_to_asset_ratio       NUMERIC(5, 4)  NOT NULL DEFAULT 0.5000
                                  CHECK (max_debt_to_asset_ratio >= 0 AND max_debt_to_asset_ratio <= 1),
    created_at                    TIMESTAMPTZ    NOT NULL DEFAULT NOW(),
    updated_at                    TIMESTAMPTZ    NOT NULL DEFAULT NOW()
);

ALTER TABLE workspace_settings ENABLE ROW LEVEL SECURITY;

CREATE TABLE IF NOT EXISTS institutions (
    code                 VARCHAR(32)   PRIMARY KEY,
    name                 VARCHAR(100)  NOT NULL,
    kind                 VARCHAR(24)   NOT NULL
                         CHECK (kind IN ('BANK', 'DIGITAL_BANK', 'EWALLET', 'CASH', 'CREDIT_CARD_ISSUER', 'INVESTMENT')),
    switching_bank_code  VARCHAR(8),
    va_routing_rules     JSONB         NOT NULL DEFAULT '{}'::jsonb,
    is_active            BOOLEAN       NOT NULL DEFAULT TRUE,
    created_at           TIMESTAMPTZ   NOT NULL DEFAULT NOW()
);

CREATE INDEX IF NOT EXISTS idx_institutions_switching_code
    ON institutions (switching_bank_code)
    WHERE switching_bank_code IS NOT NULL;

ALTER TABLE institutions ENABLE ROW LEVEL SECURITY;

CREATE TABLE IF NOT EXISTS global_merchant_dictionary (
    id                       UUID          PRIMARY KEY,
    priority                 SMALLINT      NOT NULL DEFAULT 100,
    match_operator           VARCHAR(16)   NOT NULL CHECK (match_operator IN ('EXACT', 'STARTS_WITH', 'CONTAINS')),
    pattern_upper            VARCHAR(200)  NOT NULL,
    direction                VARCHAR(16)   NOT NULL DEFAULT 'ANY' CHECK (direction IN ('INCOMING', 'OUTGOING', 'ANY')),
    canonical_merchant_name  VARCHAR(120)  NOT NULL,
    suggested_tx_type        VARCHAR(24)   NOT NULL CHECK (suggested_tx_type IN ('INCOME', 'EXPENSE', 'TRANSFER', 'REFUND')),
    suggested_category_slug  VARCHAR(64)   NOT NULL,
    is_micro_interest        BOOLEAN       NOT NULL DEFAULT FALSE,
    is_active                BOOLEAN       NOT NULL DEFAULT TRUE,
    created_at               TIMESTAMPTZ   NOT NULL DEFAULT NOW(),
    UNIQUE (match_operator, pattern_upper, direction)
);

CREATE INDEX IF NOT EXISTS idx_global_merchant_active_priority
    ON global_merchant_dictionary (priority ASC, id ASC)
    WHERE is_active = TRUE;

ALTER TABLE global_merchant_dictionary ENABLE ROW LEVEL SECURITY;
