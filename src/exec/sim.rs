use std::collections::HashMap;

use async_trait::async_trait;
use rust_decimal::Decimal;

use crate::exchange::types::{ExchangeError, Executor, Fill, OrderReq};

/// Paper executor: fills at the touch, no slippage model in v1.
pub struct SimExecutor {
    marks: HashMap<String, Decimal>,
}

impl SimExecutor {
    pub fn new(marks: HashMap<String, Decimal>) -> Self {
        Self { marks }
    }
}

#[async_trait]
impl Executor for SimExecutor {
    fn kind(&self) -> &'static str {
        "sim"
    }

    async fn place(&self, req: OrderReq) -> Result<Fill, ExchangeError> {
        let price = self
            .marks
            .get(&req.symbol)
            .copied()
            .ok_or_else(|| ExchangeError::Other(format!("no mark for {}", req.symbol)))?;
        let qty = req.notional / price;
        Ok(Fill {
            symbol: req.symbol,
            side: req.side,
            qty,
            price,
            fee: Decimal::ZERO,
            leverage: req.leverage,
        })
    }
}
