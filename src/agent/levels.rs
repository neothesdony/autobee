//! The gate numbers an approved playbook carries, and the 15m confirmation
//! they feed.
//!
//! The numbers used to live in code and were switched on by an env flag. They
//! now ride the approved playbook body: approving a version changes the gate
//! on the next decision, with no restart and no switch. A body without the
//! block keeps the defaults below, so an older body never changes behaviour
//! by accident.
//!
//! The v9 range-extreme gate (`short_floor`, `chase_high`, `prior_low_bars`)
//! was removed. Its keys are still recognised in the block so the playbook
//! bodies approved before the removal parse, and the values are ignored.

use rust_decimal::Decimal;

use crate::exchange::types::Candle;
use crate::market::candles::{FIFTEEN_MIN_MS, completed_bars_with};

/// How many bars before the trigger set the volume baseline.
pub const VOLUME_BASELINE_BARS: usize = 10;
/// The volume multiple a confirmation needs over the baseline.
pub const VOLUME_RATIO: f64 = 1.5;
/// The EMA the v9 long confirmation reclaims.
pub const RECLAIM_EMA_BARS: usize = 20;
/// How many strictly rising completed 15m lows the confirmation needs.
pub const MIN_HIGHER_LOWS: usize = 2;
/// How many strictly falling completed 1h lows refuse a new long.
pub const MIN_LOWER_LOWS_1H: usize = 2;
/// A short below this 1h range position needs a completed breakdown, not a
/// hunch. The playbook prose alone was not sufficient enforcement.
pub const SHORT_RANGE_FLOOR: f64 = 0.25;
/// Previous-bar low window required before a short at an oversold 1h range is
/// allowed without a breakdown.
pub const PRIOR_LOW_BARS: usize = 20;

/// The gate numbers an approved playbook carries.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GateParams {
    pub volume_bars: usize,
    pub volume_ratio: f64,
    pub require_range_reading: bool,
}

impl Default for GateParams {
    fn default() -> Self {
        Self {
            volume_bars: VOLUME_BASELINE_BARS,
            volume_ratio: VOLUME_RATIO,
            require_range_reading: false,
        }
    }
}

/// The fence that opens and closes the parameter block.
pub const GATE_BLOCK_FENCE: &str = "---";

/// The state of the last completed 15m reclaim, with the numbers that made
/// it pass or fail. The boolean is the gate; the fields let the prompt say
/// which condition failed instead of showing a missing row.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ReclaimReading {
    pub confirmed: bool,
    pub higher_lows: usize,
    pub volume_ratio: f64,
    pub close_above_ema20: bool,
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
    reclaim_reading(candles, now_ms, params).confirmed
}

/// The reclaim reading and the numbers behind it.
#[must_use]
pub fn reclaim_reading(candles: &[Candle], now_ms: i64, params: &GateParams) -> ReclaimReading {
    let completed = completed_bars_with(candles, now_ms, FIFTEEN_MIN_MS);
    let higher_lows = crate::agent::playbook_review::higher_lows(completed);
    if completed.len() < RECLAIM_EMA_BARS + 1 || completed.len() < params.volume_bars + 1 {
        return ReclaimReading {
            confirmed: false,
            higher_lows,
            volume_ratio: 0.0,
            close_above_ema20: false,
        };
    }
    let Some(trigger) = completed.last() else {
        return ReclaimReading {
            confirmed: false,
            higher_lows,
            volume_ratio: 0.0,
            close_above_ema20: false,
        };
    };
    let closes: Vec<Decimal> = completed.iter().map(|c| c.close).collect();
    let Some(ema) = crate::market::indicators::ema(&closes, RECLAIM_EMA_BARS) else {
        return ReclaimReading {
            confirmed: false,
            higher_lows,
            volume_ratio: 0.0,
            close_above_ema20: false,
        };
    };
    let close_above_ema20 = trigger.close > ema;
    let volume_ratio =
        crate::agent::playbook_review::volume_ratio_with(completed, params.volume_bars);
    ReclaimReading {
        confirmed: close_above_ema20
            && higher_lows >= MIN_HIGHER_LOWS
            && volume_ratio >= params.volume_ratio,
        higher_lows,
        volume_ratio,
        close_above_ema20,
    }
}

/// The lowest low in the `bars` immediately before the trigger bar.
#[must_use]
pub fn prior_low(completed: &[Candle], bars: usize) -> Option<Decimal> {
    let prior = completed.get(..completed.len().saturating_sub(1))?;
    if prior.len() < bars {
        return None;
    }
    prior[prior.len() - bars..].iter().map(|bar| bar.low).min()
}

/// True when the most recent completed 1h bar closed below the prior 20-bar
/// low on sufficient volume. The close, not the low, is the trigger.
#[must_use]
pub fn breakdown_confirmed(completed: &[Candle], params: &GateParams) -> bool {
    let Some(trigger) = completed.last() else {
        return false;
    };
    let Some(floor) = prior_low(completed, PRIOR_LOW_BARS) else {
        return false;
    };
    trigger.close < floor
        && crate::agent::playbook_review::volume_ratio_with(completed, params.volume_bars)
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
            // The range-extreme gate was removed; these keys are accepted
            // so playbook bodies approved before the removal still parse,
            // and their values are ignored.
            "selection.short_floor" | "selection.chase_high" | "selection.prior_low_bars" => {}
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

fn parse_bars(value: &str) -> Result<usize, String> {
    match value.parse::<usize>() {
        Ok(v) if (1..=500).contains(&v) => Ok(v),
        _ => Err(format!(
            "bar count must be an integer in 1..=500, got `{value}`"
        )),
    }
}
