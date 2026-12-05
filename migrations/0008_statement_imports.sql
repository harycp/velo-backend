-- FIN-301: Zero-Retention Bank Statement Ingestion staging tables (`import_batches` &
-- `import_staging_rows`) with strict accounting invariants, deduplication indexes,
-- 48-hour expiry cleanup index, and Row-Level Security.
-- Note: Raw PDF/CSV file bytes are NEVER stored in PostgreSQL or disk.

CREATE TABLE IF NOT EXISTS import_batches (
    id                         UUID           PRIMARY KEY,
    workspace_id               UUID           NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    uploaded_by                UUID           NOT NULL REFERENCES users(id),
    account_id                 UUID           REFERENCES accounts(id) ON DELETE SET NULL,
    proposed_account_name      VARCHAR(100),
    detected_account_number    VARCHAR(50),
    detected_holder_name       VARCHAR(120),
    detected_opening_balance   NUMERIC(19, 4),
    institution_code           VARCHAR(32)    NOT NULL REFERENCES institutions(code),
    file_format                VARCHAR(12)    NOT NULL CHECK (file_format IN ('PDF', 'CSV')),
    original_filename          VARCHAR(255)   NOT NULL,
    file_sha256                CHAR(64)       NOT NULL,
    statement_serial_number    VARCHAR(100),
    period_start               DATE           NOT NULL,
    period_end                 DATE           NOT NULL,
    statement_starting_balance NUMERIC(19, 4) NOT NULL,
    statement_total_incoming   NUMERIC(19, 4) NOT NULL CHECK (statement_total_incoming >= 0),
    statement_total_outgoing   NUMERIC(19, 4) NOT NULL CHECK (statement_total_outgoing >= 0),
    statement_ending_balance   NUMERIC(19, 4) NOT NULL,
    total_rows                 INTEGER        NOT NULL DEFAULT 0 CHECK (total_rows >= 0),
    status                     VARCHAR(20)    NOT NULL DEFAULT 'STAGED'
                               CHECK (status IN ('STAGED', 'COMMITTED', 'DISCARDED')),
    expires_at                 TIMESTAMPTZ    NOT NULL,
    committed_at               TIMESTAMPTZ,
    created_at                 TIMESTAMPTZ    NOT NULL DEFAULT NOW(),
    updated_at                 TIMESTAMPTZ    NOT NULL DEFAULT NOW(),
    CHECK (period_end >= period_start)
);

CREATE UNIQUE INDEX IF NOT EXISTS uq_import_batches_ws_sha256
    ON import_batches (workspace_id, file_sha256)
    WHERE status IN ('STAGED', 'COMMITTED');

CREATE UNIQUE INDEX IF NOT EXISTS uq_import_batches_ws_serial
    ON import_batches (workspace_id, institution_code, statement_serial_number)
    WHERE statement_serial_number IS NOT NULL AND status IN ('STAGED', 'COMMITTED');

CREATE INDEX IF NOT EXISTS idx_import_batches_staged_expires
    ON import_batches (expires_at)
    WHERE status = 'STAGED';

CREATE INDEX IF NOT EXISTS idx_import_batches_ws_created
    ON import_batches (workspace_id, created_at DESC);

ALTER TABLE import_batches ENABLE ROW LEVEL SECURITY;

CREATE TABLE IF NOT EXISTS import_staging_rows (
    id                              UUID           PRIMARY KEY,
    workspace_id                    UUID           NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    batch_id                        UUID           NOT NULL REFERENCES import_batches(id) ON DELETE CASCADE,
    row_index                       INTEGER        NOT NULL CHECK (row_index >= 1),
    transaction_date                DATE           NOT NULL,
    posted_date                     DATE,
    direction                       VARCHAR(12)    NOT NULL CHECK (direction IN ('INCOMING', 'OUTGOING')),
    amount                          NUMERIC(19, 4) NOT NULL CHECK (amount > 0),
    fee_amount                      NUMERIC(19, 4) NOT NULL DEFAULT 0 CHECK (fee_amount >= 0),
    statement_end_balance           NUMERIC(19, 4),
    computed_end_balance            NUMERIC(19, 4) NOT NULL,
    raw_description                 TEXT           NOT NULL,
    cleaned_description             VARCHAR(255)   NOT NULL,
    counterparty_name               VARCHAR(150),
    counterparty_bank               VARCHAR(64),
    counterparty_account            VARCHAR(64),
    sub_type                        VARCHAR(64),
    notes                           TEXT,
    is_micro_interest               BOOLEAN        NOT NULL DEFAULT FALSE,
    dedup_fingerprint               CHAR(64)       NOT NULL,
    match_kind                      VARCHAR(32)    NOT NULL DEFAULT 'NEW_ENTRY'
                                    CHECK (match_kind IN (
                                        'NEW_ENTRY',
                                        'EXACT_DUPLICATE',
                                        'CROSS_BANK_SELF_TRANSFER',
                                        'TRANSIT_BRIDGE_TRANSFER',
                                        'ADAPTIVE_CASH_OR_TOPUP',
                                        'REFUND_CANDIDATE',
                                        'FEE_ATTACHED'
                                    )),
    linked_existing_tx_id           UUID           REFERENCES transactions(id) ON DELETE SET NULL,
    proposed_tx_type                VARCHAR(24)    NOT NULL
                                    CHECK (proposed_tx_type IN ('INCOME', 'EXPENSE', 'TRANSFER', 'REFUND', 'BALANCE_ADJUSTMENT')),
    proposed_destination_account_id UUID           REFERENCES accounts(id) ON DELETE SET NULL,
    proposed_category_id            UUID           REFERENCES categories(id) ON DELETE SET NULL,
    needs_review                    BOOLEAN        NOT NULL DEFAULT FALSE,
    resolution_action               VARCHAR(20)    NOT NULL DEFAULT 'IMPORT'
                                    CHECK (resolution_action IN ('IMPORT', 'SKIP', 'MERGE_TRANSFER')),
    save_as_rule                    BOOLEAN        NOT NULL DEFAULT FALSE,
    created_at                      TIMESTAMPTZ    NOT NULL DEFAULT NOW(),
    updated_at                      TIMESTAMPTZ    NOT NULL DEFAULT NOW(),
    UNIQUE (batch_id, row_index)
);

CREATE INDEX IF NOT EXISTS idx_staging_rows_batch_order
    ON import_staging_rows (workspace_id, batch_id, row_index ASC);

CREATE INDEX IF NOT EXISTS idx_staging_rows_batch_review
    ON import_staging_rows (workspace_id, batch_id)
    WHERE needs_review = TRUE;

ALTER TABLE import_staging_rows ENABLE ROW LEVEL SECURITY;

DO $$
BEGIN
    IF NOT EXISTS (
        SELECT 1
        FROM pg_constraint
        WHERE conname = 'fk_transactions_import_batch'
    ) THEN
        ALTER TABLE transactions
            ADD CONSTRAINT fk_transactions_import_batch
            FOREIGN KEY (import_batch_id) REFERENCES import_batches(id) ON DELETE SET NULL;
    END IF;
END
$$;

ALTER TABLE account_reconciliations
    ADD COLUMN IF NOT EXISTS import_batch_id UUID REFERENCES import_batches(id) ON DELETE SET NULL;
