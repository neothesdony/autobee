use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use rust_decimal::Decimal;
use tokio::sync::RwLock;
use tokio_util::sync::CancellationToken;

use crate::agent::evolution;
use crate::agent::memory::Memory;
use crate::agent::perception::{JudgeTransport, perceive};
use crate::agent::tools::ToolCtx;
use crate::agent::triggers;
use crate::agent::types::{Action, QueenDecision, QueenIntent};
use crate::agent::validate::{MarginView, VenueView, check_decision, physical_validate};
use crate::agent::workers::WorkerService;
use crate::events::EventBus;
use crate::exchange::types::{Executor, MarketApi, OrderReq, Side};
use crate::ledger::Ledger;
use crate::market::rss_news::NewsApi;
use crate::snapshot::Snapshot;

#[async_trait]
pub trait DecisionMaker: Send + Sync {
    async fn decide(&self, ctx: &ToolCtx<'_>) -> QueenDecision;
}

#[derive(Debug, Clone)]
pub struct LoopConfig {
    pub agent_enabled: bool,
    pub max_positions: usize,
    pub review_secs: u64,
    pub context_tokens: usize,
    pub trigger_candle: String,
    pub move_atr: f64,
    pub stop_proximity_atr: f64,
    pub evolve_trades: usize,
    pub shadow_trades: usize,
    pub self_edit: bool,
}

impl Default for LoopConfig {
    fn default() -> Self {
        Self {
            agent_enabled: true,
            max_positions: 10,
            review_secs: 3600,
            context_tokens: 4000,
            trigger_candle: "15m".into(),
            move_atr: 1.0,
            stop_proximity_atr: 0.3,
            evolve_trades: 50,
            shadow_trades: 25,
            self_edit: true,
        }
    }
}

pub struct QueenLoop {
    pub memory: Arc<Memory>,
    pub ledger: Arc<RwLock<Ledger>>,
    pub marks: Arc<RwLock<HashMap<String, Decimal>>>,
    pub market: Option<Arc<dyn MarketApi>>,
    pub venue: Option<Arc<dyn VenueView>>,
    pub workers: Option<Arc<dyn WorkerService>>,
    pub judge: Option<Arc<dyn JudgeTransport>>,
    pub news: Option<Arc<dyn NewsApi>>,
    pub exec: Arc<dyn Executor>,
    pub bus: EventBus,
    pub snapshot: Arc<RwLock<Snapshot>>,
    pub cfg: LoopConfig,
    pub maker: Box<dyn DecisionMaker>,
    pub closed_trades: AtomicU64,
    pub last_evolved: AtomicU64,
}

impl QueenLoop {
    pub fn new(
        memory: Arc<Memory>,
        exec: Arc<dyn Executor>,
        maker: Box<dyn DecisionMaker>,
        cfg: LoopConfig,
    ) -> Self {
        let snapshot = Snapshot {
            agent_enabled: cfg.agent_enabled,
            ..Snapshot::default()
        };
        Self {
            memory,
            ledger: Arc::new(RwLock::new(Ledger::default())),
            marks: Arc::new(RwLock::new(HashMap::new())),
            market: None,
            venue: None,
            workers: None,
            judge: None,
            news: None,
            exec,
            bus: EventBus::default(),
            snapshot: Arc::new(RwLock::new(snapshot)),
            cfg,
            maker,
            closed_trades: AtomicU64::new(0),
            last_evolved: AtomicU64::new(0),
        }
    }

    #[must_use]
    pub fn with_market(mut self, market: Arc<dyn MarketApi>) -> Self {
        self.market = Some(market);
        self
    }

    #[must_use]
    pub fn with_venue(mut self, venue: Arc<dyn VenueView>) -> Self {
        self.venue = Some(venue);
        self
    }

    #[must_use]
    pub fn with_workers(mut self, workers: Arc<dyn WorkerService>) -> Self {
        self.workers = Some(workers);
        self
    }

    #[must_use]
    pub fn with_judge(mut self, judge: Arc<dyn JudgeTransport>) -> Self {
        self.judge = Some(judge);
        self
    }

    #[must_use]
    pub fn with_news(mut self, news: Arc<dyn NewsApi>) -> Self {
        self.news = Some(news);
        self
    }

