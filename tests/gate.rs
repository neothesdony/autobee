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
use autobees::exchange::types::{
    Candle, ExchangeError, Executor, Fill, Funding, Instrument, MarketApi, OrderReq, Side, Ticker,
};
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

/// A feed with enough 1h and 15m history for the tape to carry readings. The
/// per-coin recommendation needs a tape row; a cycle with no sensed coin has
/// nothing to skip on.
struct GateMarket;

#[async_trait]
impl MarketApi for GateMarket {
    async fn candles(
        &self,
        _symbol: &str,
        interval: &str,
        _limit: usize,
    ) -> Result<Vec<Candle>, ExchangeError> {
        let step = if interval == "1h" { 3_600_000 } else { 900_000 };
        let now = chrono::Utc::now().timestamp_millis() - step;
        Ok((0..60)
            .map(|i| {
                let price = Decimal::from(100 + i);
                Candle {
                    open_time: now - (60 - i) * step,
                    open: price,
                    high: price + Decimal::ONE,
                    low: price - Decimal::ONE,
                    close: price,
                    volume: Decimal::ONE,
                    quote_volume: Decimal::ONE,
                    taker_buy_quote_volume: Decimal::ZERO,
                }
            })
            .collect())
    }

    async fn instruments(&self) -> Result<Vec<Instrument>, ExchangeError> {
        Ok(Vec::new())
    }

    async fn funding(&self, _symbol: &str) -> Result<Funding, ExchangeError> {
        Ok(Funding {
            rate: Decimal::ZERO,
        })
    }

    async fn open_interest(&self, _symbol: &str) -> Result<Decimal, ExchangeError> {
        Ok(Decimal::ZERO)
    }

