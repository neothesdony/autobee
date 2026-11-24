//! Deterministic policy for a `hold` that changes a position's protection.
//! The Queen may tighten or add protection; she may not widen it or put a
//! level on the wrong side of the mark. No model judgment lives here.

use std::sync::Arc;

use rust_decimal::Decimal;
use tokio::sync::RwLock;

use crate::agent::memory::Memory;
use crate::alerts;
use crate::events::EventBus;
use crate::exchange::types::{Executor, Side};
use crate::ledger::{Ledger, Position};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProtectionReject {
    MarkMissing,
    MarkStale,
    WrongSide,
    WidensRisk,
    TakeProfitWrongSide,
    /// The proposed stop sits inside the distance floor. A stop at the mark
    /// is a market close with extra steps, so the floor is what makes "the
    /// stop and target own the exit" a property of the engine rather than a
    /// prompt instruction.
    StopTooClose,
    /// The proposed target sits inside the distance floor: a target one tick
    /// from the mark would fire immediately and take the trade out early.
    TakeProfitTooClose,
}

impl ProtectionReject {
    pub fn code(self) -> &'static str {
        match self {
            Self::MarkMissing => "protection_mark_missing",
            Self::MarkStale => "protection_mark_stale",
            Self::WrongSide => "protection_wrong_side",
            Self::WidensRisk => "protection_widens_risk",
            Self::TakeProfitWrongSide => "protection_take_profit_wrong_side",
            Self::StopTooClose => "protection_stop_too_close",
            Self::TakeProfitTooClose => "protection_take_profit_too_close",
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
/// `min_distance` is the protection floor in price units: a stop or target
/// proposed inside it is refused. `0` disables the floor.
#[allow(clippy::too_many_arguments)]
pub fn check(
    position: &Position,
    mark: Option<Decimal>,
    mark_age_secs: u64,
    max_mark_age_secs: u64,
    proposed_stop: Option<Decimal>,
    proposed_take_profit: Option<Decimal>,
    allow_widen: bool,
    min_distance: Decimal,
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
        if min_distance > Decimal::ZERO {
            let too_close = match position.side {
                Side::Long => stop > mark - min_distance,
                Side::Short => stop < mark + min_distance,
            };
            if too_close {
                return ProtectionDecision::Reject(ProtectionReject::StopTooClose);
            }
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
        if min_distance > Decimal::ZERO {
            let too_close = match position.side {
                Side::Long => take_profit < mark + min_distance,
                Side::Short => take_profit > mark - min_distance,
            };
            if too_close {
                return ProtectionDecision::Reject(ProtectionReject::TakeProfitTooClose);
            }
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

// ---------------------------------------------------------------------------
// The venue-protection seam
// ---------------------------------------------------------------------------

/// The seam between the book and the venue's resting protective orders. One
/// implementation per side of the line: the venue adapter pushes the book's
/// intent to the exchange; anything without a venue (paper, tests) decides
/// what a "sync" means there. The book never talks to the venue directly.
#[async_trait::async_trait]
pub trait VenueProtection: Send + Sync {
    /// Push the engine's protection for one symbol to the venue. A failure
    /// is journalled, broadcast and alerted by the adapter — never silent.
    async fn sync(&self, symbol: &str);
}

/// The venue adapter. Every call replaces the symbol's resting protective
/// orders, so an add, a trim, a close and a stop update all converge here.
/// Paper has no venue orders: the guard is the only exit authority there,
/// and this adapter no-ops.
pub struct VenueProtectionSync {
    exec: Arc<dyn Executor>,
    ledger: Arc<RwLock<Ledger>>,
    memory: Arc<Memory>,
    bus: EventBus,
}

impl VenueProtectionSync {
    pub fn new(
        exec: Arc<dyn Executor>,
        ledger: Arc<RwLock<Ledger>>,
        memory: Arc<Memory>,
        bus: EventBus,
    ) -> Self {
        Self {
            exec,
            ledger,
            memory,
            bus,
        }
    }
}

#[async_trait::async_trait]
impl VenueProtection for VenueProtectionSync {
    async fn sync(&self, symbol: &str) {
        if !self.exec.has_venue() {
            tracing::debug!(symbol, "venue protection skipped: paper book");
            return;
        }
        let (side, qty, stop, take_profit) = {
            let ledger = self.ledger.read().await;
            match ledger.positions.get(symbol) {
                Some(pos) => (pos.side, pos.qty.abs(), pos.stop_px, pos.take_profit_px),
                None => (Side::Long, Decimal::ZERO, None, None),
            }
        };
        tracing::debug!(
            symbol,
            ?side,
            qty = %qty,
            stop = ?stop,
            take_profit = ?take_profit,
            "syncing venue protection"
        );
        if let Err(err) = self
            .exec
            .sync_protection(symbol, side, qty, stop, take_profit)
            .await
        {
            tracing::debug!(symbol, error = %err, "venue protection sync failed");
            let text = format!("protection not synced for {symbol}: {err}");
            let _ = self
                .memory
                .append_journal("protection", Some(symbol), &text, "", None);
            self.bus.publish(
                "protection",
                serde_json::json!({ "symbol": symbol, "error": err.to_string() }),
            );
            alerts::send(format!("autobees: {text}"));
        }
    }
}

#[cfg(test)]
#[derive(Default)]
pub struct CountingProtection {
    pub synced: std::sync::Mutex<Vec<String>>,
}

#[cfg(test)]
#[async_trait::async_trait]
impl VenueProtection for CountingProtection {
    async fn sync(&self, symbol: &str) {
        self.synced.lock().unwrap().push(symbol.to_string());
    }
}
