//! Deterministic exit authority. The guard closes any position whose stop is
//! breached, without consulting the model. It is the only code allowed to
//! place a close without a prior `QueenDecision`; everything it sends is a
//! full-position, reduce-only close on the exit side.

use std::collections::HashMap;
use std::sync::Arc;

use rust_decimal::Decimal;

use crate::exchange::types::{Executor, Fill, OrderReq, Side};
use crate::ledger::{Ledger, Position};

/// True when the mark has crossed the position's stop. A position without a
/// stop is never breached: the guard has no reflex to apply.
pub fn stop_breached(pos: &Position, mark: Decimal) -> bool {
    let Some(stop) = pos.stop_px else {
        return false;
    };
    if pos.qty.is_zero() {
        return false;
    }
    if pos.qty.is_sign_positive() {
        mark <= stop
    } else {
        mark >= stop
    }
}

/// The exit side is the opposite of the position's side: `apply_fill` adds on
/// a same-side fill, so a `Long` close must be sent as a `Short`.
pub fn exit_side(side: Side) -> Side {
    match side {
        Side::Long => Side::Short,
        Side::Short => Side::Long,
    }
}

/// A full-position reduce-only close. Sized from `entry`, so it equals the
/// venue's `position_size` and the reduce-only check can never reject it.
pub fn close_order(pos: &Position) -> OrderReq {
    OrderReq {
        symbol: pos.symbol.clone(),
        side: exit_side(pos.side),
        notional: pos.qty.abs() * pos.entry,
        leverage: pos.leverage,
        stop_px: None,
        take_profit_px: None,
        reduce_only: true,
    }
}

pub struct Guard {
    exec: Arc<dyn Executor>,
}

impl Guard {
    pub fn new(exec: Arc<dyn Executor>) -> Self {
        Self { exec }
    }

    /// Close every position whose stop is breached at the current mark.
    /// Returns the fills; the caller applies them to the ledger.
    pub async fn run(&self, ledger: &Ledger, marks: &HashMap<String, Decimal>) -> Vec<Fill> {
        let mut fills = Vec::new();
        for pos in ledger.positions.values() {
            let Some(mark) = marks.get(&pos.symbol).copied() else {
                continue;
            };
            if !stop_breached(pos, mark) {
                continue;
            }
            if let Ok(fill) = self.exec.place(close_order(pos)).await {
                fills.push(fill);
            }
        }
        fills
    }
}
