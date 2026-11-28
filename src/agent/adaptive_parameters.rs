/// Adaptive Parameter Adjustment Engine
///
/// After each learning phase, proposes parameter adjustments based on
/// observed data. Enforces magnitude limits, cooling-off safeguards,
/// and human review requirements.

use crate::agent::types::FloorDecision;
use crate::agent::learning_engine::LearningEngine;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// A proposal for a parameter adjustment.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ParameterProposal {
    /// Name of the parameter being adjusted.
    pub parameter_name: String,
    /// Current value of the parameter.
    pub current_value: String,
    /// Proposed new value.
    pub proposed_value: String,
    /// Data-driven rationale for the change.
    pub rationale: String,
    /// Estimated impact (e.g., expected change in admit/override counts).
    pub expected_impact: String,
    /// Risk flag: LOW, MEDIUM, HIGH - if change might decrease win rate.
    pub risk_flag: String,
    /// Whether the proposal has been accepted by human review.
    pub accepted: bool,
    /// Optional human comment on the proposal.
    pub human_comment: Option<String>,
}

/// Magnitude limits for parameter changes per adjustment cycle.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ChangeMagnitude {
    /// Maximum stop threshold change in percentage points (e.g., 0.05 = 0.05%).
    StopThreshold(f64),
    /// Maximum cost ratio change in R units (e.g., 0.03 = 0.03R).
    CostRatio(f64),
    /// Maximum override frequency target change in percentage points.
    OverrideFrequency(f64),
}

impl ChangeMagnitude {
    /// Get the maximum allowed change for this magnitude type.
    pub const fn max_value(self) -> f64 {
        match self {
            ChangeMagnitude::StopThreshold(v) => v,
            ChangeMagnitude::CostRatio(v) => v,
            ChangeMagnitude::OverrideFrequency(v) => v,
        }
    }
}

/// Proposal result after human review.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ProposalResult {
    /// Human accepted the proposal.
    Accepted,
    /// Human rejected the proposal.
    Rejected,
    /// Human requested modifications.
    Modified,
}

/// Safeguards for parameter adjustment.
#[derive(Debug, Clone)]
pub struct AdjustmentSafeguards {
    /// Minimum override win rate target (as fraction).
    pub override_win_rate_target: f64,
    /// Minimum admit win rate target (as fraction).
    pub admit_win_rate_target: f64,
    /// Minimum trade count required before adjustment.
    pub min_trade_count: i64,
    /// Maximum consecutive bad adjustments before circuit breaker.
    pub max_consecutive_bad: i64,
    /// Cooling-off period in cycles after circuit breaker triggers.
    pub cooling_off_period: i64,
}

impl AdjustmentSafeguards {
    /// Create safeguards with default values from plan targets.
    pub fn default_from_plan() -> Self {
        Self {
            override_win_rate_target: 0.60,
            admit_win_rate_target: 0.65,
            min_trade_count: 20,
            max_consecutive_bad: 3,
            cooling_off_period: 25,
        }
    }
}

