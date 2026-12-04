-- FIN-102: Idempotency guard for retried financial mutations (double-click, network timeout).
-- user_id FK to users is added in FIN-103 once the users table exists.

CREATE TABLE IF NOT EXISTS idempotency_keys (
    user_id          UUID         NOT NULL,
    idempotency_key  VARCHAR(128) NOT NULL,
    endpoint         VARCHAR(128) NOT NULL,
    request_hash     CHAR(64)     NOT NULL,
    status           VARCHAR(16)  NOT NULL CHECK (status IN ('IN_PROGRESS', 'COMPLETED')),
    response_code    SMALLINT,
    response_body    JSONB,
    created_at       TIMESTAMPTZ  NOT NULL DEFAULT NOW(),
    expires_at       TIMESTAMPTZ  NOT NULL,
    PRIMARY KEY (user_id, idempotency_key)
);

CREATE INDEX IF NOT EXISTS idx_idempotency_keys_expires_at ON idempotency_keys (expires_at);

-- Supabase exposes every public table through its auto-generated REST API (PostgREST).
-- RLS with zero policies blocks the anon/authenticated roles; our backend role (table owner) is unaffected.
ALTER TABLE idempotency_keys ENABLE ROW LEVEL SECURITY;
