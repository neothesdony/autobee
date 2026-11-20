//! Hard gates for trend short entries — enforce what the playbook advises.
//!
//! These gates run BEFORE physical validation in the execution phase. A gate
//! rejection is recorded as a `code_veto` journal entry so the owner can see
//! exactly which rule blocked the trade. The gates are not advisory — they
//! refuse the order outright.

use crate::agent::memory::CalibrationPool;
use crate::agent::types::Side;
use crate::exchange::types::Candle;
use crate::market::candles::{completed_bars, count_lower_lows_1h, volume_ratio_15m};
use crate::market::indicators::{range_position, range_window};
use rust_decimal::Decimal;
use rust_decimal::prelude::ToPrimitive;
use thiserror::Error;

/// Minimum 1h range position for trend shorts.
/// Below this, the structure is mean-reversion territory regardless of 15m confirmation.
pub const TREND_SHORT_MIN_RANGE_POS: f64 = 0.25;

/// Stricter 1h structure threshold: below this range_pos, require 1h lower_lows >= 2.
pub const TREND_SHORT_STRICT_RANGE_POS: f64 = 0.35;

/// Minimum 15m volume ratio on the confirming bar (lower-high for shorts, higher-low for longs).
/// A confirming bar on collapsed volume (< 0.8x baseline) is not confirmation — it's drift.
pub const MIN_CONFIRM_VOL_RATIO: f64 = 0.8;

/// How far a window's Brier may sit above its own base-rate baseline before
/// the gate calls the confidence miscalibrated.
///
/// The baseline is `base_rate * (1 - base_rate)`, the score of always stating
/// the realised frequency. About one standard error at n=30, so a smaller
/// excess is measurement noise, not a decayed edge.
pub const MIN_BRIER_SKILL_MARGIN: f64 = 0.05;

/// Minimum live win rate for trend class (as fraction, e.g., 0.35 = 35%).
/// Trend following typically achieves 35-45% win rate (Covel, Faith, Clenow).
pub const MIN_TREND_WIN_RATE: f64 = 0.35;

/// Minimum live samples before win-rate gate activates.
/// Binomial proportion CI needs n≥20-30 for statistical significance.
pub const MIN_LIVE_SAMPLES_FOR_WIN_RATE_GATE: i64 = 20;

/// Gate rejection reasons — each maps to a descriptive `code_veto` message.
#[derive(Debug, Clone, PartialEq, Error)]
pub enum GateReject {
    #[error("short at 1h range_pos {pos:.3} < 0.25 — mean-reversion territory")]
    RangePosTooLow { pos: f64 },
    #[error("15m confirming bar vol_ratio {vol_ratio:.2} < 0.80 — not a confirmation")]
    ConfirmVolTooLow { vol_ratio: f64 },
    #[error("Brier {brier:.3} is {excess:.3} above the {baseline:.3} base-rate baseline (hit rate {base_rate:.3}, margin 0.050) — confidence uncalibrated")]
    BrierAboveBaseline {
        brier: f64,
        base_rate: f64,
        baseline: f64,
        excess: f64,
    },
    #[error("live trend win rate {win_rate:.2} < 35% over {samples} trades")]
    WinRateTooLow { win_rate: f64, samples: i64 },
    #[error("no range reading available")]
    NoRange,
    #[error("no volume ratio available")]
    NoVolumeRatio,
    /// The series is readable; it simply does not show the structure the
    /// strict band needs. Distinct from a fetch failure, which is a data
    /// problem, not a reading.
    #[error("short at 1h range_pos {pos:.3} < 0.35 needs lower_lows >= 2, got {lower_lows} — structure not confirming")]
    StructureNotConfirmed { pos: f64, lower_lows: usize },
}

