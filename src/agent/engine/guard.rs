//! GuardEngine: deterministic exit authority.
//!
//! The guard closes any position whose stop is breached, without consulting the model.
//! It is the only code allowed to place a close without a prior `QueenDecision`; everything
//! it sends is a full-position, reduce-only close on the exit side.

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
/// (`GuardEngine::with_take_profit`); the runtime leaves take profit to the Queen.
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

/// Configuration for the guard engine.
#[derive(Debug, Clone)]
pub struct GuardConfig {
    /// Enable take profit enforcement. Opt-in only: the runtime leaves take
    /// profit to the Queen's decision, so the guard stays stop-only there.
    pub take_profit: bool,
    /// Tick interval in seconds (used for stale limit calculation).
    pub tick_secs: u64,
}

impl Default for GuardConfig {
    fn default() -> Self {
        Self {
            take_profit: false,
            tick_secs: 30,
        }
    }
}

/// Shared dependencies for the guard engine.
pub struct GuardContext<'a> {
    pub book: &'a crate::agent::book::Book,
    pub venue_ok: bool,
    pub marks_updated_at: i64,
    pub memory: &'a crate::agent::memory::Memory,
    pub cfg: &'a GuardConfig,
}

/// Trait for the guard engine.
#[async_trait::async_trait]
pub trait GuardEngine: Send + Sync {
    /// Close every position whose stop is breached at the current mark, and
    /// (when enabled) every position that reached its take profit.
    /// Returns a GuardRun with the results.
    async fn run(&self, ctx: &GuardContext<'_>) -> GuardRun;

    /// Compatibility method matching the old Guard API.
    /// The 4th parameter is `stale_limit_secs` (tick_secs * 5).
    /// Default implementation delegates to run with a constructed context.
    async fn run_compat(
        &self,
        book: &crate::agent::book::Book,
        venue_ok: bool,
        marks_updated_at: i64,
        stale_limit_secs: i64,
        memory: &crate::agent::memory::Memory,
    ) -> GuardRun {
        let tick_secs = (stale_limit_secs / 5) as u64;
        let cfg = GuardConfig {
            take_profit: false,
            tick_secs,
        };
        let ctx = GuardContext {
            book,
            venue_ok,
            marks_updated_at,
            memory,
            cfg: &cfg,
        };
        self.run(&ctx).await
    }
}

/// Default implementation of the guard engine.
pub struct DefaultGuardEngine {
    exec: Arc<dyn Executor>,
    pub take_profit: bool,
    stale_warned: std::sync::atomic::AtomicBool,
}

impl DefaultGuardEngine {
    #[must_use]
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

