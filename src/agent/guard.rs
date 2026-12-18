//! Deterministic exit authority. The guard closes any position whose stop is
//! breached, without consulting the model. It is the only code allowed to
//! place a close without a prior `QueenDecision`; everything it sends is a
//! full-position, reduce-only close on the exit side.

use std::sync::Arc;

use rust_decimal::Decimal;

use crate::exchange::types::{Executor, OrderReq, Side};
use crate::ledger::Position;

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

/// The staleness window the guard refuses to act beyond: three ticks, never
/// less than a minute. Past it, marks could describe a market that no longer
/// exists, and ADR-0004 refuses a guess where a close is concerned.
#[must_use]
pub fn stale_limit_secs(tick_secs: u64) -> i64 {
    i64::try_from(tick_secs.max(1).saturating_mul(3))
        .unwrap_or(30)
        .max(60)
}

/// What one guard pass did.
///
/// `unclosed` is the caller's signal that the local book may describe a
/// position the venue no longer holds: a reduce-only close is rejected with
/// `-2022` once the venue is flat (the resting stop filled first), and a book
/// that still shows the position would retry that order every tick until the
/// next scheduled reconcile. Counted, not swallowed, so the caller can ask the
/// venue instead of repeating the attempt.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct GuardRun {
    /// Closes booked through the book this pass.
    pub closed: usize,
    /// Stop- or target-breached positions the guard could not close.
    pub unclosed: usize,
}

impl GuardRun {
    /// True when the venue must be read before the guard acts again.
    #[must_use]
    pub fn reconcile_due(&self) -> bool {
        self.unclosed > 0
    }
}

pub struct Guard {
    exec: Arc<dyn Executor>,
    take_profit: bool,
    /// Whether the stale-mark journal row and alert were already raised for
    /// this staleness episode.
    stale_warned: std::sync::atomic::AtomicBool,
}

impl Guard {
    pub fn new(exec: Arc<dyn Executor>) -> Self {
        Self {
            exec,
            take_profit: false,
            stale_warned: std::sync::atomic::AtomicBool::new(false),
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
    /// (when enabled) every position that reached its take profit. Closes are
    /// full-position, reduce-only orders booked through the book as complete
    /// exits.
    ///
    /// ADR-0004: the guard never acts on a book the venue has not vouched
    /// for, nor on marks it cannot trust. `venue_ok` is the reconciler's
    /// word; `marks_updated_at` is zero until a mark was ever refreshed.
    pub async fn run(
        &self,
        book: &crate::agent::book::Book,
        venue_ok: bool,
        marks_updated_at: i64,
        stale_limit_secs: i64,
        memory: &crate::agent::memory::Memory,
    ) -> GuardRun {
        if !venue_ok {
            tracing::debug!("guard skipped: venue not reconciled");
            return GuardRun::default();
        }
        let marks_are_stale = if marks_updated_at == 0 {
            true
        } else {
            chrono::Utc::now()
                .timestamp()
                .saturating_sub(marks_updated_at)
                > stale_limit_secs
        };
        let positions = book.ledger().read().await.positions.clone();
        if !positions.is_empty() && marks_are_stale {
            if !self
                .stale_warned
                .swap(true, std::sync::atomic::Ordering::Relaxed)
            {
                let text = "marks are stale; the stop guard will not close on an old price";
                let _ = memory.append_journal("guard", None, text, "", None);
                crate::alerts::send(format!("autobees: {text}"));
            }
            return GuardRun::default();
        }
        self.stale_warned
            .store(false, std::sync::atomic::Ordering::Relaxed);

        let marks = book.marks().read().await.clone();
        tracing::debug!(
            positions = positions.len(),
            marks = marks.len(),
            take_profit = self.take_profit,
            "guard scan"
        );
        let mut closed = 0usize;
        let mut unclosed = 0usize;
        for pos in positions.values() {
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
                Ok(fill) if !fill.qty.is_zero() => {
                    tracing::debug!(
                        symbol = %fill.symbol,
                        qty = %fill.qty,
                        price = %fill.price,
                        "guard close filled"
                    );
                    // A guard close is a full-position, reduce-only order by
                    // construction: the thesis is over even if the venue
                    // leaves dust behind.
                    book.apply_exit(&fill, crate::agent::book::ExitOrigin::Guard, true)
                        .await;
                    closed += 1;
                }
                Ok(fill) => {
                    // Nothing closed: the venue has nothing left on this
                    // symbol, so the book is behind. Ask it, do not repeat.
                    tracing::debug!(
                        symbol = %pos.symbol,
                        qty = %fill.qty,
                        "guard close filled nothing"
                    );
                    unclosed += 1;
                }
                Err(err) => {
                    tracing::debug!(
                        symbol = %pos.symbol,
                        error = %err,
                        "guard close failed"
                    );
                    unclosed += 1;
                }
            }
        }
        GuardRun { closed, unclosed }
    }
}
