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

use crate::agent::memory::{Memory, Thesis, WalletCheckpoint};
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
    /// The book's seam. Exit booking and the post-exit protection sync go
    /// through it — reconciliation never re-implements book mechanics.
    pub book: Arc<crate::agent::book::Book>,
}

/// The reconciler trait — the seam between the orchestrator and the reconciliation logic.
#[async_trait::async_trait]
pub trait Reconciler: Send + Sync {
    /// Reconcile the local book with the venue.
    /// Returns true when the book was read and the account is operable, false
    /// otherwise (the venue could not be read, or it refused the account).
    async fn reconcile(&self) -> bool;

    /// Force a reconciliation (e.g., after a guard close failure).
    async fn force_reconcile(&self);

    /// Whether the venue book is currently considered OK (last reconcile succeeded).
    fn venue_ok(&self) -> bool;

    /// Install the archive handle after construction, so builder order cannot
    /// lose it. Default no-op: only the live reconciler writes archive rows.
    fn set_archive(&self, _archive: Option<Arc<Archive>>) {}

    /// Test hook: lets a test downcast to the concrete reconciler after the
    /// builder chain. Trivial by design; not part of the seam's behavior.
    fn as_any(&self) -> Option<&dyn std::any::Any> {
        None
    }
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
    /// Set after construction by the runtime's archive wiring (with_archive),
    /// so the venue-before-archive builder order cannot lose it; a mutex only
    /// because the cycle may write it while a reconcile is mid-flight.
    /// Mirrors Book's archive cell.
    archive: std::sync::Mutex<Option<Arc<Archive>>>,
    venue_ok: AtomicBool,
    reconcile_due: AtomicBool,
}

impl LiveReconciler {
    pub fn new(ctx: ReconcilerContext) -> Self {
        let archive = ctx.archive.clone();
        Self {
            ctx,
            archive: std::sync::Mutex::new(archive),
            venue_ok: AtomicBool::new(false),
            reconcile_due: AtomicBool::new(false),
        }
    }

    /// The installed archive handle, if the runtime wired one.
    pub(crate) fn archive_handle(&self) -> Option<Arc<Archive>> {
        self.archive.lock().unwrap().clone()
    }

    /// The venue-side idempotency key for a guard close.
    fn guard_close_id(symbol: &str) -> String {
        format!(
            "abg{}{}",
            &symbol[..symbol.len().min(16)],
            chrono::Utc::now().timestamp_millis()
        )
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

        // The book is only trustworthy if the account can be operated with the
        // orders this engine sends. Checking it here is what makes a resumed or
        // long-running engine safe when the mode changed at the venue, and it is
        // how a boot that could not ask gets its answer later.
        //
        // A venue that does not answer is not a verdict: the last one stands
        // until something answers, because `venue_ok` also gates the exit guard
        // and a blip must not take the stop backstop offline. An engine that has
        // never had a verdict keeps none — an unanswered check on the way up
        // must not turn into permission at the end of the read.
        let mode_verified = match self.ctx.exec.ensure_tradeable().await {
            Ok(()) => true,
            Err(err) if err.is_transient() => {
                tracing::debug!("account mode unverified: {err}; keeping the last verdict");
                self.venue_ok.load(Ordering::Relaxed)
            }
            Err(err) => {
                let was_ok = self.venue_ok.swap(false, Ordering::Relaxed);
                let text = format!("venue account is not tradeable: {err}; refusing new risk");
                tracing::warn!("{text}");
                let _ = self
                    .ctx
                    .memory
                    .append_journal("reconcile", None, &text, "", None);
                if was_ok {
                    alerts::send(format!("autobees: {text}"));
                }
                // The book may have been read, but an account this engine
                // cannot operate is not a reconciled state: `false` keeps the
                // retry pressure on and the caller unable to call it ready.
                return false;
            }
        };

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

        // A venue-side close the local book never saw: the engine was down (or
        // restarted empty) between the close and this reconcile, so
        // `book_vanished` had no local position to book and the wallet delta
        // was absorbed as an unattributed adjustment. Any thesis the journal
        // still shows open, with no venue position and no local position, is
        // such a close. Book it from the venue's fills, or say loudly that it
        // could not be booked — never neither.
        self.heal_vanished_theses().await;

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
                    if let Some(archive) = self.archive_handle() {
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
                self.ctx.book.sync_protection(&position.symbol).await;
            }
        }

