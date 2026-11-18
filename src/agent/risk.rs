//! Risk at the stop.
//!
//! The Queen names a stop on every open and add. The loss the stop implies is
//! a function of the distance to the stop and the notional, not of leverage:
//! leverage only changes the margin posted. The engine prices that loss but
//! does not cap it as a share of equity; sizing is the Queen's decision.

use rust_decimal::Decimal;
use rust_decimal::prelude::ToPrimitive;

use crate::agent::types::Side;

/// The round-trip cost as a fraction of the stop below which an entry is
/// refused.
///
/// A ratio of `1.0` means the loss at the stop only just pays the round trip.
/// Below it the trade cannot pay for itself at all, which is arithmetic, not
/// an opinion about the setup. A ratio above the configured
/// `cost_ratio_max` (0.35 in production) is a **card warning** now: the
/// recommendation card says `cost 0.80R of the stop` and the Queen decides.
pub const COST_RATIO_FLOOR: f64 = 1.0;

/// The state a physical check needs to price risk.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RiskContext {
    /// Current mark for the intent's coin. Zero means the engine cannot price
    /// the entry, which the physical layer treats as a bad intent.
    pub mark: Decimal,
    /// The existing position's notional at the current mark. `Some(0)` for a
    /// coin not held; `None` when it is held without a stop, which refuses new
    /// risk on it rather than pricing an unprotected position. An entry re-arms
    /// the whole position at its own stop, so the cap is checked on the
    /// enlarged notional at that stop, not on the entry alone.
    pub position_notional: Option<Decimal>,
    /// The ratio the recommendation card warns at. The card reports a measure
    /// above it; the physical layer refuses only below
    /// [`COST_RATIO_FLOOR`].
    pub cost_ratio_max: Decimal,
    /// Taker fee per side, in basis points.
    pub taker_bps: f64,
    /// Assumed slippage per side, in basis points.
    pub slip_bps: f64,
    /// Funding accrued over the intended hold, in basis points.
    pub funding_bps: f64,
}

/// The loss from entry to the stop, in quote currency.
///
/// `notional / mark` is the base quantity; times the price distance is the
/// loss. Returns `None` when the inputs cannot describe a real stop: a
/// non-positive notional or mark, or a stop on the wrong side of the mark.
pub fn risk_at_stop(
    notional: Decimal,
    mark: Decimal,
    stop: Decimal,
    side: Side,
) -> Option<Decimal> {
    if notional <= Decimal::ZERO || mark <= Decimal::ZERO {
        return None;
    }
    let distance = match side {
        Side::Long if stop < mark => mark - stop,
        Side::Short if stop > mark => stop - mark,
        _ => return None,
    };
    Some(distance / mark * notional)
}

/// Round-trip cost as a fraction of the distance to the stop.
///
/// `None` means reject: zero entry, wrong-side stop, or a non-finite input.
/// The cost is `2 * (taker + slippage) + funding`, so a stop closer than
/// about four times the round trip cannot pay for itself.
#[must_use]
pub fn cost_ratio(
    entry: Decimal,
    stop: Decimal,
    is_long: bool,
    taker_bps: f64,
    slip_bps: f64,
    funding_bps: f64,
) -> Option<f64> {
    if entry.is_zero() {
        return None;
    }
    if !(taker_bps.is_finite()
        && taker_bps >= 0.0
        && slip_bps.is_finite()
        && slip_bps >= 0.0
        && funding_bps.is_finite())
    {
        return None;
    }
    let ok = if is_long { stop < entry } else { stop > entry };
    if !ok {
        return None;
    }
    let risk_bp = ((entry - stop).abs() / entry).to_f64()? * 10_000.0;
    if risk_bp <= 0.0 {
        return None;
    }
    let total = 2.0 * (taker_bps + slip_bps) + funding_bps;
    let ratio = (total / risk_bp).max(0.0);
    ratio.is_finite().then_some(ratio)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal::prelude::FromPrimitive;

    #[test]
    fn cost_ratio_refuses_a_tight_stop() {
        let e = Decimal::from(100_000);
        let stop = Decimal::from_f64(99_750.0).unwrap(); // 250 points = 25bp
        assert!(cost_ratio(e, stop, true, 5.0, 2.0, 1.0).unwrap() > 0.35);
    }

    #[test]
    fn cost_ratio_allows_a_wide_stop() {
        let e = Decimal::from(100_000);
        let half = Decimal::from_f64(99_500.0).unwrap(); // 500 points = 50bp -> 0.30
        let r = cost_ratio(e, half, true, 5.0, 2.0, 1.0).unwrap();
        assert!(r > 0.25 && r <= 0.35, "ratio={r}");
        let wide = Decimal::from_f64(99_000.0).unwrap(); // 1000 points = 100bp -> 0.15
        assert!(cost_ratio(e, wide, true, 5.0, 2.0, 1.0).unwrap() < 0.25);
    }

    #[test]
    fn cost_ratio_refuses_a_wrong_side_or_flat_stop() {
        let e = Decimal::from(100_000);
        assert!(cost_ratio(e, e, true, 5.0, 2.0, 1.0).is_none());
        assert!(cost_ratio(e, Decimal::from(100_100), true, 5.0, 2.0, 1.0).is_none());
        assert!(cost_ratio(e, Decimal::from(99_900), false, 5.0, 2.0, 1.0).is_none());
    }

    #[test]
    fn cost_ratio_refuses_nonsense_inputs() {
        let e = Decimal::from(100_000);
        let stop = Decimal::from(99_500);
        assert!(cost_ratio(Decimal::ZERO, stop, true, 5.0, 2.0, 1.0).is_none());
        assert!(cost_ratio(e, stop, true, -1.0, 2.0, 1.0).is_none());
        assert!(cost_ratio(e, stop, true, 5.0, f64::NAN, 1.0).is_none());
    }
}
