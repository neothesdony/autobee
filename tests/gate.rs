use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use async_trait::async_trait;
use autobees::agent::r#loop::{DecisionMaker, LoopConfig, QueenLoop};
use autobees::agent::memory::Memory;
use autobees::agent::perception::{ChoiceOutcome, FakeJudge};
use autobees::agent::tools::ToolCtx;
use autobees::agent::types::QueenDecision;
use autobees::agent::validate::VenueView;
use autobees::exchange::types::{ExchangeError, Executor, Fill, OrderReq, Side};
use autobees::ledger::Position;
use rust_decimal::Decimal;

struct NoopExec;

#[async_trait]
impl Executor for NoopExec {
    async fn place(&self, _req: OrderReq) -> Result<Fill, ExchangeError> {
        Err(ExchangeError::Other("no fills in gate tests".into()))
    }
}

struct NoVenue;

impl VenueView for NoVenue {
    fn symbol_exists(&self, _symbol: &str) -> bool {
        true
    }
    fn min_notional(&self, _symbol: &str) -> Decimal {
        Decimal::ZERO
    }
    fn bracket_max_leverage(&self, _symbol: &str, _notional: Decimal) -> f64 {
        100.0
    }
    fn lot_size(&self, _symbol: &str) -> Decimal {
        Decimal::ONE
    }
    fn tick_size(&self, _symbol: &str) -> Decimal {
        Decimal::ONE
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

struct CountingMaker {
    calls: Arc<AtomicUsize>,
}

#[async_trait]
impl DecisionMaker for CountingMaker {
    async fn decide(&self, _ctx: &ToolCtx<'_>) -> QueenDecision {
        self.calls.fetch_add(1, Ordering::Relaxed);
        QueenDecision::hold("deep loop ran")
    }
}

fn judge(label: &str, confidence: f64, opportunity: f64) -> FakeJudge {
    FakeJudge {
        choice: Some(ChoiceOutcome {
            label: label.into(),
            confidence,
            probabilities: [
                ("opportunity".into(), opportunity),
                ("no_edge".into(), 1.0 - opportunity),
            ]
            .into_iter()
            .collect(),
        }),
        ..Default::default()
    }
}

fn queen(judge: FakeJudge, calls: Arc<AtomicUsize>) -> QueenLoop {
    QueenLoop::new(
        Arc::new(Memory::in_memory().unwrap()),
        Arc::new(NoopExec),
        Box::new(CountingMaker { calls }),
        LoopConfig::default(),
    )
    .with_judge(Arc::new(judge))
}

#[tokio::test]
async fn gate_skips_deep_loop_on_confident_no_edge() {
    let calls = Arc::new(AtomicUsize::new(0));
    let queen = queen(judge("no_edge", 0.9, 0.1), calls.clone());

    let decision = queen.cycle(&NoVenue, Decimal::from(10_000)).await;

    assert!(decision.actions.is_empty());
    assert_eq!(calls.load(Ordering::Relaxed), 0);
}

/// The gate fires on the opportunity probability alone.
///
/// Under the old rule the gate also required `confidence >= 0.8`, and for
/// a two-option Choice the confidence is `2 * p_max - 1`. So the gate
/// could only ever fire when P(opportunity) was at or below 0.10 — it was
/// a near-certain-nothing detector, not a no-edge detector, and everything
/// between 0.10 and 0.50 reached the deep loop by accident rather than by
/// design. It now fires across the whole band.
///
/// P(opportunity) = 0.30 with the honest confidence for that probability
/// (the winner is `no_edge` at 0.70, so confidence = 2 * 0.70 - 1 = 0.40).
/// The old rule would not fire; the new one must.
#[tokio::test]
async fn the_gate_fires_across_the_whole_no_edge_band() {
    let calls = Arc::new(AtomicUsize::new(0));
    let queen = queen(judge("no_edge", 0.4, 0.3), calls.clone());

    let decision = queen.cycle(&NoVenue, Decimal::from(10_000)).await;

    assert!(
        decision.actions.is_empty(),
        "the gate must skip the deep loop"
    );
    assert_eq!(
        calls.load(Ordering::Relaxed),
        0,
        "the maker must not be called when the gate fires"
    );
}

/// Above the gate, the deep loop runs. The confidence does not change this.
#[tokio::test]
async fn the_gate_does_not_fire_above_the_gate() {
    let calls = Arc::new(AtomicUsize::new(0));
    let queen = queen(judge("opportunity", 0.6, 0.6), calls.clone());

    let _ = queen.cycle(&NoVenue, Decimal::from(10_000)).await;

    assert_eq!(
        calls.load(Ordering::Relaxed),
        1,
        "the maker must be called when the opportunity is above the gate"
    );
}

/// The gate reads the opportunity probability, so a judge that is unsure
/// but still sees an opportunity reaches the deep loop.
///
/// This replaces the old `gate_does_not_skip_when_confidence_low`, which
/// asserted that a low confidence kept the deep loop running. That was
/// true only because the old rule also required `confidence >= 0.8`, which
/// a two-option Choice can only reach when P(opportunity) is at or below
/// 0.10. The confidence is now recorded, not gated on.
///
/// The opportunity is 0.55, ABOVE the 0.5 gate: the deep loop must run.
/// The confidence is 0.4, so the judge is unsure — and the uncertainty
/// must not be what stops the deep loop.
#[tokio::test]
async fn the_gate_does_not_fire_when_the_opportunity_is_above_the_gate() {
    let calls = Arc::new(AtomicUsize::new(0));
    let queen = queen(judge("opportunity", 0.4, 0.55), calls.clone());

    let _ = queen.cycle(&NoVenue, Decimal::from(10_000)).await;

    assert_eq!(
        calls.load(Ordering::Relaxed),
        1,
        "an uncertain judge that still sees an opportunity must reach the deep loop"
    );
}

/// With NO judge there is NO judgement, so the gate must not fire.
///
/// The old rule was protected by accident: a default confidence of 0.0
/// could never clear `confidence >= 0.8`, so a missing judge never
/// skipped the deep loop. Gating on the opportunity alone removes that
/// protection — the default opportunity is 0.0, which is below the gate,
/// so a missing judge would skip EVERY cycle and the engine would never
/// trade again.
#[tokio::test]
async fn the_gate_does_not_fire_without_a_judge() {
    let calls = Arc::new(AtomicUsize::new(0));
    let queen = QueenLoop::new(
        Arc::new(Memory::in_memory().unwrap()),
        Arc::new(NoopExec),
        Box::new(CountingMaker {
            calls: calls.clone(),
        }),
        LoopConfig::default(),
    );

    let _ = queen.cycle(&NoVenue, Decimal::from(10_000)).await;

    assert_eq!(
        calls.load(Ordering::Relaxed),
        1,
        "without a judge there is no judgement, so the gate must not fire"
    );
}

#[tokio::test]
async fn gate_does_not_skip_when_positions_open() {
    let calls = Arc::new(AtomicUsize::new(0));
    let queen = queen(judge("no_edge", 0.9, 0.1), calls.clone());
    queen.ledger.write().await.positions.insert(
        "BTCUSDT".into(),
        Position {
            symbol: "BTCUSDT".into(),
            side: Side::Long,
            qty: Decimal::ONE,
            entry: Decimal::from(100),
            leverage: 1.0,
            stop_px: None,
            take_profit_px: None,
        },
    );

    let _ = queen.cycle(&NoVenue, Decimal::from(10_000)).await;

    assert_eq!(calls.load(Ordering::Relaxed), 1);
}

/// A scheduled review is the Queen's own review cadence. A single-shot
/// judge's confidence must not be able to veto it, or the Queen silently
/// stops reviewing its own book.
#[tokio::test]
async fn gate_does_not_skip_a_scheduled_review() {
    let calls = Arc::new(AtomicUsize::new(0));
    let queen = queen(judge("no_edge", 0.9, 0.1), calls.clone());

    let _ = queen
        .cycle_with(&NoVenue, Decimal::from(10_000), true)
        .await;

    assert_eq!(calls.load(Ordering::Relaxed), 1);
}
