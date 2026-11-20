//! The calibration gate at the execution seam.
//!
//! The gate used to refuse a trend entry outright, which starved the only
//! source of the samples it judges. These tests pin the replacement: a
//! degraded open is sized down and journalled as a probe, a degraded add is
//! still refused, and a recovered record restores the full size.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use autobees::agent::memory::Memory;
use autobees::agent::r#loop::{DecisionMaker, LoopConfig, QueenLoop};
use autobees::agent::tools::ToolCtx;
use autobees::agent::types::{Action, EdgeClass, QueenDecision, QueenIntent, Side};
use autobees::agent::validate::VenueView;
use autobees::exchange::types::{ExchangeError, Executor, Fill, OrderReq};
use rust_decimal::Decimal;

struct FakeMaker(QueenDecision);

#[async_trait]
impl DecisionMaker for FakeMaker {
    async fn decide(&self, _ctx: &ToolCtx<'_>) -> QueenDecision {
        self.0.clone()
    }
}

struct StubVenue {
    min_notional: Decimal,
}

impl VenueView for StubVenue {
    fn symbol_exists(&self, _symbol: &str) -> bool {
        true
    }
    fn min_notional(&self, _symbol: &str) -> Decimal {
        self.min_notional
    }
    fn bracket_max_leverage(&self, _symbol: &str, _notional: Decimal) -> f64 {
        20.0
    }
    fn lot_size(&self, _symbol: &str) -> Decimal {
        Decimal::new(1, 3)
    }
    fn tick_size(&self, _symbol: &str) -> Decimal {
        Decimal::new(1, 1)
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

struct RecordingExec {
    orders: Mutex<Vec<OrderReq>>,
    price: Decimal,
}

#[async_trait]
impl Executor for RecordingExec {
    async fn place(&self, req: OrderReq) -> Result<Fill, ExchangeError> {
        self.orders.lock().unwrap().push(req.clone());
        Ok(Fill {
            symbol: req.symbol,
            side: req.side,
            qty: req.notional / self.price,
            price: self.price,
            fee: Decimal::ZERO,
            leverage: req.leverage,
        })
    }
}

fn trend_intent(action: Action, size: i64) -> QueenIntent {
    QueenIntent {
        action,
        coin: Some("BTCUSDT".into()),
        side: Some(Side::Long),
        size_usd: Some(Decimal::from(size)),
        leverage: Some(1.0),
        stop_px: Some(Decimal::from(90)),
        take_profit_px: None,
        edge_class: EdgeClass::Trend,
        thesis: "lower highs into a falling EMA20 with flow short".into(),
        invalidation: "a 1h close above 100".into(),
        confidence: 0.6,
        evidence: Vec::new(),
    }
}

fn trend_open(size: i64) -> QueenIntent {
    trend_intent(Action::Open, size)
}

fn trend_add(size: i64) -> QueenIntent {
    trend_intent(Action::Add, size)
}

/// 5 wins, 17 losses at 0.6 said: Brier 0.3145, base rate 0.227.
fn degraded(memory: &Memory) {
    for _ in 0..5 {
        memory
            .append_calibration_for("trend", 0.6, 1.0, 0.16)
            .unwrap();
    }
    for _ in 0..17 {
        memory
            .append_calibration_for("trend", 0.6, 0.0, 0.36)
            .unwrap();
    }
}

/// 16 wins, 14 losses at 0.55 said: Brier 0.2492, base rate 0.533.
fn calibrated(memory: &Memory) {
    for _ in 0..16 {
        memory
            .append_calibration_for("trend", 0.55, 1.0, 0.2025)
            .unwrap();
    }
    for _ in 0..14 {
        memory
            .append_calibration_for("trend", 0.55, 0.0, 0.3025)
            .unwrap();
    }
}

fn queen_with(decision: QueenDecision, memory: &Arc<Memory>) -> (QueenLoop, Arc<RecordingExec>) {
    let exec = Arc::new(RecordingExec {
        orders: Mutex::new(Vec::new()),
        price: Decimal::from(100),
    });
    let queen = QueenLoop::new(
        memory.clone(),
        exec.clone(),
        Box::new(FakeMaker(decision)),
        LoopConfig::default(),
    );
    (queen, exec)
}

async fn run(queen: &QueenLoop) {
    let marks = HashMap::from([("BTCUSDT".to_string(), Decimal::from(100))]);
    queen.marks.write().await.extend(marks);
    queen.ledger.write().await.cash = Decimal::from(1_000);
    queen
        .cycle(
            &StubVenue {
                min_notional: Decimal::from(5),
            },
            Decimal::from(1_000),
        )
        .await;
}

#[tokio::test]
async fn a_degraded_open_is_sized_down_not_refused() {
    let memory = Arc::new(Memory::in_memory().unwrap());
    degraded(&memory);
    let (queen, exec) = queen_with(
        QueenDecision {
            actions: vec![trend_open(200)],
            rationale: "go".into(),
        },
        &memory,
    );
    run(&queen).await;

    let orders = exec.orders.lock().unwrap();
    assert_eq!(orders.len(), 1, "the probe is an ordinary order");
    assert_eq!(orders[0].notional, Decimal::from(50), "25% of 200");
    drop(orders);
    let log = memory.recent_journal(20, None).unwrap();
    assert!(
        log.iter().any(|e| e.kind == "calibration_probe"),
        "the board must see the downsize: {log:?}"
    );
    assert!(
        !log.iter().any(|e| e.kind == "code_veto"),
        "a probe is not a refusal: {log:?}"
    );
}

#[tokio::test]
async fn an_add_to_a_degraded_edge_is_still_refused() {
    let memory = Arc::new(Memory::in_memory().unwrap());
    degraded(&memory);
    let (queen, exec) = queen_with(
        QueenDecision {
            actions: vec![trend_add(200)],
            rationale: "add".into(),
        },
        &memory,
    );
    run(&queen).await;

    assert!(
        exec.orders.lock().unwrap().is_empty(),
        "never add to a decayed edge"
    );
    let log = memory.recent_journal(20, None).unwrap();
    let vetoes: Vec<_> = log.iter().filter(|e| e.kind == "code_veto").collect();
    assert_eq!(vetoes.len(), 1, "{log:?}");
    assert!(
        vetoes[0].text.contains("base-rate baseline"),
        "{}",
        vetoes[0].text
    );
}

#[tokio::test]
async fn a_full_size_open_survives_a_clean_record() {
    let memory = Arc::new(Memory::in_memory().unwrap());
    calibrated(&memory);
    let (queen, exec) = queen_with(
        QueenDecision {
            actions: vec![trend_open(200)],
            rationale: "go".into(),
        },
        &memory,
    );
    run(&queen).await;

    let orders = exec.orders.lock().unwrap();
    assert_eq!(orders.len(), 1);
    assert_eq!(
        orders[0].notional,
        Decimal::from(200),
        "a calibrated record keeps the size"
    );
    drop(orders);
    assert!(
        !memory
            .recent_journal(20, None)
            .unwrap()
            .iter()
            .any(|e| e.kind == "calibration_probe")
    );
}

#[tokio::test]
async fn a_probe_below_the_venue_minimum_is_a_normal_refusal() {
    let memory = Arc::new(Memory::in_memory().unwrap());
    degraded(&memory);
    let (queen, exec) = queen_with(
        QueenDecision {
            actions: vec![trend_open(200)],
            rationale: "go".into(),
        },
        &memory,
    );
    let marks = HashMap::from([("BTCUSDT".to_string(), Decimal::from(100))]);
    queen.marks.write().await.extend(marks);
    queen.ledger.write().await.cash = Decimal::from(1_000);
    // 25% of 200 is 50, under this venue's 60 minimum.
    queen
        .cycle(
            &StubVenue {
                min_notional: Decimal::from(60),
            },
            Decimal::from(1_000),
        )
        .await;

    assert!(
        exec.orders.lock().unwrap().is_empty(),
        "no phantom probe reaches the venue"
    );
    let log = memory.recent_journal(20, None).unwrap();
    assert!(
        log.iter().any(|e| e.kind == "code_veto"),
        "the venue refusal is recorded: {log:?}"
    );
}
