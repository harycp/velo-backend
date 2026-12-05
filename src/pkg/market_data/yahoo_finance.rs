//! Yahoo Finance public v8 chart price adapter ($0 free public endpoint, Fail-Open).
//! Extracts `chart.result[0].meta.regularMarketPrice` strictly as `Decimal` (zero floats).

use std::time::Duration;

use rust_decimal::Decimal;
use serde_json::Value;

use super::parse_json_decimal;
use crate::pkg::constants::{EXTERNAL_HTTP_TIMEOUT_SECS, YAHOO_FINANCE_CHART_BASE_URL};

#[derive(Clone)]
pub struct YahooFinanceClient {
    http: reqwest::Client,
    base_url: String,
}

impl YahooFinanceClient {
    #[must_use]
    pub fn new_default() -> Option<Self> {
        Self::with_base_url(YAHOO_FINANCE_CHART_BASE_URL)
    }

    #[must_use]
    pub fn with_base_url(base_url: &str) -> Option<Self> {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(EXTERNAL_HTTP_TIMEOUT_SECS))
            .user_agent("velo-finance-backend/0.1")
            .build()
            .ok()?;
        Some(Self {
            http,
            base_url: base_url.trim_end_matches('/').to_string(),
        })
    }

    /// Fetches the latest regular market price for a Yahoo symbol (`BBCA.JK`, `AAPL`, `USDIDR=X`, `GC=F`).
    pub async fn fetch_chart_price(&self, yahoo_symbol: &str) -> Result<Decimal, String> {
        let url = format!("{}/{yahoo_symbol}?interval=1d&range=1d", self.base_url);
        let resp = self
            .http
            .get(&url)
            .send()
            .await
            .map_err(|err| format!("Yahoo request failed for {yahoo_symbol}: {err}"))?;

        if !resp.status().is_success() {
            return Err(format!(
                "Yahoo HTTP {} for {yahoo_symbol}",
                resp.status().as_u16()
            ));
        }

        let body: Value = resp
            .json()
            .await
            .map_err(|err| format!("Yahoo JSON decode failed for {yahoo_symbol}: {err}"))?;

        extract_yahoo_regular_price(&body).ok_or_else(|| {
            format!("Yahoo response missing valid regularMarketPrice for {yahoo_symbol}")
        })
    }
}

/// Pure parser extracting `chart.result[0].meta.regularMarketPrice` (or `previousClose` fallback).
#[must_use]
pub fn extract_yahoo_regular_price(body: &Value) -> Option<Decimal> {
    let meta = body.pointer("/chart/result/0/meta")?;
    meta.get("regularMarketPrice")
        .and_then(parse_json_decimal)
        .or_else(|| meta.get("previousClose").and_then(parse_json_decimal))
        .filter(|d| *d > Decimal::ZERO)
}
