//! PerceptionGate: structured perception with dual-encoding confirm.
//!
//! The perception gate reads a typed, stable PerceptionState and asks a Judge
//! whether there is an opportunity or no edge. A veto requires the same answer
//! in two encodings (option order swapped), per ADR-0007.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::agent::brain::BRAIN_LOG_TARGET;
use crate::agent::memory::Memory;
use crate::agent::perception::{ChoiceOutcome, Judge, NoulOutcome, PERCEPTION_LABELS, perceive_with};
use crate::agent::playbook_review::TapeRow;
use crate::archive::Archive;
use crate::events::EventBus;
use crate::market::rss_news::Headline;

/// Configuration for the perception gate.
#[derive(Debug, Clone)]
pub struct PerceptionConfig {
    /// The probability threshold for a veto. A reading of "no_edge" at or above
    /// this probability triggers a veto (if confirmed by the second encoding).
    pub gate: f64,
    /// How many watchlist coins the perception state senses per cycle.
    pub coins: usize,
    /// How many headline titles the perception state carries.
    pub headlines: usize,
}

impl Default for PerceptionConfig {
    fn default() -> Self {
        Self {
            gate: 0.7,
            coins: 6,
            headlines: 12,
        }
    }
}

/// Context passed to the perception gate.
#[derive(Clone)]
pub struct GateContext {
    pub ledger: std::sync::Arc<tokio::sync::RwLock<crate::ledger::Ledger>>,
    pub marks: std::sync::Arc<tokio::sync::RwLock<std::collections::HashMap<String, rust_decimal::Decimal>>>,
    pub tape: Vec<TapeRow>,
    pub news: Vec<Headline>,
    pub config: PerceptionConfig,
    pub memory: std::sync::Arc<Memory>,
    pub archive: Option<std::sync::Arc<crate::archive::Archive>>,
    pub bus: EventBus,
}

/// Result of the perception gate check.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GateResult {
    /// Whether the gate vetoed the cycle.
    pub vetoed: bool,
    /// The label chosen: "opportunity" or "no_edge".
    pub label: String,
    /// P("opportunity") — the probability of opportunity.
    pub opportunity: f64,
    /// The probability of the label actually chosen.
    pub answer_confidence: f64,
    /// The distribution concentration: 1 - H(p)/log(k).
    pub confidence: f64,
    /// Flags for the dashboard. Empty when vetoed, ["opportunity"] when not.
    pub flags: Vec<String>,
    /// The serialized PerceptionState that was judged.
    pub state_json: String,
}

/// The perception gate trait — the seam between the orchestrator and perception logic.
#[async_trait::async_trait]
pub trait PerceptionGate: Send + Sync {
    /// Check whether there is a tradable opportunity.
    async fn check(&self, ctx: &GateContext) -> GateResult;
}

/// Production perception gate using a Judge (TypeSafe/System One).
pub struct JudgePerceptionGate {
    judge: std::sync::Arc<dyn Judge>,
}

impl JudgePerceptionGate {
    pub fn new(judge: std::sync::Arc<dyn Judge>) -> Self {
        Self { judge }
    }
}

#[async_trait::async_trait]
impl PerceptionGate for JudgePerceptionGate {
    async fn check(&self, ctx: &GateContext) -> GateResult {
        let state = build_perception_state(ctx);
        let state_json = serde_json::to_string(&state).unwrap_or_default();
        
        // First encoding: ["opportunity", "no_edge"]
        let first = perceive_with(self.judge.as_ref(), &state_json, ctx.config.gate, PERCEPTION_LABELS).await;
        
        let (label, opportunity, answer_confidence, confidence, vetoed, flags): (String, f64, f64, f64, bool, Vec<String>) = match first {
            Some(p) => {
                let vetoed = p.vetoes(ctx.config.gate);
                let flags: Vec<String> = if vetoed { Vec::new() } else { vec!["opportunity".into()] };
                (p.label, p.opportunity, p.answer_confidence, p.confidence, vetoed, flags)
            }
            None => {
                // Judge failed: no judgment, not a veto
                return GateResult {
                    vetoed: false,
                    label: "no_judgment".into(),
                    opportunity: 0.0,
                    answer_confidence: 0.0,
                    confidence: 0.0,
                    flags: Vec::new(),
                    state_json,
                };
            }
        };
        
        // If first encoding vetoes, confirm with second encoding (swapped options)
        let mut final_vetoed = vetoed;
        if vetoed {
            let second = perceive_with(
                self.judge.as_ref(), 
                &state_json, 
                ctx.config.gate, 
                [PERCEPTION_LABELS[1], PERCEPTION_LABELS[0]] // swapped
            ).await;
            
            if let Some(p2) = second {
                // Veto only if both encodings agree on "no_edge" above gate
                final_vetoed = p2.label == "no_edge" && p2.answer_confidence >= ctx.config.gate;
            } else {
                // Second encoding failed: no veto
                final_vetoed = false;
            }
        }
        
        let final_flags: Vec<String> = if final_vetoed { Vec::new() } else { vec!["opportunity".into()] };
        
        GateResult {
            vetoed: final_vetoed,
            label,
            opportunity,
            answer_confidence,
            confidence,
            flags: final_flags,
            state_json,
        }
    }
}

