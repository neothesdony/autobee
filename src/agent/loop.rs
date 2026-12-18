use std::collections::{HashMap, HashSet};
use std::io::Write as _;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use rust_decimal::Decimal;
use rust_decimal::prelude::ToPrimitive;
use tokio::sync::RwLock;
use tokio_util::sync::CancellationToken;

use crate::agent::book::{Book, ExitOrigin};
use crate::agent::diagnose;
use crate::agent::evolution;
use crate::agent::execute::ExecEnv;
use crate::agent::guard::Guard;
use crate::agent::levels;
use crate::agent::memory::{Memory, PlaybookReview};
use crate::agent::metrics;
use crate::agent::perception::{Judge, perceive_coin, perceive_coin_with};
use crate::agent::perception_state;
use crate::agent::playbook_review::{
    AnalyzedReview, PlaybookAnalyzer, PlaybookDiff, ReviewRequest, build_tape, combine_verdict,
    diff_playbooks, tape_table,
};
use crate::agent::protection::{VenueProtection, VenueProtectionSync};
use crate::agent::readings::Reading;
use crate::agent::reconciler::{Reconciler, ReconcilerContext};
use crate::agent::spend::SpendTracker;
use crate::agent::tools::ToolCtx;
use crate::agent::tools::{
    TRIGGER_1M_AGE, TRIGGER_1M_ATR, TRIGGER_1M_PAIR, TRIGGER_5M_AGE, TRIGGER_5M_ATR,
    TRIGGER_5M_PAIR, TRIGGER_READING,
};
use crate::agent::triggers;
use crate::agent::types::ReviewedCoin;
use crate::agent::types::{Action, Coverage, FloorDecision, QueenDecision, QueenIntent};
use crate::agent::validate::{VenueView, partition_actions, partition_invalid};
use crate::alerts;
use crate::archive::Archive;
use crate::events::EventBus;
use crate::exchange::types::{Executor, Fill, MarketApi, Side};
use crate::ledger::Ledger;
use crate::market::rss_news::NewsApi;
use crate::market::trend_cal::TrendCalCache;
use crate::snapshot::Snapshot;

/// How many new watched-coin headlines in one feed refresh count as a burst.
///
/// A single routine headline is not a reason to run a decision; a handful
/// arriving together usually means an event the lead-title check cannot see.
const NEWS_BURST: usize = 3;

