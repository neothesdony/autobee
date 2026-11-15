//! GuardRunner: deterministic exit authority that closes stop-breached positions.
//!
//! The guard is the only code allowed to place a close without a prior
//! QueenDecision. It runs on every tick before the cycle and never consults
//! the model. Every close is a full-position, reduce-only order on the exit side.

use std::collections::HashMap;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use rust_decimal::Decimal;
use tokio::sync::RwLock;

use crate::agent::ledger_store::LedgerStore;
use crate::agent::memory::Memory;
use crate::agent::reconciler::Reconciler;
use crate::alerts;
use crate::archive::Archive;
use crate::events::EventBus;
use crate::exchange::types::{Executor, Fill, OrderReq, Side};
use crate::ledger::{Ledger, Position, ProtectionChange};

/// Configuration for the guard runner.
#[derive(Debug, Clone)]
pub struct GuardConfig {
    /// Enforce take profit locally. Opt-in only: the runtime leaves take
    /// profit to the Queen's decision, so the guard stays stop-only there.
    pub take_profit_enabled: bool,
    /// How often the guard runs (seconds).
    pub tick_secs: u64,
    /// A protection change is refused when the mark is older than this.
    /// `0` disables the age check.
    pub protection_max_mark_age_secs: u64,
}

impl Default for GuardConfig {
    fn default() -> Self {
        Self {
            take_profit_enabled: false,
            tick_secs: 10,
            protection_max_mark_age_secs: 120,
        }
    }
}

/// Context passed to the guard runner — the shared state it needs.
#[derive(Clone)]
pub struct GuardContext {
    pub ledger: Arc<dyn LedgerStore>,
    pub marks: Arc<RwLock<HashMap<String, Decimal>>>,
    pub reconciler: Arc<dyn Reconciler>,
    pub exec: Arc<dyn Executor>,
    pub config: GuardConfig,
    pub bus: EventBus,
    pub memory: Arc<Memory>,
    pub archive: Option<Arc<Archive>>,
    /// Timestamp of the last successful mark refresh.
    pub market_updated_at: Arc<std::sync::atomic::AtomicI64>,
}

/// The guard runner trait — the seam between the orchestrator and the guard logic.
#[async_trait::async_trait]
pub trait GuardRunner: Send + Sync {
    /// Run the guard: close every position whose stop is breached at the current mark.
    /// Returns the number of closes placed.
    async fn run(&self, ctx: &GuardContext) -> usize;
}

/// No-op guard runner for tests that don't need guard logic.
#[derive(Debug, Default)]
pub struct NoOpGuardRunner;

#[async_trait::async_trait]
impl GuardRunner for NoOpGuardRunner {
    async fn run(&self, _ctx: &GuardContext) -> usize {
        0
    }
}

/// Live guard runner — performs actual stop-breach closing.
pub struct GuardRunnerImpl {
    stale_warned: AtomicBool,
}

impl GuardRunnerImpl {
    pub fn new() -> Self {
        Self {
            stale_warned: AtomicBool::new(false),
        }
    }

