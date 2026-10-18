use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use rust_decimal::Decimal;
use tokio::sync::RwLock;
use tokio_util::sync::CancellationToken;

use crate::agent::memory::Memory;
use crate::agent::tools::ToolCtx;
use crate::agent::types::{Action, QueenDecision, QueenIntent};
use crate::agent::validate::{MarginView, VenueView, check_decision, physical_validate};
use crate::events::EventBus;
use crate::exchange::types::{Executor, MarketApi, OrderReq, Side};
use crate::ledger::Ledger;
use crate::snapshot::Snapshot;

#[async_trait]
pub trait DecisionMaker: Send + Sync {
    async fn decide(&self, ctx: &ToolCtx<'_>) -> QueenDecision;
}

#[derive(Debug, Clone)]
pub struct LoopConfig {
    pub agent_enabled: bool,
    pub max_positions: usize,
}

impl Default for LoopConfig {
    fn default() -> Self {
        Self {
            agent_enabled: true,
            max_positions: 10,
        }
    }
}

pub struct QueenLoop {
    pub memory: Arc<Memory>,
    pub ledger: Arc<RwLock<Ledger>>,
    pub marks: Arc<RwLock<HashMap<String, Decimal>>>,
    pub market: Option<Arc<dyn MarketApi>>,
    pub venue: Option<Arc<dyn VenueView>>,
    pub exec: Arc<dyn Executor>,
    pub bus: EventBus,
    pub snapshot: Arc<RwLock<Snapshot>>,
    pub cfg: LoopConfig,
    pub maker: Box<dyn DecisionMaker>,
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
            exec,
            bus: EventBus::default(),
            snapshot: Arc::new(RwLock::new(snapshot)),
            cfg,
            maker,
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

    /// One think cycle: decide → validate → persist → execute.
    pub async fn cycle(&self, venue: &dyn VenueView, margin: Decimal) -> QueenDecision {
        if !self.cfg.agent_enabled {
            return QueenDecision::hold("agent disabled");
        }

        let marks = self.marks.read().await.clone();
        let decision = {
            let ledger = self.ledger.read().await;
            let ctx = ToolCtx {
                memory: &self.memory,
                market: self.market.as_deref(),
                executor: Some(&*self.exec),
                ledger: &ledger,
                marks: &marks,
                worker: false,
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
        let mut open_count = self.ledger.read().await.positions.len();

        for intent in &decision.actions {
            let view = FixedMargin(remaining);
            match physical_validate(
                intent.clone(),
                venue,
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

        self.bus.publish(
            "thought",
            serde_json::json!({ "rationale": decision.rationale }),
        );
        self.refresh_snapshot().await;
        decision
    }

    pub async fn refresh_snapshot(&self) {
        let marks = self.marks.read().await.clone();
        let ledger = self.ledger.read().await;
        *self.snapshot.write().await = Snapshot::from_ledger(&ledger, marks);
    }

    /// Event-driven runner. In v1 the review timer is the only wired trigger;
    /// candle/move/funding/news triggers are evaluated by the market layer.
    pub async fn run(self: Arc<Self>, shutdown: CancellationToken) {
        if !self.cfg.agent_enabled {
            return;
        }
        let mut tick = tokio::time::interval(std::time::Duration::from_secs(60));
        loop {
            tokio::select! {
                () = shutdown.cancelled() => break,
                _ = tick.tick() => {
                    if let Some(venue) = self.venue.clone() {
                        let marks = self.marks.read().await.clone();
                        let margin = self.ledger.read().await.free_margin(&marks);
                        self.cycle(venue.as_ref(), margin).await;
                    } else {
                        self.bus.publish("review_due", serde_json::json!({}));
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
