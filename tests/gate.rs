use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use async_trait::async_trait;
use autobees::agent::labels::ChoiceOption;
use autobees::agent::r#loop::{DecisionMaker, LoopConfig, QueenLoop};
use autobees::agent::memory::Memory;
use autobees::agent::perception::{ChoiceOutcome, FakeJudge, Judge, NoulOutcome};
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

/// A reading over the two perception labels. `confidence` is the entropy
/// concentration the wire also carries; the gate no longer reads it.
fn choice(label: &str, probabilities: &[(&str, f64)]) -> ChoiceOutcome {
    let probabilities: HashMap<String, f64> = probabilities
        .iter()
        .map(|(name, p)| ((*name).to_string(), *p))
        .collect();
    let top = probabilities.values().copied().fold(0.0, f64::max);
    ChoiceOutcome {
        label: label.into(),
        confidence: top,
        probabilities,
    }
}

fn judge(label: &str, opportunity: f64) -> FakeJudge {
    FakeJudge {
        choice: Some(choice(
            label,
            &[("opportunity", opportunity), ("no_edge", 1.0 - opportunity)],
        )),
        ..Default::default()
    }
}

/// A judge that answers from a script, one `choice` call at a time.
struct SeqJudge {
    answers: Mutex<VecDeque<Result<ChoiceOutcome, String>>>,
    asked: AtomicUsize,
    seen: Mutex<Vec<Vec<String>>>,
}

impl SeqJudge {
    fn new(answers: Vec<Result<ChoiceOutcome, String>>) -> Self {
        Self {
            answers: Mutex::new(answers.into()),
            asked: AtomicUsize::new(0),
            seen: Mutex::new(Vec::new()),
        }
    }

    fn asked(&self) -> usize {
        self.asked.load(Ordering::Relaxed)
    }

    fn seen(&self) -> Vec<Vec<String>> {
        self.seen.lock().unwrap().clone()
    }
}

#[async_trait]
impl Judge for SeqJudge {
    async fn noul(&self, _state: &str, _instructions: &str) -> Result<NoulOutcome, String> {
        Err("no noul scripted".into())
    }

