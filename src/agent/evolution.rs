use std::collections::HashMap;

use rust_decimal::Decimal;

use crate::agent::memory::{Memory, Playbook};
use crate::agent::types::{Action, QueenDecision, QueenIntent, Side};
use crate::exchange::types::Fill;
use crate::ledger::Ledger;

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
    pub starting_equity: Decimal,
    pub ending_equity: Decimal,
    pub pnl: Decimal,
    pub max_drawdown: Decimal,
    pub intended: Vec<QueenIntent>,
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

/// Replay intended actions against marks, on a cloned paper book. Nothing
/// reaches the exchange.
#[allow(clippy::implicit_hasher)]
pub fn shadow_run(
    version: u32,
    trades: usize,
    intents: &[QueenIntent],
    marks: &[HashMap<String, Decimal>],
    starting_cash: Decimal,
) -> ShadowResult {
    let mut ledger = Ledger {
        cash: starting_cash,
        ..Ledger::default()
    };
    let mut peak = starting_cash;
    let mut max_drawdown = Decimal::ZERO;
    let mut applied = Vec::new();

    for (i, intent) in intents.iter().take(trades).enumerate() {
        let Some(step_marks) = marks.get(i) else {
            continue;
        };
        let symbol = intent.coin.clone().unwrap_or_default();
        let Some(mark) = step_marks.get(&symbol).copied() else {
            continue;
        };
        let qty = intent.size_usd.unwrap_or(Decimal::ZERO) / mark;
        if qty.is_zero() {
            continue;
        }
        let side = match intent.action {
            Action::Open | Action::Add => intent.side.unwrap_or(Side::Long),
            Action::Close | Action::Trim => match intent.side {
                Some(Side::Short) => Side::Long,
                _ => Side::Short,
            },
            Action::Hold => continue,
        };
        let _ = ledger.apply_fill(&Fill {
            symbol: symbol.clone(),
            side,
            qty,
            price: mark,
            fee: Decimal::ZERO,
            leverage: intent.leverage.unwrap_or(1.0),
        });
        applied.push(intent.clone());
        let equity = ledger.equity(step_marks);
        peak = peak.max(equity);
        max_drawdown = max_drawdown.max(peak - equity);
    }

    let ending = marks.last().map_or(starting_cash, |m| ledger.equity(m));

    ShadowResult {
        version,
        trades: applied.len(),
        starting_equity: starting_cash,
        ending_equity: ending,
        pnl: ending - starting_cash,
        max_drawdown,
        intended: applied,
    }
}

/// Process review becomes due every `every` closed trades.
pub fn cadence_due(closed: u64, every: usize) -> bool {
    every > 0 && closed > 0 && closed % u64::try_from(every).unwrap_or(u64::MAX) == 0
}

/// Supersedure: only a degraded calibration score opens the proposal path.
/// The Queen never rewrites its playbook on cadence alone.
pub fn supersede_due(brier: f64, threshold: f64) -> bool {
    brier >= threshold
}

/// A forward A/B window: each decision is recorded for the live and candidate
/// playbooks, then both are replayed on the same marks.
#[derive(Debug, Clone, Default)]
pub struct ShadowWindow {
    pub version: i64,
    pub body: String,
    pub max: usize,
    pub decisions: usize,
    pub live: Vec<QueenIntent>,
    pub live_marks: Vec<HashMap<String, Decimal>>,
    pub cand: Vec<QueenIntent>,
    pub cand_marks: Vec<HashMap<String, Decimal>>,
}

impl ShadowWindow {
    pub fn new(version: i64, body: impl Into<String>, max: usize) -> Self {
        Self {
            version,
            body: body.into(),
            max: max.max(1),
            ..Self::default()
        }
    }

    pub fn is_full(&self) -> bool {
        self.decisions >= self.max
    }

    pub fn record(
        &mut self,
        live: &QueenDecision,
        cand: &QueenDecision,
        marks: &HashMap<String, Decimal>,
    ) {
        for intent in &live.actions {
            self.live.push(intent.clone());
            self.live_marks.push(marks.clone());
        }
        for intent in &cand.actions {
            self.cand.push(intent.clone());
            self.cand_marks.push(marks.clone());
        }
        self.decisions += 1;
    }

    pub fn evaluate(&self, start_cash: Decimal) -> (ShadowResult, ShadowResult) {
        let version = u32::try_from(self.version).unwrap_or(0);
        let live = shadow_run(
            version,
            self.live.len(),
            &self.live,
            &self.live_marks,
            start_cash,
        );
        let cand = shadow_run(
            version,
            self.cand.len(),
            &self.cand,
            &self.cand_marks,
            start_cash,
        );
        (live, cand)
    }
}

/// Compare the two replayed books. A candidate that never trades cannot win.
pub fn build_promo_metrics(live: &ShadowResult, cand: &ShadowResult) -> PromoMetrics {
    let expectancy = |result: &ShadowResult| {
        if result.trades == 0 {
            Decimal::ZERO
        } else {
            result.pnl / Decimal::from(u64::try_from(result.trades).unwrap_or(u64::MAX))
        }
    };
    PromoMetrics {
        candidate_expectancy: expectancy(cand),
        current_expectancy: expectancy(live),
        candidate_drawdown: cand.max_drawdown,
        current_drawdown: live.max_drawdown,
        calibration_delta: 0.0,
        selectivity_delta: 0.0,
        edge_thesis_edit: false,
        shifted_window_win: cand.pnl > live.pnl,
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
