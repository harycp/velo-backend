//! Spot Gold per-gram IDR converter (`METAL:XAU_GRAM_IDR`).
//! Converts global Gold futures (`GC=F`, USD per troy ounce) × `USDIDR` / `31.1034768` g/oz
//! strictly using `rust_decimal::Decimal` (zero floating-point arithmetic).

use rust_decimal::Decimal;
use time::OffsetDateTime;

use super::yahoo_finance::YahooFinanceClient;
use crate::domain::investment::{MarketProvider, MarketTickerQuote};
use crate::pkg::constants::CANONICAL_GOLD_GRAM_IDR_SYMBOL;

/// Exact grams in 1 international troy ounce (`31.1034768`).
#[must_use]
pub fn troy_ounce_in_grams() -> Decimal {
    Decimal::new(311_034_768, 7)
}

/// Converts USD per troy ounce + USD/IDR FX rate into IDR per gram (rounded to 4 dp).
#[must_use]
pub fn gold_oz_usd_to_gram_idr(usd_per_troy_oz: Decimal, usdidr_rate: Decimal) -> Decimal {
    if usd_per_troy_oz <= Decimal::ZERO || usdidr_rate <= Decimal::ZERO {
        return Decimal::ZERO;
    }
    ((usd_per_troy_oz * usdidr_rate) / troy_ounce_in_grams()).round_dp(4)
}

/// Fetches Gold Futures (`GC=F`) via Yahoo and computes `METAL:XAU_GRAM_IDR` using live `USDIDR`.
pub async fn fetch_gold_gram_idr(
    yahoo: &YahooFinanceClient,
    usdidr_rate: Option<Decimal>,
    now: OffsetDateTime,
) -> Result<MarketTickerQuote, String> {
    let Some(fx) = usdidr_rate.filter(|r| *r > Decimal::ZERO) else {
        return Err("Spot Gold requires positive FX:USDIDR rate".to_string());
    };

    let usd_per_oz = yahoo.fetch_chart_price("GC=F").await?;
    let idr_per_gram = gold_oz_usd_to_gram_idr(usd_per_oz, fx);
    if idr_per_gram <= Decimal::ZERO {
        return Err("Computed non-positive IDR gold price per gram".to_string());
    }

    Ok(MarketTickerQuote {
        symbol: CANONICAL_GOLD_GRAM_IDR_SYMBOL.to_string(),
        provider: MarketProvider::SpotGold,
        quote_currency: "USD".to_string(),
        price_in_quote: usd_per_oz.round_dp(8),
        price_in_idr: idr_per_gram,
        fetched_at: now,
        last_error: None,
    })
}
