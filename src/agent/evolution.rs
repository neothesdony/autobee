use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use rust_decimal::Decimal;
use rust_decimal::prelude::Signed;
use serde::{Deserialize, Serialize};
use tokio::sync::RwLock;

use crate::agent::book::{Book, ExitOrigin};
use crate::agent::memory::{Memory, Playbook, PlaybookError};
use crate::agent::protection::VenueProtection;
use crate::agent::r#loop::QueenLoop;
use crate::agent::types::{Action, EdgeClass, QueenDecision, QueenIntent, Side};
use crate::events::EventBus;
use crate::ledger::Ledger;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PromoteDecision {
    Promote,
    Discard,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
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
pub async fn shadow_run(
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
    .await
}

/// The venue a replay measures against: no lot step, no minimum, no bracket.
///
/// The rules that matter to the book — sizing, the fill cost, the stop — are
/// borrowed from the code the live path uses. A replay has no venue to ask,
/// so the venue-shaped limits abstain rather than being invented here.
struct ReplayVenue;

impl crate::agent::validate::VenueView for ReplayVenue {
    fn symbol_exists(&self, _symbol: &str) -> bool {
        true
    }
    fn min_notional(&self, _symbol: &str) -> Decimal {
        Decimal::ZERO
    }
    fn bracket_max_leverage(&self, _symbol: &str, _notional: Decimal) -> f64 {
        20.0
    }
    fn lot_size(&self, _symbol: &str) -> Decimal {
        Decimal::ZERO
    }
    fn tick_size(&self, _symbol: &str) -> Decimal {
        Decimal::ZERO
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

/// The replay has no venue: protection converges nowhere, so the book's
/// protection sync is a no-op for the whole window.
struct ReplayNoVenue;

#[async_trait::async_trait]
impl VenueProtection for ReplayNoVenue {
    async fn sync(&self, _symbol: &str) {}
}

/// One replay book, with the edge each open position was declared under.
///
/// The booking half lives in `Book` — the same step the cycle crosses
/// (ADR-0006) — so the sequencing cannot drift between the two paths. The
/// replay's booking side effects (trade rows, calibration) land in a
/// throwaway in-memory database, never the live one.
struct Replay {
    book: Book,
    /// The throwaway booking side of the book. Only the parity test reads it:
    /// the replay is a measurement, and a measurement never writes history
    /// anywhere but here.
    #[allow(dead_code)]
    memory: Arc<Memory>,
    model: crate::agent::book::PaperModel,
    lots: HashMap<String, Decimal>,
    floor: crate::agent::book::FloorRules,
    start_at: i64,
    /// When each open position was entered, in unix seconds, so the floor can
    /// tell a young position from a stale one.
    entered_at: HashMap<String, i64>,
    edges: HashMap<String, EdgeClass>,
    applied: Vec<QueenIntent>,
    edge_pnl: HashMap<EdgeClass, Decimal>,
    edge_exits: HashMap<EdgeClass, usize>,
    /// Every fill the book paid for: intent fills and stop closes alike.
    fills: usize,
}

impl Replay {
    fn new(
        book: Ledger,
        model: crate::agent::book::PaperModel,
        lots: HashMap<String, Decimal>,
        edges: HashMap<String, EdgeClass>,
        floor: crate::agent::book::FloorRules,
        start_at: i64,
    ) -> Self {
        let start_cash = book.cash;
        // In-memory SQLite is effectively infallible; a failure here is a bug,
        // not a runtime condition.
        let memory = Arc::new(Memory::in_memory().expect("replay book: in-memory database"));
        let book = Book::new(
            Arc::new(RwLock::new(book)),
            Arc::new(RwLock::new(HashMap::new())),
            memory.clone(),
            EventBus::default(),
            Arc::new(ReplayNoVenue),
            "shadow".into(),
            start_cash,
        );
        Self {
            book,
            memory,
            model,
            lots,
            floor,
            start_at,
            entered_at: HashMap::new(),
            edges,
            applied: Vec::new(),
            edge_pnl: HashMap::new(),
            edge_exits: HashMap::new(),
            fills: 0,
        }
    }

    /// The guard's rule, on the marks this decision saw.
    ///
    /// A stop breached between two decisions is booked on the next one: the
    /// window stores one mark map per decision, and the drawdown it reports
    /// is sampled on the same decisions, so a finer stop path would make the
    /// loss curve more precise than the metric that consumes it.
    async fn closed_at_stops(&mut self, marks: &HashMap<String, Decimal>, seq: u64) {
        let breached: Vec<(String, Decimal)> = {
            let ledger = self.book.ledger().read().await;
            ledger
                .positions
                .values()
                .filter_map(|pos| {
                    let mark = marks.get(&pos.symbol).copied()?;
                    crate::agent::guard::stop_breached(pos, mark).then(|| (pos.symbol.clone(), mark))
                })
                .collect()
        };
        for (symbol, mark) in breached {
            let Some(pos) = self.book.ledger().read().await.positions.get(&symbol).cloned() else {
                continue;
            };
            let id = format!("abr{seq}-{symbol}");
            let req = crate::agent::guard::close_order(&pos, mark, id);
            // A stop closes the whole position. Flooring that quantity to the
            // venue step would leave dust that the next decision stops again,
            // and the replay has no reconcile to clear it, so the close is
            // the position's own size.
            let Ok(fill) = crate::agent::book::paper_fill(&req, mark, None, self.model) else {
                continue;
            };
            // A stop has no intent of its own, so it realises against the
            // edge that opened the position.
            let edge = self.edges.get(&symbol).copied().unwrap_or(EdgeClass::Other);
            let reducing = !pos.qty.is_zero() && pos.qty.signum() != fill.side.signum();
            // The booking crosses the same Book step the cycle's guard crosses.
            let pnl = self
                .book
                .apply_intent(Action::Close, &fill, None, None, ExitOrigin::Guard)
                .await;
            *self.edge_pnl.entry(edge).or_insert(Decimal::ZERO) += pnl;
            if reducing {
                *self.edge_exits.entry(edge).or_insert(0) += 1;
            }
            self.fills += 1;
        }
    }

    /// One recorded intent, booked the way the live path books it: the order
    /// is built by the same builder, the fill is the same paper fill, and the
    /// booking itself crosses the same `Book` step the cycle uses. A
    /// reduction exits on the opposite side of the position.
    async fn apply(&mut self, intent: &QueenIntent, marks: &HashMap<String, Decimal>, at: i64) {
        if matches!(intent.action, Action::Hold | Action::Unknown) {
            return;
        }
        let Some(coin) = intent.coin.clone() else {
            return;
        };
        let position = self.book.ledger().read().await.positions.get(&coin).cloned();
        let mut order = intent.clone();
        if matches!(intent.action, Action::Close | Action::Trim) {
            let Some(pos) = position.as_ref() else {
                return;
            };
            // The same floor the cycle applies. A position with no entry time
            // is as old as the window, which is the conservative reading.
            let entered = self.entered_at.get(&coin).copied().unwrap_or(self.start_at);
            let held_hours = at.saturating_sub(entered).max(0) / 3_600;
            let held_hours = u64::try_from(held_hours).unwrap_or(u64::MAX);
            let mark = marks.get(&coin).copied().unwrap_or(pos.entry);
            if crate::agent::book::floor_veto(
                pos,
                mark,
                intent.action,
                intent.size_usd,
                held_hours,
                self.floor,
            )
            .is_some()
            {
                return;
            }
            order.side = Some(pos.side.exit_side());
        }
        // The live gate refuses an add on a coin the book does not hold, so a
        // candidate is not credited with a position live would never open.
        if intent.action == Action::Add && position.is_none() {
            return;
        }
        let req = {
            let ledger = self.book.ledger().read().await;
            crate::agent::book::to_order(&order, &ledger, marks, &ReplayVenue, None)
        };
        let Ok(req) = req else {
            return;
        };
        let Some(mark) = marks
            .get(&coin)
            .copied()
            .or_else(|| position.as_ref().map(|pos| pos.entry))
        else {
            return;
        };
        // A close is the whole position for the same reason a stop is; a
        // trim is a size the venue has to be able to express.
        let lot = if intent.action == Action::Close {
            None
        } else {
            self.lots.get(&coin).copied()
        };
        let Ok(fill) = crate::agent::book::paper_fill(&req, mark, lot, self.model) else {
            return;
        };
        let reducing =
            position.is_some_and(|pos| !pos.qty.is_zero() && pos.qty.signum() != fill.side.signum());
        // The booking half — mark, ledger, arming, protection sync, exit
        // recording — is the one sequence the cycle and this replay share.
        let pnl = self
            .book
            .apply_intent(
                intent.action,
                &fill,
                req.stop_px,
                req.take_profit_px,
                ExitOrigin::Queen,
            )
            .await;
        *self
            .edge_pnl
            .entry(intent.edge_class)
            .or_insert(Decimal::ZERO) += pnl;
        if reducing {
            *self.edge_exits.entry(intent.edge_class).or_insert(0) += 1;
        }
        if matches!(intent.action, Action::Open | Action::Add) {
            self.edges.insert(coin.clone(), intent.edge_class);
            self.entered_at.insert(coin, at);
        }
        self.applied.push(intent.clone());
        self.fills += 1;
    }
}

/// The replay with a fee rate. `fee_bps` is in basis points.
#[allow(clippy::implicit_hasher)]
pub async fn shadow_run_with_fees(
    version: u32,
    trades: usize,
    intents: &[QueenIntent],
    marks: &[HashMap<String, Decimal>],
    starting_cash: Decimal,
    fee_bps: Decimal,
) -> ShadowResult {
    let intents = &intents[..intents.len().min(trades)];
    replay_on(
        version,
        intents,
        marks,
        &[],
        &Ledger {
            cash: starting_cash,
            ..Ledger::default()
        },
        crate::agent::book::PaperModel {
            fee_bps,
            slip_bps: Decimal::ZERO,
        },
        &HashMap::new(),
        &HashMap::new(),
        crate::agent::book::FloorRules::default(),
        0,
    )
    .await
}

/// Replay intents against marks, starting from `start`.
///
/// `at` is the decision time of each intent, used by the exit floor to know
/// how long a position has been held; a missing entry means unknown, and the
/// window start stands in.
#[allow(clippy::implicit_hasher, clippy::too_many_arguments)]
async fn replay_on(
    version: u32,
    intents: &[QueenIntent],
    marks: &[HashMap<String, Decimal>],
    at: &[i64],
    start: &Ledger,
    model: crate::agent::book::PaperModel,
    lots: &HashMap<String, Decimal>,
    edges: &HashMap<String, EdgeClass>,
    floor: crate::agent::book::FloorRules,
    start_at: i64,
) -> ShadowResult {
    let starting_cash = start.cash;
    let mut replay = Replay::new(
        start.clone(),
        model,
        lots.clone(),
        edges.clone(),
        floor,
        start_at,
    );
    let mut peak = starting_cash;
    let mut max_drawdown = Decimal::ZERO;

    for (i, intent) in intents.iter().enumerate() {
        let Some(step_marks) = marks.get(i) else {
            continue;
        };
        let closed = at.get(i).copied().unwrap_or(0);
        replay
            .closed_at_stops(step_marks, u64::try_from(i).unwrap_or(u64::MAX))
            .await;
        replay.apply(intent, step_marks, closed).await;
        let equity = replay.book.ledger().read().await.equity(step_marks);
        peak = peak.max(equity);
        max_drawdown = max_drawdown.max(peak - equity);
    }

    let ending = match marks.last() {
        Some(m) => replay.book.ledger().read().await.equity(m),
        None => starting_cash,
    };

    ShadowResult {
        version,
        trades: replay.fills,
        starting_equity: starting_cash,
        ending_equity: ending,
        pnl: ending - starting_cash,
        max_drawdown,
        intended: replay.applied,
        edge_pnl: replay.edge_pnl,
        edge_exits: replay.edge_exits,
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

/// The replay-rules version a window was recorded under.
///
/// A window written by an older build is refused rather than evaluated: half
/// a window under one rule set and half under another is not a measurement.
pub const FIDELITY: u8 = 1;

/// A forward A/B window: each decision is recorded for the live and candidate
/// playbooks, then both are replayed on the same marks from the same book.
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
    /// The slippage the paper path charges per side, in basis points.
    #[serde(default)]
    pub slip_bps: Decimal,
    /// The venue's step size per symbol, so a replayed fill rounds the way
    /// the paper path rounds.
    #[serde(default)]
    pub lot_sizes: HashMap<String, Decimal>,
    /// The book both sides start from. A flat book is the default; a window
    /// that opens with live positions must start from them, or the close of
    /// a position the engine actually held is skipped by the replay.
    #[serde(default)]
    pub start: Ledger,
    /// The edge each seeded position was opened under, from its thesis. A
    /// stop on a position the window did not open still realises against the
    /// story that opened it.
    #[serde(default)]
    pub start_edges: HashMap<String, EdgeClass>,
    /// When the window opened, in unix seconds. `0` means unknown.
    #[serde(default)]
    pub start_at: i64,
    /// Which rule set recorded this window.
    #[serde(default)]
    pub fidelity: u8,
    /// The exit floor the cycle ran with. `0` disables it, as in the config.
    #[serde(default)]
    pub min_profit_r: f64,
    /// Held hours after which the floor stops applying.
    #[serde(default)]
    pub stale_hours: u64,
    /// When each recorded intent was decided, parallel to `live_marks`.
    #[serde(default)]
    pub live_at: Vec<i64>,
    /// When each recorded intent was decided, parallel to `cand_marks`.
    #[serde(default)]
    pub cand_at: Vec<i64>,
}

impl ShadowWindow {
    pub fn new(version: i64, body: impl Into<String>, max: usize) -> Self {
        Self {
            version,
            body: body.into(),
            max: max.max(1),
            fidelity: FIDELITY,
            ..Self::default()
        }
    }

    #[must_use]
    pub fn with_fee_bps(mut self, fee_bps: Decimal) -> Self {
        self.fee_bps = fee_bps;
        self
    }

    #[must_use]
    pub fn with_slip_bps(mut self, slip_bps: Decimal) -> Self {
        self.slip_bps = slip_bps;
        self
    }

    #[must_use]
    pub fn with_lot_sizes(mut self, lot_sizes: HashMap<String, Decimal>) -> Self {
        self.lot_sizes = lot_sizes;
        self
    }

    /// Carry the exit floor the cycle runs with, so a replayed close is
    /// judged by the same rule as a live one.
    #[must_use]
    pub fn with_floor(mut self, min_profit_r: f64, stale_hours: u64) -> Self {
        self.min_profit_r = min_profit_r;
        self.stale_hours = stale_hours;
        self
    }

    /// Start both books from the book the engine actually holds.
    #[must_use]
    pub fn seeded_with(mut self, ledger: &Ledger, at: i64) -> Self {
        self.start = ledger.clone();
        self.start_at = at;
        self
    }

    /// Carry the edge each seeded position was opened under.
    #[must_use]
    pub fn with_start_edges(mut self, edges: HashMap<String, EdgeClass>) -> Self {
        self.start_edges = edges;
        self
    }

    /// Record the venue's step size for any coin it has not seen yet.
    ///
    /// The window opens with the watchlist and the held coins, but the Queen
    /// may name a coin nobody held, and a replayed fill for it must round the
    /// way a paper fill rounds.
    pub fn learn_lots(&mut self, venue: &dyn crate::agent::validate::VenueView, coins: &[String]) {
        for coin in coins {
            if self.lot_sizes.contains_key(coin) {
                continue;
            }
            let lot = venue.lot_size(coin);
            if lot > Decimal::ZERO {
                self.lot_sizes.insert(coin.clone(), lot);
            }
        }
    }

    /// True when this window was recorded under the rules the replay uses
    /// now. A window from an older build is discarded, not compared.
    #[must_use]
    pub fn is_current_fidelity(&self) -> bool {
        self.fidelity == FIDELITY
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
        let now = chrono::Utc::now().timestamp();
        for intent in &live.actions {
            self.live.push(intent.clone());
            self.live_marks.push(marks.clone());
            self.live_at.push(now);
        }
        for intent in &cand.actions {
            self.cand.push(intent.clone());
            self.cand_marks.push(marks.clone());
            self.cand_at.push(now);
        }
        // Only a cycle either book acted on is a decision the window can
        // judge. Two identical holds carry no divergence, and counting them
        // would fill the window on a flat market and discard the candidate
        // without a single comparison.
        if !live.actions.is_empty() || !cand.actions.is_empty() {
            self.decisions += 1;
        }
    }

    /// Replay both sides from the window's starting book.
    pub async fn evaluate(&self, start_cash: Decimal) -> (ShadowResult, ShadowResult) {
        let version = u32::try_from(self.version).unwrap_or(0);
        let mut start = self.start.clone();
        // A window recorded before the book was carried starts flat, as it
        // did then. A seeded book keeps its cash even when that cash is zero:
        // an account fully in positions can hold none, and repricing it to the
        // configured starting balance would compute the window on a book that
        // does not exist.
        let seeded = self.start_at > 0 || !self.start.positions.is_empty();
        if !seeded {
            start.cash = start_cash;
        }
        let model = crate::agent::book::PaperModel {
            fee_bps: self.fee_bps,
            slip_bps: self.slip_bps,
        };
        let floor = crate::agent::book::FloorRules {
            min_profit_r: self.min_profit_r,
            stale_hours: self.stale_hours,
        };
        let live = replay_on(
            version,
            &self.live,
            &self.live_marks,
            &self.live_at,
            &start,
            model,
            &self.lot_sizes,
            &self.start_edges,
            floor,
            self.start_at,
        )
        .await;
        let cand = replay_on(
            version,
            &self.cand,
            &self.cand_marks,
            &self.cand_at,
            &start,
            model,
            &self.lot_sizes,
            &self.start_edges,
            floor,
            self.start_at,
        )
        .await;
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

// ---------------------------------------------------------------------------
// Evolution orchestration
// ---------------------------------------------------------------------------
//
// When the cadence says to propose, shadow, judge and (rarely) promote — the
// code-gated half of q-modification (ADR-0003, ADR-0005): the Queen
// proposes, code evaluates and promotes. The model-turn plumbing
// (`propose_playbook`, `decide_under`) stays on `QueenLoop`; this module owns
// the cadence, the window, the verdict and the activation.

pub(crate) async fn record_shadow_decision(
    q: &QueenLoop,
    live: &QueenDecision,
    candidate: &QueenDecision,
    marks: &HashMap<String, Decimal>,
) {
    let mut guard = q.shadow.lock().await;
    let Some(window) = guard.as_mut() else {
        return;
    };
    if let Some(venue) = &q.venue {
        let mut coins: Vec<String> = Vec::new();
        for decision in [live, candidate] {
            for action in &decision.actions {
                if let Some(coin) = &action.coin {
                    coins.push(coin.clone());
                }
            }
        }
        window.learn_lots(venue.as_ref(), &coins);
    }
    window.record(live, candidate, marks);
    if let Err(err) = q.memory.save_shadow(Some(&*window)) {
        tracing::warn!(error = %err, "shadow window not saved");
    }
}

pub(crate) fn evolution_inputs(q: &QueenLoop) -> (u64, i64, f64) {
    let pool = q.memory.pooled_calibration().unwrap_or_default();
    let closed = u64::try_from(q.memory.closed_count().unwrap_or(0)).unwrap_or(0);
    (
        closed,
        pool.effective_samples.round() as i64,
        pool.effective_brier,
    )
}

pub(crate) async fn step(q: &QueenLoop, marks: &HashMap<String, Decimal>, live: &QueenDecision) {
    let (closed, samples, brier) = evolution_inputs(q);
    // Any activation path can make the candidate the active playbook. A
    // resumed or in-memory window loses its purpose the moment that happens,
    // so abandon it before paying for another comparison against itself.
    let active_version = q
        .memory
        .current_playbook()
        .map_or(0, |playbook| playbook.version);
    let stale_active = q
        .shadow
        .lock()
        .await
        .as_ref()
        .is_some_and(|window| window.version <= active_version);
    if stale_active {
        let _ = q
            .memory
            .abandon_shadow(active_version, "candidate became active");
        *q.shadow.lock().await = None;
        tracing::debug!(
            active_version,
            "shadow window abandoned: candidate is active"
        );
    }
    // A window recorded under rules the replay no longer uses is not a
    // measurement: half of it was booked one way and half another. Drop
    // it and say so, rather than evaluating a mixed book.
    let stale = q
        .shadow
        .lock()
        .await
        .as_ref()
        .is_some_and(|window| !window.is_current_fidelity());
    if stale {
        tracing::debug!("shadow window restarted: the replay rules changed");
        let _ = q.memory.append_journal(
            "playbook_change",
            None,
            "shadow restart: the replay rules changed",
            "auto",
            None,
        );
        *q.shadow.lock().await = None;
        if let Err(err) = q.memory.save_shadow(None) {
            tracing::warn!(error = %err, "stale shadow window not cleared");
        }
    }
    let idle = q.shadow.lock().await.is_none();

    if idle
        && evolution_due(
            closed,
            brier,
            q.cfg.evolve_trades,
            q.cfg.evolve_min_trades,
            q.cfg.supersede_brier,
            samples,
            q.cfg.supersede_min_samples,
        )
        && q.last_evolved.load(Ordering::Relaxed) != closed
    {
        tracing::debug!(
            closed,
            samples,
            brier,
            "evolution due; proposing a playbook"
        );
        let Some(body) = q.propose_playbook(marks).await else {
            tracing::debug!("evolution proposal returned nothing");
            return;
        };
        if body.trim().is_empty() {
            tracing::debug!("evolution proposal was empty");
            return;
        }
        if let Err(reasons) = crate::agent::playbook::validate_playbook_body(&body) {
            let text = format!("playbook proposal rejected: {}", reasons.join("; "));
            let _ = q.memory.append_journal("hold", None, &text, "auto", None);
            return;
        }
        let Ok(version) = propose_playbook_edit(&q.memory, &body, "queen proposal at cadence", &[])
        else {
            tracing::debug!("evolution proposal could not be stored");
            return;
        };
        q.last_evolved.store(closed, Ordering::Relaxed);
        let _ = q
            .memory
            .set_meta_mode("evolution:last_closed", &closed.to_string());
        // Both books start from the book the engine holds, and the
        // window carries the paper path's costs and the venue's steps so
        // a replayed fill matches a paper fill.
        let start = q.ledger.read().await.clone();
        let mut lot_sizes = HashMap::new();
        if let Some(venue) = &q.venue {
            let mut coins = q.cfg.watchlist.clone();
            for symbol in start.positions.keys() {
                if !coins.contains(symbol) {
                    coins.push(symbol.clone());
                }
            }
            for coin in coins {
                let lot = venue.lot_size(&coin);
                if lot > Decimal::ZERO {
                    lot_sizes.insert(coin, lot);
                }
            }
        }
        // A position the engine already holds was opened under a
        // declared edge; its stop in the replay must realise against that
        // story, not against `other`.
        let mut start_edges = HashMap::new();
        for symbol in start.positions.keys() {
            let thesis = q.memory.open_thesis_by_coin(symbol).ok().flatten();
            let (edge, _) = crate::agent::book::thesis_edge(thesis.as_ref());
            start_edges.insert(symbol.clone(), edge);
        }
        let window = ShadowWindow::new(version, body, q.cfg.shadow_trades)
            .with_start_edges(start_edges)
            .with_fee_bps(q.cfg.sim_fee_bps)
            .with_slip_bps(q.cfg.sim_slip_bps)
            .with_lot_sizes(lot_sizes)
            .with_floor(q.cfg.min_profit_r, q.cfg.stale_bars)
            .seeded_with(&start, chrono::Utc::now().timestamp());
        tracing::debug!(
            version,
            shadow_trades = q.cfg.shadow_trades,
            "playbook shadow window started"
        );
        if let Err(err) = q.memory.save_shadow(Some(&window)) {
            tracing::warn!(version, error = %err, "shadow window not saved");
        }
        let _ = q.memory.append_journal(
            "playbook_change",
            None,
            &format!("shadow started v{version}"),
            "auto",
            None,
        );
        *q.shadow.lock().await = Some(window);
        q.bus.publish(
                "playbook_change",
                serde_json::json!({ "status": "shadow_started", "version": version, "calibration_samples": samples }),
            );
    }

    // A window restored at its limit was recorded and never judged: the
    // process stopped between saving it and evaluating it. Skipping it
    // would freeze the cadence forever, so only the recording half is
    // skipped — the verdict still happens below.
    let recorded_full = {
        let window = q.shadow.lock().await;
        window.as_ref().is_some_and(ShadowWindow::is_full)
    };
    if !recorded_full {
        let body = {
            let window = q.shadow.lock().await;
            window
                .as_ref()
                .filter(|w| !w.is_full())
                .map(|w| w.body.clone())
        };
        let Some(body) = body else {
            return;
        };
        let candidate = q.decide_under(marks, &body).await;
        record_shadow_decision(q, live, &candidate, marks).await;
        let full = {
            let window = q.shadow.lock().await;
            window.as_ref().is_some_and(ShadowWindow::is_full)
        };
        if !full {
            return;
        }
    }

    let mut guard = q.shadow.lock().await;
    let Some(window) = guard.as_mut() else {
        return;
    };

    let (live_result, candidate_result) = window.evaluate(q.cfg.start_cash).await;
    let version = window.version;
    let body = window.body.clone();
    let current = q.memory.current_playbook().map_or(0, |p| p.version);
    tracing::debug!(
        version,
        live_pnl = %live_result.pnl,
        live_trades = live_result.trades,
        candidate_pnl = %candidate_result.pnl,
        candidate_trades = candidate_result.trades,
        current_version = current,
        "shadow window evaluated"
    );
    // A candidate that never traded cannot beat the live book.
    let mut should_promote = candidate_result.trades > 0
        && promote(
            u32::try_from(version).unwrap_or(0),
            u32::try_from(current).unwrap_or(0),
            &build_promo_metrics(&live_result, &candidate_result),
        ) == PromoteDecision::Promote;

    // The shadow path is still a path to activation, so it honours the
    // owner's decision. A rejected proposal is never promoted, and a
    // version that is no longer newer than the active one cannot be
    // compared against itself: the owner may have approved it mid-window,
    // which makes the A/B two copies of the same body.
    let rejected = q
        .memory
        .playbook_review(version)
        .ok()
        .flatten()
        .is_some_and(|review| review.status == "rejected");
    if should_promote && (rejected || version <= current) {
        tracing::debug!(
            version,
            current,
            rejected,
            "shadow promotion refused: the owner already decided"
        );
        let _ = q.memory.append_journal(
            "playbook_change",
            None,
            &format!(
                "shadow skip v{version}: {}",
                if rejected {
                    "the owner rejected it"
                } else {
                    "it is no longer newer than the active playbook"
                }
            ),
            "auto",
            None,
        );
        should_promote = false;
    }

    if should_promote {
        match q
            .memory
            .activate_playbook(version, "queen", "promoted by shadow A/B")
        {
            Ok(()) => {
                if let Err(err) = crate::agent::memory::export_playbook(
                    version,
                    &body,
                    &q.cfg.playbook_export_dir,
                ) {
                    tracing::warn!(version, error = %err, "playbook export failed");
                }
                if let Some(archive) = &q.archive {
                    archive.write_text(&format!("playbook/v{version}.md"), &body);
                }
            }
            Err(err) => {
                tracing::warn!(version, error = %err, "playbook activation failed");
                let _ = q.memory.append_journal(
                    "playbook_change",
                    None,
                    &format!("activation failed v{version}: {err}"),
                    "auto",
                    None,
                );
            }
        }
    }
    *guard = None;
    drop(guard);
    if let Err(err) = q.memory.save_shadow(None) {
        tracing::warn!(error = %err, "shadow window not cleared");
    }

    let status = if should_promote {
        "promoted"
    } else {
        "discarded"
    };
    tracing::debug!(
        version,
        status,
        live_pnl = %live_result.pnl,
        candidate_pnl = %candidate_result.pnl,
        "shadow decision"
    );
    let _ = q.memory.append_journal(
        "playbook_change",
        None,
        &format!(
            "{status} v{version}: live pnl {} vs candidate {}",
            live_result.pnl, candidate_result.pnl
        ),
        "",
        None,
    );
    q.bus.publish(
        "playbook_change",
        serde_json::json!({
            "status": status,
            "version": version,
            "live_pnl": live_result.pnl.to_string(),
            "candidate_pnl": candidate_result.pnl.to_string(),
        }),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::book::{FloorRules, PaperModel, paper_fill, to_order};
    use crate::agent::guard::{close_order, stop_breached};
    use crate::agent::types::FloorDecision;

    fn intent(action: Action, size: Decimal, stop: Option<Decimal>) -> QueenIntent {
        QueenIntent {
            action,
            coin: Some("BTCUSDT".into()),
            side: Some(Side::Long),
            size_usd: Some(size),
            leverage: Some(2.0),
            stop_px: stop,
            take_profit_px: None,
            edge_class: EdgeClass::Funding,
            thesis: "funding flip".into(),
            invalidation: "funding normalises".into(),
            confidence: 0.6,
            evidence: Vec::new(),
            floor_decision: FloorDecision::Admit,
            floor_reason: String::new(),
            stop_distance_pct: None,
            target_multiple: None,
        }
    }

    fn marks(mark: Decimal) -> HashMap<String, Decimal> {
        HashMap::from([("BTCUSDT".to_string(), mark)])
    }

    /// Open, add, a stop breach between decisions, re-entry, trim, close.
    fn sequence() -> Vec<(QueenIntent, HashMap<String, Decimal>)> {
        vec![
            (
                intent(Action::Open, Decimal::from(400), Some(Decimal::from(95))),
                marks(Decimal::from(100)),
            ),
            (
                intent(Action::Add, Decimal::from(200), Some(Decimal::from(95))),
                marks(Decimal::from(105)),
            ),
            (
                intent(Action::Hold, Decimal::ZERO, None),
                marks(Decimal::from(92)),
            ),
            (
                intent(Action::Open, Decimal::from(200), Some(Decimal::from(85))),
                marks(Decimal::from(88)),
            ),
            (
                intent(Action::Trim, Decimal::from(100), None),
                marks(Decimal::from(95)),
            ),
            (
                intent(Action::Close, Decimal::ZERO, None),
                marks(Decimal::from(97)),
            ),
        ]
    }

    fn model() -> PaperModel {
        PaperModel {
            fee_bps: Decimal::from(4),
            slip_bps: Decimal::ZERO,
        }
    }

    /// Path (a): the sequence through `Replay`, as the shadow run books it.
    async fn replay_side(seq: &[(QueenIntent, HashMap<String, Decimal>)]) -> Replay {
        let mut replay = Replay::new(
            Ledger {
                cash: Decimal::from(1_000),
                ..Ledger::default()
            },
            model(),
            HashMap::new(),
            HashMap::new(),
            FloorRules::default(),
            0,
        );
        for (i, (intent, step_marks)) in seq.iter().enumerate() {
            replay
                .closed_at_stops(step_marks, u64::try_from(i).unwrap_or(u64::MAX))
                .await;
            replay.apply(intent, step_marks, 0).await;
        }
        replay
    }

    /// Path (b): the same sequence through the cycle's booking rules, driven
    /// on a `Book` seeded identically — the guard's stop sampling crosses
    /// `apply_exit`, the intent fills cross `apply_intent`.
    async fn book_side(
        seq: &[(QueenIntent, HashMap<String, Decimal>)],
    ) -> (Arc<RwLock<Ledger>>, Arc<Memory>) {
        let memory = Arc::new(Memory::in_memory_with_mode("live").unwrap());
        let ledger = Arc::new(RwLock::new(Ledger {
            cash: Decimal::from(1_000),
            ..Ledger::default()
        }));
        let book = Book::new(
            ledger.clone(),
            Arc::new(RwLock::new(HashMap::new())),
            memory.clone(),
            EventBus::default(),
            Arc::new(ReplayNoVenue),
            "live".into(),
            Decimal::from(1_000),
        );
        for (i, (intent, step_marks)) in seq.iter().enumerate() {
            // The guard's sampling: a stop breached between decisions is
            // booked on the next one, through apply_exit — the cycle's guard
            // crosses the same method.
            let breached: Vec<(String, Decimal)> = {
                let ledger = ledger.read().await;
                ledger
                    .positions
                    .values()
                    .filter_map(|pos| {
                        let mark = step_marks.get(&pos.symbol).copied()?;
                        stop_breached(pos, mark).then(|| (pos.symbol.clone(), mark))
                    })
                    .collect()
            };
            for (symbol, mark) in breached {
                let pos = ledger
                    .read()
                    .await
                    .positions
                    .get(&symbol)
                    .cloned()
                    .expect("a breached position exists");
                let req = close_order(&pos, mark, format!("abp{i}-{symbol}"));
                let fill = paper_fill(&req, mark, None, model()).expect("a stop fill");
                book.apply_exit(&fill, ExitOrigin::Guard, true).await;
            }
            if matches!(intent.action, Action::Hold | Action::Unknown) {
                continue;
            }
            // The cycle's execute path: the same builder, the same paper
            // fill, the same booking step.
            let coin = intent.coin.clone().expect("a coin");
            let mut order = intent.clone();
            if matches!(intent.action, Action::Close | Action::Trim) {
                let ledger = ledger.read().await;
                if let Some(pos) = ledger.positions.get(&coin) {
                    order.side = Some(pos.side.exit_side());
                }
            }
            let req = {
                let ledger = ledger.read().await;
                to_order(&order, &ledger, step_marks, &ReplayVenue, None)
            };
            let Ok(req) = req else { continue };
            let mark = match step_marks.get(&coin).copied() {
                Some(m) => Some(m),
                None => ledger
                    .read()
                    .await
                    .positions
                    .get(&coin)
                    .map(|pos| pos.entry),
            };
            let Some(mark) = mark else {
                continue;
            };
            let Ok(fill) = paper_fill(&req, mark, None, model()) else {
                continue;
            };
            book.apply_intent(
                intent.action,
                &fill,
                req.stop_px,
                req.take_profit_px,
                ExitOrigin::Queen,
            )
            .await;
        }
        (ledger, memory)
    }

    fn position_shape(
        pos: &crate::ledger::Position,
    ) -> (Side, Decimal, Decimal, Option<Decimal>, Option<Decimal>) {
        (pos.side, pos.qty, pos.entry, pos.stop_px, pos.take_profit_px)
    }

    /// ADR-0006: the cycle and the shadow run cross one Book step. The same
    /// scripted sequence — open, add, a stop breach between decisions,
    /// re-entry, trim, close — must land on the same book whichever path
    /// books it. If this fails, the two paths have drifted apart again.
    #[tokio::test]
    async fn cycle_and_shadow_book_the_same_sequence_the_same_way() {
        let seq = sequence();

        let replay = replay_side(&seq).await;
        let replay_ledger = replay.book.ledger().read().await.clone();
        let mut replay_trades: Vec<_> = replay
            .memory
            .closed_trades(20)
            .unwrap()
            .into_iter()
            .map(|t| (t.coin, t.edge_class, t.pnl, t.partial, t.r_multiple))
            .collect();
        replay_trades.reverse(); // closed_trades is newest-first; compare in booking order

        let (ledger, memory) = book_side(&seq).await;
        let book_ledger = ledger.read().await.clone();
        let mut book_trades: Vec<_> = memory
            .closed_trades(20)
            .unwrap()
            .into_iter()
            .map(|t| (t.coin, t.edge_class, t.pnl, t.partial, t.r_multiple))
            .collect();
        book_trades.reverse();

        assert_eq!(book_ledger.cash, replay_ledger.cash, "cash must match");
        let mut book_syms: Vec<_> = book_ledger.positions.keys().cloned().collect();
        let mut replay_syms: Vec<_> = replay_ledger.positions.keys().cloned().collect();
        book_syms.sort();
        replay_syms.sort();
        assert_eq!(book_syms, replay_syms, "the positions held must match");
        for symbol in &book_syms {
            assert_eq!(
                position_shape(book_ledger.positions.get(symbol).unwrap()),
                position_shape(replay_ledger.positions.get(symbol).unwrap()),
                "position {symbol} must match in side, qty, entry and protection"
            );
        }
        assert_eq!(book_trades, replay_trades, "trade rows must match");
    }
}