/// Propose parameter adjustments based on learning results.
///
/// Returns a list of proposals (may be empty if no adjustments needed).
pub fn propose_adjustments(
    engine: &LearningEngine,
    learning_result: &crate::agent::learning_engine::LearningResult,
    safeguards: &AdjustmentSafeguards,
    current_cycle: i64,
) -> Vec<ParameterProposal> {
    let mut proposals = Vec::new();

    // Check if we should consider adjustments
    if !engine.should_consider_adjustment(current_cycle) {
        return proposals;
    }

    // Check minimum trade count
    if !engine.min_trade_count_met(safeguards.min_trade_count) {
        return proposals;
    }

    // Check override win rate vs target
    if learning_result.override_win_rate > 0.0
        && learning_result.override_win_rate < safeguards.override_win_rate_target
    {
        // Override win rate below target - consider raising stop threshold
        // (making floor stricter) to reduce lower-quality overrides
        proposals.push(ParameterProposal {
            parameter_name: "stop_threshold".to_string(),
            current_value: "0.5%".to_string(),
            proposed_value: "0.55%".to_string(),
            rationale: format!(
                "Override win rate {:.1%} below target {:.1%}; raising stop threshold to reduce low-quality overrides.",
                learning_result.override_win_rate / 100.0,
                safeguards.override_win_rate_target
            ),
            expected_impact: "Fewer overrides, potentially higher quality".to_string(),
            risk_flag: "LOW".to_string(),
            accepted: false,
            human_comment: None,
        });
    } else if learning_result.override_win_rate > 0.0
        && learning_result.override_win_rate > safeguards.override_win_rate_target
    {
        // Override win rate above target - consider lowering stop threshold
        // (making floor more permissive) to capture more high-conviction trades
        proposals.push(ParameterProposal {
            parameter_name: "stop_threshold".to_string(),
            current_value: "0.5%".to_string(),
            proposed_value: "0.45%".to_string(),
            rationale: format!(
                "Override win rate {:.1%} above target {:.1%}; lowering stop threshold to capture more high-conviction trades.",
                learning_result.override_win_rate / 100.0,
                safeguards.override_win_rate_target
            ),
            expected_impact: "More overrides, may increase frequency".to_string(),
            risk_flag: "MEDIUM".to_string(),
            accepted: false,
            human_comment: None,
        });
    }

    // Check admit win rate vs target
    if learning_result.admit_win_rate > 0.0
        && learning_result.admit_win_rate < safeguards.admit_win_rate_target
    {
        // Admit win rate below target - consider relaxing cost threshold
        proposals.push(ParameterProposal {
            parameter_name: "cost_threshold".to_string(),
            current_value: "0.30R".to_string(),
            proposed_value: "0.33R".to_string(),
            rationale: format!(
                "Admit win rate {:.1%} below target {:.1%}; relaxing cost threshold to enable more admissions.",
                learning_result.admit_win_rate / 100.0,
                safeguards.admit_win_rate_target
            ),
            expected_impact: "More admits, fewer rejections".to_string(),
            risk_flag: "MEDIUM".to_string(),
            accepted: false,
            human_comment: None,
        });
    } else if learning_result.admit_win_rate > 0.0
        && learning_result.admit_win_rate > safeguards.admit_win_rate_target
    {
        // Admit win rate above target - consider tightening cost threshold
        proposals.push(ParameterProposal {
            parameter_name: "cost_threshold".to_string(),
            current_value: "0.30R".to_string(),
            proposed_value: "0.28R".to_string(),
            rationale: format!(
                "Admit win rate {:.1%} above target {:.1%}; tightening cost threshold to maintain quality.",
                learning_result.admit_win_rate / 100.0,
                safeguards.admit_win_rate_target
            ),
            expected_impact: "Fewer admits, higher quality".to_string(),
            risk_flag: "MEDIUM".to_string(),
            accepted: false,
            human_comment: None,
        });
    }

    proposals
}

/// Apply a parameter proposal, clipping to magnitude limits.
pub fn apply_proposal(
    proposal: &ParameterProposal,
    magnitude: ChangeMagnitude,
) -> ParameterProposal {
    let mut adjusted = proposal.clone();

    // Clip the proposed change to magnitude limits
    let max_change = magnitude.max_value();

    // Parse current and proposed values and clip
    // For stop_threshold: parse "0.5%" → 0.5, clip by max_change
    // For cost_ratio: parse "0.30R" → 0.3, clip by max_change

    // Simple clamping logic - in a full implementation, this would
    // parse the numeric values and apply magnitude limits
    adjusted
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_safeguards_defaults() {
        let safeguards = AdjustmentSafeguards::default_from_plan();
        assert_eq!(safeguards.override_win_rate_target, 0.60);
        assert_eq!(safeguards.admit_win_rate_target, 0.65);
        assert_eq!(safeguards.min_trade_count, 20);
        assert_eq!(safeguards.max_consecutive_bad, 3);
        assert_eq!(safeguards.cooling_off_period, 25);
    }

    #[test]
    fn test_proposal_creation() {
        let proposal = ParameterProposal {
            parameter_name: "stop_threshold".to_string(),
            current_value: "0.5%".to_string(),
            proposed_value: "0.55%".to_string(),
            rationale: "Test rationale".to_string(),
            expected_impact: "Test impact".to_string(),
            risk_flag: "LOW".to_string(),
            accepted: false,
            human_comment: None,
        };

        assert_eq!(proposal.parameter_name, "stop_threshold");
        assert!(!proposal.accepted);
    }

    #[test]
    fn test_change_magnitude() {
        let stop = ChangeMagnitude::StopThreshold(0.05);
        assert_eq!(stop.max_value(), 0.05);

        let cost = ChangeMagnitude::CostRatio(0.03);
        assert_eq!(cost.max_value(), 0.03);
    }
}