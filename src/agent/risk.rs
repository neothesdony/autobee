//! Risk at the stop.
//!
//! The Queen names a stop on every open and add. The loss the stop implies is
//! a function of the distance to the stop and the notional, not of leverage:
//! leverage only changes the margin posted. This is the number the risk cap
//! is applied to.

use rust_decimal::Decimal;

use crate::agent::types::Side;

/// The account state a physical check needs to price risk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RiskContext {
    /// Current account equity. A zero equity disables the percentage check.
    pub equity: Decimal,
    /// Current mark for the intent's coin. Zero means the engine cannot price
    /// the entry, which the physical layer treats as a bad intent.
    pub mark: Decimal,
    /// The maximum loss from entry to stop, as a fraction of equity.
    pub max_risk_pct: Decimal,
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
