use std::collections::HashMap;

use async_trait::async_trait;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Side {
    Long,
    Short,
}

impl Side {
    pub fn signum(self) -> Decimal {
        match self {
            Self::Long => Decimal::ONE,
            Self::Short => -Decimal::ONE,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Candle {
    pub open_time: i64,
    pub open: Decimal,
    pub high: Decimal,
    pub low: Decimal,
    pub close: Decimal,
    pub volume: Decimal,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Instrument {
    pub symbol: String,
    pub min_notional: Decimal,
    pub lot_size: Decimal,
    pub tick_size: Decimal,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct Funding {
    pub rate: Decimal,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct Ticker {
    pub last: Decimal,
}

#[derive(Debug, Clone)]
pub struct OrderReq {
    pub symbol: String,
    pub side: Side,
    pub notional: Decimal,
    /// Explicit leverage; `None` means the venue default.
    pub leverage: f64,
    pub stop_px: Option<Decimal>,
    pub take_profit_px: Option<Decimal>,
    pub reduce_only: bool,
}

#[derive(Debug, Clone)]
pub struct Fill {
    pub symbol: String,
    pub side: Side,
    pub qty: Decimal,
    pub price: Decimal,
    pub fee: Decimal,
    pub leverage: f64,
}

#[derive(Debug, thiserror::Error)]
pub enum ExchangeError {
    #[error("exchange error: {0}")]
    Other(String),
}

#[async_trait]
pub trait MarketApi: Send + Sync {
    async fn candles(
        &self,
        symbol: &str,
        interval: &str,
        limit: usize,
    ) -> Result<Vec<Candle>, ExchangeError>;
    async fn instruments(&self) -> Result<Vec<Instrument>, ExchangeError>;
    /// 24h quote volume per symbol, used to rank the universe. Providers that
    /// cannot supply it return an empty map.
    async fn quote_volumes(&self) -> Result<HashMap<String, Decimal>, ExchangeError> {
        Ok(HashMap::new())
    }
    async fn funding(&self, symbol: &str) -> Result<Funding, ExchangeError>;
    async fn open_interest(&self, symbol: &str) -> Result<Decimal, ExchangeError>;
    async fn ticker(&self, symbol: &str) -> Result<Ticker, ExchangeError>;
}

#[async_trait]
pub trait Executor: Send + Sync {
    async fn place(&self, req: OrderReq) -> Result<Fill, ExchangeError>;

    /// Which executor built this: `sim` or `binance`.
    fn kind(&self) -> &'static str {
        "executor"
    }
}

/// Marker for a full venue adapter.
pub trait ExchangeApi: MarketApi + Executor {}

impl<T: MarketApi + Executor> ExchangeApi for T {}
