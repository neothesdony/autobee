//! The v9 short gate's breakdown predicate, and the numbers it runs on.
//!
//! The playbook says a short under `range_pos_1h 0.25` is allowed only when a
//! completed 1h close is below the prior 20-bar low on at least 1.5x the
//! ten-bar mean volume. Every word matters: a wick is not a close, an
//! in-progress bar is not evidence, and a breakdown on no volume is a drift.
//!
//! The numbers used to live in code and were switched on by an env flag. They
//! now ride the approved playbook body: approving a version changes the gate
//! on the next decision, with no restart and no switch. A body without the
//! block keeps the defaults below, which are the v9 values, so an older body
//! never changes behaviour by accident.

use rust_decimal::Decimal;

use crate::exchange::types::Candle;
use crate::market::candles::{FIFTEEN_MIN_MS, completed_bars, completed_bars_with};

/// How many completed bars define the prior low.
pub const PRIOR_LOW_BARS: usize = 20;
/// How many bars before the trigger set the volume baseline.
pub const VOLUME_BASELINE_BARS: usize = 10;
/// The volume multiple a breakdown needs over the baseline.
pub const BREAKDOWN_VOLUME_RATIO: f64 = 1.5;
/// The 1h range position below which v9 refuses a short without a breakdown.
pub const V9_SHORT_FLOOR: f64 = 0.25;
/// A new long at or above this 1h range position is a chase into the range
/// high. The short side is governed by `short_floor`, not by a flat chase
/// threshold.
pub const CHASE_HIGH: f64 = 0.80;
/// The EMA the v9 long confirmation reclaims.
pub const RECLAIM_EMA_BARS: usize = 20;
/// How many strictly rising completed 15m lows the confirmation needs.
pub const MIN_HIGHER_LOWS: usize = 2;
/// How many strictly falling completed 1h lows refuse a new long.
pub const MIN_LOWER_LOWS_1H: usize = 2;

/// The gate numbers an approved playbook carries.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GateParams {
    pub short_floor: f64,
    pub prior_low_bars: usize,
    pub volume_bars: usize,
    pub volume_ratio: f64,
    pub chase_high: f64,
    pub require_range_reading: bool,
}

impl Default for GateParams {
    fn default() -> Self {
        Self {
            short_floor: V9_SHORT_FLOOR,
            prior_low_bars: PRIOR_LOW_BARS,
            volume_bars: VOLUME_BASELINE_BARS,
            volume_ratio: BREAKDOWN_VOLUME_RATIO,
            chase_high: CHASE_HIGH,
            require_range_reading: false,
        }
    }
}

/// The fence that opens and closes the parameter block.
pub const GATE_BLOCK_FENCE: &str = "---";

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

/// True when the last completed bar closed below the prior low on at least
/// `params.volume_ratio` times the volume baseline.
#[must_use]
pub fn breakdown_confirmed(candles: &[Candle], now_ms: i64, params: &GateParams) -> bool {
    let completed = completed_bars(candles, now_ms);
    let Some(trigger) = completed.last() else {
        return false;
    };
    if completed.len() < params.volume_bars + 1 {
        return false;
    }
    let Some(prior) = prior_low(candles, now_ms, params.prior_low_bars) else {
        return false;
    };
    if trigger.close >= prior {
        return false;
    }
    let start = completed.len() - 1 - params.volume_bars;
    let mean = completed[start..completed.len() - 1]
        .iter()
        .map(|c| c.volume)
        .sum::<Decimal>()
        / Decimal::from(u32::try_from(params.volume_bars).unwrap_or(u32::MAX));
    if mean <= Decimal::ZERO {
        return false;
    }
    let ratio = Decimal::try_from(params.volume_ratio).unwrap_or(Decimal::ZERO);
    trigger.volume >= mean * ratio
}

/// True when the last completed 15m bar confirms the v9 long entry: a
/// trailing run of strictly rising lows, a close above the 15m EMA20, and
/// volume at least `params.volume_ratio` times the baseline.
///
/// A short history, a non-finite reading, or a failed fetch is `false`. The
/// gate fails closed: a confirmation that cannot be computed is not a
/// confirmation.
#[must_use]
pub fn reclaim_confirmed(candles: &[Candle], now_ms: i64, params: &GateParams) -> bool {
    let completed = completed_bars_with(candles, now_ms, FIFTEEN_MIN_MS);
    if completed.len() < RECLAIM_EMA_BARS + 1 || completed.len() < params.volume_bars + 1 {
        return false;
    }
    let Some(trigger) = completed.last() else {
        return false;
    };
    let closes: Vec<Decimal> = completed.iter().map(|c| c.close).collect();
    let Some(ema) = crate::market::indicators::ema(&closes, RECLAIM_EMA_BARS) else {
        return false;
    };
    if trigger.close <= ema {
        return false;
    }
    if crate::agent::playbook_review::higher_lows(completed) < MIN_HIGHER_LOWS {
        return false;
    }
    crate::agent::playbook_review::volume_ratio_with(completed, params.volume_bars)
        >= params.volume_ratio
}

