//! Regime detection: a pure vote over the tape, no I/O.
//!
//! A coin is a bear cell when the 1h EMA20 slope is negative and price sits
//! in the lower half of its 1h range — v40's invalidation #1 test. The
//! regime flips to Bear when at least `BEAR_CELL_THRESHOLD` coins are bear
//! cells; otherwise it is Bull. Missing readings never count.

use crate::agent::levels::{BodyRegime, GATE_BLOCK_FENCE, GateParams};
use crate::agent::playbook_review::TapeRow;

/// The regime the vote lands on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Regime {
    #[default]
    Bull,
    Bear,
}

impl std::fmt::Display for Regime {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Regime::Bull => write!(f, "bull"),
            Regime::Bear => write!(f, "bear"),
        }
    }
}

/// A coin is a bear cell when the 1h EMA20 slope is negative and price sits
/// in the lower half of its 1h range — v40's invalidation #1 test.
fn is_bear_cell(row: &TapeRow) -> bool {
    row.slope_1h_pct.is_some_and(|slope| slope < -0.05)
        && row.range_1h.is_some_and(|range| range < 0.5)
}

/// How many coins must be bear cells for the vote to flip to Bear.
const BEAR_CELL_THRESHOLD: usize = 3;

/// Vote over the tape. Returns (regime, bear_cell_count, total_coins_with_readings).
/// Missing readings never count.
pub fn regime_vote(tape: &[TapeRow]) -> (Regime, usize, usize) {
    let mut bear = 0usize;
    let mut total = 0usize;
    for row in tape {
        if row.slope_1h_pct.is_some() || row.range_1h.is_some() {
            total += 1;
        }
        if is_bear_cell(row) {
            bear += 1;
        }
    }
    let regime = if bear >= BEAR_CELL_THRESHOLD {
        Regime::Bear
    } else {
        Regime::Bull
    };
    (regime, bear, total)
}

/// 24-hour sustained dwell state for a regime vote.
///
/// The flip only fires when the vote has held the same regime for
/// `dwell_hours` continuous hours. A bounce day resets the clock.
#[derive(Debug, Clone)]
pub struct RegimeDwell {
    pub regime: Regime,
    pub entered_at: i64,
    pub confirmed_at: Option<i64>,
    dwell_hours: i64,
}

impl RegimeDwell {
    pub fn new(regime: Regime, now_ms: i64) -> Self {
        Self {
            regime,
            entered_at: now_ms,
            confirmed_at: None,
            dwell_hours: 24,
        }
    }

    /// Update with the latest vote. Returns true when dwell just became satisfied.
    pub fn update(&mut self, vote: Regime, now_ms: i64) -> bool {
        if vote != self.regime {
            self.regime = vote;
            self.entered_at = now_ms;
            self.confirmed_at = None;
            return false;
        }
        if self.confirmed_at.is_some() {
            return false;
        }
        let ms = self.dwell_hours * 3_600_000;
        if now_ms - self.entered_at >= ms {
            self.confirmed_at = Some(now_ms);
            return true;
        }
        false
    }

    /// True when dwell is satisfied and this regime differs from `active`.
    pub fn is_eligible_for(&self, active: Regime) -> bool {
        self.confirmed_at.is_some() && self.regime != active
    }
}

/// Max ratio the candidate envelope may differ from the active book's envelope.
const ENV_BAND: f64 = 2.0;

/// Does `candidate` fall within the active book's risk envelope?
///
/// Returns `Ok(())` when the auto-flip may adopt the candidate; `Err(reason)`
/// when refused.
pub fn envelope_guard(
    active: &GateParams,
    candidate: &GateParams,
    candidate_regime: BodyRegime,
    active_regime: BodyRegime,
) -> Result<(), String> {
    if candidate_regime != active_regime {
        return Err(format!(
            "regime mismatch: candidate is {candidate_regime:?}, active is {active_regime:?}"
        ));
    }
    let lo = active.leverage / ENV_BAND;
    let hi = active.leverage * ENV_BAND;
    if candidate.leverage < lo || candidate.leverage > hi {
        return Err(format!(
            "leverage {} outside band [{lo:.1}, {hi:.1}] of active {}",
            candidate.leverage, active.leverage
        ));
    }
    let lo = active.target_r / ENV_BAND;
    let hi = active.target_r * ENV_BAND;
    if candidate.target_r < lo || candidate.target_r > hi {
        return Err(format!(
            "target_r {} outside band [{lo:.1}, {hi:.1}] of active {}",
            candidate.target_r, active.target_r
        ));
    }
    Ok(())
}

