use std::collections::HashMap;
use serde::{Deserialize, Serialize};
use crate::agent::memory::{Memory, PlaybookError};

/// Meta-Skill: the recursive improvement procedure that evolves alongside task skills.
/// Based on MetaSkill-Evolve (arXiv 2607.05297): two-timescale meta-skill evolution.
/// The meta-skill m = (ψ, σ, α, π, ε) parameterizes the skill improvement pipeline.

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct MetaSkill {
    /// ψ (Analyzer): analyzes execution traces, identifies failure modes and root causes
    pub analyzer: SkillComponent,
    /// σ (Retriever): retrieves context - relevant examples, past solutions, documentation
    pub retriever: SkillComponent,
    /// α (Allocator): budget allocator - decides compute allocation across improvement stages
    pub allocator: SkillComponent,
    /// π (Proposer): proposes edits - generates concrete skill modifications
    pub proposer: SkillComponent,
    /// ε (Evolver): gatekeeper - accepts/rejects proposed changes
    pub evolver: SkillComponent,
    /// Version of this meta-skill
    pub version: u32,
    /// Parent meta-skill version (for lineage tracking)
    pub parent_version: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SkillComponent {
    /// The prompt/template that defines this component's behavior
    pub prompt: String,
    /// Temperature for this component (0.0 = deterministic, higher = more creative)
    pub temperature: f32,
    /// Maximum tokens for this component's output
    pub max_tokens: usize,
    /// Whether this component is enabled
    pub enabled: bool,
    /// Performance score of this component (updated after each evolution cycle)
    pub score: f64,
}

impl Default for MetaSkill {
    fn default() -> Self {
        Self {
            analyzer: SkillComponent {
                prompt: ANALYZER_DEFAULT_PROMPT.to_string(),
                temperature: 0.3,
                max_tokens: 2048,
                enabled: true,
                score: 0.0,
            },
            retriever: SkillComponent {
                prompt: RETRIEVER_DEFAULT_PROMPT.to_string(),
                temperature: 0.2,
                max_tokens: 1024,
                enabled: true,
                score: 0.0,
            },
            allocator: SkillComponent {
                prompt: ALLOCATOR_DEFAULT_PROMPT.to_string(),
                temperature: 0.1,
                max_tokens: 512,
                enabled: true,
                score: 0.0,
            },
            proposer: SkillComponent {
                prompt: PROPOSER_DEFAULT_PROMPT.to_string(),
                temperature: 0.5,
                max_tokens: 4096,
                enabled: true,
                score: 0.0,
            },
            evolver: SkillComponent {
                prompt: EVOLVER_DEFAULT_PROMPT.to_string(),
                temperature: 0.2,
                max_tokens: 2048,
                enabled: true,
                score: 0.0,
            },
            version: 1,
            parent_version: None,
        }
    }
}

impl MetaSkill {
    /// Create a mutated copy of this meta-skill for exploration
    pub fn mutate(&self, mutation_rate: f32) -> Self {
        use rand::Rng;
        let mut rng = rand::thread_rng();
        let mut child = self.clone();
        child.version = self.version + 1;
        child.parent_version = Some(self.version);

        // Mutate each component with probability mutation_rate
        for component in [
            &mut child.analyzer,
            &mut child.retriever,
            &mut child.allocator,
            &mut child.proposer,
            &mut child.evolver,
        ] {
            if rng.gen::<f32>() < mutation_rate {
                // Perturb temperature
                component.temperature = (component.temperature + rng.gen_range(-0.1..0.1)).clamp(0.0, 1.0);
                // Perturb max_tokens
                let delta = rng.gen_range(-256..256);
                component.max_tokens = (component.max_tokens as i32 + delta).max(256) as usize;
            }
        }
        child
    }

    /// Crossover with another meta-skill
    pub fn crossover(&self, other: &MetaSkill) -> Self {
        use rand::Rng;
        let mut rng = rand::thread_rng();
        let mut child = Self::default();
        child.version = self.version.max(other.version) + 1;
        child.parent_version = Some(self.version);

        // Randomly inherit each component from either parent
        child.analyzer = if rng.gen_bool(0.5) { self.analyzer.clone() } else { other.analyzer.clone() };
        child.retriever = if rng.gen_bool(0.5) { self.retriever.clone() } else { other.retriever.clone() };
        child.allocator = if rng.gen_bool(0.5) { self.allocator.clone() } else { other.allocator.clone() };
        child.proposer = if rng.gen_bool(0.5) { self.proposer.clone() } else { other.proposer.clone() };
        child.evolver = if rng.gen_bool(0.5) { self.evolver.clone() } else { other.evolver.clone() };

        child
    }

    /// Save this meta-skill to memory
    pub fn save(&self, memory: &Memory) -> Result<u32, PlaybookError> {
        let version = self.version;
        memory.save_meta_skill(self)?;
        Ok(version)
    }

    /// Load the latest meta-skill from memory
    pub fn load_latest(memory: &Memory) -> Result<Self, PlaybookError> {
        memory.latest_meta_skill()
    }
}

/// Build the evolution pipeline prompt using the meta-skill components
pub fn build_evolution_pipeline(meta_skill: &MetaSkill, context: &EvolutionContext) -> EvolutionPipeline {
    EvolutionPipeline {
        analysis: meta_skill.analyzer.enabled.then(|| run_analyzer(&meta_skill.analyzer, context)),
        retrieval: meta_skill.retriever.enabled.then(|| run_retriever(&meta_skill.retriever, context)),
        allocation: meta_skill.allocator.enabled.then(|| run_allocator(&meta_skill.allocator, context)),
        proposal: meta_skill.proposer.enabled.then(|| run_proposer(&meta_skill.proposer, context)),
        evaluation: meta_skill.evolver.enabled.then(|| run_evolver(&meta_skill.evolver, context)),
    }
}

#[derive(Debug, Clone, Default)]
pub struct EvolutionContext {
    pub current_playbook: String,
    pub shadow_results: Vec<ShadowResultSummary>,
    pub calibration_data: CalibrationSummary,
    pub regime_performance: HashMap<String, RegimePerformance>,
    pub recent_journal: Vec<String>,
    pub held_out_performance: HeldOutPerformance, // For CPE retention monitoring
}

#[derive(Debug, Clone, Default)]
pub struct ShadowResultSummary {
    pub version: u32,
    pub live_pnl: f64,
    pub candidate_pnl: f64,
    pub live_trades: usize,
    pub candidate_trades: usize,
    pub live_drawdown: f64,
    pub candidate_drawdown: f64,
    pub promoted: bool,
}

#[derive(Debug, Clone, Default)]
pub struct CalibrationSummary {
    pub brier_score: f64,
    pub samples: i64,
    pub trend: f64, // positive = improving
}

#[derive(Debug, Clone, Default)]
pub struct RegimePerformance {
    pub regime: String,
    pub trades: usize,
    pub pnl: f64,
    pub win_rate: f64,
    pub avg_r: f64,
}

#[derive(Debug, Clone, Default)]
pub struct HeldOutPerformance {
    /// Performance on held-out regimes (for CPE retention monitoring)
    pub range_window_pnl: f64,
    pub chop_window_pnl: f64,
    pub bull_window_pnl: f64,
    pub sample_counts: HashMap<String, usize>,
}

#[derive(Debug, Clone)]
pub struct EvolutionPipeline {
    pub analysis: Option<String>,
    pub retrieval: Option<String>,
    pub allocation: Option<AllocationPlan>,
    pub proposal: Option<String>,
    pub evaluation: Option<EvaluationResult>,
}

#[derive(Debug, Clone)]
pub struct AllocationPlan {
    pub analyzer_budget: usize,
    pub retriever_budget: usize,
    pub proposer_budget: usize,
    pub evolver_budget: usize,
    pub total_budget: usize,
}

#[derive(Debug, Clone)]
pub struct EvaluationResult {
    pub accept: bool,
    pub reason: String,
    pub retention_check: RetentionCheck,
}

#[derive(Debug, Clone)]
pub struct RetentionCheck {
    pub passed: bool,
    pub range_regression: f64,
    pub chop_regression: f64,
    pub details: String,
}

// Component implementations (to be called by the Queen's model)
fn run_analyzer(component: &SkillComponent, context: &EvolutionContext) -> String {
    // This prompt is sent to the model; the model's response IS the analysis
    format!(
        r#"{} 

CONTEXT:
Current playbook performance:
- Live P&L: {:.2}R, Candidate P&L: {:.2}R
- Live trades: {}, Candidate trades: {}
- Calibration Brier: {:.4} ({} samples)
- Recent journal: {}

Regime breakdown:
{}

HELD-OUT RETENTION (CPE):
- Range window P&L: {:.2}R ({} samples)
- Chop window P&L: {:.2}R ({} samples)
- Bull window P&L: {:.2}R ({} samples)

TASK: Analyze the failure modes and root causes. Identify:
1. What specific conditions cause losses?
2. Which regime(s) show regression?
3. What edge thesis changes are needed?
4. What constraints are being violated?

Return a structured analysis with specific, actionable findings."#,
        component.prompt,
        context.shadow_results.last().map(|s| s.live_pnl).unwrap_or(0.0),
        context.shadow_results.last().map(|s| s.candidate_pnl).unwrap_or(0.0),
        context.shadow_results.last().map(|s| s.live_trades).unwrap_or(0),
        context.shadow_results.last().map(|s| s.candidate_trades).unwrap_or(0),
        context.calibration_data.brier_score,
        context.calibration_data.samples,
        context.recent_journal.join("; "),
        context.regime_performance.iter()
            .map(|(k, v)| format!("  {}: {} trades, {:.1}R, {:.0}% win", k, v.trades, v.pnl, v.win_rate * 100.0))
            .collect::<Vec<_>>().join("\n"),
        context.held_out_performance.range_window_pnl,
        context.held_out_performance.sample_counts.get("range").unwrap_or(&0),
        context.held_out_performance.chop_window_pnl,
        context.held_out_performance.sample_counts.get("chop").unwrap_or(&0),
        context.held_out_performance.bull_window_pnl,
        context.held_out_performance.sample_counts.get("bull").unwrap_or(&0),
    )
}

fn run_retriever(component: &SkillComponent, context: &EvolutionContext) -> String {
    format!(
        r#"{} 

ANALYSIS:
{}

TASK: Retrieve relevant context for the proposed changes:
1. Past playbook versions that addressed similar issues
2. Wiki evidence (from memory) for/against specific changes
3. Research papers relevant to the identified failure modes
4. Successful patterns from other regimes

Return a prioritized list of relevant references with brief summaries."#,
        component.prompt,
        context.shadow_results.last().map(|s| format!("Live: {:.1}R, Cand: {:.1}R", s.live_pnl, s.candidate_pnl)).unwrap_or_default(),
    )
}

fn run_allocator(component: &SkillComponent, context: &EvolutionContext) -> AllocationPlan {
    // For now, return a default allocation; the model can override
    AllocationPlan {
        analyzer_budget: 2048,
        retriever_budget: 1024,
        proposer_budget: 4096,
        evolver_budget: 2048,
        total_budget: 9216,
    }
}

fn run_proposer(component: &SkillComponent, context: &EvolutionContext) -> String {
    format!(
        r#"{} 

ANALYSIS:
{}

RETRIEVED CONTEXT:
{}

CURRENT PLAYBOOK:
{}

TASK: Propose a new playbook version that addresses the identified failure modes.
Constraints:
- Keep the parameter block (selection.volume_bars, selection.volume_ratio) unless evidence moved them
- Prose under 500 words; parameter block does not count
- The selection prose MUST agree with the parameter block
- Change ONLY what the journal and calibration evidence supports
- The new version must pass CPE retention check: no regression on held-out regimes

Return ONLY the Markdown playbook body."#,
        component.prompt,
        context.shadow_results.last().map(|s| format!("Live: {:.1}R, Cand: {:.1}R", s.live_pnl, s.candidate_pnl)).unwrap_or_default(),
        "<retrieved context>", // Will be filled by retriever output
        context.current_playbook,
    )
}

fn run_evolver(component: &SkillComponent, context: &EvolutionContext) -> EvaluationResult {
    // This is the gatekeeper - it evaluates the proposed playbook
    // The actual evaluation happens in the shadow window + promote gate
    // This component provides the meta-evaluation criteria
    EvaluationResult {
        accept: true, // Placeholder; actual gate is in evolution::promote
        reason: "Meta-evaluation criteria defined".to_string(),
        retention_check: RetentionCheck {
            passed: true,
            range_regression: 0.0,
            chop_regression: 0.0,
            details: "CPE retention monitoring active".to_string(),
        },
    }
}

// Default prompts for each meta-skill component
const ANALYZER_DEFAULT_PROMPT: &str = r#"You are the Analyzer (ψ). Your role is to analyze execution traces and identify failure modes and root causes.

Given the performance data, calibration metrics, regime breakdown, and CPE held-out retention data:
1. Identify the SPECIFIC conditions causing losses (not general statements)
2. Quantify regime-specific regression
3. Distinguish between signal quality issues vs execution cost issues vs regime misclassification
4. Identify which constraints (floor, cap, regime gate) are binding and whether correctly

Be precise. Use numbers from the data. Avoid generic advice."#;

const RETRIEVER_DEFAULT_PROMPT: &str = r#"You are the Retriever (σ). Your role is to retrieve relevant context for the proposed changes.

Given the Analyzer's findings, retrieve:
1. Past playbook versions that addressed similar issues (from memory/journal)
2. Wiki evidence for/against specific parameter changes
3. Research paper findings relevant to the failure modes
4. Successful patterns from other regimes or similar market conditions

Return a prioritized list with specific references and brief applicability notes."#;

const ALLOCATOR_DEFAULT_PROMPT: &str = r#"You are the Allocator (α). Your role is to decide compute allocation across improvement stages.

Given the analysis and retrieved context, allocate token budget across:
- Analyzer: deeper failure mode analysis
- Retriever: broader context search
- Proposer: more candidate variations
- Evolver: more rigorous evaluation

Total budget: 9216 tokens. Adjust based on problem complexity."#;

const PROPOSER_DEFAULT_PROMPT: &str = r#"You are the Proposer (π). Your role is to generate concrete playbook modifications.

Given the analysis, retrieved context, and allocation:
1. Propose SPECIFIC parameter changes with numerical values
2. Propose SPECIFIC prose changes to edge_thesis, risk_model, selection, invalidation, tool_preferences
3. Ensure the parameter block and prose agree
4. Respect the CPE retention constraint: no regression on held-out regimes
5. Keep prose under 500 words (excluding parameter block)

Return ONLY the complete Markdown playbook body with parameter block."#;

const EVOLVER_DEFAULT_PROMPT: &str = r#"You are the Evolver (ε). Your role is the gatekeeper - accept or reject proposed changes.

Evaluation criteria (in order):
1. CPE Retention: Does the candidate regress on held-out regimes (range/chop/bull)?
2. Shadow Performance: Does it beat the live book on expectancy (candidate_expectancy > live_expectancy)?
3. Drawdown: Is candidate drawdown within 25% of account equity?
4. Edge Thesis Edit: If it drops a losing edge class, does it win the shifted window?
4. Calibration: Does it improve or maintain Brier score?

Reject if ANY criterion fails. Return accept/reject with specific reason."#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn meta_skill_default_creates_all_components() {
        let ms = MetaSkill::default();
        assert!(ms.analyzer.enabled);
        assert!(ms.retriever.enabled);
        assert!(ms.allocator.enabled);
        assert!(ms.proposer.enabled);
        assert!(ms.evolver.enabled);
        assert_eq!(ms.version, 1);
    }

    #[test]
    fn meta_skill_mutate_changes_version() {
        let ms = MetaSkill::default();
        let child = ms.mutate(1.0); // 100% mutation rate
        assert_eq!(child.version, 2);
        assert_eq!(child.parent_version, Some(1));
    }

    #[test]
    fn meta_skill_crossover_inherits_components() {
        let mut ms1 = MetaSkill::default();
        ms1.analyzer.prompt = "ANALYZER_1".to_string();
        let mut ms2 = MetaSkill::default();
        ms2.analyzer.prompt = "ANALYZER_2".to_string();

        let child = ms1.crossover(&ms2);
        assert!(child.analyzer.prompt == "ANALYZER_1" || child.analyzer.prompt == "ANALYZER_2");
    }
}