    /// True when the mark has crossed the position's stop.
    fn stop_breached(pos: &Position, mark: Decimal) -> bool {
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

    /// True when the mark has reached the position's take profit.
    fn take_profit_reached(pos: &Position, mark: Decimal) -> bool {
        let Some(take_profit) = pos.take_profit_px else {
            return false;
        };
        if pos.qty.is_zero() {
            return false;
        }
        if pos.qty.is_sign_positive() {
            take_profit > pos.entry && mark >= take_profit
        } else {
            take_profit < pos.entry && mark <= take_profit
        }
    }

    /// The exit side is the opposite of the position's side.
    fn exit_side(side: Side) -> Side {
        match side {
            Side::Long => Side::Short,
            Side::Short => Side::Long,
        }
    }

    /// A full-position reduce-only close at the current mark.
    fn close_order(pos: &Position, mark: Decimal) -> OrderReq {
        OrderReq {
            symbol: pos.symbol.clone(),
            side: Self::exit_side(pos.side),
            notional: pos.qty.abs() * mark,
            qty: pos.qty.abs(),
            leverage: pos.leverage,
            client_order_id: Some(Self::guard_close_id(&pos.symbol)),
            stop_px: None,
            take_profit_px: None,
            reduce_only: true,
        }
    }

    /// The venue-side idempotency key for a guard close.
    fn guard_close_id(symbol: &str) -> String {
        format!(
            "abg{}{}",
            &symbol[..symbol.len().min(16)],
            chrono::Utc::now().timestamp_millis()
        )
    }

    /// Record an exit fill from the guard.
    async fn record_exit(
        &self,
        ctx: &GuardContext,
        fill: &Fill,
        cash_before: Decimal,
    ) -> Decimal {
        if fill.price > Decimal::ZERO {
            ctx.marks.write().await.insert(fill.symbol.clone(), fill.price);
        }
        if ctx.ledger.position(&fill.symbol).await.is_none() {
            tracing::warn!(
                symbol = %fill.symbol,
                "guard exit fill for a symbol the book does not hold"
            );
            return Decimal::ZERO;
        }
        ctx.ledger.apply_fill(fill).await;
        self.record_exit_internal(ctx, fill, cash_before, true).await
    }

    /// Shared exit recording logic.
    async fn record_exit_internal(
        &self,
        ctx: &GuardContext,
        fill: &Fill,
        cash_before: Decimal,
        closed: bool,
    ) -> Decimal {
        let thesis = ctx.memory.open_thesis_by_coin(&fill.symbol).ok().flatten();
        let (edge, stated) = thesis_edge(thesis.as_ref());
        let cash_after = ctx.ledger.cash().await;
        let pnl = cash_after - cash_before;
        let flat = closed
            || !ctx.ledger.positions().await.contains_key(&fill.symbol);
        tracing::debug!(
            symbol = %fill.symbol,
            side = ?fill.side,
            qty = %fill.qty,
            price = %fill.price,
            fee = %fill.fee,
            pnl = %pnl,
            flat,
            origin = "guard",
            "guard close booked"
        );
        if flat {
            let risk = thesis
                .as_ref()
                .and_then(|t| match (t.entry_px, t.stop_px, t.size_usd) {
                    (Some(e), Some(s), Some(n)) if !e.is_zero() => Some(n * (e - s).abs() / e),
                    _ => None,
                });
            let r = risk.filter(|r| !r.is_zero()).map(|r| pnl / r);
            let _ = ctx
                .memory
                .record_trade(&fill.symbol, edge.as_str(), pnl, r);
            if let Some(confidence) = stated {
                let realised = if pnl > Decimal::ZERO { 1.0 } else { 0.0 };
                let brier = crate::agent::metrics::brier(confidence, &[realised]);
                let _ = ctx.memory.append_calibration(confidence, realised, brier);
            }
        } else {
            let _ = ctx
                .memory
                .record_partial_trade(&fill.symbol, edge.as_str(), pnl);
        }
        if flat {
            let _ = ctx.memory.close_thesis(&fill.symbol);
            if let Some(archive) = &ctx.archive {
                archive.append_daily(
                    "theses",
                    &serde_json::json!({
                        "event": "close",
                        "coin": fill.symbol,
                        "thesis": thesis.as_ref().map(|t| t.thesis.clone()),
                        "invalidation": thesis.as_ref().map(|t| t.invalidation.clone()),
                        "edge_class": edge.as_str(),
                    }),
                );
                archive.append_daily(
                    "fills",
                    &serde_json::json!({
                        "symbol": fill.symbol,
                        "side": fill.side,
                        "qty": fill.qty.to_string(),
                        "price": fill.price.to_string(),
                        "leverage": fill.leverage,
                        "exit": "guard",
                        "ts": chrono::Utc::now().to_rfc3339(),
                    }),
                );
            }
        }
        let _ = ctx.memory.append_journal(
            "guard",
            Some(&fill.symbol),
            "protection breached; closed",
            "",
            None,
        );
        ctx.bus.publish(
            "guard_close",
            serde_json::json!({
                "symbol": fill.symbol,
                "price": fill.price.to_string(),
                "qty": fill.qty.to_string(),
            }),
        );
        // Sync venue protection (cancel orphaned legs)
        self.sync_venue_protection(ctx, &fill.symbol).await;
        pnl
    }

    /// Sync venue protection for a symbol.
    async fn sync_venue_protection(&self, ctx: &GuardContext, symbol: &str) {
        if !ctx.exec.has_venue() {
            tracing::debug!(symbol, "venue protection skipped: paper book");
            return;
        }
        let (side, qty, stop, take_profit) = {
            let pos = ctx.ledger.position(symbol).await;
            match pos {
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
        if let Err(err) = ctx
            .exec
            .sync_protection(symbol, side, qty, stop, take_profit)
            .await
        {
            tracing::debug!(symbol, error = %err, "venue protection sync failed");
            let text = format!("protection not synced for {symbol}: {err}");
            let _ = ctx
                .memory
                .append_journal("protection", Some(symbol), &text, "", None);
            ctx.bus.publish(
                "protection",
                serde_json::json!({ "symbol": symbol, "error": err.to_string() }),
            );
            alerts::send(format!("autobees: {text}"));
        }
    }
}

#[async_trait::async_trait]
impl GuardRunner for GuardRunnerImpl {
    async fn run(&self, ctx: &GuardContext) -> usize {
        // Check if venue is OK before running
        if !ctx.reconciler.venue_ok() {
            return 0;
        }

        let marks = ctx.marks.read().await.clone();
        let positions = ctx.ledger.positions().await;
        tracing::debug!(
            positions = positions.len(),
            marks = marks.len(),
            take_profit = ctx.config.take_profit_enabled,
            "guard scan"
        );

        // Check for stale marks
        let updated = ctx.market_updated_at.load(std::sync::atomic::Ordering::Relaxed);
        let marks_are_stale = if updated == 0 {
            true
        } else {
            let limit = i64::try_from(ctx.config.tick_secs.max(1).saturating_mul(3))
                .unwrap_or(30)
                .max(60);
            chrono::Utc::now().timestamp().saturating_sub(updated) > limit
        };

        if !positions.is_empty() && marks_are_stale {
            if !self.stale_warned.swap(true, std::sync::atomic::Ordering::Relaxed) {
                let text = "marks are stale; the stop guard will not close on an old price";
                let _ = ctx.memory.append_journal("guard", None, text, "", None);
                alerts::send(format!("autobees: {text}"));
            }
            return 0;
        }
        self.stale_warned.store(false, std::sync::atomic::Ordering::Relaxed);

        let mut fills = Vec::new();
        for pos in positions.values() {
            let Some(mark) = marks.get(&pos.symbol).copied() else {
                tracing::debug!(symbol = %pos.symbol, "guard skipped: no mark");
                continue;
            };
            let exited =
                Self::stop_breached(pos, mark) || (ctx.config.take_profit_enabled && Self::take_profit_reached(pos, mark));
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
            match ctx
                .exec
                .place(Self::close_order(pos, mark))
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

        let mut closed = 0;
        for fill in fills {
            let Some(pos) = ctx.ledger.position(&fill.symbol).await else {
                continue;
            };
            if fill.qty.is_zero() {
                continue;
            }
            if fill.qty > pos.qty.abs() {
                continue;
            }
            let cash_before = ctx.ledger.cash().await;
            self.record_exit(ctx, &fill, cash_before).await;
            tracing::debug!(symbol = %fill.symbol, "guard close booked");
            closed += 1;
        }
        closed
    }
}

fn thesis_edge(thesis: Option<&crate::agent::memory::Thesis>) -> (crate::agent::types::EdgeClass, Option<f64>) {
    match thesis {
        Some(thesis) => {
            let edge = crate::agent::types::EdgeClass::parse(&thesis.edge_class).unwrap_or(crate::agent::types::EdgeClass::Other);
            let stated = (thesis.confidence > 0.0).then_some(thesis.confidence);
            (edge, stated)
        }
        None => (crate::agent::types::EdgeClass::Other, None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::ledger_store::InMemLedgerStore;

    #[tokio::test]
    async fn noop_guard_runner_returns_zero() {
        let runner = NoOpGuardRunner;
        // Just verify it compiles and runs
        struct TestExec;
        #[async_trait::async_trait]
        impl crate::exchange::types::Executor for TestExec {
            async fn place(&self, _req: crate::exchange::types::OrderReq) -> Result<crate::exchange::types::Fill, crate::exchange::types::ExchangeError> {
                Err(crate::exchange::types::ExchangeError::Other("test".into()))
            }
            fn has_venue(&self) -> bool { false }
            async fn account(&self) -> Result<Option<crate::exchange::types::VenueAccount>, crate::exchange::types::ExchangeError> { Ok(None) }
            async fn last_fill(&self, _symbol: &str) -> Result<Option<crate::exchange::types::VenueFill>, crate::exchange::types::ExchangeError> { Ok(None) }
            async fn sync_protection(&self, _symbol: &str, _side: crate::exchange::types::Side, _qty: Decimal, _stop_px: Option<Decimal>, _take_profit_px: Option<Decimal>) -> Result<(), crate::exchange::types::ExchangeError> { Ok(()) }
            async fn funding_since(&self, _since: i64) -> Result<Decimal, crate::exchange::types::ExchangeError> { Ok(Decimal::ZERO) }
        }
        assert_eq!(runner.run(&GuardContext {
            ledger: Arc::new(InMemLedgerStore::default()),
            marks: Arc::new(RwLock::new(HashMap::new())),
            reconciler: Arc::new(crate::agent::reconciler::NoOpReconciler),
            exec: Arc::new(TestExec),
            config: GuardConfig::default(),
            bus: EventBus::default(),
            memory: Arc::new(crate::agent::memory::Memory::in_memory().unwrap()),
            archive: None,
            market_updated_at: Arc::new(std::sync::atomic::AtomicI64::new(0)),
        }).await, 0);
    }

    #[test]
    fn stop_breached_long_below_stop() {
        let pos = Position {
            symbol: "BTCUSDT".into(),
            side: Side::Long,
            qty: Decimal::ONE,
            entry: Decimal::from(100),
            leverage: 1.0,
            stop_px: Some(Decimal::from(95)),
            take_profit_px: None,
        };
        assert!(GuardRunnerImpl::stop_breached(&pos, Decimal::from(94)));
        assert!(!GuardRunnerImpl::stop_breached(&pos, Decimal::from(96)));
    }

    #[test]
    fn stop_breached_short_above_stop() {
        let pos = Position {
            symbol: "BTCUSDT".into(),
            side: Side::Short,
            qty: -Decimal::ONE,
            entry: Decimal::from(100),
            leverage: 1.0,
            stop_px: Some(Decimal::from(105)),
            take_profit_px: None,
        };
        assert!(GuardRunnerImpl::stop_breached(&pos, Decimal::from(106)));
        assert!(!GuardRunnerImpl::stop_breached(&pos, Decimal::from(104)));
    }

    #[test]
    fn no_stop_never_breaches() {
        let pos = Position {
            symbol: "BTCUSDT".into(),
            side: Side::Long,
            qty: Decimal::ONE,
            entry: Decimal::from(100),
            leverage: 1.0,
            stop_px: None,
            take_profit_px: None,
        };
        assert!(!GuardRunnerImpl::stop_breached(&pos, Decimal::from(50)));
    }

    #[test]
    fn close_order_carries_exact_qty() {
        let pos = Position {
            symbol: "BTCUSDT".into(),
            side: Side::Long,
            qty: Decimal::from(10),
            entry: Decimal::from(100),
            leverage: 2.0,
            stop_px: Some(Decimal::from(95)),
            take_profit_px: None,
        };
        let order = GuardRunnerImpl::close_order(&pos, Decimal::from(94));
        assert_eq!(order.qty, Decimal::from(10));
        assert_eq!(order.side, Side::Short);
        assert!(order.reduce_only);
    }
}