//! Pure domain entities, Weighted Moving Average Cost Basis engine, and Market Ticker types
//! for Investments (`FIN-404`). Strictly `Decimal` (`NUMERIC(24,8)` units), zero floats.

use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use time::{Date, OffsetDateTime};
use uuid::Uuid;
use validator::Validate;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum AssetClass {
    Stock,
    Crypto,
    Gold,
    MutualFund,
    BondSbn,
    Deposit,
    Other,
}

impl AssetClass {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Stock => "STOCK",
            Self::Crypto => "CRYPTO",
            Self::Gold => "GOLD",
            Self::MutualFund => "MUTUAL_FUND",
            Self::BondSbn => "BOND_SBN",
            Self::Deposit => "DEPOSIT",
            Self::Other => "OTHER",
        }
    }

    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "STOCK" => Some(Self::Stock),
            "CRYPTO" => Some(Self::Crypto),
            "GOLD" => Some(Self::Gold),
            "MUTUAL_FUND" => Some(Self::MutualFund),
            "BOND_SBN" => Some(Self::BondSbn),
            "DEPOSIT" => Some(Self::Deposit),
            "OTHER" => Some(Self::Other),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum PricingMode {
    AutoTicker,
    Manual,
}

impl PricingMode {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::AutoTicker => "AUTO_TICKER",
            Self::Manual => "MANUAL",
        }
    }

    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "AUTO_TICKER" => Some(Self::AutoTicker),
            "MANUAL" => Some(Self::Manual),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum MarketProvider {
    Yahoo,
    Coingecko,
    SpotGold,
}

impl MarketProvider {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Yahoo => "YAHOO",
            Self::Coingecko => "COINGECKO",
            Self::SpotGold => "SPOT_GOLD",
        }
    }

    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "YAHOO" => Some(Self::Yahoo),
            "COINGECKO" => Some(Self::Coingecko),
            "SPOT_GOLD" => Some(Self::SpotGold),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum InvestmentTradeType {
    Buy,
    Sell,
    Dividend,
}

impl InvestmentTradeType {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Buy => "BUY",
            Self::Sell => "SELL",
            Self::Dividend => "DIVIDEND",
        }
    }

    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "BUY" => Some(Self::Buy),
            "SELL" => Some(Self::Sell),
            "DIVIDEND" => Some(Self::Dividend),
            _ => None,
        }
    }
}

/// Canonical validated ticker metadata routing each symbol to its $0 public provider.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CanonicalTickerSpec {
    pub symbol: String,
    pub provider: MarketProvider,
    pub quote_currency: &'static str,
}

