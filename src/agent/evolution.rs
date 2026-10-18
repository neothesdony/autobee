use rust_decimal::Decimal;

use crate::agent::memory::{Memory, Playbook};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PromoteDecision {
    Promote,
    Discard,
}

#[derive(Debug, Clone)]
pub struct PromoMetrics {
    pub candidate_expectancy: Decimal,
    pub current_expectancy: Decimal,
    pub candidate_drawdown: Decimal,
    pub current_drawdown: Decimal,
    pub calibration_delta: f64,
    pub selectivity_delta: f64,
    pub edge_thesis_edit: bool,
    pub shifted_window_win: bool,
}

#[derive(Debug, Clone, Default)]
pub struct ShadowResult {
    pub version: u32,
    pub trades: usize,
    pub intended: Vec<crate::agent::types::QueenIntent>,
}

/// Store an inactive candidate. Never changes the active version.
pub fn propose_playbook_edit(
    memory: &Memory,
    body: &str,
    reason: &str,
    evidence_trade_ids: &[String],
) -> rusqlite::Result<i64> {
    let versions = memory.playbook_versions()?;
    let next = versions.iter().map(|p| p.version).max().unwrap_or(0) + 1;
    let reason = if evidence_trade_ids.is_empty() {
        reason.to_string()
    } else {
        format!("{reason} evidence={}", evidence_trade_ids.join(","))
    };
    memory.save_playbook_version(&Playbook {
        version: next,
        body: body.to_string(),
        reason,
        created: 0,
        active: false,
    })?;
    Ok(next)
}

/// Record intended actions without executing them.
pub fn shadow_run(
    version: u32,
    trades: usize,
    intended: Vec<crate::agent::types::QueenIntent>,
) -> ShadowResult {
    ShadowResult {
        version,
        trades,
        intended: intended.into_iter().take(trades).collect(),
    }
}

/// Deterministic gate. The Queen proposes; code promotes.
pub fn promote(_version: u32, _current: u32, metrics: &PromoMetrics) -> PromoteDecision {
    if metrics.candidate_expectancy <= metrics.current_expectancy {
        return PromoteDecision::Discard;
    }
    if metrics.candidate_drawdown > metrics.current_drawdown * Decimal::new(125, 2) {
        return PromoteDecision::Discard;
    }
    if metrics.edge_thesis_edit && !metrics.shifted_window_win {
        return PromoteDecision::Discard;
    }
    PromoteDecision::Promote
}
