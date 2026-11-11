//! Candle-window helpers shared by the flow channel and the v9 breakdown
//! check. Both need the same answer to "which bars are finished?".

use crate::exchange::types::Candle;

/// One hour in milliseconds. The engine's candles are 1h where this matters.
pub const HOUR_MS: i64 = 3_600_000;

/// The bars whose hour has closed as of `now_ms`, oldest first.
///
/// The venue returns the in-progress bar last. A flow reading or a breakdown
/// built from a half-formed bar is a reading of noise, so it is dropped here
/// once rather than in each caller.
#[must_use]
pub fn completed_bars(candles: &[Candle], now_ms: i64) -> &[Candle] {
    let end = candles
        .iter()
        .position(|c| c.open_time + HOUR_MS > now_ms)
        .unwrap_or(candles.len());
    &candles[..end]
}

/// The last bar that has closed as of `now_ms`, when there is one.
#[must_use]
pub fn completed(candles: &[Candle], now_ms: i64) -> Option<&Candle> {
    completed_bars(candles, now_ms).last()
}
