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
use crate::agent::execute::ExecEnv;
use crate::agent::guard::Guard;
use crate::agent::levels;
use crate::agent::memory::{Memory, PlaybookReview, WalletCheckpoint};
use crate::agent::metrics;
use crate::agent::perception::{Judge, perceive, perceive_with};
use crate::agent::perception_state;
use crate::agent::playbook_review::{
    PlaybookAnalyzer, PlaybookDiff, ReviewRequest, ReviewVerdict, build_tape, combine_verdict,
    diff_playbooks, tape_table,
};
use crate::agent::spend::SpendTracker;
use crate::agent::tools::ToolCtx;
use crate::agent::triggers;
use crate::agent::types::{Action, QueenDecision, QueenIntent};
use crate::agent::validate::{VenueView, partition_actions, partition_invalid};
use crate::agent::workers::{WorkerMemo, WorkerService, WorkerSpec};
use crate::alerts;
use crate::archive::Archive;
use crate::events::EventBus;
use crate::exchange::types::{Executor, Fill, MarketApi, Side, VenueAccount};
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
#[allow(clippy::struct_excessive_bools)]
pub struct LoopConfig {
    pub agent_enabled: bool,
    pub max_positions: usize,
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
    /// A discretionary close below this many R is refused. `0` disables the
    /// floor.
    pub min_profit_r: f64,
    /// Hours after which the floor stops applying, so a stale thesis can
    /// leave. `0` disables the escape.
    pub stale_bars: u64,
    /// Rank the universe in Rust and sense the top N, instead of rotating one
    /// watchlist coin per cycle.
    pub scan_enabled: bool,
    pub scan_coins: usize,
    /// Kept for compatibility. Queen proposals always shadow; this flag does
    /// not permit activating one without the A/B window.
    pub playbook_auto_approve: bool,
    /// Review each Queen proposal before the owner decides. The review never
    /// activates anything and never runs inside the decision turn.
    pub playbook_review: bool,
    /// How many names the review tape measures.
    pub playbook_review_coins: usize,
    /// A review that outlives this deadline is `uncertain`, not a hanging
    /// cycle.
    pub playbook_review_deadline_ms: u64,
    pub workers_per_decision: usize,
    pub watchlist: Vec<String>,
    pub universe_max: usize,
    pub mode: String,
    /// Which venue the live path points at: `demo` or `mainnet`. Demo and
    /// mainnet share one mode, so the wallet baseline is keyed by this too.
    pub venue: String,
    pub start_cash: Decimal,
    /// Where an activated version's tracked copy is written. Production
    /// resolves `PLAYBOOK_EXPORT_DIR`, defaulting to `docs/playbook`; the
    /// default here keeps tests out of the tracked docs tree.
    pub playbook_export_dir: std::path::PathBuf,
    /// The paper fee rate in basis points. The shadow replay uses it so both
    /// books are compared net of the same fees the live path pays.
    pub sim_fee_bps: Decimal,
    /// The paper slippage per side, in basis points. The shadow replay uses
    /// it so both books are filled at the cost the paper path pays.
    pub sim_slip_bps: Decimal,
    pub perception_gate: f64,
    /// How many watchlist coins the perception state senses per cycle. The
    /// tape is what lets the gate name a structure; the bound is what keeps
    /// the venue calls to a fixed cost.
    pub perception_coins: usize,
    /// How many headline titles the perception state carries.
    pub perception_headlines: usize,
    /// How often a live engine reconciles its book with the venue.
    pub reconcile_secs: u64,
}

