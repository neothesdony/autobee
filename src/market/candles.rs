//! Candle-window helpers shared by the flow channel, the v9 breakdown check,
//! and the v9 long confirmation. Each needs the same answer to "which bars
//! are finished?".

use crate::exchange::types::Candle;
use rust_decimal::prelude::ToPrimitive;

/// One hour in milliseconds. The engine's candles are 1h where this matters.
pub const HOUR_MS: i64 = 3_600_000;

/// The 15m bar the playbook's long confirmation reads.
pub const FIFTEEN_MIN_MS: i64 = 900_000;

/// The duration of a kline interval. `None` for a calendar month, whose
/// length varies, and for anything the venue does not name here.
#[must_use]
pub fn interval_ms(interval: &str) -> Option<i64> {
    match interval {
        "1m" => Some(60_000),
        "3m" => Some(180_000),
        "5m" => Some(300_000),
        "15m" => Some(FIFTEEN_MIN_MS),
        "30m" => Some(1_800_000),
        "1h" => Some(HOUR_MS),
        "2h" => Some(7_200_000),
        "4h" => Some(14_400_000),
        "6h" => Some(21_600_000),
        "8h" => Some(28_800_000),
        "12h" => Some(43_200_000),
        "1d" => Some(86_400_000),
        "3d" => Some(259_200_000),
        "1w" => Some(604_800_000),
        _ => None,
    }
}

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

/// Volume ratio baseline for 15m confirmation gate.
/// The last completed 15m bar's volume over the mean of the 10 before it.
pub const VOLUME_RATIO_15M_BASELINE_BARS: usize = 10;

/// The last completed 15m bar's volume over the mean of the baseline bars before it.
/// Returns 0.0 if insufficient data or zero mean volume.
#[must_use]
pub fn volume_ratio_15m(candles_15m: &[Candle]) -> Option<f64> {
    // Filter to completed 15m bars only
    let now_ms = chrono::Utc::now().timestamp_millis();
    let completed = completed_bars_with(candles_15m, now_ms, FIFTEEN_MIN_MS);

    // Need at least baseline_bars + 1 completed bars
    if completed.len() < VOLUME_RATIO_15M_BASELINE_BARS + 1 {
        return None;
    }

    let last = completed.last()?;
    let start = completed
        .len()
        .saturating_sub(1 + VOLUME_RATIO_15M_BASELINE_BARS);
    let window = &completed[start..completed.len().saturating_sub(1)];
    if window.is_empty() {
        return None;
    }

    let mean = window
        .iter()
        .map(|c| c.volume.to_f64().unwrap_or(0.0))
        .sum::<f64>()
        / window.len() as f64;
    if mean <= 0.0 {
        return Some(0.0);
    }

    let last_vol = last.volume.to_f64().unwrap_or(0.0);
    Some(last_vol / mean)
}

/// Count the trailing run of strictly falling completed-bar lows on 1h timeframe.
/// Used for structural confirmation of trend shorts.
#[must_use]
pub fn count_lower_lows_1h(candles_1h: &[Candle]) -> usize {
    let now_ms = chrono::Utc::now().timestamp_millis();
    let completed = completed_bars(candles_1h, now_ms);
    let mut run = 0;
    for pair in completed.windows(2).rev() {
        if pair[1].low < pair[0].low {
            run += 1;
        } else {
            break;
        }
    }
    run
}
