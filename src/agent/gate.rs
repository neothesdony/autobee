//! The calibration cap — the one post-choice rule that touches trend risk.
//!
//! Every structure reading (range position, lower lows, volume, reclaim,
//! setup) stays on the Queen's card and is hers to interpret. This module
//! keeps only the owner's risk rule: a miscalibrated record caps a new trend
//! open at a fraction of its size and refuses an add. The cap is a sizing
//! decision, not an opinion about the setup; a clean record returns `Allow`
//! and the Queen's size stands.

use crate::agent::memory::CalibrationPool;
use rust_decimal::Decimal;
use thiserror::Error;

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

/// Minimum live samples before the win-rate check activates.
/// Binomial proportion CI needs n≥20-30 for statistical significance.
pub const MIN_LIVE_SAMPLES_FOR_WIN_RATE_GATE: i64 = 20;

/// Why the calibration record no longer supports a full trend size.
#[derive(Debug, Clone, PartialEq, Error)]
pub enum GateReject {
    #[error("Brier {brier:.3} is {excess:.3} above the {baseline:.3} base-rate baseline (hit rate {base_rate:.3}, margin 0.050) — confidence uncalibrated")]
    BrierAboveBaseline {
        brier: f64,
        base_rate: f64,
        baseline: f64,
        excess: f64,
    },
    #[error("live trend win rate {win_rate:.2} < 35% over {samples} trades")]
    WinRateTooLow { win_rate: f64, samples: i64 },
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

/// Whether the record supports a full trend size.
///
/// - Brier above the class's own base-rate baseline by more than
///   [`MIN_BRIER_SKILL_MARGIN`], OR
/// - live trend win rate < 35% over >= 20 trades
///
/// The absolute 0.25 threshold this replaced was the coin-flip score: for any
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
    use rust_decimal::Decimal;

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
            live_hits: 1,    // 20% win rate but n < 20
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