        // Wallet parity audit
        self.audit_wallet_parity(account.wallet);

        self.venue_ok.store(mode_verified, Ordering::Relaxed);
        self.ctx.bus.publish(
            "reconcile",
            serde_json::json!({
                "positions": account.positions.len(),
                "equity": account.equity.to_string(),
            }),
        );
        // The book was read; the account is only usable if its mode was
        // verified by this read or by an earlier answered one.
        mode_verified
    }

    async fn force_reconcile(&self) {
        self.reconcile_due.store(true, Ordering::Relaxed);
    }

    fn venue_ok(&self) -> bool {
        self.venue_ok.load(Ordering::Relaxed)
    }

    fn set_archive(&self, archive: Option<Arc<Archive>>) {
        *self.archive.lock().unwrap() = archive;
    }

    fn as_any(&self) -> Option<&dyn std::any::Any> {
        Some(self)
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
            // The thesis carries the start of this round trip; an exit the
            // cycle already booked is already in the books. Neither may be
            // booked again, and a fill from either is not this close.
            let since_ms = self.round_trip_since_ms(symbol);
            let fills = match self.ctx.exec.fills_since(symbol, since_ms).await {
                Ok(fills) => fills,
                Err(err) => {
                    tracing::debug!(
                        symbol,
                        %err,
                        "venue fills unreadable for the vanished position"
                    );
                    continue;
                }
            };
            let close =
                match closing_fill(pos.side.exit_side(), Some(pos.qty.abs()), &fills, since_ms) {
                    Ok(close) => close,
                    Err(reason) => {
                        tracing::debug!(symbol, %reason, "venue fills do not close the position");
                        continue;
                    }
                };
            let fill = Fill {
                symbol: symbol.clone(),
                side: close.side,
                qty: close.qty,
                price: close.price,
                fee: close.fee,
                leverage: pos.leverage,
            };
            let pnl = self.ctx.book.apply_exit(&fill, "reconciled", false).await;
            tracing::debug!(symbol = %fill.symbol, pnl = %pnl, "reconciled close booked");
            booked.push(symbol.clone());
        }
        booked
    }

    /// Book closes the local book never saw. The live ledger is rebuilt
    /// from the venue at boot, so a position that closed while the engine was
    /// down leaves no local trace at all: `book_vanished` sees an empty book,
    /// the wallet delta lands as an `adjustment`, and the thesis stays open
    /// on the dashboard forever. Here the journal is the other half of the
    /// record: an open thesis whose coin is flat at the venue and flat
    /// locally is a ghost. Book its close from the venue's own fills, or
    /// report that it cannot be booked — never leave it silent.
    async fn heal_vanished_theses(&self) {
        let open = match self.ctx.memory.open_theses() {
            Ok(theses) => theses,
            Err(err) => {
                tracing::warn!("open theses unreadable; skipping vanished-thesis heal: {err}");
                return;
            }
        };
        if open.is_empty() {
            return;
        }
        let held: std::collections::HashSet<String> = self
            .ctx
            .ledger
            .read()
            .await
            .positions
            .keys()
            .cloned()
            .collect();
        for thesis in open {
            if held.contains(&thesis.coin) {
                continue;
            }
            self.heal_thesis(&thesis).await;
        }
    }

    /// One ghost thesis: book its close from the venue's fill history.
    /// Skip hold-side theses: they represent a decision to not enter a position,
    /// not an actual position that needs healing.
    async fn heal_thesis(&self, thesis: &Thesis) {
        if thesis.side == "hold" {
            return;
        }
        let coin = thesis.coin.as_str();
        let exit_side = if thesis.side == "long" {
            Side::Short
        } else {
            Side::Long
        };
        // Fills a visible exit already booked are not this heal's to book:
        // a trim the cycle saw is still a fill in the venue's history.
        let since_ms = self.heal_since_ms(thesis);
        let fills = match self.ctx.exec.fills_since(coin, since_ms).await {
            Ok(fills) => fills,
            Err(err) => {
                self.report_unhealed(thesis, &format!("venue fills unreadable: {err}"));
                return;
            }
        };
        let Some(entry) = thesis.entry_px.filter(|entry| *entry > Decimal::ZERO) else {
            self.report_unhealed(thesis, "thesis carries no entry price");
            return;
        };
        let want = thesis
            .size_usd
            .filter(|size| *size > Decimal::ZERO)
            .map(|size| size / entry);
        let close = match closing_fill(exit_side, want, &fills, since_ms) {
            Ok(close) => close,
            Err(reason) => {
                self.report_unhealed(thesis, &reason);
                return;
            }
        };
        let gross = if thesis.side == "long" {
            (close.price - entry) * close.qty
        } else {
            (entry - close.price) * close.qty
        };
        let pnl = gross - close.fee;
        let (edge, stated) = crate::agent::book::thesis_edge(Some(thesis));
        let risk = thesis
            .size_usd
            .zip(thesis.stop_px)
            .and_then(|(size, stop)| {
                let risk = size * (entry - stop).abs() / entry;
                (!risk.is_zero()).then_some(risk)
            });
        let r_multiple = risk.map(|risk| pnl / risk);
        if let Err(err) = self
            .ctx
            .memory
            .record_trade(coin, edge.as_str(), pnl, r_multiple)
        {
            tracing::warn!(coin, "healed close could not be booked: {err}");
            return;
        }
        if let Some(confidence) = stated {
            let realised = if pnl > Decimal::ZERO { 1.0 } else { 0.0 };
            let brier = crate::agent::metrics::brier(confidence, &[realised]);
            let _ =
                self.ctx
                    .memory
                    .append_calibration_for(edge.as_str(), confidence, realised, brier);
            if let Some(archive) = self.archive_handle() {
                archive.append_daily(
                    "calibration",
                    &serde_json::json!({
                        "ts": chrono::Utc::now().to_rfc3339(),
                        "said": confidence,
                        "realised": realised,
                        "brier": brier,
                        "pnl": pnl.to_string(),
                        "exit": "reconcile",
                    }),
                );
            }
        }
        if let Err(err) = self.ctx.memory.close_thesis(coin) {
            tracing::warn!(coin, "healed close could not close thesis: {err}");
        }
        // The wallet moved when the venue filled; the parity audit may have
        // booked that move as one or more `adjustment` rows before this heal
        // ran. When those adjustments already account for about this much of
        // the move, re-base the checkpoint's booked side so the audit does
        // not book the same money a second time. Otherwise leave the
        // checkpoint alone: the audit runs after this and books the
        // (small, honest) residual itself.
        let prior = self
            .ctx
            .memory
            .adjustment_since(thesis.created)
            .unwrap_or_default();
        let mostly = Decimal::from(8);
        let whole = Decimal::from(10);
        if !pnl.is_zero()
            && ((prior > Decimal::ZERO) == (pnl > Decimal::ZERO))
            && prior.abs() * whole >= pnl.abs() * mostly
        {
            if let Err(err) = self
                .ctx
                .memory
                .bump_wallet_checkpoint_booked(&self.ctx.config.venue, pnl)
            {
                tracing::warn!(coin, "parity checkpoint not re-based: {err}");
            }
        }
        let text = format!(
            "closed at the venue while the local book was empty; booked from the venue fill: \
             {} {} @ {} (thesis #{}, edge {}), pnl {}",
            close.qty,
            if thesis.side == "long" {
                "sold"
            } else {
                "bought"
            },
            close.price,
            thesis.id,
            edge.as_str(),
            pnl
        );
        let _ = self
            .ctx
            .memory
            .append_journal("reconcile_close", Some(coin), &text, "", None);
        if let Some(archive) = self.archive_handle() {
            archive.append_daily(
                "theses",
                &serde_json::json!({
                    "event": "close",
                    "coin": coin,
                    "thesis": thesis.thesis,
                    "invalidation": thesis.invalidation,
                    "edge_class": edge.as_str(),
                }),
            );
            archive.append_daily(
                "fills",
                &serde_json::json!({
                    "symbol": coin,
                    "side": close.side,
                    "qty": close.qty.to_string(),
                    "price": close.price.to_string(),
                    "exit": "reconcile",
                    "ts": chrono::Utc::now().to_rfc3339(),
                }),
            );
        }
        alerts::send(format!("autobees: {text}"));
    }

    /// A ghost thesis we cannot book: say so, at most once per few hours for
    /// the same diagnosis, so the journal and the operator learn about it
    /// without spamming — and learn again when the reason changes.
    fn report_unhealed(&self, thesis: &Thesis, why: &str) {
        let marker = format!("heal_pending thesis {}", thesis.id);
        let key = format!("heal_pending:{}", thesis.id);
        let now = chrono::Utc::now().timestamp();
        let previous = self.ctx.memory.meta_mode(&key).ok().flatten();
        if let Some(previous) = previous.as_deref() {
            if let Some((reported, reason)) = previous.split_once('|') {
                let reported = reported.parse::<i64>().unwrap_or(0);
                if reason == why && now.saturating_sub(reported) < UNHEALED_REPEAT_SECS {
                    return;
                }
            }
        }
        let text = format!(
            "{marker} ({} {} opened {}): {why}; thesis left open for manual review",
            thesis.coin, thesis.side, thesis.created
        );
        let _ = self
            .ctx
            .memory
            .append_journal("unbooked_pnl", Some(&thesis.coin), &text, "", None);
        let _ = self.ctx.memory.set_meta_mode(&key, &format!("{now}|{why}"));
        alerts::send(format!("autobees: {text}"));
    }

    /// The lower edge of the window in which this coin's current round trip
    /// can have closed: the thesis's own start, or the last exit already
    /// booked for the coin, whichever is later. A fill from an earlier round
    /// trip is not this position's close, and a fill the cycle already booked
    /// must not be booked twice.
    fn round_trip_since_ms(&self, coin: &str) -> i64 {
        let opened = self
            .ctx
            .memory
            .open_thesis_by_coin(coin)
            .ok()
            .flatten()
            .map_or(0, |thesis| thesis.created.saturating_mul(1000));
        let booked = self
            .ctx
            .memory
            .last_trade_ts(coin)
            .ok()
            .flatten()
            .map_or(0, |ts| ts.saturating_mul(1000).saturating_add(1));
        opened.max(booked)
    }

    /// The heal's window: the round trip, and never before the thesis opened.
    fn heal_since_ms(&self, thesis: &Thesis) -> i64 {
        self.round_trip_since_ms(&thesis.coin)
            .max(thesis.created.saturating_mul(1000))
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

/// A close rebuilt from the venue's own fills.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Closing {
    side: Side,
    qty: Decimal,
    price: Decimal,
    fee: Decimal,
}

