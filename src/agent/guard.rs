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

/// True when the mark has reached the position's take profit. This is opt-in
/// (`Guard::with_take_profit`); the runtime leaves take profit to the Queen.
pub fn take_profit_reached(pos: &Position, mark: Decimal) -> bool {
    let Some(take_profit) = pos.take_profit_px else {
        return false;
    };
    if pos.qty.is_zero() {
        return false;
    }
    // A take profit on the wrong side of entry is not a target, it is a second
    // stop: with `mark >= take_profit` a long TP below entry would trip on the
    // very next scan and close the position at a loss. `physical_validate`
    // checks stops but not take profits on the open path, so the guard is the
    // last line and must check the side itself.
    if pos.qty.is_sign_positive() {
        take_profit > pos.entry && mark >= take_profit
    } else {
        take_profit < pos.entry && mark <= take_profit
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

/// A full-position reduce-only close at the current mark. Sizing from the
/// mark makes the simulated fill quantity exactly the position size, so a
/// paper stop can never flip the book into the opposite side.
///
/// The order carries the exact base quantity, not just a notional: a
/// notional-sized close is only correct at one price, and the venue fills at
/// its own price, which would leave a dust position that re-triggers this
/// same guard on the next tick.
pub fn close_order(pos: &Position, mark: Decimal, client_order_id: String) -> OrderReq {
    OrderReq {
        symbol: pos.symbol.clone(),
        side: exit_side(pos.side),
        notional: pos.qty.abs() * mark,
        qty: pos.qty.abs(),
        leverage: pos.leverage,
        client_order_id: Some(client_order_id),
        stop_px: None,
        take_profit_px: None,
        reduce_only: true,
    }
}

/// The venue-side idempotency key for a guard close.
///
/// A stop-breach close has no decision id to borrow, but a timed-out close is
/// still an order that may have filled. `abg` + at most 16 symbol characters +
/// 13 milliseconds is under the venue's 36-character limit.
fn guard_close_id(symbol: &str) -> String {
    format!(
        "abg{}{}",
        &symbol[..symbol.len().min(16)],
        chrono::Utc::now().timestamp_millis()
    )
}

pub struct Guard {
    exec: Arc<dyn Executor>,
    take_profit: bool,
}

impl Guard {
    pub fn new(exec: Arc<dyn Executor>) -> Self {
        Self {
            exec,
            take_profit: false,
        }
    }

    /// Enforce take profit locally. Opt-in only: the runtime leaves take
    /// profit to the Queen's decision, so the guard stays stop-only there.
    #[must_use]
    pub fn with_take_profit(mut self, enabled: bool) -> Self {
        self.take_profit = enabled;
        self
    }

    /// Close every position whose stop is breached at the current mark, and
    /// (when enabled) every position that reached its take profit.
    /// Returns the fills; the caller applies them to the ledger.
    pub async fn run(&self, ledger: &Ledger, marks: &HashMap<String, Decimal>) -> Vec<Fill> {
        let mut fills = Vec::new();
        tracing::debug!(
            positions = ledger.positions.len(),
            marks = marks.len(),
            take_profit = self.take_profit,
            "guard scan"
        );
        for pos in ledger.positions.values() {
            let Some(mark) = marks.get(&pos.symbol).copied() else {
                tracing::debug!(symbol = %pos.symbol, "guard skipped: no mark");
                continue;
            };
            let exited =
                stop_breached(pos, mark) || (self.take_profit && take_profit_reached(pos, mark));
            tracing::debug!(
                symbol = %pos.symbol,
                ?mark,
                ?pos.stop_px,
                ?pos.take_profit_px,
                exited,
                "guard evaluated position"
            );
            if !exited {
                continue;
            }
            match self
                .exec
                .place(close_order(pos, mark, guard_close_id(&pos.symbol)))
                .await
            {
                Ok(fill) => {
                    tracing::debug!(
                        symbol = %fill.symbol,
                        qty = %fill.qty,
                        price = %fill.price,
                        "guard close filled"
                    );
                    fills.push(fill);
                }
                Err(err) => {
                    tracing::debug!(
                        symbol = %pos.symbol,
                        error = %err,
                        "guard close failed"
                    );
                }
            }
        }
        fills
    }
}
