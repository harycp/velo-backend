//! CoinGecko public batch price adapter ($0 free endpoint, 1 HTTP request for all crypto assets).
//! Extracts IDR prices strictly as `Decimal` (zero floats).

use std::{collections::HashMap, time::Duration};

use rust_decimal::Decimal;
use serde_json::Value;
use time::OffsetDateTime;

use super::{parse_json_decimal, MarketFetchBatch};
use crate::domain::investment::{MarketProvider, MarketTickerQuote};
use crate::pkg::constants::{COINGECKO_SIMPLE_PRICE_URL, EXTERNAL_HTTP_TIMEOUT_SECS};

#[derive(Clone)]
pub struct CoinGeckoClient {
    http: reqwest::Client,
    endpoint_url: String,
}

impl CoinGeckoClient {
    #[must_use]
    pub fn new_default() -> Option<Self> {
        Self::with_endpoint_url(COINGECKO_SIMPLE_PRICE_URL)
    }

    #[must_use]
    pub fn with_endpoint_url(endpoint_url: &str) -> Option<Self> {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(EXTERNAL_HTTP_TIMEOUT_SECS))
            .user_agent("velo-finance-backend/0.1")
            .build()
            .ok()?;
        Some(Self {
            http,
            endpoint_url: endpoint_url.to_string(),
        })
    }

    /// Fetches all requested `CRYPTO:*` tickers in a single batched CoinGecko request.
    pub async fn fetch_batch_idr(
        &self,
        crypto_symbols: &[String],
        now: OffsetDateTime,
    ) -> MarketFetchBatch {
        let mut batch = MarketFetchBatch::default();
        let mut id_to_symbols: HashMap<&'static str, Vec<String>> = HashMap::new();

        for sym in crypto_symbols {
            let code = sym.trim_start_matches("CRYPTO:");
            if let Some(cg_id) = map_crypto_code_to_coingecko_id(code) {
                id_to_symbols.entry(cg_id).or_default().push(sym.clone());
            } else {
                batch.errors.push((
                    sym.clone(),
                    format!("Unsupported CoinGecko mapping for crypto ticker {sym}"),
                ));
            }
        }

        if id_to_symbols.is_empty() {
            return batch;
        }

        let mut ids: Vec<&str> = id_to_symbols.keys().copied().collect();
        ids.sort_unstable();
        let url = format!(
            "{}?ids={}&vs_currencies=idr",
            self.endpoint_url,
            ids.join(",")
        );

        let resp = match self.http.get(&url).send().await {
            Ok(r) => r,
            Err(err) => {
                let msg = format!("CoinGecko request failed: {err}");
                for syms in id_to_symbols.values() {
                    for s in syms {
                        batch.errors.push((s.clone(), msg.clone()));
                    }
                }
                return batch;
            }
        };

        if !resp.status().is_success() {
            let msg = format!("CoinGecko HTTP {}", resp.status().as_u16());
            for syms in id_to_symbols.values() {
                for s in syms {
                    batch.errors.push((s.clone(), msg.clone()));
                }
            }
            return batch;
        }

        let body: Value = match resp.json().await {
            Ok(v) => v,
            Err(err) => {
                let msg = format!("CoinGecko JSON decode failed: {err}");
                for syms in id_to_symbols.values() {
                    for s in syms {
                        batch.errors.push((s.clone(), msg.clone()));
                    }
                }
                return batch;
            }
        };

        for (cg_id, syms) in id_to_symbols {
            let price_opt = body
                .get(cg_id)
                .and_then(|obj| obj.get("idr"))
                .and_then(parse_json_decimal)
                .filter(|d| *d > Decimal::ZERO);

            for sym in syms {
                if let Some(price_idr) = price_opt {
                    batch.quotes.push(MarketTickerQuote {
                        symbol: sym,
                        provider: MarketProvider::Coingecko,
                        quote_currency: "IDR".to_string(),
                        price_in_quote: price_idr.round_dp(8),
                        price_in_idr: price_idr.round_dp(4),
                        fetched_at: now,
                        last_error: None,
                    });
                } else {
                    batch.errors.push((
                        sym,
                        format!("CoinGecko payload missing positive IDR price for '{cg_id}'"),
                    ));
                }
            }
        }

        batch
    }
}

/// Maps canonical crypto ticker codes (`CRYPTO:<CODE>`) to CoinGecko API asset IDs.
#[must_use]
pub fn map_crypto_code_to_coingecko_id(code: &str) -> Option<&'static str> {
    match code.trim().to_ascii_uppercase().as_str() {
        "BTC" => Some("bitcoin"),
        "ETH" => Some("ethereum"),
        "SOL" => Some("solana"),
        "USDT" => Some("tether"),
        "USDC" => Some("usd-coin"),
        "BNB" => Some("binancecoin"),
        "XRP" => Some("ripple"),
        "ADA" => Some("cardano"),
        "DOGE" => Some("dogecoin"),
        "TON" => Some("the-open-network"),
        "LINK" => Some("chainlink"),
        "DOT" => Some("polkadot"),
        "AVAX" => Some("avalanche-2"),
        "MATIC" | "POL" => Some("matic-network"),
        _ => None,
    }
}