/// How long the same unbookable-thesis diagnosis stays quiet. Long enough to
/// keep the journal readable, short enough that an unresolved close is still
/// raised again the same day.
const UNHEALED_REPEAT_SECS: i64 = 6 * 60 * 60;

/// Rebuild the close of a position from the fills the venue reports for the
/// window that could contain it.
///
/// The window is the position's own lifetime: a fill from an earlier round
/// trip is not its close, however new it looks in a page of history. The
/// fills must also be on the closing side and cover the whole size — a
/// smaller fill is a trim the venue already priced, and booking it against a
/// position the venue no longer holds would leave a phantom remainder whose
/// PnL is never booked.
fn closing_fill(
    exit_side: Side,
    want: Option<Decimal>,
    fills: &[crate::exchange::types::VenueFill],
    since_ms: i64,
) -> Result<Closing, String> {
    let usable: Vec<&crate::exchange::types::VenueFill> = fills
        .iter()
        .filter(|fill| {
            fill.qty > Decimal::ZERO
                && fill.price > Decimal::ZERO
                && fill.ts_ms > 0
                && fill.ts_ms >= since_ms
                && fill.side == exit_side
        })
        .collect();
    if usable.is_empty() {
        let newest = fills
            .iter()
            .filter(|fill| fill.qty > Decimal::ZERO && fill.ts_ms > 0)
            .max_by_key(|fill| fill.ts_ms);
        return Err(match newest {
            Some(fill) => format!(
                "no closing fill at or after {since_ms}ms (newest venue fill: side {:?} qty {} @ {} at {}ms)",
                fill.side, fill.qty, fill.price, fill.ts_ms
            ),
            None => format!("no venue fill at or after {since_ms}ms"),
        });
    }
    // The close is the *newest* fills, however many it takes to cover what is
    // left of the position. Walking backwards keeps a trim that was already
    // booked out of the average, even when its fill shares the window.
    let mut qty = Decimal::ZERO;
    let mut notional = Decimal::ZERO;
    let mut fee = Decimal::ZERO;
    for fill in usable.iter().rev() {
        qty += fill.qty;
        notional += fill.qty * fill.price;
        fee += fill.fee;
        if want.is_some_and(|want| want > Decimal::ZERO && covers(qty, want)) {
            break;
        }
    }
    if let Some(want) = want.filter(|want| *want > Decimal::ZERO) {
        if !covers(qty, want) {
            return Err(format!(
                "venue fills cover {qty} of a {want} position at or after {since_ms}ms; \
                 the close cannot be priced in full"
            ));
        }
    }
    let Some(price) = notional.checked_div(qty) else {
        return Err("venue fills carry no quantity".into());
    };
    Ok(Closing {
        side: exit_side,
        qty: want.map_or(qty, |want| want.min(qty)),
        price,
        fee,
    })
}

