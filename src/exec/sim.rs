use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use rust_decimal::Decimal;

use crate::exchange::types::{ExchangeError, Executor, Fill, MarketApi, OrderReq};

/// Paper executor: fills at the touch, no slippage model in v1. If the mark
/// map has no entry for the symbol, it asks the public feed.
pub struct SimExecutor {
    marks: HashMap<String, Decimal>,
    market: Option<Arc<dyn MarketApi>>,
    fee_bps: Decimal,
}

impl SimExecutor {
    pub fn new(marks: HashMap<String, Decimal>) -> Self {
        Self {
            marks,
            market: None,
            fee_bps: Decimal::ZERO,
        }
    }

    #[must_use]
    pub fn with_market(mut self, market: Arc<dyn MarketApi>) -> Self {
        self.market = Some(market);
        self
    }

    #[must_use]
    pub fn with_fee_bps(mut self, fee_bps: Decimal) -> Self {
        self.fee_bps = fee_bps.max(Decimal::ZERO);
        self
    }

    async fn mark(&self, symbol: &str) -> Option<Decimal> {
        if let Some(mark) = self.marks.get(symbol) {
            return Some(*mark);
        }
        let market = self.market.as_ref()?;
        market.ticker(symbol).await.ok().map(|t| t.last)
    }
}

#[async_trait]
impl Executor for SimExecutor {
    fn kind(&self) -> &'static str {
        "sim"
    }

    async fn place(&self, req: OrderReq) -> Result<Fill, ExchangeError> {
        let price = self
            .mark(&req.symbol)
            .await
            .ok_or_else(|| ExchangeError::Other(format!("no mark for {}", req.symbol)))?;
        if price <= Decimal::ZERO {
            return Err(ExchangeError::Other(format!(
                "non-positive mark for {}",
                req.symbol
            )));
        }
        // A reduction trades an exact base quantity. Deriving it from the
        // notional would leave dust whenever the fill price differs from the
        // price the notional was computed at, and a dust position re-triggers
        // the stop guard.
        let qty = match req.reduce_qty {
            Some(qty) => qty,
            None => req.notional / price,
        };
        let notional = qty * price;
        let fee = notional * self.fee_bps / Decimal::from(10_000);
        Ok(Fill {
            symbol: req.symbol,
            side: req.side,
            qty,
            price,
            fee,
            leverage: req.leverage,
        })
    }
}
