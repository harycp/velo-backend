-- FIN-104 support: Workspace-scoped categories table so user registration can atomically
-- provision the 19 standard Excel 50/30/20 categories + 1 protected Uncategorized bucket.

CREATE TABLE IF NOT EXISTS categories (
    id                       UUID         PRIMARY KEY,
    workspace_id             UUID         NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    parent_id                UUID         REFERENCES categories(id) ON DELETE SET NULL,
    slug                     VARCHAR(64),
    name                     VARCHAR(80)  NOT NULL,
    kind                     VARCHAR(16)  NOT NULL CHECK (kind IN ('INCOME', 'EXPENSE')),
    budget_group             VARCHAR(24)
                             CHECK (
                                 (kind = 'INCOME' AND budget_group IS NULL)
                                 OR (kind = 'EXPENSE' AND budget_group IN ('NEEDS', 'WANTS', 'DEBT_SERVICE'))
                             ),
    is_system_default        BOOLEAN      NOT NULL DEFAULT FALSE,
    is_uncategorized_bucket  BOOLEAN      NOT NULL DEFAULT FALSE,
    icon_slug                VARCHAR(50),
    color_hex                CHAR(7),
    sort_order               SMALLINT     NOT NULL DEFAULT 0,
    archived_at              TIMESTAMPTZ,
    created_at               TIMESTAMPTZ  NOT NULL DEFAULT NOW(),
    updated_at               TIMESTAMPTZ  NOT NULL DEFAULT NOW()
);

CREATE UNIQUE INDEX IF NOT EXISTS uq_categories_ws_kind_name
    ON categories (workspace_id, kind, LOWER(name))
    WHERE archived_at IS NULL;

CREATE UNIQUE INDEX IF NOT EXISTS uq_categories_ws_slug
    ON categories (workspace_id, slug)
    WHERE slug IS NOT NULL AND archived_at IS NULL;

CREATE UNIQUE INDEX IF NOT EXISTS uq_categories_ws_uncategorized
    ON categories (workspace_id)
    WHERE is_uncategorized_bucket = TRUE AND archived_at IS NULL;

CREATE INDEX IF NOT EXISTS idx_categories_ws_active
    ON categories (workspace_id, kind, sort_order ASC)
    WHERE archived_at IS NULL;

ALTER TABLE categories ENABLE ROW LEVEL SECURITY;
