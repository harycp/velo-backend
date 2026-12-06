-- FIN-503: Private Cloudinary Attachments (`attachments`) with strict image-only enforcement
-- (Zero-Retention PDF rule: `.pdf` is forbidden at BOTH application and database CHECK levels),
-- 2 MiB size ceiling, authenticated delivery type, and Row-Level Security.

CREATE TABLE IF NOT EXISTS attachments (
    id                  UUID           PRIMARY KEY,
    workspace_id        UUID           NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    uploaded_by         UUID           NOT NULL REFERENCES users(id),
    entity_type         VARCHAR(24)    NOT NULL
                        CHECK (entity_type IN ('TRANSACTION', 'MANUAL_ASSET', 'USER_AVATAR')),
    entity_id           UUID           NOT NULL,
    public_id           VARCHAR(255)   NOT NULL,
    resource_type       VARCHAR(16)    NOT NULL DEFAULT 'image' CHECK (resource_type = 'image'),
    delivery_type       VARCHAR(24)    NOT NULL DEFAULT 'authenticated'
                        CHECK (delivery_type = 'authenticated'),
    file_format         VARCHAR(12)    NOT NULL CHECK (file_format IN ('jpg', 'jpeg', 'png', 'webp')),
    byte_size           INTEGER        NOT NULL CHECK (byte_size > 0 AND byte_size <= 2097152),
    cloudinary_version  VARCHAR(32)    NOT NULL,
    original_filename   VARCHAR(255),
    created_at          TIMESTAMPTZ    NOT NULL DEFAULT NOW(),
    CONSTRAINT uq_attachments_ws_public_id UNIQUE (workspace_id, public_id)
);

CREATE INDEX IF NOT EXISTS idx_attachments_ws_entity
    ON attachments (workspace_id, entity_type, entity_id, created_at DESC);

ALTER TABLE attachments ENABLE ROW LEVEL SECURITY;
