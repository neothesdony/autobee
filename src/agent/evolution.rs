use std::collections::HashMap;

use rust_decimal::Decimal;
use rust_decimal::prelude::Signed;
use serde::{Deserialize, Serialize};

use crate::agent::memory::{Memory, Playbook, PlaybookError};
use crate::agent::types::{Action, EdgeClass, QueenDecision, QueenIntent, Side};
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
    /// The account the two books are measured against. The drawdown
    /// tolerance is a fraction of this, so it stays meaningful when one
    /// book never traded and has no drawdown of its own.
    pub account_equity: Decimal,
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
    /// What each declared edge class actually contributed to the book,
    /// realised and net of fees. A position still open when the window ends
    /// contributes its entry fee only, so this sums to `pnl` only when every
    /// position was closed inside the window.
    pub edge_pnl: HashMap<EdgeClass, Decimal>,
    /// How many reducing fills each edge class made. A class with none has
    /// paid fees but has not yet produced a result, so its negative net is
    /// not evidence that the thesis lost.
    pub edge_exits: HashMap<EdgeClass, usize>,
}

/// Store an inactive candidate. Never changes the active version.
pub fn propose_playbook_edit(
    memory: &Memory,
    body: &str,
    reason: &str,
    evidence_trade_ids: &[String],
) -> Result<i64, PlaybookError> {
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
///
/// The replay follows the same rules the live path follows, or the A/B
/// comparison is between two different books rather than two playbooks:
/// reductions exit on the opposite side of the position, and the fee is the
/// same basis-point rate the live path charges.
#[allow(clippy::implicit_hasher)]
pub fn shadow_run(
    version: u32,
    trades: usize,
    intents: &[QueenIntent],
    marks: &[HashMap<String, Decimal>],
    starting_cash: Decimal,
) -> ShadowResult {
    shadow_run_with_fees(
        version,
        trades,
        intents,
        marks,
        starting_cash,
        Decimal::ZERO,
    )
}

/// The replay with a fee rate. `fee_bps` is in basis points.
#[allow(clippy::implicit_hasher)]
pub fn shadow_run_with_fees(
    version: u32,
    trades: usize,
    intents: &[QueenIntent],
    marks: &[HashMap<String, Decimal>],
    starting_cash: Decimal,
    fee_bps: Decimal,
) -> ShadowResult {
    let mut ledger = Ledger {
        cash: starting_cash,
        ..Ledger::default()
    };
    let mut peak = starting_cash;
    let mut max_drawdown = Decimal::ZERO;
    let mut applied = Vec::new();
    let mut edge_pnl: HashMap<EdgeClass, Decimal> = HashMap::new();
    let mut edge_exits: HashMap<EdgeClass, usize> = HashMap::new();

    for (i, intent) in intents.iter().take(trades).enumerate() {
        let Some(step_marks) = marks.get(i) else {
            continue;
        };
        let symbol = intent.coin.clone().unwrap_or_default();
        let Some(mark) = step_marks.get(&symbol).copied() else {
            continue;
        };
        if intent.action == Action::Hold {
            continue;
        }
        // A reduction exits on the opposite side of the position, exactly as
        // the live path forces it, and trades the position's own quantity.
        let (side, qty) = match intent.action {
            Action::Open => {
                let qty = intent.size_usd.unwrap_or(Decimal::ZERO) / mark;
                (intent.side.unwrap_or(Side::Long), qty)
            }
            Action::Add => {
                // The live gate refuses an add on a coin the book does not
                // hold. The replay applies the same rule, so a candidate is
                // not credited with a position live would never open.
                if !ledger.positions.contains_key(&symbol) {
                    continue;
                }
                let qty = intent.size_usd.unwrap_or(Decimal::ZERO) / mark;
                (intent.side.unwrap_or(Side::Long), qty)
            }
            Action::Close | Action::Trim => {
                let Some(pos) = ledger.positions.get(&symbol) else {
                    continue;
                };
                let exit = match pos.side {
                    Side::Long => Side::Short,
                    Side::Short => Side::Long,
                };
                let qty = if intent.action == Action::Close {
                    pos.qty.abs()
                } else {
                    let notional = intent.size_usd.unwrap_or(Decimal::ZERO);
                    if pos.entry.is_zero() {
                        Decimal::ZERO
                    } else {
                        (notional / pos.entry).min(pos.qty.abs())
                    }
                };
                (exit, qty)
            }
            Action::Hold | Action::Unknown => continue,
        };
        if qty.is_zero() {
            continue;
        }
        let notional = qty * mark;
        let fee = notional * fee_bps / Decimal::from(10_000);
        // Attribute only what this fill *realises*. Equity cannot be used
        // here: a close turns an already-unrealised gain into cash, so the
        // equity delta across it is zero even when the trade made money. An
        // opening fill therefore contributes its fee and nothing else, and a
        // reducing fill contributes its realised PnL net of the fee.
        let (old_qty, entry) = ledger
            .positions
            .get(&symbol)
            .map_or((Decimal::ZERO, Decimal::ZERO), |pos| (pos.qty, pos.entry));
        let reducing = !old_qty.is_zero() && old_qty.signum() != side.signum();
        let realised = if reducing {
            let close_qty = qty.min(old_qty.abs());
            (mark - entry) * close_qty * old_qty.signum()
        } else {
            Decimal::ZERO
        };
        let _ = ledger.apply_fill(&Fill {
            symbol: symbol.clone(),
            side,
            qty,
            price: mark,
            fee,
            leverage: intent.leverage.unwrap_or(1.0),
        });
        *edge_pnl.entry(intent.edge_class).or_insert(Decimal::ZERO) += realised - fee;
        if reducing {
            *edge_exits.entry(intent.edge_class).or_insert(0) += 1;
        }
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
        edge_pnl,
        edge_exits,
    }
}

/// Process review becomes due at the minimum, then once every `every` closed
/// trades after it.
///
/// The cadence alone is not enough: a Queen that trades rarely would never
/// reach a large multiple of `every`, and the evolution loop would stay
/// unreachable for the whole life of the account. `min_closed` opens the path
/// once there is enough evidence for a shadow window to mean anything.
pub fn cadence_due(closed: u64, every: usize, min_closed: u64) -> bool {
    if closed == 0 {
        return false;
    }
    if min_closed == 0 {
        return every > 0 && closed % u64::try_from(every).unwrap_or(u64::MAX) == 0;
    }
    if closed < min_closed {
        return false;
    }
    if closed == min_closed {
        return true;
    }
    let every = u64::try_from(every).unwrap_or(u64::MAX);
    every > 0 && (closed - min_closed) % every == 0
}

/// Supersedure: only a degraded calibration score opens the proposal path.
/// The Queen never rewrites its playbook on cadence alone.
///
/// A Brier score over a handful of samples is noise, so the degradation must
/// rest on enough samples to mean something. `samples` is the number of
/// calibration observations behind `brier`.
pub fn supersede_due(brier: f64, threshold: f64, samples: i64, min_samples: i64) -> bool {
    samples >= min_samples && brier >= threshold
}

/// Whether the proposal path is open this cycle.
///
/// Cadence and degradation are separate triggers. ANDing them meant a
/// well-calibrated Queen never evolved: the calibration guard is there to
/// force a rewrite when the record degrades, not to veto the regular cadence.
pub fn evolution_due(
    closed: u64,
    brier: f64,
    every: usize,
    min_closed: u64,
    threshold: f64,
    samples: i64,
    min_samples: i64,
) -> bool {
    cadence_due(closed, every, min_closed) || supersede_due(brier, threshold, samples, min_samples)
}

/// A forward A/B window: each decision is recorded for the live and candidate
/// playbooks, then both are replayed on the same marks.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ShadowWindow {
    pub version: i64,
    pub body: String,
    pub max: usize,
    pub decisions: usize,
    pub live: Vec<QueenIntent>,
    pub live_marks: Vec<HashMap<String, Decimal>>,
    pub cand: Vec<QueenIntent>,
    pub cand_marks: Vec<HashMap<String, Decimal>>,
    /// The fee rate both books are replayed with, in basis points. A replay
    /// without fees overstates both books equally, but the candidate trades
    /// more often, so the difference is not neutral.
    pub fee_bps: Decimal,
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

    #[must_use]
    pub fn with_fee_bps(mut self, fee_bps: Decimal) -> Self {
        self.fee_bps = fee_bps;
        self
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
        // Only a cycle either book acted on is a decision the window can
        // judge. Two identical holds carry no divergence, and counting them
        // would fill the window on a flat market and discard the candidate
        // without a single comparison.
        if !live.actions.is_empty() || !cand.actions.is_empty() {
            self.decisions += 1;
        }
    }

    pub fn evaluate(&self, start_cash: Decimal) -> (ShadowResult, ShadowResult) {
        let version = u32::try_from(self.version).unwrap_or(0);
        let live = shadow_run_with_fees(
            version,
            self.live.len(),
            &self.live,
            &self.live_marks,
            start_cash,
            self.fee_bps,
        );
        let cand = shadow_run_with_fees(
            version,
            self.cand.len(),
            &self.cand,
            &self.cand_marks,
            start_cash,
            self.fee_bps,
        );
        (live, cand)
    }
}