    /// Override to use the engine's take_profit setting.
    pub async fn run_compat(
        &self,
        book: &crate::agent::book::Book,
        venue_ok: bool,
        marks_updated_at: i64,
        stale_limit_secs: i64,
        memory: &crate::agent::memory::Memory,
    ) -> GuardRun {
        let tick_secs = (stale_limit_secs / 5) as u64;
        let cfg = GuardConfig {
            take_profit: self.take_profit,
            tick_secs,
        };
        let ctx = GuardContext {
            book,
            venue_ok,
            marks_updated_at,
            memory,
            cfg: &cfg,
        };
        <Self as GuardEngine>::run(self, &ctx).await
    }
}

#[async_trait::async_trait]
impl GuardEngine for DefaultGuardEngine {
    async fn run(&self, ctx: &GuardContext<'_>) -> GuardRun {
        if !ctx.venue_ok {
            tracing::debug!("guard skipped: venue not reconciled");
            return GuardRun::default();
        }
        let marks_are_stale = if ctx.marks_updated_at == 0 {
            true
        } else {
            chrono::Utc::now()
                .timestamp()
                .saturating_sub(ctx.marks_updated_at)
                > stale_limit_secs(ctx.cfg.tick_secs)
        };
        let positions = ctx.book.ledger().read().await.positions.clone();
        if !positions.is_empty() && marks_are_stale {
            if !self
                .stale_warned
                .swap(true, std::sync::atomic::Ordering::Relaxed)
            {
                let text = "marks are stale; the stop guard will not close on an old price";
                let _ = ctx.memory.append_journal("guard", None, text, "", None);
                crate::alerts::send(format!("autobees: {text}"));
            }
            return GuardRun::default();
        }
        self.stale_warned
            .store(false, std::sync::atomic::Ordering::Relaxed);

        let marks = ctx.book.marks().read().await.clone();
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
                    ctx.book.apply_exit(&fill, "guard", true).await;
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::memory::Memory;
    use crate::agent::protection::VenueProtectionSync;
    use crate::exchange::types::{ExchangeError, Fill, OrderReq, Side, VenueFill};
    use crate::ledger::Ledger;

    struct NoOpExecutor;

    #[async_trait::async_trait]
    impl Executor for NoOpExecutor {
        async fn place(&self, _req: OrderReq) -> Result<Fill, ExchangeError> {
            Err(ExchangeError::Other("no-op".into()))
        }
        fn has_venue(&self) -> bool {
            false
        }
        async fn account(&self) -> Result<Option<crate::exchange::types::VenueAccount>, ExchangeError> {
            Ok(None)
        }
    }

    fn test_book(memory: Arc<Memory>, exec: Arc<dyn Executor>) -> Arc<crate::agent::book::Book> {
        let ledger = Arc::new(tokio::sync::RwLock::new(Ledger::default()));
        let marks = Arc::new(tokio::sync::RwLock::new(std::collections::HashMap::new()));
        let bus = crate::events::EventBus::default();
        let protect: Arc<dyn crate::agent::protection::VenueProtection> =
            Arc::new(VenueProtectionSync::new(
                exec.clone(),
                ledger.clone(),
                memory.clone(),
                bus.clone(),
            ));
        Arc::new(crate::agent::book::Book::new(
            ledger,
            marks,
            memory,
            bus,
            protect,
            "paper".into(),
            rust_decimal::Decimal::ZERO,
        ))
    }

    #[tokio::test]
    async fn guard_does_nothing_when_venue_not_ok() {
        let exec = Arc::new(NoOpExecutor);
        let memory = Arc::new(Memory::in_memory_with_mode("paper").unwrap());
        let book = test_book(memory.clone(), exec.clone());
        let guard = DefaultGuardEngine::new(exec);

        let ctx = GuardContext {
            book: &book,
            venue_ok: false,
            marks_updated_at: chrono::Utc::now().timestamp(),
            memory: &memory,
            cfg: &GuardConfig::default(),
        };
        let run = guard.run(&ctx).await;
        assert_eq!(run.closed, 0);
        assert_eq!(run.unclosed, 0);
    }

    #[tokio::test]
    async fn guard_does_nothing_when_marks_stale() {
        let exec = Arc::new(NoOpExecutor);
        let memory = Arc::new(Memory::in_memory_with_mode("paper").unwrap());
        let book = test_book(memory.clone(), exec.clone());
        let guard = DefaultGuardEngine::new(exec);

        let ctx = GuardContext {
            book: &book,
            venue_ok: true,
            marks_updated_at: 0, // stale
            memory: &memory,
            cfg: &GuardConfig::default(),
        };
        let run = guard.run(&ctx).await;
        assert_eq!(run.closed, 0);
        assert_eq!(run.unclosed, 0);
    }

    #[tokio::test]
    async fn stop_breached_detects_long_stop_hit() {
        let pos = Position {
            symbol: "BTCUSDT".into(),
            side: Side::Long,
            qty: rust_decimal::Decimal::ONE,
            entry: rust_decimal::Decimal::from(100),
            leverage: 1.0,
            stop_px: Some(rust_decimal::Decimal::from(95)),
            take_profit_px: None,
        };
        assert!(stop_breached(&pos, rust_decimal::Decimal::from(94)));
        assert!(!stop_breached(&pos, rust_decimal::Decimal::from(96)));
    }

    #[tokio::test]
    async fn stop_breached_detects_short_stop_hit() {
        let pos = Position {
            symbol: "BTCUSDT".into(),
            side: Side::Short,
            qty: -rust_decimal::Decimal::ONE,
            entry: rust_decimal::Decimal::from(100),
            leverage: 1.0,
            stop_px: Some(rust_decimal::Decimal::from(105)),
            take_profit_px: None,
        };
        assert!(stop_breached(&pos, rust_decimal::Decimal::from(106)));
        assert!(!stop_breached(&pos, rust_decimal::Decimal::from(104)));
    }

    #[tokio::test]
    async fn stop_breached_returns_false_when_no_stop() {
        let pos = Position {
            symbol: "BTCUSDT".into(),
            side: Side::Long,
            qty: rust_decimal::Decimal::ONE,
            entry: rust_decimal::Decimal::from(100),
            leverage: 1.0,
            stop_px: None,
            take_profit_px: None,
        };
        assert!(!stop_breached(&pos, rust_decimal::Decimal::from(50)));
    }

    #[tokio::test]
    async fn take_profit_reached_detects_long_tp_hit() {
        let pos = Position {
            symbol: "BTCUSDT".into(),
            side: Side::Long,
            qty: rust_decimal::Decimal::ONE,
            entry: rust_decimal::Decimal::from(100),
            leverage: 1.0,
            stop_px: Some(rust_decimal::Decimal::from(95)),
            take_profit_px: Some(rust_decimal::Decimal::from(110)),
        };
        assert!(take_profit_reached(&pos, rust_decimal::Decimal::from(110)));
        assert!(!take_profit_reached(&pos, rust_decimal::Decimal::from(109)));
    }

    #[tokio::test]
    async fn take_profit_reached_detects_short_tp_hit() {
        let pos = Position {
            symbol: "BTCUSDT".into(),
            side: Side::Short,
            qty: -rust_decimal::Decimal::ONE,
            entry: rust_decimal::Decimal::from(100),
            leverage: 1.0,
            stop_px: Some(rust_decimal::Decimal::from(105)),
            take_profit_px: Some(rust_decimal::Decimal::from(90)),
        };
        assert!(take_profit_reached(&pos, rust_decimal::Decimal::from(90)));
        assert!(!take_profit_reached(&pos, rust_decimal::Decimal::from(91)));
    }

    #[tokio::test]
    async fn take_profit_reached_false_when_on_wrong_side() {
        // TP below entry for a long is not a target, it's a second stop
        let pos = Position {
            symbol: "BTCUSDT".into(),
            side: Side::Long,
            qty: rust_decimal::Decimal::ONE,
            entry: rust_decimal::Decimal::from(100),
            leverage: 1.0,
            stop_px: Some(rust_decimal::Decimal::from(95)),
            take_profit_px: Some(rust_decimal::Decimal::from(90)),
        };
        // Even at 90, it's a loss not a profit
        assert!(!take_profit_reached(&pos, rust_decimal::Decimal::from(90)));
    }

    #[tokio::test]
    async fn exit_side_flips() {
        assert_eq!(exit_side(Side::Long), Side::Short);
        assert_eq!(exit_side(Side::Short), Side::Long);
    }

    #[tokio::test]
    async fn close_order_has_correct_fields() {
        let pos = Position {
            symbol: "BTCUSDT".into(),
            side: Side::Long,
            qty: rust_decimal::Decimal::new(1, 1), // 0.1
            entry: rust_decimal::Decimal::from(100),
            leverage: 5.0,
            stop_px: Some(rust_decimal::Decimal::from(95)),
            take_profit_px: None,
        };
        let mark = rust_decimal::Decimal::from(105);
        let order = close_order(&pos, mark, "test-id".into());
        assert_eq!(order.symbol, "BTCUSDT");
        assert_eq!(order.side, Side::Short);
        assert_eq!(order.qty, rust_decimal::Decimal::new(1, 1)); // 0.1
        assert_eq!(order.notional, rust_decimal::Decimal::new(105, 1)); // 10.5
        assert_eq!(order.leverage, 5.0);
        assert_eq!(order.client_order_id, Some("test-id".into()));
        assert!(order.reduce_only);
        assert!(order.stop_px.is_none());
        assert!(order.take_profit_px.is_none());
    }

    #[tokio::test]
    async fn stale_limit_secs_at_least_60() {
        assert_eq!(stale_limit_secs(1), 60);
        assert_eq!(stale_limit_secs(10), 60);
        assert_eq!(stale_limit_secs(30), 90);
    }

    #[tokio::test]
    async fn guard_run_reconcile_due() {
        let run = GuardRun { closed: 0, unclosed: 1 };
        assert!(run.reconcile_due());
        let run = GuardRun { closed: 1, unclosed: 0 };
        assert!(!run.reconcile_due());
    }
}