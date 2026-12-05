-- FIN-202: Workspace-scoped deterministic user-learned categorization rules
-- and merchant dictionary priority calibration for Indonesian QRIS patterns.

CREATE TABLE IF NOT EXISTS categorization_rules (
    id                       UUID          PRIMARY KEY,
    workspace_id             UUID          NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    priority                 SMALLINT      NOT NULL DEFAULT 100,
    match_operator           VARCHAR(16)   NOT NULL CHECK (match_operator IN ('EXACT', 'STARTS_WITH', 'CONTAINS')),
    pattern_upper            VARCHAR(200)  NOT NULL,
    direction                VARCHAR(16)   NOT NULL DEFAULT 'ANY' CHECK (direction IN ('INCOMING', 'OUTGOING', 'ANY')),
    canonical_merchant_name  VARCHAR(120),
    target_category_id       UUID          NOT NULL REFERENCES categories(id) ON DELETE CASCADE,
    is_active                BOOLEAN       NOT NULL DEFAULT TRUE,
    created_by               UUID          NOT NULL REFERENCES users(id),
    created_at               TIMESTAMPTZ   NOT NULL DEFAULT NOW(),
    updated_at               TIMESTAMPTZ   NOT NULL DEFAULT NOW()
);

CREATE UNIQUE INDEX IF NOT EXISTS uq_cat_rules_ws_pattern_active
    ON categorization_rules (workspace_id, match_operator, pattern_upper, direction)
    WHERE is_active = TRUE;

CREATE INDEX IF NOT EXISTS idx_cat_rules_ws_eval
    ON categorization_rules (workspace_id, priority ASC, id ASC)
    WHERE is_active = TRUE;

ALTER TABLE categorization_rules ENABLE ROW LEVEL SECURITY;

-- Calibrate Indomaret priority ahead of generic SPBU so QRIS purchases at Indomaret inside gas stations
-- (e.g., "QRIS IDM FIEV SPBU TAMAN") deterministically map to Indomaret (makanan_minuman).
UPDATE global_merchant_dictionary
SET priority = 35
WHERE pattern_upper IN ('INDOMARET', 'IDM ')
  AND priority > 35;