/// Parses and validates canonical ticker symbols:
/// - `IDX:BBCA` -> Yahoo (`BBCA.JK`, `IDR`)
/// - `US:AAPL` -> Yahoo (`AAPL`, `USD`)
/// - `CRYPTO:BTC` -> CoinGecko (`IDR`)
/// - `METAL:XAU_GRAM_IDR` -> Spot Gold (`IDR`)
/// - `FX:USDIDR` -> Yahoo (`USDIDR=X`, `IDR`)
#[must_use]
pub fn parse_canonical_ticker(raw: &str) -> Option<CanonicalTickerSpec> {
    let normalized = raw.trim().to_ascii_uppercase();
    let (prefix, code) = normalized.split_once(':')?;
    if code.is_empty()
        || code.len() > 20
        || !code
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-' || b == b'.')
    {
        return None;
    }

    match prefix {
        "IDX" => Some(CanonicalTickerSpec {
            symbol: normalized,
            provider: MarketProvider::Yahoo,
            quote_currency: "IDR",
        }),
        "US" => Some(CanonicalTickerSpec {
            symbol: normalized,
            provider: MarketProvider::Yahoo,
            quote_currency: "USD",
        }),
        "CRYPTO" => Some(CanonicalTickerSpec {
            symbol: normalized,
            provider: MarketProvider::Coingecko,
            quote_currency: "IDR",
        }),
        "METAL" if code == "XAU_GRAM_IDR" => Some(CanonicalTickerSpec {
            symbol: normalized,
            provider: MarketProvider::SpotGold,
            quote_currency: "IDR",
        }),
        "FX" if code == "USDIDR" => Some(CanonicalTickerSpec {
            symbol: normalized,
            provider: MarketProvider::Yahoo,
            quote_currency: "IDR",
        }),
        _ => None,
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MarketTickerQuote {
    pub symbol: String,
    pub provider: MarketProvider,
    pub quote_currency: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub price_in_quote: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub price_in_idr: Decimal,
    #[serde(with = "time::serde::rfc3339")]
    pub fetched_at: OffsetDateTime,
    pub last_error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InvestmentAsset {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub created_by: Uuid,
    pub name: String,
    pub asset_class: AssetClass,
    pub pricing_mode: PricingMode,
    pub ticker_symbol: Option<String>,
    #[serde(default, with = "rust_decimal::serde::str_option")]
    pub manual_market_price: Option<Decimal>,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_units: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_cost_basis: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub average_buy_price: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub realized_pnl: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_dividends: Decimal,
    pub notes: Option<String>,
    #[serde(default, with = "time::serde::rfc3339::option")]
    pub archived_at: Option<OffsetDateTime>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    pub updated_at: OffsetDateTime,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InvestmentTransaction {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub asset_id: Uuid,
    pub created_by: Uuid,
    pub trade_type: InvestmentTradeType,
    #[serde(with = "crate::domain::common::iso_date")]
    pub trade_date: Date,
    #[serde(with = "rust_decimal::serde::str")]
    pub units: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub price_per_unit: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub gross_amount: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub fee_amount: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub realized_pnl_delta: Decimal,
    pub settlement_account_id: Option<Uuid>,
    pub linked_cash_tx_id: Option<Uuid>,
    pub notes: Option<String>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum PriceSourceKind {
    CachedTicker,
    ManualPrice,
    AverageBuyFallback,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InvestmentAssetValuation {
    #[serde(flatten)]
    pub asset: InvestmentAsset,
    #[serde(with = "rust_decimal::serde::str")]
    pub current_unit_price: Decimal,
    pub price_source: PriceSourceKind,
    #[serde(default, with = "time::serde::rfc3339::option")]
    pub price_updated_at: Option<OffsetDateTime>,
    #[serde(with = "rust_decimal::serde::str")]
    pub market_value: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub unrealized_pnl: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub unrealized_pnl_percent: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_return: Decimal,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InvestmentPortfolioSummary {
    pub active_assets_count: usize,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_cost_basis: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_market_value: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_unrealized_pnl: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_unrealized_pnl_percent: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_realized_pnl: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_dividends: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_net_return: Decimal,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InvestmentPortfolioResponse {
    pub summary: InvestmentPortfolioSummary,
    pub assets: Vec<InvestmentAssetValuation>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InvestmentAssetDetailResponse {
    pub valuation: InvestmentAssetValuation,
    pub transactions: Vec<InvestmentTransaction>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordTradeResponse {
    pub transaction: InvestmentTransaction,
    pub asset: InvestmentAssetValuation,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ListInvestmentsQuery {
    pub include_archived: Option<bool>,
}

#[derive(Debug, Clone, Deserialize, Validate)]
#[serde(rename_all = "camelCase")]
pub struct CreateInvestmentAssetRequest {
    #[validate(length(
        min = 2,
        max = 120,
        message = "Nama aset investasi harus antara 2 sampai 120 karakter"
    ))]
    pub name: String,
    pub asset_class: AssetClass,
    pub pricing_mode: PricingMode,
    #[validate(length(max = 32, message = "Simbol ticker maksimal 32 karakter"))]
    pub ticker_symbol: Option<String>,
    #[serde(default, with = "rust_decimal::serde::str_option")]
    pub manual_market_price: Option<Decimal>,
    #[validate(length(max = 500, message = "Catatan aset maksimal 500 karakter"))]
    pub notes: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Validate)]
#[serde(rename_all = "camelCase")]
pub struct UpdateInvestmentAssetRequest {
    #[validate(length(
        min = 2,
        max = 120,
        message = "Nama aset investasi harus antara 2 sampai 120 karakter"
    ))]
    pub name: Option<String>,
    pub pricing_mode: Option<PricingMode>,
    #[validate(length(max = 32, message = "Simbol ticker maksimal 32 karakter"))]
    pub ticker_symbol: Option<String>,
    #[serde(default, with = "rust_decimal::serde::str_option")]
    pub manual_market_price: Option<Decimal>,
    #[validate(length(max = 500, message = "Catatan aset maksimal 500 karakter"))]
    pub notes: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Validate)]
#[serde(rename_all = "camelCase")]
pub struct RecordInvestmentTradeRequest {
    pub trade_type: InvestmentTradeType,
    #[serde(with = "crate::domain::common::iso_date")]
    pub trade_date: Date,
    #[serde(default, with = "rust_decimal::serde::str_option")]
    pub units: Option<Decimal>,
    #[serde(default, with = "rust_decimal::serde::str_option")]
    pub price_per_unit: Option<Decimal>,
    #[serde(default, with = "rust_decimal::serde::str_option")]
    pub gross_amount: Option<Decimal>,
    #[serde(default, with = "rust_decimal::serde::str_option")]
    pub fee_amount: Option<Decimal>,
    pub settlement_account_id: Option<Uuid>,
    #[validate(length(
        max = 500,
        message = "Catatan transaksi investasi maksimal 500 karakter"
    ))]
    pub notes: Option<String>,
}

