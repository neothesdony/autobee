use std::collections::HashMap;
use std::time::Duration;

use async_trait::async_trait;
use rust_decimal::Decimal;
use serde_json::Value;

use crate::exchange::binance::parse::{
    Bracket, parse_brackets, parse_exchange_info, parse_funding, parse_klines, parse_open_interest,
    parse_quote_volumes, parse_ticker,
};
use crate::exchange::types::{Candle, ExchangeError, Funding, Instrument, MarketApi, Ticker};

/// How long a single exchange request may take before it is abandoned.
///
/// The market client is called from inside a worker, and a worker has a
/// deadline. A request with no timeout can outlive that deadline: the worker
/// is killed mid-call and returns a `missing` memo, which is a silent hole
/// in the evidence rather than a refusal the journal can show.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);

/// Binance USDⓈ-M public data. No keys.
pub struct BinanceMarket {
    client: reqwest::Client,
    base: String,
}

impl BinanceMarket {
    pub fn new(base: impl Into<String>) -> Self {
        Self {
            client: reqwest::Client::builder()
                .connect_timeout(Duration::from_secs(5))
                .timeout(REQUEST_TIMEOUT)
                .build()
                .unwrap_or_default(),
            base: base.into(),
        }
    }

    async fn get(&self, path: &str, query: &[(&str, &str)]) -> Result<Value, ExchangeError> {
        let url = format!("{}{path}", self.base.trim_end_matches('/'));
        let resp = self
            .client
            .get(url)
            .query(query)
            .send()
            .await
            .map_err(|e| ExchangeError::Other(e.to_string()))?;
        if !resp.status().is_success() {
            return Err(ExchangeError::Other(format!(
                "binance public {} status {}",
                path,
                resp.status()
            )));
        }
        resp.json()
            .await
            .map_err(|e| ExchangeError::Other(e.to_string()))
    }

    pub async fn fetch_instruments(&self) -> Result<Vec<Instrument>, ExchangeError> {
        let value = self.get("/fapi/v1/exchangeInfo", &[]).await?;
        parse_exchange_info(&value).map_err(ExchangeError::Other)
    }

    pub async fn fetch_quote_volumes(&self) -> Result<HashMap<String, Decimal>, ExchangeError> {
        let value = self.get("/fapi/v1/ticker/24hr", &[]).await?;
        parse_quote_volumes(&value).map_err(ExchangeError::Other)
    }

    pub async fn fetch_brackets(&self) -> Result<HashMap<String, Vec<Bracket>>, ExchangeError> {
        let value = self.get("/fapi/v1/leverageBracket", &[]).await?;
        parse_brackets(&value).map_err(ExchangeError::Other)
    }
}

#[async_trait]
impl MarketApi for BinanceMarket {
    async fn candles(
        &self,
        symbol: &str,
        interval: &str,
        limit: usize,
    ) -> Result<Vec<Candle>, ExchangeError> {
        let limit = limit.to_string();
        let value = self
            .get(
                "/fapi/v1/klines",
                &[
                    ("symbol", symbol),
                    ("interval", interval),
                    ("limit", &limit),
                ],
            )
            .await?;
        parse_klines(&value).map_err(ExchangeError::Other)
    }

    async fn instruments(&self) -> Result<Vec<Instrument>, ExchangeError> {
        self.fetch_instruments().await
    }

    async fn quote_volumes(&self) -> Result<HashMap<String, Decimal>, ExchangeError> {
        self.fetch_quote_volumes().await
    }

    async fn funding(&self, symbol: &str) -> Result<Funding, ExchangeError> {
        let value = self
            .get("/fapi/v1/premiumIndex", &[("symbol", symbol)])
            .await?;
        parse_funding(&value).map_err(ExchangeError::Other)
    }

    async fn open_interest(&self, symbol: &str) -> Result<Decimal, ExchangeError> {
        let value = self
            .get("/fapi/v1/openInterest", &[("symbol", symbol)])
            .await?;
        parse_open_interest(&value).map_err(ExchangeError::Other)
    }

    async fn ticker(&self, symbol: &str) -> Result<Ticker, ExchangeError> {
        // `/fapi/v1/ticker/24hr` carries both the last price and the mark
        // price, which is the price the venue's resting stops trigger on.
        // `/fapi/v1/ticker/price` has no mark, so paper and live would then
        // compare against different prices.
        let value = self
            .get(
                "/fapi/v1/ticker/24hr",
                &[("symbol", symbol)],
            )
            .await?;
        parse_ticker(&value).map_err(ExchangeError::Other)
    }
}
