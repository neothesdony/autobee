//! Taker flow: who is paying the spread. Computed from klines so the channel
//! that votes on flow is arithmetic, not a headline the model read.

use rust_decimal::Decimal;
use rust_decimal::prelude::ToPrimitive;

use crate::exchange::types::Candle;
use crate::market::candles::completed_bars;

/// How many completed 1h bars the reading covers. One day is long enough to
/// describe a session's aggression and short enough to still be about now.
pub const FLOW_BARS: usize = 24;

/// Net taker flow in `-1.0..=1.0`: `(buy - sell) / (buy + sell)` over the last
/// [`FLOW_BARS`] completed 1h bars. `None` when the window has fewer than that
/// many completed bars or no traded value at all.
#[must_use]
pub fn taker_flow(candles: &[Candle], now_ms: i64) -> Option<f64> {
    let completed = completed_bars(candles, now_ms);
    let window = completed
        .len()
        .checked_sub(FLOW_BARS)
        .map_or_else(|| None, |start| Some(&completed[start..]))?;
    let mut buy = Decimal::ZERO;
    let mut sell = Decimal::ZERO;
    for candle in window {
        buy += candle.taker_buy_quote_volume;
        sell += candle.quote_volume - candle.taker_buy_quote_volume;
    }
    let total = buy + sell;
    if total <= Decimal::ZERO {
        return None;
    }
    (buy - sell)
        .to_f64()
        .map(|d| d / total.to_f64().unwrap_or(1.0))
}
