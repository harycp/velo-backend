-- FIN-404 & FIN-405: Global Shared Market Tickers (`market_tickers`),
-- Workspace Investment Portfolio (`investment_assets`, `investment_transactions`),
-- and Net Worth Tracking (`manual_assets`, `liabilities`, `net_worth_snapshots`)
-- with strict NUMERIC(24,8) unit precision, accounting CHECK invariants, and Row-Level Security.

CREATE TABLE IF NOT EXISTS market_tickers (
    symbol          VARCHAR(32)    PRIMARY KEY,
    provider        VARCHAR(20)    NOT NULL CHECK (provider IN ('YAHOO', 'COINGECKO', 'SPOT_GOLD')),
    quote_currency  CHAR(3)        NOT NULL,
    price_in_quote  NUMERIC(24, 8) NOT NULL DEFAULT 0 CHECK (price_in_quote >= 0),
    price_in_idr    NUMERIC(24, 4) NOT NULL DEFAULT 0 CHECK (price_in_idr >= 0),
    fetched_at      TIMESTAMPTZ    NOT NULL DEFAULT NOW(),
    last_error      TEXT
);

CREATE TABLE IF NOT EXISTS investment_assets (
    id                   UUID           PRIMARY KEY,
    workspace_id         UUID           NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    created_by           UUID           NOT NULL REFERENCES users(id),
    name                 VARCHAR(120)   NOT NULL,
    asset_class          VARCHAR(24)    NOT NULL
                         CHECK (asset_class IN ('STOCK', 'CRYPTO', 'GOLD', 'MUTUAL_FUND', 'BOND_SBN', 'DEPOSIT', 'OTHER')),
    pricing_mode         VARCHAR(16)    NOT NULL CHECK (pricing_mode IN ('AUTO_TICKER', 'MANUAL')),
    ticker_symbol        VARCHAR(32)    REFERENCES market_tickers(symbol),
    manual_market_price  NUMERIC(19, 4) CHECK (manual_market_price IS NULL OR manual_market_price >= 0),
    total_units          NUMERIC(24, 8) NOT NULL DEFAULT 0 CHECK (total_units >= 0),
    total_cost_basis     NUMERIC(19, 4) NOT NULL DEFAULT 0 CHECK (total_cost_basis >= 0),
    average_buy_price    NUMERIC(19, 4) NOT NULL DEFAULT 0 CHECK (average_buy_price >= 0),
    realized_pnl         NUMERIC(19, 4) NOT NULL DEFAULT 0,
    total_dividends      NUMERIC(19, 4) NOT NULL DEFAULT 0 CHECK (total_dividends >= 0),
    notes                TEXT,
    archived_at          TIMESTAMPTZ,
    created_at           TIMESTAMPTZ    NOT NULL DEFAULT NOW(),
    updated_at           TIMESTAMPTZ    NOT NULL DEFAULT NOW(),
    CHECK ((pricing_mode = 'AUTO_TICKER' AND ticker_symbol IS NOT NULL) OR (pricing_mode = 'MANUAL'))
);

CREATE UNIQUE INDEX IF NOT EXISTS uq_investment_assets_ws_name_active
    ON investment_assets (workspace_id, LOWER(name))
    WHERE archived_at IS NULL;

CREATE INDEX IF NOT EXISTS idx_investment_assets_ws_active
    ON investment_assets (workspace_id, asset_class, created_at ASC)
    WHERE archived_at IS NULL;

CREATE INDEX IF NOT EXISTS idx_investment_assets_auto_ticker
    ON investment_assets (ticker_symbol)
    WHERE pricing_mode = 'AUTO_TICKER' AND archived_at IS NULL;

ALTER TABLE investment_assets ENABLE ROW LEVEL SECURITY;

CREATE TABLE IF NOT EXISTS investment_transactions (
    id                     UUID           PRIMARY KEY,
    workspace_id           UUID           NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    asset_id               UUID           NOT NULL REFERENCES investment_assets(id) ON DELETE CASCADE,
    created_by             UUID           NOT NULL REFERENCES users(id),
    trade_type             VARCHAR(16)    NOT NULL CHECK (trade_type IN ('BUY', 'SELL', 'DIVIDEND')),
    trade_date             DATE           NOT NULL,
    units                  NUMERIC(24, 8) NOT NULL CHECK (units >= 0),
    price_per_unit         NUMERIC(19, 4) NOT NULL CHECK (price_per_unit >= 0),
    gross_amount           NUMERIC(19, 4) NOT NULL CHECK (gross_amount > 0),
    fee_amount             NUMERIC(19, 4) NOT NULL DEFAULT 0 CHECK (fee_amount >= 0),
    realized_pnl_delta     NUMERIC(19, 4) NOT NULL DEFAULT 0,
    settlement_account_id  UUID           REFERENCES accounts(id) ON DELETE RESTRICT,
    linked_cash_tx_id      UUID           REFERENCES transactions(id) ON DELETE SET NULL,
    notes                  TEXT,
    created_at             TIMESTAMPTZ    NOT NULL DEFAULT NOW()
);

CREATE INDEX IF NOT EXISTS idx_investment_tx_ws_asset_date
    ON investment_transactions (workspace_id, asset_id, trade_date DESC, created_at DESC);

