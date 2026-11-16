//! Reconciler: brings the local book into agreement with the venue.
//!
//! The local ledger is a cache. A venue-side stop trigger, a missed
//! response or a restart all leave it wrong, and only the venue knows the
//! truth. This module owns that reconciliation logic.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use rust_decimal::Decimal;
use tokio::sync::RwLock;

use crate::agent::memory::{Memory, WalletCheckpoint};
use crate::agent::validate::VenueView;
use crate::alerts;
use crate::archive::Archive;
use crate::events::EventBus;
use crate::exchange::types::{Executor, Fill, Side, VenueAccount};
use crate::ledger::Ledger;

/// Configuration for the reconciler.
#[derive(Debug, Clone)]
pub struct ReconcileConfig {
    /// How often a live engine reconciles its book with the venue.
    pub reconcile_secs: u64,
    /// A protection change is refused when the mark is older than this.
    /// `0` disables the age check.
    pub protection_max_mark_age_secs: u64,
    /// The playbook says never widen. This is the owner's explicit bypass.
    pub allow_protection_widen: bool,
    /// The paper fee rate in basis points. The shadow replay uses it so both
    /// books are compared net of the same fees the live path pays.
    pub sim_fee_bps: Decimal,
    /// The paper slippage per side, in basis points. The shadow replay uses
    /// it so both books are filled at the cost the paper path pays.
    pub sim_slip_bps: Decimal,
    /// The venue this reconciler operates on (e.g., "mainnet", "demo").
    pub venue: String,
}

impl Default for ReconcileConfig {
    fn default() -> Self {
        Self {
            reconcile_secs: 300,
            protection_max_mark_age_secs: 120,
            allow_protection_widen: false,
            sim_fee_bps: Decimal::from(4),
            sim_slip_bps: Decimal::from(2),
            venue: "mainnet".into(),
        }
    }
}

/// Context passed to the reconciler — the shared state it needs.
#[derive(Clone)]
pub struct ReconcilerContext {
    pub ledger: Arc<RwLock<Ledger>>,
    pub marks: Arc<RwLock<HashMap<String, Decimal>>>,
    pub memory: Arc<Memory>,
    pub exec: Arc<dyn Executor>,
    pub exec_lock: Arc<tokio::sync::Mutex<()>>,
    pub venue: Arc<dyn VenueView>,
    pub config: Arc<ReconcileConfig>,
    pub bus: EventBus,
    pub archive: Option<Arc<Archive>>,
}

/// The reconciler trait — the seam between the orchestrator and the reconciliation logic.
#[async_trait::async_trait]
pub trait Reconciler: Send + Sync {
    /// Reconcile the local book with the venue.
    /// Returns true on success, false if the venue could not be read.
    async fn reconcile(&self) -> bool;

    /// Force a reconciliation (e.g., after a guard close failure).
    async fn force_reconcile(&self);

    /// Whether the venue book is currently considered OK (last reconcile succeeded).
    fn venue_ok(&self) -> bool;
}

/// No-op reconciler for paper mode and tests.
#[derive(Debug, Default)]
pub struct NoOpReconciler;

#[async_trait::async_trait]
impl Reconciler for NoOpReconciler {
    async fn reconcile(&self) -> bool {
        true
    }

    async fn force_reconcile(&self) {
        // No-op
    }

    fn venue_ok(&self) -> bool {
        true
    }
}

/// Reconciler for live mode before a venue is configured.
/// Returns false for venue_ok until a proper LiveReconciler is installed via with_venue.
#[derive(Debug, Default)]
pub struct UnreconciledReconciler;

#[async_trait::async_trait]
impl Reconciler for UnreconciledReconciler {
    async fn reconcile(&self) -> bool {
        false
    }

    async fn force_reconcile(&self) {
        // No-op
    }

    fn venue_ok(&self) -> bool {
        false
    }
}

/// Live reconciler — performs actual venue reconciliation.
pub struct LiveReconciler {
    ctx: ReconcilerContext,
    venue_ok: AtomicBool,
    reconcile_due: AtomicBool,
}