    async fn choice(
        &self,
        _state: &str,
        _instructions: &str,
        options: &[ChoiceOption<'_>],
    ) -> Result<ChoiceOutcome, String> {
        self.asked.fetch_add(1, Ordering::Relaxed);
        self.seen.lock().unwrap().push(
            options
                .iter()
                .map(|option| option.label.to_string())
                .collect(),
        );
        self.answers
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_else(|| Err("script exhausted".into()))
    }
}

fn build(judge: Arc<dyn Judge>, calls: Arc<AtomicUsize>) -> QueenLoop {
    QueenLoop::new(
        Arc::new(Memory::in_memory().unwrap()),
        Arc::new(NoopExec),
        Box::new(CountingMaker { calls }),
        LoopConfig::default(),
    )
    .with_judge(judge)
}

fn queen(judge: FakeJudge, calls: Arc<AtomicUsize>) -> QueenLoop {
    build(Arc::new(judge), calls)
}

#[tokio::test]
async fn gate_skips_deep_loop_on_confident_no_edge() {
    let calls = Arc::new(AtomicUsize::new(0));
    let queen = queen(judge("no_edge", 0.1), calls.clone());

    let decision = queen.cycle(&NoVenue, Decimal::from(10_000)).await;

    assert!(decision.actions.is_empty());
    assert_eq!(calls.load(Ordering::Relaxed), 0);
}

/// A reading below the gate is not a veto. `P(no_edge) = 0.69` at a 0.70 gate
/// is a coin the judge leans against but will not call.
#[tokio::test]
async fn a_moderate_no_edge_reading_reaches_the_deep_loop() {
    let calls = Arc::new(AtomicUsize::new(0));
    let queen = queen(judge("no_edge", 0.31), calls.clone());

    let _ = queen.cycle(&NoVenue, Decimal::from(10_000)).await;

    assert_eq!(
        calls.load(Ordering::Relaxed),
        1,
        "a lean, not a call, must reach the deep loop"
    );
}

/// A 0.5/0.5 reading is not a screening result. The old rule passed it
/// (`opportunity < 0.5` is false) and spent a full deep loop on a coin flip.
#[tokio::test]
async fn a_coin_flip_reaches_the_deep_loop() {
    let calls = Arc::new(AtomicUsize::new(0));
    let queen = queen(judge("no_edge", 0.5), calls.clone());

    let _ = queen.cycle(&NoVenue, Decimal::from(10_000)).await;

    assert_eq!(calls.load(Ordering::Relaxed), 1);
}

#[tokio::test]
async fn the_gate_does_not_fire_when_the_opportunity_wins() {
    let calls = Arc::new(AtomicUsize::new(0));
    let queen = queen(judge("opportunity", 0.6), calls.clone());

    let _ = queen.cycle(&NoVenue, Decimal::from(10_000)).await;

    assert_eq!(calls.load(Ordering::Relaxed), 1);
}

/// With NO judge there is NO judgement, so the gate must not fire.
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
    let queen = queen(judge("no_edge", 0.1), calls.clone());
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
/// judgement must not be able to veto it, or the Queen silently stops
/// reviewing its own book.
#[tokio::test]
async fn gate_does_not_skip_a_scheduled_review() {
    let calls = Arc::new(AtomicUsize::new(0));
    let queen = queen(judge("no_edge", 0.1), calls.clone());

    let _ = queen
        .cycle_with(&NoVenue, Decimal::from(10_000), true)
        .await;

    assert_eq!(calls.load(Ordering::Relaxed), 1);
}

/// The confirm call is what makes a veto a reading rather than a coincidence.
/// The same state, encoded the other way round, must also say `no_edge`.
#[tokio::test]
async fn a_veto_needs_both_encodings_to_agree() {
    let calls = Arc::new(AtomicUsize::new(0));
    let scripted = Arc::new(SeqJudge::new(vec![
        Ok(choice(
            "no_edge",
            &[("opportunity", 0.05), ("no_edge", 0.95)],
        )),
        Ok(choice(
            "opportunity",
            &[("opportunity", 0.75), ("no_edge", 0.25)],
        )),
    ]));
    let queen = build(scripted.clone(), calls.clone());

    let _ = queen.cycle(&NoVenue, Decimal::from(10_000)).await;

    assert_eq!(
        calls.load(Ordering::Relaxed),
        1,
        "an unconfirmed veto must reach the deep loop"
    );
    assert_eq!(scripted.asked(), 2, "the probe must have been asked");
    assert_eq!(
        scripted.seen(),
        vec![
            vec!["opportunity".to_string(), "no_edge".to_string()],
            vec!["no_edge".to_string(), "opportunity".to_string()],
        ],
        "the confirm asks the same question in the other option order"
    );
}

/// A failed second reading is not agreement.
#[tokio::test]
async fn a_failed_confirm_call_does_not_veto() {
    let calls = Arc::new(AtomicUsize::new(0));
    let scripted = Arc::new(SeqJudge::new(vec![
        Ok(choice(
            "no_edge",
            &[("opportunity", 0.05), ("no_edge", 0.95)],
        )),
        Err("timeout".into()),
    ]));
    let queen = build(scripted.clone(), calls.clone());

    let _ = queen.cycle(&NoVenue, Decimal::from(10_000)).await;

    assert_eq!(calls.load(Ordering::Relaxed), 1);
}

/// The guard costs nothing on the common path: a reading that does not veto
/// is not confirmed.
#[tokio::test]
async fn a_reading_that_does_not_veto_asks_the_judge_once() {
    let calls = Arc::new(AtomicUsize::new(0));
    let scripted = Arc::new(SeqJudge::new(vec![Ok(choice(
        "opportunity",
        &[("opportunity", 0.8), ("no_edge", 0.2)],
    ))]));
    let queen = build(scripted.clone(), calls.clone());

    let _ = queen.cycle(&NoVenue, Decimal::from(10_000)).await;

    assert_eq!(
        scripted.asked(),
        1,
        "a pass must not pay for a confirm call"
    );
}

/// A confirmed veto is still skipped.
#[tokio::test]
async fn a_confirmed_veto_skips_the_deep_loop() {
    let calls = Arc::new(AtomicUsize::new(0));
    let scripted = Arc::new(SeqJudge::new(vec![
        Ok(choice(
            "no_edge",
            &[("opportunity", 0.05), ("no_edge", 0.95)],
        )),
        Ok(choice(
            "no_edge",
            &[("opportunity", 0.10), ("no_edge", 0.90)],
        )),
    ]));
    let queen = build(scripted, calls.clone());

    let _ = queen.cycle(&NoVenue, Decimal::from(10_000)).await;

    assert_eq!(calls.load(Ordering::Relaxed), 0);
}

/// The archive keeps the exact state the judge read, so a threshold can be
/// fitted from real readings instead of guessed from a log line.
#[tokio::test]
async fn a_perception_record_carries_the_exact_state() {
    let dir = tempfile::tempdir().unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let queen = QueenLoop::new(
        Arc::new(Memory::in_memory().unwrap()),
        Arc::new(NoopExec),
        Box::new(CountingMaker {
            calls: calls.clone(),
        }),
        LoopConfig::default(),
    )
    .with_judge(Arc::new(judge("no_edge", 0.1)))
    .with_archive(Arc::new(autobees::archive::Archive::new(
        dir.path(),
        "paper",
        365,
    )));

    let _ = queen.cycle(&NoVenue, Decimal::from(10_000)).await;

    let path = dir.path().join(format!(
        "market-paper/perception-{}.jsonl",
        autobees::archive::utc_day()
    ));
    let body = std::fs::read_to_string(path).unwrap();
    let record: serde_json::Value = serde_json::from_str(body.lines().next().unwrap()).unwrap();
    assert_eq!(record["label"], "no_edge");
    assert_eq!(record["vetoed"], true);
    let state = record["state"].as_str().unwrap();
    assert!(state.contains("\"tape\""), "the state is archived: {state}");
    assert!(state.contains("\"account\""));
    assert!(state.contains("\"marks\""));
}