/// `got` covers `want` within the rounding a venue's lot size allows. A close
/// booked a few dust units short is still a close.
fn covers(got: Decimal, want: Decimal) -> bool {
    want <= Decimal::ZERO || got >= want * Decimal::new(999, 3)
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex as StdMutex;

    use crate::agent::types::FloorDecision;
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
        let ledger = Arc::new(RwLock::new(Ledger::default()));
        let marks = Arc::new(RwLock::new(HashMap::new()));
        let bus = EventBus::default();
        let protect: Arc<dyn crate::agent::protection::VenueProtection> =
            Arc::new(crate::agent::protection::VenueProtectionSync::new(
                exec.clone(),
                ledger.clone(),
                memory.clone(),
                bus.clone(),
            ));
        let book = Arc::new(crate::agent::book::Book::new(
            ledger.clone(),
            marks.clone(),
            memory.clone(),
            bus.clone(),
            protect,
            "live".into(),
            Decimal::ZERO,
        ));
        LiveReconciler::new(ReconcilerContext {
            ledger,
            marks,
            memory,
            exec,
            exec_lock: Arc::new(tokio::sync::Mutex::new(())),
            venue: Arc::new(StubVenue),
            config: Arc::new(ReconcileConfig {
                venue: "mainnet".into(),
                ..ReconcileConfig::default()
            }),
            bus,
            archive: None,
            book,
        })
    }

    #[test]
    fn the_live_reconciler_archive_cell_can_be_set_after_construction() {
        let dir = tempfile::tempdir().unwrap();
        let archive = Arc::new(crate::archive::Archive::new(dir.path(), "live", 1));
        let memory = Arc::new(Memory::in_memory_with_mode("live").unwrap());
        let exec = Arc::new(ParityExec {
            wallet: StdMutex::new(Decimal::ZERO),
            funding: StdMutex::new(Decimal::ZERO),
        });
        // The production state: with_venue builds the reconciler before
        // with_archive runs, so the cell starts empty.
        let reconciler = live_reconciler(memory, exec);
        assert!(reconciler.archive_handle().is_none());
        reconciler.set_archive(Some(archive));
        assert!(reconciler.archive_handle().is_some());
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

    struct HealExec {
        wallet: StdMutex<Decimal>,
        /// Every fill the venue would report for the symbol, whatever its
        /// age. Deliberately unfiltered: the reconciler must not trust a fill
        /// the window excludes just because an executor handed it over.
        fills: Vec<crate::exchange::types::VenueFill>,
    }

    #[async_trait::async_trait]
    impl Executor for HealExec {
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
        async fn fills_since(
            &self,
            symbol: &str,
            _since_ms: i64,
        ) -> Result<Vec<crate::exchange::types::VenueFill>, ExchangeError> {
            Ok(self
                .fills
                .iter()
                .filter(|fill| fill.symbol == symbol)
                .cloned()
                .collect())
        }
    }

    fn heal_reconciler(memory: Arc<Memory>, exec: Arc<HealExec>) -> LiveReconciler {
        heal_reconciler_with_book(memory, exec, Ledger::default())
    }

    fn heal_reconciler_with_book(
        memory: Arc<Memory>,
        exec: Arc<HealExec>,
        local: Ledger,
    ) -> LiveReconciler {
        let exec: Arc<dyn Executor> = exec;
        let ledger = Arc::new(RwLock::new(local));
        let marks = Arc::new(RwLock::new(HashMap::new()));
        let bus = EventBus::default();
        let protect: Arc<dyn crate::agent::protection::VenueProtection> =
            Arc::new(crate::agent::protection::VenueProtectionSync::new(
                exec.clone(),
                ledger.clone(),
                memory.clone(),
                bus.clone(),
            ));
        let book = Arc::new(crate::agent::book::Book::new(
            ledger.clone(),
            marks.clone(),
            memory.clone(),
            bus.clone(),
            protect,
            "live".into(),
            Decimal::ZERO,
        ));
        LiveReconciler::new(ReconcilerContext {
            ledger,
            marks,
            memory,
            exec,
            exec_lock: Arc::new(tokio::sync::Mutex::new(())),
            venue: Arc::new(StubVenue),
            config: Arc::new(ReconcileConfig {
                venue: "mainnet".into(),
                ..ReconcileConfig::default()
            }),
            bus,
            archive: None,
            book,
        })
    }

    fn seed_open_short(memory: &Memory) {
        memory
            .upsert_thesis(&crate::agent::memory::Thesis {
                id: 0,
                coin: "BTCUSDT".into(),
                side: "short".into(),
                thesis: "test edge".into(),
                invalidation: "stop".into(),
                edge_class: "news".into(),
                created: chrono::Utc::now().timestamp() - 3600,
                closed: false,
                confidence: 0.6,
                entry_px: Some(Decimal::from(100)),
                stop_px: Some(Decimal::from(110)),
                size_usd: Some(Decimal::from(1000)),
                floor_decision: FloorDecision::Admit,
                floor_reason: String::new(),
                stop_distance_pct: None,
                target_multiple: None,
                cost_ratio_realised: None,
                slippage_bps: None,
            })
            .unwrap();
    }

    /// The local book still holding the short the venue has already closed.
    fn holding_short() -> Ledger {
        Ledger {
            cash: Decimal::ZERO,
            margin_used: Decimal::ZERO,
            positions: HashMap::from([(
                "BTCUSDT".to_string(),
                crate::ledger::Position {
                    symbol: "BTCUSDT".into(),
                    side: Side::Short,
                    qty: Decimal::from(-10),
                    entry: Decimal::from(100),
                    leverage: 5.0,
                    stop_px: Some(Decimal::from(110)),
                    take_profit_px: None,
                },
            )]),
        }
    }

    fn venue_fill(
        side: Side,
        qty: i64,
        price: i64,
        fee_cents: i64,
        ts_ms: i64,
    ) -> crate::exchange::types::VenueFill {
        crate::exchange::types::VenueFill {
            symbol: "BTCUSDT".into(),
            side,
            qty: Decimal::from(qty),
            price: Decimal::from(price),
            fee: Decimal::new(fee_cents, 2),
            ts_ms,
        }
    }

    #[tokio::test]
    async fn a_venue_side_close_the_local_book_never_saw_is_booked() {
        let memory = Arc::new(Memory::in_memory_with_mode("live").unwrap());
        seed_open_short(&memory);
        let exec = Arc::new(HealExec {
            wallet: StdMutex::new(Decimal::from(1_000)),
            fills: vec![venue_fill(
                Side::Long,
                10,
                90,
                10,
                chrono::Utc::now().timestamp_millis(),
            )],
        });
        let reconciler = heal_reconciler(memory.clone(), exec);

        assert!(reconciler.reconcile().await);

        assert!(memory.open_theses().unwrap().is_empty());
        let trades = memory.closed_trades(5).unwrap();
        assert_eq!(trades.len(), 1);
        // (100 entry − 90 exit) × 10 − 0.1 fee = 99.9
        assert_eq!(trades[0].pnl, Decimal::new(999, 1));
        assert_eq!(memory.calibration_rows(5).unwrap().len(), 1);
        let journal = memory
            .recent_journal_kinds(&["reconcile_close"], 5)
            .unwrap();
        assert_eq!(journal.len(), 1);
    }

    #[tokio::test]
    async fn a_venue_side_close_without_a_usable_fill_keeps_the_thesis_and_reports() {
        let memory = Arc::new(Memory::in_memory_with_mode("live").unwrap());
        seed_open_short(&memory);
        let exec = Arc::new(HealExec {
            wallet: StdMutex::new(Decimal::from(1_000)),
            fills: Vec::new(),
        });
        let reconciler = heal_reconciler(memory.clone(), exec);

        assert!(reconciler.reconcile().await);

        assert_eq!(memory.open_theses().unwrap().len(), 1);
        let journal = memory.recent_journal_kinds(&["unbooked_pnl"], 5).unwrap();
        assert!(
            journal
                .iter()
                .any(|entry| entry.text.contains("heal_pending"))
        );
    }

    /// The incident this guards against: the venue's history page held only a
    /// fill from the *previous* round trip, on the closing side and with a
    /// plausible price. It must not be booked as this position's close.
    #[tokio::test]
    async fn a_stale_closing_fill_is_not_booked_as_this_positions_close() {
        let memory = Arc::new(Memory::in_memory_with_mode("live").unwrap());
        seed_open_short(&memory);
        let opened_ms = (chrono::Utc::now().timestamp() - 3_600) * 1_000;
        let exec = Arc::new(HealExec {
            wallet: StdMutex::new(Decimal::from(1_000)),
            fills: vec![venue_fill(Side::Long, 10, 90, 10, opened_ms - 300_000)],
        });
        let reconciler = heal_reconciler_with_book(memory.clone(), exec, holding_short());

        assert!(reconciler.reconcile().await);

        assert!(
            memory.closed_trades(5).unwrap().is_empty(),
            "a fill from before the position existed is not its close"
        );
        assert_eq!(memory.open_theses().unwrap().len(), 1);
        let journal = memory.recent_journal_kinds(&["unbooked_pnl"], 5).unwrap();
        assert!(
            journal
                .iter()
                .any(|entry| entry.text.contains("heal_pending")),
            "the unbookable close must be reported: {journal:?}"
        );
    }

    /// A closing fill smaller than the position is a trim the venue already
    /// priced. Booking it against a position the venue no longer holds leaves
    /// a phantom remainder whose PnL is never booked.
    #[tokio::test]
    async fn a_partial_closing_fill_does_not_book_a_phantom_remainder() {
        let memory = Arc::new(Memory::in_memory_with_mode("live").unwrap());
        seed_open_short(&memory);
        let exec = Arc::new(HealExec {
            wallet: StdMutex::new(Decimal::from(1_000)),
            fills: vec![venue_fill(
                Side::Long,
                1,
                90,
                1,
                chrono::Utc::now().timestamp_millis(),
            )],
        });
        let reconciler = heal_reconciler_with_book(memory.clone(), exec, holding_short());

        assert!(reconciler.reconcile().await);

        assert!(
            memory.closed_trades(5).unwrap().is_empty(),
            "0.1 of a 10 position is not that position's close"
        );
        assert_eq!(memory.open_theses().unwrap().len(), 1);
    }

    /// A trim the cycle already booked is in the venue's history too. The
    /// close is the newest fills that cover what is left of the position, not
    /// a blend of the booked trim and the close.
    #[test]
    fn the_close_is_the_newest_fills_that_cover_the_remaining_position() {
        let now_ms = chrono::Utc::now().timestamp_millis();
        let fills = vec![
            venue_fill(Side::Long, 4, 90, 5, now_ms - 120_000),
            venue_fill(Side::Long, 6, 92, 5, now_ms),
        ];
        let close = closing_fill(Side::Long, Some(Decimal::from(6)), &fills, 0).unwrap();
        assert_eq!(close.qty, Decimal::from(6));
        assert_eq!(close.price, Decimal::from(92), "not the trim's 90");
        assert_eq!(close.fee, Decimal::new(5, 2));
    }

    /// The close is the sum of the exit fills, priced at their weighted
    /// average — not whichever single row the page happened to end on.
    #[tokio::test]
    async fn a_vanished_position_is_booked_from_the_whole_of_its_exit_fills() {
        let memory = Arc::new(Memory::in_memory_with_mode("live").unwrap());
        seed_open_short(&memory);
        let now_ms = chrono::Utc::now().timestamp_millis();
        let exec = Arc::new(HealExec {
            wallet: StdMutex::new(Decimal::from(1_000)),
            fills: vec![
                venue_fill(Side::Long, 4, 90, 5, now_ms - 1_000),
                venue_fill(Side::Long, 6, 92, 5, now_ms),
            ],
        });
        let reconciler = heal_reconciler_with_book(memory.clone(), exec, holding_short());

        assert!(reconciler.reconcile().await);

        let trades = memory.closed_trades(5).unwrap();
        assert_eq!(trades.len(), 1);
        // vwap 91.2: (100 − 91.2) × 10 − 0.10 = 87.9
        assert_eq!(trades[0].pnl, Decimal::new(879, 1));
        assert!(!trades[0].partial);
        assert!(memory.open_theses().unwrap().is_empty());
    }

    /// The same aggregation on the heal path, where the local book is empty
    /// and the thesis is the only record left.
    #[tokio::test]
    async fn heal_books_the_aggregate_of_the_exit_fills() {
        let memory = Arc::new(Memory::in_memory_with_mode("live").unwrap());
        seed_open_short(&memory);
        let now_ms = chrono::Utc::now().timestamp_millis();
        let exec = Arc::new(HealExec {
            wallet: StdMutex::new(Decimal::from(1_000)),
            fills: vec![
                venue_fill(Side::Long, 4, 90, 5, now_ms - 1_000),
                venue_fill(Side::Long, 6, 92, 5, now_ms),
            ],
        });
        let reconciler = heal_reconciler(memory.clone(), exec);

        assert!(reconciler.reconcile().await);

        let trades = memory.closed_trades(5).unwrap();
        assert_eq!(trades.len(), 1);
        assert_eq!(trades[0].pnl, Decimal::new(879, 1));
        assert!(memory.open_theses().unwrap().is_empty());
    }

    /// A heal that cannot price the whole size must say so, name the shortfall
    /// and leave the thesis for a human — never book a fraction as the close.
    #[tokio::test]
    async fn a_heal_that_cannot_cover_the_thesis_size_stays_open() {
        let memory = Arc::new(Memory::in_memory_with_mode("live").unwrap());
        seed_open_short(&memory);
        let exec = Arc::new(HealExec {
            wallet: StdMutex::new(Decimal::from(1_000)),
            fills: vec![venue_fill(
                Side::Long,
                1,
                90,
                1,
                chrono::Utc::now().timestamp_millis(),
            )],
        });
        let reconciler = heal_reconciler(memory.clone(), exec);

        assert!(reconciler.reconcile().await);

        assert!(memory.closed_trades(5).unwrap().is_empty());
        assert_eq!(memory.open_theses().unwrap().len(), 1);
        let journal = memory.recent_journal_kinds(&["unbooked_pnl"], 5).unwrap();
        assert!(
            journal
                .iter()
                .any(|entry| entry.text.contains("cover 1 of a 10 position")),
            "the report must name the shortfall: {journal:?}"
        );
    }

    /// One diagnosis, one alert. A second reconcile that sees the same thing
    /// must not fill the journal with the same line every five minutes.
    #[tokio::test]
    async fn the_same_unhealed_diagnosis_is_reported_once() {
        let memory = Arc::new(Memory::in_memory_with_mode("live").unwrap());
        seed_open_short(&memory);
        let exec = Arc::new(HealExec {
            wallet: StdMutex::new(Decimal::from(1_000)),
            fills: Vec::new(),
        });
        let reconciler = heal_reconciler(memory.clone(), exec);

        assert!(reconciler.reconcile().await);
        assert!(reconciler.reconcile().await);

        let journal = memory.recent_journal_kinds(&["unbooked_pnl"], 10).unwrap();
        let healed = journal
            .iter()
            .filter(|entry| entry.text.contains("heal_pending"))
            .count();
        assert_eq!(healed, 1, "one report per diagnosis: {journal:?}");
    }
}