    /// One think cycle: decide → validate → persist → execute.
    pub async fn cycle(&self, venue: &dyn VenueView, margin: Decimal) -> QueenDecision {
        if !self.cfg.agent_enabled {
            return QueenDecision::hold("agent disabled");
        }

        let marks = self.marks.read().await.clone();

        if let Some(judge) = &self.judge {
            let snapshot = self.perception_snapshot(&marks).await;
            let perception = perceive(judge.as_ref(), &snapshot).await;
            let _ = self.memory.append_journal(
                "perception",
                None,
                &format!("score={:.2} flags={:?}", perception.score, perception.flags),
                "",
                None,
            );
        }

        let decision = {
            let ledger = self.ledger.read().await;
            let ctx = ToolCtx {
                memory: &self.memory,
                market: self.market.as_deref(),
                executor: Some(&*self.exec),
                ledger: &ledger,
                marks: &marks,
                worker: false,
                workers: self.workers.as_deref(),
                news: self.news.as_deref(),
            };
            self.maker.decide(&ctx).await
        };

        if let Err(reasons) = check_decision(&decision) {
            let text = reasons.join("; ");
            let _ = self.memory.append_journal("hold", None, &text, "", None);
            return QueenDecision::hold(text);
        }

        // Persist the decision BEFORE any order is sent.
        let decision_id = self.memory.record_decision(&decision).ok();

        if decision.actions.is_empty() {
            let _ = self
                .memory
                .append_journal("hold", None, &decision.rationale, "", decision_id);
            self.bus.publish(
                "thought",
                serde_json::json!({ "rationale": decision.rationale }),
            );
            self.refresh_snapshot().await;
            return decision;
        }

        let mut remaining = margin;
        let (mut open_count, sizes) = {
            let ledger = self.ledger.read().await;
            (
                ledger.positions.len(),
                ledger
                    .positions
                    .iter()
                    .map(|(symbol, pos)| (symbol.clone(), pos.qty.abs() * pos.entry))
                    .collect::<HashMap<_, _>>(),
            )
        };
        let venue_view = LedgerVenue {
            inner: venue,
            positions: sizes,
        };

        for intent in &decision.actions {
            let view = FixedMargin(remaining);
            match physical_validate(
                intent.clone(),
                &venue_view,
                open_count,
                self.cfg.max_positions,
                &view,
            ) {
                Ok(clamped) => {
                    let req = to_order(&clamped);
                    match self.exec.place(req).await {
                        Ok(fill) => {
                            self.ledger.write().await.apply_fill(&fill).ok();
                            if clamped.action == Action::Open {
                                open_count += 1;
                            }
                            if clamped.action == Action::Close {
                                self.closed_trades.fetch_add(1, Ordering::Relaxed);
                            }
                            let lev = Decimal::try_from(clamped.leverage.unwrap_or(1.0))
                                .unwrap_or(Decimal::ONE)
                                .max(Decimal::ONE);
                            remaining -= clamped.size_usd.unwrap_or(Decimal::ZERO) / lev;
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
                            let _ = self.memory.append_journal(
                                "validation_reject",
                                clamped.coin.as_deref(),
                                &format!("exec_error: {err}"),
                                "",
                                decision_id,
                            );
                        }
                    }
                }
                Err(reason) => {
                    let _ = self.memory.append_journal(
                        "validation_reject",
                        intent.coin.as_deref(),
                        reason.code(),
                        "",
                        decision_id,
                    );
                    self.bus.publish(
                        "validation_reject",
                        serde_json::json!({
                            "coin": intent.coin,
                            "reason": reason.code(),
                        }),
                    );
                }
            }
        }

        if self.cfg.self_edit {
            let closed = self.closed_trades.load(Ordering::Relaxed);
            if evolution::cadence_due(closed, self.cfg.evolve_trades)
                && self.last_evolved.load(Ordering::Relaxed) != closed
            {
                self.last_evolved.store(closed, Ordering::Relaxed);
                self.bus.publish(
                    "playbook_change",
                    serde_json::json!({
                        "status": "due",
                        "closed_trades": closed,
                        "shadow_trades": self.cfg.shadow_trades,
                    }),
                );
            }
        }

        self.bus.publish(
            "thought",
            serde_json::json!({ "rationale": decision.rationale }),
        );
        self.refresh_snapshot().await;
        decision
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
        let marks = self.marks.read().await.clone();
        let ledger = self.ledger.read().await;
        let mut snapshot = Snapshot::from_ledger(&ledger, marks);
        snapshot.closed_trades =
            usize::try_from(self.closed_trades.load(Ordering::Relaxed)).unwrap_or(0);
        snapshot.calibration = self
            .memory
            .calibration_summary()
            .map_or(0.0, |(_, brier)| brier);
        snapshot.shadow = if self.cfg.self_edit {
            format!(
                "due every {} trades · {} shadow",
                self.cfg.evolve_trades, self.cfg.shadow_trades
            )
        } else {
            "self-edit off".into()
        };
        *self.snapshot.write().await = snapshot;
    }