#[async_trait]
pub trait DecisionMaker: Send + Sync {
    async fn decide(&self, ctx: &ToolCtx<'_>) -> QueenDecision;

    /// Decide with the per-coin recommendation cards. The default ignores
    /// them so non-LLM makers stay inert.
    ///
    /// `cards` is advisory: a maker may hold against a card, and nothing in
    /// the execution path reads one.
    async fn decide_with(
        &self,
        ctx: &ToolCtx<'_>,
        _cards: &[crate::agent::recommend::RecommendationCard],
    ) -> QueenDecision {
        self.decide(ctx).await
    }

    /// Decide with `playbook` standing in for the active one. The default
    /// ignores the override so non-LLM makers stay inert.
    async fn decide_under(&self, ctx: &ToolCtx<'_>, _playbook: &str) -> QueenDecision {
        self.decide(ctx).await
    }

    /// Decide again with a correction appended to the system prompt. Used once
    /// when a flat-book hold leaves a card unread. `None` means the maker does
    /// not honour nudges, so the loop neither re-asks nor journals a retry
    /// that never happened.
    async fn decide_with_nudge(
        &self,
        _ctx: &ToolCtx<'_>,
        _cards: &[crate::agent::recommend::RecommendationCard],
        _nudge: &str,
    ) -> Option<QueenDecision> {
        None
    }

    /// What the last `decide*` call examined. The default reports nothing,
    /// which is honest for a maker that reads no tools. A maker that does
    /// read tools reports the coins it asked about, so the cycle row can show
    /// how much of the board the turn actually covered.
    fn last_coverage(&self) -> Coverage {
        Coverage::default()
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
    /// Refuse a new open when a same-direction position's 30d daily return
    /// correlation is at or above 0.7. Off in test defaults; `config.rs`
    /// enables it for production.
    pub correlation_cap: bool,
    /// Retired veto. The short-fade reading was measured (−0.27% at 24h) and
    /// now belongs on the recommendation card as advice, not a refusal; the
    /// flag is kept so the env var keeps parsing, and `fade.rs` keeps the
    /// reading available for a card reason.
    pub short_fade_veto: bool,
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
    /// Whether the Queen may close or trim. Off, the stop and the target own
    /// the exit; a hold may only move protection.
    pub queen_close: bool,
    /// Distance floor for a protection move, in ATR(5m) from the mark. `0`
    /// disables the ATR term.
    pub protect_min_atr: f64,
    /// Distance floor backstop, percent of the mark. `0` disables the term.
    pub protect_min_pct: f64,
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
    /// Use V2 perception gate (2-way direction question with order-check).
    /// Default false for backward compatibility.
    pub perception_v2: bool,
    /// Directory vegaml learner JSONL rows are written to at gate decision
    /// time. None disables writing. Default `data/vegaml-learner/`.
    pub vegaml_learner_dir: Option<std::path::PathBuf>,
    /// How often a live engine reconciles its book with the venue.
    pub reconcile_secs: u64,
}

impl Default for LoopConfig {
    fn default() -> Self {
        Self {
            agent_enabled: true,
            max_positions: 10,
            correlation_cap: false,
            short_fade_veto: false,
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
            evolve_trades: 50,
            shadow_trades: 25,
            supersede_brier: 0.35,
            evolve_min_trades: 10,
            supersede_min_samples: 5,
            min_profit_r: 0.0,
            stale_bars: 8,
            queen_close: true,
            protect_min_atr: 0.0,
            protect_min_pct: 0.0,
            playbook_auto_approve: false,
            playbook_review: true,
            playbook_review_coins: 10,
            playbook_review_deadline_ms: crate::config::PLAYBOOK_REVIEW_DEADLINE_MS,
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
            perception_v2: false,
            vegaml_learner_dir: None,
            reconcile_secs: 300,
        }
    }
}

impl LoopConfig {
    /// The one adapter from the operator-facing `Config` to the loop's own
    /// knobs. Two fields are derived, not copied: `review_secs` is the review
    /// interval in minutes times 60, and `venue` is "demo" iff a demo API
    /// base is configured. The watchlist arrives as a parameter because the
    /// runtime resolves it (auto-fill or `Config::watchlist()`) before the
    /// loop is built. `playbook_export_dir` and `vegaml_learner_dir` keep
    /// reading their env vars here exactly as the runtime did before the
    /// adapter existed — same construction-time semantics, one home.
    pub fn from_config(cfg: &crate::config::Config, watchlist: Vec<String>) -> Self {
        Self {
            agent_enabled: cfg.agent_enabled,
            max_positions: cfg.agent_max_positions,
            correlation_cap: cfg.agent_correlation_cap,
            short_fade_veto: cfg.agent_short_fade_veto,
            cost_ratio_max: cfg.agent_cost_ratio_max,
            taker_bps: cfg.agent_taker_bps,
            slip_bps: cfg.agent_slip_bps,
            funding_bps: cfg.agent_funding_bps,
            review_secs: cfg.agent_review_min * 60,
            tick_secs: cfg.agent_tick_secs,
            trigger_candle: cfg.agent_trigger_candle.clone(),
            move_atr: cfg.agent_move_atr,
            stop_proximity_atr: cfg.agent_stop_proximity_atr,
            protection_max_mark_age_secs: cfg.agent_protection_max_mark_age_secs,
            allow_protection_widen: cfg.agent_allow_protection_widen,
            evolve_trades: cfg.agent_evolve_trades,
            shadow_trades: cfg.agent_shadow_trades,
            supersede_brier: cfg.agent_supersede_brier,
            evolve_min_trades: cfg.agent_evolve_min_trades,
            supersede_min_samples: cfg.agent_supersede_min_samples,
            min_profit_r: cfg.agent_min_profit_r,
            stale_bars: cfg.agent_stale_bars,
            queen_close: cfg.agent_queen_close,
            protect_min_atr: cfg.agent_protect_min_atr,
            protect_min_pct: cfg.agent_protect_min_pct,
            playbook_auto_approve: cfg.agent_playbook_auto_approve,
            playbook_review: cfg.agent_playbook_review,
            playbook_review_coins: cfg.agent_playbook_review_coins,
            playbook_review_deadline_ms: cfg.agent_playbook_review_deadline_ms,
            watchlist,
            universe_max: cfg.agent_universe_max,
            mode: cfg.mode.clone(),
            venue: if cfg.binance_demo_api_base.is_some() {
                "demo".into()
            } else {
                "mainnet".into()
            },
            start_cash: cfg.start_cash,
            playbook_export_dir: std::env::var("PLAYBOOK_EXPORT_DIR").map_or_else(
                |_| std::path::PathBuf::from("docs/playbook"),
                std::path::PathBuf::from,
            ),
            sim_fee_bps: cfg.sim_fee_bps,
            sim_slip_bps: cfg.sim_slip_bps,
            perception_gate: cfg.agent_perception_gate,
            perception_coins: cfg.agent_perception_coins,
            perception_headlines: cfg.agent_perception_headlines,
            perception_v2: cfg.agent_perception_v2,
            vegaml_learner_dir: std::env::var("AGENT_VEGAML_LEARNER_DIR")
                .ok()
                .map(std::path::PathBuf::from),
            reconcile_secs: cfg.agent_reconcile_secs,
        }
    }
}

pub struct QueenLoop {
    pub memory: Arc<Memory>,
    pub ledger: Arc<RwLock<Ledger>>,
    pub marks: Arc<RwLock<HashMap<String, Decimal>>>,
    /// The deepened book. The cycle, the reconciler and the guard all cross
    /// this seam (ADR-0006); book rules never live in `QueenLoop` again.
    pub book: Arc<Book>,
    pub market: Option<Arc<dyn MarketApi>>,
    /// Per-symbol trend calibrations shared by every tool call.
    pub trend_cal: Option<Arc<TrendCalCache>>,
    pub venue: Option<Arc<dyn VenueView>>,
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
    /// True until a live run has taken its opening equity from the venue. Set
    /// by construction, cleared by the first verified reconcile.
    pub(crate) baseline_pending: AtomicBool,
    /// Whether the peak came out of the database at boot. A peak that only
    /// ever came from the configured floor is not a measurement of the
    /// account, so a deferred baseline may replace it.
    peak_from_store: bool,
    pub funding: Arc<RwLock<HashMap<String, Decimal>>>,
    pub spend: Option<Arc<SpendTracker>>,
    pub shadow: Arc<tokio::sync::Mutex<Option<evolution::ShadowWindow>>>,
    /// Serialises order execution with the background exit guard. The model
    /// turn is deliberately not under this lock.
    pub exec_lock: Arc<tokio::sync::Mutex<()>>,
    pub started_at: i64,
    pub last_review_at: AtomicI64,
    /// The last scheduled review, not the last cycle. Event-driven cycles must
    /// not move it, and the dashboard's next-review ETA reads it.
    pub last_scheduled_review_at: AtomicI64,
    pub market_updated_at: Arc<std::sync::atomic::AtomicI64>,
    /// Monotonic decision-cycle counter; drives the fan-out coin rotation.
    pub cycle_count: AtomicU64,
    /// What the last cycle examined: the board it was shown and the coins it
    /// read. Written by `cycle_with`, read by the runner for the cycle row,
    /// and never a trade gate.
    pub last_coverage: std::sync::Mutex<Coverage>,
    /// Owner pause. Stops new decisions; the exit guard keeps running.
    pub paused: Arc<AtomicBool>,
    /// Owner flatten request, consumed by the guard loop.
    pub flatten: Arc<tokio::sync::Notify>,
    /// Set when something the engine did not control may have moved the
    /// venue book: an order error, a close with nothing to close, or a stop
    /// the guard could not place. The next tick reconciles.
    pub(crate) reconcile_due: AtomicBool,
    /// The reconciler — brings the local book into agreement with the venue.
    pub reconciler: Arc<dyn Reconciler>,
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
        // A live run owes the account a baseline until the venue has been read.
        let baseline_pending = cfg.mode != "paper";
        let peak_equity = stored_peak.unwrap_or(cfg.start_cash).max(cfg.start_cash);
        // A shadow window for a candidate that is already the active
        // playbook is not a comparison; resume nothing. Activation abandons it.
        let active_version = memory
            .current_playbook()
            .map_or(0, |playbook| playbook.version);
        let _ = memory.abandon_shadow(active_version, "candidate became active");
        let shadow = memory.load_shadow();
        let snapshot = Snapshot {
            agent_enabled: cfg.agent_enabled,
            started_at: now,
            review_min: cfg.review_secs / 60,
            ..Snapshot::default()
        };
        let ledger = Arc::new(RwLock::new(Ledger::default()));
        let marks = Arc::new(RwLock::new(HashMap::new()));
        let bus = EventBus::default();
        // The protection seam: venue orders in live, nothing in paper. Book
        // holds it so exit booking can push protection without knowing which
        // adapter is answering.
        let protect: Arc<dyn VenueProtection> = Arc::new(VenueProtectionSync::new(
            exec.clone(),
            ledger.clone(),
            memory.clone(),
            bus.clone(),
        ));
        let book = Arc::new(Book::new(
            ledger.clone(),
            marks.clone(),
            memory.clone(),
            bus.clone(),
            protect,
            cfg.mode.clone(),
            cfg.start_cash,
        ));
        // A live engine knows nothing about its book until the venue tells it.
        // It must not be able to open risk on the way up, even if the operator
        // resumes before the first reconcile.
        // The reconciler is created via with_reconciler after with_venue is called.
        // For live mode without a venue yet, use a reconciler that returns false for venue_ok.
        let reconciler: Arc<dyn Reconciler> = if cfg.mode == "live" {
            Arc::new(crate::agent::reconciler::UnreconciledReconciler)
        } else {
            Arc::new(crate::agent::reconciler::NoOpReconciler)
        };
        Self {
            memory,
            ledger,
            marks,
            book,
            market: None,
            trend_cal: None,
            venue: None,
            guard: None,
            judge: None,
            news: None,
            archive: None,
            reviewer: None,
            exec,
            bus,
            snapshot: Arc::new(RwLock::new(snapshot)),
            cfg,
            maker,
            last_evolved: AtomicU64::new(last_evolved),
            last_due_notified: AtomicU64::new(0),
            peak_equity: std::sync::Mutex::new(peak_equity),
            peak_persisted: AtomicBool::new(peak_persisted),
            baseline_pending: AtomicBool::new(baseline_pending),
            peak_from_store: peak_persisted,
            funding: Arc::new(RwLock::new(HashMap::new())),
            spend: None,
            shadow: Arc::new(tokio::sync::Mutex::new(shadow)),
            exec_lock: Arc::new(tokio::sync::Mutex::new(())),
            started_at: now,
            last_review_at: AtomicI64::new(now),
            last_scheduled_review_at: AtomicI64::new(now),
            market_updated_at: Arc::new(std::sync::atomic::AtomicI64::new(0)),
            cycle_count: AtomicU64::new(0),
            last_coverage: std::sync::Mutex::new(Coverage::default()),
            paused: Arc::new(AtomicBool::new(false)),
            flatten: Arc::new(tokio::sync::Notify::new()),
            reconcile_due: AtomicBool::new(false),
            reconciler,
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
        self.venue = Some(venue.clone());
        // If in live mode and we don't have a real reconciler yet, create one
        if self.cfg.mode == "live" {
            // Check if current reconciler is NoOpReconciler by trying to downcast
            // For now, always create a new LiveReconciler when venue is set in live mode
            let reconciler = Arc::new(crate::agent::reconciler::LiveReconciler::new(
                ReconcilerContext {
                    ledger: self.ledger.clone(),
                    marks: self.marks.clone(),
                    memory: self.memory.clone(),
                    exec: self.exec.clone(),
                    exec_lock: self.exec_lock.clone(),
                    venue,
                    config: Arc::new(crate::agent::reconciler::ReconcileConfig {
                        reconcile_secs: self.cfg.reconcile_secs,
                        protection_max_mark_age_secs: self.cfg.protection_max_mark_age_secs,
                        allow_protection_widen: self.cfg.allow_protection_widen,
                        sim_fee_bps: self.cfg.sim_fee_bps,
                        sim_slip_bps: self.cfg.sim_slip_bps,
                        venue: self.cfg.venue.clone(),
                    }),
                    bus: self.bus.clone(),
                    archive: self.archive.clone(),
                    book: self.book.clone(),
                },
            ));
            self.reconciler = reconciler;
        }
        self
    }

    #[must_use]
    pub fn with_spend(mut self, spend: Arc<SpendTracker>) -> Self {
        self.spend = Some(spend);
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
        self.archive = Some(archive.clone());
        self.book.set_archive(Some(archive.clone()));
        // The reconciler may already have been built by with_venue (runtime
        // wires venue before archive); install the handle so builder order
        // cannot lose it.
        self.reconciler.set_archive(Some(archive));
        self
    }

    #[must_use]
    pub fn with_reviewer(mut self, reviewer: Arc<dyn PlaybookAnalyzer>) -> Self {
        self.reviewer = Some(reviewer);
        self
    }

    #[must_use]
    pub fn with_reconciler(mut self, reconciler: Arc<dyn Reconciler>) -> Self {
        self.reconciler = reconciler;
        self
    }

    /// Whether the venue book is currently considered OK (last reconcile succeeded).
    pub fn venue_ok(&self) -> bool {
        self.reconciler.venue_ok()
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

    /// The 1m/5m entry trigger for one coin, as a card reading.
    ///
    /// A side the venue cannot read contributes no keys, so the card renders
    /// `?` rather than a default pair. This is read before the 1h structure so
    /// a dead window or a lower-low run cannot leave a card without its
    /// trigger.
    async fn trigger_reading(&self, market: &dyn MarketApi, coin: &str, now: i64) -> Reading {
        const TRIGGER_BARS: usize = 120;
        let (one, five) = tokio::join!(
            market.candles(coin, "1m", TRIGGER_BARS),
            market.candles(coin, "5m", TRIGGER_BARS)
        );
        let mut numbers = HashMap::new();
        let mut unreadable = Vec::new();
        for (tf, pair, age, atr, candles) in [
            ("1m", TRIGGER_1M_PAIR, TRIGGER_1M_AGE, TRIGGER_1M_ATR, one),
            ("5m", TRIGGER_5M_PAIR, TRIGGER_5M_AGE, TRIGGER_5M_ATR, five),
        ] {
            match candles {
                Ok(candles) => match crate::agent::tools::trigger_from(&candles, tf, now) {
                    Some(trigger) => {
                        numbers.insert(pair.to_string(), if trigger.up { 1.0 } else { 0.0 });
                        if let Some(bars) = trigger.cross_age {
                            if let Ok(bars) = u32::try_from(bars) {
                                numbers.insert(age.to_string(), f64::from(bars));
                            }
                        }
                        if let Some(value) = trigger.atr_pct {
                            numbers.insert(atr.to_string(), value);
                        }
                    }
                    None => unreadable.push(format!("{tf}: short series")),
                },
                Err(err) => unreadable.push(format!("{tf}: {err}")),
            }
        }
        Reading {
            name: TRIGGER_READING.into(),
            findings: if unreadable.is_empty() {
                "1m/5m trigger read".to_string()
            } else {
                format!("trigger unreadable: {}", unreadable.join("; "))
            },
            numbers,
            coin: coin.to_string(),
        }
    }

    /// Code-computed structure readings for `coins`.
    ///
    /// The v9 long entry is a 15m reading: a rising low sequence, a reclaim
    /// above the 15m EMA20, and expanding volume. Computing it here,
    /// deterministically and from completed bars, is what lets the card state
    /// the setup the playbook describes.
    ///
    /// A coin whose 1h structure is still making lower lows gets the veto
    /// reading instead of the reclaim, because the playbook refuses a new long
    /// against that structure even when the 15m tape looks good.
    pub(crate) async fn structure_readings(
        &self,
        coins: &[String],
        gate: &levels::GateParams,
        now: i64,
    ) -> Vec<Reading> {
        let Some(market) = self.market.as_deref() else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for coin in coins {
            out.push(self.trigger_reading(market, coin, now).await);
            let hourly = match market
                .candles(coin, "1h", crate::market::indicators::RANGE_POSITION_BARS)
                .await
            {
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
                    out.push(Reading {
                        name: "structure-1h".into(),
                        findings: format!("1h structure unreadable: {err}"),
                        numbers: HashMap::from([
                            ("lower_lows".to_string(), 1.0),
                            ("unknown".to_string(), 1.0),
                            ("breakdown_confirmed".to_string(), 0.0),
                        ]),
                        coin: coin.clone(),
                    });
                    continue;
                }
            };
            let hourly = crate::market::candles::completed_bars(&hourly, now);
            if crate::market::indicators::dead_window(crate::market::indicators::range_window(
                hourly,
            )) {
                // A frozen book has no structure to report. A reading here
                // would put a coin the board dropped back into the prompt.
                tracing::debug!(coin = %coin, "structure: dead window; no reading");
                continue;
            }
            let range_pos = crate::market::indicators::range_position(
                crate::market::indicators::range_window(hourly),
            )
            .and_then(|r| r.to_f64());
            let breakdown = levels::breakdown_confirmed(hourly, gate);
            let lower = crate::agent::playbook_review::lower_lows(hourly);
            let mut one_hour = HashMap::from([
                ("lower_lows".to_string(), lower as f64),
                (
                    "breakdown_confirmed".to_string(),
                    if breakdown { 1.0 } else { 0.0 },
                ),
            ]);
            if let Some(range_pos) = range_pos {
                one_hour.insert("range_pos_1h".to_string(), range_pos);
            }
            out.push(Reading {
                name: "structure-1h".into(),
                findings: if lower >= levels::MIN_LOWER_LOWS_1H {
                    format!("1h lower lows: {lower}")
                } else {
                    "1h structure read".to_string()
                },
                numbers: one_hour,
                coin: coin.clone(),
            });
            if lower >= levels::MIN_LOWER_LOWS_1H {
                continue;
            }
            let quarter = match market.candles(coin, "15m", 50).await {
                Ok(candles) => candles,
                Err(err) => {
                    // No 15m reading is not a measured failure, and it is not
                    // a pass. Say the feed was unreadable so the prompt does
                    // not turn an absent row into an implied confirmation.
                    tracing::warn!(
                        coin = %coin,
                        %err,
                        "structure: 15m fetch failed; reclaim unreadable"
                    );
                    out.push(Reading {
                        name: "structure-15m".into(),
                        findings: format!("15m structure unreadable: {err}"),
                        numbers: HashMap::from([("reclaim".to_string(), 0.0)]),
                        coin: coin.clone(),
                    });
                    continue;
                }
            };
            let reading = levels::reclaim_reading(&quarter, now, gate);
            let findings = if reading.confirmed {
                format!(
                    "15m reclaim: higher_lows={}, volume_ratio={:.2}",
                    reading.higher_lows, reading.volume_ratio
                )
            } else {
                format!(
                    "15m reclaim not confirmed: higher_lows={}, volume_ratio={:.2}, \
                     close_above_ema20={}",
                    reading.higher_lows, reading.volume_ratio, reading.close_above_ema20
                )
            };
            out.push(Reading {
                name: "structure-15m".into(),
                findings,
                numbers: HashMap::from([
                    (
                        "reclaim".to_string(),
                        if reading.confirmed { 1.0 } else { 0.0 },
                    ),
                    ("higher_lows".to_string(), reading.higher_lows as f64),
                    ("volume_ratio".to_string(), reading.volume_ratio),
                    // The card prints the ratio with its denominator; the
                    // reading's baseline is the gate's, not the tape's ten bars.
                    ("volume_bars".to_string(), gate.volume_bars as f64),
                ]),
                coin: coin.clone(),
            });
        }
        out
    }

    /// Reconcile the local book with the venue.
    ///
    /// Delegates to the reconciler implementation. A successful read is also
    /// the only moment a deferred boot can learn what the account opened with.
    pub async fn reconcile(&self) -> bool {
        let ok = self.reconciler.reconcile().await;
        if ok {
            self.adopt_venue_baseline().await;
        }
        ok
    }

    /// Adopt the venue's wallet as this run's opening equity.
    ///
    /// Live boot normally reconciles before the first cycle, so this is a
    /// no-op there. When the boot could not reach the venue — a network blip,
    /// not a verdict on the account — the baseline was left at the configured
    /// start cash, and every PnL and drawdown number would be measured from a
    /// balance the account never had. The first verified read is the boot read
    /// it missed, so it takes the baseline then, once per process.
    async fn adopt_venue_baseline(&self) {
        if self.cfg.mode == "paper" || !self.baseline_pending.swap(false, Ordering::Relaxed) {
            return;
        }
        let cash = self.ledger.read().await.cash;
        if cash <= Decimal::ZERO {
            // An empty answer is not a baseline; ask again next reconcile.
            self.baseline_pending.store(true, Ordering::Relaxed);
            return;
        }
        self.snapshot.write().await.start_equity = cash;
        tracing::info!(wallet = %cash, "live baseline adopted from the venue");
        // A peak that did not come from the database can only have been
        // measured from configured cash, so the first real reading replaces
        // it. A stored peak is the run's own history and stays.
        if !self.peak_from_store {
            *self
                .peak_equity
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = cash;
            // Persist the correction: a peak sampled from configured cash
            // before the venue answered would otherwise come back on the next
            // restart and show the same drawdown that never happened.
            let _ = self.memory.set_meta(
                &format!("metrics:peak_equity:{}", self.cfg.mode),
                &cash.to_string(),
            );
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
                    self.book.sync_protection(&fill.symbol).await;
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

    /// Record that the marks were refreshed just now. The runner calls it on
    /// every successful ticker; tests use it to say the feed is live.
    pub fn note_marks_now(&self) {
        self.market_updated_at
            .store(chrono::Utc::now().timestamp(), Ordering::Relaxed);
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
        let Ok(fills) = self
            .exec
            .fills_since(coin, since_ms.saturating_sub(FILL_SKEW_MS))
            .await
        else {
            tracing::debug!(coin, "no venue fills to recover");
            return false;
        };
        let Some(venue) = fills.last().cloned() else {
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
        let pnl = self.book.apply_exit(&fill, ExitOrigin::Recover, false).await;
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

    /// One think cycle: decide → validate → persist → execute.
    ///
    /// `scheduled_review` marks a cycle that the review timer asked for. The
    /// perception gate may skip a speculative scan, but it must never skip a
    /// scheduled review: the Queen's own review cadence is the one trigger
    /// that cannot be second-guessed by a single-shot judge.
    pub async fn cycle(&self, venue: &dyn VenueView, margin: Decimal) -> QueenDecision {
        self.cycle_with(venue, margin, false).await
    }

    /// What the last completed cycle examined. Empty before the first cycle
    /// and after an early return that never reached the model turn.
    #[must_use]
    pub fn last_coverage(&self) -> Coverage {
        self.last_coverage
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    pub async fn cycle_with(
        &self,
        venue: &dyn VenueView,
        margin: Decimal,
        scheduled_review: bool,
    ) -> QueenDecision {
        // Every cycle starts with no coverage claimed. An early return must
        // not leave the previous turn's board standing as this one's.
        *self
            .last_coverage
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Coverage::default();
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

        // One clock for the whole cycle: the gate, the structure readings and
        // the candle tool's stats read the same completed-bar boundary. A later clock in the model turn would let the tool count a
        // bar the gate had already refused as forming.
        let now_ms = chrono::Utc::now().timestamp_millis();
        // The gate numbers ride the active playbook. Read them once here so
        // the pre-decision sensing and the execution gate agree, and so an
        // approved version takes effect on the next decision.
        let gate = self.active_gate();

        // The tape is the code's own reading, not the judge's: the card carries
        // it whatever Laya says, and a cycle without a judge still shows the
        // Queen the numbers.
        let state = self.perceive_state(&marks).await;
        // Laya is local, so the whole sensed board gets a recommendation: one
        // `LONG`/`SHORT`/`HOLD` per coin, capped by `AGENT_PERCEPTION_COINS`.
        let recommendations = match &self.judge {
            Some(judge) => self.recommend_board(judge.as_ref(), &state).await,
            None => Vec::new(),
        };

        for reading in &recommendations {
            let text = format!(
                "recommendation={} conviction={:.3} confidence={:.3} horizon={} flags={:?}",
                reading.label,
                reading.conviction,
                reading.confidence,
                crate::agent::labels::DIRECTION_HORIZON_MINUTES,
                reading.flags
            );
            let _ = self
                .memory
                .append_journal("perception", Some(&reading.coin), &text, "", None);
        }

        // Vegaml learner row: one per coin that got a reading. The state is
        // the same snapshot the judge read, the question is the gate question,
        // and the gold label maps LONG/SHORT → opportunity, HOLD → no_edge.
        if let Some(dir) = &self.cfg.vegaml_learner_dir {
            let questions = crate::agent::labels::gate_question();
            let today = chrono::Utc::now().format("%Y%m%d").to_string();
            for reading in &recommendations {
                let direction_state = state.for_direction(&reading.coin);
                let gold = crate::agent::labels::label_to_vegaml_gold(&reading.label);
                let Some(gold) = gold else { continue };
                let row = serde_json::json!({
                    "state": direction_state.to_json(),
                    "questions": {"gate": questions},
                    "gold": {"gate": gold},
                });
                if let Err(e) = write_vegaml_row(dir, &today, &row) {
                    tracing::warn!(coin = %reading.coin, %e, "vegaml learner row write failed");
                }
            }
        }

        let open_positions = !self.ledger.read().await.positions.is_empty();
        // A `HOLD` is a reading the engine can state, so the fast path has to
        // survive being asked again in the other encoding. It fires only when
        // EVERY sensed coin is a confirmed `HOLD`: one coin with a side means
        // there is something to choose between, and the Queen chooses.
        // Every sensed coin must have answered, and every answer must be a
        // confirmed `HOLD`. A coin the judge failed on carries no reading, and
        // no reading is not a hold: the Queen still gets to look at the board.
        let all_hold = !recommendations.is_empty()
            && recommendations.len() == state.tape.len()
            && recommendations
                .iter()
                .all(|reading| reading.is_hold(self.cfg.perception_gate));
        let veto = if all_hold && !open_positions && !scheduled_review {
            match &self.judge {
                Some(judge) => {
                    self.confirm_hold_board(judge.as_ref(), &state, &recommendations)
                        .await
                }
                None => false,
            }
        } else {
            false
        };

        if let Some(archive) = &self.archive {
            archive.append_market(
                "perception",
                &perception_record(&state, &recommendations, veto, now_ms),
            );
        }

        // A confirmed all-`HOLD` board skips the deep loop. Open positions
        // always reach it so risk review is never gated out, and a scheduled
        // review always reaches it too.
        //
        // The fast path only fires when there IS a confirmable reading. Without
        // a judge, when the judge failed for every coin, or when the second
        // encoding disagreed, the tick reaches the deep loop.
        if veto {
            let reason = "perception: every sensed coin is HOLD";
            tracing::debug!(
                coins = recommendations.len(),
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
        tracing::debug!(
            recommendations = recommendations.len(),
            long = recommendations
                .iter()
                .filter(|r| r.side == Some(Side::Long))
                .count(),
            short = recommendations
                .iter()
                .filter(|r| r.side == Some(Side::Short))
                .count(),
            hold = recommendations.iter().filter(|r| r.side.is_none()).count(),
            open_positions,
            scheduled_review,
            "perception gate passed"
        );
        // The ledger is cloned so no lock is held across the model turn.
        let ledger_snapshot = self.ledger.read().await.clone();
        let round = self
            .cycle_count
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);

        // The only readings the engine produces itself. No model runs them;
        // they are the code's arithmetic over completed bars, and the card
        // states them so the Queen can see the 1h lower-low run, the 15m
        // reclaim and the gate's volume baseline without a tool call.
        let mut readings: Vec<Reading> = Vec::new();

        // The gate numbers ride the active playbook. Read them once here so
        // the pre-decision sensing and the execution gate agree, and so an
        // approved version takes effect on the next decision.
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
            readings.extend(self.structure_readings(&coins, &gate, now_ms).await);
        }

        // The card is the whole board the Queen reads: one per sensed coin,
        // built from the tape Laya read and the code's structure readings. It
        // places nothing. `build_cards` is pure arithmetic over what the cycle
        // already collected, so it costs one pass and no model call.
        let class_stats = self.memory.class_stats().unwrap_or_default();
        let cards = crate::agent::recommend::build_cards(
            &state.tape,
            &readings,
            &class_stats,
            &recommendations,
        );
        tracing::debug!(
            cycle = round,
            cards = cards.len(),
            recommendations = recommendations.len(),
            "recommendation board built"
        );

        let card_coins: Vec<String> = cards.iter().map(|card| card.coin.clone()).collect();
        let mut retried_coverage = false;
        let mut decision = {
            let ctx = ToolCtx {
                memory: &self.memory,
                market: self.market.as_deref(),
                trend_cal: self.trend_cal.as_deref(),
                executor: Some(&*self.exec),
                ledger: &ledger_snapshot,
                marks: &marks,
                news: self.news.as_deref(),
                archive: self.archive.as_deref(),
                universe_max: self.cfg.universe_max,
                bus: Some(&self.bus),
                judge: self.judge.as_deref(),
                playbook_auto_approve: self.cfg.playbook_auto_approve,
                gate,
                now_ms,
            };
            let mut decision = self.maker.decide_with(&ctx, &cards).await;
            // A flat-book hold must account for every card. One refusal, then
            // the turn proceeds whatever it says; an order is never gated.
            if let Some(nudge) = coverage_nudge(&decision, &card_coins, !open_positions) {
                tracing::debug!(
                    cycle = round,
                    missing = missing_reviewed(&decision.reviewed, &card_coins).len(),
                    "coverage shortfall; asking once more"
                );
                if let Some(nudged) = self.maker.decide_with_nudge(&ctx, &cards, &nudge).await {
                    decision = nudged;
                    retried_coverage = true;
                }
            }
            decision
        };
        // The board was shown; the coins are what the maker actually read, and
        // the cards the decision accounted for.
        let gap = missing_reviewed(&decision.reviewed, &card_coins);
        {
            let mut coverage = self
                .last_coverage
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            coverage.cards = cards.len();
            coverage.coins = self.maker.last_coverage().coins;
            coverage.reviewed = decision
                .reviewed
                .iter()
                .map(|entry| entry.coin().to_string())
                .collect();
        }
        let still_order_free = decision
            .actions
            .iter()
            .all(|intent| intent.action == Action::Hold);
        tracing::debug!(
            cycle = round,
            reviewed = decision.reviewed.len(),
            gap = gap.len(),
            unread = ?gap,
            "board coverage"
        );
        // Only a turn that is still a hold records a coverage gap. A second
        // turn that turned into an order is not a hold failure.
        if retried_coverage && !gap.is_empty() && still_order_free {
            let text = format!("coverage-gap: unread={}", gap.join(","));
            let _ = self
                .memory
                .append_journal("hold", None, &text, "coverage", None);
            tracing::warn!(
                cycle = round,
                unread = ?gap,
                "coverage shortfall persisted after the re-ask"
            );
        }
        tracing::debug!(
            cycle = round,
            cards = cards.len(),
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
            // Persist the thesis rejection so the learning engine has a record
            // of the hold decision and its reason, enabling adaptive parameter
            // calibration even for engine-generated holds.
            let thesis_coin = decision
                .reviewed
                .first()
                .map(ReviewedCoin::coin)
                .unwrap_or_default();
            let _ = self.memory.upsert_thesis(&crate::agent::memory::Thesis {
                id: 0,
                coin: thesis_coin.to_string(),
                side: "hold".into(),
                thesis: decision.rationale.clone(),
                invalidation: "engine-generated hold".into(),
                edge_class: "other".to_string(),
                created: chrono::Utc::now().timestamp(),
                closed: false,
                confidence: 0.0,
                entry_px: None,
                stop_px: None,
                size_usd: None,
                floor_decision: FloorDecision::Reject,
                floor_reason: decision.rationale.clone(),
                stop_distance_pct: None,
                target_multiple: None,
                cost_ratio_realised: None,
                slippage_bps: None,
            });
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

        // The Queen may open any coin in the universe. No worker runs after
        // her turn: evidence is something she gathers before she decides, in
        // the same turn, with the tools she was given.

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
            // Persist the thesis rejection so the learning engine has a record
            // of the reject decision and its reason, enabling adaptive parameter
            // calibration (cost floor, override win rate). This is the only exit
            // that skips `execute_actions`, so the thesis must be written here.
            let thesis_coin = decision
                .reviewed
                .first()
                .map(ReviewedCoin::coin)
                .unwrap_or_default();
            let _ = self.memory.upsert_thesis(&crate::agent::memory::Thesis {
                id: 0,
                coin: thesis_coin.to_string(),
                side: "hold".into(),
                thesis: decision.rationale.clone(),
                invalidation: "core rule quorum/cost floor failure".into(),
                edge_class: "other".to_string(),
                created: chrono::Utc::now().timestamp(),
                closed: false,
                confidence: 0.0,
                entry_px: None,
                stop_px: None,
                size_usd: None,
                floor_decision: FloorDecision::Reject,
                floor_reason: text.clone(),
                stop_distance_pct: None,
                target_multiple: None,
                cost_ratio_realised: None,
                slippage_bps: None,
            });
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

        crate::agent::evolution::step(self, &marks, &decision).await;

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
            // `evolution::step` runs before this branch, so a cadence proposal is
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
                round,
                decision_id,
            },
        )
        .await;

        // After the money path, never between the decision and its orders: a
        // slow analyzer must not delay placement or the exit guard.
        self.review_pending_playbook().await;

        {
            let (closed, samples, brier) = evolution::evolution_inputs(self);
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

    pub(crate) async fn propose_playbook(
        &self,
        marks: &HashMap<String, Decimal>,
    ) -> Option<String> {
        // A clone, not a read guard: the guard would be held across the model
        // turn and block every writer for its whole duration.
        let ledger = self.ledger.read().await.clone();
        let gate = self.active_gate();
        let now_ms = chrono::Utc::now().timestamp_millis();
        let ctx = ToolCtx {
            memory: &self.memory,
            market: self.market.as_deref(),
            trend_cal: self.trend_cal.as_deref(),
            executor: Some(&*self.exec),
            ledger: &ledger,
            marks,
            news: self.news.as_deref(),
            archive: self.archive.as_deref(),
            universe_max: self.cfg.universe_max,
            bus: Some(&self.bus),
            judge: self.judge.as_deref(),
            playbook_auto_approve: self.cfg.playbook_auto_approve,
            gate,
            now_ms,
        };
        let body = self.maker.propose_playbook(&ctx).await;
        tracing::debug!(
            marks = marks.len(),
            response_chars = body.as_deref().map_or(0, |body| body.chars().count()),
            "playbook proposal complete"
        );
        body
    }

    pub(crate) async fn decide_under(
        &self,
        marks: &HashMap<String, Decimal>,
        playbook: &str,
    ) -> QueenDecision {
        // See `propose_playbook`: never hold the ledger read guard across the
        // model turn.
        let ledger = self.ledger.read().await.clone();
        let gate = crate::agent::levels::parse_gate_params(playbook)
            .ok()
            .flatten()
            .unwrap_or_default();
        let now_ms = chrono::Utc::now().timestamp_millis();
        let ctx = ToolCtx {
            memory: &self.memory,
            market: self.market.as_deref(),
            trend_cal: self.trend_cal.as_deref(),
            executor: Some(&*self.exec),
            ledger: &ledger,
            marks,
            news: self.news.as_deref(),
            archive: self.archive.as_deref(),
            universe_max: self.cfg.universe_max,
            bus: Some(&self.bus),
            judge: self.judge.as_deref(),
            playbook_auto_approve: self.cfg.playbook_auto_approve,
            gate,
            now_ms,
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
            let (verdict, reason) = combine_verdict(&diff, None);
            let summary = if reason == "no verdict from the analyzer" {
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
            crate::config::PLAYBOOK_REVIEW_DEADLINE_MS
        } else {
            self.cfg.playbook_review_deadline_ms
        };
        let deadline = Duration::from_millis(deadline_ms);
        let analysis = tokio::time::timeout(deadline, reviewer.analyze(&request)).await;
        let timed_out = analysis.is_err();
        let analyzed = analysis.ok().flatten();

        let model_verdict = analyzed.as_ref().and_then(AnalyzedReview::model_verdict);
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

    /// One recommendation per sensed coin.
    ///
    /// Laya is local, so the calls are cheap and the whole board is read. The
    /// loop is sequential on purpose: `AGENT_PERCEPTION_COINS` is six, the
    /// calls share one local endpoint, and a deterministic order keeps the
    /// journal and the archive reproducible.
    async fn recommend_board(
        &self,
        judge: &dyn Judge,
        state: &perception_state::PerceptionState,
    ) -> Vec<crate::agent::recommend::Recommendation> {
        let mut out = Vec::with_capacity(state.tape.len());
        for row in &state.tape {
            let direction_state = state.for_direction(&row.coin);
            let reading = if self.cfg.perception_v2 {
                crate::agent::perception::perceive_coin_v2(
                    judge,
                    &row.coin,
                    &direction_state.to_json(),
                )
                .await
            } else {
                perceive_coin(judge, &direction_state, self.cfg.perception_gate).await
            };
            if let Some(reading) = reading {
                out.push(reading);
            }
        }
        out
    }

    /// True when a board of `HOLD`s survives the other encoding.
    ///
    /// V1: Both encodings are perturbed — state lists reversed, option order swapped.
    /// V2: Initial call already does both orders; just check if all are HOLD.
    async fn confirm_hold_board(
        &self,
        judge: &dyn Judge,
        state: &perception_state::PerceptionState,
        recommendations: &[crate::agent::recommend::Recommendation],
    ) -> bool {
        if self.cfg.perception_v2 {
            // V2: perceive_coin_v2 already does forward + reversed internally.
            // Just verify all recommendations are HOLD.
            return recommendations
                .iter()
                .all(|r| r.is_hold(self.cfg.perception_gate));
        }
        // V1: full confirm with permuted state and reversed options
        let reversed = [
            crate::agent::labels::RECOMMENDATION_OPTIONS[2],
            crate::agent::labels::RECOMMENDATION_OPTIONS[1],
            crate::agent::labels::RECOMMENDATION_OPTIONS[0],
        ];
        for reading in recommendations {
            let single = state.for_direction(&reading.coin);
            let second = perceive_coin_with(
                judge,
                &reading.coin,
                &single.permuted().to_json(),
                &reversed,
            )
            .await;
            if !second.is_some_and(|second| second.is_hold(self.cfg.perception_gate)) {
                return false;
            }
        }
        true
    }

    pub async fn refresh_snapshot(&self) {
        crate::agent::snapshot::collect(self).await;
    }

    /// Run the exit guard on its own cadence so a slow model cycle cannot
    /// postpone a stop. Only held coins' marks are refreshed; the main loop
    /// still does the full watchlist sweep.
    pub async fn guard_loop(self: Arc<Self>, shutdown: CancellationToken) {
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
                    // ADR-0004: the stop is arithmetic. A stop-breached
                    // position closes without a decision and outlives an
                    // owner pause; the venue resting order is the primary in
                    // live mode, and this is the backstop — or the only
                    // authority, in paper.
                    if let Some(guard) = &self.guard {
                        let updated = self.market_updated_at.load(Ordering::Relaxed);
                        let limit = crate::agent::guard::stale_limit_secs(self.cfg.tick_secs);
                        let run = guard
                            .run(&self.book, self.venue_ok(), updated, limit, &self.memory)
                            .await;
                        if run.reconcile_due() {
                            // A close the guard could not place means the
                            // venue may already be flat: the resting stop
                            // filled first, or the position was closed by
                            // hand. Re-read before the next pass instead of
                            // replaying a reduce-only order every tick until
                            // the five-minute reconcile.
                            tracing::debug!(
                                unclosed = run.unclosed,
                                "guard could not close; re-reading the venue"
                            );
                            if !self.reconcile().await {
                                self.reconcile_due.store(true, Ordering::Relaxed);
                            }
                        }
                        if run.closed > 0 {
                            tracing::warn!(closed = run.closed, "guard closed stop-breached position(s)");
                        }
                    }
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
        // Abort-on-drop: if this cycle panics, the guard goes with it. A
        // detached guard would outlive the restarted cycle and become a second
        // writer willing to close the same position.
        let mut guard_task =
            crate::supervise::AbortOnDrop(tokio::spawn(guard.guard_loop(guard_shutdown)));
        // Catch up on any proposal left unreviewed by a restart (v8 on the
        // first boot after this feature ships). After the guard exists, so a
        // held position is protected while the analyzer thinks.
        self.review_pending_playbook().await;
        let mut clock = LoopClock::new(Instant::now());
        let mut last_marks: HashMap<String, Decimal> = HashMap::new();
        let mut last_funding: HashMap<String, Decimal> = HashMap::new();
        let mut last_candle: HashMap<String, i64> = HashMap::new();
        // The titles in the previous feed refresh, not a key made from the
        // feed's length: see the news trigger below. `None` seeds the set on
        // the first tick after boot without firing.
        let mut last_news_titles: Option<HashSet<String>> = None;

        loop {
            tokio::select! {
                () = shutdown.cancelled() => break,
                // A dead exit guard is worse than no engine: stop the loop
                // rather than keep trading with stops that are no longer
                // enforced.
                result = &mut guard_task.0 => {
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
                    //
                    // The feed is a rolling snapshot, so "new" means a title
                    // that was not in the previous snapshot — not a change in
                    // the feed's length or lead title. With eleven feeds and
                    // a 15-minute cache those change on every refresh, which
                    // made this a refresh timer that happened to run a
                    // decision. A new title must also name a watched coin and
                    // either carry an event term or arrive in a burst; routine
                    // commentary is left to the 15m close.
                    if let Some(news) = &self.news {
                        let items = news.headlines().await;
                        // A failed fetch returns an empty feed. Keeping the old
                        // snapshot on an empty read means the next good refresh
                        // does not see the whole feed as new.
                        if !items.is_empty() {
                            if let Some(previous) = &last_news_titles {
                                let fresh: Vec<&str> = items
                                    .iter()
                                    .map(|headline| headline.title.as_str())
                                    .filter(|title| !previous.contains(*title))
                                    .filter(|title| {
                                        watched.iter().any(|coin| {
                                            crate::market::rss_news::mentions(title, coin)
                                        })
                                    })
                                    .collect();
                                let material =
                                    fresh.iter().filter(|t| triggers::material_headline(t)).count();
                                if material > 0 || fresh.len() >= NEWS_BURST {
                                    tracing::debug!(
                                        new = fresh.len(),
                                        material,
                                        first = %crate::redact::redact(
                                            fresh.first().copied().unwrap_or("")
                                        ),
                                        "trigger: material news"
                                    );
                                    due = true;
                                }
                            }
                            last_news_titles = Some(
                                items
                                    .iter()
                                    .map(|headline| headline.title.clone())
                                    .collect(),
                            );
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
                        // so it covers the Queen's turn.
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
                            &self.last_coverage(),
                        );
                    } else {
                        // Keep the board live between wakes: marks, funding,
                        // ages, and the wake meter all read this snapshot.
                        self.refresh_snapshot().await;
                    }
                }
            }
        }
        // The guard is aborted by `AbortOnDrop` here, on the shutdown path and
        // on a panic unwind alike; one owner, one guard.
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

/// The archive record for one perception tick.
///
/// The state goes in as the exact string the judge read, so a threshold can be
/// fitted later from what was actually asked; `recommendations` is one entry
/// per sensed coin, and `vetoed` is the confirmed all-`HOLD` verdict, which can
/// differ from the first pass.
fn perception_record(
    state: &perception_state::PerceptionState,
    recommendations: &[crate::agent::recommend::Recommendation],
    veto: bool,
    cycle_ms: i64,
) -> serde_json::Value {
    let readings: Vec<serde_json::Value> = recommendations
        .iter()
        .map(|reading| {
            serde_json::json!({
                "coin": reading.coin,
                "label": reading.label,
                "side": reading.side.map(|side| match side {
                    Side::Long => "long",
                    Side::Short => "short",
                }),
                "conviction": reading.conviction,
                "answer_confidence": reading.answer_confidence,
                "confidence": reading.confidence,
                "flags": reading.flags,
            })
        })
        .collect();
    serde_json::json!({
        "ts": chrono::Utc::now().to_rfc3339(),
        "cycle_ms": cycle_ms,
        "state": state.to_json(),
        "recommendations": readings,
        "vetoed": veto,
    })
}

/// Append one vegaml training row to `{dir}/{date}.jsonl`.
///
/// Creates the directory when missing. Each line is one row: `state` is the
/// exact snapshot the judge read, `questions` is the gate question, `gold` is
/// the label derived from the wire answer. The caller filters out readings
/// with unknown labels before calling.
fn write_vegaml_row(dir: &Path, date: &str, row: &serde_json::Value) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let path = dir.join(format!("{date}.jsonl"));
    let mut line = serde_json::to_string(row).unwrap_or_else(|_| "{}".to_string());
    line.push('\n');
    // Append with create: concurrent cycles on the same day share the file.
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?
        .write_all(line.as_bytes())?;
    Ok(())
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

/// The card coins a decision did not name.
///
/// A subset check: every card must appear, extras are ignored. Order follows
/// the board so the nudge names coins in the order the Queen read them.
#[must_use]
pub(crate) fn missing_reviewed(
    reviewed: &[crate::agent::types::ReviewedCoin],
    card_coins: &[String],
) -> Vec<String> {
    card_coins
        .iter()
        .filter(|coin| {
            !reviewed
                .iter()
                .any(|seen| seen.coin() == coin.as_str() && seen.has_gate())
        })
        .cloned()
        .collect()
}

/// The one-shot coverage nudge for a flat-book, order-free hold.
///
/// `None` when the book is held, when any action changes it, or when every
/// card is named. `Action::Unknown` is not `Hold`, so a malformed action never
/// triggers a re-ask; the partition drops it instead.
#[must_use]
pub(crate) fn coverage_nudge(
    decision: &QueenDecision,
    card_coins: &[String],
    flat: bool,
) -> Option<String> {
    if !flat {
        return None;
    }
    if decision
        .actions
        .iter()
        .any(|intent| intent.action != Action::Hold)
    {
        return None;
    }
    let missing = missing_reviewed(&decision.reviewed, card_coins);
    if missing.is_empty() {
        return None;
    }
    Some(format!(
        "COVERAGE: this hold did not account for {}. Every card must be \
         accounted for in `reviewed` as one entry per coin — `{{\"coin\",\"gate\"}}`, \
         the gate being the single reading that decided that coin. Return the \
         final JSON again with an entry for every card coin, whether you open it \
         or not.",
        missing.join(", ")
    ))
}

/// True when the watchlist sweep may write a coin's mark.
///
/// A held coin is the guard's to mark while the guard runs: it reads the
/// venue's mark, and a candle close here would overwrite it with the last
/// price. Everything else, and every coin when no guard runs, is written by
/// the sweep so the paper path and the ATR trigger have a price.
fn watch_mark_insert(is_position: bool, guard_running: bool) -> bool {
    !is_position || !guard_running
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::book::thesis_edge;
    use crate::agent::memory::Thesis;
    use crate::agent::types::{EdgeClass, FloorDecision};
    use crate::exchange::types::Side;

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
            floor_decision: FloorDecision::Admit,
            floor_reason: String::new(),
            stop_distance_pct: None,
            target_multiple: None,
            cost_ratio_realised: None,
            slippage_bps: None,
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
            floor_decision: FloorDecision::Admit,
            floor_reason: String::new(),
            stop_distance_pct: None,
            target_multiple: None,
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
            floor_decision: FloorDecision::Admit,
            floor_reason: String::new(),
            stop_distance_pct: None,
            target_multiple: None,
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

    #[test]
    fn a_flat_hold_missing_a_card_gets_a_nudge_naming_it() {
        let cards = vec!["BTCUSDT".to_string(), "ETHUSDT".to_string()];
        let decision: QueenDecision = serde_json::from_str(
            r#"{"actions":[],"reviewed":[{"coin":"BTCUSDT","gate":"1m cross age 12 > 4"}],"rationale":"x"}"#,
        )
        .unwrap();
        let nudge = coverage_nudge(&decision, &cards, true).expect("a shortfall");
        assert!(nudge.contains("ETHUSDT"));
        assert!(!nudge.contains("BTCUSDT"));
    }

    #[test]
    fn a_bare_coin_without_a_gate_is_still_a_shortfall() {
        let cards = vec!["BTCUSDT".to_string()];
        let bare: QueenDecision =
            serde_json::from_str(r#"{"actions":[],"reviewed":["BTCUSDT"],"rationale":"x"}"#)
                .unwrap();
        assert!(coverage_nudge(&bare, &cards, true).is_some());

        let empty_gate: QueenDecision = serde_json::from_str(
            r#"{"actions":[],"reviewed":[{"coin":"BTCUSDT","gate":"  "}],"rationale":"x"}"#,
        )
        .unwrap();
        assert!(coverage_nudge(&empty_gate, &cards, true).is_some());

        let gated: QueenDecision = serde_json::from_str(
            r#"{"actions":[],"reviewed":[{"coin":"BTCUSDT","gate":"1m cross age 12 > 4"}],"rationale":"x"}"#,
        )
        .unwrap();
        assert!(coverage_nudge(&gated, &cards, true).is_none());
    }

    #[test]
    fn an_order_an_unknown_action_or_a_held_book_is_never_nudged() {
        let cards = vec!["BTCUSDT".to_string(), "ETHUSDT".to_string()];
        let open: QueenDecision = serde_json::from_str(
            r#"{"actions":[{"action":"open","coin":"BTCUSDT"}],"reviewed":[],"rationale":"x"}"#,
        )
        .unwrap();
        assert!(coverage_nudge(&open, &cards, true).is_none());
        let unknown: QueenDecision = serde_json::from_str(
            r#"{"actions":[{"action":"wat","coin":"BTCUSDT"}],"reviewed":[],"rationale":"x"}"#,
        )
        .unwrap();
        assert!(coverage_nudge(&unknown, &cards, true).is_none());
        let hold: QueenDecision =
            serde_json::from_str(r#"{"actions":[],"reviewed":[],"rationale":"x"}"#).unwrap();
        assert!(coverage_nudge(&hold, &cards, false).is_none());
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

    /// The production builder order from runtime::init is venue first,
    /// archive second. The reconciler must still end up archived: the
    /// archive handle is installed after construction, not captured at it.
    #[test]
    fn with_archive_after_with_venue_leaves_the_reconciler_archived() {
        let dir = tempfile::tempdir().unwrap();
        let archive = Arc::new(crate::archive::Archive::new(dir.path(), "live", 1));
        let queen = QueenLoop::new(
            Arc::new(Memory::in_memory().unwrap()),
            Arc::new(StubExec),
            Box::new(StubMaker),
            LoopConfig {
                mode: "live".into(),
                ..LoopConfig::default()
            },
        )
        .with_venue(Arc::new(StubVenue))
        .with_archive(archive);
        let live = queen
            .reconciler
            .as_any()
            .and_then(|r| r.downcast_ref::<crate::agent::reconciler::LiveReconciler>())
            .expect("live mode builds a LiveReconciler");
        assert!(
            live.archive_handle().is_some(),
            "with_archive after with_venue must install the archive handle"
        );
    }

    /// The config adapter maps every sampled knob, including the two derived
    /// fields: `review_secs` is `agent_review_min * 60`, and `venue` is
    /// "demo" iff a demo API base is configured. A knob fed from the wrong
    /// field, or a derivation lost in the move, fails here.
    #[test]
    #[allow(unsafe_code)] // edition 2024 makes env mutation unsafe; the mutex serialises it
    fn from_config_maps_the_sampled_knobs() {
        static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _guard = ENV_LOCK.lock().unwrap();

        // Env var names verified against config.rs's from_env on 2026-12-18.
        let overrides = [
            ("AGENT_MAX_POSITIONS", "7"),
            ("AGENT_EVOLVE_TRADES", "11"),
            ("AGENT_SHADOW_TRADES", "13"),
            ("AGENT_PERCEPTION_GATE", "0.42"),
            ("AGENT_PERCEPTION_COINS", "3"),
            ("AGENT_TICK_SECS", "5"),
            ("AGENT_REVIEW_MIN", "30"), // → review_secs = 1800
            ("AGENT_RECONCILE_SECS", "600"),
            ("MODE", "paper"),
            // → venue = "demo"
            ("BINANCE_DEMO_API_BASE", "https://demo-fapi.binance.com"),
            ("AUTOBEES_START_CASH", "5000"),
        ];
        for (k, v) in overrides {
            unsafe { std::env::set_var(k, v) };
        }
        let cfg = crate::config::Config::from_env().expect("from_env with test overrides");
        let watchlist = vec!["SOLUSDT".to_string()];
        let loop_cfg = LoopConfig::from_config(&cfg, watchlist.clone());
        for (k, _) in overrides {
            unsafe { std::env::remove_var(k) };
        }

        assert_eq!(loop_cfg.max_positions, 7);
        assert_eq!(loop_cfg.evolve_trades, 11);
        assert_eq!(loop_cfg.shadow_trades, 13);
        assert_eq!(loop_cfg.perception_gate, 0.42);
        assert_eq!(loop_cfg.perception_coins, 3);
        assert_eq!(loop_cfg.tick_secs, 5);
        assert_eq!(loop_cfg.review_secs, 1800); // 30 min × 60 — the derivation
        assert_eq!(loop_cfg.reconcile_secs, 600);
        assert_eq!(loop_cfg.mode, "paper");
        assert_eq!(loop_cfg.venue, "demo"); // derived from the demo base URL
        assert_eq!(loop_cfg.start_cash, Decimal::from(5000));
        assert_eq!(loop_cfg.watchlist, watchlist);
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
    fn a_held_coin_mark_is_not_overwritten_by_the_watchlist() {
        assert!(!watch_mark_insert(true, true));
        assert!(watch_mark_insert(true, false));
        assert!(watch_mark_insert(false, true));
    }
}