impl Default for LoopConfig {
    fn default() -> Self {
        Self {
            agent_enabled: true,
            max_positions: 10,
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
            min_profit_r: 0.0,
            stale_bars: 8,
            scan_enabled: false,
            scan_coins: 3,
            playbook_auto_approve: false,
            playbook_review: true,
            playbook_review_coins: 10,
            playbook_review_deadline_ms: crate::config::WORKER_DEADLINE_MS,
            workers_per_decision: 4,
            watchlist: vec!["BTCUSDT".into(), "ETHUSDT".into()],
            universe_max: 0,
            mode: "paper".into(),
            venue: "mainnet".into(),
            start_cash: Decimal::from(10_000),
            playbook_export_dir: std::path::PathBuf::from("data/playbook"),
            sim_fee_bps: Decimal::from(4),
            sim_slip_bps: Decimal::from(2),
            perception_gate: 0.7,
            perception_coins: 6,
            perception_headlines: 12,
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
    /// The read-only analyzer that reviews each proposal. `None` means no
    /// review is written at all (tests, or a runtime without a model).
    pub reviewer: Option<Arc<dyn PlaybookAnalyzer>>,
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
    pub(crate) reconcile_due: AtomicBool,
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
            reviewer: None,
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

    #[must_use]
    pub fn with_reviewer(mut self, reviewer: Arc<dyn PlaybookAnalyzer>) -> Self {
        self.reviewer = Some(reviewer);
        self
    }

    /// Journal a code-level refusal and publish it live.
    ///
    /// A code veto is a refusal the CODE made — the evidence gate, the venue
    /// rules, the executor. It is not the Queen's own decision, so it does
    /// not belong in the `hold` kind with her rationales, and it is what the
    /// dashboard's "Code vetoes" card reads.
    pub(crate) fn record_code_veto(&self, coin: &str, reason: &str, decision_id: Option<i64>) {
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

    /// The gate numbers the active playbook carries, with the compiled
    /// defaults when it carries none. This is the one read used by both the
    /// pre-decision sensing and the execution gate, so the Queen and the
    /// code always judge the same numbers.
    pub(crate) fn active_gate(&self) -> levels::GateParams {
        match self.memory.current_playbook() {
            Ok(book) => match levels::parse_gate_params(&book.body) {
                Ok(Some(params)) => params,
                Ok(None) => {
                    if book.version > 0 {
                        tracing::warn!(
                            version = book.version,
                            "active playbook has no parameter block; the gate uses defaults"
                        );
                    }
                    levels::GateParams::default()
                }
                Err(reasons) => {
                    tracing::warn!(
                        version = book.version,
                        ?reasons,
                        "playbook parameter block is invalid; the gate uses defaults"
                    );
                    levels::GateParams::default()
                }
            },
            Err(_) => levels::GateParams::default(),
        }
    }

    /// Code-computed structure memos for `coins`.
    ///
    /// The v9 long entry is a 15m reading the workers do not produce: a
    /// rising low sequence, a reclaim above the 15m EMA20, and expanding
    /// volume. Computing it here, deterministically and from completed bars,
    /// is what lets the quorum see the setup the playbook describes.
    ///
    /// A coin whose 1h structure is still making lower lows gets the veto
    /// memo instead of the reclaim, because the playbook refuses a new long
    /// against that structure even when the 15m tape looks good.
    pub(crate) async fn structure_memos(
        &self,
        coins: &[String],
        gate: &levels::GateParams,
    ) -> Vec<WorkerMemo> {
        let Some(market) = self.market.as_deref() else {
            return Vec::new();
        };
        let now = chrono::Utc::now().timestamp_millis();
        let mut out = Vec::new();
        for coin in coins {
            let hourly = match market.candles(coin, "1h", 50).await {
                Ok(candles) => candles,
                Err(err) => {
                    // No 1h reading means the code cannot prove this coin is
                    // not still making lower lows. A missing veto is not the
                    // absence of the condition, so the long is refused.
                    tracing::warn!(
                        coin = %coin,
                        %err,
                        "structure: 1h fetch failed; refusing new longs"
                    );
                    out.push(WorkerMemo {
                        name: "structure-1h".into(),
                        findings: format!("1h structure unreadable: {err}"),
                        numbers: HashMap::from([
                            ("lower_lows".to_string(), 1.0),
                            ("unknown".to_string(), 1.0),
                        ]),
                        confidence: 1.0,
                        coin: coin.clone(),
                        ..Default::default()
                    });
                    continue;
                }
            };
            let hourly = crate::market::candles::completed_bars(&hourly, now);
            let lower = crate::agent::playbook_review::lower_lows(hourly);
            if lower >= levels::MIN_LOWER_LOWS_1H {
                out.push(WorkerMemo {
                    name: "structure-1h".into(),
                    findings: format!("1h lower lows: {lower}"),
                    numbers: HashMap::from([("lower_lows".to_string(), 1.0)]),
                    confidence: 1.0,
                    coin: coin.clone(),
                    ..Default::default()
                });
                continue;
            }
            let quarter = market.candles(coin, "15m", 50).await.unwrap_or_default();
            if levels::reclaim_confirmed(&quarter, now, gate) {
                let completed = crate::market::candles::completed_bars_with(
                    &quarter,
                    now,
                    crate::market::candles::FIFTEEN_MIN_MS,
                );
                let hl = crate::agent::playbook_review::higher_lows(completed);
                let vr =
                    crate::agent::playbook_review::volume_ratio_with(completed, gate.volume_bars);
                out.push(WorkerMemo {
                    name: "structure-15m".into(),
                    findings: format!("15m reclaim: higher_lows={hl}, volume_ratio={vr:.2}"),
                    numbers: HashMap::from([("reclaim".to_string(), 1.0)]),
                    confidence: 1.0,
                    coin: coin.clone(),
                    ..Default::default()
                });
            }
        }
        out
    }

    /// Push the engine's protection for one symbol to the venue.
    ///
    /// The ledger is the intent; the venue is where it has to be true. Every
    /// call replaces the symbol's resting protective orders, so an add, a
    /// trim, a close and a stop update all converge on the same call.
    pub(crate) async fn sync_venue_protection(&self, symbol: &str) {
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
                // The cash moved and no trade row explains it. Book the
                // difference as an explicit adjustment so the table still adds
                // up to the wallet; the journal below names the symbols.
                if let Err(err) = self.memory.record_adjustment(delta) {
                    tracing::warn!("unbooked pnl not recorded: {err}");
                }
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
                let text = format!(
                    "protection_gap: {} held with no resting stop",
                    gaps.join(", ")
                );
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

        // The wallet is the truth and the trade table is the record. Check them
        // against the last checkpoint before declaring the book reconciled.
        self.audit_wallet_parity(account.wallet);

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

    /// Reconcile the venue's wallet with the booked trade table.
    ///
    /// The wallet is the truth; the rows are the record. A checkpoint keyed by
    /// venue carries both across restarts, so a move that happened while the
    /// process was down is still visible. When the wallet has moved further
    /// than the rows explain, the difference is booked as one `adjustment` row
    /// — an accounting fact, never an edge the Queen is credited with.
    fn audit_wallet_parity(&self, wallet: Decimal) {
        if self.cfg.mode != "live" {
            return;
        }
        let venue = self.cfg.venue.as_str();
        // Every read below is load-bearing: a failed `meta` read collapsed to
        // `None` or zero would rewrite the baseline or book the whole booked
        // total as a phantom loss. A DB error skips this check and retries on
        // the next reconcile; it never guesses.
        let booked = match self.memory.booked_total() {
            Ok(booked) => booked,
            Err(err) => {
                tracing::warn!("wallet parity skipped: booked total unreadable: {err}");
                return;
            }
        };
        // A venue change is not a PnL event. Demo and mainnet share one mode,
        // so the rows booked on the other venue are not this wallet's result;
        // the first cycle on a new venue starts a fresh baseline.
        let active = match self.memory.active_venue() {
            Ok(active) => active,
            Err(err) => {
                tracing::warn!("wallet parity skipped: active venue unreadable: {err}");
                return;
            }
        };
        if active.as_deref() != Some(venue) {
            let _ = self.memory.set_wallet_checkpoint(
                venue,
                WalletCheckpoint {
                    wallet,
                    booked,
                    ts: chrono::Utc::now().timestamp_millis(),
                },
            );
            let _ = self.memory.set_active_venue(venue);
            tracing::info!(venue, %wallet, "wallet parity baseline written for venue");
            return;
        }
        let previous = match self.memory.wallet_checkpoint(venue) {
            Ok(checkpoint) => checkpoint,
            Err(err) => {
                tracing::warn!("wallet parity skipped: checkpoint unreadable: {err}");
                return;
            }
        };
        let Some(previous) = previous else {
            // The first check after a deploy has no history to explain. It
            // becomes the baseline; inventing a starting loss would be worse
            // than starting the record here.
            let _ = self.memory.set_wallet_checkpoint(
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
        // A few cents is fee and funding dust, not a missed close. Folding it
        // into the next baseline keeps the tape readable; the alternative is an
        // adjustment row after every cycle.
        let tolerance = Decimal::new(5, 2);
        if residual.abs() < tolerance {
            let _ = self.memory.set_wallet_checkpoint(
                venue,
                WalletCheckpoint {
                    wallet,
                    booked,
                    ts: chrono::Utc::now().timestamp_millis(),
                },
            );
            return;
        }

        if let Err(err) = self.memory.record_adjustment(residual) {
            tracing::warn!("wallet adjustment not recorded: {err}");
            return;
        }
        // Store the post-adjustment book: the next check must not book the
        // same residual a second time. The adjustment row is already the
        // anchor, so a failed checkpoint write self-heals next cycle; say so
        // instead of reporting a baseline that was not written.
        if let Err(err) = self.memory.set_wallet_checkpoint(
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
            .memory
            .append_journal("unbooked_pnl", None, &text, "", None);
        self.bus.publish(
            "unbooked_pnl",
            serde_json::json!({
                "venue": venue,
                "wallet_delta": wallet_delta.to_string(),
                "booked_delta": booked_delta.to_string(),
                "adjustment": residual.to_string(),
            }),
        );
        // Fee and funding dust is a row, not an emergency. Only a move that
        // matters on this balance is worth waking the operator for.
        let loud = (wallet.abs() / Decimal::from(200)).max(Decimal::ONE);
        if residual.abs() >= loud {
            alerts::send(format!("autobees: {text}"));
        }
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
                    self.ledger.write().await.apply_fill(&fill);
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
            let pnl = self.apply_exit(&fill, "guard").await;
            tracing::debug!(symbol = %fill.symbol, pnl = %pnl, "guard close booked");
            closed += 1;
        }
        closed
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
    pub(crate) async fn recover_close(&self, intent: &QueenIntent, since_ms: i64) -> bool {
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
        let pnl = self.apply_exit(&fill, "recovered").await;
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
            self.apply_exit(&fill, "reconcile").await;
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

        // The gate reads a structured snapshot, never a formatted map: the
        // encoding has to be the same on every process and for every insert
        // order, or the reading is a function of the map's iteration order.
        let (state, perception) = match &self.judge {
            Some(judge) => {
                let state = self.perceive_state(&marks).await;
                let reading =
                    perceive(judge.as_ref(), &state.to_json(), self.cfg.perception_gate).await;
                (Some(state), reading)
            }
            None => (None, None),
        };

        // A veto is a reading the engine can state, so it has to survive being
        // asked again in the other encoding. A failed confirm is not agreement.
        let veto = match (&self.judge, &state, &perception) {
            (Some(judge), Some(state), Some(first)) if first.vetoes(self.cfg.perception_gate) => {
                // Both encodings are perturbed: the state's ordered lists are
                // reversed, and the two options are offered in the other
                // order. The label order is the part that always differs, and
                // it is the one Laya's docs say pulls the answer.
                perceive_with(
                    judge.as_ref(),
                    &state.permuted().to_json(),
                    self.cfg.perception_gate,
                    [
                        crate::agent::perception::PERCEPTION_LABELS[1],
                        crate::agent::perception::PERCEPTION_LABELS[0],
                    ],
                )
                .await
                .is_some_and(|second| second.vetoes(self.cfg.perception_gate))
            }
            _ => false,
        };

        if let (Some(perception), Some(state)) = (&perception, &state) {
            let _ = self.memory.append_journal(
                "perception",
                None,
                &format!(
                    "label={} answer_confidence={:.2} opportunity={:.2} confidence={:.2} flags={:?}",
                    perception.label,
                    perception.answer_confidence,
                    perception.opportunity,
                    perception.confidence,
                    perception.flags
                ),
                "",
                None,
            );
            if let Some(archive) = &self.archive {
                archive.append_market("perception", &perception_record(state, perception, veto));
            }
        }

        // Opportunity-gated fast path: a CONFIRMED "no edge" reading skips the
        // deep loop. Open positions always reach it so risk review is never
        // gated out, and a scheduled review always reaches it too.
        //
        // The gate only fires when there IS a confirmable reading. Without a
        // judge, when the judge failed, or when the second encoding disagreed,
        // the tick reaches the deep loop.
        let open_positions = !self.ledger.read().await.positions.is_empty();
        if veto && !open_positions && !scheduled_review {
            let reason = "perception gate: no edge";
            tracing::debug!(
                label = perception.as_ref().map(|p| p.label.as_str()),
                opportunity = perception.as_ref().map(|p| p.opportunity),
                answer_confidence = perception.as_ref().map(|p| p.answer_confidence),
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

        let spawned = AtomicUsize::new(0);
        tracing::debug!(
            label = perception.as_ref().map(|p| p.label.as_str()),
            opportunity = perception.as_ref().map(|p| p.opportunity),
            answer_confidence = perception.as_ref().map(|p| p.answer_confidence),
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
            let shortlist = if self.cfg.scan_enabled {
                match &self.market {
                    Some(market) => {
                        // The scan is over a universe, not over the rotation:
                        // the watchlist and the book always qualify, and
                        // `AGENT_UNIVERSE_MAX` widens it to the most-traded
                        // names so a shortlist can be larger than the
                        // watchlist. Zero keeps the universe closed.
                        let held: Vec<String> = ledger_snapshot
                            .positions
                            .values()
                            .map(|p| p.symbol.clone())
                            .collect();
                        let ranked: Vec<(String, Decimal)> = if self.cfg.universe_max > 0 {
                            match market.quote_volumes().await {
                                Ok(volumes) => volumes
                                    .into_iter()
                                    .filter(|(symbol, _)| symbol.ends_with("USDT"))
                                    .collect(),
                                Err(err) => {
                                    tracing::warn!(%err, "scan: quote volumes failed");
                                    Vec::new()
                                }
                            }
                        } else {
                            Vec::new()
                        };
                        let universe = crate::agent::scan::universe(
                            &self.cfg.watchlist,
                            &held,
                            &ranked,
                            self.cfg.universe_max,
                        );
                        let rows = crate::agent::scan::scan(market.as_ref(), &universe).await;
                        Some(crate::agent::scan::shortlist(&rows, self.cfg.scan_coins))
                    }
                    None => None,
                }
            } else {
                None
            };
            let specs = fanout_specs(
                &ledger_snapshot,
                &self.cfg.watchlist,
                round as usize,
                shortlist.as_deref(),
            );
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

        // The gate numbers ride the active playbook. Read them once here so
        // the pre-decision sensing and the execution gate agree, and so an
        // approved version takes effect on the next decision.
        let gate = self.active_gate();
        // The v9 long entry is a 15m reading. Sense it before the Queen thinks
        // so a valid setup can earn the second channel the playbook says it
        // earns, and so a 1h lower-low run is visible as the veto it is.
        if self.market.is_some() {
            let mut coins = self.cfg.watchlist.clone();
            for pos in ledger_snapshot.positions.values() {
                if !coins.contains(&pos.symbol) {
                    coins.push(pos.symbol.clone());
                }
            }
            memos.extend(self.structure_memos(&coins, &gate).await);
        }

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
            // Synthetic structure memos are code readings, not a worker pass.
            // They must not stop the post-decision fan-out from sensing a
            // named coin, which is what supplies its flow evidence.
            let covered: std::collections::HashSet<&str> = memos
                .iter()
                .filter(|m| m.name != "structure-15m" && m.name != "structure-1h")
                .map(|m| m.coin.as_str())
                .collect();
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
            // The turn may still have written a playbook proposal; this return
            // is the only exit that skips `execute_actions`, so the review has
            // to happen here too.
            self.review_pending_playbook().await;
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
            // `maybe_evolve` runs before this branch, so a cadence proposal is
            // reviewed now rather than waiting a whole review interval for the
            // next cycle. There is no order to delay: the decision is a hold.
            self.review_pending_playbook().await;
            self.refresh_snapshot().await;
            self.snapshot.write().await.last_thought = Some(decision.rationale.clone());
            self.archive_equity().await;
            self.archive_metrics().await;
            return decision;
        }

        // The execution phase is a scope of its own: the guard must be free
        // again before the snapshot/news refresh below, which can await.
        self.execute_actions(
            &decision,
            ExecEnv {
                venue,
                margin,
                margin_at_start,
                memos: &memos,
                round,
                decision_id,
                gate,
            },
        )
        .await;

        // After the money path, never between the decision and its orders: a
        // slow analyzer must not delay placement or the exit guard.
        self.review_pending_playbook().await;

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

    /// Review the newest unreviewed proposal, if any, and store the result.
    ///
    /// Called after the money path has run. A failure here is a card that says
    /// `uncertain`; it is never an approval and never a blocked order. Returns
    /// the reviewed version.
    pub async fn review_pending_playbook(&self) -> Option<i64> {
        if !self.cfg.playbook_review {
            return None;
        }
        let Some(reviewer) = self.reviewer.clone() else {
            // No analyzer wired: write nothing, rather than an empty verdict
            // that would look like a completed review.
            return None;
        };
        let Ok(Some(candidate)) = self.memory.unreviewed_playbook() else {
            return None;
        };
        let version = candidate.version;
        let active = self.memory.current_playbook().unwrap_or_default();
        let diff = diff_playbooks(&active.body, &candidate.body);
        let now = chrono::Utc::now().timestamp();

        // A capped-out day may not spend a model call. The deterministic
        // checks still run: a removed guard is a refusal whether or not the
        // analyzer had budget to agree.
        if self
            .spend
            .as_ref()
            .is_some_and(|spend| spend.remaining() <= Decimal::ZERO)
        {
            let (verdict, reason) = combine_verdict(&diff, Some(ReviewVerdict::Uncertain));
            let summary = if reason.is_empty() {
                "analysis skipped: daily spend cap".to_string()
            } else {
                reason
            };
            self.store_playbook_review(
                version,
                PlaybookReview {
                    version,
                    ts: now,
                    model: "none".into(),
                    verdict: verdict.as_str().into(),
                    summary,
                    diff: stored_diff(&diff),
                    findings: "[]".into(),
                    tape_ts: 0,
                    status: "pending".into(),
                },
            )
            .await;
            return Some(version);
        }

        let mut coins = Vec::new();
        if let Some(market) = self.market.as_deref() {
            let instruments = market.instruments().await.unwrap_or_default();
            let volumes = market.quote_volumes().await.unwrap_or_default();
            coins = crate::agent::runtime::top_by_volume(
                &instruments,
                &volumes,
                self.cfg.playbook_review_coins,
            );
        }
        if coins.is_empty() {
            coins.clone_from(&self.cfg.watchlist);
        }
        if coins.is_empty() {
            coins = self.marks.read().await.keys().cloned().collect();
            coins.sort();
        }

        let tape_rows = match self.market.as_deref() {
            Some(market) => build_tape(market, &coins).await,
            None => Vec::new(),
        };
        let tape_ts = if self.market.is_some() { now } else { 0 };
        let request = ReviewRequest {
            version,
            candidate: candidate.body.clone(),
            active: active.body.clone(),
            diff: diff.clone(),
            tape: tape_table(&tape_rows),
        };

        let deadline_ms = if self.cfg.playbook_review_deadline_ms == 0 {
            crate::config::WORKER_DEADLINE_MS
        } else {
            self.cfg.playbook_review_deadline_ms
        };
        let deadline = Duration::from_millis(deadline_ms);
        let analysis = tokio::time::timeout(deadline, reviewer.analyze(&request)).await;
        let timed_out = analysis.is_err();
        let analyzed = analysis.ok().flatten();

        let model_verdict = analyzed
            .as_ref()
            .and_then(|review| ReviewVerdict::parse(&review.verdict));
        let (verdict, reason) = combine_verdict(&diff, model_verdict);
        let reason = if timed_out && reason == "no verdict from the analyzer" {
            "analysis timed out".to_string()
        } else {
            reason
        };
        let summary = if !reason.is_empty() {
            reason
        } else if let Some(review) = &analyzed {
            review.summary.clone()
        } else {
            "no verdict from the analyzer".to_string()
        };
        let findings = analyzed.as_ref().map_or_else(
            || "[]".into(),
            |review| serde_json::to_string(&review.findings).unwrap_or_else(|_| "[]".into()),
        );

        tracing::debug!(
            version,
            verdict = verdict.as_str(),
            timed_out,
            tape_rows = tape_rows.len(),
            "playbook review"
        );

        self.store_playbook_review(
            version,
            PlaybookReview {
                version,
                ts: now,
                model: analyzed
                    .as_ref()
                    .map_or_else(|| "none".into(), |review| review.model.clone()),
                verdict: verdict.as_str().into(),
                summary: crate::redact::redact(&summary),
                diff: stored_diff(&diff),
                findings: crate::redact::redact(&findings),
                tape_ts,
                status: "pending".into(),
            },
        )
        .await;
        Some(version)
    }

    async fn store_playbook_review(&self, version: i64, review: PlaybookReview) {
        if let Err(err) = self.memory.save_playbook_review(&review) {
            tracing::warn!(version, error = %err, "playbook review could not be stored");
            return;
        }
        if let Err(err) = self.memory.supersede_playbook_reviews(version) {
            tracing::warn!(version, error = %err, "stale playbook reviews could not be superseded");
        }
        if let Ok(Some(pending)) = self.memory.pending_playbook_review() {
            let view = crate::snapshot::PlaybookReviewView::from(&pending);
            self.bus.publish(
                "playbook_review",
                serde_json::to_value(view).unwrap_or_default(),
            );
        }
        self.refresh_snapshot().await;
    }

    /// Propose → forward A/B shadow → promote → activate. Inline execution is
    /// deliberate: a restart abandons the window, which is safer than promoting
    /// on half a sample.
    /// The inputs `evolution_due` is judged on: live closed trades for the
    /// cadence, the pooled record for degradation. One helper so the proposal
    /// and the `status: "due"` announcement cannot disagree.
    /// Record one decision into the open shadow window.
    ///
    /// The window learns the venue's step for a coin it has not seen yet, so
    /// a replayed fill for a coin the Queen named inside the window rounds
    /// the way a paper fill rounds.
    async fn record_shadow_decision(
        &self,
        live: &QueenDecision,
        candidate: &QueenDecision,
        marks: &HashMap<String, Decimal>,
    ) {
        let mut guard = self.shadow.lock().await;
        let Some(window) = guard.as_mut() else {
            return;
        };
        if let Some(venue) = &self.venue {
            let mut coins: Vec<String> = Vec::new();
            for decision in [live, candidate] {
                for action in &decision.actions {
                    if let Some(coin) = &action.coin {
                        coins.push(coin.clone());
                    }
                }
            }
            window.learn_lots(venue.as_ref(), &coins);
        }
        window.record(live, candidate, marks);
        if let Err(err) = self.memory.save_shadow(Some(&*window)) {
            tracing::warn!(error = %err, "shadow window not saved");
        }
    }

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
        // A window recorded under rules the replay no longer uses is not a
        // measurement: half of it was booked one way and half another. Drop
        // it and say so, rather than evaluating a mixed book.
        let stale = self
            .shadow
            .lock()
            .await
            .as_ref()
            .is_some_and(|window| !window.is_current_fidelity());
        if stale {
            tracing::debug!("shadow window restarted: the replay rules changed");
            let _ = self.memory.append_journal(
                "playbook_change",
                None,
                "shadow restart: the replay rules changed",
                "auto",
                None,
            );
            *self.shadow.lock().await = None;
            if let Err(err) = self.memory.save_shadow(None) {
                tracing::warn!(error = %err, "stale shadow window not cleared");
            }
        }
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
            // Both books start from the book the engine holds, and the
            // window carries the paper path's costs and the venue's steps so
            // a replayed fill matches a paper fill.
            let start = self.ledger.read().await.clone();
            let mut lot_sizes = HashMap::new();
            if let Some(venue) = &self.venue {
                let mut coins = self.cfg.watchlist.clone();
                for symbol in start.positions.keys() {
                    if !coins.contains(symbol) {
                        coins.push(symbol.clone());
                    }
                }
                for coin in coins {
                    let lot = venue.lot_size(&coin);
                    if lot > Decimal::ZERO {
                        lot_sizes.insert(coin, lot);
                    }
                }
            }
            // A position the engine already holds was opened under a
            // declared edge; its stop in the replay must realise against that
            // story, not against `other`.
            let mut start_edges = HashMap::new();
            for symbol in start.positions.keys() {
                let thesis = self.memory.open_thesis_by_coin(symbol).ok().flatten();
                let (edge, _) = crate::agent::book::thesis_edge(thesis.as_ref());
                start_edges.insert(symbol.clone(), edge);
            }
            let window = evolution::ShadowWindow::new(version, body, self.cfg.shadow_trades)
                .with_start_edges(start_edges)
                .with_fee_bps(self.cfg.sim_fee_bps)
                .with_slip_bps(self.cfg.sim_slip_bps)
                .with_lot_sizes(lot_sizes)
                .with_floor(self.cfg.min_profit_r, self.cfg.stale_bars)
                .seeded_with(&start, chrono::Utc::now().timestamp());
            tracing::debug!(
                version,
                shadow_trades = self.cfg.shadow_trades,
                "playbook shadow window started"
            );
            if let Err(err) = self.memory.save_shadow(Some(&window)) {
                tracing::warn!(version, error = %err, "shadow window not saved");
            }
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

        // A window restored at its limit was recorded and never judged: the
        // process stopped between saving it and evaluating it. Skipping it
        // would freeze the cadence forever, so only the recording half is
        // skipped — the verdict still happens below.
        let recorded_full = {
            let window = self.shadow.lock().await;
            window
                .as_ref()
                .is_some_and(evolution::ShadowWindow::is_full)
        };
        if !recorded_full {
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
            self.record_shadow_decision(live, &candidate, marks).await;
            let full = {
                let window = self.shadow.lock().await;
                window
                    .as_ref()
                    .is_some_and(evolution::ShadowWindow::is_full)
            };
            if !full {
                return;
            }
        }

        let mut guard = self.shadow.lock().await;
        let Some(window) = guard.as_mut() else {
            return;
        };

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
        let mut should_promote = candidate_result.trades > 0
            && evolution::promote(
                u32::try_from(version).unwrap_or(0),
                u32::try_from(current).unwrap_or(0),
                &evolution::build_promo_metrics(&live_result, &candidate_result),
            ) == evolution::PromoteDecision::Promote;

        // The shadow path is still a path to activation, so it honours the
        // owner's decision. A rejected proposal is never promoted, and a
        // version that is no longer newer than the active one cannot be
        // compared against itself: the owner may have approved it mid-window,
        // which makes the A/B two copies of the same body.
        let rejected = self
            .memory
            .playbook_review(version)
            .ok()
            .flatten()
            .is_some_and(|review| review.status == "rejected");
        if should_promote && (rejected || version <= current) {
            tracing::debug!(
                version,
                current,
                rejected,
                "shadow promotion refused: the owner already decided"
            );
            let _ = self.memory.append_journal(
                "playbook_change",
                None,
                &format!(
                    "shadow skip v{version}: {}",
                    if rejected {
                        "the owner rejected it"
                    } else {
                        "it is no longer newer than the active playbook"
                    }
                ),
                "auto",
                None,
            );
            should_promote = false;
        }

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
        if let Err(err) = self.memory.save_shadow(None) {
            tracing::warn!(error = %err, "shadow window not cleared");
        }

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

    /// The structured snapshot the perception judge reads.
    ///
    /// Built from the book, the marks, a bounded structure read per watched
    /// coin, and the latest headlines. The tape is what gives the gate
    /// something to judge; a snapshot of price levels alone cannot name an
    /// edge, which is why the old one read as a coin flip.
    async fn perceive_state(
        &self,
        marks: &HashMap<String, Decimal>,
    ) -> perception_state::PerceptionState {
        let coins = self.cfg.watchlist.clone();
        let tape = match &self.market {
            Some(market) => {
                perception_state::tape_rows(market.as_ref(), &coins, self.cfg.perception_coins)
                    .await
            }
            None => Vec::new(),
        };
        let headlines = match &self.news {
            Some(news) => news.headlines().await,
            None => Vec::new(),
        };
        let (equity, free_margin, positions) = {
            let ledger = self.ledger.read().await;
            (
                ledger.equity(marks),
                ledger.free_margin(marks),
                ledger.positions.values().cloned().collect::<Vec<_>>(),
            )
        };
        perception_state::build_state(
            equity,
            free_margin,
            &positions,
            marks,
            tape,
            &headlines,
            self.cfg.perception_headlines,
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
        snap.gate = self.memory.gate_summary(86_400).unwrap_or_default();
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
        snap.pending_playbook = self
            .memory
            .pending_playbook_review()
            .ok()
            .flatten()
            .map(|pending| crate::snapshot::PlaybookReviewView::from(&pending));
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
                if let Some(mark) = ticker.mark {
                    self.marks.write().await.insert(symbol, mark);
                    self.note_marks_now();
                } else {
                    // The venue stop is still resting; the local guard simply
                    // refuses to judge an old price once the marks go stale.
                    tracing::warn!(
                        symbol = %symbol,
                        "no mark price; leaving the held mark unchanged"
                    );
                }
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
        // Catch up on any proposal left unreviewed by a restart (v8 on the
        // first boot after this feature ships). After the guard exists, so a
        // held position is protected while the analyzer thinks.
        self.review_pending_playbook().await;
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
                                    // A held coin's mark is written by the
                                    // guard's refresh, which reads the venue's
                                    // mark. A candle close here would race it
                                    // and move the guard onto the last price
                                    // while the venue stop triggers on the
                                    // mark, so the stamp that says "the marks
                                    // are fresh" follows the mark write too.
                                    if watch_mark_insert(is_position, self.guard.is_some()) {
                                        self.marks
                                            .write()
                                            .await
                                            .insert(symbol.clone(), last.close);
                                        self.market_updated_at.store(
                                            chrono::Utc::now().timestamp(),
                                            Ordering::Relaxed,
                                        );
                                    }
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

/// The archive record for one perception reading.
///
/// The state goes in as the exact string the judge read, so a threshold can be
/// fitted later from what was actually asked; `vetoed` is the confirmed
/// verdict, which can differ from the first reading's `flags`.
fn perception_record(
    state: &perception_state::PerceptionState,
    perception: &crate::agent::perception::Perception,
    veto: bool,
) -> serde_json::Value {
    serde_json::json!({
        "ts": chrono::Utc::now().to_rfc3339(),
        "state": state.to_json(),
        "label": perception.label,
        "answer_confidence": perception.answer_confidence,
        "opportunity": perception.opportunity,
        "confidence": perception.confidence,
        "flags": perception.flags,
        "vetoed": veto,
    })
}

/// The deterministic diff as stored JSON, scrubbed like every other model-
/// adjacent string that reaches SQLite.
fn stored_diff(diff: &PlaybookDiff) -> String {
    crate::redact::redact(&serde_json::to_string(diff).unwrap_or_else(|_| "{}".to_string()))
}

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
fn fanout_specs(
    ledger: &Ledger,
    watchlist: &[String],
    round: usize,
    shortlist: Option<&[String]>,
) -> Vec<WorkerSpec> {
    let mut rotation: Vec<String> = watchlist.to_vec();
    for pos in ledger.positions.values() {
        if !rotation.contains(&pos.symbol) {
            rotation.push(pos.symbol.clone());
        }
    }

    let coins: Vec<String> = match shortlist {
        Some(list) if !list.is_empty() => list.to_vec(),
        // No shortlist keeps the one-coin rotation exactly as before.
        _ => {
            if rotation.is_empty() {
                Vec::new()
            } else {
                vec![rotation[round % rotation.len()].clone()]
            }
        }
    };

    let mut specs = Vec::new();
    for coin in coins {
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
/// True when the watchlist sweep may write a coin's mark.
///
/// A held coin is the guard's to mark while the guard runs: it reads the
/// venue's mark, and a candle close here would overwrite it with the last
/// price. Everything else, and every coin when no guard runs, is written by
/// the sweep so the paper path and the ATR trigger have a price.
fn watch_mark_insert(is_position: bool, guard_running: bool) -> bool {
    !is_position || !guard_running
}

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
            Some(position) if materially_different(position.qty.abs(), venue.qty) => {
                notes.push(format!(
                    "{}: venue {} vs local {}",
                    venue.symbol,
                    venue.qty,
                    position.qty.abs()
                ))
            }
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
#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::book::thesis_edge;
    use crate::agent::memory::Thesis;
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
            entry_px: None,
            stop_px: None,
            size_usd: None,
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

    #[test]
    fn thesis_edge_prefers_the_entry_thesis() {
        let thesis = thesis_with("funding", 0.7);
        let (edge, said) = thesis_edge(Some(&thesis));
        assert_eq!(
            edge,
            EdgeClass::Funding,
            "the position was opened on funding"
        );
        assert_eq!(said, Some(0.7), "the entry confidence is the one to score");
    }

    #[test]
    fn thesis_edge_has_no_calibration_sample_without_a_thesis() {
        let (edge, said) = thesis_edge(None);
        assert_eq!(edge, EdgeClass::Other, "no thesis: the edge is unknown");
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
            _req: crate::exchange::types::OrderReq,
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
        let specs = fanout_specs(&ledger, &watchlist, 0, None);
        assert_eq!(sensed_coin(&specs), "BTCUSDT");

        let specs = fanout_specs(&ledger, &watchlist, 1, None);
        assert_eq!(sensed_coin(&specs), "ETHUSDT");

        let specs = fanout_specs(&ledger, &watchlist, 2, None);
        assert_eq!(sensed_coin(&specs), "XRPUSDT");

        // Wraps around rather than pinning to the first symbol.
        let specs = fanout_specs(&ledger, &watchlist, 3, None);
        assert_eq!(sensed_coin(&specs), "BTCUSDT");
    }

    #[test]
    fn fanout_rotates_when_the_shortlist_is_empty() {
        // Round 0 selects index 0.
        let specs = fanout_specs(
            &Ledger::default(),
            &["BTCUSDT".into(), "ETHUSDT".into()],
            0,
            None,
        );
        assert_eq!(sensed_coin(&specs), "BTCUSDT");
    }

    #[test]
    fn fanout_senses_every_shortlisted_coin() {
        let shortlist = vec!["XRPUSDT".to_string(), "DOGEUSDT".to_string()];
        let specs = fanout_specs(&Ledger::default(), &["BTCUSDT".into()], 0, Some(&shortlist));
        let coins: Vec<&str> = specs
            .iter()
            .map(|spec| spec.coin.as_str())
            .filter(|coin| !coin.is_empty())
            .collect();
        assert!(coins.contains(&"XRPUSDT"), "{coins:?}");
        assert!(coins.contains(&"DOGEUSDT"), "{coins:?}");
        // The watchlist rotation is not used when a shortlist exists.
        assert!(!coins.contains(&"BTCUSDT"), "{coins:?}");
        // The self-review spec is account-level and present in both branches.
        assert!(
            specs
                .iter()
                .any(|spec| spec.name == channels::Channel::SelfReview.name())
        );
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
        let specs = fanout_specs(&ledger, &watchlist, 2, None);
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
    fn a_held_coin_mark_is_not_overwritten_by_the_watchlist() {
        assert!(!watch_mark_insert(true, true));
        assert!(watch_mark_insert(true, false));
        assert!(watch_mark_insert(false, true));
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