    /// Event-driven runner. In v1 the review timer is the only wired trigger;
    /// candle/move/funding/news triggers are evaluated by the market layer.
    pub async fn run(self: Arc<Self>, shutdown: CancellationToken) {
        if !self.cfg.agent_enabled {
            return;
        }
        let mut tick = tokio::time::interval(std::time::Duration::from_secs(10));
        let mut last_review = Instant::now();
        let mut last_marks: HashMap<String, Decimal> = HashMap::new();
        let mut last_funding: HashMap<String, Decimal> = HashMap::new();

        loop {
            tokio::select! {
                () = shutdown.cancelled() => break,
                _ = tick.tick() => {
                    let Some(venue) = self.venue.clone() else {
                        self.bus.publish("review_due", serde_json::json!({}));
                        continue;
                    };

                    let mut due = last_review.elapsed()
                        >= Duration::from_secs(self.cfg.review_secs.max(10));

                    if let Some(market) = self.market.clone() {
                        let positions: Vec<(String, Option<Decimal>)> = self
                            .ledger
                            .read()
                            .await
                            .positions
                            .values()
                            .map(|p| (p.symbol.clone(), p.stop_px))
                            .collect();

                        for (symbol, stop) in positions {
                            if let Ok(ticker) = market.ticker(&symbol).await {
                                let mark = ticker.last;
                                let prev = last_marks.insert(symbol.clone(), mark);
                                if let Ok(candles) = market
                                    .candles(&symbol, &self.cfg.trigger_candle, 20)
                                    .await
                                {
                                    let atr = triggers::atr(&candles, 14);
                                    if let Some(prev) = prev {
                                        if triggers::moved(prev, mark, atr, self.cfg.move_atr) {
                                            due = true;
                                        }
                                    }
                                    if let Some(stop) = stop {
                                        if triggers::stop_near(
                                            mark,
                                            stop,
                                            atr,
                                            self.cfg.stop_proximity_atr,
                                        ) {
                                            due = true;
                                        }
                                    }
                                }
                            }
                            if let Ok(funding) = market.funding(&symbol).await {
                                let prev = last_funding.insert(symbol.clone(), funding.rate);
                                if let Some(prev) = prev {
                                    if triggers::funding_flipped(prev, funding.rate) {
                                        due = true;
                                    }
                                }
                            }
                        }
                    }

                    if due {
                        last_review = Instant::now();
                        let marks = self.marks.read().await.clone();
                        let margin = self.ledger.read().await.free_margin(&marks);
                        self.cycle(venue.as_ref(), margin).await;
                    }
                }
            }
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
    fn position_size(&self, symbol: &str) -> Decimal {
        self.positions.get(symbol).copied().unwrap_or(Decimal::ZERO)
    }
}

fn to_order(intent: &QueenIntent) -> OrderReq {
    OrderReq {
        symbol: intent.coin.clone().unwrap_or_default(),
        side: intent.side.unwrap_or(Side::Long),
        notional: intent.size_usd.unwrap_or(Decimal::ZERO),
        leverage: intent.leverage.unwrap_or(1.0),
        stop_px: intent.stop_px,
        take_profit_px: intent.take_profit_px,
        reduce_only: matches!(intent.action, Action::Close | Action::Trim),
    }
}
