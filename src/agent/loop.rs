use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use rust_decimal::Decimal;
use rust_decimal::prelude::ToPrimitive;
use tokio::sync::RwLock;
use tokio_util::sync::CancellationToken;

use crate::agent::channels;
use crate::agent::diagnose;
use crate::agent::evolution;
use crate::agent::guard::Guard;
use crate::agent::memory::{Memory, Thesis};
use crate::agent::metrics;
use crate::agent::perception::{Judge, perceive};
use crate::agent::risk::RiskContext;
use crate::agent::sizing;
use crate::agent::spend::SpendTracker;
use crate::agent::tools::ToolCtx;
use crate::agent::triggers;
use crate::agent::types::{Action, EdgeClass, QueenDecision, QueenIntent};
use crate::agent::validate::{
    MarginView, RejectReason, VenueView, partition_actions, partition_invalid,
    physical_validate,
};
use crate::agent::workers::{WorkerMemo, WorkerService, WorkerSpec};
use crate::alerts;
use crate::archive::Archive;
use crate::events::EventBus;
use crate::exchange::types::{Executor, Fill, MarketApi, OrderReq, Side, VenueAccount};
use crate::ledger::Ledger;
use crate::market::rss_news::NewsApi;
use crate::market::trend_cal::TrendCalCache;
use crate::snapshot::Snapshot;

#[async_trait]
pub trait DecisionMaker: Send + Sync {
    async fn decide(&self, ctx: &ToolCtx<'_>) -> QueenDecision;

    /// Decide with this cycle's worker memos. The default ignores them so
    /// non-LLM makers stay inert.
    async fn decide_with(&self, ctx: &ToolCtx<'_>, _memos: &[WorkerMemo]) -> QueenDecision {
        self.decide(ctx).await
    }

    /// Decide with `playbook` standing in for the active one. The default
    /// ignores the override so non-LLM makers stay inert.
    async fn decide_under(&self, ctx: &ToolCtx<'_>, _playbook: &str) -> QueenDecision {
        self.decide(ctx).await
    }

    /// Propose a new playbook body at evolution cadence. `None` disables
    /// evolution for this maker.
    async fn propose_playbook(&self, _ctx: &ToolCtx<'_>) -> Option<String> {
        None
    }
}

#[derive(Debug, Clone)]
pub struct LoopConfig {
    pub agent_enabled: bool,
    pub max_positions: usize,
    /// The maximum loss from entry to stop, as a fraction of equity.
    pub max_risk_pct: Decimal,
    /// The largest round-trip cost the engine will pay as a fraction of the
    /// distance to the stop.
    pub cost_ratio_max: Decimal,
    /// Taker fee per side, in basis points.
    pub taker_bps: f64,
    /// Assumed slippage per side, in basis points.
    pub slip_bps: f64,
    /// Funding accrued over the intended hold, in basis points.
    pub funding_bps: f64,
    pub review_secs: u64,
    pub tick_secs: u64,
    pub trigger_candle: String,
    pub move_atr: f64,
    pub stop_proximity_atr: f64,
    /// A protection change is refused when the mark is older than this.
    /// `0` disables the age check.
    pub protection_max_mark_age_secs: u64,
    /// The playbook says never widen. This is the owner's explicit bypass.
    pub allow_protection_widen: bool,
    /// How many coins one decision may add to the post-decision evidence
    /// sweep. Each coin costs three worker calls; `0` disables the sweep.
    pub decision_max_coins: usize,
    pub evolve_trades: usize,
    pub shadow_trades: usize,
    pub supersede_brier: f64,
    /// Closed trades needed before the evolution path opens at all. Without
    /// it, a Queen that trades rarely never reaches a multiple of
    /// `evolve_trades` and the playbook is never written.
    pub evolve_min_trades: u64,
    /// Calibration samples needed before a Brier score means anything.
    pub supersede_min_samples: i64,
    /// The own-record hit rate below which the per-trade risk cap is halved.
    pub degraded_hit_rate: f64,
    /// Own-mode calibration samples needed before that brake applies.
    pub degraded_min_samples: i64,
    /// A new short at or below this 1h range position is refused; so is a
    /// new long at or above the high one.
    pub range_chase_low: f64,
    pub range_chase_high: f64,
    /// Kept for compatibility. Queen proposals always shadow; this flag does
    /// not permit activating one without the A/B window.
    pub playbook_auto_approve: bool,
    pub workers_per_decision: usize,
    pub watchlist: Vec<String>,
    pub universe_max: usize,
    pub mode: String,
    pub start_cash: Decimal,
    /// Where an activated version's tracked copy is written. Production
    /// resolves `PLAYBOOK_EXPORT_DIR`, defaulting to `docs/playbook`; the
    /// default here keeps tests out of the tracked docs tree.
    pub playbook_export_dir: std::path::PathBuf,
    /// The paper fee rate in basis points. The shadow replay uses it so both
    /// books are compared net of the same fees the live path pays.
    pub sim_fee_bps: Decimal,
    pub perception_gate: f64,
    /// How often a live engine reconciles its book with the venue.
    pub reconcile_secs: u64,
}

impl Default for LoopConfig {
    fn default() -> Self {
        Self {
            agent_enabled: true,
            max_positions: 10,
            max_risk_pct: Decimal::new(1, 2),
            cost_ratio_max: Decimal::new(35, 2),
            taker_bps: 5.0,
            slip_bps: 2.0,
            funding_bps: 1.0,
            review_secs: 3600,
            tick_secs: 10,
            trigger_candle: "15m".into(),
            move_atr: 1.0,
            stop_proximity_atr: 0.3,
            protection_max_mark_age_secs: 120,
            allow_protection_widen: false,
            decision_max_coins: 2,
            evolve_trades: 50,
            shadow_trades: 25,
            supersede_brier: 0.35,
            evolve_min_trades: 10,
            supersede_min_samples: 5,
            degraded_hit_rate: 0.5,
            degraded_min_samples: 3,
            range_chase_low: crate::agent::sizing::RANGE_CHASE_LOW,
            range_chase_high: crate::agent::sizing::RANGE_CHASE_HIGH,
            playbook_auto_approve: false,
            workers_per_decision: 4,
            watchlist: vec!["BTCUSDT".into(), "ETHUSDT".into()],
            universe_max: 0,
            mode: "paper".into(),
            start_cash: Decimal::from(10_000),
            playbook_export_dir: std::path::PathBuf::from("data/playbook"),
            sim_fee_bps: Decimal::from(4),
            perception_gate: 0.5,
            reconcile_secs: 300,
        }
    }
}

pub struct QueenLoop {
    pub memory: Arc<Memory>,
    pub ledger: Arc<RwLock<Ledger>>,
    pub marks: Arc<RwLock<HashMap<String, Decimal>>>,
    pub market: Option<Arc<dyn MarketApi>>,
    /// Per-symbol trend calibrations shared by every tool call.
    pub trend_cal: Option<Arc<TrendCalCache>>,
    pub venue: Option<Arc<dyn VenueView>>,
    pub workers: Option<Arc<dyn WorkerService>>,
    pub guard: Option<Guard>,
    pub judge: Option<Arc<dyn Judge>>,
    pub news: Option<Arc<dyn NewsApi>>,
    pub archive: Option<Arc<Archive>>,
    pub exec: Arc<dyn Executor>,
    pub bus: EventBus,
    pub snapshot: Arc<RwLock<Snapshot>>,
    pub cfg: LoopConfig,
    pub maker: Box<dyn DecisionMaker>,
    pub last_evolved: AtomicU64,
    /// The closed-trade count whose "playbook due" event was already published.
    /// Notification only: it never gates a proposal.
    pub last_due_notified: AtomicU64,
    pub peak_equity: std::sync::Mutex<Decimal>,
    /// Whether the high-water mark has ever reached the database. The first
    /// sample is written even when it equals the starting floor, because an
    /// unpersisted floor would be reseeded from `start_cash` on restart.
    pub peak_persisted: AtomicBool,
    pub funding: Arc<RwLock<HashMap<String, Decimal>>>,
    pub spend: Option<Arc<SpendTracker>>,
    pub shadow: tokio::sync::Mutex<Option<evolution::ShadowWindow>>,
    /// Serialises order execution with the background exit guard. The model
    /// turn is deliberately not under this lock.
    pub exec_lock: tokio::sync::Mutex<()>,
    pub started_at: i64,
    pub last_review_at: AtomicI64,
    /// The last scheduled review, not the last cycle. Event-driven cycles must
    /// not move it, and the dashboard's next-review ETA reads it.
    pub last_scheduled_review_at: AtomicI64,
    pub market_updated_at: AtomicI64,
    /// Monotonic decision-cycle counter; drives the fan-out coin rotation.
    pub cycle_count: AtomicU64,
    /// Owner pause. Stops new decisions; the exit guard keeps running.
    pub paused: Arc<AtomicBool>,
    /// Owner flatten request, consumed by the guard loop.
    pub flatten: Arc<tokio::sync::Notify>,
    /// True while the last reconcile found the local book diverging from the
    /// venue, or the venue could not be read at all. New risk is refused.
    pub venue_ok: AtomicBool,
    /// Set when the marks are too old to judge a stop, so the warning is
    /// written once per stale episode instead of every tick.
    stale_warned: AtomicBool,
    /// Set when something the engine did not control may have moved the
    /// venue book: an order error, a close with nothing to close, or a stop
    /// the guard could not place. The next tick reconciles.
    reconcile_due: AtomicBool,
}

impl QueenLoop {
    pub fn new(
        memory: Arc<Memory>,
        exec: Arc<dyn Executor>,
        maker: Box<dyn DecisionMaker>,
        cfg: LoopConfig,
    ) -> Self {
        let now = chrono::Utc::now().timestamp();
        let last_evolved = memory
            .meta_mode("evolution:last_closed")
            .ok()
            .flatten()
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(0);
        // A drawdown is measured from the account's high-water mark. The
        // starting equity is the floor, and the persisted peak lets a restart
        // keep the history instead of pretending it is flat again.
        let stored_peak = memory
            .meta(&format!("metrics:peak_equity:{}", cfg.mode))
            .ok()
            .flatten()
            .and_then(|value| value.parse::<Decimal>().ok());
        let peak_persisted = stored_peak.is_some();
        let peak_equity = stored_peak.unwrap_or(cfg.start_cash).max(cfg.start_cash);
        // A shadow window that outlived the process is still the same forward
        // A/B: a restart is not an evaluation, and half a sample is worse than
        // a resumed one.
        let shadow = memory.load_shadow();
        let snapshot = Snapshot {
            agent_enabled: cfg.agent_enabled,
            started_at: now,
            review_min: cfg.review_secs / 60,
            ..Snapshot::default()
        };
        // A live engine knows nothing about its book until the venue tells it.
        // It must not be able to open risk on the way up, even if the operator
        // resumes before the first reconcile.
        let venue_ok = cfg.mode != "live";
        Self {
            memory,
            ledger: Arc::new(RwLock::new(Ledger::default())),
            marks: Arc::new(RwLock::new(HashMap::new())),
            market: None,
            trend_cal: None,
            venue: None,
            workers: None,
            guard: None,
            judge: None,
            news: None,
            archive: None,
            exec,
            bus: EventBus::default(),
            snapshot: Arc::new(RwLock::new(snapshot)),
            cfg,
            maker,
            last_evolved: AtomicU64::new(last_evolved),
            last_due_notified: AtomicU64::new(0),
            peak_equity: std::sync::Mutex::new(peak_equity),
            peak_persisted: AtomicBool::new(peak_persisted),
            funding: Arc::new(RwLock::new(HashMap::new())),
            spend: None,
            shadow: tokio::sync::Mutex::new(shadow),
            exec_lock: tokio::sync::Mutex::new(()),
            started_at: now,
            last_review_at: AtomicI64::new(now),
            last_scheduled_review_at: AtomicI64::new(now),
            market_updated_at: AtomicI64::new(0),
            cycle_count: AtomicU64::new(0),
            paused: Arc::new(AtomicBool::new(false)),
            flatten: Arc::new(tokio::sync::Notify::new()),
            venue_ok: AtomicBool::new(venue_ok),
            stale_warned: AtomicBool::new(false),
            reconcile_due: AtomicBool::new(false),
        }
    }

    #[must_use]
    pub fn with_market(mut self, market: Arc<dyn MarketApi>) -> Self {
        self.market = Some(market);
        self
    }

    #[must_use]
    pub fn with_trend_cal(mut self, trend_cal: Arc<TrendCalCache>) -> Self {
        self.trend_cal = Some(trend_cal);
        self
    }

    #[must_use]
    pub fn with_venue(mut self, venue: Arc<dyn VenueView>) -> Self {
        self.venue = Some(venue);
        self
    }

    #[must_use]
    pub fn with_spend(mut self, spend: Arc<SpendTracker>) -> Self {
        self.spend = Some(spend);
        self
    }

    #[must_use]
    pub fn with_workers(mut self, workers: Arc<dyn WorkerService>) -> Self {
        self.workers = Some(workers);
        self
    }

    #[must_use]
    pub fn with_guard(mut self, guard: Guard) -> Self {
        self.guard = Some(guard);
        self
    }

    #[must_use]
    pub fn with_judge(mut self, judge: Arc<dyn Judge>) -> Self {
        self.judge = Some(judge);
        self
    }

    #[must_use]
    pub fn with_news(mut self, news: Arc<dyn NewsApi>) -> Self {
        self.news = Some(news);
        self
    }

    #[must_use]
    pub fn with_archive(mut self, archive: Arc<Archive>) -> Self {
        self.archive = Some(archive);
        self
    }

    /// Journal a code-level refusal and publish it live.
    ///
    /// A code veto is a refusal the CODE made — the evidence gate, the venue
    /// rules, the executor. It is not the Queen's own decision, so it does
    /// not belong in the `hold` kind with her rationales, and it is what the
    /// dashboard's "Code vetoes" card reads.
    fn record_code_veto(&self, coin: &str, reason: &str, decision_id: Option<i64>) {
        tracing::debug!(
            coin,
            reason,
            decision_id = decision_id.unwrap_or(0),
            "engine veto"
        );
        let _ = self
            .memory
            .append_journal("code_veto", Some(coin), reason, "", decision_id);
        self.bus.publish(
            "code_veto",
            serde_json::json!({ "coin": coin, "reason": reason }),
        );
    }

