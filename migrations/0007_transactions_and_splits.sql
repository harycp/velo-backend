-- FIN-203: Core Ledger (`transactions` & `transaction_splits`) with strict accounting CHECK invariants,
-- workspace isolation indexes, deduplication unique index, and Row-Level Security.

CREATE TABLE IF NOT EXISTS transactions (
    id                        UUID           PRIMARY KEY,
    workspace_id              UUID           NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    created_by                UUID           NOT NULL REFERENCES users(id),
    tx_type                   VARCHAR(24)    NOT NULL
                              CHECK (tx_type IN ('INCOME', 'EXPENSE', 'TRANSFER', 'REFUND', 'BALANCE_ADJUSTMENT')),
    status                    VARCHAR(16)    NOT NULL DEFAULT 'COMPLETED'
                              CHECK (status IN ('COMPLETED', 'PENDING', 'VOIDED')),
    transaction_date          DATE           NOT NULL,
    posted_date               DATE,
    account_id                UUID           NOT NULL REFERENCES accounts(id),
    destination_account_id    UUID           REFERENCES accounts(id),
    category_id               UUID           REFERENCES categories(id),
    amount                    NUMERIC(19, 4) NOT NULL CHECK (amount > 0),
    adjustment_direction      VARCHAR(8)
                              CHECK (
                                  (tx_type = 'BALANCE_ADJUSTMENT' AND adjustment_direction IN ('INFLOW', 'OUTFLOW'))
                                  OR (tx_type <> 'BALANCE_ADJUSTMENT' AND adjustment_direction IS NULL)
                              ),
    fee_amount                NUMERIC(19, 4) NOT NULL DEFAULT 0 CHECK (fee_amount >= 0),
    fee_category_id           UUID           REFERENCES categories(id),
    description               VARCHAR(255)   NOT NULL,
    raw_bank_description      TEXT,
    notes                     TEXT,
    payment_method            VARCHAR(32),
    needs_category_review     BOOLEAN        NOT NULL DEFAULT FALSE,
    is_split                  BOOLEAN        NOT NULL DEFAULT FALSE,
    is_micro_interest         BOOLEAN        NOT NULL DEFAULT FALSE,
    is_reimbursable           BOOLEAN        NOT NULL DEFAULT FALSE,
    reimbursed_amount         NUMERIC(19, 4) NOT NULL DEFAULT 0 CHECK (reimbursed_amount >= 0),
    refund_of_transaction_id  UUID           REFERENCES transactions(id),
    recurring_bill_id         UUID,
    investment_tx_id          UUID,
    import_batch_id           UUID,
    source_type               VARCHAR(24)    NOT NULL DEFAULT 'MANUAL'
                              CHECK (source_type IN ('MANUAL', 'STATEMENT_IMPORT', 'RECURRING_BILL', 'INVESTMENT')),
    dedup_fingerprint         CHAR(64),
    deleted_at                TIMESTAMPTZ,
    created_at                TIMESTAMPTZ    NOT NULL DEFAULT NOW(),
    updated_at                TIMESTAMPTZ    NOT NULL DEFAULT NOW(),
    CHECK (
        (tx_type = 'TRANSFER' AND destination_account_id IS NOT NULL AND destination_account_id <> account_id)
        OR (tx_type <> 'TRANSFER' AND destination_account_id IS NULL)
    ),
    CHECK (tx_type = 'TRANSFER' OR fee_amount = 0)
);

CREATE UNIQUE INDEX IF NOT EXISTS uq_tx_dedup
    ON transactions (account_id, dedup_fingerprint)
    WHERE dedup_fingerprint IS NOT NULL AND deleted_at IS NULL;

CREATE INDEX IF NOT EXISTS idx_tx_ws_date
    ON transactions (workspace_id, transaction_date DESC, created_at DESC)
    WHERE deleted_at IS NULL;

CREATE INDEX IF NOT EXISTS idx_tx_ws_account_date
    ON transactions (workspace_id, account_id, transaction_date DESC)
    WHERE deleted_at IS NULL;

CREATE INDEX IF NOT EXISTS idx_tx_ws_dest_account
    ON transactions (workspace_id, destination_account_id, transaction_date DESC)
    WHERE destination_account_id IS NOT NULL AND deleted_at IS NULL;

CREATE INDEX IF NOT EXISTS idx_tx_ws_review
    ON transactions (workspace_id, transaction_date DESC)
    WHERE needs_category_review = TRUE AND deleted_at IS NULL;

ALTER TABLE transactions ENABLE ROW LEVEL SECURITY;

CREATE TABLE IF NOT EXISTS transaction_splits (
    id               UUID           PRIMARY KEY,
    workspace_id     UUID           NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    transaction_id   UUID           NOT NULL REFERENCES transactions(id) ON DELETE CASCADE,
    category_id      UUID           NOT NULL REFERENCES categories(id),
    amount           NUMERIC(19, 4) NOT NULL CHECK (amount > 0),
    notes            TEXT,
    is_reimbursable  BOOLEAN        NOT NULL DEFAULT FALSE,
    created_at       TIMESTAMPTZ    NOT NULL DEFAULT NOW()
);

CREATE INDEX IF NOT EXISTS idx_tx_splits_ws_tx
    ON transaction_splits (workspace_id, transaction_id);

ALTER TABLE transaction_splits ENABLE ROW LEVEL SECURITY;
