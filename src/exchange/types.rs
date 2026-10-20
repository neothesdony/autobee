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

/// True when the symbol is quoted in USDT. The agent analyses only USDT pairs.
pub fn is_usdt_pair(symbol: &str) -> bool {
    symbol.ends_with("USDT")
}

impl Side {
    pub fn signum(self) -> Decimal {
        match self {
            Self::Long => Decimal::ONE,
            Self::Short => -Decimal::ONE,
        }
    }

    /// The side that exits a position held on this side. A fill on the
    /// opposite side reduces the position; a fill on the same side adds to it.
    #[must_use]
    pub fn exit_side(self) -> Self {
        match self {
            Self::Long => Self::Short,
            Self::Short => Self::Long,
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
    /// The mark price, when the venue reports one. The live venue triggers
    /// resting stops on the mark, so the paper guard must compare against
    /// the same price or paper and live diverge.
    pub mark: Option<Decimal>,
}

impl Ticker {
    /// The price a stop is judged against. The live venue triggers resting
    /// stops on the mark price, so paper uses the mark too; the last trade
    /// price is only the fallback for a venue that reports no mark.
    pub fn stop_reference(&self) -> Decimal {
        self.mark.unwrap_or(self.last)
    }
}

#[derive(Debug, Clone)]
pub struct OrderReq {
    pub symbol: String,
    pub side: Side,
    /// Quote notional to trade. For a reduction this is the position's
    /// notional at the current mark.
    pub notional: Decimal,
    /// Exact base quantity to trade, for a reduction. A close must leave no
    /// dust: the quantity is known exactly, while the notional is only
    /// correct at one price, and the venue fills at its own price. When
    /// `Some`, the venue trades this quantity and ignores `notional`.
    pub reduce_qty: Option<Decimal>,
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
