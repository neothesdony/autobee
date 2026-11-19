//! R-multiple arithmetic for the exit path.
//!
//! The quorum that used to live here counted worker votes. There are no
//! workers now: the card states the code's readings and the Queen owns the
//! side, so the only sizing this module still does is measuring a realised
//! move in units of the risk taken at entry.

use crate::agent::types::Action;
use crate::exchange::types::Side;
use crate::ledger::Position;
use rust_decimal::Decimal;

/// The realised move in units of the risk taken at open: profit divided by
/// the entry-to-stop distance. `None` when the position has no stop, the
/// stop is on the wrong side, or the risk is zero — there is no denominator.
#[must_use]
pub fn profit_r(pos: &Position, mark: Decimal) -> Option<Decimal> {
    let stop = pos.stop_px?;
    let entry = pos.entry;
    if entry.is_zero() {
        return None;
    }
    let (risk, moved) = match pos.side {
        Side::Long => (entry - stop, mark - entry),
        Side::Short => (stop - entry, entry - mark),
    };
    if risk <= Decimal::ZERO {
        return None;
    }
    Some(moved / risk)
}

/// True when a discretionary close would realise less than `min_profit_r`
/// and the position is not yet stale enough to force its way out.
///
/// Losses, trims, positions with no stop, and stale positions always pass.
/// A full-size trim is a close; `book::floor_veto` resolves that before
/// calling here, because the order builder clamps a trim up to the whole
/// position.
///
/// `held_hours` is hours, not bars: the only clock the engine has is wall
/// time, and the thesis records a timestamp.
#[must_use]
pub fn would_veto_close(
    pos: &Position,
    mark: Decimal,
    action: Action,
    min_profit_r: f64,
    held_hours: u64,
    stale_hours: u64,
) -> bool {
    if action != Action::Close {
        return false;
    }
    let Some(r) = profit_r(pos, mark) else {
        return false;
    };
    let min = Decimal::try_from(min_profit_r).unwrap_or(Decimal::ZERO);
    if r <= Decimal::ZERO || r >= min {
        return false;
    }
    // `0` means "no stale escape": the floor stands. Turning the floor off
    // is `AGENT_MIN_PROFIT_R=0`, which is the documented switch, not this one.
    if stale_hours > 0 && held_hours >= stale_hours {
        return false;
    }
    true
}