/// Snapshot of an asset's moving-average accounting state before/after applying a trade.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MovingAveragePosition {
    pub total_units: Decimal,
    pub total_cost_basis: Decimal,
    pub average_buy_price: Decimal,
    pub realized_pnl: Decimal,
    pub total_dividends: Decimal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MovingAverageOutcome {
    pub next_position: MovingAveragePosition,
    pub units: Decimal,
    pub price_per_unit: Decimal,
    pub gross_amount: Decimal,
    pub fee_amount: Decimal,
    pub realized_pnl_delta: Decimal,
    pub cash_settlement_amount: Decimal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MovingAverageError {
    InvalidUnits,
    InvalidPriceOrAmount,
    InvalidFee,
    InsufficientUnits,
}

/// Pure Weighted Moving Average Cost Basis calculator (`BUY`, `SELL`, `DIVIDEND`).
/// Guarantees exact accounting precision without floating-point drift or division by zero.
pub fn apply_moving_average_trade(
    current: MovingAveragePosition,
    trade_type: InvestmentTradeType,
    units_opt: Option<Decimal>,
    price_opt: Option<Decimal>,
    gross_opt: Option<Decimal>,
    fee_amount: Decimal,
) -> Result<MovingAverageOutcome, MovingAverageError> {
    if fee_amount < Decimal::ZERO {
        return Err(MovingAverageError::InvalidFee);
    }

    match trade_type {
        InvestmentTradeType::Buy => {
            let units = units_opt.unwrap_or(Decimal::ZERO);
            if units <= Decimal::ZERO {
                return Err(MovingAverageError::InvalidUnits);
            }
            let (price_per_unit, gross_amount) =
                resolve_trade_price_and_gross(units, price_opt, gross_opt)?;
            let total_cash_outflow = (gross_amount + fee_amount).round_dp(4);
            let next_units = (current.total_units + units).round_dp(8);
            let next_cost_basis = (current.total_cost_basis + total_cash_outflow).round_dp(4);
            let next_avg_buy_price = (next_cost_basis / next_units).round_dp(4);

            Ok(MovingAverageOutcome {
                next_position: MovingAveragePosition {
                    total_units: next_units,
                    total_cost_basis: next_cost_basis,
                    average_buy_price: next_avg_buy_price,
                    realized_pnl: current.realized_pnl,
                    total_dividends: current.total_dividends,
                },
                units: units.round_dp(8),
                price_per_unit,
                gross_amount,
                fee_amount: fee_amount.round_dp(4),
                realized_pnl_delta: Decimal::ZERO,
                cash_settlement_amount: total_cash_outflow,
            })
        }
        InvestmentTradeType::Sell => {
            let units = units_opt.unwrap_or(Decimal::ZERO);
            if units <= Decimal::ZERO {
                return Err(MovingAverageError::InvalidUnits);
            }
            if units > current.total_units {
                return Err(MovingAverageError::InsufficientUnits);
            }
            let (price_per_unit, gross_amount) =
                resolve_trade_price_and_gross(units, price_opt, gross_opt)?;
            if fee_amount >= gross_amount {
                return Err(MovingAverageError::InvalidFee);
            }

            let net_proceeds = (gross_amount - fee_amount).round_dp(4);
            let next_units = (current.total_units - units).round_dp(8);

            // On full liquidation, consume exact remaining cost basis to avoid 0.0001 rounding dust.
            let cost_of_sold = if next_units.is_zero() {
                current.total_cost_basis
            } else {
                (current.average_buy_price * units)
                    .round_dp(4)
                    .min(current.total_cost_basis)
            };

            let realized_pnl_delta = (net_proceeds - cost_of_sold).round_dp(4);
            let next_cost_basis = if next_units.is_zero() {
                Decimal::ZERO
            } else {
                (current.total_cost_basis - cost_of_sold)
                    .max(Decimal::ZERO)
                    .round_dp(4)
            };
            let next_avg_buy_price = if next_units.is_zero() {
                Decimal::ZERO
            } else {
                (next_cost_basis / next_units).round_dp(4)
            };

            Ok(MovingAverageOutcome {
                next_position: MovingAveragePosition {
                    total_units: next_units,
                    total_cost_basis: next_cost_basis,
                    average_buy_price: next_avg_buy_price,
                    realized_pnl: (current.realized_pnl + realized_pnl_delta).round_dp(4),
                    total_dividends: current.total_dividends,
                },
                units: units.round_dp(8),
                price_per_unit,
                gross_amount,
                fee_amount: fee_amount.round_dp(4),
                realized_pnl_delta,
                cash_settlement_amount: net_proceeds,
            })
        }
        InvestmentTradeType::Dividend => {
            let gross_amount = gross_opt
                .or_else(|| match (units_opt, price_opt) {
                    (Some(u), Some(p)) if u > Decimal::ZERO && p > Decimal::ZERO => Some(u * p),
                    _ => None,
                })
                .unwrap_or(Decimal::ZERO)
                .round_dp(4);
            if gross_amount <= Decimal::ZERO {
                return Err(MovingAverageError::InvalidPriceOrAmount);
            }
            if fee_amount >= gross_amount {
                return Err(MovingAverageError::InvalidFee);
            }
            let net_dividend = (gross_amount - fee_amount).round_dp(4);

            Ok(MovingAverageOutcome {
                next_position: MovingAveragePosition {
                    total_units: current.total_units,
                    total_cost_basis: current.total_cost_basis,
                    average_buy_price: current.average_buy_price,
                    realized_pnl: current.realized_pnl,
                    total_dividends: (current.total_dividends + net_dividend).round_dp(4),
                },
                units: Decimal::ZERO,
                price_per_unit: Decimal::ZERO,
                gross_amount,
                fee_amount: fee_amount.round_dp(4),
                realized_pnl_delta: Decimal::ZERO,
                cash_settlement_amount: net_dividend,
            })
        }
    }
}

fn resolve_trade_price_and_gross(
    units: Decimal,
    price_opt: Option<Decimal>,
    gross_opt: Option<Decimal>,
) -> Result<(Decimal, Decimal), MovingAverageError> {
    match (price_opt, gross_opt) {
        (Some(p), Some(g)) if p > Decimal::ZERO && g > Decimal::ZERO => {
            Ok((p.round_dp(4), g.round_dp(4)))
        }
        (Some(p), None) if p > Decimal::ZERO => Ok((p.round_dp(4), (units * p).round_dp(4))),
        (None, Some(g)) if g > Decimal::ZERO => Ok(((g / units).round_dp(4), g.round_dp(4))),
        _ => Err(MovingAverageError::InvalidPriceOrAmount),
    }
}

/// Evaluates market value, unrealized PnL, and total return using cached/manual price (0 external API calls).
#[must_use]
pub fn evaluate_asset_valuation(
    asset: InvestmentAsset,
    cached_quote: Option<&MarketTickerQuote>,
) -> InvestmentAssetValuation {
    let cached_live = if asset.pricing_mode == PricingMode::AutoTicker {
        cached_quote
            .filter(|q| q.price_in_idr > Decimal::ZERO)
            .map(|q| {
                (
                    q.price_in_idr.round_dp(4),
                    PriceSourceKind::CachedTicker,
                    Some(q.fetched_at),
                )
            })
    } else {
        None
    };

    let (current_unit_price, price_source, price_updated_at) = cached_live.unwrap_or_else(|| {
        match asset.manual_market_price.filter(|p| *p > Decimal::ZERO) {
            Some(p) => (p.round_dp(4), PriceSourceKind::ManualPrice, None),
            None => (
                asset.average_buy_price.round_dp(4),
                PriceSourceKind::AverageBuyFallback,
                None,
            ),
        }
    });

    let market_value = (asset.total_units * current_unit_price).round_dp(2);
    let unrealized_pnl = (market_value - asset.total_cost_basis).round_dp(2);
    let unrealized_pnl_percent = if asset.total_cost_basis > Decimal::ZERO {
        ((unrealized_pnl / asset.total_cost_basis) * Decimal::from(100)).round_dp(2)
    } else {
        Decimal::ZERO
    };
    let total_return = (unrealized_pnl + asset.realized_pnl + asset.total_dividends).round_dp(2);

    InvestmentAssetValuation {
        asset,
        current_unit_price,
        price_source,
        price_updated_at,
        market_value,
        unrealized_pnl,
        unrealized_pnl_percent,
        total_return,
    }
}