/// Whether the candidate stopped trading an edge class the live book lost on.
///
/// Dropping a losing story is an edit to the edge thesis, and the gate treats
/// it as a claim that still has to win the shifted window before it can
/// promote. Keeping the class — however profitable the candidate looks — is
/// not an edit.
///
/// "Lost" means realised: the class must have made at least one reducing fill
/// and still net negative. A class that only opened positions has paid entry
/// fees but has not produced a result, so it is not evidence against the
/// thesis and dropping it is not an edit.
pub fn dropped_losing_edge(live: &ShadowResult, cand: &ShadowResult) -> bool {
    live.edge_pnl.iter().any(|(edge, pnl)| {
        *pnl < Decimal::ZERO
            && live.edge_exits.get(edge).copied().unwrap_or(0) > 0
            && !cand.edge_pnl.contains_key(edge)
    })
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
        account_equity: cand.starting_equity.max(live.starting_equity),
        calibration_delta: 0.0,
        selectivity_delta: 0.0,
        edge_thesis_edit: dropped_losing_edge(live, cand),
        shifted_window_win: cand.pnl > live.pnl,
    }
}

/// Deterministic gate. The Queen proposes; code promotes.
///
/// The caller must have already refused a candidate that never traded: a book
/// with no fills has zero expectancy, which can beat a live book that lost
/// money. `QueenLoop::maybe_evolve` enforces that precondition.
pub fn promote(_version: u32, _current: u32, metrics: &PromoMetrics) -> PromoteDecision {
    if metrics.candidate_expectancy <= metrics.current_expectancy {
        return PromoteDecision::Discard;
    }
    // The drawdown tolerance is 25% of the account. It is not relative to the
    // live book: a book that never traded has a zero drawdown, and any trade
    // at all would then be "worse than nothing", so the gate could only ever
    // promote a candidate that also never trades.
    let tolerance = metrics.account_equity * Decimal::new(25, 2);
    if metrics.candidate_drawdown > tolerance {
        return PromoteDecision::Discard;
    }
    if metrics.edge_thesis_edit && !metrics.shifted_window_win {
        return PromoteDecision::Discard;
    }
    PromoteDecision::Promote
}