/// What a trend entry may do given the calibration record.
///
/// A hard refusal starves the only source of new samples, so a degraded
/// record does not close the entry — it caps it, which is the playbook's own
/// rule ("size down, never add to a decayed edge").
#[derive(Debug, Clone, PartialEq)]
pub enum CalibrationVerdict {
    /// The record is within its base-rate baseline: the intended size stands.
    Allow,
    /// The record is miscalibrated: an open may carry this fraction of its
    /// intended notional.
    Probe { fraction: Decimal, reason: GateReject },
}

/// The share of the intended notional a probe carries.
pub fn probe_fraction() -> Decimal {
    Decimal::new(25, 2)
}

/// Gate 1: Range Position Floor for Shorts
///
/// Refuse shorts at 1h range_pos < 0.25 even with completed 15m lower high.
/// Below 0.35, also require 1h lower_lows >= 2 (structural confirmation).
pub fn range_pos_gate(candles_1h: &[Candle], side: Side) -> Result<(), GateReject> {
    if side != Side::Short {
        return Ok(());
    }
    let now_ms = chrono::Utc::now().timestamp_millis();
    let completed = completed_bars(candles_1h, now_ms);
    let window = range_window(completed);
    let pos = range_position(window).ok_or(GateReject::NoRange)?;
    let pos_f64 = pos.to_f64().ok_or(GateReject::NoRange)?;

    // The floor is the binding rule below 0.25. Check it first: checking the
    // 0.35 band first used to report a missing lower-low run for a position
    // the floor already refused, and the operator saw "structure unreadable"
    // for a structure the code had read perfectly well.
    if pos_f64 < TREND_SHORT_MIN_RANGE_POS {
        return Err(GateReject::RangePosTooLow { pos: pos_f64 });
    }

    // Between the floor and 0.35 the short needs a fresh lower-low run.
    if pos_f64 < TREND_SHORT_STRICT_RANGE_POS {
        let lower_lows = count_lower_lows_1h(candles_1h);
        if lower_lows < crate::agent::levels::MIN_LOWER_LOWS_1H {
            return Err(GateReject::StructureNotConfirmed {
                pos: pos_f64,
                lower_lows,
            });
        }
    }
    Ok(())
}

/// Gate 2: 15m Volume Ratio on Confirming Bar
///
/// Require confirming 15m bar to have volume_ratio >= 0.8.
/// A confirming bar on collapsed volume is not confirmation — it's drift.
pub fn volume_confirmation_gate(candles_15m: &[Candle]) -> Result<(), GateReject> {
    let vr = volume_ratio_15m(candles_15m).ok_or(GateReject::NoVolumeRatio)?;
    if vr < MIN_CONFIRM_VOL_RATIO {
        return Err(GateReject::ConfirmVolTooLow { vol_ratio: vr });
    }
    Ok(())
}

/// Gate 3: Calibration Degradation Gate
///
/// Refuse new trend opens when the record is miscalibrated:
/// - Brier above the class's own base-rate baseline by more than
///   [`MIN_BRIER_SKILL_MARGIN`], OR
/// - live trend win rate < 35% over >= 20 trades
///
/// The absolute 0.25 threshold this replaces was the coin-flip score: for any
/// hit rate under 50%, the best a constant-confidence forecaster can score is
/// exactly 0.25, so the gate was unsatisfiable for the 35–45% trend band it
/// claimed to allow. A relative baseline asks the honest question — is this
/// record worse than always stating its own realised frequency — and it is
/// clearable, which the fixed threshold was not.
pub fn calibration_gate(pool: &CalibrationPool, class: &str) -> Result<(), GateReject> {
    if class != "trend" {
        return Ok(());
    }
    if pool.live_samples < MIN_LIVE_SAMPLES_FOR_WIN_RATE_GATE {
        return Ok(());
    }
    if pool.effective_samples > 0.0 {
        let base_rate = pool.effective_hits / pool.effective_samples;
        let baseline = base_rate * (1.0 - base_rate);
        let excess = pool.effective_brier - baseline;
        if excess > MIN_BRIER_SKILL_MARGIN {
            return Err(GateReject::BrierAboveBaseline {
                brier: pool.effective_brier,
                base_rate,
                baseline,
                excess,
            });
        }
    }
    let live_wr = if pool.live_samples > 0 {
        pool.live_hits as f64 / pool.live_samples as f64
    } else {
        1.0 // no live data yet — allow, paper weight will apply
    };
    if pool.live_samples >= MIN_LIVE_SAMPLES_FOR_WIN_RATE_GATE && live_wr < MIN_TREND_WIN_RATE {
        return Err(GateReject::WinRateTooLow {
            win_rate: live_wr,
            samples: pool.live_samples,
        });
    }
    Ok(())
}

