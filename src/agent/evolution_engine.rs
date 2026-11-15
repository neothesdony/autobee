//! EvolutionEngine: playbook evolution via shadow replay and promotion gate.
//!
//! The evolution engine manages the candidate playbook lifecycle:
//! cadence/supersedure triggers → proposal → shadow window → promotion gate → activation.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use rust_decimal::Decimal;

use crate::agent::evolution::{PromoMetrics, PromoteDecision, ShadowResult, ShadowWindow, build_promo_metrics, cadence_due, dropped_losing_edge, supersede_due};
use crate::agent::execution_engine::{ExecutionEngine, PaperExecutionEngine};
use crate::agent::memory::{Memory, Playbook, PlaybookError};
use crate::agent::promotion_gate::{PromotionGate, TwoDimensionalGate};
use crate::agent::types::{Action, EdgeClass, QueenDecision, QueenIntent};
use crate::archive::Archive;
use crate::events::EventBus;
use crate::ledger::Ledger;

/// Configuration for the evolution engine.
#[derive(Debug, Clone)]
pub struct EvolutionConfig {
    /// Closed trades needed before evolution path opens at all.
    pub evolve_min_trades: u64,
    /// Cadence: propose a new playbook every N closed trades.
    pub evolve_trades: usize,
    /// Shadow window size in decisions.
    pub shadow_trades: usize,
    /// Supersedure: Brier score threshold that forces a proposal.
    pub supersede_brier: f64,
    /// Minimum calibration samples for supersedure.
    pub supersede_min_samples: i64,
    /// How often to run review (seconds).
    pub review_secs: u64,
    /// Paper fee rate in basis points for shadow replay.
    pub sim_fee_bps: Decimal,
    /// Paper slippage per side in basis points for shadow replay.
    pub sim_slip_bps: Decimal,
}

impl Default for EvolutionConfig {
    fn default() -> Self {
        Self {
            evolve_min_trades: 10,
            evolve_trades: 50,
            shadow_trades: 25,
            supersede_brier: 0.35,
            supersede_min_samples: 5,
            review_secs: 3600,
            sim_fee_bps: Decimal::from(4),
            sim_slip_bps: Decimal::from(2),
        }
    }
}

/// Context passed to the evolution engine.
#[derive(Clone)]
pub struct EvolutionContext {
    pub memory: Arc<Memory>,
    pub execution_engine: Arc<dyn ExecutionEngine>,
    pub promotion_gate: Arc<dyn PromotionGate>,
    pub config: EvolutionConfig,
    pub bus: EventBus,
    pub archive: Option<Arc<Archive>>,
}

/// Result of an evolution cycle.
#[derive(Debug, Clone, Default)]
pub struct EvolutionOutcome {
    pub proposed: Option<PlaybookProposal>,
    pub promoted: Option<PromotionEvent>,
    pub window_closed: bool,
    pub shadow_window: Option<ShadowWindow>,
}

/// A proposed playbook awaiting shadow window completion.
#[derive(Debug, Clone)]
pub struct PlaybookProposal {
    pub version: i64,
    pub body: String,
    pub reason: String,
    pub evidence_trade_ids: Vec<String>,
    pub created_at: i64,
}

/// A promotion event that was activated.
#[derive(Debug, Clone)]
pub struct PromotionEvent {
    pub version: i64,
    pub actor: String, // "code" or "owner"
    pub created_at: i64,
}

/// The evolution engine trait — the seam between the orchestrator and evolution logic.
#[async_trait::async_trait]
pub trait EvolutionEngine: Send + Sync {
    /// Run one evolution cycle: check cadence, maybe propose, record shadow, maybe promote.
    async fn maybe_evolve(&self, ctx: &EvolutionContext) -> EvolutionOutcome;
}

/// Production evolution engine.
pub struct EvolutionEngineImpl {
    last_evolved: std::sync::atomic::AtomicU64,
    last_due_notified: std::sync::atomic::AtomicU64,
}

impl EvolutionEngineImpl {
    pub fn new() -> Self {
        Self {
            last_evolved: std::sync::atomic::AtomicU64::new(0),
            last_due_notified: std::sync::atomic::AtomicU64::new(0),
        }
    }
}

