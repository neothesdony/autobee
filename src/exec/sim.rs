use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use rust_decimal::Decimal;

use crate::exchange::types::{ExchangeError, Executor, Fill, MarketApi, OrderReq, Side};

/// Paper executor: fills at the touch plus a constant slippage, matching the
/// live venue's own price impact. If the mark map has no entry for the symbol,
/// it asks the public feed.
pub struct SimExecutor {
    marks: HashMap<String, Decimal>,
    market: Option<Arc<dyn MarketApi>>,
    fee_bps: Decimal,
    slip_bps: Decimal,
    /// Per-symbol lot size, so paper rounds a quantity the way the live venue
    /// does. A paper fill at a quantity the venue would reject would make
    /// paper predict live wrongly.
    lot_sizes: HashMap<String, Decimal>,
}

impl SimExecutor {
    pub fn new(marks: HashMap<String, Decimal>) -> Self {
        Self {
            marks,
            market: None,
            fee_bps: Decimal::ZERO,
            slip_bps: Decimal::ZERO,
            lot_sizes: HashMap::new(),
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

    /// Constant slippage per side. A buy pays up, a sell receives down; the
    /// sign follows the order action, so a close of a long is a sell.
    #[must_use]
    pub fn with_slippage_bps(mut self, slip_bps: Decimal) -> Self {
        self.slip_bps = slip_bps.max(Decimal::ZERO);
        self
    }

    /// The venue's lot size per symbol. Without it the paper path cannot
    /// round a quantity the way the venue does.
    #[must_use]
    pub fn with_lot_sizes(mut self, lot_sizes: HashMap<String, Decimal>) -> Self {
        self.lot_sizes = lot_sizes;
        self
    }

    async fn mark(&self, symbol: &str) -> Option<Decimal> {
        if let Some(mark) = self.marks.get(symbol) {
            return Some(*mark);
        }
        let market = self.market.as_ref()?;
        market.ticker(symbol).await.ok().map(|t| t.last)
    }

    /// The venue's step size for a symbol, if known.
    fn lot_size(&self, symbol: &str) -> Option<Decimal> {
        self.lot_sizes.get(symbol).copied().filter(|s| !s.is_zero())
    }
}

#[async_trait]
impl Executor for SimExecutor {
    fn kind(&self) -> &'static str {
        "sim"
    }

    async fn place(&self, req: OrderReq) -> Result<Fill, ExchangeError> {
        let mark = self
            .mark(&req.symbol)
            .await
            .ok_or_else(|| ExchangeError::Other(format!("no mark for {}", req.symbol)))?;
        if mark <= Decimal::ZERO {
            return Err(ExchangeError::Other(format!(
                "non-positive mark for {}",
                req.symbol
            )));
        }
        let slip = self.slip_bps / Decimal::from(10_000);
        let price = match req.side {
            Side::Long => mark * (Decimal::ONE + slip),
            Side::Short => mark * (Decimal::ONE - slip),
        };
        if price <= Decimal::ZERO {
            return Err(ExchangeError::Other(format!(
                "slippage leaves a non-positive price for {}",
                req.symbol
            )));
        }
        tracing::debug!(
            symbol = %req.symbol,
            side = ?req.side,
            qty = %req.qty,
            notional = %req.notional,
            leverage = req.leverage,
            reduce_only = req.reduce_only,
            mark = %price,
            fee_bps = %self.fee_bps,
            "paper order"
        );
        // The order's unit is the base quantity, computed once by the caller
        // at the price the decision was made on. Deriving it here from the
        // notional would price the fill at a second read of the feed and make
        // paper disagree with live about how much was traded.
        let qty = req.qty;
        // The venue rejects a quantity that is not a multiple of its step
        // size, and a position carries far more precision than the venue
        // trades in. Paper rounds down the same way the live venue does.
        let qty = match self.lot_size(&req.symbol) {
            Some(lot) => {
                let rounded = (qty / lot).floor() * lot;
                if rounded.is_zero() {
                    return Err(ExchangeError::Other(format!(
                        "quantity below the venue step size for {}",
                        req.symbol
                    )));
                }
                rounded
            }
            None => qty,
        };
        let notional = qty * price;
        let fee = notional * self.fee_bps / Decimal::from(10_000);
        tracing::debug!(
            symbol = %req.symbol,
            side = ?req.side,
            qty = %qty,
            price = %price,
            notional = %notional,
            fee = %fee,
            leverage = req.leverage,
            "paper fill"
        );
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::exchange::types::Side;

    fn marks() -> HashMap<String, Decimal> {
        HashMap::from([("BTCUSDT".to_string(), Decimal::from(100_000))])
    }

    fn order(side: Side, notional: Decimal) -> OrderReq {
        OrderReq {
            symbol: "BTCUSDT".into(),
            side,
            notional,
            qty: Decimal::new(1, 5), // 0.00001 BTC -> 1 quote unit at 100k
            leverage: 1.0,
            client_order_id: None,
            stop_px: None,
            take_profit_px: None,
            reduce_only: false,
        }
    }

    #[tokio::test]
    async fn a_buy_fills_above_the_mark_and_a_sell_below() {
        let sim = SimExecutor::new(marks())
            .with_fee_bps(Decimal::ZERO)
            .with_slippage_bps(Decimal::from(5));
        let buy = sim
            .place(order(Side::Long, Decimal::from(1_000)))
            .await
            .unwrap();
        let sell = sim
            .place(order(Side::Short, Decimal::from(1_000)))
            .await
            .unwrap();
        assert!(buy.price > Decimal::from(100_000), "buy={}", buy.price);
        assert!(sell.price < Decimal::from(100_000), "sell={}", sell.price);
    }
}