impl LiveReconciler {
    pub fn new(ctx: ReconcilerContext) -> Self {
        Self {
            ctx,
            venue_ok: AtomicBool::new(false),
            reconcile_due: AtomicBool::new(false),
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

    /// Push the engine's protection for one symbol to the venue.
    async fn sync_venue_protection(&self, symbol: &str) {
        if !self.ctx.exec.has_venue() {
            tracing::debug!(symbol, "venue protection skipped: paper book");
            return;
        }
        let (side, qty, stop, take_profit) = {
            let ledger = self.ctx.ledger.read().await;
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
            .ctx
            .exec
            .sync_protection(symbol, side, qty, stop, take_profit)
            .await
        {
            tracing::debug!(symbol, error = %err, "venue protection sync failed");
            let text = format!("protection not synced for {symbol}: {err}");
            let _ = self
                .ctx
                .memory
                .append_journal("protection", Some(symbol), &text, "", None);
            self.ctx.bus.publish(
                "protection",
                serde_json::json!({ "symbol": symbol, "error": err.to_string() }),
            );
            alerts::send(format!("autobees: {text}"));
        }
    }
}

#[async_trait::async_trait]
impl Reconciler for LiveReconciler {
    async fn reconcile(&self) -> bool {
        if self.ctx.config.reconcile_secs == 0 {
            return true;
        }
        tracing::debug!("reconciling the local book with the venue");
        let account = match self.ctx.exec.account().await {
            Ok(Some(account)) => account,
            Ok(None) => {
                self.venue_ok.store(false, Ordering::Relaxed);
                let text = "live executor has no venue account; refusing new risk";
                tracing::debug!("{text}");
                let _ = self
                    .ctx
                    .memory
                    .append_journal("reconcile", None, text, "", None);
                alerts::send(format!("autobees: {text}"));
                return false;
            }
            Err(err) => {
                self.venue_ok.store(false, Ordering::Relaxed);
                let text = format!("venue account unreadable: {err}; refusing new risk");
                tracing::debug!("{text}");
                let _ = self
                    .ctx
                    .memory
                    .append_journal("reconcile", None, &text, "", None);
                alerts::send(format!("autobees: {text}"));
                return false;
            }
        };
        tracing::debug!(
            wallet = %account.wallet,
            equity = %account.equity,
            positions = account.positions.len(),
            orphan_orders = ?account.orphan_orders,
            "venue account read"
        );

        // Cancel orphan orders on flat coins
        for symbol in &account.orphan_orders {
            if let Err(err) = self
                .ctx
                .exec
                .sync_protection(symbol, Side::Long, Decimal::ZERO, None, None)
                .await
            {
                let text = format!("orphan orders not cancelled for {symbol}: {err}");
                let _ = self
                    .ctx
                    .memory
                    .append_journal("reconcile", Some(symbol), &text, "", None);
                alerts::send(format!("autobees: {text}"));
            }
        }

        let local = self.ctx.ledger.read().await.clone();
        let notes: Vec<String>;
        {
            let _exec = self.ctx.exec_lock.lock().await;
            let current = self.ctx.ledger.read().await.clone();
            if !same_book(&current, &local) {
                tracing::warn!("book changed during reconcile; retrying next tick");
                self.venue_ok.store(false, Ordering::Relaxed);
                self.reconcile_due.store(true, Ordering::Relaxed);
                return false;
            }
            let booked = self.book_vanished(&local, &account).await;
            if !booked.is_empty() {
                tracing::debug!(symbols = ?booked, "booked positions the venue closed");
            }
            let local = self.ctx.ledger.read().await.clone();
            let mut adopted = Ledger::from_account(&account);
            let adopted_cash = adopted.cash;
            for (symbol, position) in &mut adopted.positions {
                let Some(local_position) = local.positions.get(symbol) else {
                    continue;
                };
                if position.stop_px.is_none() {
                    position.stop_px = local_position.stop_px;
                }
                if position.take_profit_px.is_none() {
                    position.take_profit_px = local_position.take_profit_px;
                }
            }
            notes = divergence_notes(&local, &account);
            tracing::debug!(
                cash = %adopted.cash,
                positions = adopted.positions.len(),
                divergence = ?notes,
                "adopted the venue book"
            );
            *self.ctx.ledger.write().await = adopted;

            let delta = adopted_cash - local.cash;
            let vanished_without_fill: Vec<&str> = local
                .positions
                .keys()
                .filter(|symbol| !account.positions.iter().any(|p| &p.symbol == *symbol))
                .map(String::as_str)
                .collect();
            if !vanished_without_fill.is_empty() && !delta.is_zero() {
                if let Err(err) = self.ctx.memory.record_adjustment(delta) {
                    tracing::warn!("unbooked pnl not recorded: {err}");
                }
                let text = format!(
                    "unbooked_pnl: {} closed at the venue without a readable fill; cash moved {delta}",
                    vanished_without_fill.join(", ")
                );
                let _ = self
                    .ctx
                    .memory
                    .append_journal("unbooked_pnl", None, &text, "", None);
                self.ctx.bus.publish(
                    "unbooked_pnl",
                    serde_json::json!({
                        "symbols": vanished_without_fill,
                        "delta": delta.to_string(),
                    }),
                );
                alerts::send(format!("autobees: {text}"));
            }

            let mut gaps: Vec<String> = self
                .ctx
                .ledger
                .read()
                .await
                .positions
                .values()
                .filter(|p| p.stop_px.is_none())
                .map(|p| p.symbol.clone())
                .collect();
            gaps.sort();
            if !gaps.is_empty() {
                let text = format!(
                    "protection_gap: {} held with no resting stop",
                    gaps.join(", ")
                );
                let _ = self
                    .ctx
                    .memory
                    .append_journal("reconcile", None, &text, "", None);
                self.ctx
                    .bus
                    .publish("protection_gap", serde_json::json!({ "symbols": gaps }));
                alerts::send(format!("autobees: {text}"));
            }
        }

        if !notes.is_empty() {
            let text = format!(
                "venue and local book disagreed: {}; adopted the venue book",
                notes.join("; ")
            );
            let _ = self
                .ctx
                .memory
                .append_journal("reconcile", None, &text, "", None);
            self.ctx
                .bus
                .publish("reconcile", serde_json::json!({ "divergence": notes }));
            alerts::send(format!("autobees: {text}"));
        }

        // Funding
        let since = self
            .ctx
            .memory
            .meta("live:funding_since")
            .ok()
            .flatten()
            .and_then(|value| value.parse::<i64>().ok())
            .unwrap_or(0);
        if since > 0 {
            match self.ctx.exec.funding_since(since).await {
                Ok(amount) if !amount.is_zero() => {
                    // Book the funding at the source so `booked_total` moves
                    // with the wallet. Otherwise the parity check later in
                    // this same cycle re-reports the same money as
                    // `unbooked_pnl`.
                    if let Err(err) = self.ctx.memory.record_adjustment(amount) {
                        tracing::warn!("funding not booked: {err}");
                    }
                    let _ = self.ctx.memory.append_journal(
                        "funding",
                        None,
                        &format!("funding since last check: {amount} USDT"),
                        "",
                        None,
                    );
                    if let Some(archive) = &self.ctx.archive {
                        archive.append_daily(
                            "funding",
                            &serde_json::json!({
                                "ts": chrono::Utc::now().to_rfc3339(),
                                "amount": amount.to_string(),
                            }),
                        );
                    }
                }
                Ok(_) => {}
                Err(err) => tracing::warn!("funding not read: {err}"),
            }
        }
        let now_ms = chrono::Utc::now().timestamp_millis();
        let _ = self
            .ctx
            .memory
            .set_meta("live:funding_since", &now_ms.to_string());

        // Converge venue protection
        for position in &account.positions {
            let (stop, take_profit) = {
                let ledger = self.ctx.ledger.read().await;
                ledger
                    .positions
                    .get(&position.symbol)
                    .map_or((None, None), |p| (p.stop_px, p.take_profit_px))
            };
            if stop != position.stop_px || take_profit != position.take_profit_px {
                self.sync_venue_protection(&position.symbol).await;
            }
        }

        // Wallet parity audit
        self.audit_wallet_parity(account.wallet);

        self.venue_ok.store(true, Ordering::Relaxed);
        self.ctx.bus.publish(
            "reconcile",
            serde_json::json!({
                "positions": account.positions.len(),
                "equity": account.equity.to_string(),
            }),
        );
        true
    }

    async fn force_reconcile(&self) {
        self.reconcile_due.store(true, Ordering::Relaxed);
    }

    fn venue_ok(&self) -> bool {
        self.venue_ok.load(Ordering::Relaxed)
    }
}

impl LiveReconciler {
    /// Book every local position the venue no longer holds, from the venue's
    /// fill history. Returns the symbols booked.
    async fn book_vanished(&self, local: &Ledger, account: &VenueAccount) -> Vec<String> {
        let mut booked = Vec::new();
        for (symbol, pos) in &local.positions {
            if account.positions.iter().any(|p| &p.symbol == symbol) {
                continue;
            }
            let Ok(Some(venue)) = self.ctx.exec.last_fill(symbol).await else {
                tracing::debug!(symbol, "no venue fill for the vanished position");
                continue;
            };
            if venue.side != pos.side.exit_side()
                || venue.qty <= Decimal::ZERO
                || venue.price <= Decimal::ZERO
                || venue.ts_ms <= 0
            {
                tracing::debug!(
                    symbol,
                    side = ?venue.side,
                    qty = %venue.qty,
                    price = %venue.price,
                    "venue fill does not close this position"
                );
                continue;
            }
            let fill = Fill {
                symbol: venue.symbol.clone(),
                side: venue.side,
                qty: venue.qty.min(pos.qty.abs()),
                price: venue.price,
                fee: venue.fee,
                leverage: pos.leverage,
            };
            let pnl = self.apply_exit(&fill, "reconciled").await;
            tracing::debug!(symbol = %fill.symbol, pnl = %pnl, "reconciled close booked");
            booked.push(symbol.clone());
        }
        booked
    }

    /// Apply an exit fill from reconciliation.
    async fn apply_exit(&self, fill: &Fill, origin: &str) -> Decimal {
        if fill.price > Decimal::ZERO {
            self.ctx
                .marks
                .write()
                .await
                .insert(fill.symbol.clone(), fill.price);
        }
        if !self
            .ctx
            .ledger
            .read()
            .await
            .positions
            .contains_key(&fill.symbol)
        {
            tracing::warn!(
                symbol = %fill.symbol,
                origin,
                "exit fill for a symbol the book does not hold"
            );
            return Decimal::ZERO;
        }
        let cash_before = self.ctx.ledger.read().await.cash;
        self.ctx.ledger.write().await.apply_fill(fill);
        self.record_exit(fill, cash_before, origin, false).await
    }

    /// Record an exit fill (shared with book.rs logic).
    async fn record_exit(
        &self,
        fill: &Fill,
        cash_before: Decimal,
        origin: &str,
        closed: bool,
    ) -> Decimal {
        let thesis = self
            .ctx
            .memory
            .open_thesis_by_coin(&fill.symbol)
            .ok()
            .flatten();
        let (edge, stated) = thesis_edge(thesis.as_ref());
        let cash_after = self.ctx.ledger.read().await.cash;
        let pnl = cash_after - cash_before;
        let flat = closed
            || !self
                .ctx
                .ledger
                .read()
                .await
                .positions
                .contains_key(&fill.symbol);
        tracing::debug!(
            symbol = %fill.symbol,
            side = ?fill.side,
            qty = %fill.qty,
            price = %fill.price,
            fee = %fill.fee,
            pnl = %pnl,
            flat,
            origin,
            "exit fill booked"
        );
        if flat {
            let risk = thesis
                .as_ref()
                .and_then(|t| match (t.entry_px, t.stop_px, t.size_usd) {
                    (Some(e), Some(s), Some(n)) if !e.is_zero() => Some(n * (e - s).abs() / e),
                    _ => None,
                });
            let r = risk.filter(|r| !r.is_zero()).map(|r| pnl / r);
            let _ = self
                .ctx
                .memory
                .record_trade(&fill.symbol, edge.as_str(), pnl, r);
            if let Some(confidence) = stated {
                let realised = if pnl > Decimal::ZERO { 1.0 } else { 0.0 };
                let brier = crate::agent::metrics::brier(confidence, &[realised]);
                let _ = self
                    .ctx
                    .memory
                    .append_calibration(confidence, realised, brier);
                if let Some(archive) = &self.ctx.archive {
                    archive.append_daily(
                        "calibration",
                        &serde_json::json!({
                            "ts": chrono::Utc::now().to_rfc3339(),
                            "said": confidence,
                            "realised": realised,
                            "brier": brier,
                            "pnl": pnl.to_string(),
                            "exit": origin,
                        }),
                    );
                }
            }
        } else {
            let _ = self
                .ctx
                .memory
                .record_partial_trade(&fill.symbol, edge.as_str(), pnl);
        }
        if let Some(archive) = &self.ctx.archive {
            if flat {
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
            }
            archive.append_daily(
                "fills",
                &serde_json::json!({
                    "symbol": fill.symbol,
                    "side": fill.side,
                    "qty": fill.qty.to_string(),
                    "price": fill.price.to_string(),
                    "leverage": fill.leverage,
                    "exit": origin,
                    "ts": chrono::Utc::now().to_rfc3339(),
                }),
            );
        }
        if flat {
            let _ = self.ctx.memory.close_thesis(&fill.symbol);
        }
        if origin == "reconciled" {
            let _ = self.ctx.memory.append_journal(
                "reconcile_close",
                Some(&fill.symbol),
                "closed by venue during reconcile",
                "",
                None,
            );
        }
        self.sync_venue_protection(&fill.symbol).await;
        pnl
    }

    /// Reconcile the venue's wallet with the booked trade table.
    fn audit_wallet_parity(&self, wallet: Decimal) {
        let venue = &self.ctx.config.venue;
        let booked = match self.ctx.memory.booked_total() {
            Ok(booked) => booked,
            Err(err) => {
                tracing::warn!("wallet parity skipped: booked total unreadable: {err}");
                return;
            }
        };
        let active = match self.ctx.memory.active_venue() {
            Ok(active) => active,
            Err(err) => {
                tracing::warn!("wallet parity skipped: active venue unreadable: {err}");
                return;
            }
        };
        if active.as_deref() != Some(venue) {
            let _ = self.ctx.memory.set_wallet_checkpoint(
                venue,
                WalletCheckpoint {
                    wallet,
                    booked,
                    ts: chrono::Utc::now().timestamp_millis(),
                },
            );
            let _ = self.ctx.memory.set_active_venue(venue);
            tracing::info!(venue, %wallet, "wallet parity baseline written for venue");
            return;
        }
        let previous = match self.ctx.memory.wallet_checkpoint(venue) {
            Ok(checkpoint) => checkpoint,
            Err(err) => {
                tracing::warn!("wallet parity skipped: checkpoint unreadable: {err}");
                return;
            }
        };
        let Some(previous) = previous else {
            let _ = self.ctx.memory.set_wallet_checkpoint(
                venue,
                WalletCheckpoint {
                    wallet,
                    booked,
                    ts: chrono::Utc::now().timestamp_millis(),
                },
            );
            return;
        };

        let wallet_delta = wallet - previous.wallet;
        let booked_delta = booked - previous.booked;
        let residual = wallet_delta - booked_delta;
        let tolerance = Decimal::new(5, 2);
        if residual.abs() < tolerance {
            let _ = self.ctx.memory.set_wallet_checkpoint(
                venue,
                WalletCheckpoint {
                    wallet,
                    booked,
                    ts: chrono::Utc::now().timestamp_millis(),
                },
            );
            return;
        }

        if let Err(err) = self.ctx.memory.record_adjustment(residual) {
            tracing::warn!("wallet adjustment not recorded: {err}");
            return;
        }
        if let Err(err) = self.ctx.memory.set_wallet_checkpoint(
            venue,
            WalletCheckpoint {
                wallet,
                booked: booked + residual,
                ts: chrono::Utc::now().timestamp_millis(),
            },
        ) {
            tracing::warn!("wallet checkpoint not written: {err}; adjustment {residual} stands");
            return;
        }

        let text = format!(
            "unbooked_pnl: wallet moved {wallet_delta} and the book explains {booked_delta}; \
             recorded {residual} as an adjustment"
        );
        tracing::debug!(%wallet_delta, %booked_delta, %residual, venue, "wallet parity checked");
        let _ = self
            .ctx
            .memory
            .append_journal("unbooked_pnl", None, &text, "", None);
        self.ctx.bus.publish(
            "unbooked_pnl",
            serde_json::json!({
                "venue": venue,
                "wallet_delta": wallet_delta.to_string(),
                "booked_delta": booked_delta.to_string(),
                "adjustment": residual.to_string(),
            }),
        );
        let loud = (wallet.abs() / Decimal::from(200)).max(Decimal::ONE);
        if residual.abs() >= loud {
            alerts::send(format!("autobees: {text}"));
        }
    }
}

/// Compare two ledgers for equality (cash + positions).
fn same_book(a: &Ledger, b: &Ledger) -> bool {
    a.cash == b.cash && positions_equal(&a.positions, &b.positions)
}

fn positions_equal(
    a: &HashMap<String, crate::ledger::Position>,
    b: &HashMap<String, crate::ledger::Position>,
) -> bool {
    if a.len() != b.len() {
        return false;
    }
    for (k, v) in a {
        if let Some(v2) = b.get(k) {
            if v != v2 {
                return false;
            }
        } else {
            return false;
        }
    }
    true
}

/// The venue reports prices at its own scale; the local book carries the
/// weighted average at full `Decimal` precision. A value equal at the venue's
/// scale is the same price, not a divergence.
fn agrees_at_venue_scale(local: Decimal, venue: Decimal) -> bool {
    local.round_dp(venue.scale()) == venue
}

/// Protection may be absent on one side and present on the other: that is a
/// real gap and must be reported. Only a both-present precision difference is
/// tolerated.
fn protection_agrees(local: Option<Decimal>, venue: Option<Decimal>) -> bool {
    match (local, venue) {
        (Some(l), Some(v)) => agrees_at_venue_scale(l, v),
        (None, None) => true,
        _ => false,
    }
}

/// Compute divergence notes between local book and venue account.
fn divergence_notes(local: &Ledger, account: &VenueAccount) -> Vec<String> {
    let mut notes = Vec::new();
    for (symbol, pos) in &local.positions {
        if let Some(vp) = account.positions.iter().find(|p| &p.symbol == symbol) {
            if pos.qty
                != (if vp.side == Side::Long {
                    vp.qty
                } else {
                    -vp.qty
                })
            {
                notes.push(format!(
                    "{symbol} qty: local {} vs venue {}",
                    pos.qty, vp.qty
                ));
            }
            if !agrees_at_venue_scale(pos.entry, vp.entry) {
                notes.push(format!(
                    "{symbol} entry: local {} vs venue {}",
                    pos.entry, vp.entry
                ));
            }
            if !protection_agrees(pos.stop_px, vp.stop_px) {
                notes.push(format!(
                    "{symbol} stop: local {:?} vs venue {:?}",
                    pos.stop_px, vp.stop_px
                ));
            }
            if !protection_agrees(pos.take_profit_px, vp.take_profit_px) {
                notes.push(format!(
                    "{symbol} tp: local {:?} vs venue {:?}",
                    pos.take_profit_px, vp.take_profit_px
                ));
            }
        } else {
            notes.push(format!("{symbol} missing at venue"));
        }
    }
    for vp in &account.positions {
        if !local.positions.contains_key(&vp.symbol) {
            notes.push(format!("{} missing locally", vp.symbol));
        }
    }
    notes
}

fn thesis_edge(
    thesis: Option<&crate::agent::memory::Thesis>,
) -> (crate::agent::types::EdgeClass, Option<f64>) {
    match thesis {
        Some(thesis) => {
            let edge = crate::agent::types::EdgeClass::parse(&thesis.edge_class)
                .unwrap_or(crate::agent::types::EdgeClass::Other);
            let stated = (thesis.confidence > 0.0).then_some(thesis.confidence);
            (edge, stated)
        }
        None => (crate::agent::types::EdgeClass::Other, None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex as StdMutex;

    use crate::exchange::types::{ExchangeError, OrderReq};

    #[test]
    fn noop_reconciler_always_returns_true() {
        let reconciler = NoOpReconciler;
        assert!(reconciler.venue_ok());
    }

    #[tokio::test]
    async fn noop_reconciler_reconcile_returns_true() {
        let reconciler = NoOpReconciler;
        assert!(reconciler.reconcile().await);
    }

    struct StubVenue;

    impl VenueView for StubVenue {
        fn symbol_exists(&self, _symbol: &str) -> bool {
            true
        }
        fn min_notional(&self, _symbol: &str) -> Decimal {
            Decimal::ONE
        }
        fn bracket_max_leverage(&self, _symbol: &str, _notional: Decimal) -> f64 {
            20.0
        }
        fn lot_size(&self, _symbol: &str) -> Decimal {
            Decimal::ONE
        }
        fn tick_size(&self, _symbol: &str) -> Decimal {
            Decimal::ONE
        }
        fn position_qty(&self, _symbol: &str) -> Decimal {
            Decimal::ZERO
        }
        fn position_mark(&self, _symbol: &str) -> Decimal {
            Decimal::ZERO
        }
        fn position_side(&self, _symbol: &str) -> Option<Side> {
            None
        }
    }

    struct ParityExec {
        wallet: StdMutex<Decimal>,
        funding: StdMutex<Decimal>,
    }

    #[async_trait::async_trait]
    impl Executor for ParityExec {
        async fn place(&self, _req: OrderReq) -> Result<Fill, ExchangeError> {
            Err(ExchangeError::Other("no orders in this test".into()))
        }
        fn has_venue(&self) -> bool {
            true
        }
        async fn account(&self) -> Result<Option<VenueAccount>, ExchangeError> {
            let wallet = *self.wallet.lock().unwrap();
            Ok(Some(VenueAccount {
                wallet,
                equity: wallet,
                positions: Vec::new(),
                orphan_orders: Vec::new(),
            }))
        }
        async fn funding_since(&self, _since_ms: i64) -> Result<Decimal, ExchangeError> {
            Ok(*self.funding.lock().unwrap())
        }
    }

    fn live_reconciler(memory: Arc<Memory>, exec: Arc<ParityExec>) -> LiveReconciler {
        let exec: Arc<dyn Executor> = exec;
        LiveReconciler::new(ReconcilerContext {
            ledger: Arc::new(RwLock::new(Ledger::default())),
            marks: Arc::new(RwLock::new(HashMap::new())),
            memory,
            exec,
            exec_lock: Arc::new(tokio::sync::Mutex::new(())),
            venue: Arc::new(StubVenue),
            config: Arc::new(ReconcileConfig {
                venue: "mainnet".into(),
                ..ReconcileConfig::default()
            }),
            bus: EventBus::default(),
            archive: None,
        })
    }

    #[tokio::test]
    async fn funding_is_booked_and_never_reappears_as_unbooked() {
        let memory = Arc::new(Memory::in_memory_with_mode("live").unwrap());
        // The funding block only reads when its cursor is positive.
        memory.set_meta("live:funding_since", "1").unwrap();
        let exec = Arc::new(ParityExec {
            wallet: StdMutex::new(Decimal::from(1_000)),
            funding: StdMutex::new(Decimal::ZERO),
        });
        let reconciler = live_reconciler(memory.clone(), exec.clone());

        // Cycle 1: baseline, no funding.
        assert!(reconciler.reconcile().await);
        assert_eq!(memory.booked_total().unwrap(), Decimal::ZERO);

        // Between cycles the venue pays funding and the wallet moves by it.
        let funding = Decimal::new(342, 2); // 3.42
        *exec.wallet.lock().unwrap() = Decimal::from(1_000) + funding;
        *exec.funding.lock().unwrap() = funding;

        assert!(reconciler.reconcile().await);

        assert_eq!(memory.adjustment_total().unwrap(), funding);
        assert_eq!(memory.booked_total().unwrap(), funding);
        assert!(
            memory
                .recent_journal_kinds(&["unbooked_pnl"], 10)
                .unwrap()
                .is_empty(),
            "funding must be booked at the source, not re-reported as unbooked"
        );
        assert_eq!(
            memory.recent_journal_kinds(&["funding"], 10).unwrap().len(),
            1
        );
    }

    fn local_pos(entry: &str) -> crate::ledger::Position {
        crate::ledger::Position {
            symbol: "BTCUSDT".into(),
            side: Side::Long,
            qty: Decimal::ONE,
            entry: entry.parse().unwrap(),
            leverage: 1.0,
            stop_px: None,
            take_profit_px: None,
        }
    }

    fn venue_pos(entry: &str) -> crate::exchange::types::VenuePosition {
        crate::exchange::types::VenuePosition {
            symbol: "BTCUSDT".into(),
            side: Side::Long,
            qty: Decimal::ONE,
            entry: entry.parse().unwrap(),
            leverage: 1.0,
            stop_px: None,
            take_profit_px: None,
        }
    }

    #[test]
    fn sub_micro_entry_precision_is_not_a_divergence() {
        let local = Ledger {
            cash: Decimal::ZERO,
            margin_used: Decimal::ZERO,
            positions: HashMap::from([(
                "BTCUSDT".to_string(),
                local_pos("64578.095238095238095238095238"),
            )]),
        };
        let account = VenueAccount {
            wallet: Decimal::ZERO,
            equity: Decimal::ZERO,
            positions: vec![venue_pos("64578.0952381")],
            orphan_orders: Vec::new(),
        };
        assert_eq!(
            divergence_notes(&local, &account),
            Vec::<String>::new(),
            "precision-only entry must not diverge"
        );
    }

    #[test]
    fn a_missing_venue_stop_is_reported() {
        let mut local = local_pos("100");
        local.stop_px = Some(Decimal::from(95));
        let mut venue = venue_pos("100");
        venue.stop_px = None;
        let ledger = Ledger {
            cash: Decimal::ZERO,
            margin_used: Decimal::ZERO,
            positions: HashMap::from([("BTCUSDT".to_string(), local)]),
        };
        let account = VenueAccount {
            wallet: Decimal::ZERO,
            equity: Decimal::ZERO,
            positions: vec![venue],
            orphan_orders: Vec::new(),
        };
        let notes = divergence_notes(&ledger, &account);
        assert!(
            notes.iter().any(|note| note.contains("stop")),
            "a stop present locally and absent at the venue is a real gap: {notes:?}"
        );
    }

    #[test]
    fn a_real_entry_difference_is_reported() {
        let local = Ledger {
            cash: Decimal::ZERO,
            margin_used: Decimal::ZERO,
            positions: HashMap::from([("BTCUSDT".to_string(), local_pos("100"))]),
        };
        let account = VenueAccount {
            wallet: Decimal::ZERO,
            equity: Decimal::ZERO,
            positions: vec![venue_pos("101")],
            orphan_orders: Vec::new(),
        };
        let notes = divergence_notes(&local, &account);
        assert_eq!(notes.len(), 1);
        assert!(notes[0].contains("entry"));
    }
}
