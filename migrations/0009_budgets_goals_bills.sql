-- FIN-401 / FIN-402 / FIN-403: Monthly Budgets (`monthly_budgets`),
-- Savings Goals & Virtual Account Envelopes (`savings_goals`, `goal_allocations`),
-- and Recurring Bills (`recurring_bills`) with strict invariants and Row-Level Security.

CREATE TABLE IF NOT EXISTS monthly_budgets (
    id              UUID           PRIMARY KEY,
    workspace_id    UUID           NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    category_id     UUID           NOT NULL REFERENCES categories(id) ON DELETE CASCADE,
    period_month    CHAR(7)        NOT NULL CHECK (period_month ~ '^[0-9]{4}-(0[1-9]|1[0-2])$'),
    planned_amount  NUMERIC(19, 4) NOT NULL CHECK (planned_amount >= 0),
    notes           TEXT,
    created_by      UUID           NOT NULL REFERENCES users(id),
    created_at      TIMESTAMPTZ    NOT NULL DEFAULT NOW(),
    updated_at      TIMESTAMPTZ    NOT NULL DEFAULT NOW(),
    CONSTRAINT uq_monthly_budgets_ws_period_cat UNIQUE (workspace_id, period_month, category_id)
);

CREATE INDEX IF NOT EXISTS idx_monthly_budgets_ws_period
    ON monthly_budgets (workspace_id, period_month);

ALTER TABLE monthly_budgets ENABLE ROW LEVEL SECURITY;

CREATE TABLE IF NOT EXISTS savings_goals (
    id                      UUID           PRIMARY KEY,
    workspace_id            UUID           NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    created_by              UUID           NOT NULL REFERENCES users(id),
    name                    VARCHAR(120)   NOT NULL,
    target_amount           NUMERIC(19, 4) NOT NULL CHECK (target_amount > 0),
    planned_monthly_amount  NUMERIC(19, 4) NOT NULL DEFAULT 0 CHECK (planned_monthly_amount >= 0),
    target_date             DATE,
    priority                SMALLINT       NOT NULL DEFAULT 3 CHECK (priority BETWEEN 1 AND 5),
    is_emergency_fund       BOOLEAN        NOT NULL DEFAULT FALSE,
    status                  VARCHAR(16)    NOT NULL DEFAULT 'ACTIVE'
                            CHECK (status IN ('ACTIVE', 'COMPLETED', 'ARCHIVED')),
    notes                   TEXT,
    created_at              TIMESTAMPTZ    NOT NULL DEFAULT NOW(),
    updated_at              TIMESTAMPTZ    NOT NULL DEFAULT NOW()
);

CREATE UNIQUE INDEX IF NOT EXISTS uq_savings_goals_ws_name_active
    ON savings_goals (workspace_id, LOWER(name))
    WHERE status <> 'ARCHIVED';

CREATE UNIQUE INDEX IF NOT EXISTS uq_savings_goals_ws_emergency_active
    ON savings_goals (workspace_id)
    WHERE is_emergency_fund = TRUE AND status = 'ACTIVE';

CREATE INDEX IF NOT EXISTS idx_savings_goals_ws_status
    ON savings_goals (workspace_id, status, priority ASC, created_at ASC);

ALTER TABLE savings_goals ENABLE ROW LEVEL SECURITY;

CREATE TABLE IF NOT EXISTS goal_allocations (
    id                UUID           PRIMARY KEY,
    workspace_id      UUID           NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    goal_id           UUID           NOT NULL REFERENCES savings_goals(id) ON DELETE CASCADE,
    account_id        UUID           NOT NULL REFERENCES accounts(id) ON DELETE RESTRICT,
    allocated_amount  NUMERIC(19, 4) NOT NULL CHECK (allocated_amount > 0),
    notes             TEXT,
    created_at        TIMESTAMPTZ    NOT NULL DEFAULT NOW(),
    updated_at        TIMESTAMPTZ    NOT NULL DEFAULT NOW(),
    CONSTRAINT uq_goal_allocations_ws_goal_account UNIQUE (workspace_id, goal_id, account_id)
);

CREATE INDEX IF NOT EXISTS idx_goal_allocations_ws_account
    ON goal_allocations (workspace_id, account_id);

CREATE INDEX IF NOT EXISTS idx_goal_allocations_ws_goal
    ON goal_allocations (workspace_id, goal_id);

ALTER TABLE goal_allocations ENABLE ROW LEVEL SECURITY;

CREATE TABLE IF NOT EXISTS recurring_bills (
    id               UUID           PRIMARY KEY,
    workspace_id     UUID           NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    created_by       UUID           NOT NULL REFERENCES users(id),
    name             VARCHAR(120)   NOT NULL,
    category_id      UUID           REFERENCES categories(id) ON DELETE SET NULL,
    account_id       UUID           REFERENCES accounts(id) ON DELETE SET NULL,
    expected_amount  NUMERIC(19, 4) NOT NULL CHECK (expected_amount > 0),
    frequency        VARCHAR(16)    NOT NULL CHECK (frequency IN ('MONTHLY', 'YEARLY')),
    due_day          SMALLINT       NOT NULL CHECK (due_day BETWEEN 1 AND 31),
    due_month        SMALLINT
                     CHECK (
                         (frequency = 'YEARLY' AND due_month BETWEEN 1 AND 12)
                         OR (frequency = 'MONTHLY' AND due_month IS NULL)
                     ),
    match_pattern    VARCHAR(120),
    auto_pay         BOOLEAN        NOT NULL DEFAULT FALSE,
    is_active        BOOLEAN        NOT NULL DEFAULT TRUE,
    notes            TEXT,
    created_at       TIMESTAMPTZ    NOT NULL DEFAULT NOW(),
    updated_at       TIMESTAMPTZ    NOT NULL DEFAULT NOW()
);

CREATE INDEX IF NOT EXISTS idx_recurring_bills_ws_active
    ON recurring_bills (workspace_id, is_active, due_day ASC);

ALTER TABLE recurring_bills ENABLE ROW LEVEL SECURITY;

DO $$
BEGIN
    IF NOT EXISTS (
        SELECT 1
        FROM pg_constraint
        WHERE conname = 'fk_transactions_recurring_bill'
    ) THEN
        ALTER TABLE transactions
            ADD CONSTRAINT fk_transactions_recurring_bill
            FOREIGN KEY (recurring_bill_id) REFERENCES recurring_bills(id) ON DELETE SET NULL;
    END IF;
END
$$;