#[async_trait::async_trait]
impl EvolutionEngine for EvolutionEngineImpl {
    async fn maybe_evolve(&self, ctx: &EvolutionContext) -> EvolutionOutcome {
        let mut outcome = EvolutionOutcome::default();
        
        // Get current closed trade count
        let closed = ctx.memory.closed_count().unwrap_or(0) as u64;
        
        // Check if evolution is due (cadence or supersedure)
        let due = evolution_due(
            closed,
            ctx.config.evolve_trades,
            ctx.config.evolve_min_trades,
            ctx.config.supersede_brier,
            ctx.config.supersede_min_samples,
        );
        
        if !due {
            return outcome;
        }
        
        // Get current active playbook
        let current = match ctx.memory.current_playbook() {
            Ok(p) => p,
            Err(_) => return outcome,
        };
        
        // Get candidate playbook (if any)
        let candidate = match ctx.memory.latest_inactive_queen_playbook() {
            Ok(Some(p)) => Some(p),
            Ok(None) => None,
            Err(_) => None,
        };
        
        // If no candidate, try to propose one
        if candidate.is_none() {
            if let Some(proposal) = propose_playbook(ctx).await {
                outcome.proposed = Some(proposal);
            }
            return outcome;
        }
        
        let candidate = candidate.unwrap();
        
        // Candidate exists - record shadow window data
        let shadow_window = record_shadow_data(ctx, &candidate, &current).await;
        outcome.shadow_window = Some(shadow_window.clone());
        
        // Check if shadow window is full
        if !shadow_window.is_full() {
            return outcome;
        }
        
        // Evaluate the shadow window
        let (live_result, cand_result) = shadow_window.evaluate(ctx.config.sim_fee_bps);
        
        // Candidate that never trades cannot win
        if cand_result.trades == 0 {
            // Clear shadow and leave candidate inactive
            ctx.memory.save_shadow(None).ok();
            return outcome;
        }
        
        // Build promotion metrics
        let metrics = build_promo_metrics(&live_result, &cand_result);
        
        // Promotion gate decision
        match ctx.promotion_gate.decide(&metrics) {
            PromoteDecision::Promote => {
                // Activate the candidate
                let version = cand_result.version as i64;
                if let Err(e) = ctx.memory.activate_playbook(version, "code", "promoted by evolution gate") {
                    tracing::error!("failed to activate playbook: {}", e);
                    return outcome;
                }
                
                outcome.promoted = Some(PromotionEvent {
                    version,
                    actor: "code".into(),
                    created_at: chrono::Utc::now().timestamp(),
                });
                
                // Clear shadow window
                ctx.memory.save_shadow(None).ok();
                outcome.window_closed = true;
                
                // Notify
                ctx.bus.publish("promotion", serde_json::json!({
                    "version": cand_result.version,
                    "actor": "code",
                    "expectancy": metrics.candidate_expectancy.to_string(),
                }));
            }
            PromoteDecision::Discard => {
                // Leave candidate inactive, clear shadow
                ctx.memory.save_shadow(None).ok();
                outcome.window_closed = true;
            }
        }
        
        outcome
    }
}

/// Check if evolution is due (cadence or supersedure).
fn evolution_due(
    closed: u64,
    evolve_trades: usize,
    evolve_min_trades: u64,
    supersede_brier: f64,
    supersede_min_samples: i64,
) -> bool {
    // Cadence due
    let cadence_due = cadence_due(closed, evolve_trades, evolve_min_trades);
    
    // Supersedure due - would need actual brier/samples from memory
    // For now, just check cadence
    let supersede_due = supersede_due(0.0, supersede_brier, 0, supersede_min_samples);
    
    cadence_due || supersede_due
}

/// Propose a new playbook via the Queen.
async fn propose_playbook(ctx: &EvolutionContext) -> Option<PlaybookProposal> {
    // The Queen proposes via DecisionMaker::propose_playbook
    // This is a placeholder - actual proposal happens in QueenLoop
    None
}

/// Record shadow window data for the candidate.
async fn record_shadow_data(
    ctx: &EvolutionContext,
    candidate: &Playbook,
    current: &Playbook,
) -> ShadowWindow {
    // Load existing shadow window or create new
    let mut shadow = ctx.memory.load_shadow().unwrap_or_else(|| {
        ShadowWindow::new(
            candidate.version,
            candidate.body.clone(),
            ctx.config.shadow_trades,
        )
        .with_fee_bps(ctx.config.sim_fee_bps)
        .with_slip_bps(ctx.config.sim_slip_bps)
    });
    
    // The actual recording happens in QueenLoop during the cycle
    // This just ensures the window exists
    shadow
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::memory::Memory;
    use crate::agent::reconciler::NoOpReconciler;
    use crate::agent::promotion_gate::TwoDimensionalGate;
    use crate::exchange::types::{Executor, Fill, OrderReq, ExchangeError, VenueAccount, VenueFill, Side};
    use crate::ledger::Ledger;
    use async_trait::async_trait;
    use std::sync::{Arc, Mutex};

    /// A no-op executor for tests.
    struct NoopExec;
    
    #[async_trait]
    impl Executor for NoopExec {
        async fn place(&self, _req: OrderReq) -> Result<Fill, ExchangeError> {
            Err(ExchangeError::Other("no orders".into()))
        }
        fn has_venue(&self) -> bool { false }
        async fn account(&self) -> Result<Option<VenueAccount>, ExchangeError> { Ok(None) }
        async fn last_fill(&self, _symbol: &str) -> Result<Option<VenueFill>, ExchangeError> { Ok(None) }
        async fn sync_protection(&self, _symbol: &str, _side: Side, _qty: Decimal, _stop_px: Option<Decimal>, _take_profit_px: Option<Decimal>) -> Result<(), ExchangeError> { Ok(()) }
        async fn funding_since(&self, _since: i64) -> Result<Decimal, ExchangeError> { Ok(Decimal::ZERO) }
    }

    #[tokio::test]
    async fn evolution_engine_basic() {
        let memory = Arc::new(Memory::in_memory().unwrap());
        
        // Save a current playbook with valid body
        let valid_body = r#"
## edge_thesis
Test thesis

## risk_model
Test risk model

## selection
Test selection

## invalidation
Test invalidation

## tool_preferences
Test tools
"#;
        memory.save_playbook_version(&Playbook {
            version: 1,
            body: valid_body.into(),
            reason: "initial".into(),
            created: chrono::Utc::now().timestamp(),
            active: true,
        }).unwrap();
        
        let ctx = EvolutionContext {
            memory: memory.clone(),
            execution_engine: Arc::new(crate::agent::execution_engine::PaperExecutionEngine::new(
                Decimal::from(4), Decimal::from(2)
            )),
            promotion_gate: Arc::new(crate::agent::promotion_gate::TwoDimensionalGate),
            config: EvolutionConfig::default(),
            bus: EventBus::default(),
            archive: None,
        };
        
        let engine = EvolutionEngineImpl::new();
        let outcome = engine.maybe_evolve(&ctx).await;
        
        // No candidate, no proposal (placeholder returns None)
        assert!(outcome.proposed.is_none());
        assert!(outcome.promoted.is_none());
    }
}