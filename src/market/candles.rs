//! Candle-window helpers shared by the flow channel, the v9 breakdown check,
//! and the v9 long confirmation. Each needs the same answer to "which bars
//! are finished?".

use crate::exchange::types::Candle;

/// One hour in milliseconds. The engine's candles are 1h where this matters.
pub const HOUR_MS: i64 = 3_600_000;

/// The 15m bar the playbook's long confirmation reads.
pub const FIFTEEN_MIN_MS: i64 = 900_000;

/// The bars whose window has closed as of `now_ms`, oldest first.
///
/// The venue returns the in-progress bar last. A flow reading, a breakdown or
/// a reclaim built from a half-formed bar is a reading of noise, so it is
/// dropped here once rather than in each caller. `bar_ms` is the timeframe:
/// an hour for the 1h gate, fifteen minutes for the long confirmation.
#[must_use]
pub fn completed_bars_with(candles: &[Candle], now_ms: i64, bar_ms: i64) -> &[Candle] {
    let end = candles
        .iter()
        .position(|c| c.open_time + bar_ms > now_ms)
        .unwrap_or(candles.len());
    &candles[..end]
}

/// The completed 1h bars as of `now_ms`, oldest first.
#[must_use]
pub fn completed_bars(candles: &[Candle], now_ms: i64) -> &[Candle] {
    completed_bars_with(candles, now_ms, HOUR_MS)
}

/// The last bar that has closed as of `now_ms`, when there is one.
#[must_use]
pub fn completed(candles: &[Candle], now_ms: i64) -> Option<&Candle> {
    completed_bars(candles, now_ms).last()
}