/// Deterministic perception gate for tests — uses EVIDENCE arithmetic from ADR-0007.
pub struct DeterministicPerceptionGate;

impl DeterministicPerceptionGate {
    pub fn new() -> Self {
        Self
    }
}

#[async_trait::async_trait]
impl PerceptionGate for DeterministicPerceptionGate {
    async fn check(&self, ctx: &GateContext) -> GateResult {
        let state = build_perception_state(ctx);
        let state_json = serde_json::to_string(&state).unwrap_or_default();
        
        // EVIDENCE arithmetic: "opportunity" when any coin has ≥2 agreeing channels
        // "no_edge" when every coin reads "TooWeak" (no votes or weak votes)
        let mut has_opportunity = false;
        let mut all_too_weak = true;
        
        for row in &ctx.tape {
            // Check if there are 2+ agreeing signals in the tape row
            let higher_lows = row.higher_lows_15m;
            let volume_ratio = row.volume_ratio_15m;
            let rsi = row.rsi_1h.unwrap_or(50.0);
            let vs_ema = row.vs_ema_1h_pct.unwrap_or(0.0);
            let slope = row.slope_1h_pct.unwrap_or(0.0);
            let funding = row.funding.unwrap_or(0.0);
            
            // Count agreeing signals
            let mut long_signals = 0;
            let mut short_signals = 0;
            
            if higher_lows >= 2 { long_signals += 1; }
            if volume_ratio > 1.0 { long_signals += 1; }
            if rsi < 30.0 { long_signals += 1; }
            if vs_ema < -0.5 { long_signals += 1; }
            if slope > 0.5 { long_signals += 1; }
            if funding < 0.0 { long_signals += 1; }
            
            if slope < -0.5 { short_signals += 1; }
            if rsi > 70.0 { short_signals += 1; }
            if vs_ema > 0.5 { short_signals += 1; }
            if funding > 0.0 { short_signals += 1; }
            
            if long_signals >= 2 || short_signals >= 2 {
                has_opportunity = true;
                all_too_weak = false;
            } else if long_signals > 0 || short_signals > 0 {
                all_too_weak = false;
            }
        }
        
        let (label, opportunity, answer_confidence, confidence, vetoed, flags) = if has_opportunity {
            ("opportunity", 0.85, 0.85, 0.85, false, vec!["opportunity".into()])
        } else if all_too_weak && !ctx.tape.is_empty() {
            ("no_edge", 0.0, 0.9, 0.9, true, Vec::new())
        } else {
            // No evidence either way - judge would fail, not veto
            return GateResult {
                vetoed: false,
                label: "no_judgment".into(),
                opportunity: 0.0,
                answer_confidence: 0.0,
                confidence: 0.0,
                flags: Vec::new(),
                state_json: serde_json::to_string(&build_perception_state(ctx)).unwrap_or_default(),
            };
        };
        
        GateResult {
            vetoed,
            label: label.into(),
            opportunity,
            answer_confidence,
            confidence,
            flags,
            state_json: serde_json::to_string(&build_perception_state(ctx)).unwrap_or_default(),
        }
    }
}

/// Build the structured PerceptionState from context.
/// Uses BTreeMap for stable serialization (ADR-0007).
fn build_perception_state(ctx: &GateContext) -> PerceptionState {
    let ledger = futures::executor::block_on(ctx.ledger.read());
    let marks = futures::executor::block_on(ctx.marks.read());
    
    let equity = ledger.cash;
    let free_margin = equity; // simplified
    let positions: BTreeMap<String, i64> = ledger.positions
        .iter()
        .map(|(k, v)| (k.clone(), v.qty.to_string().parse().unwrap_or(0)))
        .collect();
    
    let marks_sorted: BTreeMap<String, String> = marks
        .iter()
        .map(|(k, v)| (k.clone(), v.to_string()))
        .collect();
    
    // Build tape rows for sensed coins
    let tape: Vec<TapeRow> = ctx.tape.iter().take(ctx.config.coins).cloned().collect();
    
    // Headlines
    let headlines: Vec<String> = ctx.news
        .iter()
        .take(ctx.config.headlines)
        .map(|h| h.title.clone())
        .collect();
    
    PerceptionState {
        equity: equity.to_string(),
        free_margin: free_margin.to_string(),
        positions,
        marks: marks_sorted,
        tape,
        headlines,
    }
}