ALTER TABLE investment_transactions ENABLE ROW LEVEL SECURITY;

DO $$
BEGIN
    IF NOT EXISTS (
        SELECT 1
        FROM pg_constraint
        WHERE conname = 'fk_transactions_investment_tx'
    ) THEN
        ALTER TABLE transactions
            ADD CONSTRAINT fk_transactions_investment_tx
            FOREIGN KEY (investment_tx_id) REFERENCES investment_transactions(id) ON DELETE SET NULL;
    END IF;
END
$$;

CREATE TABLE IF NOT EXISTS manual_assets (
    id                UUID           PRIMARY KEY,
    workspace_id      UUID           NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    created_by        UUID           NOT NULL REFERENCES users(id),
    name              VARCHAR(120)   NOT NULL,
    asset_category    VARCHAR(24)    NOT NULL
                      CHECK (asset_category IN ('PROPERTY', 'VEHICLE', 'PHYSICAL_GOLD', 'BUSINESS_EQUITY', 'COLLECTIBLE', 'OTHER')),
    estimated_value   NUMERIC(19, 4) NOT NULL CHECK (estimated_value >= 0),
    acquisition_cost  NUMERIC(19, 4) CHECK (acquisition_cost IS NULL OR acquisition_cost >= 0),
    valuation_date    DATE           NOT NULL,
    notes             TEXT,
    archived_at       TIMESTAMPTZ,
    created_at        TIMESTAMPTZ    NOT NULL DEFAULT NOW(),
    updated_at        TIMESTAMPTZ    NOT NULL DEFAULT NOW()
);

CREATE INDEX IF NOT EXISTS idx_manual_assets_ws_active
    ON manual_assets (workspace_id, asset_category)
    WHERE archived_at IS NULL;

ALTER TABLE manual_assets ENABLE ROW LEVEL SECURITY;

CREATE TABLE IF NOT EXISTS liabilities (
    id                      UUID           PRIMARY KEY,
    workspace_id            UUID           NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    created_by              UUID           NOT NULL REFERENCES users(id),
    name                    VARCHAR(120)   NOT NULL,
    liability_type          VARCHAR(24)    NOT NULL
                            CHECK (liability_type IN ('MORTGAGE', 'AUTO_LOAN', 'PERSONAL_LOAN', 'STUDENT_LOAN', 'BUSINESS_LOAN', 'OTHER')),
    lender_name             VARCHAR(120),
    original_principal      NUMERIC(19, 4) NOT NULL CHECK (original_principal > 0),
    remaining_balance       NUMERIC(19, 4) NOT NULL CHECK (remaining_balance >= 0),
    monthly_installment     NUMERIC(19, 4) NOT NULL DEFAULT 0 CHECK (monthly_installment >= 0),
    interest_rate_annual    NUMERIC(7, 4)  CHECK (interest_rate_annual IS NULL OR interest_rate_annual >= 0),
    due_day                 SMALLINT       CHECK (due_day IS NULL OR due_day BETWEEN 1 AND 31),
    remaining_tenor_months  INTEGER        CHECK (remaining_tenor_months IS NULL OR remaining_tenor_months >= 0),
    notes                   TEXT,
    is_active               BOOLEAN        NOT NULL DEFAULT TRUE,
    archived_at             TIMESTAMPTZ,
    created_at              TIMESTAMPTZ    NOT NULL DEFAULT NOW(),
    updated_at              TIMESTAMPTZ    NOT NULL DEFAULT NOW()
);

CREATE INDEX IF NOT EXISTS idx_liabilities_ws_active
    ON liabilities (workspace_id, is_active)
    WHERE archived_at IS NULL;

ALTER TABLE liabilities ENABLE ROW LEVEL SECURITY;

CREATE TABLE IF NOT EXISTS net_worth_snapshots (
    id                        UUID           PRIMARY KEY,
    workspace_id              UUID           NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    snapshot_month            CHAR(7)        NOT NULL CHECK (snapshot_month ~ '^[0-9]{4}-(0[1-9]|1[0-2])$'),
    total_liquid_cash         NUMERIC(19, 4) NOT NULL DEFAULT 0,
    total_investments         NUMERIC(19, 4) NOT NULL DEFAULT 0,
    total_manual_assets       NUMERIC(19, 4) NOT NULL DEFAULT 0,
    total_assets              NUMERIC(19, 4) NOT NULL DEFAULT 0,
    total_credit_liabilities  NUMERIC(19, 4) NOT NULL DEFAULT 0,
    total_other_liabilities   NUMERIC(19, 4) NOT NULL DEFAULT 0,
    total_liabilities         NUMERIC(19, 4) NOT NULL DEFAULT 0,
    net_worth                 NUMERIC(19, 4) NOT NULL DEFAULT 0,
    created_at                TIMESTAMPTZ    NOT NULL DEFAULT NOW(),
    updated_at                TIMESTAMPTZ    NOT NULL DEFAULT NOW(),
    CONSTRAINT uq_net_worth_snapshots_ws_month UNIQUE (workspace_id, snapshot_month)
);

CREATE INDEX IF NOT EXISTS idx_net_worth_snapshots_ws_month
    ON net_worth_snapshots (workspace_id, snapshot_month DESC);

ALTER TABLE net_worth_snapshots ENABLE ROW LEVEL SECURITY;