/// True when the body's front matter explicitly declares both risk keys.
pub fn declares_risk_envelope(body: &str) -> bool {
    let block = body
        .trim_start()
        .strip_prefix(GATE_BLOCK_FENCE)
        .and_then(|rest| rest.strip_prefix('\n'))
        .and_then(|rest| rest.find(GATE_BLOCK_FENCE).map(|end| &rest[..end]))
        .unwrap_or("");
    block
        .lines()
        .any(|l| l.trim().starts_with("risk.leverage:"))
        && block
            .lines()
            .any(|l| l.trim().starts_with("risk.target_r:"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::playbook_review::TapeRow;

    fn row(slope: Option<f64>, range: Option<f64>) -> TapeRow {
        TapeRow {
            coin: "X".to_string(),
            last_completed_1h_close: 100.0,
            rsi_1h: None,
            vs_ema_1h_pct: None,
            slope_1h_pct: slope,
            range_1h: range,
            vs_ema_15m_pct: None,
            higher_lows_15m: 0,
            volume_ratio_15m: 0.0,
            volume_ratio_bars: 10,
            rsi_15m: None,
            atr_15m_pct: None,
            rsi_5m: None,
            vs_ema_5m_pct: None,
            volume_ratio_5m: 0.0,
            atr_5m_pct: None,
            rsi_1m: None,
            vs_ema_1m_pct: None,
            volume_ratio_1m: 0.0,
            funding: None,
        }
    }

    #[test]
    fn bear_cells_flip_to_bear() {
        let tape = vec![
            row(Some(-0.10), Some(0.2)),
            row(Some(-0.06), Some(0.4)),
            row(Some(-0.055), Some(0.1)),
            row(Some(0.10), Some(0.2)),
        ];
        let (regime, count, total) = regime_vote(&tape);
        assert_eq!(regime, Regime::Bear);
        assert_eq!(count, 3);
        assert_eq!(total, 4);
    }

    #[test]
    fn fewer_than_threshold_stays_bull() {
        let tape = vec![row(Some(-0.10), Some(0.2)), row(Some(0.10), Some(0.2))];
        let (regime, count, _total) = regime_vote(&tape);
        assert_eq!(regime, Regime::Bull);
        assert_eq!(count, 1);
    }

    #[test]
    fn missing_readings_never_count() {
        let tape = vec![row(None, None), row(None, None)];
        let (regime, _count, total) = regime_vote(&tape);
        assert_eq!(regime, Regime::Bull);
        assert_eq!(total, 0);
    }

    #[test]
    fn slope_ok_but_range_high_is_not_a_bear_cell() {
        let tape = vec![row(Some(-0.10), Some(0.9))];
        let (regime, count, _total) = regime_vote(&tape);
        assert_eq!(regime, Regime::Bull);
        assert_eq!(count, 0);
    }

    #[test]
    fn exactly_threshold_flips() {
        let tape = vec![
            row(Some(-0.06), Some(0.2)),
            row(Some(-0.06), Some(0.2)),
            row(Some(-0.06), Some(0.2)),
        ];
        let (regime, count, _total) = regime_vote(&tape);
        assert_eq!(regime, Regime::Bear);
        assert_eq!(count, 3);
    }

    #[test]
    fn dwell_confirms_after_24h() {
        let mut dwell = RegimeDwell::new(Regime::Bear, 0);
        assert!(!dwell.update(Regime::Bear, 0));
        assert!(!dwell.update(Regime::Bear, 23 * 3_600_000));
        assert!(dwell.update(Regime::Bear, 24 * 3_600_000));
        assert_eq!(dwell.confirmed_at, Some(24 * 3_600_000));
    }

    #[test]
    fn bounce_day_does_not_confirm() {
        let mut dwell = RegimeDwell::new(Regime::Bull, 0);
        dwell.update(Regime::Bull, 0);
        dwell.update(Regime::Bear, 12 * 3_600_000);
        assert!(!dwell.update(Regime::Bear, 24 * 3_600_000));
        assert_eq!(dwell.confirmed_at, None);
        dwell.update(Regime::Bull, 36 * 3_600_000);
        assert_eq!(dwell.regime, Regime::Bull);
        assert_eq!(dwell.confirmed_at, None);
    }

    #[test]
    fn confirmed_stays_until_vote_flips_back() {
        let mut dwell = RegimeDwell::new(Regime::Bear, 0);
        dwell.update(Regime::Bear, 0);
        assert!(dwell.update(Regime::Bear, 24 * 3_600_000));
        assert!(!dwell.update(Regime::Bear, 48 * 3_600_000));
        assert_eq!(dwell.confirmed_at, Some(24 * 3_600_000));
    }

    #[test]
    fn eligible_when_confirmed_and_differs_from_active() {
        let mut dwell = RegimeDwell::new(Regime::Bear, 0);
        dwell.update(Regime::Bear, 0);
        assert!(dwell.update(Regime::Bear, 24 * 3_600_000));
        assert!(dwell.is_eligible_for(Regime::Bull));
        assert!(!dwell.is_eligible_for(Regime::Bear));
    }

    #[test]
    fn matching_envelope_passes() {
        let active = GateParams {
            leverage: 3.0,
            target_r: 4.0,
            ..Default::default()
        };
        let cand = GateParams {
            leverage: 3.0,
            target_r: 4.0,
            ..Default::default()
        };
        assert!(envelope_guard(&active, &cand, BodyRegime::Bear, BodyRegime::Bear).is_ok());
    }

    #[test]
    fn candidate_within_band_passes() {
        let active = GateParams {
            leverage: 3.0,
            target_r: 4.0,
            ..Default::default()
        };
        let cand = GateParams {
            leverage: 5.0,
            target_r: 6.0,
            ..Default::default()
        };
        assert!(envelope_guard(&active, &cand, BodyRegime::Bear, BodyRegime::Bear).is_ok());
    }

    #[test]
    fn over_leverage_refused() {
        let active = GateParams {
            leverage: 3.0,
            target_r: 4.0,
            ..Default::default()
        };
        let cand = GateParams {
            leverage: 10.0,
            target_r: 4.0,
            ..Default::default()
        };
        let err = envelope_guard(&active, &cand, BodyRegime::Bear, BodyRegime::Bear).unwrap_err();
        assert!(err.contains("leverage"));
    }

    #[test]
    fn over_target_r_refused() {
        let active = GateParams {
            leverage: 3.0,
            target_r: 4.0,
            ..Default::default()
        };
        let cand = GateParams {
            leverage: 3.0,
            target_r: 100.0,
            ..Default::default()
        };
        let err = envelope_guard(&active, &cand, BodyRegime::Bear, BodyRegime::Bear).unwrap_err();
        assert!(err.contains("target_r"));
    }

    #[test]
    fn regime_mismatch_refused() {
        let active = GateParams::default();
        let cand = GateParams::default();
        let err = envelope_guard(&active, &cand, BodyRegime::Bear, BodyRegime::Bull).unwrap_err();
        assert!(err.contains("regime"));
    }

    #[test]
    fn declares_risk_envelope_detects_both_keys() {
        let body = "---\nrisk.leverage: 3.0\nrisk.target_r: 4.0\n---\n";
        assert!(declares_risk_envelope(body));
    }

    #[test]
    fn declares_risk_envelope_missing_one_key() {
        let body = "---\nrisk.leverage: 3.0\n---\n";
        assert!(!declares_risk_envelope(body));
        let body = "---\nrisk.target_r: 4.0\n---\n";
        assert!(!declares_risk_envelope(body));
    }

    #[test]
    fn declares_risk_envelope_none() {
        assert!(!declares_risk_envelope(
            "---\nselection.volume_bars: 10\n---\n"
        ));
    }
}
