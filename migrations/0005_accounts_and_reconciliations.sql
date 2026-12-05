-- FIN-201: Workspace-scoped Accounts (supporting Multi-Pocket hierarchy & Credit Card/Paylater
-- accounting conventions) and Account Reconciliations audit trail.

CREATE TABLE IF NOT EXISTS accounts (
    id                    UUID           PRIMARY KEY,
    workspace_id          UUID           NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    institution_code      VARCHAR(32)    NOT NULL REFERENCES institutions(code),
    parent_account_id     UUID           REFERENCES accounts(id) ON DELETE RESTRICT,
    name                  VARCHAR(100)   NOT NULL,
    account_type          VARCHAR(24)    NOT NULL
                          CHECK (account_type IN (
                              'BANK', 'EWALLET', 'CASH', 'CREDIT_CARD', 'PAYLATER', 'INVESTMENT_CASH'
                          )),
    account_number_clean  VARCHAR(50),
    account_holder_name   VARCHAR(120),
    opening_balance       NUMERIC(19, 4) NOT NULL DEFAULT 0,
    opening_balance_date  DATE           NOT NULL,
    cached_balance        NUMERIC(19, 4) NOT NULL DEFAULT 0,
    credit_limit          NUMERIC(19, 4) CHECK (credit_limit IS NULL OR credit_limit >= 0),
    notes                 TEXT,
    is_active             BOOLEAN        NOT NULL DEFAULT TRUE,
    deleted_at            TIMESTAMPTZ,
    created_at            TIMESTAMPTZ    NOT NULL DEFAULT NOW(),
    updated_at            TIMESTAMPTZ    NOT NULL DEFAULT NOW(),
    CHECK (parent_account_id IS NULL OR parent_account_id <> id)
);

CREATE UNIQUE INDEX IF NOT EXISTS uq_accounts_ws_name_active
    ON accounts (workspace_id, LOWER(name))
    WHERE deleted_at IS NULL;

CREATE INDEX IF NOT EXISTS idx_accounts_ws_active
    ON accounts (workspace_id, is_active, account_type, created_at ASC)
    WHERE deleted_at IS NULL;

CREATE INDEX IF NOT EXISTS idx_accounts_ws_number
    ON accounts (workspace_id, account_number_clean)
    WHERE account_number_clean IS NOT NULL AND deleted_at IS NULL;

CREATE INDEX IF NOT EXISTS idx_accounts_ws_parent
    ON accounts (workspace_id, parent_account_id)
    WHERE parent_account_id IS NOT NULL AND deleted_at IS NULL;

ALTER TABLE accounts ENABLE ROW LEVEL SECURITY;

CREATE TABLE IF NOT EXISTS account_reconciliations (
    id                  UUID           PRIMARY KEY,
    workspace_id        UUID           NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    account_id          UUID           NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    reconciled_by       UUID           NOT NULL REFERENCES users(id),
    statement_date      DATE           NOT NULL,
    statement_balance   NUMERIC(19, 4) NOT NULL,
    ledger_balance      NUMERIC(19, 4) NOT NULL,
    discrepancy_amount  NUMERIC(19, 4) NOT NULL,
    notes               TEXT,
    created_at          TIMESTAMPTZ    NOT NULL DEFAULT NOW()
);

CREATE INDEX IF NOT EXISTS idx_reconciliations_ws_account_date
    ON account_reconciliations (workspace_id, account_id, statement_date DESC, created_at DESC);

ALTER TABLE account_reconciliations ENABLE ROW LEVEL SECURITY;
