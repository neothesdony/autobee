//! The v9 short gate's breakdown predicate.
//!
//! The playbook says a short under `range_pos_1h 0.25` is allowed only when a
//! completed 1h close is below the prior 20-bar low on at least 1.5x the
//! ten-bar mean volume. Every word matters: a wick is not a close, an
//! in-progress bar is not evidence, and a breakdown on no volume is a drift.

use rust_decimal::Decimal;

use crate::exchange::types::Candle;
use crate::market::candles::completed_bars;

/// How many completed bars define the prior low.
pub const PRIOR_LOW_BARS: usize = 20;
/// How many bars before the trigger set the volume baseline.
pub const VOLUME_BASELINE_BARS: usize = 10;
/// The volume multiple a breakdown needs over the baseline.
pub const BREAKDOWN_VOLUME_RATIO: f64 = 1.5;
/// The 1h range position below which v9 refuses a short without a breakdown.
pub const V9_SHORT_FLOOR: f64 = 0.25;

/// The lowest low of the [`PRIOR_LOW_BARS`] completed bars before the trigger
/// bar, as of `now_ms`. `None` when the history is too short to define one.
#[must_use]
pub fn prior_low(candles: &[Candle], now_ms: i64, bars: usize) -> Option<Decimal> {
    let completed = completed_bars(candles, now_ms);
    if completed.len() < bars + 1 {
        return None;
    }
    let end = completed.len() - 1;
    let start = end - bars;
    completed[start..end].iter().map(|c| c.low).min()
}

/// True when the last completed 1h bar closed below the prior 20-bar low on at
/// least `min_volume_ratio` times the ten-bar mean volume.
#[must_use]
pub fn breakdown_confirmed(candles: &[Candle], now_ms: i64, min_volume_ratio: f64) -> bool {
    let completed = completed_bars(candles, now_ms);
    let Some(trigger) = completed.last() else {
        return false;
    };
    let Some(prior) = prior_low(candles, now_ms, PRIOR_LOW_BARS) else {
        return false;
    };
    if trigger.close >= prior {
        return false;
    }
    let start = completed.len() - 1 - VOLUME_BASELINE_BARS;
    let mean = completed[start..completed.len() - 1]
        .iter()
        .map(|c| c.volume)
        .sum::<Decimal>()
        / Decimal::from(VOLUME_BASELINE_BARS);
    if mean <= Decimal::ZERO {
        return false;
    }
    let ratio = Decimal::try_from(min_volume_ratio).unwrap_or(Decimal::ZERO);
    trigger.volume >= mean * ratio
}