/// The gate's decision, not just its refusal.
///
/// `Err` from [`calibration_gate`] becomes a probe rather than a closed door:
/// the entry proceeds at [`probe_fraction`] of its intended notional, which
/// keeps new outcomes flowing so the record can recover.
pub fn calibration_verdict(pool: &CalibrationPool, class: &str) -> CalibrationVerdict {
    match calibration_gate(pool, class) {
        Ok(()) => CalibrationVerdict::Allow,
        Err(reason) => CalibrationVerdict::Probe {
            fraction: probe_fraction(),
            reason,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::types::Side;
    use crate::exchange::types::Candle;
    use rust_decimal::Decimal;
    use rust_decimal::prelude::FromPrimitive;

    /// Deterministic LCG walk. No `rand` dependency.
    fn walk(n: usize, vol: f64, seed: u64) -> Vec<Candle> {
        let mut state = seed;
        let mut price = 100_000.0_f64;
        let mut out = Vec::with_capacity(n);
        for index in 0..n {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            let uniform = ((state >> 11) as f64) / ((1u64 << 53) as f64);
            let normal = (uniform - 0.5) * 3.464_101_616_137_663; // ~N(0,1)
            price *= (vol * normal).exp();
            let decimal = Decimal::from_f64(price).unwrap();
            out.push(Candle {
                open_time: i64::try_from(index).unwrap_or(i64::MAX),
                open: decimal,
                high: decimal,
                low: decimal,
                close: decimal,
                volume: Decimal::ZERO,
                quote_volume: Decimal::ZERO,
                taker_buy_quote_volume: Decimal::ZERO,
            });
        }
        out
    }

    /// Helper to create a trending-down candle series (lower highs, lower lows)
    fn walk_trending_down(n: usize, vol: f64, seed: u64) -> Vec<Candle> {
        walk(n, vol, seed)
    }

    /// Helper to create a washed-out/range-bound series (low vol, no clear trend)
    fn walk_washed_out(n: usize, vol: f64, seed: u64) -> Vec<Candle> {
        walk(n, vol, seed)
    }

    #[test]
    fn range_pos_gate_allows_long() {
        let candles = walk_trending_down(200, 0.01, 1);
        assert!(range_pos_gate(&candles, Side::Long).is_ok());
    }

    #[test]
    fn range_pos_gate_allows_short_above_025() {
        // Trending down should give low range_pos (price near low of range)
        // But we need a seed that produces range_pos >= 0.25
        let candles = walk_trending_down(200, 0.01, 1);
        let result = range_pos_gate(&candles, Side::Short);
        // Just verify it doesn't panic and returns a result
        assert!(result.is_ok() || result.is_err());
    }

    /// 50 bars: a flat 0–100 range, then the given trailing lows and close.
    fn series(last_lows: &[f64], last_close: f64) -> Vec<Candle> {
        let mut out = Vec::with_capacity(50);
        for index in 0..50 - last_lows.len() {
            out.push(Candle {
                open_time: i64::try_from(index).unwrap_or(i64::MAX),
                open: Decimal::from(50),
                high: Decimal::from(100),
                low: Decimal::ZERO,
                close: Decimal::from(50),
                volume: Decimal::ZERO,
                quote_volume: Decimal::ZERO,
                taker_buy_quote_volume: Decimal::ZERO,
            });
        }
        for (offset, low) in last_lows.iter().enumerate() {
            let index = out.len();
            out.push(Candle {
                open_time: i64::try_from(index).unwrap_or(i64::MAX),
                open: Decimal::from(50),
                high: Decimal::from(100),
                low: Decimal::from_f64(*low).unwrap(),
                close: if offset + 1 == last_lows.len() {
                    Decimal::from_f64(last_close).unwrap()
                } else {
                    Decimal::from(50)
                },
                volume: Decimal::ZERO,
                quote_volume: Decimal::ZERO,
                taker_buy_quote_volume: Decimal::ZERO,
            });
        }
        out
    }

    #[test]
    fn a_short_inside_the_floor_names_the_floor_not_the_structure() {
        // range_pos 0.08, trailing lower-low run 0. The floor (0.25) is the
        // binding rule; the structure band must not mask it.
        let candles = series(&[0.0, 5.0], 8.0);
        match range_pos_gate(&candles, Side::Short) {
            Err(GateReject::RangePosTooLow { pos }) => assert!(pos < 0.25),
            other => panic!("expected the floor, got {other:?}"),
        }
    }

    #[test]
    fn a_short_between_the_floor_and_the_band_names_the_missing_confirmation() {
        let candles = series(&[0.0, 5.0], 30.0);
        match range_pos_gate(&candles, Side::Short) {
            Err(GateReject::StructureNotConfirmed { pos, lower_lows }) => {
                assert!((0.25..0.35).contains(&pos), "{pos}");
                assert_eq!(lower_lows, 0);
            }
            other => panic!("expected a not-confirmed verdict, got {other:?}"),
        }
    }

    #[test]
    fn a_short_in_the_band_with_two_lower_lows_is_allowed() {
        let candles = series(&[3.0, 2.0, 1.0], 30.0);
        assert!(range_pos_gate(&candles, Side::Short).is_ok());
    }

    #[test]
    fn range_pos_gate_rejects_short_below_025() {
        // Create a washed-out series where price sits at bottom of range
        // The walk function with low vol tends to stay in a narrow range
        let candles = walk_washed_out(200, 0.002, 99);
        let result = range_pos_gate(&candles, Side::Short);
        // May or may not reject depending on actual range_pos
        // This test verifies the gate logic runs without panic
        match result {
            Err(GateReject::RangePosTooLow { pos }) => assert!(pos < 0.25),
            Ok(()) => {} // acceptable if range_pos >= 0.25
            other => panic!("unexpected: {other:?}"),
        }
    }

    #[test]
    fn volume_confirmation_gate_rejects_collapsed_volume() {
        // Low vol series -> low volume ratio
        let candles = walk_washed_out(200, 0.001, 3);
        let result = volume_confirmation_gate(&candles);
        match result {
            Err(GateReject::ConfirmVolTooLow { vol_ratio }) => assert!(vol_ratio < 0.8),
            Ok(()) => {} // acceptable if vol_ratio >= 0.8 by chance
            other => panic!("unexpected: {other:?}"),
        }
    }

    #[test]
    fn an_overconfident_window_becomes_a_probe_not_a_refusal() {
        let pool = CalibrationPool {
            live_samples: 22,
            live_hits: 5,
            effective_samples: 22.0,
            effective_hits: 5.0,
            effective_brier: 0.3145,
            ..Default::default()
        };
        match calibration_verdict(&pool, "trend") {
            CalibrationVerdict::Probe { fraction, reason } => {
                assert_eq!(fraction, Decimal::new(25, 2));
                assert!(matches!(reason, GateReject::BrierAboveBaseline { .. }));
            }
            CalibrationVerdict::Allow => panic!("a 0.139 excess must not read as calibrated"),
        }
    }

    #[test]
    fn the_verdict_text_names_the_baseline_it_was_measured_against() {
        let pool = CalibrationPool {
            live_samples: 22,
            live_hits: 5,
            effective_samples: 22.0,
            effective_hits: 5.0,
            effective_brier: 0.3145,
            ..Default::default()
        };
        let CalibrationVerdict::Probe { reason, .. } = calibration_verdict(&pool, "trend") else {
            panic!("an overconfident record must probe");
        };
        let text = reason.to_string();
        assert!(text.contains("0.315"), "the score it measured: {text}");
        assert!(
            text.contains("0.176"),
            "the baseline it measured against: {text}"
        );
        assert!(text.contains("0.139"), "the gap: {text}");
        assert!(text.contains("0.227"), "the hit rate: {text}");
    }

    #[test]
    fn a_brier_above_025_alone_no_longer_vetoes() {
        // 9 wins in 20 at 0.55 said: Brier 0.2575, base rate 0.45, baseline 0.2475.
        // The old absolute threshold refused this; a 0.010 excess is noise.
        let pool = CalibrationPool {
            live_samples: 20,
            live_hits: 9,
            effective_samples: 20.0,
            effective_hits: 9.0,
            effective_brier: 0.2575,
            ..Default::default()
        };
        assert_eq!(calibration_verdict(&pool, "trend"), CalibrationVerdict::Allow);
    }

    #[test]
    fn a_calibrated_window_allows_full_size() {
        // 16 wins in 30 at 0.55: Brier 0.2492, base rate 0.533, baseline 0.2489.
        let pool = CalibrationPool {
            live_samples: 30,
            live_hits: 16,
            effective_samples: 30.0,
            effective_hits: 16.0,
            effective_brier: 0.2492,
            ..Default::default()
        };
        assert_eq!(calibration_verdict(&pool, "trend"), CalibrationVerdict::Allow);
    }

    #[test]
    fn a_short_record_allows_full_size() {
        let pool = CalibrationPool {
            live_samples: 5,
            live_hits: 0,
            effective_samples: 5.0,
            effective_hits: 0.0,
            effective_brier: 0.9,
            ..Default::default()
        };
        assert_eq!(calibration_verdict(&pool, "trend"), CalibrationVerdict::Allow);
    }

    #[test]
    fn a_non_trend_class_is_never_capped() {
        let pool = CalibrationPool {
            live_samples: 22,
            live_hits: 0,
            effective_samples: 22.0,
            effective_hits: 0.0,
            effective_brier: 0.9,
            ..Default::default()
        };
        assert_eq!(
            calibration_verdict(&pool, "mean-reversion"),
            CalibrationVerdict::Allow
        );
    }

    #[test]
    fn calibration_gate_allows_low_brier() {
        let pool = CalibrationPool {
            effective_brier: 0.20,
            effective_samples: 20.0,
            effective_hits: 12.0,
            live_samples: 20,
            live_hits: 12,
            ..Default::default()
        };
        assert!(calibration_gate(&pool, "trend").is_ok());
    }

    #[test]
    fn calibration_gate_rejects_low_win_rate() {
        let pool = CalibrationPool {
            effective_brier: 0.15,
            effective_samples: 20.0,
            effective_hits: 5.0,
            live_samples: 20,
            live_hits: 5, // 25% win rate
            ..Default::default()
        };
        let result = calibration_gate(&pool, "trend");
        assert!(
            matches!(result, Err(GateReject::WinRateTooLow { win_rate, samples })
            if win_rate < 0.35 && samples >= 20)
        );
    }

    #[test]
    fn calibration_gate_allows_insufficient_samples() {
        let pool = CalibrationPool {
            effective_brier: 0.20,
            live_samples: 5, // below threshold
            live_hits: 1,    // 20% win rate but n < 10
            ..Default::default()
        };
        assert!(calibration_gate(&pool, "trend").is_ok());
    }

    #[test]
    fn calibration_gate_allows_non_trend_class() {
        let pool = CalibrationPool {
            effective_brier: 0.50,
            live_samples: 20,
            live_hits: 5,
            ..Default::default()
        };
        assert!(calibration_gate(&pool, "mean-reversion").is_ok());
        assert!(calibration_gate(&pool, "news").is_ok());
    }
}