    async fn ticker(&self, _symbol: &str) -> Result<Ticker, ExchangeError> {
        Ok(Ticker {
            last: Decimal::from(100),
            mark: Some(Decimal::from(100)),
        })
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

    // Account for the board so the coverage gate does not add a second turn:
    // these tests pin that the perception gate reached the deep loop, once.
    async fn decide_with(
        &self,
        _ctx: &ToolCtx<'_>,
        cards: &[autobees::agent::recommend::RecommendationCard],
    ) -> QueenDecision {
        self.calls.fetch_add(1, Ordering::Relaxed);
        let mut decision = QueenDecision::hold("deep loop ran");
        decision.reviewed = cards.iter().map(|card| card.coin.clone()).collect();
        decision
    }
}

/// One answer over the three recommendation labels. `probability` is the
/// probability of the named label; the rest is split evenly between the other
/// two.
fn choice(label: &str, probability: f64) -> ChoiceOutcome {
    let rest = (1.0 - probability) / 2.0;
    let mut probabilities: HashMap<String, f64> = HashMap::from([
        ("LONG".to_string(), rest),
        ("SHORT".to_string(), rest),
        ("HOLD".to_string(), rest),
    ]);
    probabilities.insert(label.to_string(), probability);
    ChoiceOutcome {
        label: label.into(),
        confidence: probability,
        probabilities,
    }
}

fn judge(label: &str, probability: f64) -> FakeJudge {
    FakeJudge {
        choice: Some(choice(label, probability)),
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

    async fn score(
        &self,
        _state: &str,
        _instructions: &str,
        levels: &[&str],
    ) -> Result<autobees::agent::perception::ScoreOutcome, String> {
        Ok(autobees::agent::perception::ScoreOutcome {
            probabilities: vec![1.0 / levels.len() as f64; levels.len()],
        })
    }
}

fn build(judge: Arc<dyn Judge>, calls: Arc<AtomicUsize>) -> QueenLoop {
    QueenLoop::new(
        Arc::new(Memory::in_memory().unwrap()),
        Arc::new(NoopExec),
        Box::new(CountingMaker { calls }),
        LoopConfig {
            watchlist: vec!["BTCUSDT".into()],
            ..LoopConfig::default()
        },
    )
    .with_judge(judge)
    .with_market(Arc::new(GateMarket))
}

fn queen(judge: FakeJudge, calls: Arc<AtomicUsize>) -> QueenLoop {
    build(Arc::new(judge), calls)
}

#[tokio::test]
async fn the_fast_path_skips_the_deep_loop_on_an_all_hold_board() {
    let calls = Arc::new(AtomicUsize::new(0));
    let queen = queen(judge("HOLD", 0.95), calls.clone());

    let decision = queen.cycle(&NoVenue, Decimal::from(10_000)).await;

    assert!(decision.actions.is_empty());
    assert_eq!(calls.load(Ordering::Relaxed), 0);
}

/// A reading below the gate is not a screen. `P(HOLD) = 0.69` at a 0.70 gate
/// is a coin the judge leans against but will not call.
#[tokio::test]
async fn a_moderate_hold_reading_reaches_the_deep_loop() {
    let calls = Arc::new(AtomicUsize::new(0));
    let queen = queen(judge("HOLD", 0.69), calls.clone());

    let _ = queen.cycle(&NoVenue, Decimal::from(10_000)).await;

    assert_eq!(
        calls.load(Ordering::Relaxed),
        1,
        "a lean, not a call, must reach the deep loop"
    );
}

/// A 0.5/0.5 reading is not a screening result. A fast path that acts on it
/// skips the deep loop on a coin flip.
#[tokio::test]
async fn a_coin_flip_reaches_the_deep_loop() {
    let calls = Arc::new(AtomicUsize::new(0));
    let queen = queen(judge("HOLD", 0.5), calls.clone());

    let _ = queen.cycle(&NoVenue, Decimal::from(10_000)).await;

    assert_eq!(calls.load(Ordering::Relaxed), 1);
}

#[tokio::test]
async fn a_long_side_reaches_the_deep_loop() {
    let calls = Arc::new(AtomicUsize::new(0));
    let queen = queen(judge("LONG", 0.6), calls.clone());

    let _ = queen.cycle(&NoVenue, Decimal::from(10_000)).await;

    assert_eq!(
        calls.load(Ordering::Relaxed),
        1,
        "one coin with a side is something to choose between"
    );
}

/// With NO judge there is NO judgement, so the fast path must not fire.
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
    let queen = queen(judge("HOLD", 0.95), calls.clone());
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
/// judgement must not be able to skip it, or the Queen silently stops
/// reviewing its own book.
#[tokio::test]
async fn gate_does_not_skip_a_scheduled_review() {
    let calls = Arc::new(AtomicUsize::new(0));
    let queen = queen(judge("HOLD", 0.95), calls.clone());

    let _ = queen
        .cycle_with(&NoVenue, Decimal::from(10_000), true)
        .await;

    assert_eq!(calls.load(Ordering::Relaxed), 1);
}

/// The confirm call is what makes a skip a reading rather than a coincidence.
/// A `HOLD` named in both option orders is a candidate; the same state, with
/// its lists and its options reversed, must also say `HOLD`.
#[tokio::test]
async fn a_skip_needs_both_encodings_to_agree() {
    let calls = Arc::new(AtomicUsize::new(0));
    let scripted = Arc::new(SeqJudge::new(vec![
        Ok(choice("HOLD", 0.95)),
        Ok(choice("HOLD", 0.95)),
        Ok(choice("LONG", 0.75)),
    ]));
    let queen = build(scripted.clone(), calls.clone());

    let _ = queen.cycle(&NoVenue, Decimal::from(10_000)).await;

    assert_eq!(
        calls.load(Ordering::Relaxed),
        1,
        "an unconfirmed hold must reach the deep loop"
    );
    assert_eq!(scripted.asked(), 3, "two per-coin orders, then one confirm");
    assert_eq!(
        scripted.seen(),
        vec![
            vec!["LONG".to_string(), "SHORT".to_string(), "HOLD".to_string()],
            vec!["HOLD".to_string(), "SHORT".to_string(), "LONG".to_string()],
            vec!["HOLD".to_string(), "SHORT".to_string(), "LONG".to_string()],
        ],
        "the confirm asks the same question in the other option order"
    );
}

/// A failed second reading is not agreement.
#[tokio::test]
async fn a_failed_confirm_call_does_not_skip() {
    let calls = Arc::new(AtomicUsize::new(0));
    let scripted = Arc::new(SeqJudge::new(vec![
        Ok(choice("HOLD", 0.95)),
        Ok(choice("HOLD", 0.95)),
        Err("timeout".into()),
    ]));
    let queen = build(scripted.clone(), calls.clone());

    let _ = queen.cycle(&NoVenue, Decimal::from(10_000)).await;

    assert_eq!(calls.load(Ordering::Relaxed), 1);
    assert_eq!(scripted.asked(), 3, "the confirm was asked and failed");
}

/// The guard costs one extra encoding, not a confirm: a board with a side is
/// asked in both option orders and not confirmed.
#[tokio::test]
async fn a_board_with_a_side_asks_both_orders_and_not_the_confirm() {
    let calls = Arc::new(AtomicUsize::new(0));
    let scripted = Arc::new(SeqJudge::new(vec![
        Ok(choice("LONG", 0.8)),
        Ok(choice("LONG", 0.8)),
    ]));
    let queen = build(scripted.clone(), calls.clone());

    let _ = queen.cycle(&NoVenue, Decimal::from(10_000)).await;

    assert_eq!(
        scripted.asked(),
        2,
        "two option orders, and no confirm call"
    );
}

/// A coin whose reading failed is not a `HOLD`. The board is incomplete, so the
/// Queen still gets to look at it.
#[tokio::test]
async fn a_coin_with_no_reading_keeps_the_board_in_the_deep_loop() {
    let calls = Arc::new(AtomicUsize::new(0));
    let scripted = Arc::new(SeqJudge::new(vec![
        Ok(choice("HOLD", 0.95)),
        Err("timeout".into()),
    ]));
    let queen = QueenLoop::new(
        Arc::new(Memory::in_memory().unwrap()),
        Arc::new(NoopExec),
        Box::new(CountingMaker {
            calls: calls.clone(),
        }),
        LoopConfig {
            watchlist: vec!["BTCUSDT".into(), "ETHUSDT".into()],
            ..LoopConfig::default()
        },
    )
    .with_judge(scripted.clone())
    .with_market(Arc::new(GateMarket));

    let _ = queen.cycle(&NoVenue, Decimal::from(10_000)).await;

    assert_eq!(
        calls.load(Ordering::Relaxed),
        1,
        "an incomplete board must reach the Queen"
    );
    assert_eq!(
        scripted.asked(),
        3,
        "two orders for the first coin, one failed ask for the second; no confirm"
    );
}

/// A confirmed all-`HOLD` board is still skipped.
#[tokio::test]
async fn a_confirmed_hold_board_skips_the_deep_loop() {
    let calls = Arc::new(AtomicUsize::new(0));
    let scripted = Arc::new(SeqJudge::new(vec![
        Ok(choice("HOLD", 0.95)),
        Ok(choice("HOLD", 0.95)),
        Ok(choice("HOLD", 0.90)),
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
        LoopConfig {
            watchlist: vec!["BTCUSDT".into()],
            ..LoopConfig::default()
        },
    )
    .with_judge(Arc::new(judge("HOLD", 0.95)))
    .with_market(Arc::new(GateMarket))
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
    assert_eq!(record["recommendations"][0]["coin"], "BTCUSDT");
    assert_eq!(record["recommendations"][0]["label"], "HOLD");
    assert_eq!(record["vetoed"], true);
    let state = record["state"].as_str().unwrap();
    assert!(state.contains("\"tape\""), "the state is archived: {state}");
    assert!(state.contains("\"account\""));
    assert!(state.contains("\"marks\""));
}