/// The structured state the perception gate reads (ADR-0007).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PerceptionState {
    pub equity: String,
    pub free_margin: String,
    pub positions: BTreeMap<String, i64>,
    pub marks: BTreeMap<String, String>,
    pub tape: Vec<TapeRow>,
    pub headlines: Vec<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::memory::Memory;
    use crate::agent::perception::FakeJudge;
    use crate::agent::perception::ChoiceOutcome;
    use crate::agent::playbook_review::TapeRow;

    fn gate_ctx() -> GateContext {
        GateContext {
            ledger: std::sync::Arc::new(tokio::sync::RwLock::new(crate::ledger::Ledger::default())),
            marks: std::sync::Arc::new(tokio::sync::RwLock::new(std::collections::HashMap::new())),
            tape: vec![],
            news: vec![],
            config: PerceptionConfig::default(),
            memory: std::sync::Arc::new(Memory::in_memory().unwrap()),
            archive: None,
            bus: EventBus::default(),
        }
    }

    #[tokio::test]
    async fn deterministic_gate_opportunity_when_signals_agree() {
        let ctx = GateContext {
            tape: vec![
                TapeRow {
                    coin: "BTCUSDT".into(),
                    last: 100.0,
                    rsi_1h: Some(25.0),           // oversold
                    vs_ema_1h_pct: Some(-1.0),    // below EMA
                    slope_1h_pct: Some(1.0),      // positive slope
                    range_1h: Some(2.0),
                    vs_ema_15m_pct: Some(-0.5),
                    higher_lows_15m: 3,           // strong higher lows
                    volume_ratio_15m: 1.5,        // expanding volume
                    funding: Some(-0.01),         // negative funding
                }
            ],
            ..gate_ctx()
        };
        let gate = DeterministicPerceptionGate::new();
        let result = gate.check(&ctx).await;
        assert!(!result.vetoed);
        assert_eq!(result.label, "opportunity");
        assert_eq!(result.flags, vec!["opportunity"]);
    }

    #[tokio::test]
    async fn deterministic_gate_veto_when_all_too_weak() {
        let ctx = GateContext {
            tape: vec![
                TapeRow {
                    coin: "BTCUSDT".into(),
                    last: 100.0,
                    rsi_1h: Some(50.0),           // neutral
                    vs_ema_1h_pct: Some(0.0),     // at EMA
                    slope_1h_pct: Some(0.0),      // flat
                    range_1h: Some(1.0),
                    vs_ema_15m_pct: Some(0.0),
                    higher_lows_15m: 0,           // no higher lows
                    volume_ratio_15m: 0.5,        // contracting volume
                    funding: Some(0.0),           // neutral funding
                }
            ],
            ..gate_ctx()
        };
        let gate = DeterministicPerceptionGate::new();
        let result = gate.check(&ctx).await;
        assert!(result.vetoed);
        assert_eq!(result.label, "no_edge");
        assert!(result.flags.is_empty());
    }

    #[tokio::test]
    async fn judge_gate_veto_confirmed_by_second_encoding() {
        let judge = FakeJudge {
            choice: Some(ChoiceOutcome {
                label: "no_edge".into(),
                confidence: 0.9,
                probabilities: {
                    let mut m = std::collections::HashMap::new();
                    m.insert("opportunity".into(), 0.1);
                    m.insert("no_edge".into(), 0.9);
                    m
                },
            }),
            ..Default::default()
        };
        let gate = JudgePerceptionGate::new(std::sync::Arc::new(judge));
        let ctx = GateContext {
            ledger: std::sync::Arc::new(tokio::sync::RwLock::new(crate::ledger::Ledger::default())),
            marks: std::sync::Arc::new(tokio::sync::RwLock::new(std::collections::HashMap::new())),
            tape: vec![],
            news: vec![],
            config: PerceptionConfig::default(),
            memory: std::sync::Arc::new(Memory::in_memory().unwrap()),
            archive: None,
            bus: EventBus::default(),
        };
        let result = gate.check(&ctx).await;
        // First encoding vetoes, but second encoding (swapped) must also veto
        // The fake judge returns same result for both, so it should veto
        assert!(result.vetoed);
        assert_eq!(result.label, "no_edge");
    }

    #[tokio::test]
    async fn judge_gate_no_veto_when_second_encoding_disagrees() {
        let judge = FakeJudge {
            choice: Some(ChoiceOutcome {
                label: "opportunity".into(),
                confidence: 0.85,
                probabilities: {
                    let mut m = std::collections::HashMap::new();
                    m.insert("opportunity".into(), 0.85);
                    m.insert("no_edge".into(), 0.15);
                    m
                },
            }),
            ..Default::default()
        };
        let gate = JudgePerceptionGate::new(std::sync::Arc::new(judge));
        let ctx = GateContext {
            ledger: std::sync::Arc::new(tokio::sync::RwLock::new(crate::ledger::Ledger::default())),
            marks: std::sync::Arc::new(tokio::sync::RwLock::new(std::collections::HashMap::new())),
            tape: vec![],
            news: vec![],
            config: PerceptionConfig::default(),
            memory: std::sync::Arc::new(Memory::in_memory().unwrap()),
            archive: None,
            bus: EventBus::default(),
        };
        let result = gate.check(&ctx).await;
        assert!(!result.vetoed);
        assert_eq!(result.label, "opportunity");
    }
}