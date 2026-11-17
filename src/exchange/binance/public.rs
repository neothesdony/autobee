use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use rust_decimal::Decimal;
use serde_json::Value;

use crate::exchange::binance::parse::{
    Bracket, parse_brackets, parse_exchange_info, parse_funding, parse_klines, parse_mark,
    parse_open_interest, parse_quote_volumes, parse_ticker,
};
use crate::exchange::rate_limit::RateLimiter;
use crate::exchange::types::{Candle, ExchangeError, Funding, Instrument, MarketApi, Ticker};

/// How long a single exchange request may take before it is abandoned.
///
/// The market client is called from inside a worker, and a worker has a
/// deadline. A request with no timeout can outlive that deadline: the worker
/// is killed mid-call and returns a `missing` memo, which is a silent hole
/// in the evidence rather than a refusal the journal can show.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);

/// How long the instrument list is cached before refetching.
///
/// Read tools validate the `coin` argument against this list on every call;
/// without a cache each validation would be another multi-hundred-kilobyte
/// `exchangeInfo` round trip. Symbols change rarely (listings/delistings are
/// rare events), so five minutes of staleness is acceptable — worst case a
/// just-listed symbol is rejected until the cache refreshes.
const INSTRUMENTS_TTL: Duration = Duration::from_secs(300);

/// Binance USDⓈ-M public data. No keys.
pub struct BinanceMarket {
    client: reqwest::Client,
    base: String,
    limiter: Arc<RateLimiter>,
    instruments_cache: tokio::sync::Mutex<Option<(std::time::Instant, Vec<Instrument>)>>,
}

impl BinanceMarket {
    pub fn new(base: impl Into<String>) -> Self {
        Self::with_limiter(base, Arc::new(RateLimiter::new(20.0, 40.0)))
    }

    /// Share one bucket with the executor so the engine's whole REST traffic
    /// has a single ceiling. A separate bucket per client would double it.
    pub fn with_limiter(base: impl Into<String>, limiter: Arc<RateLimiter>) -> Self {
        Self {
            client: reqwest::Client::builder()
                .connect_timeout(Duration::from_secs(5))
                .timeout(REQUEST_TIMEOUT)
                .build()
                .unwrap_or_default(),
            base: base.into(),
            limiter,
            instruments_cache: tokio::sync::Mutex::new(None),
        }
    }

    /// One public GET, retried twice on a rate limit or a server fault.
    ///
    /// Retrying a public read is safe; the executor never retries an order for
    /// the same reason. A 429 that is not backed off turns every later call in
    /// the same cycle into another 429.
    async fn get(&self, path: &str, query: &[(&str, &str)]) -> Result<Value, ExchangeError> {
        let url = format!("{}{path}", self.base.trim_end_matches('/'));
        let mut last = ExchangeError::Other(format!("binance public {path}: no attempt"));
        for attempt in 0..3 {
            self.limiter.acquire().await;
            tracing::debug!(path, attempt, ?query, "market request");
            match self.client.get(&url).query(query).send().await {
                Ok(resp) => {
                    let status = resp.status();
                    if status.is_success() {
                        tracing::debug!(path, %status, "market response");
                        return resp
                            .json()
                            .await
                            .map_err(|e| ExchangeError::Other(e.to_string()));
                    }
                    let retryable = status.as_u16() == 429
                        || status.as_u16() == 418
                        || status.is_server_error();
                    let body = resp.text().await.unwrap_or_default();
                    last = ExchangeError::Other(format!(
                        "binance public {path} status {status}: {body}"
                    ));
                    if retryable && attempt < 2 {
                        backoff(attempt).await;
                        continue;
                    }
                    return Err(last);
                }
                Err(err) => {
                    // A hung socket is not a rate limit: the caller has its own
                    // deadline and retrying triples the time it spends there.
                    return Err(if err.is_timeout() {
                        ExchangeError::Timeout(err.to_string())
                    } else {
                        ExchangeError::Other(err.to_string())
                    });
                }
            }
        }
        Err(last)
    }

    /// Always-fresh fetch; also refreshes the shared cache. Use at startup.
    pub async fn fetch_instruments(&self) -> Result<Vec<Instrument>, ExchangeError> {
        let value = self.get("/fapi/v1/exchangeInfo", &[]).await?;
        let instruments = parse_exchange_info(&value).map_err(ExchangeError::Other)?;
        *self.instruments_cache.lock().await =
            Some((std::time::Instant::now(), instruments.clone()));
        Ok(instruments)
    }

    /// Cached instruments for hot paths (tool-layer symbol validation, the
    /// universe tool). Refreshes after `INSTRUMENTS_TTL`; on a fetch failure
    /// with a stale cache present, serves the stale list rather than failing
    /// every validation outright.
    async fn cached_instruments(&self) -> Result<Vec<Instrument>, ExchangeError> {
        {
            let guard = self.instruments_cache.lock().await;
            if let Some((fetched_at, instruments)) = guard.as_ref() {
                if fetched_at.elapsed() < INSTRUMENTS_TTL {
                    return Ok(instruments.clone());
                }
            }
        }
        match self.fetch_instruments().await {
            Ok(instruments) => Ok(instruments),
            Err(err) => {
                let guard = self.instruments_cache.lock().await;
                if let Some((_, instruments)) = guard.as_ref() {
                    tracing::warn!(%err, "exchangeInfo refresh failed; serving stale instrument list");
                    return Ok(instruments.clone());
                }
                Err(err)
            }
        }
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
        self.cached_instruments().await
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
        // The last price and the mark price live on different endpoints. The
        // mark is what the venue's resting stops trigger on, so the local
        // guard must judge the same number; `/fapi/v1/ticker/24hr` does not
        // carry it on the live venue. A missing mark stays missing: falling
        // back to the last price would silently move the guard off the price
        // the venue actually triggers on.
        let value = self
            .get("/fapi/v1/ticker/24hr", &[("symbol", symbol)])
            .await?;
        let mut ticker = parse_ticker(&value).map_err(ExchangeError::Other)?;
        match self
            .get("/fapi/v1/premiumIndex", &[("symbol", symbol)])
            .await
        {
            Ok(premium) => ticker.mark = parse_mark(&premium),
            Err(err) => tracing::warn!(
                symbol,
                %err,
                "mark price unavailable; the guard will not use the last price"
            ),
        }
        Ok(ticker)
    }
}

async fn backoff(attempt: u32) {
    let ms = match attempt {
        0 => 150,
        _ => 400,
    };
    tokio::time::sleep(Duration::from_millis(ms)).await;
}
