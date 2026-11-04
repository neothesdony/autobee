//! Deterministic policy for a `hold` that changes a position's protection.
//! The Queen may tighten or add protection; she may not widen it or put a
//! level on the wrong side of the mark. No model judgment lives here.

use rust_decimal::Decimal;

use crate::exchange::types::Side;
use crate::ledger::Position;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProtectionReject {
    MarkMissing,
    MarkStale,
    WrongSide,
    WidensRisk,
    TakeProfitWrongSide,
}

impl ProtectionReject {
    pub fn code(self) -> &'static str {
        match self {
            Self::MarkMissing => "protection_mark_missing",
            Self::MarkStale => "protection_mark_stale",
            Self::WrongSide => "protection_wrong_side",
            Self::WidensRisk => "protection_widens_risk",
            Self::TakeProfitWrongSide => "protection_take_profit_wrong_side",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProtectionDecision {
    NoChange,
    Allow,
    Reject(ProtectionReject),
}

/// `max_mark_age_secs == 0` disables the age check (tests and paper).
pub fn check(
    position: &Position,
    mark: Option<Decimal>,
    mark_age_secs: u64,
    max_mark_age_secs: u64,
    proposed_stop: Option<Decimal>,
    proposed_take_profit: Option<Decimal>,
    allow_widen: bool,
) -> ProtectionDecision {
    if position.qty.is_zero() {
        return ProtectionDecision::NoChange;
    }
    if proposed_stop == position.stop_px && proposed_take_profit == position.take_profit_px {
        return ProtectionDecision::NoChange;
    }
    let Some(mark) = mark else {
        return ProtectionDecision::Reject(ProtectionReject::MarkMissing);
    };
    if max_mark_age_secs > 0 && mark_age_secs > max_mark_age_secs {
        return ProtectionDecision::Reject(ProtectionReject::MarkStale);
    }

    if let Some(stop) = proposed_stop {
        let correct_side = match position.side {
            Side::Long => stop < mark,
            Side::Short => stop > mark,
        };
        if !correct_side {
            return ProtectionDecision::Reject(ProtectionReject::WrongSide);
        }
        if !allow_widen {
            if let Some(old_stop) = position.stop_px {
                // A legacy stop on the wrong side is a broken level, not a
                // baseline to preserve: any correct stop is an improvement.
                let old_side_ok = match position.side {
                    Side::Long => old_stop < mark,
                    Side::Short => old_stop > mark,
                };
                if old_side_ok {
                    let old_risk = risk_per_unit(position.side, mark, old_stop);
                    let new_risk = risk_per_unit(position.side, mark, stop);
                    if new_risk > old_risk {
                        return ProtectionDecision::Reject(ProtectionReject::WidensRisk);
                    }
                }
            }
        }
    }

    if let Some(take_profit) = proposed_take_profit {
        let correct_side = match position.side {
            Side::Long => take_profit > mark,
            Side::Short => take_profit < mark,
        };
        if !correct_side {
            return ProtectionDecision::Reject(ProtectionReject::TakeProfitWrongSide);
        }
    }

    ProtectionDecision::Allow
}

fn risk_per_unit(side: Side, mark: Decimal, stop: Decimal) -> Decimal {
    match side {
        Side::Long => (mark - stop).max(Decimal::ZERO),
        Side::Short => (stop - mark).max(Decimal::ZERO),
    }
}
