//! Public $0 market price providers (Yahoo Finance, CoinGecko, Spot Gold) and Fail-Open
//! 30-minute background sync worker (`FIN-404`). Strictly zero floating-point arithmetic.

pub mod coingecko;
pub mod spot_gold;
pub mod sync_worker;
pub mod yahoo_finance;

use std::{collections::BTreeMap, future::Future};

use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use time::OffsetDateTime;

use crate::domain::investment::{MarketProvider, MarketTickerQuote};

/// Single compact JSON snapshot stored under 1 Upstash L2 key + L1 `moka` RAM cache.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MarketPriceSnapshot {
    #[serde(with = "time::serde::rfc3339")]
    pub synced_at: OffsetDateTime,
    pub quotes: BTreeMap<String, MarketTickerQuote>,
}

/// Outcome returned by a batch market fetch cycle (Fail-Open: partial successes + per-symbol errors).
#[derive(Debug, Clone, Default)]
pub struct MarketFetchBatch {
    pub quotes: Vec<MarketTickerQuote>,
    pub errors: Vec<(String, String)>,
}

/// Abstract batch market price fetcher so the sync worker is 100% testable without live internet.
pub trait MarketPriceFetcher: Send + Sync + Clone + 'static {
    fn fetch_quotes(
        &self,
        symbols: &[String],
        now: OffsetDateTime,
    ) -> impl Future<Output = MarketFetchBatch> + Send;
}

/// Parses a JSON numeric or string value into exact `rust_decimal::Decimal` without touching `f32`/`f64`.
#[must_use]
pub fn parse_json_decimal(val: &Value) -> Option<Decimal> {
    let raw = match val {
        Value::Number(num) => num.to_string(),
        Value::String(s) => s.trim().to_string(),
        _ => return None,
    };
    if raw.is_empty() {
        return None;
    }
    if raw.contains('e') || raw.contains('E') {
        Decimal::from_scientific(&raw).ok()
    } else {
        Decimal::from_str_exact(&raw).ok()
    }
}

/// Default composite fetcher combining Yahoo Finance (IDX, US, USDIDR), CoinGecko (Crypto), and Spot Gold.
#[derive(Clone)]
pub struct PublicMarketPriceFetcher {
    yahoo: yahoo_finance::YahooFinanceClient,
    coingecko: coingecko::CoinGeckoClient,
}

impl PublicMarketPriceFetcher {
    #[must_use]
    pub fn new_default() -> Option<Self> {
        Some(Self {
            yahoo: yahoo_finance::YahooFinanceClient::new_default()?,
            coingecko: coingecko::CoinGeckoClient::new_default()?,
        })
    }

    #[must_use]
    pub fn with_clients(
        yahoo: yahoo_finance::YahooFinanceClient,
        coingecko: coingecko::CoinGeckoClient,
    ) -> Self {
        Self { yahoo, coingecko }
    }
}

impl MarketPriceFetcher for PublicMarketPriceFetcher {
    async fn fetch_quotes(&self, symbols: &[String], now: OffsetDateTime) -> MarketFetchBatch {
        let mut batch = MarketFetchBatch::default();

        let mut yahoo_idx = Vec::new();
        let mut yahoo_us = Vec::new();
        let mut crypto_syms = Vec::new();
        let mut need_gold = false;
        let mut need_fx = false;

        for sym in symbols {
            if sym == "FX:USDIDR" {
                need_fx = true;
            } else if sym == "METAL:XAU_GRAM_IDR" {
                need_gold = true;
                need_fx = true;
            } else if sym.starts_with("IDX:") {
                yahoo_idx.push(sym.clone());
            } else if sym.starts_with("US:") {
                yahoo_us.push(sym.clone());
                need_fx = true;
            } else if sym.starts_with("CRYPTO:") {
                crypto_syms.push(sym.clone());
            }
        }

        // 1. Fetch USDIDR FX rate first when US stocks, Spot Gold, or FX itself are requested.
        let mut usdidr_rate: Option<Decimal> = None;
        if need_fx {
            match self.yahoo.fetch_chart_price("USDIDR=X").await {
                Ok(rate) if rate > Decimal::ZERO => {
                    usdidr_rate = Some(rate);
                    batch.quotes.push(MarketTickerQuote {
                        symbol: "FX:USDIDR".to_string(),
                        provider: MarketProvider::Yahoo,
                        quote_currency: "IDR".to_string(),
                        price_in_quote: rate.round_dp(8),
                        price_in_idr: rate.round_dp(4),
                        fetched_at: now,
                        last_error: None,
                    });
                }
                Ok(_) => batch.errors.push((
                    "FX:USDIDR".to_string(),
                    "USDIDR rate returned non-positive price".to_string(),
                )),
                Err(err) => batch.errors.push(("FX:USDIDR".to_string(), err)),
            }
        }

        // 2. Fetch IDX equities (priced natively in IDR on Yahoo `.JK`).
        for sym in yahoo_idx {
            let code = sym.trim_start_matches("IDX:");
            let yahoo_sym = format!("{code}.JK");
            match self.yahoo.fetch_chart_price(&yahoo_sym).await {
                Ok(price) if price > Decimal::ZERO => batch.quotes.push(MarketTickerQuote {
                    symbol: sym,
                    provider: MarketProvider::Yahoo,
                    quote_currency: "IDR".to_string(),
                    price_in_quote: price.round_dp(8),
                    price_in_idr: price.round_dp(4),
                    fetched_at: now,
                    last_error: None,
                }),
                Ok(_) => batch
                    .errors
                    .push((sym, "Yahoo returned non-positive IDX price".to_string())),
                Err(err) => batch.errors.push((sym, err)),
            }
        }

        // 3. Fetch US equities (USD) and convert into IDR using live USDIDR rate.
        for sym in yahoo_us {
            let code = sym.trim_start_matches("US:");
            let Some(fx) = usdidr_rate else {
                batch.errors.push((
                    sym,
                    "Skipped US equity conversion because FX:USDIDR is unavailable".to_string(),
                ));
                continue;
            };
            match self.yahoo.fetch_chart_price(code).await {
                Ok(usd_price) if usd_price > Decimal::ZERO => {
                    batch.quotes.push(MarketTickerQuote {
                        symbol: sym,
                        provider: MarketProvider::Yahoo,
                        quote_currency: "USD".to_string(),
                        price_in_quote: usd_price.round_dp(8),
                        price_in_idr: (usd_price * fx).round_dp(4),
                        fetched_at: now,
                        last_error: None,
                    });
                }
                Ok(_) => batch
                    .errors
                    .push((sym, "Yahoo returned non-positive US price".to_string())),
                Err(err) => batch.errors.push((sym, err)),
            }
        }

        // 4. Fetch Spot Gold (GC=F troy oz USD -> IDR per gram).
        if need_gold {
            match spot_gold::fetch_gold_gram_idr(&self.yahoo, usdidr_rate, now).await {
                Ok(quote) => batch.quotes.push(quote),
                Err(err) => batch.errors.push(("METAL:XAU_GRAM_IDR".to_string(), err)),
            }
        }

        // 5. Batch-fetch all requested Crypto tickers in 1 single CoinGecko HTTP call.
        if !crypto_syms.is_empty() {
            let cg_batch = self.coingecko.fetch_batch_idr(&crypto_syms, now).await;
            batch.quotes.extend(cg_batch.quotes);
            batch.errors.extend(cg_batch.errors);
        }

        batch
    }
}