/// The body with the leading parameter block removed, so prose limits and
/// prose diffs do not count metadata as a sentence.
#[must_use]
pub fn strip_gate_block(body: &str) -> &str {
    let trimmed = body.trim_start();
    let Some(rest) = trimmed.strip_prefix(GATE_BLOCK_FENCE) else {
        return body;
    };
    let rest = rest.strip_prefix('\n').unwrap_or(rest);
    match rest.find(GATE_BLOCK_FENCE) {
        Some(end) => &rest[end + GATE_BLOCK_FENCE.len()..],
        // An unterminated fence is not metadata; treat the body as prose so
        // the validator can still judge it.
        None => body,
    }
}

/// Parse the playbook's parameter block. `Ok(None)` means the body has no
/// block and the defaults apply; `Err` lists every reason the block is
/// unusable, so the validator can refuse to store it.
pub fn parse_gate_params(body: &str) -> Result<Option<GateParams>, Vec<String>> {
    let trimmed = body.trim_start();
    if !trimmed.starts_with(GATE_BLOCK_FENCE) {
        return Ok(None);
    }
    let rest = trimmed
        .strip_prefix(GATE_BLOCK_FENCE)
        .unwrap_or_default()
        .strip_prefix('\n')
        .unwrap_or_default();
    let Some(end) = rest.find(GATE_BLOCK_FENCE) else {
        return Err(vec!["parameter block has no closing `---`".into()]);
    };
    let block = &rest[..end];

    let mut params = GateParams::default();
    let mut reasons = Vec::new();
    let mut seen = 0_u32;

    for line in block.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once(':') else {
            reasons.push(format!("parameter line is not `key: value`: {line}"));
            continue;
        };
        let key = key.trim();
        let value = value.trim();
        seen += 1;
        match key {
            "selection.short_floor" => match parse_fraction(value) {
                Ok(v) => params.short_floor = v,
                Err(reason) => reasons.push(reason),
            },
            "selection.chase_high" => match parse_fraction(value) {
                Ok(v) => params.chase_high = v,
                Err(reason) => reasons.push(reason),
            },
            "selection.prior_low_bars" => match parse_bars(value) {
                Ok(v) => params.prior_low_bars = v,
                Err(reason) => reasons.push(reason),
            },
            "selection.volume_bars" => match parse_bars(value) {
                Ok(v) => params.volume_bars = v,
                Err(reason) => reasons.push(reason),
            },
            "selection.volume_ratio" => match value.parse::<f64>() {
                Ok(v) if (1.0..=10.0).contains(&v) => params.volume_ratio = v,
                _ => reasons.push(format!(
                    "selection.volume_ratio must be a number in 1..=10, got `{value}`"
                )),
            },
            "selection.require_range_reading" => match value {
                "true" => params.require_range_reading = true,
                "false" => params.require_range_reading = false,
                _ => reasons.push(format!(
                    "selection.require_range_reading must be true or false, got `{value}`"
                )),
            },
            other => reasons.push(format!("unknown parameter `{other}`")),
        }
    }

    if seen == 0 {
        reasons.push("parameter block is empty".into());
    }
    if reasons.is_empty() {
        Ok(Some(params))
    } else {
        Err(reasons)
    }
}

fn parse_fraction(value: &str) -> Result<f64, String> {
    match value.parse::<f64>() {
        Ok(v) if (0.0..=1.0).contains(&v) => Ok(v),
        _ => Err(format!(
            "range position must be a number in 0..=1, got `{value}`"
        )),
    }
}

fn parse_bars(value: &str) -> Result<usize, String> {
    match value.parse::<usize>() {
        Ok(v) if (1..=500).contains(&v) => Ok(v),
        _ => Err(format!(
            "bar count must be an integer in 1..=500, got `{value}`"
        )),
    }
}