    /// Push the engine's protection for one symbol to the venue.
    ///
    /// The ledger is the intent; the venue is where it has to be true. Every
    /// call replaces the symbol's resting protective orders, so an add, a
    /// trim, a close and a stop update all converge on the same call.
    async fn sync_venue_protection(&self, symbol: &str) {
        if !self.exec.has_venue() {
            // Paper has no venue orders: the guard is the only exit authority.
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

    /// Reconcile the local book with the venue.
    ///
    /// The local ledger is a cache. A venue-side stop trigger, a missed
    /// response or a restart all leave it wrong, and only the venue knows the
    /// truth. This reads the account back, cancels protective orders left on
    /// coins that are flat, adopts the venue's positions, sizes and protection,
    /// and reports funding. It returns false when the venue could not be read,
    /// and new risk is refused until a reconcile succeeds.
    pub async fn reconcile(&self) -> bool {
        if self.cfg.mode != "live" {
            return true;
        }
        tracing::debug!("reconciling the local book with the venue");
        let account = match self.exec.account().await {
            Ok(Some(account)) => account,
            Ok(None) => {
                self.venue_ok.store(false, Ordering::Relaxed);
                let text = "live executor has no venue account; refusing new risk";
                tracing::debug!("{text}");
                let _ = self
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

        // A close-all order left on a flat coin would close the next position
        // opened there, at a price nobody chose today.
        for symbol in &account.orphan_orders {
            if let Err(err) = self
                .exec
                .sync_protection(symbol, Side::Long, Decimal::ZERO, None, None)
                .await
            {
                let text = format!("orphan orders not cancelled for {symbol}: {err}");
                let _ = self
                    .memory
                    .append_journal("reconcile", Some(symbol), &text, "", None);
                alerts::send(format!("autobees: {text}"));
            }
        }

        let local = self.ledger.read().await.clone();
        let notes: Vec<String>;
        {
            let _exec = self.exec_lock.lock().await;
            // An order may have filled while the three account calls were in
            // flight. Swapping the book then would erase that fill, so the
            // adoption is abandoned and retried on the next tick.
            let current = self.ledger.read().await.clone();
            if !same_book(&current, &local) {
                tracing::warn!("book changed during reconcile; retrying next tick");
                self.venue_ok.store(false, Ordering::Relaxed);
                self.reconcile_due.store(true, Ordering::Relaxed);
                return false;
            }
            // A position the venue no longer holds was closed while the engine
            // was not looking. Book it from the venue's own fill history
            // before the adoption overwrites the cash that says it happened.
            let booked = self.book_vanished(&local, &account).await;
            if !booked.is_empty() {
                tracing::debug!(symbols = ?booked, "booked positions the venue closed");
            }
            // The bookings changed the book, so the divergence notes and the
            // unbooked report must read the post-booking book.
            let local = self.ledger.read().await.clone();
            let mut adopted = Ledger::from_account(&account);
            let adopted_cash = adopted.cash;
            // A position the venue holds with no resting stop is a protection
            // gap, not a decision to drop the stop: keep the local intent and
            // let the convergence pass below put it back on the venue. A stop
            // the venue does have always wins, because it is the one that will
            // actually fire.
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
            *self.ledger.write().await = adopted;

            // Anything still local-only had no readable fill. The cash moved,
            // so say so: a difference between local and venue cash is either
            // a booked trade or an alert, never a silent write.
            let delta = adopted_cash - local.cash;
            let vanished_without_fill: Vec<&str> = local
                .positions
                .keys()
                .filter(|symbol| !account.positions.iter().any(|p| &p.symbol == *symbol))
                .map(String::as_str)
                .collect();
            if !vanished_without_fill.is_empty() && !delta.is_zero() {
                let text = format!(
                    "unbooked_pnl: {} closed at the venue without a readable fill; cash moved {delta}",
                    vanished_without_fill.join(", ")
                );
                let _ = self
                    .memory
                    .append_journal("unbooked_pnl", None, &text, "", None);
                self.bus.publish(
                    "unbooked_pnl",
                    serde_json::json!({
                        "symbols": vanished_without_fill,
                        "delta": delta.to_string(),
                    }),
                );
                alerts::send(format!("autobees: {text}"));
            }

            // A position the venue holds with no resting stop is unprotected
            // until someone notices. The convergence pass re-places a stop the
            // book has; this reports the case where the book has none.
            let mut gaps: Vec<String> = self
                .ledger
                .read()
                .await
                .positions
                .values()
                .filter(|p| p.stop_px.is_none())
                .map(|p| p.symbol.clone())
                .collect();
            // Sorted so the text is stable while the gap persists.
            // `alerts::send` dedupes identical text for ten minutes; an
            // unstable order would defeat it.
            gaps.sort();
            if !gaps.is_empty() {
                let text =
                    format!("protection_gap: {} held with no resting stop", gaps.join(", "));
                let _ = self
                    .memory
                    .append_journal("reconcile", None, &text, "", None);
                self.bus
                    .publish("protection_gap", serde_json::json!({ "symbols": gaps }));
                // No `reconcile_due` here: the periodic reconcile and the
                // convergence pass already retry, and a due flag would re-run
                // this on every tick for as long as the gap exists.
                alerts::send(format!("autobees: {text}"));
            }
        }

        if !notes.is_empty() {
            let text = format!(
                "venue and local book disagreed: {}; adopted the venue book",
                notes.join("; ")
            );
            let _ = self
                .memory
                .append_journal("reconcile", None, &text, "", None);
            self.bus
                .publish("reconcile", serde_json::json!({ "divergence": notes }));
            alerts::send(format!("autobees: {text}"));
        }

        // Funding is already inside the venue's wallet balance, so it is
        // reported rather than booked again. Booking it here would count the
        // same payment twice.
        let since = self
            .memory
            .meta("live:funding_since")
            .ok()
            .flatten()
            .and_then(|value| value.parse::<i64>().ok())
            .unwrap_or(0);
        if since > 0 {
            match self.exec.funding_since(since).await {
                Ok(amount) if !amount.is_zero() => {
                    let _ = self.memory.append_journal(
                        "funding",
                        None,
                        &format!("funding since last check: {amount} USDT"),
                        "",
                        None,
                    );
                    if let Some(archive) = &self.archive {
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
            .memory
            .set_meta("live:funding_since", &now_ms.to_string());

        // Converge the venue's protective orders on what the book now says.
        for position in &account.positions {
            let (stop, take_profit) = {
                let ledger = self.ledger.read().await;
                ledger
                    .positions
                    .get(&position.symbol)
                    .map_or((None, None), |p| (p.stop_px, p.take_profit_px))
            };
            if stop != position.stop_px || take_profit != position.take_profit_px {
                self.sync_venue_protection(&position.symbol).await;
            }
        }

        self.venue_ok.store(true, Ordering::Relaxed);
        self.bus.publish(
            "reconcile",
            serde_json::json!({
                "positions": account.positions.len(),
                "equity": account.equity.to_string(),
            }),
        );
        true
    }

    /// Close every open position at market. The owner's last resort: it does
    /// not ask the model and it does not wait for a stop.
    pub async fn flatten_all(&self) -> usize {
        let _exec = self.exec_lock.lock().await;
        let marks = self.marks.read().await.clone();
        let positions: Vec<crate::ledger::Position> = self
            .ledger
            .read()
            .await
            .positions
            .values()
            .cloned()
            .collect();
        tracing::debug!(positions = positions.len(), "flatten all requested");
        let mut closed = 0;
        for position in positions {
            let mark = marks
                .get(&position.symbol)
                .copied()
                .unwrap_or(position.entry);
            let req = crate::agent::guard::close_order(
                &position,
                mark,
                format!(
                    "abf{}{}",
                    &position.symbol[..position.symbol.len().min(16)],
                    chrono::Utc::now().timestamp_millis()
                ),
            );
            match self.exec.place(req).await {
                Ok(fill) if !fill.qty.is_zero() => {
                    tracing::debug!(
                        symbol = %fill.symbol,
                        side = ?fill.side,
                        qty = %fill.qty,
                        price = %fill.price,
                        "flatten fill"
                    );
                    if self.ledger.write().await.apply_fill(&fill).is_ok() {
                        let _ = self.memory.append_journal(
                            "flatten",
                            Some(&fill.symbol),
                            "closed by owner",
                            "",
                            None,
                        );
                        self.sync_venue_protection(&fill.symbol).await;
                        closed += 1;
                    }
                }
                Ok(_) => {}
                Err(err) => {
                    let text = format!("flatten failed for {}: {err}", position.symbol);
                    let _ = self.memory.append_journal(
                        "flatten",
                        Some(&position.symbol),
                        &text,
                        "",
                        None,
                    );
                    alerts::send(format!("autobees: {text}"));
                }
            }
        }
        self.bus
            .publish("flatten", serde_json::json!({ "closed": closed }));
        closed
    }

    /// True when the last successful mark refresh is older than three ticks
    /// (and never less than a minute). A stop judged against a stale price is
    /// a guess; the venue's resting stop is what protects that window.
    pub fn marks_are_stale(&self) -> bool {
        let updated = self.market_updated_at.load(Ordering::Relaxed);
        if updated == 0 {
            return true;
        }
        let limit = i64::try_from(self.cfg.tick_secs.max(1).saturating_mul(3))
            .unwrap_or(30)
            .max(60);
        chrono::Utc::now().timestamp().saturating_sub(updated) > limit
    }

    /// Record that the marks were refreshed just now. The runner calls it on
    /// every successful ticker; tests use it to say the feed is live.
    pub fn note_marks_now(&self) {
        self.market_updated_at
            .store(chrono::Utc::now().timestamp(), Ordering::Relaxed);
    }

    /// Run the exit guard: flatten any position whose stop is breached, apply
    /// the fills to the ledger, and persist the paper snapshot. Returns the
    /// number of closes placed. Runs before the cycle and never consults the
    /// model.
    ///
    /// A stop judged against a stale mark is not a stop, it is a guess, so the
    /// guard refuses to act when the feed has gone quiet. The venue's own
    /// resting stop still protects the position in that window.
    pub async fn guard_tick(&self) -> usize {
        let Some(guard) = &self.guard else {
            return 0;
        };
        let _exec = self.exec_lock.lock().await;
        let marks = self.marks.read().await.clone();
        let ledger = self.ledger.read().await.clone();
        tracing::debug!(
            positions = ledger.positions.len(),
            marks = marks.len(),
            stale = self.marks_are_stale(),
            "guard tick"
        );
        if !ledger.positions.is_empty() && self.marks_are_stale() {
            if !self.stale_warned.swap(true, Ordering::Relaxed) {
                let text = "marks are stale; the stop guard will not close on an old price";
                let _ = self.memory.append_journal("guard", None, text, "", None);
                alerts::send(format!("autobees: {text}"));
            }
            return 0;
        }
        self.stale_warned.store(false, Ordering::Relaxed);
        // A breached stop the guard could not close is either a dead venue
        // connection or a position the venue already closed on its own. Both
        // are reasons to re-read the account rather than retry blindly.
        let breached = ledger.positions.values().any(|position| {
            marks
                .get(&position.symbol)
                .is_some_and(|mark| crate::agent::guard::stop_breached(position, *mark))
        });
        let fills = guard.run(&ledger, &marks).await;
        tracing::debug!(breached, fills = fills.len(), "guard evaluated stops");
        if breached && fills.is_empty() && self.exec.has_venue() {
            self.reconcile_due.store(true, Ordering::Relaxed);
        }
        let mut closed = 0;
        for fill in fills {
            // The position may already be gone: a previous fill in this same
            // tick, or a close the Queen placed moments ago. Re-closing it
            // would double-count the PnL and re-fire the guard.
            let Some(pos) = self
                .ledger
                .read()
                .await
                .positions
                .get(&fill.symbol)
                .cloned()
            else {
                continue;
            };
            // The order carries the exact position quantity, so the fill
            // covers the whole position and leaves no dust behind. A dust
            // position keeps its stop and re-triggers the guard on the next
            // tick, which is how one position was closed three times.
            if fill.qty.is_zero() {
                continue;
            }
            // A fill larger than the position would flip the book to the
            // opposite side; the venue reduceOnly flag prevents that live,
            // and the paper path must not invent a short.
            if fill.qty > pos.qty.abs() {
                continue;
            }
            let pnl = self.book_exit(&fill, "guard").await;
            tracing::debug!(symbol = %fill.symbol, pnl = %pnl, "guard close booked");
            closed += 1;
        }
        closed
    }

    /// The per-trade risk cap, halved while the caller's own record is
    /// degraded.
    ///
    /// Paper is a prompt prior, never a risk authority: a live handle reads
    /// its own calibration rows, never paper's. The hit test is a RATE with a
    /// sample floor, not the old `effective_hits < 0.5` count: paper's wins
    /// made that count unreachable, so the brake never fired on a losing live
    /// book. A record of 0 for 3 or more, or a Brier above the supersede
    /// threshold on enough samples, means the Queen has not earned the full
    /// cap. She may still choose less than the cap; she may not choose above
    /// it.
    fn effective_risk_cap(&self) -> Decimal {
        let pool = self.memory.pooled_calibration().unwrap_or_default();
        let hit_rate = if pool.live_samples > 0 {
            pool.live_hits as f64 / pool.live_samples as f64
        } else {
            1.0
        };
        let degraded = evolution::supersede_due(
            pool.live_brier,
            self.cfg.supersede_brier,
            pool.live_samples,
            self.cfg.supersede_min_samples,
        ) || (pool.live_samples >= self.cfg.degraded_min_samples
            && hit_rate < self.cfg.degraded_hit_rate);
        if degraded {
            self.cfg.max_risk_pct / Decimal::TWO
        } else {
            self.cfg.max_risk_pct
        }
    }

    /// Book one exit fill: mark, ledger, trade row, calibration, archive,
    /// thesis close, protection sync. Returns the realized cash delta.
    ///
    /// A fill that leaves a position is a trim: it is attributed but does not
    /// advance the evolution cadence or score the entry. `origin` names the
    /// path that filled the order — `guard`, `recover`, `reconcile`, or a
    /// test — so the journal, the archive and the dashboard event stay
    /// distinguishable.
    pub async fn book_exit(&self, fill: &Fill, origin: &str) -> Decimal {
        // A fill price of zero is not a collapsed market, it is a malformed
        // response; it must never become a mark.
        if fill.price > Decimal::ZERO {
            self.marks
                .write()
                .await
                .insert(fill.symbol.clone(), fill.price);
        }
        let thesis = self.memory.open_thesis_by_coin(&fill.symbol).ok().flatten();
        let edge = thesis
            .as_ref()
            .map_or_else(|| "other".to_string(), |thesis| thesis.edge_class.clone());
        let cash_before = self.ledger.read().await.cash;
        if let Err(err) = self.ledger.write().await.apply_fill(fill) {
            // The caller checked the book, so this is a race with another
            // exit, not a caller bug. Nothing was applied, so nothing is
            // booked.
            tracing::warn!(symbol = %fill.symbol, error = %err, "exit fill not applied");
            return Decimal::ZERO;
        }
        let cash_after = self.ledger.read().await.cash;
        let pnl = cash_after - cash_before;
        let flat = !self.ledger.read().await.positions.contains_key(&fill.symbol);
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
            let _ = self.memory.record_trade(&fill.symbol, &edge, pnl);
            // A stop exit is a closed trade, so it must be scored like one.
            // The Queen said how confident she was when she opened the edge,
            // and that number is the only thing this exit can be measured
            // against. Without a thesis there is no stated confidence, and a
            // default would be a calibration fiction.
            if let Some(thesis) = &thesis {
                if thesis.confidence > 0.0 {
                    let realised = if pnl > Decimal::ZERO { 1.0 } else { 0.0 };
                    let brier = metrics::brier(thesis.confidence, &[realised]);
                    let _ = self
                        .memory
                        .append_calibration(thesis.confidence, realised, brier);
                    if let Some(archive) = &self.archive {
                        archive.append_daily(
                            "calibration",
                            &serde_json::json!({
                                "ts": chrono::Utc::now().to_rfc3339(),
                                "said": thesis.confidence,
                                "realised": realised,
                                "brier": brier,
                                "pnl": pnl.to_string(),
                                "exit": origin,
                            }),
                        );
                    }
                }
            }
        } else {
            let _ = self
                .memory
                .record_partial_trade(&fill.symbol, &edge, pnl);
        }
        if let Some(archive) = &self.archive {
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
        // The paper book lives in its own snapshot. A close booked through a
        // recovered or reconciled path would otherwise never be saved.
        if self.cfg.mode == "paper" {
            let ledger = self.ledger.read().await.clone();
            if let Err(err) = self
                .memory
                .save_ledger("paper", self.cfg.start_cash, &ledger)
            {
                tracing::warn!("paper ledger snapshot not saved: {err}");
            }
        }
        if flat {
            let _ = self.memory.close_thesis(&fill.symbol);
        }
        // The guard is the only origin with a row and an event of its own: a
        // recovered or reconciled close already journals what it did.
        if origin == "guard" {
            let _ = self.memory.append_journal(
                "guard",
                Some(&fill.symbol),
                "protection breached; closed",
                "",
                None,
            );
            self.bus.publish(
                "guard_close",
                serde_json::json!({
                    "symbol": fill.symbol,
                    "price": fill.price.to_string(),
                    "qty": fill.qty.to_string(),
                }),
            );
        }
        // Flat is cancel-only: `sync_protection` cancels the orphaned legs and
        // places nothing for a zero quantity. A trim re-sizes them to what is
        // left, so this runs for both.
        self.sync_venue_protection(&fill.symbol).await;
        pnl
    }

    /// A reduce-only order the venue rejected may already have filled.
    ///
    /// `-2022 ReduceOnly Order is rejected` is what a second close for a
    /// position that is already flat looks like; the first close filled and
    /// its response was lost. The caller only asks after that refusal, so a
    /// timeout or a 5xx cannot turn an older fill into this close's fill.
    /// Believe the venue's own fill when it is fresh, on the closing side, and
    /// no larger than the position; anything else is left to the rejection
    /// path.
    async fn recover_close(&self, intent: &QueenIntent, since_ms: i64) -> bool {
        // The trade's `time` is the venue's clock, `since_ms` is ours. They
        // are synced but not identical, so a fill a clock skew behind the
        // order start is still this order's fill.
        const FILL_SKEW_MS: i64 = 120_000;
        let Some(coin) = intent.coin.as_deref() else {
            return false;
        };
        let Some(pos) = self.ledger.read().await.positions.get(coin).cloned() else {
            return false;
        };
        let Ok(Some(venue)) = self.exec.last_fill(coin).await else {
            tracing::debug!(coin, "no venue fill to recover");
            return false;
        };
        let reason = if venue.ts_ms.saturating_add(FILL_SKEW_MS) < since_ms {
            Some("fill predates this order")
        } else if venue.side != pos.side.exit_side() {
            Some("fill is not on the closing side")
        } else if venue.qty <= Decimal::ZERO {
            Some("fill has no quantity")
        } else if venue.qty > pos.qty.abs() {
            Some("fill is larger than the position")
        } else if venue.price <= Decimal::ZERO {
            Some("fill has no price")
        } else {
            None
        };
        if let Some(reason) = reason {
            tracing::debug!(coin, %reason, ts_ms = venue.ts_ms, "venue fill rejected");
            return false;
        }
        let fill = Fill {
            symbol: venue.symbol.clone(),
            side: venue.side,
            qty: venue.qty.min(pos.qty.abs()),
            price: venue.price,
            fee: venue.fee,
            leverage: pos.leverage,
        };
        let pnl = self.book_exit(&fill, "recovered").await;
        let _ = self.memory.append_journal(
            "close_recovered",
            Some(coin),
            &format!(
                "reduce-only close had already filled: {} @ {} (pnl {pnl})",
                fill.qty, fill.price
            ),
            "",
            None,
        );
        alerts::send(format!(
            "autobees: {coin} close recovered from the venue (pnl {pnl})"
        ));
        true
    }

    /// Book every local position the venue no longer holds, from the venue's
    /// fill history. Returns the symbols booked. A position with no readable
    /// fill is left to the caller's unbooked-PnL report.
    ///
    /// The fill applied here leaves the position flat in the book before the
    /// protection sync runs, so the sync is cancel-only: a reconcile never
    /// places an order.
    async fn book_vanished(&self, local: &Ledger, account: &VenueAccount) -> Vec<String> {
        let mut booked = Vec::new();
        for (symbol, pos) in &local.positions {
            if account.positions.iter().any(|p| &p.symbol == symbol) {
                continue;
            }
            let Ok(Some(venue)) = self.exec.last_fill(symbol).await else {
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
            self.book_exit(&fill, "reconcile").await;
            booked.push(symbol.clone());
        }
        booked
    }

    /// One think cycle: decide → validate → persist → execute.
    ///
    /// `scheduled_review` marks a cycle that the review timer asked for. The
    /// perception gate may skip a speculative scan, but it must never skip a
    /// scheduled review: the Queen's own review cadence is the one trigger
    /// that cannot be second-guessed by a single-shot judge.
    pub async fn cycle(&self, venue: &dyn VenueView, margin: Decimal) -> QueenDecision {
        self.cycle_with(venue, margin, false).await
    }

    pub async fn cycle_with(
        &self,
        venue: &dyn VenueView,
        margin: Decimal,
        scheduled_review: bool,
    ) -> QueenDecision {
        if !self.cfg.agent_enabled {
            tracing::debug!("queen cycle skipped: agent disabled");
            return QueenDecision::hold("agent disabled");
        }
        // The owner's pause stops new decisions and new risk. It never stops
        // the exit guard: a pause must not strand a position without a stop.
        if self.paused.load(Ordering::Relaxed) {
            let text = "paused by owner";
            tracing::debug!("queen cycle skipped: paused by owner");
            let _ = self.memory.append_journal("hold", None, text, "", None);
            self.bus
                .publish("thought", serde_json::json!({ "rationale": text }));
            self.refresh_snapshot().await;
            return QueenDecision::hold(text);
        }

        let marks = self.marks.read().await.clone();
        // The caller's margin describes the account at the start of the turn.
        // Keep the matching ledger reading next to it: the execution phase
        // measures what the guard did during the turn as a delta against this.
        let margin_at_start = self.ledger.read().await.free_margin(&marks);
        let equity_at_start = self.ledger.read().await.equity(&marks);
        let positions_at_start = self.ledger.read().await.positions.len();
        let cycle_no = self.cycle_count.load(Ordering::Relaxed);
        tracing::debug!(
            cycle = cycle_no,
            scheduled_review,
            margin = %margin,
            margin_at_start = %margin_at_start,
            equity = %equity_at_start,
            positions = positions_at_start,
            marks = marks.len(),
            watchlist = self.cfg.watchlist.len(),
            "queen cycle start"
        );

        let perception = match &self.judge {
            Some(judge) => {
                let snapshot = self.perception_snapshot(&marks).await;
                perceive(judge.as_ref(), &snapshot, self.cfg.perception_gate).await
            }
            None => None,
        };
        if let Some(perception) = &perception {
            let _ = self.memory.append_journal(
                "perception",
                None,
                &format!(
                    "opportunity={:.2} confidence={:.2} flags={:?}",
                    perception.opportunity, perception.confidence, perception.flags
                ),
                "",
                None,
            );
            if let Some(archive) = &self.archive {
                archive.append_market(
                    "perception",
                    &serde_json::json!({
                        "ts": chrono::Utc::now().to_rfc3339(),
                        "opportunity": perception.opportunity,
                        "confidence": perception.confidence,
                        "flags": perception.flags,
                    }),
                );
            }
        }

        // Opportunity-gated fast path: a "no edge" reading skips the deep
        // loop. The gate reads the OPPORTUNITY probability, not the
        // confidence: for a two-option Choice the confidence is
        // `2 * p_max - 1`, so gating on both was gating twice, and the
        // confidence clause could only be met below P(opportunity) = 0.10.
        // The confidence is still recorded in the journal and the archive.
        // Open positions always reach the deep loop so risk review is
        // never gated out, and a scheduled review always reaches it too.
        //
        // The gate only fires when there IS a judgement. Without a judge —
        // or when the judge failed — there is no reading, and the default
        // opportunity of 0.0 is below the gate. Gating on it alone would
        // skip every cycle and the engine would never trade.
        let open_positions = !self.ledger.read().await.positions.is_empty();
        if let Some(perception) = &perception {
            if !open_positions
                && !scheduled_review
                && perception.opportunity < self.cfg.perception_gate
            {
                let reason = "perception gate: no edge";
                tracing::debug!(
                    opportunity = perception.opportunity,
                    confidence = perception.confidence,
                    gate = self.cfg.perception_gate,
                    "{reason}"
                );
                let _ = self.memory.append_journal("hold", None, reason, "", None);
                self.bus
                    .publish("thought", serde_json::json!({ "rationale": reason }));
                self.refresh_snapshot().await;
                self.snapshot.write().await.last_thought = Some(reason.into());
                self.archive_equity().await;
                self.archive_metrics().await;
                return QueenDecision::hold(reason);
            }
        }

        let spawned = AtomicUsize::new(0);
        tracing::debug!(
            opportunity = perception.as_ref().map(|p| p.opportunity),
            confidence = perception.as_ref().map(|p| p.confidence),
            open_positions,
            scheduled_review,
            "perception gate passed"
        );
        // The ledger is cloned so no lock is held across the worker awaits.
        let ledger_snapshot = self.ledger.read().await.clone();
        let round = self
            .cycle_count
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);

        // Distributed sensing: the rotating coin is sensed before the Queen
        // thinks, so its memos reach the Queen's prompt.
        let mut memos = if let Some(workers) = &self.workers {
            let ctx = ToolCtx {
                memory: &self.memory,
                market: self.market.as_deref(),
                trend_cal: self.trend_cal.as_deref(),
                executor: Some(&*self.exec),
                ledger: &ledger_snapshot,
                marks: &marks,
                worker: false,
                workers: self.workers.as_deref(),
                news: self.news.as_deref(),
                archive: self.archive.as_deref(),
                spawned: Some(&spawned),
                max_workers: self.cfg.workers_per_decision,
                universe_max: self.cfg.universe_max,
                bus: Some(&self.bus),
                judge: self.judge.as_deref(),
                playbook_auto_approve: self.cfg.playbook_auto_approve,
            };
            let specs = fanout_specs(&ledger_snapshot, &self.cfg.watchlist, round as usize);
            tracing::debug!(
                cycle = round,
                specs = specs.len(),
                coins = ?specs.iter().map(|spec| spec.coin.as_str()).collect::<Vec<_>>(),
                "fan-out planned"
            );
            channels::collect(
                workers.as_ref(),
                &specs,
                self.cfg.workers_per_decision,
                &ctx,
            )
            .await
        } else {
            Vec::new()
        };

        let mut decision = {
            let ctx = ToolCtx {
                memory: &self.memory,
                market: self.market.as_deref(),
                trend_cal: self.trend_cal.as_deref(),
                executor: Some(&*self.exec),
                ledger: &ledger_snapshot,
                marks: &marks,
                worker: false,
                workers: self.workers.as_deref(),
                news: self.news.as_deref(),
                archive: self.archive.as_deref(),
                spawned: Some(&spawned),
                max_workers: self.cfg.workers_per_decision,
                universe_max: self.cfg.universe_max,
                bus: Some(&self.bus),
                judge: self.judge.as_deref(),
                playbook_auto_approve: self.cfg.playbook_auto_approve,
            };
            self.maker.decide_with(&ctx, &memos).await
        };

        tracing::debug!(
            cycle = round,
            memos = memos.len(),
            actions = decision.actions.len(),
            rationale = %crate::redact::redact(&decision.rationale),
            "queen decision"
        );

        if engine_hold(&decision).is_some() {
            tracing::debug!(
                cycle = round,
                rationale = %crate::redact::redact(&decision.rationale),
                "engine hold; decision not recorded"
            );
            let _ = self
                .memory
                .append_journal("hold", None, &decision.rationale, "engine", None);
            self.bus.publish(
                "thought",
                serde_json::json!({ "rationale": decision.rationale }),
            );
            self.refresh_snapshot().await;
            self.snapshot.write().await.last_thought = Some(decision.rationale.clone());
            self.archive_equity().await;
            self.archive_metrics().await;
            return decision;
        }

        // The Queen may open any coin in the universe, so the coins it
        // actually named are sensed now, after the decision, to give the
        // sizing gate evidence for them. A coin that was not sensed carries
        // no evidence, which is a different condition from a coin whose
        // workers all failed.
        //
        // Only the coins the first pass did not already cover are sensed, so
        // the rotation coin is not paid for twice.
        if let Some(workers) = &self.workers {
            let covered: std::collections::HashSet<&str> =
                memos.iter().map(|m| m.coin.as_str()).collect();
            let specs = decision_specs(&decision, &covered, self.cfg.decision_max_coins);
            if !specs.is_empty() {
                tracing::debug!(
                    cycle = round,
                    specs = specs.len(),
                    coins = ?specs.iter().map(|spec| spec.coin.as_str()).collect::<Vec<_>>(),
                    "post-decision fan-out planned"
                );
                let extra = channels::collect(
                    workers.as_ref(),
                    &specs,
                    self.cfg.workers_per_decision,
                    &ToolCtx {
                        memory: &self.memory,
                        market: self.market.as_deref(),
                        trend_cal: self.trend_cal.as_deref(),
                        executor: Some(&*self.exec),
                        ledger: &ledger_snapshot,
                        marks: &marks,
                        worker: false,
                        workers: self.workers.as_deref(),
                        news: self.news.as_deref(),
                        archive: self.archive.as_deref(),
                        spawned: Some(&spawned),
                        max_workers: self.cfg.workers_per_decision,
                        universe_max: self.cfg.universe_max,
                        bus: Some(&self.bus),
                        judge: self.judge.as_deref(),
                        playbook_auto_approve: self.cfg.playbook_auto_approve,
                    },
                )
                .await;
                memos.extend(extra);
            }
        }

        // The edge class is the Queen's to declare. A judge call that
        // re-derived it from the thesis was measured and rejected: the
        // judge agreed with the Queen 8/9 times, but the Queen declared
        // `trend` for all three refused trades even though their theses
        // said "oversold ... capitulation ... short-squeeze". The class
        // feeds the edge-attribution metric that retires never-paying
        // edges, so a judge's guess is worse than the Queen's own words.

        // The decision turn can take minutes. Whatever the model reasoned
        // about, validation and sizing must use the book and the marks as
        // they are now, not the snapshot taken before the turn.
        let marks = self.marks.read().await.clone();

        // An action the engine cannot read is dropped, and the ones around
        // it are kept. The decision is only refused when nothing survives,
        // or when a surviving action breaks a rule.
        let (actions, dropped) = partition_actions(&decision);
        if !dropped.is_empty() {
            tracing::debug!(cycle = round, dropped = ?dropped, "dropped unknown actions");
            let text = dropped.join("; ");
            let _ = self.memory.append_journal("hold", None, &text, "", None);
            if let Some(archive) = &self.archive {
                archive.append_daily(
                    "rejections",
                    &serde_json::json!({"kind": "unknown_action", "reasons": dropped}),
                );
            }
        }
        decision.actions = actions;
        // An action that breaks a schema rule is dropped, and the ones beside
        // it are kept. A malformed `open` must not discard a valid `close`:
        // the close is how risk is removed.
        let (valid, invalid) = partition_invalid(&decision);
        if !invalid.is_empty() {
            tracing::debug!(cycle = round, reasons = ?invalid, "dropped invalid actions");
            let text = invalid.join("; ");
            let _ = self.memory.append_journal("hold", None, &text, "", None);
            if let Some(archive) = &self.archive {
                archive.append_daily(
                    "rejections",
                    &serde_json::json!({"kind": "schema", "reasons": invalid}),
                );
            }
        }
        decision.actions = valid;
        if decision.actions.is_empty() && !invalid.is_empty() {
            let text = invalid.join("; ");
            // A refused decision is still a wake the board has to see.
            self.bus
                .publish("thought", serde_json::json!({ "rationale": text }));
            self.refresh_snapshot().await;
            self.snapshot.write().await.last_thought = Some(text.clone());
            self.archive_equity().await;
            self.archive_metrics().await;
            return QueenDecision::hold(text);
        }

        // Persist the decision BEFORE any order is sent.
        let decision_id = self.memory.record_decision(&decision).ok();
        tracing::debug!(
            cycle = round,
            decision_id = decision_id.unwrap_or(0),
            actions = decision.actions.len(),
            "decision persisted"
        );
        if let Some(archive) = &self.archive {
            archive.append_daily(
                "decisions",
                &serde_json::to_value(&decision).unwrap_or_default(),
            );
        }

        self.maybe_evolve(&marks, &decision).await;

        if decision.actions.is_empty() {
            tracing::debug!(
                cycle = round,
                decision_id = decision_id.unwrap_or(0),
                rationale = %crate::redact::redact(&decision.rationale),
                "decision holds with no actions"
            );
            let _ = self
                .memory
                .append_journal("hold", None, &decision.rationale, "", decision_id);
            self.bus.publish(
                "thought",
                serde_json::json!({ "rationale": decision.rationale }),
            );
            self.refresh_snapshot().await;
            self.snapshot.write().await.last_thought = Some(decision.rationale.clone());
            self.archive_equity().await;
            self.archive_metrics().await;
            return decision;
        }

        // The execution phase is a scope of its own: the guard must be free
        // again before the snapshot/news refresh below, which can await.
        {
            // Nothing fills while the guard is closing: the guard runs on its
            // own task, and a fill applied to a book another task is mutating
            // could double-close or invent a position. The model turn is not
            // under this lock, which is the point — the guard must work while
            // the model thinks.
            let _exec = self.exec_lock.lock().await;
            // The book and the marks moved while this block waited for the
            // lock. `margin` is the caller's reading from the start of the
            // turn, so apply the guard's delta instead of trusting either
            // number alone: a stale figure that is too high spends money a
            // drawdown already took (the paper venue does not check funds) and
            // one that is too low refuses a trade the guard's close just
            // funded. Reading the ledger here keeps the caller's figure only
            // as the baseline it is.
            let marks = self.marks.read().await.clone();
            let margin_now = self.ledger.read().await.free_margin(&marks);
            let mut remaining = margin + (margin_now - margin_at_start);
            tracing::debug!(
                cycle = round,
                actions = decision.actions.len(),
                margin = %margin,
                margin_now = %margin_now,
                remaining = %remaining,
                "execution phase start"
            );
            let equity = self.ledger.read().await.equity(&marks);
            // The record cannot change inside one decision. Read it once so
            // every action in this cycle is judged against the same cap.
            let risk_cap = self.effective_risk_cap();
            for (index, planned) in decision.actions.iter().enumerate() {
                tracing::debug!(
                    cycle = round,
                    index,
                    action = ?planned.action,
                    coin = ?planned.coin,
                    side = ?planned.side,
                    size_usd = ?planned.size_usd,
                    leverage = ?planned.leverage,
                    stop_px = ?planned.stop_px,
                    take_profit_px = ?planned.take_profit_px,
                    "executing planned action"
                );
                // The book changes as this loop executes. Rebuild the venue view
                // from the live ledger for every action, or the second close of a
                // coin validates against the position the first close removed.
                let (open_count, sizes, sides, qtys, risks) = {
                    let ledger = self.ledger.read().await;
                    (
                        ledger.positions.len(),
                        ledger
                            .positions
                            .iter()
                            .map(|(symbol, pos)| (symbol.clone(), pos.qty.abs() * pos.entry))
                            .collect::<HashMap<_, _>>(),
                        ledger
                            .positions
                            .iter()
                            .map(|(symbol, pos)| (symbol.clone(), pos.side))
                            .collect::<HashMap<_, _>>(),
                        ledger
                            .positions
                            .iter()
                            .map(|(symbol, pos)| (symbol.clone(), pos.qty.abs()))
                            .collect::<HashMap<_, _>>(),
                        // The loss this coin would take from its mark to its
                        // resting stop, as a fraction of equity. A held coin
                        // with no stop is `None`: unknown loss is not zero.
                        ledger
                            .positions
                            .iter()
                            .map(|(symbol, pos)| {
                                let mark = marks.get(symbol).copied().unwrap_or(pos.entry);
                                let risk = if equity > Decimal::ZERO {
                                    pos.stop_px
                                        .map(|stop| pos.qty.abs() * (mark - stop).abs() / equity)
                                } else {
                                    Some(Decimal::ZERO)
                                };
                                (symbol.clone(), risk)
                            })
                            .collect::<HashMap<_, _>>(),
                    )
                };
                let venue_view = LedgerVenue {
                    inner: venue,
                    positions: sizes,
                    sides,
                    qtys,
                    marks: marks.clone(),
                };

                let intent = planned.clone();
                // Quorum sizing: new risk follows channel agreement. Closes and
                // trims are never clamped.
                //
                // The fan-out senses one coin per cycle, so a coin that was not
                // sensed this cycle has no memos at all. "Uncovered" is not the
                // same as "neutral": opening new risk on a coin with no evidence
                // at all would size it at the Queen's full number, while the same
                // coin on a sensed cycle is sized down. That makes the size of a
                // trade depend on which coin happened to be rotated this cycle.
                // New risk therefore requires evidence, and an unsensed coin is
                // held rather than sized up.
                //
                // A coin that WAS sensed but whose every channel failed is also
                // held: there is no evidence to size it on, and the Queen's full
                // number is the largest size there is.
                //
                // With no worker service at all there is no sensing to speak of,
                // so the quorum does not apply.
                if matches!(intent.action, Action::Open | Action::Add) {
                    if let Some(coin) = intent.coin.clone() {
                        // A live engine whose book has not been reconciled
                        // does not know what it holds, so it cannot know what
                        // new risk it can carry.
                        if !self.venue_ok.load(Ordering::Relaxed) {
                            self.record_code_veto(&coin, "venue book not reconciled", decision_id);
                            continue;
                        }
                        // With no worker service at all there is no sensing to
                        // speak of, so the quorum does not apply and the
                        // Queen's own number stands.
                        if self.workers.is_some() {
                            // The price-structure channel reports two readings:
                            // the direction and the setup. They are complementary
                            // per side, not competing readings: a long is
                            // supported by a rising trend OR by a washed-out
                            // setup, a short by a falling trend OR by an
                            // overbought setup. So the channel votes for a side
                            // when either reading supports it, and the quorum
                            // counts the channels that agree with the side. No
                            // judge call is needed here, and none is made: a
                            // judgement that chose the scoring key was choosing
                            // the rule, and it was measured unreliable.
                            let report = sizing::evidence_report(&coin, &memos);
                            tracing::debug!(
                                coin = %coin,
                                sensed = report.sensed,
                                covered = report.covered,
                                long_votes = ?report.long_votes,
                                short_votes = ?report.short_votes,
                                side = ?intent.side,
                                "evidence report"
                            );
                            if !report.sensed {
                                // The code refused this trade, so it is a code
                                // veto: the dashboard's veto card reads this
                                // kind, and a Queen-level hold is not one.
                                self.record_code_veto(
                                    &coin,
                                    "evidence veto: coin not sensed this cycle",
                                    decision_id,
                                );
                                continue;
                            }
                            if !report.covered {
                                // The coin was sensed and every channel for it
                                // failed, so there is no evidence to size the
                                // trade on. New risk requires evidence: without
                                // this the trade went out at the Queen's FULL
                                // size, which is more than a coin with one weak
                                // signal earns.
                                self.record_code_veto(
                                    &coin,
                                    "evidence veto: no channel reported a signal",
                                    decision_id,
                                );
                                continue;
                            }
                            match sizing::verdict(&report, intent.side.unwrap_or(Side::Long)) {
                                sizing::Verdict::Allow => {}
                                sizing::Verdict::OpposesSide => {
                                    self.record_code_veto(
                                        &coin,
                                        "evidence veto: the channels oppose the side",
                                        decision_id,
                                    );
                                    continue;
                                }
                                sizing::Verdict::TooWeak => {
                                    self.record_code_veto(
                                        &coin,
                                        "evidence veto: fewer than two channels agree",
                                        decision_id,
                                    );
                                    continue;
                                }
                            }
                            // The quorum says the evidence agrees on the side;
                            // it does not say the entry is priced at a sane
                            // point in the range. A short at the 1h low and a
                            // long at the 1h high are chases into the extreme,
                            // which is the losing shape in the live record:
                            // every 1h downtrend at the range bottom cleared
                            // the quorum while the market rallied.
                            let side = intent.side.unwrap_or(Side::Long);
                            if let Some(pos) = sizing::chase_into_range(
                                &coin,
                                &memos,
                                side,
                                self.cfg.range_chase_low,
                                self.cfg.range_chase_high,
                            ) {
                                let label = if side == Side::Short { "short" } else { "long" };
                                self.record_code_veto(
                                    &coin,
                                    &format!(
                                        "evidence veto: {label} at the range extreme ({pos:.2})"
                                    ),
                                    decision_id,
                                );
                                continue;
                            }
                        }
                    }
                }

                let view = FixedMargin(remaining);
                let mark = intent
                    .coin
                    .as_ref()
                    .and_then(|c| marks.get(c))
                    .copied()
                    .unwrap_or_default();
                let risk = RiskContext {
                    equity,
                    mark,
                    max_risk_pct: risk_cap,
                    position_risk: match intent.coin.as_ref().and_then(|coin| risks.get(coin)) {
                        Some(risk) => *risk,
                        None => Some(Decimal::ZERO),
                    },
                    cost_ratio_max: self.cfg.cost_ratio_max,
                    taker_bps: self.cfg.taker_bps,
                    slip_bps: self.cfg.slip_bps,
                    funding_bps: self.cfg.funding_bps,
                };
                match physical_validate(
                    intent.clone(),
                    &venue_view,
                    open_count,
                    self.cfg.max_positions,
                    &view,
                    &risk,
                ) {
                    Ok(mut clamped) => {
                        tracing::debug!(
                            cycle = round,
                            index,
                            action = ?clamped.action,
                            coin = ?clamped.coin,
                            side = ?clamped.side,
                            size_usd = ?clamped.size_usd,
                            leverage = ?clamped.leverage,
                            stop_px = ?clamped.stop_px,
                            take_profit_px = ?clamped.take_profit_px,
                            "physical validation passed"
                        );
                        // A close is always the full position, sized at the
                        // current mark. The model may omit size_usd or repeat the
                        // position side, and entry notional drifts from market
                        // notional as price moves.
                        if clamped.action == Action::Close {
                            let ledger = self.ledger.read().await;
                            if let Some(coin) = clamped.coin.as_deref() {
                                if let Some(pos) = ledger.positions.get(coin) {
                                    let mark = marks.get(coin).copied().unwrap_or(pos.entry);
                                    clamped.size_usd = Some(pos.qty.abs() * mark);
                                }
                            }
                        }
                        // A hold never orders. On an open position it updates the
                        // protective levels the paper guard enforces.
                        if clamped.action == Action::Hold {
                            if clamped.stop_px.is_some() || clamped.take_profit_px.is_some() {
                                let symbol = clamped.coin.clone().unwrap_or_default();
                                let position =
                                    self.ledger.read().await.positions.get(&symbol).cloned();
                                let Some(position) = position else {
                                    tracing::debug!(
                                        symbol = %symbol,
                                        "protection hold skipped: no position"
                                    );
                                    continue;
                                };
                                let mark = marks.get(&symbol).copied();
                                let updated_at = self.market_updated_at.load(Ordering::Relaxed);
                                let age = if updated_at > 0 {
                                    u64::try_from(
                                        chrono::Utc::now().timestamp().saturating_sub(updated_at),
                                    )
                                    .unwrap_or(u64::MAX)
                                } else {
                                    u64::MAX
                                };
                                tracing::debug!(
                                    symbol = %symbol,
                                    mark = ?mark,
                                    mark_age_secs = age,
                                    requested_stop = ?clamped.stop_px,
                                    requested_take_profit = ?clamped.take_profit_px,
                                    "checking protection change"
                                );
                                match crate::agent::protection::check(
                                    &position,
                                    mark,
                                    age,
                                    self.cfg.protection_max_mark_age_secs,
                                    clamped.stop_px,
                                    clamped.take_profit_px,
                                    self.cfg.allow_protection_widen,
                                ) {
                                    crate::agent::protection::ProtectionDecision::NoChange => {
                                        continue;
                                    }
                                    crate::agent::protection::ProtectionDecision::Reject(
                                        reject,
                                    ) => {
                                        self.record_code_veto(&symbol, reject.code(), decision_id);
                                        continue;
                                    }
                                    crate::agent::protection::ProtectionDecision::Allow => {}
                                }
                                let Some(change) = self.ledger.write().await.set_protection(
                                    &symbol,
                                    clamped.stop_px,
                                    clamped.take_profit_px,
                                ) else {
                                    continue;
                                };
                                if !change.changed {
                                    tracing::debug!(
                                        symbol = %symbol,
                                        "protection unchanged"
                                    );
                                    continue;
                                }
                                tracing::debug!(
                                    symbol = %symbol,
                                    old_stop = ?change.old_stop,
                                    new_stop = ?clamped.stop_px,
                                    old_take_profit = ?change.old_take_profit,
                                    new_take_profit = ?clamped.take_profit_px,
                                    "protection updated"
                                );
                                {
                                    if self.cfg.mode == "paper" {
                                        let ledger = self.ledger.read().await.clone();
                                        if let Err(err) = self.memory.save_ledger(
                                            "paper",
                                            self.cfg.start_cash,
                                            &ledger,
                                        ) {
                                            tracing::warn!(
                                                "paper ledger snapshot not saved: {err}"
                                            );
                                        }
                                    }
                                    let _ = self.memory.append_journal(
                                        "protect",
                                        Some(&symbol),
                                        &format!(
                                            "stop={:?}->{:?} take_profit={:?}->{:?}",
                                            change.old_stop,
                                            clamped.stop_px,
                                            change.old_take_profit,
                                            clamped.take_profit_px
                                        ),
                                        "",
                                        decision_id,
                                    );
                                    // The venue's resting orders are the ones
                                    // that protect the position while this
                                    // process is down; a stop that only moved
                                    // in the local ledger is not a stop.
                                    self.sync_venue_protection(&symbol).await;
                                }
                            }
                            continue;
                        }

                        let req = {
                            let ledger = self.ledger.read().await;
                            to_order(
                                &clamped,
                                &ledger,
                                &marks,
                                &venue_view,
                                Some(client_order_id(decision_id, index)),
                            )
                        };
                        let req = match req {
                            Ok(req) => req,
                            Err(reason) => {
                                tracing::debug!(
                                    cycle = round,
                                    index,
                                    coin = ?clamped.coin,
                                    reason = %reason,
                                    "order build refused"
                                );
                                if let Some(coin) = clamped.coin.as_deref() {
                                    self.record_code_veto(coin, &reason, decision_id);
                                }
                                continue;
                            }
                        };
                        tracing::debug!(
                            cycle = round,
                            index,
                            symbol = %req.symbol,
                            side = ?req.side,
                            qty = %req.qty,
                            notional = %req.notional,
                            leverage = req.leverage,
                            reduce_only = req.reduce_only,
                            client_order_id = ?req.client_order_id,
                            stop_px = ?req.stop_px,
                            take_profit_px = ?req.take_profit_px,
                            "placing order"
                        );
                        // The window a `last_fill` read must fall inside to
                        // belong to this order rather than an older exit.
                        let order_started_ms = chrono::Utc::now().timestamp_millis();
                        match self.exec.place(req).await {
                            Ok(fill) => {
                                tracing::debug!(
                                    cycle = round,
                                    index,
                                    symbol = %fill.symbol,
                                    side = ?fill.side,
                                    qty = %fill.qty,
                                    price = %fill.price,
                                    fee = %fill.fee,
                                    leverage = fill.leverage,
                                    "order filled"
                                );
                                if fill.qty.is_zero() {
                                    tracing::debug!(
                                        cycle = round,
                                        index,
                                        symbol = %fill.symbol,
                                        "zero fill; order skipped"
                                    );
                                    let _ = self.memory.append_journal(
                                        "hold",
                                        clamped.coin.as_deref(),
                                        "zero fill; order skipped",
                                        "",
                                        decision_id,
                                    );
                                    continue;
                                }
                                if fill.price > Decimal::ZERO {
                                    self.marks
                                        .write()
                                        .await
                                        .insert(fill.symbol.clone(), fill.price);
                                }
                                // A reduction releases the initial margin the
                                // position tied up. Credit it before the next
                                // action, or a close-then-open decision at the
                                // position cap reads as unfunded.
                                let released =
                                    if matches!(clamped.action, Action::Close | Action::Trim) {
                                        let ledger = self.ledger.read().await;
                                        ledger.positions.get(&fill.symbol).map_or(
                                            Decimal::ZERO,
                                            |pos| {
                                                let lev = Decimal::try_from(pos.leverage)
                                                    .unwrap_or(Decimal::ONE)
                                                    .max(Decimal::ONE);
                                                pos.entry * fill.qty.min(pos.qty.abs()) / lev
                                            },
                                        )
                                    } else {
                                        Decimal::ZERO
                                    };
                                let cash_before = self.ledger.read().await.cash;
                                let applied = {
                                    let mut ledger = self.ledger.write().await;
                                    let applied = ledger.apply_fill(&fill);
                                    if applied.is_ok()
                                        && matches!(clamped.action, Action::Open | Action::Add)
                                    {
                                        let _ = ledger.set_protection(
                                            &fill.symbol,
                                            clamped.stop_px,
                                            clamped.take_profit_px,
                                        );
                                    }
                                    applied
                                };
                                let cash_after = self.ledger.read().await.cash;
                                tracing::debug!(
                                    cycle = round,
                                    index,
                                    symbol = %fill.symbol,
                                    applied = applied.is_ok(),
                                    error = ?applied.as_ref().err(),
                                    cash_before = %cash_before,
                                    cash_after = %cash_after,
                                    released = %released,
                                    "fill applied to the ledger"
                                );
                                if applied.is_ok() {
                                    remaining += released;
                                }
                                if applied.is_ok() && self.cfg.mode == "paper" {
                                    let ledger = self.ledger.read().await.clone();
                                    if let Err(err) = self.memory.save_ledger(
                                        "paper",
                                        self.cfg.start_cash,
                                        &ledger,
                                    ) {
                                        tracing::warn!("paper ledger snapshot not saved: {err}");
                                    }
                                }
                                if applied.is_ok() {
                                    // Open, add, trim and close all change the
                                    // position the venue should be protecting.
                                    // One call converges the venue's orders on
                                    // the book that now exists.
                                    self.sync_venue_protection(&fill.symbol).await;
                                }
                                if matches!(clamped.action, Action::Close | Action::Trim)
                                    && applied.is_ok()
                                {
                                    let thesis = clamped.coin.as_deref().and_then(|coin| {
                                        self.memory.open_thesis_by_coin(coin).ok().flatten()
                                    });
                                    let (edge, stated) = exit_score(thesis.as_ref(), &clamped);
                                    let pnl = cash_after - cash_before;
                                    tracing::debug!(
                                        cycle = round,
                                        index,
                                        coin = ?clamped.coin,
                                        action = ?clamped.action,
                                        edge = %edge.as_str(),
                                        stated_confidence = ?stated,
                                        pnl = %pnl,
                                        "reduction realised pnl"
                                    );
                                    // A trim that leaves a position is a partial exit: its
                                    // PnL belongs in edge attribution but must not advance the
                                    // evolution cadence or score the same entry twice. A close
                                    // always ends the thesis, even if the venue left dust behind.
                                    let remaining_qty = {
                                        let ledger = self.ledger.read().await;
                                        clamped
                                            .coin
                                            .as_deref()
                                            .and_then(|coin| ledger.positions.get(coin))
                                            .map_or(Decimal::ZERO, |pos| pos.qty.abs())
                                    };
                                    let fully_closed =
                                        clamped.action == Action::Close || remaining_qty.is_zero();
                                    if fully_closed {
                                        if let Some(confidence) = stated {
                                            let realised =
                                                if pnl > Decimal::ZERO { 1.0 } else { 0.0 };
                                            let brier = metrics::brier(confidence, &[realised]);
                                            let _ = self
                                                .memory
                                                .append_calibration(confidence, realised, brier);
                                            if let Some(archive) = &self.archive {
                                                archive.append_daily(
                                                    "calibration",
                                                    &serde_json::json!({
                                                        "ts": chrono::Utc::now().to_rfc3339(),
                                                        "said": confidence,
                                                        "realised": realised,
                                                        "brier": brier,
                                                        "pnl": pnl.to_string(),
                                                    }),
                                                );
                                            }
                                        }
                                    }
                                    if let Some(coin) = clamped.coin.as_deref() {
                                        if fully_closed {
                                            let _ =
                                                self.memory.record_trade(coin, edge.as_str(), pnl);
                                        } else {
                                            let _ = self.memory.record_partial_trade(
                                                coin,
                                                edge.as_str(),
                                                pnl,
                                            );
                                        }
                                    }
                                    if fully_closed {
                                        if let Some(coin) = clamped.coin.as_deref() {
                                            if let Some(archive) = &self.archive {
                                                archive.append_daily(
                                                    "theses",
                                                    &serde_json::json!({
                                                        "event": "close",
                                                        "coin": coin,
                                                        "thesis": thesis.as_ref().map(|t| t.thesis.clone()),
                                                        "invalidation": thesis.as_ref().map(|t| t.invalidation.clone()),
                                                        "edge_class": edge.as_str(),
                                                    }),
                                                );
                                            }
                                            let _ = self.memory.close_thesis(coin);
                                        }
                                    }
                                }
                                if matches!(clamped.action, Action::Open | Action::Add) {
                                    if let Some(coin) = clamped.coin.as_deref() {
                                        let side = match clamped.side.unwrap_or(Side::Long) {
                                            Side::Long => "long",
                                            Side::Short => "short",
                                        };
                                        let _ = self.memory.upsert_thesis(&Thesis {
                                            id: 0,
                                            coin: coin.to_string(),
                                            side: side.to_string(),
                                            thesis: clamped.thesis.clone(),
                                            invalidation: clamped.invalidation.clone(),
                                            edge_class: clamped.edge_class.as_str().to_string(),
                                            created: 0,
                                            closed: false,
                                            // The stated confidence rides with the
                                            // thesis: a later stop-guard exit has
                                            // no decision of its own, and this is
                                            // the only number it can be scored
                                            // against.
                                            confidence: clamped.confidence,
                                        });
                                    }
                                }
                                if let Some(archive) = &self.archive {
                                    archive.append_daily(
                                        "fills",
                                        &serde_json::json!({
                                            "symbol": fill.symbol,
                                            "side": fill.side,
                                            "qty": fill.qty.to_string(),
                                            "price": fill.price.to_string(),
                                            "leverage": fill.leverage,
                                            "ts": chrono::Utc::now().to_rfc3339(),
                                        }),
                                    );
                                    archive.append_daily(
                                        "theses",
                                        &serde_json::json!({
                                            "event": format!("{:?}", clamped.action).to_lowercase(),
                                            "coin": clamped.coin,
                                            "thesis": clamped.thesis,
                                            "invalidation": clamped.invalidation,
                                            "edge_class": clamped.edge_class,
                                            "confidence": clamped.confidence,
                                        }),
                                    );
                                }
                                if matches!(clamped.action, Action::Open | Action::Add) {
                                    let lev = Decimal::try_from(clamped.leverage.unwrap_or(1.0))
                                        .unwrap_or(Decimal::ONE)
                                        .max(Decimal::ONE);
                                    remaining -= clamped.size_usd.unwrap_or(Decimal::ZERO) / lev;
                                }
                                let _ = self.memory.append_journal(
                                    "thesis",
                                    clamped.coin.as_deref(),
                                    &clamped.thesis,
                                    "",
                                    decision_id,
                                );
                                self.bus.publish(
                                    "thesis",
                                    serde_json::json!({
                                        "coin": clamped.coin,
                                        "thesis": clamped.thesis,
                                        "edge_class": clamped.edge_class,
                                    }),
                                );
                            }
                            Err(err) => {
                                tracing::debug!(
                                    cycle = round,
                                    index,
                                    coin = ?clamped.coin,
                                    symbol = ?clamped.coin,
                                    error = %err,
                                    "order placement failed"
                                );
                                // A reduce-only close the venue rejected may
                                // already have filled: the common shape is a
                                // retried close that finds nothing left. The
                                // venue's fill is the truth, not the error.
                                //
                                // Only that refusal is evidence of a filled
                                // close. A timeout or a 5xx says the order may
                                // have failed for its own reasons, and booking
                                // an older fill on it would double-count an exit
                                // the book already has.
                                if matches!(clamped.action, Action::Close | Action::Trim)
                                    && err.to_string().contains("-2022")
                                    && self.recover_close(&clamped, order_started_ms).await
                                {
                                    continue;
                                }
                                // The venue may have moved without the engine
                                // (a rejected order is not a no-op). Ask it
                                // what is true before the next decision.
                                self.reconcile_due.store(true, Ordering::Relaxed);
                                if let Some(coin) = clamped.coin.as_deref() {
                                    self.record_code_veto(
                                        coin,
                                        &format!("exec_error: {err}"),
                                        decision_id,
                                    );
                                }
                                if let Some(archive) = &self.archive {
                                    archive.append_daily(
                                        "rejections",
                                        &serde_json::json!({
                                            "kind": "exec",
                                            "coin": clamped.coin,
                                            "reason": err.to_string(),
                                        }),
                                    );
                                }
                            }
                        }
                    }
                    Err(reason) => {
                        tracing::debug!(
                            cycle = round,
                            index,
                            coin = ?intent.coin,
                            action = ?intent.action,
                            reason = reason.code(),
                            "physical validation refused"
                        );
                        if let Some(coin) = intent.coin.as_deref() {
                            if reason == RejectReason::NoPosition {
                                // The guard may have closed the coin while the
                                // model was thinking. An exit with nothing left
                                // to exit never became an order, so it is not a
                                // code refusal: the veto card would blame the
                                // code for a race the guard legitimately won.
                                //
                                // It is also what a venue-side stop looks like
                                // from here, so the next tick re-reads the
                                // account instead of trusting the local book.
                                self.reconcile_due.store(true, Ordering::Relaxed);
                                let _ = self.memory.append_journal(
                                    "hold",
                                    Some(coin),
                                    "exit skipped: position already closed",
                                    "",
                                    decision_id,
                                );
                            } else {
                                self.record_code_veto(coin, reason.code(), decision_id);
                            }
                        }
                        if let Some(archive) = &self.archive {
                            archive.append_daily(
                                "rejections",
                                &serde_json::json!({
                                    "kind": "physical",
                                    "coin": intent.coin,
                                    "reason": reason.code(),
                                }),
                            );
                        }
                    }
                }
            }
        }

        {
            let (closed, samples, brier) = self.evolution_inputs();
            if evolution::evolution_due(
                closed,
                brier,
                self.cfg.evolve_trades,
                self.cfg.evolve_min_trades,
                self.cfg.supersede_brier,
                samples,
                self.cfg.supersede_min_samples,
            ) && self.last_due_notified.load(Ordering::Relaxed) != closed
            {
                self.last_due_notified.store(closed, Ordering::Relaxed);
                self.bus.publish(
                    "playbook_change",
                    serde_json::json!({
                        "status": "due",
                        "closed_trades": closed,
                        "calibration_samples": samples,
                        "shadow_trades": self.cfg.shadow_trades,
                    }),
                );
            }
        }

        let final_equity = self.ledger.read().await.equity(&marks);
        let final_cash = self.ledger.read().await.cash;
        let final_positions = self.ledger.read().await.positions.len();
        tracing::debug!(
            cycle = round,
            decision_id = decision_id.unwrap_or(0),
            actions = decision.actions.len(),
            equity = %final_equity,
            cash = %final_cash,
            positions = final_positions,
            "queen cycle end"
        );
        self.bus.publish(
            "thought",
            serde_json::json!({ "rationale": decision.rationale }),
        );
        self.refresh_snapshot().await;
        self.snapshot.write().await.last_thought = Some(decision.rationale.clone());
        self.archive_equity().await;
        self.archive_metrics().await;
        self.diagnose();
        decision
    }

    /// Report a fault the engine keeps repeating, once per window.
    ///
    /// This is the engine's own defect record: not the Queen's judgement about
    /// the market, but the code's repeated inability to act. It is written to
    /// the journal and the archive so an external coding agent can consume it
    /// and patch the mechanism — a compiled binary cannot safely rewrite
    /// itself mid-flight, and pretending otherwise would be the dangerous
    /// version of "self-repairing".
    fn diagnose(&self) {
        let now = chrono::Utc::now().timestamp();
        let window = i64::try_from(self.cfg.review_secs.max(60)).unwrap_or(60);
        let entries = self
            .memory
            .recent_journal_kinds(&["code_veto"], 200)
            .unwrap_or_default();
        let faults = diagnose::summarize(&entries, window, now, 3);
        tracing::debug!(
            vetoes = entries.len(),
            faults = faults.len(),
            window_secs = window,
            "engine diagnostics"
        );
        for fault in faults {
            let key = format!("diagnosis:last:{}", diagnose::meta_key(&fault.reason));
            let last = self.memory.meta(&key).ok().flatten();
            if !diagnose::should_report(last.as_deref(), now, window) {
                continue;
            }
            let line = diagnose::render(std::slice::from_ref(&fault));
            let _ = self
                .memory
                .append_journal("engine_defect", None, &line, "engine", None);
            let _ = self.memory.set_meta(&key, &now.to_string());
            self.bus.publish(
                "engine_defect",
                serde_json::json!({
                    "reason": fault.reason,
                    "count": fault.count,
                    "action": diagnose::action_for(&fault.reason),
                }),
            );
            if let Some(archive) = &self.archive {
                archive.write_json(
                    &format!("diagnostics/defects-{now}.json"),
                    &serde_json::json!([{
                        "reason": fault.reason,
                        "count": fault.count,
                        "action": diagnose::action_for(&fault.reason),
                    }]),
                );
            }
        }
    }

    async fn propose_playbook(&self, marks: &HashMap<String, Decimal>) -> Option<String> {
        // A clone, not a read guard: the guard would be held across the model
        // turn and block every writer for its whole duration.
        let ledger = self.ledger.read().await.clone();
        let spawned = AtomicUsize::new(0);
        let ctx = ToolCtx {
            memory: &self.memory,
            market: self.market.as_deref(),
            trend_cal: self.trend_cal.as_deref(),
            executor: Some(&*self.exec),
            ledger: &ledger,
            marks,
            worker: false,
            workers: self.workers.as_deref(),
            news: self.news.as_deref(),
            archive: self.archive.as_deref(),
            spawned: Some(&spawned),
            max_workers: self.cfg.workers_per_decision,
            universe_max: self.cfg.universe_max,
            bus: Some(&self.bus),
            judge: self.judge.as_deref(),
            playbook_auto_approve: self.cfg.playbook_auto_approve,
        };
        let body = self.maker.propose_playbook(&ctx).await;
        tracing::debug!(
            marks = marks.len(),
            response_chars = body.as_deref().map_or(0, |body| body.chars().count()),
            "playbook proposal complete"
        );
        body
    }

    async fn decide_under(
        &self,
        marks: &HashMap<String, Decimal>,
        playbook: &str,
    ) -> QueenDecision {
        // See `propose_playbook`: never hold the ledger read guard across the
        // model turn.
        let ledger = self.ledger.read().await.clone();
        let spawned = AtomicUsize::new(0);
        let ctx = ToolCtx {
            memory: &self.memory,
            market: self.market.as_deref(),
            trend_cal: self.trend_cal.as_deref(),
            executor: Some(&*self.exec),
            ledger: &ledger,
            marks,
            worker: false,
            workers: self.workers.as_deref(),
            news: self.news.as_deref(),
            archive: self.archive.as_deref(),
            spawned: Some(&spawned),
            max_workers: self.cfg.workers_per_decision,
            universe_max: self.cfg.universe_max,
            bus: Some(&self.bus),
            judge: self.judge.as_deref(),
            playbook_auto_approve: self.cfg.playbook_auto_approve,
        };
        self.maker.decide_under(&ctx, playbook).await
    }

    /// Propose → forward A/B shadow → promote → activate. Inline execution is
    /// deliberate: a restart abandons the window, which is safer than promoting
    /// on half a sample.
    /// The inputs `evolution_due` is judged on: live closed trades for the
    /// cadence, the pooled record for degradation. One helper so the proposal
    /// and the `status: "due"` announcement cannot disagree.
    fn evolution_inputs(&self) -> (u64, i64, f64) {
        let pool = self.memory.pooled_calibration().unwrap_or_default();
        let closed = u64::try_from(self.memory.closed_count().unwrap_or(0)).unwrap_or(0);
        (
            closed,
            pool.effective_samples.round() as i64,
            pool.effective_brier,
        )
    }

    async fn maybe_evolve(&self, marks: &HashMap<String, Decimal>, live: &QueenDecision) {
        let (closed, samples, brier) = self.evolution_inputs();
        let idle = self.shadow.lock().await.is_none();

        if idle
            && evolution::evolution_due(
                closed,
                brier,
                self.cfg.evolve_trades,
                self.cfg.evolve_min_trades,
                self.cfg.supersede_brier,
                samples,
                self.cfg.supersede_min_samples,
            )
            && self.last_evolved.load(Ordering::Relaxed) != closed
        {
            tracing::debug!(
                closed,
                samples,
                brier,
                "evolution due; proposing a playbook"
            );
            let Some(body) = self.propose_playbook(marks).await else {
                tracing::debug!("evolution proposal returned nothing");
                return;
            };
            if body.trim().is_empty() {
                tracing::debug!("evolution proposal was empty");
                return;
            }
            if let Err(reasons) = crate::agent::playbook::validate_playbook_body(&body) {
                let text = format!("playbook proposal rejected: {}", reasons.join("; "));
                let _ = self
                    .memory
                    .append_journal("hold", None, &text, "auto", None);
                return;
            }
            let Ok(version) = evolution::propose_playbook_edit(
                &self.memory,
                &body,
                "queen proposal at cadence",
                &[],
            ) else {
                tracing::debug!("evolution proposal could not be stored");
                return;
            };
            self.last_evolved.store(closed, Ordering::Relaxed);
            let _ = self
                .memory
                .set_meta_mode("evolution:last_closed", &closed.to_string());
            let window = evolution::ShadowWindow::new(version, body, self.cfg.shadow_trades)
                .with_fee_bps(self.cfg.sim_fee_bps);
            tracing::debug!(
                version,
                shadow_trades = self.cfg.shadow_trades,
                "playbook shadow window started"
            );
            let _ = self.memory.save_shadow(Some(&window));
            let _ = self.memory.append_journal(
                "playbook_change",
                None,
                &format!("shadow started v{version}"),
                "auto",
                None,
            );
            *self.shadow.lock().await = Some(window);
            self.bus.publish(
                "playbook_change",
                serde_json::json!({ "status": "shadow_started", "version": version, "calibration_samples": samples }),
            );
        }

        let body = {
            let window = self.shadow.lock().await;
            window
                .as_ref()
                .filter(|w| !w.is_full())
                .map(|w| w.body.clone())
        };
        let Some(body) = body else {
            return;
        };
        let candidate = self.decide_under(marks, &body).await;

        let mut guard = self.shadow.lock().await;
        let Some(window) = guard.as_mut() else {
            return;
        };
        window.record(live, &candidate, marks);
        let _ = self.memory.save_shadow(Some(&*window));
        if !window.is_full() {
            return;
        }

        let (live_result, candidate_result) = window.evaluate(self.cfg.start_cash);
        let version = window.version;
        let body = window.body.clone();
        let current = self.memory.current_playbook().map_or(0, |p| p.version);
        tracing::debug!(
            version,
            live_pnl = %live_result.pnl,
            live_trades = live_result.trades,
            candidate_pnl = %candidate_result.pnl,
            candidate_trades = candidate_result.trades,
            current_version = current,
            "shadow window evaluated"
        );
        // A candidate that never traded cannot beat the live book.
        let should_promote = candidate_result.trades > 0
            && evolution::promote(
                u32::try_from(version).unwrap_or(0),
                u32::try_from(current).unwrap_or(0),
                &evolution::build_promo_metrics(&live_result, &candidate_result),
            ) == evolution::PromoteDecision::Promote;

        if should_promote {
            match self
                .memory
                .activate_playbook(version, "queen", "promoted by shadow A/B")
            {
                Ok(()) => {
                    if let Err(err) = crate::agent::memory::export_playbook(
                        version,
                        &body,
                        &self.cfg.playbook_export_dir,
                    ) {
                        tracing::warn!(version, error = %err, "playbook export failed");
                    }
                    if let Some(archive) = &self.archive {
                        archive.write_text(&format!("playbook/v{version}.md"), &body);
                    }
                }
                Err(err) => {
                    tracing::warn!(version, error = %err, "playbook activation failed");
                    let _ = self.memory.append_journal(
                        "playbook_change",
                        None,
                        &format!("activation failed v{version}: {err}"),
                        "auto",
                        None,
                    );
                }
            }
        }
        *guard = None;
        drop(guard);
        let _ = self.memory.save_shadow(None);

        let status = if should_promote {
            "promoted"
        } else {
            "discarded"
        };
        tracing::debug!(
            version,
            status,
            live_pnl = %live_result.pnl,
            candidate_pnl = %candidate_result.pnl,
            "shadow decision"
        );
        let _ = self.memory.append_journal(
            "playbook_change",
            None,
            &format!(
                "{status} v{version}: live pnl {} vs candidate {}",
                live_result.pnl, candidate_result.pnl
            ),
            "",
            None,
        );
        self.bus.publish(
            "playbook_change",
            serde_json::json!({
                "status": status,
                "version": version,
                "live_pnl": live_result.pnl.to_string(),
                "candidate_pnl": candidate_result.pnl.to_string(),
            }),
        );
    }

    async fn archive_metrics(&self) {
        let snapshot = self.snapshot.read().await.clone();
        let equity = snapshot.equity;
        // Track the high-water mark even when archiving is off: the dashboard's
        // drawdown reads the same number.
        let peak = self.observe_peak(equity, snapshot.start_equity);
        let drawdown = peak - equity;

        let Some(archive) = &self.archive else {
            return;
        };
        let (samples, mean_brier) = self.memory.calibration_summary().unwrap_or((0, 0.0));
        let trades = self.memory.closed_trades(10_000).unwrap_or_default();
        let attribution = metrics::edge_attribution(&trades);
        let mut edge = serde_json::Map::new();
        for (class, stats) in attribution {
            edge.insert(
                class.as_str().to_string(),
                serde_json::json!({
                    "n": stats.n,
                    "expectancy": stats.expectancy.to_string(),
                }),
            );
        }
        archive.write_json(
            &format!("metrics/daily-{}.json", crate::archive::utc_day()),
            &serde_json::json!({
                "date": chrono::Utc::now().format("%Y-%m-%d").to_string(),
                "ts": chrono::Utc::now().to_rfc3339(),
                "equity": equity.to_string(),
                "free_margin": snapshot.free_margin.to_string(),
                "margin_used": snapshot.margin_used.to_string(),
                "positions": snapshot.positions.len(),
                "closed_trades": snapshot.closed_trades,
                "calibration": {
                    "samples": samples,
                    "mean_brier": mean_brier,
                },
                "edge_attribution": edge,
                "drawdown": {
                    "peak": peak.to_string(),
                    "current": drawdown.to_string(),
                },
                "readiness": {
                    "closed_trades": snapshot.closed_trades,
                    "calibration": snapshot.calibration,
                    "shadow": snapshot.shadow,
                },
            }),
        );
    }

    /// Advance and persist the equity high-water mark. The starting cash is a
    /// floor: before the first profitable sample the peak is the account's
    /// opening equity, not zero.
    fn observe_peak(&self, equity: Decimal, start: Decimal) -> Decimal {
        let floor = if start > Decimal::ZERO {
            start
        } else {
            self.cfg.start_cash
        };
        let mut peak = self
            .peak_equity
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let previous = *peak;
        *peak = (*peak).max(equity).max(floor);
        let value = *peak;
        drop(peak);
        // Writing the peak is a synchronous SQLite call on a path the loop
        // walks every cycle, so only pay for it when the number moved — or on
        // the first sample, which must land even if it equals the floor.
        let first = !self.peak_persisted.swap(true, Ordering::Relaxed);
        if value != previous || first {
            let _ = self.memory.set_meta(
                &format!("metrics:peak_equity:{}", self.cfg.mode),
                &value.to_string(),
            );
        }
        value
    }

    /// Seed the high-water mark from the live account when this mode has no
    /// stored one. A database that was paper-traded at 500 must not open a
    /// live account of 50 showing a 90% drawdown it never had.
    pub fn seed_peak(&self, equity: Decimal) {
        if self.peak_persisted.load(Ordering::Relaxed) || equity <= Decimal::ZERO {
            return;
        }
        let mut peak = self
            .peak_equity
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *peak = equity;
    }

    async fn archive_equity(&self) {
        let Some(archive) = &self.archive else {
            return;
        };
        let snapshot = self.snapshot.read().await.clone();
        archive.append_daily(
            "equity",
            &serde_json::to_value(&snapshot).unwrap_or_default(),
        );
    }

    async fn perception_snapshot(&self, marks: &HashMap<String, Decimal>) -> String {
        let ledger = self.ledger.read().await;
        format!(
            "equity={} free_margin={} positions={} marks={:?}",
            ledger.equity(marks),
            ledger.free_margin(marks),
            ledger.positions.len(),
            marks
        )
    }

    pub async fn refresh_snapshot(&self) {
        let headlines = match &self.news {
            Some(news) => news.headlines().await,
            None => Vec::new(),
        };
        let marks = self.marks.read().await.clone();
        let funding = self.funding.read().await.clone();
        let ledger = self.ledger.read().await;
        let equity = ledger.equity(&marks);
        let (shadow, shadow_version, shadow_decisions, shadow_max) = {
            let window = self.shadow.lock().await;
            window.as_ref().map_or_else(
                || {
                    (
                        format!(
                            "idle · every {} trades · {} window",
                            self.cfg.evolve_trades, self.cfg.shadow_trades
                        ),
                        0,
                        0,
                        0,
                    )
                },
                |w| {
                    (
                        format!("shadow v{} · {}/{}", w.version, w.decisions, w.max),
                        w.version,
                        w.decisions,
                        w.max,
                    )
                },
            )
        };
        let mut snap = self.snapshot.write().await;

        snap.agent_enabled = self.cfg.agent_enabled;
        snap.paused = self.paused.load(Ordering::Relaxed);
        snap.equity = equity;
        snap.free_margin = ledger.free_margin(&marks);
        snap.margin_used = ledger.margin_used;
        snap.positions = ledger.positions.values().cloned().collect();
        snap.marks = marks;
        snap.funding = funding;
        snap.review_min = self.cfg.review_secs / 60;
        snap.pnl = if snap.start_equity > Decimal::ZERO {
            equity - snap.start_equity
        } else {
            Decimal::ZERO
        };
        snap.pnl_pct = if snap.start_equity > Decimal::ZERO {
            (snap.pnl / snap.start_equity * Decimal::from(100))
                .to_f64()
                .unwrap_or(0.0)
        } else {
            0.0
        };

        let now = chrono::Utc::now().timestamp();
        snap.uptime_secs = u64::try_from((now - snap.started_at).max(0)).unwrap_or(0);
        snap.closed_trades = usize::try_from(self.memory.closed_count().unwrap_or(0)).unwrap_or(0);
        let (calibration_samples, calibration) =
            self.memory.calibration_summary().unwrap_or((0, 0.0));
        snap.calibration = calibration;
        snap.calibration_samples = calibration_samples;
        // The live number is what this run did; the pool is what it is judged
        // on. The board shows both so a live record that is still short cannot
        // hide the paper prior behind it — or take credit for it.
        snap.calibration_pool = self.memory.pooled_calibration().unwrap_or_default();
        snap.shadow = shadow;
        snap.shadow_version = shadow_version;
        snap.shadow_decisions = shadow_decisions;
        snap.shadow_max = shadow_max;
        snap.decisions = self.memory.decision_count().unwrap_or(0);
        snap.tool_calls = self.memory.tool_call_total().unwrap_or(0);
        snap.workers = self.memory.worker_count().unwrap_or(0);
        if let Ok(playbook) = self.memory.current_playbook() {
            snap.playbook_version = playbook.version;
            snap.playbook_reason = playbook.reason;
            snap.playbook_body = playbook.body;
        }
        if let Some(spend) = &self.spend {
            snap.spend_today = spend.spent();
            snap.spend_cap = spend.cap();
            snap.spend_tokens = spend.tokens();
            snap.spend_unpriced = spend.is_unpriced();
        }
        let last_review = self.last_review_at.load(Ordering::Relaxed);
        snap.last_cycle_at = (last_review > 0).then_some(last_review);
        // The ETA is for the scheduled review, not the last event-driven
        // cycle. Reading `last_review_at` here made the ETA slide forward on
        // every candle close while the review itself never ran.
        //
        // The runner floors the cadence at ten seconds, so the ETA uses the
        // same floor: a configured zero would otherwise report "paused" while
        // reviews still fired every ten seconds.
        let last_scheduled = self.last_scheduled_review_at.load(Ordering::Relaxed);
        let review_secs = self.cfg.review_secs.max(10);
        snap.next_review_at = if last_scheduled > 0 {
            Some(last_scheduled.saturating_add(i64::try_from(review_secs).unwrap_or(0)))
        } else {
            None
        };
        let market_at = self.market_updated_at.load(Ordering::Relaxed);
        snap.market_updated_at = (market_at > 0).then_some(market_at);
        let db_path =
            std::env::var("AUTOBEES_DB").unwrap_or_else(|_| "data/autobees.sqlite".into());
        snap.db_bytes = std::fs::metadata(db_path).map_or(0, |meta| meta.len());
        snap.recent_activity = self.memory.recent_journal(40, None).unwrap_or_default();
        // The veto card reads the code-level refusals: the evidence gate and
        // the venue rules. A Queen-level hold is her own judgement, not a
        // code veto, and is not counted here.
        snap.recent_rejects = self
            .memory
            .recent_journal_kinds(&["code_veto"], 6)
            .unwrap_or_default();
        snap.engine_defects = self
            .memory
            .recent_journal_kinds(&["engine_defect"], 4)
            .unwrap_or_default();
        snap.workers_recent = self.memory.recent_workers(12).unwrap_or_default();
        snap.tool_stats = self.memory.tool_stats(8).unwrap_or_default();
        snap.calibration_rows = self.memory.calibration_rows(8).unwrap_or_default();
        snap.recent_trades = self.memory.closed_trades(8).unwrap_or_default();
        snap.headlines = headlines.into_iter().take(8).collect();
        snap.theses = self.memory.open_theses().unwrap_or_default();
        snap.standing_thesis = self.memory.standing_thesis().unwrap_or_default();
        // The last thought is a Queen rationale, not the perception score
        // that arrives just before it. Prefer thinking, then a hold/reject.
        if let Ok(entries) = self.memory.recent_journal(8, None) {
            let entry = entries
                .iter()
                .find(|e| matches!(e.kind.as_str(), "thesis" | "lesson" | "thought"))
                .or_else(|| {
                    entries
                        .iter()
                        .find(|e| matches!(e.kind.as_str(), "hold" | "code_veto"))
                });
            if let Some(entry) = entry {
                snap.last_thought = Some(entry.text.clone());
            }
        }

        // Keep one session's curve. A duplicate point is only added when the
        // equity moved or a minute passed, so repeated refreshes stay smooth.
        let push = snap
            .equity_curve
            .last()
            .is_none_or(|p| p.equity != equity || now.saturating_sub(p.ts) >= 60);
        if push {
            snap.equity_curve
                .push(crate::snapshot::EquityPoint { ts: now, equity });
            if snap.equity_curve.len() > 720 {
                snap.equity_curve.remove(0);
            }
        }

        let published = snap.clone();
        drop(snap);
        self.bus.publish(
            "snapshot",
            serde_json::to_value(published).unwrap_or_default(),
        );
    }

    /// Run the exit guard on its own cadence so a slow model cycle cannot
    /// postpone a stop. Only held coins' marks are refreshed; the main loop
    /// still does the full watchlist sweep.
    pub async fn guard_loop(self: Arc<Self>, shutdown: CancellationToken) {
        if self.guard.is_none() {
            // No guard to run. Idle until shutdown: the runner watches this
            // task and must not read "nothing to do" as "the guard died".
            shutdown.cancelled().await;
            return;
        }
        let mut tick = tokio::time::interval(Duration::from_secs(self.cfg.tick_secs.max(1)));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        // The venue is the only authority on what is actually held, so the
        // book is re-read on its own cadence. It is deliberately slower than
        // the tick: reconciliation is three authenticated calls.
        let mut reconcile =
            tokio::time::interval(Duration::from_secs(self.cfg.reconcile_secs.max(30)));
        reconcile.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                () = shutdown.cancelled() => break,
                () = self.flatten.notified() => {
                    let closed = self.flatten_all().await;
                    tracing::warn!("owner flatten closed {closed} position(s)");
                }
                _ = reconcile.tick() => {
                    tracing::debug!("reconcile tick");
                    self.reconcile().await;
                }
                _ = tick.tick() => {
                    // An order that failed, or a close with nothing to close,
                    // means the venue may have moved without the engine. Ask
                    // the venue before the guard acts on a book that might be
                    // a phantom.
                    if self.reconcile_due.swap(false, Ordering::Relaxed) {
                        tracing::debug!("guard requested a reconcile");
                        self.reconcile().await;
                    }
                    self.refresh_position_marks().await;
                    self.guard_tick().await;
                }
            }
        }
    }

    /// Refresh only the marks the guard needs: the held coins.
    pub async fn refresh_position_marks(&self) {
        let Some(market) = self.market.clone() else {
            return;
        };
        let symbols: Vec<String> = self.ledger.read().await.positions.keys().cloned().collect();
        for symbol in symbols {
            if let Ok(ticker) = market.ticker(&symbol).await {
                self.marks
                    .write()
                    .await
                    .insert(symbol, ticker.stop_reference());
                self.market_updated_at
                    .store(chrono::Utc::now().timestamp(), Ordering::Relaxed);
            }
        }
    }

    /// Event-driven runner: review timer, candle close, ATR move, stop
    /// proximity, funding flip, and material news on a watched coin.
    pub async fn run(self: Arc<Self>, shutdown: CancellationToken) {
        if !self.cfg.agent_enabled {
            return;
        }
        tracing::info!("queen loop started (venue={})", self.venue.is_some());
        let mut tick =
            tokio::time::interval(std::time::Duration::from_secs(self.cfg.tick_secs.max(1)));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let guard = self.clone();
        let guard_shutdown = shutdown.clone();
        let mut guard_task = tokio::spawn(guard.guard_loop(guard_shutdown));
        let mut clock = LoopClock::new(Instant::now());
        let mut last_marks: HashMap<String, Decimal> = HashMap::new();
        let mut last_funding: HashMap<String, Decimal> = HashMap::new();
        let mut last_candle: HashMap<String, i64> = HashMap::new();
        let mut last_news_key: Option<String> = None;

        loop {
            tokio::select! {
                () = shutdown.cancelled() => break,
                // A dead exit guard is worse than no engine: stop the loop
                // rather than keep trading with stops that are no longer
                // enforced.
                result = &mut guard_task => {
                    if let Err(err) = result {
                        tracing::error!("exit guard task failed: {err}");
                    }
                    break;
                }
                _ = tick.tick() => {
                    let Some(venue) = self.venue.clone() else {
                        self.bus.publish("review_due", serde_json::json!({}));
                        self.refresh_snapshot().await;
                        continue;
                    };

                    // The review timer is the one trigger the perception gate
                    // cannot veto. It is kept apart from the event-driven
                    // triggers: an event cycle must not postpone the review.
                    let tick_now = Instant::now();
                    let review_due = clock.review_due(tick_now, self.cfg.review_secs);
                    let mut due = review_due;

                    let positions: Vec<(String, Option<Decimal>)> = self
                        .ledger
                        .read()
                        .await
                        .positions
                        .values()
                        .map(|p| (p.symbol.clone(), p.stop_px))
                        .collect();
                    let mut watched = self.cfg.watchlist.clone();
                    for (symbol, _) in &positions {
                        if !watched.contains(symbol) {
                            watched.push(symbol.clone());
                        }
                    }
                    let stops: HashMap<&str, Option<Decimal>> = positions
                        .iter()
                        .map(|(symbol, stop)| (symbol.as_str(), *stop))
                        .collect();

                    if let Some(market) = self.market.clone() {
                        // One pass per watched symbol. Held symbols used to be
                        // fetched twice, once for the stop/ATR data and again
                        // for the candle-close check, which doubled the
                        // funding and candle calls against the venue each tick.
                        for symbol in &watched {
                            let is_position = stops.contains_key(symbol.as_str());
                            let stop = stops.get(symbol.as_str()).copied().flatten();

                            // The mark drives the stop guard and the equity
                            // curve, and the live venue triggers its resting
                            // stops on the mark too. Paper must judge the same
                            // price or the two diverge. Only a held coin needs
                            // a ticker; the watchlist reads the candle close.
                            //
                            // With a guard running, its own task already
                            // refreshes the held marks every tick so a stop is
                            // judged on a live price while the model thinks.
                            // Fetching the same ticker again here doubles the
                            // venue calls and lets two writers race inside one
                            // tick: the older price can land after the guard's.
                            // Read what the guard wrote instead.
                            let mut mark = None;
                            let mut prev_mark = None;
                            if is_position {
                                let price = if self.guard.is_some() {
                                    self.marks.read().await.get(symbol.as_str()).copied()
                                } else {
                                    match market.ticker(symbol).await {
                                        Ok(ticker) => {
                                            self.market_updated_at.store(
                                                chrono::Utc::now().timestamp(),
                                                Ordering::Relaxed,
                                            );
                                            let price = ticker.stop_reference();
                                            self.marks
                                                .write()
                                                .await
                                                .insert(symbol.clone(), price);
                                            Some(price)
                                        }
                                        Err(_) => None,
                                    }
                                };
                                if let Some(price) = price {
                                    prev_mark = last_marks.insert(symbol.clone(), price);
                                    mark = Some(price);
                                }
                            }

                            if let Ok(candles) = market
                                .candles(symbol, &self.cfg.trigger_candle, 20)
                                .await
                            {
                                // Candle close: the first sample seeds the
                                // clock, the next bar fires.
                                if let Some(last) = candles.last() {
                                    if let Some(prev) = last_candle.get(symbol) {
                                        if *prev != last.open_time {
                                            tracing::debug!(
                                                symbol,
                                                open_time = last.open_time,
                                                "trigger: candle close"
                                            );
                                            due = true;
                                        }
                                    }
                                    last_candle.insert(symbol.clone(), last.open_time);
                                    self.market_updated_at.store(
                                        chrono::Utc::now().timestamp(),
                                        Ordering::Relaxed,
                                    );
                                    self.marks
                                        .write()
                                        .await
                                        .insert(symbol.clone(), last.close);
                                }
                                if let Some(price) = mark {
                                    let atr = triggers::atr(&candles, 14);
                                    if let Some(prev) = prev_mark {
                                        if triggers::moved(prev, price, atr, self.cfg.move_atr) {
                                            tracing::debug!(
                                                symbol,
                                                previous = %prev,
                                                price = %price,
                                                atr = ?atr,
                                                move_atr = self.cfg.move_atr,
                                                "trigger: atr move"
                                            );
                                            due = true;
                                        }
                                    }
                                    if let Some(stop) = stop {
                                        if triggers::stop_near(
                                            price,
                                            stop,
                                            atr,
                                            self.cfg.stop_proximity_atr,
                                        ) {
                                            tracing::debug!(
                                                symbol,
                                                price = %price,
                                                stop = %stop,
                                                atr = ?atr,
                                                proximity_atr = self.cfg.stop_proximity_atr,
                                                "trigger: stop proximity"
                                            );
                                            due = true;
                                        }
                                    }
                                }
                            }

                            if let Ok(funding) = market.funding(symbol).await {
                                self.funding
                                    .write()
                                    .await
                                    .insert(symbol.clone(), funding.rate);
                                let prev = last_funding.insert(symbol.clone(), funding.rate);
                                if is_position {
                                    if let Some(prev) = prev {
                                        if triggers::funding_flipped(prev, funding.rate) {
                                            tracing::debug!(
                                                symbol,
                                                previous = %prev,
                                                rate = %funding.rate,
                                                "trigger: funding flip"
                                            );
                                            due = true;
                                        }
                                    }
                                }
                            }
                        }
                    }

                    // Material news on a watched coin.
                    if let Some(news) = &self.news {
                        let items = news.headlines().await;
                        if let Some(first) = items.first() {
                            let key = format!("{}:{}", items.len(), first.title);
                            let changed =
                                last_news_key.as_ref().is_some_and(|prev| *prev != key);
                            if changed
                                && items.iter().any(|h| {
                                    watched.iter().any(|coin| {
                                        crate::market::rss_news::mentions(&h.title, coin)
                                    })
                                })
                            {
                                tracing::debug!(
                                    items = items.len(),
                                    first = %crate::redact::redact(&first.title),
                                    "trigger: material news"
                                );
                                due = true;
                            }
                            last_news_key = Some(key);
                        }
                    }

                    tracing::debug!(
                        "queen tick elapsed={:?} review_due={} due={} review_secs={}",
                        clock.cycle_elapsed(tick_now),
                        review_due,
                        due,
                        self.cfg.review_secs
                    );

                    // Exit authority lives on its own task: a model turn can
                    // run for minutes, and a stop breached during it must not
                    // wait for the cycle to return.
                    if due {
                        let cycle_at = chrono::Utc::now().timestamp();
                        clock.note_cycle(Instant::now(), review_due);
                        self.last_review_at.store(cycle_at, Ordering::Relaxed);
                        if review_due {
                            self.last_scheduled_review_at
                                .store(cycle_at, Ordering::Relaxed);
                        }
                        let marks = self.marks.read().await.clone();
                        let margin = self.ledger.read().await.free_margin(&marks);
                        // One row per cycle: what it cost and how long it
                        // took. Reconstructed from the spend counter's delta,
                        // so it covers the Queen's turn and every worker.
                        let tokens_before = self.spend.as_ref().map_or(0, |s| s.tokens());
                        let spent_before =
                            self.spend.as_ref().map_or(Decimal::ZERO, |s| s.spent());
                        let started = Instant::now();
                        let decision =
                            self.cycle_with(venue.as_ref(), margin, review_due).await;
                        let (tokens, cost) =
                            cycle_cost(self.spend.as_deref(), tokens_before, spent_before);
                        tracing::debug!(
                            review_due,
                            elapsed_ms = u64::try_from(started.elapsed().as_millis())
                                .unwrap_or(u64::MAX),
                            actions = decision.actions.len(),
                            rationale = %crate::redact::redact(&decision.rationale),
                            tokens,
                            cost = %cost,
                            "cycle complete"
                        );
                        let outcome = if decision
                            .actions
                            .iter()
                            .all(|action| action.action == Action::Hold)
                        {
                            "hold"
                        } else {
                            "act"
                        };
                        let _ = self.memory.record_cycle(
                            tokens,
                            cost,
                            u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
                            decision.actions.len(),
                            outcome,
                        );
                    } else {
                        // Keep the board live between wakes: marks, funding,
                        // ages, and the wake meter all read this snapshot.
                        self.refresh_snapshot().await;
                    }
                }
            }
        }
        guard_task.abort();
    }
}

/// The two cadences the runner keeps.
///
/// Every cycle moves `last_cycle`; only a scheduled review moves
/// `last_scheduled_review`. Event-driven cycles must not postpone the review,
/// or a busy market starves the one review the perception gate cannot veto.
struct LoopClock {
    last_cycle: Instant,
    last_scheduled_review: Instant,
}

impl LoopClock {
    fn new(now: Instant) -> Self {
        Self {
            last_cycle: now,
            last_scheduled_review: now,
        }
    }

    fn cycle_elapsed(&self, now: Instant) -> Duration {
        now.saturating_duration_since(self.last_cycle)
    }

    fn review_due(&self, now: Instant, review_secs: u64) -> bool {
        now.saturating_duration_since(self.last_scheduled_review)
            >= Duration::from_secs(review_secs.max(10))
    }

    fn note_cycle(&mut self, now: Instant, scheduled_review: bool) {
        self.last_cycle = now;
        if scheduled_review {
            self.last_scheduled_review = now;
        }
    }
}

struct FixedMargin(Decimal);
impl MarginView for FixedMargin {
    fn remaining(&self) -> Decimal {
        self.0
    }
}

/// The static venue view plus the live position sizes for reduce-only checks.
struct LedgerVenue<'a> {
    inner: &'a dyn VenueView,
    positions: HashMap<String, Decimal>,
    sides: HashMap<String, Side>,
    qtys: HashMap<String, Decimal>,
    marks: HashMap<String, Decimal>,
}

impl VenueView for LedgerVenue<'_> {
    fn symbol_exists(&self, symbol: &str) -> bool {
        self.inner.symbol_exists(symbol)
    }
    fn min_notional(&self, symbol: &str) -> Decimal {
        self.inner.min_notional(symbol)
    }
    fn bracket_max_leverage(&self, symbol: &str, notional: Decimal) -> f64 {
        self.inner.bracket_max_leverage(symbol, notional)
    }
    fn lot_size(&self, symbol: &str) -> Decimal {
        self.inner.lot_size(symbol)
    }
    fn tick_size(&self, symbol: &str) -> Decimal {
        self.inner.tick_size(symbol)
    }
    fn position_qty(&self, symbol: &str) -> Decimal {
        self.qtys.get(symbol).copied().unwrap_or(Decimal::ZERO)
    }
    fn position_mark(&self, symbol: &str) -> Decimal {
        // A missing mark falls back to the position's entry price. Refusing a
        // close because the price feed is behind would leave the Queen
        // unable to exit, and an exit that cannot happen is the worst failure
        // this system has. The order carries the exact quantity, so the fill
        // price does not change how much leaves the book.
        self.marks.get(symbol).copied().unwrap_or_else(|| {
            self.positions.get(symbol).map_or(Decimal::ZERO, |size| {
                let qty = self.qtys.get(symbol).copied().unwrap_or(Decimal::ZERO);
                if qty.is_zero() {
                    Decimal::ZERO
                } else {
                    *size / qty
                }
            })
        })
    }
    fn position_side(&self, symbol: &str) -> Option<Side> {
        self.sides.get(symbol).copied()
    }
}

/// The coins to sense this cycle.
///
/// The rotating coin keeps the Queen looking across its watchlist even when
/// it holds nothing.
///
/// The spend delta a cycle produced. A cap rollover between the two reads
/// makes the second reading smaller; clamp to zero rather than record a
/// negative cost.
fn cycle_cost(
    spend: Option<&SpendTracker>,
    tokens_before: u64,
    spent_before: Decimal,
) -> (u64, Decimal) {
    spend.map_or((0, Decimal::ZERO), |s| {
        (
            s.tokens().saturating_sub(tokens_before),
            (s.spent() - spent_before).max(Decimal::ZERO),
        )
    })
}

/// A coin with no memos is uncovered, not neutral. The stop-breach guard
/// protects every held position each tick, independent of this rotation.
fn fanout_specs(ledger: &Ledger, watchlist: &[String], round: usize) -> Vec<WorkerSpec> {
    let mut rotation: Vec<String> = watchlist.to_vec();
    for pos in ledger.positions.values() {
        if !rotation.contains(&pos.symbol) {
            rotation.push(pos.symbol.clone());
        }
    }

    let coin = if rotation.is_empty() {
        None
    } else {
        Some(rotation[round % rotation.len()].clone())
    };

    let mut specs = Vec::new();
    if let Some(coin) = coin {
        for channel in channels::coin_channels() {
            specs.push(channels::spec_for(channel, &coin));
        }
    }
    // The self-review is an account-level question, not a coin's.
    specs.push(channels::spec_for(channels::Channel::SelfReview, ""));
    specs
}

/// The edge and confidence a position is scored against when it is reduced or
/// closed. The thesis recorded at entry is the only honest label: the exit
/// action's `edge_class` is a re-declaration by the same model, and the entry
/// confidence is the number the open actually claimed.
fn exit_score(thesis: Option<&Thesis>, exit: &QueenIntent) -> (EdgeClass, Option<f64>) {
    match thesis {
        Some(thesis) => {
            let edge = EdgeClass::parse(&thesis.edge_class).unwrap_or(EdgeClass::Other);
            let stated = (thesis.confidence > 0.0).then_some(thesis.confidence);
            (edge, stated)
        }
        None => (exit.edge_class, None),
    }
}

/// A hold the engine produced, not the model. It is journaled and published,
/// but `decisions` holds model turns only.
fn engine_hold(decision: &QueenDecision) -> Option<&'static str> {
    let rationale = decision.rationale.as_str();
    if rationale.starts_with(crate::agent::brain::TRANSPORT_PREFIX) {
        Some("transport")
    } else if rationale == crate::agent::brain::DAILY_CAP_HOLD {
        Some("budget")
    } else {
        None
    }
}

/// The channels to run for the coins a decision names that the first pass
/// did not already cover.
///
/// The Queen is told to scan the whole universe and may open any coin. The
/// evidence must cover the trade being sized, so a coin the Queen names is
/// sensed before the sizing gate reads it. A coin already covered is skipped
/// so it is not paid for twice.
fn decision_specs(
    decision: &QueenDecision,
    covered: &std::collections::HashSet<&str>,
    max_coins: usize,
) -> Vec<WorkerSpec> {
    let mut specs = Vec::new();
    let mut coins: Vec<&str> = Vec::new();
    for intent in &decision.actions {
        let Some(coin) = intent.coin.as_deref() else {
            continue;
        };
        if coin.is_empty() || covered.contains(coin) || coins.contains(&coin) {
            continue;
        }
        if coins.len() >= max_coins {
            break;
        }
        coins.push(coin);
        for channel in channels::coin_channels() {
            specs.push(channels::spec_for(channel, coin));
        }
    }
    specs
}

/// Build the venue order for a validated intent.
///
/// A reduction is expressed in base units, not quote notional: the position is
/// held in base units, and a notional-sized reduction leaves dust whenever the
/// venue's fill price differs from the mark the size was computed at. A close
/// carries the whole position quantity so the fill is exact.
///
/// A trim is sized in quote terms, so it converts at the mark — the price the
/// Queen was looking at — and not at the entry price. Converting at the entry
/// price makes a trim close the whole position whenever the price has risen
/// against the entry.
/// True when two books hold the same positions at the same sizes.
///
/// Used only to detect that the book moved while a reconcile was in flight; a
/// price or a protective level is allowed to move, a position is not.
/// The human-readable differences between the local book and the venue's.
fn divergence_notes(local: &Ledger, account: &VenueAccount) -> Vec<String> {
    let mut notes = Vec::new();
    for venue in &account.positions {
        match local.positions.get(&venue.symbol) {
            None => notes.push(format!(
                "{}: venue holds {} and the local book is flat",
                venue.symbol, venue.qty
            )),
            Some(position) if materially_different(position.qty.abs(), venue.qty) => notes.push(
                format!(
                    "{}: venue {} vs local {}",
                    venue.symbol,
                    venue.qty,
                    position.qty.abs()
                ),
            ),
            Some(_) => {}
        }
    }
    for symbol in local.positions.keys() {
        if !account.positions.iter().any(|p| &p.symbol == symbol) {
            notes.push(format!(
                "{symbol}: local holds a position the venue does not"
            ));
        }
    }
    notes
}

fn same_book(a: &Ledger, b: &Ledger) -> bool {
    if a.positions.len() != b.positions.len() {
        return false;
    }
    a.positions.iter().all(|(symbol, position)| {
        b.positions.get(symbol).is_some_and(|other| {
            position.side == other.side && !materially_different(position.qty, other.qty)
        })
    })
}

/// True when two position sizes differ by more than rounding noise.
///
/// A fill quantity carries the venue's precision while the venue reports the
/// position rounded to the symbol's step, so an exact comparison would report
/// a divergence on every reconcile.
fn materially_different(a: Decimal, b: Decimal) -> bool {
    let diff = (a - b).abs();
    let tolerance = (b.abs() * Decimal::new(1, 4)).max(Decimal::new(1, 6));
    diff > tolerance
}

/// The venue-side idempotency key for one action.
///
/// A decision is persisted before any order is sent, so `(decision_id, index)`
/// names exactly one intended order. If the response is lost and the engine
/// retries, the venue rejects the duplicate instead of filling it twice, and
/// the engine can look the order up by this id instead of guessing.
fn client_order_id(decision_id: Option<i64>, index: usize) -> String {
    format!("ab{}-{index}", decision_id.unwrap_or(0))
}

fn floor_to(value: Decimal, step: Decimal) -> Decimal {
    if step <= Decimal::ZERO {
        value
    } else {
        (value / step).floor() * step
    }
}

fn to_order(
    intent: &QueenIntent,
    ledger: &Ledger,
    marks: &HashMap<String, Decimal>,
    venue: &dyn VenueView,
    client_order_id: Option<String>,
) -> Result<OrderReq, String> {
    let coin = intent.coin.clone().ok_or_else(|| "no coin".to_string())?;
    let position = ledger.positions.get(&coin);
    // An exit must not be blocked because the feed has not reached the coin:
    // the entry price is the documented fallback for a position's price. New
    // risk is different — it is sized at a price someone actually saw.
    let mark = marks
        .get(&coin)
        .copied()
        .or_else(|| position.map(|pos| pos.entry));
    let reduction = matches!(intent.action, Action::Close | Action::Trim);
    let qty = match intent.action {
        Action::Close => position
            .map(|pos| pos.qty.abs())
            .ok_or_else(|| format!("no {coin} position to close"))?,
        Action::Hold => return Err("a hold is not an order".into()),
        _ => {
            let mark = mark.ok_or_else(|| format!("no mark for {coin}"))?;
            let notional = intent.size_usd.unwrap_or(Decimal::ZERO);
            let sized = floor_to(notional / mark, venue.lot_size(&coin));
            if intent.action == Action::Trim {
                sized.min(position.map_or(Decimal::ZERO, |pos| pos.qty.abs()))
            } else {
                sized
            }
        }
    };
    if qty <= Decimal::ZERO {
        return Err("quantity rounds below the venue step".into());
    }
    if intent.action != Action::Close {
        let price = mark.ok_or_else(|| format!("no mark for {coin}"))?;
        if qty * price < venue.min_notional(&coin) {
            return Err("rounded size is under the venue minimum".into());
        }
    }
    Ok(OrderReq {
        symbol: coin,
        side: intent.side.unwrap_or(Side::Long),
        notional: intent
            .size_usd
            .unwrap_or_else(|| qty * mark.unwrap_or(Decimal::ZERO)),
        qty,
        leverage: intent.leverage.unwrap_or(1.0),
        client_order_id,
        stop_px: intent.stop_px,
        take_profit_px: intent.take_profit_px,
        reduce_only: reduction,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::types::EdgeClass;

    fn thesis_with(edge: &str, confidence: f64) -> Thesis {
        Thesis {
            id: 1,
            coin: "ATOMUSDT".into(),
            side: "long".into(),
            thesis: "t".into(),
            invalidation: "i".into(),
            edge_class: edge.into(),
            created: 0,
            closed: false,
            confidence,
        }
    }

    fn exit_intent(edge: EdgeClass, confidence: f64) -> QueenIntent {
        QueenIntent {
            action: Action::Close,
            coin: Some("ATOMUSDT".into()),
            side: None,
            size_usd: None,
            leverage: None,
            stop_px: None,
            take_profit_px: None,
            edge_class: edge,
            thesis: String::new(),
            invalidation: String::new(),
            confidence,
            evidence: Vec::new(),
        }
    }

    fn open_intent(coin: &str, size_usd: Decimal) -> QueenIntent {
        QueenIntent {
            action: Action::Open,
            coin: Some(coin.into()),
            side: Some(Side::Long),
            size_usd: Some(size_usd),
            leverage: Some(2.0),
            stop_px: None,
            take_profit_px: None,
            edge_class: EdgeClass::MeanReversion,
            thesis: String::new(),
            invalidation: String::new(),
            confidence: 0.6,
            evidence: Vec::new(),
        }
    }

    struct TestVenue;

    impl VenueView for TestVenue {
        fn symbol_exists(&self, _symbol: &str) -> bool {
            true
        }

        fn min_notional(&self, _symbol: &str) -> Decimal {
            Decimal::from(5)
        }

        fn bracket_max_leverage(&self, _symbol: &str, _notional: Decimal) -> f64 {
            20.0
        }

        fn lot_size(&self, _symbol: &str) -> Decimal {
            Decimal::new(1, 3)
        }

        fn tick_size(&self, _symbol: &str) -> Decimal {
            Decimal::new(1, 1)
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

    /// An order size the venue cannot express is not a small order: it is no
    /// order. Sending it would be rejected by the venue after the decision,
    /// the journal and the margin check all said yes.
    #[test]
    fn an_order_that_rounds_to_zero_is_refused() {
        let marks = HashMap::from([("BTCUSDT".to_string(), Decimal::from(100_000))]);
        let intent = open_intent("BTCUSDT", Decimal::from(6));
        let err = to_order(&intent, &Ledger::default(), &marks, &TestVenue, None).unwrap_err();
        assert!(err.contains("step"), "{err}");
    }

    #[test]
    fn exit_score_prefers_the_entry_thesis() {
        let thesis = thesis_with("funding", 0.7);
        let (edge, said) = exit_score(Some(&thesis), &exit_intent(EdgeClass::MeanReversion, 0.9));
        assert_eq!(
            edge,
            EdgeClass::Funding,
            "the position was opened on funding"
        );
        assert_eq!(said, Some(0.7), "the entry confidence is the one to score");
    }

    #[test]
    fn exit_score_has_no_calibration_sample_without_a_thesis() {
        let (edge, said) = exit_score(None, &exit_intent(EdgeClass::MeanReversion, 0.9));
        assert_eq!(
            edge,
            EdgeClass::MeanReversion,
            "no thesis: keep the only label"
        );
        assert_eq!(
            said, None,
            "no stated confidence, so no calibration fiction"
        );
    }

    #[test]
    fn engine_holds_are_classified_by_their_own_strings() {
        let transport = QueenDecision::hold(format!(
            "{} request timeout after 45000ms",
            crate::agent::brain::TRANSPORT_PREFIX
        ));
        assert_eq!(engine_hold(&transport), Some("transport"));

        let budget = QueenDecision::hold(crate::agent::brain::DAILY_CAP_HOLD);
        assert_eq!(engine_hold(&budget), Some("budget"));

        assert_eq!(engine_hold(&QueenDecision::hold("no edge")), None);
    }

    fn sensed_coin(specs: &[WorkerSpec]) -> String {
        let spec = &specs[0];
        let coin = ["BTCUSDT", "ETHUSDT", "XRPUSDT", "SOLUSDT"]
            .iter()
            .find(|c| spec.question.contains(**c))
            .expect("spec question names a known coin");
        (*coin).to_string()
    }

    /// Event-driven cycles must not move the review timer. If they do, a
    /// market that wakes the Queen every 15 minutes can starve the one review
    /// the perception gate is not allowed to veto.
    #[test]
    fn event_cycles_do_not_postpone_the_scheduled_review() {
        let t0 = Instant::now();
        let mut clock = LoopClock::new(t0);
        clock.note_cycle(t0 + Duration::from_secs(30), false);
        clock.note_cycle(t0 + Duration::from_secs(90), false);

        assert!(!clock.review_due(t0 + Duration::from_secs(3_599), 3_600));
        assert!(clock.review_due(t0 + Duration::from_secs(3_600), 3_600));
    }

    #[test]
    fn a_scheduled_review_restarts_the_review_clock() {
        let t0 = Instant::now();
        let mut clock = LoopClock::new(t0);
        clock.note_cycle(t0 + Duration::from_secs(3_600), true);

        assert!(!clock.review_due(t0 + Duration::from_secs(3_700), 3_600));
        assert!(clock.review_due(t0 + Duration::from_secs(7_200), 3_600));
    }

    struct StubExec;

    #[async_trait]
    impl Executor for StubExec {
        async fn place(
            &self,
            _req: OrderReq,
        ) -> Result<crate::exchange::types::Fill, crate::exchange::types::ExchangeError> {
            Err(crate::exchange::types::ExchangeError::Other(
                "unused".into(),
            ))
        }
    }

    struct StubMaker;

    #[async_trait]
    impl DecisionMaker for StubMaker {
        async fn decide(&self, _ctx: &ToolCtx<'_>) -> QueenDecision {
            QueenDecision::hold("stub")
        }
    }

    /// A drawdown must be measured from the account's starting equity, not
    /// from the highest point seen since the last restart. The peak is
    /// persisted so a restart cannot hide a drawdown either.
    #[tokio::test]
    async fn drawdown_peak_is_seeded_from_start_cash_and_persisted() {
        let memory = Arc::new(Memory::in_memory().unwrap());
        let dir = tempfile::tempdir().unwrap();
        let archive = Arc::new(crate::archive::Archive::new(dir.path(), "paper", 1));
        let cfg = LoopConfig {
            start_cash: Decimal::from(500),
            ..LoopConfig::default()
        };
        let queen = QueenLoop::new(
            memory.clone(),
            Arc::new(StubExec),
            Box::new(StubMaker),
            cfg.clone(),
        )
        .with_archive(archive);
        *queen.ledger.write().await = Ledger {
            cash: Decimal::from(400),
            ..Ledger::default()
        };
        {
            let mut snap = queen.snapshot.write().await;
            snap.start_equity = Decimal::from(500);
            snap.equity = Decimal::from(400);
        }

        queen.archive_metrics().await;

        assert_eq!(
            *queen.peak_equity.lock().unwrap(),
            Decimal::from(500),
            "the peak is the starting equity, not the first sample"
        );
        let restarted = QueenLoop::new(
            memory,
            Arc::new(StubExec),
            Box::new(StubMaker),
            LoopConfig {
                start_cash: Decimal::from(400),
                ..cfg
            },
        );
        assert_eq!(
            *restarted.peak_equity.lock().unwrap(),
            Decimal::from(500),
            "the peak survives a restart"
        );
    }

    /// A drawdown is measured from the high-water mark, so the peak may only
    /// move up, and the persisted number has to follow it. The meta write is
    /// skipped when nothing changed; the value must still be the peak.
    #[tokio::test]
    async fn the_peak_never_regresses_and_is_persisted() {
        let memory = Arc::new(Memory::in_memory().unwrap());
        let queen = QueenLoop::new(
            memory.clone(),
            Arc::new(StubExec),
            Box::new(StubMaker),
            LoopConfig {
                start_cash: Decimal::from(500),
                ..LoopConfig::default()
            },
        );

        for equity in [400, 650, 300] {
            {
                let mut snap = queen.snapshot.write().await;
                snap.start_equity = Decimal::from(500);
                snap.equity = Decimal::from(equity);
            }
            queen.archive_metrics().await;
        }

        assert_eq!(
            *queen.peak_equity.lock().unwrap(),
            Decimal::from(650),
            "a lower equity must not lower the high-water mark"
        );
        assert_eq!(
            memory.meta("metrics:peak_equity:paper").unwrap().as_deref(),
            Some("650"),
            "the persisted peak is the peak the board reads"
        );
    }

    #[test]
    fn fanout_rotates_across_the_watchlist() {
        let ledger = Ledger::default();
        let watchlist = vec![
            "BTCUSDT".to_string(),
            "ETHUSDT".to_string(),
            "XRPUSDT".to_string(),
        ];
        let specs = fanout_specs(&ledger, &watchlist, 0);
        assert_eq!(sensed_coin(&specs), "BTCUSDT");

        let specs = fanout_specs(&ledger, &watchlist, 1);
        assert_eq!(sensed_coin(&specs), "ETHUSDT");

        let specs = fanout_specs(&ledger, &watchlist, 2);
        assert_eq!(sensed_coin(&specs), "XRPUSDT");

        // Wraps around rather than pinning to the first symbol.
        let specs = fanout_specs(&ledger, &watchlist, 3);
        assert_eq!(sensed_coin(&specs), "BTCUSDT");
    }

    #[test]
    fn fanout_includes_a_held_coin_not_in_the_watchlist() {
        let mut ledger = Ledger::default();
        ledger.positions.insert(
            "SOLUSDT".into(),
            crate::ledger::Position {
                symbol: "SOLUSDT".into(),
                side: crate::agent::types::Side::Long,
                qty: Decimal::ONE,
                entry: Decimal::from(100),
                leverage: 1.0,
                stop_px: None,
                take_profit_px: None,
            },
        );
        let watchlist = vec!["BTCUSDT".to_string(), "ETHUSDT".to_string()];
        // The held coin is appended to the rotation, so it is sensed in turn.
        let specs = fanout_specs(&ledger, &watchlist, 2);
        assert_eq!(sensed_coin(&specs), "SOLUSDT");
    }

    /// The Queen is told to scan the whole universe and may open any coin.
    /// The coin it actually names must be sensed, or its trade can never be
    /// sized on evidence.
    #[test]
    fn cycle_cost_is_the_delta_between_readings() {
        let spend = SpendTracker::new(Decimal::from(10), Decimal::ONE, Decimal::ONE);
        let tokens_before = spend.tokens();
        let spent_before = spend.spent();
        spend.charge(1_000_000, 0);

        assert_eq!(
            cycle_cost(Some(&spend), tokens_before, spent_before),
            (1_000_000, Decimal::ONE)
        );
        assert_eq!(cycle_cost(None, 0, Decimal::ZERO), (0, Decimal::ZERO));
        // A reading that goes backwards is not a negative cycle cost.
        assert_eq!(
            cycle_cost(Some(&spend), 2_000_000, Decimal::from(100)),
            (0, Decimal::ZERO)
        );
    }

    #[test]
    fn decision_specs_stops_after_the_configured_coin_cap() {
        let decision = QueenDecision {
            actions: (0..5)
                .map(|i| QueenIntent {
                    action: Action::Open,
                    coin: Some(format!("C{i}USDT")),
                    side: Some(Side::Long),
                    size_usd: Some(Decimal::from(100)),
                    leverage: Some(1.0),
                    stop_px: None,
                    take_profit_px: None,
                    edge_class: EdgeClass::Trend,
                    thesis: "t".into(),
                    invalidation: String::new(),
                    confidence: 0.6,
                    evidence: Vec::new(),
                })
                .collect(),
            rationale: "five names".into(),
        };

        let specs = decision_specs(&decision, &std::collections::HashSet::new(), 2);

        assert_eq!(specs.len(), 6, "two coins x three channels");
        assert!(
            specs
                .iter()
                .all(|s| s.coin == "C0USDT" || s.coin == "C1USDT")
        );
    }

    #[test]
    fn decision_specs_can_be_disabled() {
        let decision = QueenDecision {
            actions: vec![QueenIntent {
                action: Action::Open,
                coin: Some("DOGEUSDT".into()),
                side: Some(Side::Long),
                size_usd: Some(Decimal::from(100)),
                leverage: Some(1.0),
                stop_px: None,
                take_profit_px: None,
                edge_class: EdgeClass::Trend,
                thesis: "t".into(),
                invalidation: String::new(),
                confidence: 0.6,
                evidence: Vec::new(),
            }],
            rationale: "open".into(),
        };

        assert!(decision_specs(&decision, &std::collections::HashSet::new(), 0).is_empty());
    }

    #[test]
    fn decision_specs_sense_the_coin_the_queen_names() {
        let decision = QueenDecision {
            actions: vec![crate::agent::types::QueenIntent {
                action: crate::agent::types::Action::Open,
                coin: Some("DOGEUSDT".into()),
                side: Some(crate::agent::types::Side::Long),
                size_usd: Some(Decimal::from(100)),
                leverage: Some(1.0),
                stop_px: None,
                take_profit_px: None,
                edge_class: EdgeClass::Trend,
                thesis: "t".into(),
                invalidation: String::new(),
                confidence: 0.6,
                evidence: Vec::new(),
            }],
            rationale: "open".into(),
        };

        let covered = std::collections::HashSet::new();
        let specs = decision_specs(&decision, &covered, 4);

        assert!(
            specs.iter().any(|s| s.coin == "DOGEUSDT"),
            "the coin the Queen wants to trade must be sensed"
        );
    }

    /// A coin the first pass already sensed is not paid for twice.
    #[test]
    fn decision_specs_skip_an_already_covered_coin() {
        let decision = QueenDecision {
            actions: vec![crate::agent::types::QueenIntent {
                action: crate::agent::types::Action::Open,
                coin: Some("BTCUSDT".into()),
                side: Some(crate::agent::types::Side::Long),
                size_usd: Some(Decimal::from(100)),
                leverage: Some(1.0),
                stop_px: None,
                take_profit_px: None,
                edge_class: EdgeClass::Trend,
                thesis: "t".into(),
                invalidation: String::new(),
                confidence: 0.6,
                evidence: Vec::new(),
            }],
            rationale: "open".into(),
        };

        let covered = std::collections::HashSet::from(["BTCUSDT"]);
        let specs = decision_specs(&decision, &covered, 4);

        assert!(
            specs.is_empty(),
            "a coin already sensed must not be sensed again"
        );
    }
}
