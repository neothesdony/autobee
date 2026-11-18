use std::collections::HashMap;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use autobees::agent::r#loop::{DecisionMaker, LoopConfig, QueenLoop};
use autobees::agent::memory::{Memory, Playbook, Thesis};
use autobees::agent::perception::{ChoiceOutcome, FakeJudge};
use autobees::agent::tools::ToolCtx;
use autobees::agent::types::{Action, EdgeClass, QueenDecision, QueenIntent, Side};
use autobees::agent::validate::VenueView;
use autobees::archive::{Archive, utc_day};
use autobees::exchange::types::{
    Candle, ExchangeError, Executor, Fill, Funding, Instrument, MarketApi, OrderReq, Ticker,
    VenueAccount, VenueFill, VenuePosition,
};
use autobees::ledger::{Ledger, Position};
use rust_decimal::Decimal;
use tokio::sync::{Notify, RwLock};
use tokio_util::sync::CancellationToken;

struct FakeMaker(QueenDecision);

#[async_trait]
impl DecisionMaker for FakeMaker {
    async fn decide(&self, _ctx: &ToolCtx<'_>) -> QueenDecision {
        self.0.clone()
    }
}

struct QueueMaker(Mutex<VecDeque<QueenDecision>>);

#[async_trait]
impl DecisionMaker for QueueMaker {
    async fn decide(&self, _ctx: &ToolCtx<'_>) -> QueenDecision {
        self.0.lock().unwrap().pop_front().expect("queued decision")
    }
}

struct EvolvingMaker {
    cand: Mutex<VecDeque<QueenDecision>>,
    proposals: Arc<std::sync::atomic::AtomicUsize>,
}

#[async_trait]
impl DecisionMaker for EvolvingMaker {
    async fn decide(&self, _ctx: &ToolCtx<'_>) -> QueenDecision {
        QueenDecision::hold("live")
    }

    async fn decide_under(&self, _ctx: &ToolCtx<'_>, _playbook: &str) -> QueenDecision {
        self.cand
            .lock()
            .unwrap()
            .pop_front()
            .expect("candidate decision")
    }

    async fn propose_playbook(&self, _ctx: &ToolCtx<'_>) -> Option<String> {
        self.proposals
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Some(
            "## edge_thesis\nCANDIDATE\n## risk_model\nx\n## selection\nx\n## invalidation\nx\n## tool_preferences\nx\n"
                .into(),
        )
    }
}

struct StubVenue;

impl VenueView for StubVenue {
    fn symbol_exists(&self, _symbol: &str) -> bool {
        true
    }
    fn min_notional(&self, _symbol: &str) -> Decimal {
        Decimal::from(5)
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
        Decimal::from(10)
    }
    fn position_mark(&self, _symbol: &str) -> Decimal {
        Decimal::from(100)
    }
    fn position_side(&self, _symbol: &str) -> Option<Side> {
        Some(Side::Long)
    }
}

/// A venue whose minimum notional equals the size the Queen proposed, so a
/// quorum clamp that halves the order would fall below the venue floor.
struct MinNotionalVenue(Decimal);

impl VenueView for MinNotionalVenue {
    fn symbol_exists(&self, _symbol: &str) -> bool {
        true
    }
    fn min_notional(&self, _symbol: &str) -> Decimal {
        self.0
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
        Decimal::from(100)
    }
    fn position_side(&self, _symbol: &str) -> Option<Side> {
        None
    }
}

struct NoMacroVenue(StubVenue);

impl VenueView for NoMacroVenue {
    fn symbol_exists(&self, symbol: &str) -> bool {
        symbol != "macro"
    }
    fn min_notional(&self, symbol: &str) -> Decimal {
        self.0.min_notional(symbol)
    }
    fn bracket_max_leverage(&self, symbol: &str, notional: Decimal) -> f64 {
        self.0.bracket_max_leverage(symbol, notional)
    }
    fn lot_size(&self, symbol: &str) -> Decimal {
        self.0.lot_size(symbol)
    }
    fn tick_size(&self, symbol: &str) -> Decimal {
        self.0.tick_size(symbol)
    }
    fn position_qty(&self, symbol: &str) -> Decimal {
        self.0.position_qty(symbol)
    }
    fn position_mark(&self, symbol: &str) -> Decimal {
        self.0.position_mark(symbol)
    }
    fn position_side(&self, symbol: &str) -> Option<Side> {
        self.0.position_side(symbol)
    }
}

struct NoopExec;

#[async_trait]
impl Executor for NoopExec {
    async fn place(&self, _req: OrderReq) -> Result<Fill, ExchangeError> {
        Ok(Fill {
            symbol: "BTCUSDT".into(),
            side: Side::Long,
            qty: Decimal::ONE,
            price: Decimal::from(100),
            fee: Decimal::ZERO,
            leverage: 1.0,
        })
    }
}

struct RecordingExec {
    orders: Mutex<Vec<OrderReq>>,
    decisions_at_call: Mutex<Vec<i64>>,
    memory: Arc<Memory>,
    price: Decimal,
}

#[async_trait]
impl Executor for RecordingExec {
    async fn place(&self, req: OrderReq) -> Result<Fill, ExchangeError> {
        self.decisions_at_call
            .lock()
            .unwrap()
            .push(self.memory.decision_count().unwrap());
        self.orders.lock().unwrap().push(req.clone());
        Ok(Fill {
            symbol: req.symbol,
            // Mirror the venue: the caller names the exact base quantity, so
            // the fill cannot drift from the decision's size.
            qty: req.qty,
            side: req.side,
            price: self.price,
            fee: Decimal::ZERO,
            leverage: req.leverage,
        })
    }
}

/// A market that keeps the mark safe until the maker flips `breached`, then
/// reports a stop-breaching price. Candles advance their open time on every
/// call so the second tick is a candle-close trigger.
struct CycleMarket {
    breached: Arc<AtomicBool>,
    bar: AtomicI64,
}

#[async_trait]
impl MarketApi for CycleMarket {
    async fn candles(
        &self,
        _symbol: &str,
        _interval: &str,
        _limit: usize,
    ) -> Result<Vec<Candle>, ExchangeError> {
        let open_time = self.bar.fetch_add(1, Ordering::Relaxed) + 1;
        Ok(vec![Candle {
            open_time,
            open: Decimal::from(101),
            high: Decimal::from(101),
            low: Decimal::from(101),
            close: Decimal::from(101),
            volume: Decimal::ONE,
            quote_volume: Decimal::ONE,
            taker_buy_quote_volume: Decimal::ZERO,
        }])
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
        let price = if self.breached.load(Ordering::Relaxed) {
            Decimal::from(90)
        } else {
            Decimal::from(101)
        };
        Ok(Ticker {
            last: price,
            mark: Some(price),
        })
    }
}

/// A maker that blocks inside the cycle, standing in for a long model turn,
/// and flips the market to a breached stop the moment it starts thinking.
struct BlockingMaker {
    breached: Arc<AtomicBool>,
    started: Arc<Notify>,
    release: Arc<Notify>,
}

#[async_trait]
impl DecisionMaker for BlockingMaker {
    async fn decide(&self, _ctx: &ToolCtx<'_>) -> QueenDecision {
        self.breached.store(true, Ordering::Relaxed);
        self.started.notify_one();
        self.release.notified().await;
        QueenDecision::hold("released")
    }
}

fn open(size: i64) -> QueenIntent {
    QueenIntent {
        action: Action::Open,
        coin: Some("BTCUSDT".into()),
        side: Some(Side::Long),
        size_usd: Some(Decimal::from(size)),
        leverage: Some(1.0),
        stop_px: Some(Decimal::from(90)),
        take_profit_px: None,
        edge_class: EdgeClass::Funding,
        thesis: "funding flip".into(),
        invalidation: "funding normalises".into(),
        confidence: 0.6,
        evidence: Vec::new(),
    }
}

fn open_short(size: i64) -> QueenIntent {
    QueenIntent {
        action: Action::Open,
        coin: Some("BTCUSDT".into()),
        side: Some(Side::Short),
        size_usd: Some(Decimal::from(size)),
        leverage: Some(1.0),
        stop_px: Some(Decimal::from(110)),
        take_profit_px: None,
        edge_class: EdgeClass::Funding,
        thesis: "funding flip".into(),
        invalidation: "funding normalises".into(),
        confidence: 0.6,
        evidence: Vec::new(),
    }
}

fn close(size: i64) -> QueenIntent {
    QueenIntent {
        action: Action::Close,
        coin: Some("BTCUSDT".into()),
        side: Some(Side::Long),
        size_usd: Some(Decimal::from(size)),
        leverage: Some(1.0),
        stop_px: None,
        take_profit_px: None,
        edge_class: EdgeClass::Funding,
        thesis: "funding flip".into(),
        invalidation: "funding normalises".into(),
        confidence: 0.6,
        evidence: Vec::new(),
    }
}

fn trim(size: i64) -> QueenIntent {
    QueenIntent {
        action: Action::Trim,
        size_usd: Some(Decimal::from(size)),
        ..close(size)
    }
}

fn unpriced_close() -> QueenIntent {
    QueenIntent {
        size_usd: None,
        ..close(0)
    }
}

fn open_coin(coin: &str, size: i64) -> QueenIntent {
    QueenIntent {
        coin: Some(coin.into()),
        ..open(size)
    }
}

fn add_coin(coin: &str, size: i64) -> QueenIntent {
    QueenIntent {
        action: Action::Add,
        coin: Some(coin.into()),
        ..open(size)
    }
}

fn position(coin: &str, qty: Decimal, entry: Decimal, stop: Option<Decimal>) -> Position {
    Position {
        symbol: coin.into(),
        side: Side::Long,
        qty,
        entry,
        leverage: 1.0,
        stop_px: stop,
        take_profit_px: None,
    }
}

/// A maker that moves the mark before returning its decision, standing in for
/// the minutes a real model turn takes.
struct MarkMovingMaker {
    marks: Arc<RwLock<HashMap<String, Decimal>>>,
    mark: Decimal,
    decision: QueenDecision,
}

#[async_trait]
impl DecisionMaker for MarkMovingMaker {
    async fn decide(&self, _ctx: &ToolCtx<'_>) -> QueenDecision {
        self.marks.write().await.insert("BTCUSDT".into(), self.mark);
        self.decision.clone()
    }
}

/// A maker that loses a position while it thinks, standing in for the exit
/// guard closing a breached stop mid-turn.
struct PositionGoneMaker {
    ledger: Arc<RwLock<Ledger>>,
    decision: QueenDecision,
}

#[async_trait]
impl DecisionMaker for PositionGoneMaker {
    async fn decide(&self, _ctx: &ToolCtx<'_>) -> QueenDecision {
        self.ledger.write().await.positions.clear();
        self.decision.clone()
    }
}

fn build(
    memory: Arc<Memory>,
    maker: Box<dyn DecisionMaker>,
    exec: Arc<dyn Executor>,
    enabled: bool,
) -> QueenLoop {
    let queen = QueenLoop::new(
        memory,
        exec,
        maker,
        LoopConfig {
            agent_enabled: enabled,
            max_positions: 10,
            ..LoopConfig::default()
        },
    );
    // An order is sized at a price. The fixtures model a feed that has
    // already reached the coin; a test that needs another price overwrites
    // this before its cycle.
    queen
        .marks
        .try_write()
        .expect("a fresh loop has no marks contention")
        .insert("BTCUSDT".into(), Decimal::from(100));
    // The fixture models a live feed: a protection change is judged against a
    // mark with an age, and the age is only meaningful once the feed ticked.
    queen.note_marks_now();
    queen
}

#[tokio::test]
async fn open_upserts_thesis_and_close_closes_it() {
    let memory = Arc::new(Memory::in_memory().unwrap());
    let maker = QueueMaker(Mutex::new(VecDeque::from([
        QueenDecision {
            actions: vec![open(50)],
            rationale: "open".into(),
        },
        QueenDecision {
            actions: vec![close(50)],
            rationale: "close".into(),
        },
    ])));
    let queen = build(memory.clone(), Box::new(maker), Arc::new(NoopExec), true);

    queen.cycle(&StubVenue, Decimal::from(1_000)).await;

    let theses = memory.open_theses().unwrap();
    assert_eq!(theses.len(), 1);
    assert_eq!(theses[0].coin, "BTCUSDT");
    assert_eq!(theses[0].side, "long");
    assert_eq!(theses[0].thesis, "funding flip");
    assert_eq!(theses[0].invalidation, "funding normalises");
    assert_eq!(theses[0].edge_class, "funding");
    assert!(!theses[0].closed);

    queen.cycle(&StubVenue, Decimal::from(1_000)).await;

    assert!(memory.open_theses().unwrap().is_empty());
    let closed = memory.thesis_by_coin("BTCUSDT").unwrap().unwrap();
    assert!(closed.closed);

    queen.refresh_snapshot().await;
    assert_eq!(queen.snapshot.read().await.closed_trades, 1);

    // A fresh loop on the same memory must see the same count (restart-safe).
    let restarted = build(
        memory.clone(),
        Box::new(FakeMaker(QueenDecision::hold("restart"))),
        Arc::new(NoopExec),
        true,
    );
    restarted.refresh_snapshot().await;
    assert_eq!(restarted.snapshot.read().await.closed_trades, 1);
}

/// The exit action carries its own edge and confidence. Neither is the one the
/// position was opened on: a close must be attributed and scored at entry, or
/// the record rewrites itself after the fact.
#[tokio::test]
async fn a_close_is_attributed_and_scored_at_entry() {
    let memory = Arc::new(Memory::in_memory().unwrap());
    let maker = QueueMaker(Mutex::new(VecDeque::from([
        QueenDecision {
            actions: vec![open(50)],
            rationale: "open".into(),
        },
        QueenDecision {
            actions: vec![QueenIntent {
                edge_class: EdgeClass::MeanReversion,
                confidence: 0.95,
                ..close(50)
            }],
            rationale: "close".into(),
        },
    ])));
    let queen = build(memory.clone(), Box::new(maker), Arc::new(NoopExec), true);
    queen
        .marks
        .write()
        .await
        .insert("BTCUSDT".into(), Decimal::from(100));
    queen.cycle(&StubVenue, Decimal::from(1_000)).await;

    queen
        .marks
        .write()
        .await
        .insert("BTCUSDT".into(), Decimal::from(110));
    queen.cycle(&StubVenue, Decimal::from(1_000)).await;

    let trades = memory.closed_trades(10).unwrap();
    assert_eq!(trades.len(), 1);
    assert_eq!(
        trades[0].edge_class,
        EdgeClass::Funding,
        "the position was opened on funding, whatever the close says"
    );

    let rows = memory.calibration_rows(4).unwrap();
    assert_eq!(rows.len(), 1);
    assert!(
        (rows[0].said - 0.6).abs() < 1e-9,
        "the sample records the entry confidence, got {}",
        rows[0].said
    );
}

#[tokio::test]
async fn a_live_engine_refuses_new_risk_until_the_venue_book_is_known() {
    let memory = Arc::new(Memory::in_memory().unwrap());
    let maker = QueueMaker(Mutex::new(VecDeque::from([QueenDecision {
        actions: vec![open(50)],
        rationale: "open".into(),
    }])));
    let queen = QueenLoop::new(
        memory.clone(),
        Arc::new(NoopExec),
        Box::new(maker),
        LoopConfig {
            agent_enabled: true,
            mode: "live".into(),
            max_positions: 10,
            ..LoopConfig::default()
        },
    );

    // A live engine starts not knowing its book. Opening on that is exactly
    // how a second position gets opened on a coin the venue already holds.
    queen.cycle(&StubVenue, Decimal::from(1_000)).await;

    assert!(
        queen.ledger.read().await.positions.is_empty(),
        "no position may be opened before the venue has been read"
    );
    let vetoes = memory.recent_journal_kinds(&["code_veto"], 5).unwrap();
    assert!(
        vetoes
            .iter()
            .any(|entry| entry.text.contains("venue book not reconciled")),
        "the refusal must be a code veto naming the reason: {vetoes:?}"
    );
}

#[tokio::test]
async fn close_without_size_closes_the_full_position() {
    let memory = Arc::new(Memory::in_memory().unwrap());
    let exec = Arc::new(RecordingExec {
        orders: Mutex::new(Vec::new()),
        decisions_at_call: Mutex::new(Vec::new()),
        memory: memory.clone(),
        price: Decimal::from(100),
    });
    let maker = QueueMaker(Mutex::new(VecDeque::from([
        QueenDecision {
            actions: vec![open(50)],
            rationale: "open".into(),
        },
        QueenDecision {
            actions: vec![unpriced_close()],
            rationale: "close".into(),
        },
    ])));
    let queen = build(memory.clone(), Box::new(maker), exec.clone(), true);
    queen
        .marks
        .write()
        .await
        .insert("BTCUSDT".into(), Decimal::from(100));

    queen.cycle(&StubVenue, Decimal::from(1_000)).await;
    queen.cycle(&StubVenue, Decimal::from(1_000)).await;

    assert!(
        queen.ledger.read().await.positions.is_empty(),
        "an unpriced close must still exit the whole position"
    );
    assert_eq!(memory.closed_count().unwrap(), 1);
    let trades = memory.closed_trades(10).unwrap();
    assert_eq!(trades.len(), 1);
    assert_eq!(trades[0].coin, "BTCUSDT");
    assert_eq!(trades[0].pnl, Decimal::ZERO);

    let orders = exec.orders.lock().unwrap();
    assert_eq!(orders.len(), 2);
    assert_eq!(orders[1].notional, Decimal::from(50));
    assert!(orders[1].reduce_only);
}

#[tokio::test]
async fn close_without_position_is_rejected_and_not_recorded() {
    let memory = Arc::new(Memory::in_memory().unwrap());
    let exec = Arc::new(RecordingExec {
        orders: Mutex::new(Vec::new()),
        decisions_at_call: Mutex::new(Vec::new()),
        memory: memory.clone(),
        price: Decimal::from(100),
    });
    let queen = build(
        memory.clone(),
        Box::new(FakeMaker(QueenDecision {
            actions: vec![unpriced_close()],
            rationale: "close".into(),
        })),
        exec.clone(),
        true,
    );
    queen
        .marks
        .write()
        .await
        .insert("BTCUSDT".into(), Decimal::from(100));

    queen.cycle(&StubVenue, Decimal::from(1_000)).await;

    assert!(exec.orders.lock().unwrap().is_empty());
    assert_eq!(memory.closed_count().unwrap(), 0);
    let log = memory.recent_journal(20, None).unwrap();
    assert!(
        log.iter()
            .any(|e| e.text.contains("position already closed")),
        "an exit naming a coin with no position is a stale instruction"
    );
    assert!(
        !log.iter().any(|e| e.kind == "code_veto"),
        "it never became an order, so it is not a code refusal"
    );
}

#[tokio::test]
async fn evolution_promotes_a_better_candidate() {
    let memory = Arc::new(Memory::in_memory().unwrap());
    memory
        .record_trade("BTCUSDT", "trend", Decimal::from(1), None)
        .unwrap();
    memory.append_calibration(0.9, 0.0, 0.9).unwrap();
    let maker = EvolvingMaker {
        cand: Mutex::new(VecDeque::from([
            QueenDecision {
                actions: vec![open(100)],
                rationale: "open".into(),
            },
            QueenDecision {
                actions: vec![close(110)],
                rationale: "close".into(),
            },
        ])),
        proposals: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
    };
    let queen = QueenLoop::new(
        memory.clone(),
        Arc::new(NoopExec),
        Box::new(maker),
        LoopConfig {
            agent_enabled: true,
            max_positions: 10,
            evolve_trades: 1,
            shadow_trades: 2,
            supersede_min_samples: 1,
            ..LoopConfig::default()
        },
    );

    // A booted account holds its starting cash; the shadow window is seeded
    // from the book, so a zero-cash ledger would give the drawdown tolerance
    // no account to be a fraction of.
    queen.ledger.write().await.cash = Decimal::from(10_000);
    queen
        .marks
        .write()
        .await
        .insert("BTCUSDT".into(), Decimal::from(100));
    queen.cycle(&StubVenue, Decimal::from(10_000)).await;

    let snap = queen.snapshot.read().await;
    assert_eq!(snap.shadow_version, 1);
    assert_eq!(snap.shadow_decisions, 1);
    assert_eq!(snap.shadow_max, 2);
    drop(snap);

    queen
        .marks
        .write()
        .await
        .insert("BTCUSDT".into(), Decimal::from(110));
    queen.cycle(&StubVenue, Decimal::from(10_000)).await;

    let playbook = memory.current_playbook().unwrap();
    assert!(playbook.active);
    assert_eq!(playbook.version, 1);
    assert!(playbook.body.contains("CANDIDATE"));
}

#[tokio::test]
async fn a_queen_proposal_is_not_active_until_the_shadow_completes() {
    let memory = Arc::new(Memory::in_memory().unwrap());
    memory
        .record_trade("BTCUSDT", "trend", Decimal::from(1), None)
        .unwrap();
    memory.append_calibration(0.9, 0.0, 0.9).unwrap();
    let maker = EvolvingMaker {
        cand: Mutex::new(VecDeque::from([
            QueenDecision {
                actions: vec![open(100)],
                rationale: "open".into(),
            },
            QueenDecision {
                actions: vec![close(110)],
                rationale: "close".into(),
            },
        ])),
        proposals: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
    };
    let queen = QueenLoop::new(
        memory.clone(),
        Arc::new(NoopExec),
        Box::new(maker),
        LoopConfig {
            agent_enabled: true,
            max_positions: 10,
            evolve_trades: 1,
            shadow_trades: 2,
            supersede_min_samples: 1,
            playbook_auto_approve: true,
            ..LoopConfig::default()
        },
    );
    queen.ledger.write().await.cash = Decimal::from(10_000);
    queen
        .marks
        .write()
        .await
        .insert("BTCUSDT".into(), Decimal::from(100));
    queen.cycle(&StubVenue, Decimal::from(10_000)).await;

    // The proposal is stored but inactive; the window has one decision.
    assert_eq!(memory.current_playbook().unwrap().version, 0);
    let v1 = memory
        .playbook_versions()
        .unwrap()
        .into_iter()
        .find(|p| p.version == 1)
        .unwrap();
    assert!(!v1.active);
    let snap = queen.snapshot.read().await;
    assert_eq!(snap.shadow_version, 1);
    assert_eq!(snap.shadow_decisions, 1);
    assert_eq!(snap.shadow_max, 2);
    drop(snap);

    // The window survives a restart: a new loop loads it from the same memory.
    let restarted = QueenLoop::new(
        memory.clone(),
        Arc::new(NoopExec),
        Box::new(EvolvingMaker {
            cand: Mutex::new(VecDeque::new()),
            proposals: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        }),
        LoopConfig {
            agent_enabled: true,
            max_positions: 10,
            evolve_trades: 1,
            shadow_trades: 2,
            supersede_min_samples: 1,
            playbook_auto_approve: true,
            ..LoopConfig::default()
        },
    );
    {
        let guard = restarted.shadow.lock().await;
        let restored = guard.as_ref().expect("the window survives a restart");
        assert_eq!(restored.version, 1);
        assert_eq!(restored.decisions, 1);
    }

    queen
        .marks
        .write()
        .await
        .insert("BTCUSDT".into(), Decimal::from(110));
    queen.cycle(&StubVenue, Decimal::from(10_000)).await;

    let playbook = memory.current_playbook().unwrap();
    assert!(playbook.active);
    assert_eq!(playbook.version, 1);
    assert!(playbook.body.contains("CANDIDATE"));
}

#[tokio::test]
async fn a_degraded_calibration_still_reaches_the_proposal() {
    let memory = Arc::new(Memory::in_memory().unwrap());
    memory
        .record_trade("BTCUSDT", "trend", Decimal::from(1), None)
        .unwrap();
    // A degraded calibration is the supersedure trigger.
    memory.append_calibration(0.9, 0.0, 0.9).unwrap();
    let maker = EvolvingMaker {
        cand: Mutex::new(VecDeque::from([
            QueenDecision {
                actions: vec![open(100)],
                rationale: "open".into(),
            },
            QueenDecision {
                actions: vec![close(110)],
                rationale: "close".into(),
            },
        ])),
        proposals: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
    };
    let queen = QueenLoop::new(
        memory.clone(),
        Arc::new(NoopExec),
        Box::new(maker),
        LoopConfig {
            agent_enabled: true,
            max_positions: 10,
            evolve_trades: 1,
            shadow_trades: 2,
            supersede_brier: 0.35,
            supersede_min_samples: 1,
            ..LoopConfig::default()
        },
    );
    queen
        .marks
        .write()
        .await
        .insert("BTCUSDT".into(), Decimal::from(100));
    queen.cycle(&StubVenue, Decimal::from(10_000)).await;

    assert!(
        !memory.playbook_versions().unwrap().is_empty(),
        "degraded calibration still opens the supersedure path"
    );
}

#[tokio::test]
async fn evolution_does_not_repropose_after_restart() {
    let memory = Arc::new(Memory::in_memory().unwrap());
    memory
        .record_trade("BTCUSDT", "trend", Decimal::from(1), None)
        .unwrap();
    memory.append_calibration(0.9, 0.0, 0.9).unwrap();
    let config = || LoopConfig {
        agent_enabled: true,
        max_positions: 10,
        evolve_trades: 1,
        shadow_trades: 2,
        supersede_min_samples: 1,
        ..LoopConfig::default()
    };

    let first = QueenLoop::new(
        memory.clone(),
        Arc::new(NoopExec),
        Box::new(EvolvingMaker {
            cand: Mutex::new(VecDeque::from([QueenDecision {
                actions: vec![open(100)],
                rationale: "open".into(),
            }])),
            proposals: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        }),
        config(),
    );
    first
        .marks
        .write()
        .await
        .insert("BTCUSDT".into(), Decimal::from(100));
    first.cycle(&StubVenue, Decimal::from(10_000)).await;
    assert_eq!(memory.playbook_versions().unwrap().len(), 1);

    // Restart: same memory, same closed count. The cadence must not re-fire.
    // The window itself resumes, so the candidate queue still owes one turn.
    let restarted = QueenLoop::new(
        memory.clone(),
        Arc::new(NoopExec),
        Box::new(EvolvingMaker {
            cand: Mutex::new(VecDeque::from([QueenDecision::hold("cand")])),
            proposals: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        }),
        config(),
    );
    restarted
        .marks
        .write()
        .await
        .insert("BTCUSDT".into(), Decimal::from(100));
    restarted.cycle(&StubVenue, Decimal::from(10_000)).await;

    assert_eq!(memory.playbook_versions().unwrap().len(), 1);
}

#[tokio::test]
async fn evolution_discards_candidate_that_never_trades() {
    let memory = Arc::new(Memory::in_memory().unwrap());
    memory
        .record_trade("BTCUSDT", "trend", Decimal::from(1), None)
        .unwrap();
    memory.append_calibration(0.9, 0.0, 0.9).unwrap();
    let maker = EvolvingMaker {
        cand: Mutex::new(VecDeque::from([
            QueenDecision::hold("candidate hold"),
            QueenDecision::hold("candidate hold"),
        ])),
        proposals: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
    };
    let queen = QueenLoop::new(
        memory.clone(),
        Arc::new(NoopExec),
        Box::new(maker),
        LoopConfig {
            agent_enabled: true,
            max_positions: 10,
            evolve_trades: 1,
            shadow_trades: 2,
            supersede_min_samples: 1,
            ..LoopConfig::default()
        },
    );
    queen
        .marks
        .write()
        .await
        .insert("BTCUSDT".into(), Decimal::from(100));
    queen.cycle(&StubVenue, Decimal::from(10_000)).await;
    queen.cycle(&StubVenue, Decimal::from(10_000)).await;

    assert_eq!(memory.current_playbook().unwrap().version, 0);
    let versions = memory.playbook_versions().unwrap();
    assert_eq!(versions.len(), 1);
    assert!(!versions[0].active);
}

#[tokio::test]
async fn hold_journalled() {
    let memory = Arc::new(Memory::in_memory().unwrap());
    let queen = build(
        memory.clone(),
        Box::new(FakeMaker(QueenDecision::hold("no edge"))),
        Arc::new(NoopExec),
        true,
    );

    queen.cycle(&StubVenue, Decimal::from(1_000)).await;

    let log = memory.recent_journal(10, None).unwrap();
    assert!(log.iter().any(|e| e.kind == "hold" && e.text == "no edge"));
}

/// A cycle in which no model answered is not a model turn. It must wake the
/// board and leave the decision record alone.
#[tokio::test]
async fn a_transport_failure_is_not_a_decision() {
    let memory = Arc::new(Memory::in_memory().unwrap());
    let queen = build(
        memory.clone(),
        Box::new(FakeMaker(QueenDecision::hold(format!(
            "{} timed out",
            autobees::agent::brain::TRANSPORT_PREFIX
        )))),
        Arc::new(NoopExec),
        true,
    );

    queen.cycle(&StubVenue, Decimal::from(1_000)).await;

    assert!(
        memory.decision_rows().unwrap().is_empty(),
        "no model turn, no decision row"
    );
    let log = memory.recent_journal(10, None).unwrap();
    assert!(
        log.iter()
            .any(|e| e.kind == "hold" && e.text.contains("timed out"))
    );
}

/// A window is an A/B of decisions either book acted on. Two identical holds
/// carry no divergence, and 25 of them would fill the window without a single
/// comparison.
#[tokio::test]
async fn a_flat_cycle_does_not_advance_the_shadow() {
    let memory = Arc::new(Memory::in_memory().unwrap());
    for _ in 0..10 {
        memory
            .record_trade("BTCUSDT", "trend", Decimal::from(1), None)
            .unwrap();
    }
    let proposals = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let queen = build(
        memory.clone(),
        Box::new(EvolvingMaker {
            cand: Mutex::new(VecDeque::from([QueenDecision::hold("cand")])),
            proposals: proposals.clone(),
        }),
        Arc::new(NoopExec),
        true,
    );

    queen.cycle(&StubVenue, Decimal::from(1_000)).await;

    assert_eq!(
        proposals.load(Ordering::Relaxed),
        1,
        "ten closed trades open the cadence"
    );
    let window = queen.shadow.lock().await;
    let window = window.as_ref().expect("the cadence opened a window");
    assert_eq!(window.decisions, 0, "a hold must not advance the window");
}

/// A hold is not an order. Using it to record a macro read is not a code
/// refusal, and must not appear on the dashboard's veto card.
#[tokio::test]
async fn a_hold_on_a_non_symbol_is_not_a_code_veto() {
    let memory = Arc::new(Memory::in_memory().unwrap());
    let exec = Arc::new(RecordingExec {
        orders: Mutex::new(Vec::new()),
        decisions_at_call: Mutex::new(Vec::new()),
        memory: memory.clone(),
        price: Decimal::from(100),
    });
    let hold = QueenIntent {
        action: Action::Hold,
        coin: Some("macro".into()),
        side: None,
        size_usd: None,
        leverage: None,
        stop_px: None,
        take_profit_px: None,
        edge_class: EdgeClass::Other,
        thesis: "macro read".into(),
        invalidation: String::new(),
        confidence: 0.4,
        evidence: Vec::new(),
    };
    let queen = build(
        memory.clone(),
        Box::new(FakeMaker(QueenDecision {
            actions: vec![hold],
            rationale: "hold the macro read".into(),
        })),
        exec.clone(),
        true,
    );

    queen
        .cycle(&NoMacroVenue(StubVenue), Decimal::from(1_000))
        .await;

    assert!(exec.orders.lock().unwrap().is_empty());
    let log = memory.recent_journal(20, None).unwrap();
    assert!(
        !log.iter().any(|e| e.kind == "code_veto"),
        "a non-trade hold is not a code refusal"
    );
}

#[tokio::test]
async fn decision_persisted_before_execute() {
    let memory = Arc::new(Memory::in_memory().unwrap());
    let exec = Arc::new(RecordingExec {
        orders: Mutex::new(Vec::new()),
        decisions_at_call: Mutex::new(Vec::new()),
        memory: memory.clone(),
        price: Decimal::from(100),
    });
    let decision = QueenDecision {
        actions: vec![open(50)],
        rationale: "go".into(),
    };
    let queen = build(
        memory.clone(),
        Box::new(FakeMaker(decision)),
        exec.clone(),
        true,
    );

    queen.cycle(&StubVenue, Decimal::from(1_000)).await;

    let counts = exec.decisions_at_call.lock().unwrap();
    assert_eq!(counts.len(), 1);
    assert_eq!(counts[0], 1, "decision row must exist before execute");
}

#[tokio::test]
async fn sequential_margin() {
    let memory = Arc::new(Memory::in_memory().unwrap());
    let exec = Arc::new(RecordingExec {
        orders: Mutex::new(Vec::new()),
        decisions_at_call: Mutex::new(Vec::new()),
        memory: memory.clone(),
        price: Decimal::from(100),
    });
    let decision = QueenDecision {
        actions: vec![open(50), open(50)],
        rationale: "two".into(),
    };
    let queen = build(
        memory.clone(),
        Box::new(FakeMaker(decision)),
        exec.clone(),
        true,
    );

    queen.cycle(&StubVenue, Decimal::from(80)).await;

    assert_eq!(exec.orders.lock().unwrap().len(), 1);
    let log = memory.recent_journal(10, None).unwrap();
    assert!(log.iter().any(|e| e.text == "insufficient_margin"));
}

#[tokio::test]
async fn two_closes_place_one_order_and_leave_no_phantom() {
    let memory = Arc::new(Memory::in_memory().unwrap());
    let exec = Arc::new(RecordingExec {
        orders: Mutex::new(Vec::new()),
        decisions_at_call: Mutex::new(Vec::new()),
        memory: memory.clone(),
        price: Decimal::from(100),
    });
    let queen = build(
        memory.clone(),
        Box::new(FakeMaker(QueenDecision {
            actions: vec![unpriced_close(), unpriced_close()],
            rationale: "close twice".into(),
        })),
        exec.clone(),
        true,
    );
    queen
        .marks
        .write()
        .await
        .insert("BTCUSDT".into(), Decimal::from(100));
    queen.ledger.write().await.positions.insert(
        "BTCUSDT".into(),
        position("BTCUSDT", Decimal::ONE, Decimal::from(100), None),
    );

    queen.cycle(&StubVenue, Decimal::from(1_000)).await;

    assert_eq!(
        exec.orders.lock().unwrap().len(),
        1,
        "the second close must be refused, not sent as a fresh order"
    );
    assert!(
        queen.ledger.read().await.positions.is_empty(),
        "a duplicate close must never leave a phantom opposite position"
    );
    let log = memory.recent_journal(20, None).unwrap();
    assert!(
        log.iter()
            .any(|e| e.text.contains("position already closed")),
        "the duplicate close is journalled as a stale exit"
    );
    assert!(
        !log.iter().any(|e| e.kind == "code_veto"),
        "a stale exit is not a code refusal: the code did not refuse a trade"
    );
}

/// A close frees both a position slot and its initial margin, so the same
/// decision may rotate into a new coin. The old loop kept the pre-cycle
/// position count and never credited the released margin.
#[tokio::test]
async fn a_close_releases_margin_and_a_slot_for_the_next_open() {
    let memory = Arc::new(Memory::in_memory().unwrap());
    let exec = Arc::new(RecordingExec {
        orders: Mutex::new(Vec::new()),
        decisions_at_call: Mutex::new(Vec::new()),
        memory: memory.clone(),
        price: Decimal::from(100),
    });
    let queen = build(
        memory.clone(),
        Box::new(FakeMaker(QueenDecision {
            actions: vec![close(50), open_coin("ETHUSDT", 50)],
            rationale: "rotate".into(),
        })),
        exec.clone(),
        true,
    );
    queen
        .marks
        .write()
        .await
        .insert("BTCUSDT".into(), Decimal::from(100));
    queen
        .marks
        .write()
        .await
        .insert("ETHUSDT".into(), Decimal::from(100));
    {
        let mut ledger = queen.ledger.write().await;
        for i in 0..9 {
            let coin = format!("C{i}USDT");
            ledger.positions.insert(
                coin.clone(),
                position(&coin, Decimal::ONE, Decimal::from(100), None),
            );
        }
        ledger.positions.insert(
            "BTCUSDT".into(),
            position("BTCUSDT", Decimal::ONE, Decimal::from(100), None),
        );
    }

    queen.cycle(&StubVenue, Decimal::ZERO).await;

    {
        let orders = exec.orders.lock().unwrap();
        assert_eq!(orders.len(), 2, "the close must free a slot for the open");
        assert_eq!(orders[1].symbol, "ETHUSDT");
    }
    assert!(queen.ledger.read().await.positions.contains_key("ETHUSDT"));
    let log = memory.recent_journal(20, None).unwrap();
    assert!(
        !log.iter()
            .any(|e| e.kind == "code_veto" && e.text == "position_cap"),
        "a close must free a position slot in the same decision"
    );
    assert!(
        !log.iter()
            .any(|e| e.kind == "code_veto" && e.text == "insufficient_margin"),
        "a close must release its initial margin in the same decision"
    );
}

/// A trim is a quote amount at the CURRENT mark. The mark is captured before
/// the model turn; using that stale mark after a long turn sizes the trim at
/// the wrong quantity.
#[tokio::test]
async fn a_trim_sizes_at_the_mark_after_the_decision_returns() {
    let memory = Arc::new(Memory::in_memory().unwrap());
    let exec = Arc::new(RecordingExec {
        orders: Mutex::new(Vec::new()),
        decisions_at_call: Mutex::new(Vec::new()),
        memory: memory.clone(),
        price: Decimal::from(200),
    });
    let mut queen = build(
        memory.clone(),
        Box::new(FakeMaker(QueenDecision::hold("placeholder"))),
        exec.clone(),
        true,
    );
    queen.maker = Box::new(MarkMovingMaker {
        marks: queen.marks.clone(),
        mark: Decimal::from(200),
        decision: QueenDecision {
            actions: vec![trim(100)],
            rationale: "trim at the new mark".into(),
        },
    });
    queen
        .marks
        .write()
        .await
        .insert("BTCUSDT".into(), Decimal::from(100));
    queen.ledger.write().await.positions.insert(
        "BTCUSDT".into(),
        position("BTCUSDT", Decimal::from(10), Decimal::from(100), None),
    );

    queen.cycle(&StubVenue, Decimal::from(1_000)).await;

    let orders = exec.orders.lock().unwrap();
    assert_eq!(orders.len(), 1);
    assert_eq!(
        orders[0].qty,
        Decimal::new(5, 1),
        "100 USD at the post-decision mark of 200 is 0.5 base units"
    );
}

#[tokio::test]
async fn a_trim_records_partial_pnl_and_keeps_the_thesis() {
    let memory = Arc::new(Memory::in_memory().unwrap());
    memory
        .upsert_thesis(&Thesis {
            id: 0,
            coin: "BTCUSDT".into(),
            side: "long".into(),
            thesis: "funding flip".into(),
            invalidation: "funding normalises".into(),
            edge_class: "funding".into(),
            created: 0,
            closed: false,
            confidence: 0.5,
            entry_px: None,
            stop_px: None,
            size_usd: None,
        })
        .unwrap();
    let exec = Arc::new(RecordingExec {
        orders: Mutex::new(Vec::new()),
        decisions_at_call: Mutex::new(Vec::new()),
        memory: memory.clone(),
        price: Decimal::from(120),
    });
    let queen = build(
        memory.clone(),
        Box::new(FakeMaker(QueenDecision {
            actions: vec![trim(600)],
            rationale: "bank half".into(),
        })),
        exec.clone(),
        true,
    );
    queen
        .marks
        .write()
        .await
        .insert("BTCUSDT".into(), Decimal::from(120));
    queen.ledger.write().await.positions.insert(
        "BTCUSDT".into(),
        position("BTCUSDT", Decimal::from(10), Decimal::from(100), None),
    );

    queen.cycle(&StubVenue, Decimal::from(1_000)).await;

    assert_eq!(
        memory.closed_count().unwrap(),
        0,
        "a trim is not a full close and must not advance the evolution cadence"
    );
    let trades = memory.closed_trades(10).unwrap();
    assert_eq!(trades.len(), 1, "the trim's realised PnL is attributed");
    assert_eq!(trades[0].coin, "BTCUSDT");
    assert_eq!(trades[0].edge_class, EdgeClass::Funding);
    assert_eq!(
        trades[0].pnl,
        Decimal::from(100),
        "5 base units x 20 price gain"
    );
    assert_eq!(
        memory.calibration_summary().unwrap().0,
        0,
        "a partial exit does not score the entry twice"
    );
    assert!(
        !memory.open_theses().unwrap().is_empty(),
        "a partial exit leaves the thesis open"
    );
    assert_eq!(
        queen.ledger.read().await.positions["BTCUSDT"].qty,
        Decimal::from(5),
        "half the position remains"
    );
}

/// The turn can run for minutes, and the guard keeps the marks moving while it
/// does. Sizing on the margin from before the turn spends money a drawdown
/// already took: the paper venue does not check funds, so the overdraft would
/// be real rather than refused.
#[tokio::test]
async fn a_drawdown_during_the_turn_shrinks_the_margin() {
    let memory = Arc::new(Memory::in_memory().unwrap());
    let exec = Arc::new(RecordingExec {
        orders: Mutex::new(Vec::new()),
        decisions_at_call: Mutex::new(Vec::new()),
        memory: memory.clone(),
        price: Decimal::from(100),
    });
    let mut queen = build(
        memory.clone(),
        Box::new(FakeMaker(QueenDecision::hold("placeholder"))),
        exec.clone(),
        true,
    );
    queen.maker = Box::new(MarkMovingMaker {
        marks: queen.marks.clone(),
        mark: Decimal::from(40),
        decision: QueenDecision {
            actions: vec![open_coin("ETHUSDT", 400)],
            rationale: "size against last cycle's margin".into(),
        },
    });
    queen
        .marks
        .write()
        .await
        .insert("BTCUSDT".into(), Decimal::from(100));
    {
        let mut ledger = queen.ledger.write().await;
        ledger.cash = Decimal::from(1_000);
        ledger.positions.insert(
            "BTCUSDT".into(),
            position("BTCUSDT", Decimal::from(5), Decimal::from(100), None),
        );
        ledger.margin_used = Decimal::from(500);
    }

    // The caller's figure at the start of the turn: 1000 equity - 500 margin.
    queen.cycle(&StubVenue, Decimal::from(500)).await;

    assert!(
        exec.orders.lock().unwrap().is_empty(),
        "400 USD must not open on the 200 USD the drawdown left free"
    );
    let log = memory.recent_journal(20, None).unwrap();
    assert!(
        log.iter().any(|e| e.text == "insufficient_margin"),
        "the stale margin must be refused as unfunded"
    );
}

/// The guard can close a coin while the model is thinking. The model's exit for
/// that coin is then stale: it never became an order, so it must not be
/// reported as a code refusal on the board's veto card.
#[tokio::test]
async fn an_exit_for_a_coin_the_guard_already_closed_is_not_a_veto() {
    let memory = Arc::new(Memory::in_memory().unwrap());
    let exec = Arc::new(RecordingExec {
        orders: Mutex::new(Vec::new()),
        decisions_at_call: Mutex::new(Vec::new()),
        memory: memory.clone(),
        price: Decimal::from(100),
    });
    let mut queen = build(
        memory.clone(),
        Box::new(FakeMaker(QueenDecision::hold("placeholder"))),
        exec.clone(),
        true,
    );
    queen.maker = Box::new(PositionGoneMaker {
        ledger: queen.ledger.clone(),
        decision: QueenDecision {
            actions: vec![close(100)],
            rationale: "close the breached position".into(),
        },
    });
    queen
        .marks
        .write()
        .await
        .insert("BTCUSDT".into(), Decimal::from(100));
    {
        let mut ledger = queen.ledger.write().await;
        ledger.cash = Decimal::from(1_000);
        ledger.positions.insert(
            "BTCUSDT".into(),
            position("BTCUSDT", Decimal::ONE, Decimal::from(100), None),
        );
        ledger.margin_used = Decimal::from(100);
    }

    queen.cycle(&StubVenue, Decimal::from(900)).await;

    assert!(
        exec.orders.lock().unwrap().is_empty(),
        "there is nothing left to close"
    );
    let log = memory.recent_journal(20, None).unwrap();
    assert!(
        log.iter()
            .any(|e| e.text.contains("position already closed")),
        "the stale exit is journalled"
    );
    assert!(
        !log.iter().any(|e| e.kind == "code_veto"),
        "a race the guard won is not a code refusal"
    );
}

#[tokio::test]
async fn next_review_eta_tracks_the_scheduled_review() {
    let memory = Arc::new(Memory::in_memory().unwrap());
    let queen = build(
        memory,
        Box::new(FakeMaker(QueenDecision::hold("idle"))),
        Arc::new(NoopExec),
        true,
    );
    queen
        .last_scheduled_review_at
        .store(1_000_000, std::sync::atomic::Ordering::Relaxed);

    queen.refresh_snapshot().await;

    assert_eq!(
        queen.snapshot.read().await.next_review_at,
        Some(1_000_000 + 3_600),
        "the ETA is the scheduled review, not the last event-driven cycle"
    );
}

#[tokio::test]
async fn a_schema_rejection_still_refreshes_the_board() {
    let memory = Arc::new(Memory::in_memory().unwrap());
    let mut bad = open(50);
    bad.confidence = 2.0;
    let queen = build(
        memory.clone(),
        Box::new(FakeMaker(QueenDecision {
            actions: vec![bad],
            rationale: "bad confidence".into(),
        })),
        Arc::new(NoopExec),
        true,
    );

    queen.cycle(&StubVenue, Decimal::from(1_000)).await;

    let snap = queen.snapshot.read().await;
    let thought = snap.last_thought.as_deref().unwrap_or_default();
    assert!(
        thought.contains("confidence"),
        "a schema refusal must reach the board like every other hold; got {thought:?}"
    );
}

#[tokio::test]
async fn disabled_is_inert() {
    let memory = Arc::new(Memory::in_memory().unwrap());
    let exec = Arc::new(RecordingExec {
        orders: Mutex::new(Vec::new()),
        decisions_at_call: Mutex::new(Vec::new()),
        memory: memory.clone(),
        price: Decimal::from(100),
    });
    let queen = build(
        memory.clone(),
        Box::new(FakeMaker(QueenDecision::hold("should not run"))),
        exec.clone(),
        false,
    );

    queen.cycle(&StubVenue, Decimal::from(1_000)).await;

    assert!(exec.orders.lock().unwrap().is_empty());
    assert!(memory.recent_journal(10, None).unwrap().is_empty());
}

#[test]
fn new_loop_has_no_guard() {
    let memory = Arc::new(Memory::in_memory().unwrap());
    let queen = build(
        memory,
        Box::new(FakeMaker(QueenDecision::hold("x"))),
        Arc::new(NoopExec),
        true,
    );
    assert!(queen.guard.is_none());
}

#[tokio::test]
async fn hold_updates_protection_without_ordering() {
    let memory = Arc::new(Memory::in_memory().unwrap());
    let exec = Arc::new(RecordingExec {
        orders: Mutex::new(Vec::new()),
        decisions_at_call: Mutex::new(Vec::new()),
        memory: memory.clone(),
        price: Decimal::from(100),
    });
    let maker = FakeMaker(QueenDecision {
        actions: vec![QueenIntent {
            action: Action::Hold,
            coin: Some("BTCUSDT".into()),
            side: Some(Side::Long),
            size_usd: None,
            leverage: None,
            stop_px: Some(Decimal::from(82_500)),
            take_profit_px: Some(Decimal::from(84_000)),
            edge_class: EdgeClass::Trend,
            thesis: "trail".into(),
            invalidation: "below shelf".into(),
            confidence: 0.6,
            evidence: Vec::new(),
        }],
        rationale: "trail stop".into(),
    });
    let queen = build(memory, Box::new(maker), exec.clone(), true);
    queen.ledger.write().await.positions.insert(
        "BTCUSDT".into(),
        autobees::ledger::Position {
            symbol: "BTCUSDT".into(),
            side: Side::Long,
            qty: Decimal::ONE,
            entry: Decimal::from(82_700),
            leverage: 5.0,
            stop_px: None,
            take_profit_px: None,
        },
    );
    queen
        .marks
        .write()
        .await
        .insert("BTCUSDT".into(), Decimal::from(82_700));

    queen.cycle(&StubVenue, Decimal::from(10_000)).await;

    let ledger = queen.ledger.read().await;
    let pos = &ledger.positions["BTCUSDT"];
    assert_eq!(pos.stop_px, Some(Decimal::from(82_500)));
    assert_eq!(pos.take_profit_px, Some(Decimal::from(84_000)));
    assert!(
        exec.orders.lock().unwrap().is_empty(),
        "a hold action must never place an order"
    );
}

#[tokio::test]
async fn open_stores_protection_on_the_position() {
    let memory = Arc::new(Memory::in_memory().unwrap());
    let exec = Arc::new(RecordingExec {
        orders: Mutex::new(Vec::new()),
        decisions_at_call: Mutex::new(Vec::new()),
        memory: memory.clone(),
        price: Decimal::from(100),
    });
    let maker = FakeMaker(QueenDecision {
        actions: vec![QueenIntent {
            action: Action::Open,
            coin: Some("BTCUSDT".into()),
            side: Some(Side::Long),
            size_usd: Some(Decimal::from(100)),
            leverage: Some(1.0),
            stop_px: Some(Decimal::from(90)),
            take_profit_px: Some(Decimal::from(110)),
            edge_class: EdgeClass::Trend,
            thesis: "breakout".into(),
            invalidation: "back below".into(),
            confidence: 0.6,
            evidence: Vec::new(),
        }],
        rationale: "open".into(),
    });
    let queen = build(memory, Box::new(maker), exec.clone(), true);
    queen
        .marks
        .write()
        .await
        .insert("BTCUSDT".into(), Decimal::from(100));

    queen.cycle(&StubVenue, Decimal::from(10_000)).await;

    let ledger = queen.ledger.read().await;
    let pos = &ledger.positions["BTCUSDT"];
    assert_eq!(pos.stop_px, Some(Decimal::from(90)));
    assert_eq!(pos.take_profit_px, Some(Decimal::from(110)));
}

#[tokio::test]
async fn guard_tick_closes_breached_before_cycle() {
    let memory = Arc::new(Memory::in_memory().unwrap());
    let exec = Arc::new(RecordingExec {
        orders: Mutex::new(Vec::new()),
        decisions_at_call: Mutex::new(Vec::new()),
        memory: memory.clone(),
        price: Decimal::from(99),
    });
    let queen = build(
        memory.clone(),
        Box::new(FakeMaker(QueenDecision::hold("no edge"))),
        exec.clone(),
        true,
    )
    .with_guard(autobees::agent::guard::Guard::new(exec.clone()));

    {
        let mut ledger = queen.ledger.write().await;
        ledger.positions.insert(
            "BTCUSDT".into(),
            autobees::ledger::Position {
                symbol: "BTCUSDT".into(),
                side: Side::Long,
                qty: Decimal::ONE,
                entry: Decimal::from(100),
                leverage: 5.0,
                stop_px: Some(Decimal::from(100)),
                take_profit_px: None,
            },
        );
    }
    queen
        .marks
        .write()
        .await
        .insert("BTCUSDT".into(), Decimal::from(99));

    queen.note_marks_now();

    queen
        .guard
        .as_ref()
        .unwrap()
        .run(
            &queen.book,
            queen.venue_ok(),
            queen
                .market_updated_at
                .load(std::sync::atomic::Ordering::Relaxed),
            autobees::agent::guard::stale_limit_secs(queen.cfg.tick_secs),
            &queen.memory,
        )
        .await;

    assert!(
        queen.ledger.read().await.positions.is_empty(),
        "guard closed the breached position"
    );
    let orders = exec.orders.lock().unwrap();
    assert_eq!(orders.len(), 1);
    assert!(orders[0].reduce_only);
    assert_eq!(orders[0].symbol, "BTCUSDT");
    drop(orders);

    // A guard exit is a realised trade and belongs on the dashboard.
    assert_eq!(memory.closed_count().unwrap(), 1);
    let trades = memory.closed_trades(10).unwrap();
    assert_eq!(trades.len(), 1);
    assert_eq!(trades[0].coin, "BTCUSDT");
    assert_eq!(
        trades[0].edge_class,
        autobees::agent::types::EdgeClass::Other
    );
    assert_eq!(trades[0].pnl, Decimal::from(-1));
}

struct NeutralWorkers;

#[async_trait]
impl autobees::agent::workers::WorkerService for NeutralWorkers {
    async fn spawn(
        &self,
        spec: autobees::agent::workers::WorkerSpec,
        _ctx: &ToolCtx<'_>,
    ) -> autobees::agent::workers::WorkerMemo {
        autobees::agent::workers::WorkerMemo {
            name: spec.name,
            findings: "neutral".into(),
            numbers: std::collections::HashMap::from([("trend".to_string(), 0.0)]),
            confidence: 0.8,
            // The coin must be set: a memo with no coin matches no report, so
            // the coin reads as UNSENSED and the gate never reaches the
            // quorum. `channels::collect` does not fill it in.
            coin: spec.coin,
            ..Default::default()
        }
    }
}

/// price-structure supports a long (a washed-out setup), positioning supports a
/// long (open interest rising), and the flow channel is bearish —
/// `news_sentiment` is signed directly, so -1 is bearish and supports a
/// SHORT, which is what opposes this long. Two channels agree, one opposes.
struct TwoAgreeOneOpposes;

#[async_trait]
impl autobees::agent::workers::WorkerService for TwoAgreeOneOpposes {
    async fn spawn(
        &self,
        spec: autobees::agent::workers::WorkerSpec,
        _ctx: &ToolCtx<'_>,
    ) -> autobees::agent::workers::WorkerMemo {
        let numbers = match spec.name.as_str() {
            "price-structure" => std::collections::HashMap::from([
                ("trend".to_string(), 1.0),
                ("setup".to_string(), 1.0),
            ]),
            // Positioning says no, but it is telemetry and does not vote.
            "positioning" => std::collections::HashMap::from([("oi_delta_sign".to_string(), -1.0)]),
            _ => std::collections::HashMap::from([
                ("news_sentiment".to_string(), 1.0),
                ("mentions".to_string(), 3.0),
            ]),
        };
        autobees::agent::workers::WorkerMemo {
            name: spec.name,
            findings: "stub".into(),
            numbers,
            confidence: 0.8,
            coin: spec.coin,
            ..Default::default()
        }
    }
}

/// Two channels agreeing and one opposing must NOT be refused. This is the
/// defect being fixed: under the signed sum the opposing channel destroyed
/// one agreeing channel and the trade was refused as too weak.
#[tokio::test]
async fn two_agreeing_channels_and_one_opposing_still_open() {
    let memory = Arc::new(Memory::in_memory().unwrap());
    let exec = Arc::new(RecordingExec {
        orders: Mutex::new(Vec::new()),
        decisions_at_call: Mutex::new(Vec::new()),
        memory: memory.clone(),
        price: Decimal::from(100),
    });
    let queen = build(
        memory.clone(),
        Box::new(FakeMaker(QueenDecision {
            actions: vec![open(50)],
            rationale: "open".into(),
        })),
        exec.clone(),
        true,
    )
    .with_workers(Arc::new(TwoAgreeOneOpposes));

    queen.cycle(&StubVenue, Decimal::from(1_000)).await;

    assert_eq!(
        exec.orders.lock().unwrap().len(),
        1,
        "the trade must be placed"
    );
    let log = memory.recent_journal(20, None).unwrap();
    assert!(
        !log.iter().any(|e| e.text.contains("evidence veto")),
        "the quorum must not veto a coin with two agreeing channels"
    );
}

#[tokio::test]
async fn quorum_clamp_keeps_a_valid_order_at_the_venue_minimum() {
    let memory = Arc::new(Memory::in_memory().unwrap());
    let exec = Arc::new(RecordingExec {
        orders: Mutex::new(Vec::new()),
        decisions_at_call: Mutex::new(Vec::new()),
        memory: memory.clone(),
        price: Decimal::from(100),
    });
    let queen = build(
        memory.clone(),
        Box::new(FakeMaker(QueenDecision {
            actions: vec![open(50)],
            rationale: "open".into(),
        })),
        exec.clone(),
        true,
    )
    .with_workers(Arc::new(TwoAgreeOneOpposes));

    queen
        .cycle(&MinNotionalVenue(Decimal::from(50)), Decimal::from(1_000))
        .await;

    let orders = exec.orders.lock().unwrap();
    assert_eq!(
        orders.len(),
        1,
        "the order must not be vetoed after the quorum clamp"
    );
    assert_eq!(
        orders[0].notional,
        Decimal::from(50),
        "a valid order must not be clamped below the venue minimum"
    );
    drop(orders);
    let log = memory.recent_journal(20, None).unwrap();
    assert!(
        !log.iter().any(|e| e.text.contains("below_min_notional")),
        "the code must not veto its own clamp as below the venue minimum"
    );
}

/// A `LONG` card is advice. A Queen who is not convinced returns a hold and
/// the cycle places nothing: the card is not an order.
#[tokio::test]
async fn a_long_card_with_a_holding_queen_places_no_order() {
    let memory = Arc::new(Memory::in_memory().unwrap());
    let exec = Arc::new(RecordingExec {
        orders: Mutex::new(Vec::new()),
        decisions_at_call: Mutex::new(Vec::new()),
        memory: memory.clone(),
        price: Decimal::from(100),
    });
    let mut queen = build(
        memory.clone(),
        Box::new(FakeMaker(QueenDecision::hold(
            "recommendation not convincing",
        ))),
        exec.clone(),
        true,
    )
    .with_workers(Arc::new(MissingRangeWorkers))
    .with_market(Arc::new(StructureMarket {
        lower_lows: false,
        reclaim: true,
        breakdown: false,
        fail_15m: false,
    }))
    .with_judge(Arc::new(PerCoinJudge {
        answers: vec![("BTCUSDT", "LONG", 0.90)],
    }));
    queen.cfg.watchlist = vec!["BTCUSDT".into()];

    queen.cycle(&StubVenue, Decimal::from(1_000)).await;

    assert!(
        exec.orders.lock().unwrap().is_empty(),
        "a recommendation is not an order"
    );
}

/// A neutral board is advice, not a refusal. The card says no channel voted;
/// the Queen opened anyway, and the order-integrity checks let it through.
#[tokio::test]
async fn neutral_evidence_advises_and_the_queens_open_lands() {
    let memory = Arc::new(Memory::in_memory().unwrap());
    let exec = Arc::new(RecordingExec {
        orders: Mutex::new(Vec::new()),
        decisions_at_call: Mutex::new(Vec::new()),
        memory: memory.clone(),
        price: Decimal::from(100),
    });
    let queen = build(
        memory.clone(),
        Box::new(FakeMaker(QueenDecision {
            actions: vec![open(50)],
            rationale: "open".into(),
        })),
        exec.clone(),
        true,
    )
    .with_workers(Arc::new(NeutralWorkers));

    queen.cycle(&StubVenue, Decimal::from(1_000)).await;

    assert_eq!(
        exec.orders.lock().unwrap().len(),
        1,
        "a neutral board informs the choice; it does not refuse the order"
    );
    let log = memory.recent_journal(20, None).unwrap();
    assert!(
        !log.iter().any(|e| e.text.contains("evidence veto")),
        "the execution path no longer refuses on evidence"
    );
}

#[tokio::test]
async fn close_executes_under_neutral_evidence() {
    let memory = Arc::new(Memory::in_memory().unwrap());
    let exec = Arc::new(RecordingExec {
        orders: Mutex::new(Vec::new()),
        decisions_at_call: Mutex::new(Vec::new()),
        memory: memory.clone(),
        price: Decimal::from(100),
    });
    let queen = build(
        memory.clone(),
        Box::new(FakeMaker(QueenDecision {
            actions: vec![close(50)],
            rationale: "exit".into(),
        })),
        exec.clone(),
        true,
    )
    .with_workers(Arc::new(NeutralWorkers));

    queen.ledger.write().await.positions.insert(
        "BTCUSDT".into(),
        autobees::ledger::Position {
            symbol: "BTCUSDT".into(),
            side: Side::Long,
            qty: Decimal::ONE,
            entry: Decimal::from(100),
            leverage: 1.0,
            stop_px: None,
            take_profit_px: None,
        },
    );
    // A close is sized at the mark, so the coin needs one.
    queen
        .marks
        .write()
        .await
        .insert("BTCUSDT".into(), Decimal::from(100));

    queen.cycle(&StubVenue, Decimal::from(1_000)).await;

    let orders = exec.orders.lock().unwrap();
    assert_eq!(orders.len(), 1, "close is never clamped");
    assert!(orders[0].reduce_only);
}

struct MissingWorkers;

/// A guard that must flatten a breached position exactly once. The real
/// failure was one position closed three times: each close left a dust
/// remainder that still carried the breached stop.
#[tokio::test]
async fn guard_closes_a_breached_position_exactly_once() {
    let memory = Arc::new(Memory::in_memory().unwrap());
    let dir = tempfile::tempdir().unwrap();
    let archive = Arc::new(Archive::new(dir.path(), "paper", 1));
    let exec = Arc::new(RecordingExec {
        orders: Mutex::new(Vec::new()),
        decisions_at_call: Mutex::new(Vec::new()),
        memory: memory.clone(),
        price: Decimal::from(97),
    });
    let queen = build(
        memory.clone(),
        Box::new(FakeMaker(QueenDecision::hold("no action"))),
        exec.clone(),
        true,
    )
    .with_guard(autobees::agent::guard::Guard::new(exec.clone()))
    .with_archive(archive);

    queen.ledger.write().await.positions.insert(
        "BTCUSDT".into(),
        autobees::ledger::Position {
            symbol: "BTCUSDT".into(),
            side: Side::Long,
            qty: Decimal::new(125, 2),
            entry: Decimal::from(100),
            leverage: 1.0,
            stop_px: Some(Decimal::from(99)),
            take_profit_px: None,
        },
    );
    queen
        .marks
        .write()
        .await
        .insert("BTCUSDT".into(), Decimal::from(97));
    queen.note_marks_now();

    let closed = queen
        .guard
        .as_ref()
        .unwrap()
        .run(
            &queen.book,
            queen.venue_ok(),
            queen
                .market_updated_at
                .load(std::sync::atomic::Ordering::Relaxed),
            autobees::agent::guard::stale_limit_secs(queen.cfg.tick_secs),
            &queen.memory,
        )
        .await;
    assert_eq!(closed.closed, 1);
    assert_eq!(closed.unclosed, 0);
    assert!(
        queen.ledger.read().await.positions.is_empty(),
        "the guard must flatten the position, not leave dust"
    );

    // A second tick has nothing left to close.
    let closed = queen
        .guard
        .as_ref()
        .unwrap()
        .run(
            &queen.book,
            queen.venue_ok(),
            queen
                .market_updated_at
                .load(std::sync::atomic::Ordering::Relaxed),
            autobees::agent::guard::stale_limit_secs(queen.cfg.tick_secs),
            &queen.memory,
        )
        .await;
    assert_eq!(closed.closed, 0);
    assert_eq!(memory.closed_count().unwrap(), 1, "one close, one trade");

    // The guard's fill belongs in the same archive as the model's fills, or
    // the archive cannot reconstruct the book.
    let fills = std::fs::read_to_string(
        dir.path()
            .join("fills")
            .join(format!("{}.jsonl", utc_day())),
    )
    .expect("guard fill is archived");
    assert!(fills.contains("\"exit\":\"guard\""));
    assert!(fills.contains("BTCUSDT"));
}

/// The exit guard used to live only in the single main loop, so a stop
/// breached while the model was thinking waited for the whole turn. It now
/// runs on its own task and must close before the model returns.
#[tokio::test]
async fn the_guard_closes_a_stop_while_the_model_is_thinking() {
    let memory = Arc::new(Memory::in_memory().unwrap());
    let exec = Arc::new(RecordingExec {
        orders: Mutex::new(Vec::new()),
        decisions_at_call: Mutex::new(Vec::new()),
        memory: memory.clone(),
        price: Decimal::from(90),
    });
    let breached = Arc::new(AtomicBool::new(false));
    let started = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let market = Arc::new(CycleMarket {
        breached: breached.clone(),
        bar: AtomicI64::new(0),
    });
    let queen = Arc::new(
        QueenLoop::new(
            memory.clone(),
            exec.clone(),
            Box::new(BlockingMaker {
                breached: breached.clone(),
                started: started.clone(),
                release: release.clone(),
            }),
            LoopConfig {
                agent_enabled: true,
                tick_secs: 1,
                ..LoopConfig::default()
            },
        )
        .with_guard(autobees::agent::guard::Guard::new(exec.clone()))
        .with_market(market)
        .with_venue(Arc::new(StubVenue)),
    );
    queen
        .marks
        .write()
        .await
        .insert("BTCUSDT".into(), Decimal::from(101));
    queen.ledger.write().await.positions.insert(
        "BTCUSDT".into(),
        position(
            "BTCUSDT",
            Decimal::ONE,
            Decimal::from(100),
            Some(Decimal::from(100)),
        ),
    );

    let shutdown = CancellationToken::new();
    let handle = tokio::spawn(queen.clone().run(shutdown.clone()));

    tokio::time::timeout(Duration::from_secs(5), started.notified())
        .await
        .expect("a candle close must start the cycle");

    let closed = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if queen.ledger.read().await.positions.is_empty() {
                break true;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap_or(false);
    assert!(
        closed,
        "the guard must close a stop breached during a model turn"
    );

    release.notify_one();
    shutdown.cancel();
    let _ = tokio::time::timeout(Duration::from_secs(3), handle).await;
}

#[async_trait]
impl autobees::agent::workers::WorkerService for MissingWorkers {
    async fn spawn(
        &self,
        spec: autobees::agent::workers::WorkerSpec,
        _ctx: &ToolCtx<'_>,
    ) -> autobees::agent::workers::WorkerMemo {
        autobees::agent::workers::WorkerMemo {
            name: spec.name,
            missing: true,
            coin: spec.coin,
            ..Default::default()
        }
    }
}

/// A coin whose workers all failed carries no evidence. That is a reading on
/// the card ("no channel reported a signal"), not a refusal: the Queen may
/// still open, and the order-integrity checks decide whether it is placeable.
#[tokio::test]
async fn missing_worker_advises_and_the_queens_open_lands() {
    let memory = Arc::new(Memory::in_memory().unwrap());
    let exec = Arc::new(RecordingExec {
        orders: Mutex::new(Vec::new()),
        decisions_at_call: Mutex::new(Vec::new()),
        memory: memory.clone(),
        price: Decimal::from(100),
    });
    let queen = build(
        memory.clone(),
        Box::new(FakeMaker(QueenDecision {
            actions: vec![open(50)],
            rationale: "open".into(),
        })),
        exec.clone(),
        true,
    )
    .with_workers(Arc::new(MissingWorkers));

    queen.cycle(&StubVenue, Decimal::from(1_000)).await;

    assert_eq!(
        exec.orders.lock().unwrap().len(),
        1,
        "missing evidence is advice now, not a veto"
    );
    let log = memory.recent_journal(20, None).unwrap();
    assert!(
        !log.iter().any(|e| e.text.contains("evidence veto")),
        "the execution path no longer refuses on evidence"
    );
}

/// The live BATUSDT case: the channels disagree — one bullish, one bearish,
/// one neutral. The Queen was right about negative funding (shorts pay
/// longs) and the engine refused the trade in both directions.
struct ConflictedWorkers;

/// The channels genuinely disagree, and the disagreement nets toward the
/// side. The disagreement is carried by open interest (falling) against
/// price structure, news, and negative funding — so it survives the funding
/// inversion and the report is STILL conflicting under the new scoring.
/// This is the case the old hard veto refused in BOTH directions: under the
/// old scoring the report was also conflicting, so the old code vetoed it
/// as a conflict while the new code lets the net score decide.
struct NetBullishButConflictedWorkers;

#[async_trait]
impl autobees::agent::workers::WorkerService for ConflictedWorkers {
    async fn spawn(
        &self,
        spec: autobees::agent::workers::WorkerSpec,
        _ctx: &ToolCtx<'_>,
    ) -> autobees::agent::workers::WorkerMemo {
        let numbers = match spec.name.as_str() {
            "price-structure" => std::collections::HashMap::from([
                ("trend".to_string(), 1.0),
                ("setup".to_string(), 1.0),
            ]),
            // Open interest rising supports a long, but it is telemetry.
            "positioning" => std::collections::HashMap::from([("oi_delta_sign".to_string(), 1.0)]),
            _ => std::collections::HashMap::from([
                ("news_sentiment".to_string(), 1.0),
                ("mentions".to_string(), 3.0),
            ]),
        };
        autobees::agent::workers::WorkerMemo {
            name: spec.name,
            findings: "conflicted".into(),
            numbers,
            confidence: 0.8,
            coin: spec.coin,
            ..Default::default()
        }
    }
}

#[async_trait]
impl autobees::agent::workers::WorkerService for NetBullishButConflictedWorkers {
    async fn spawn(
        &self,
        spec: autobees::agent::workers::WorkerSpec,
        _ctx: &ToolCtx<'_>,
    ) -> autobees::agent::workers::WorkerMemo {
        let numbers = match spec.name.as_str() {
            "price-structure" => std::collections::HashMap::from([
                ("trend".to_string(), 1.0),
                ("setup".to_string(), 1.0),
            ]),
            // Open interest falling: the positioning channel says no.
            "positioning" => std::collections::HashMap::from([("oi_delta_sign".to_string(), -1.0)]),
            _ => std::collections::HashMap::from([
                ("news_sentiment".to_string(), 1.0),
                ("mentions".to_string(), 3.0),
            ]),
        };
        autobees::agent::workers::WorkerMemo {
            name: spec.name,
            findings: "conflicted but net bullish".into(),
            numbers,
            confidence: 0.8,
            coin: spec.coin,
            ..Default::default()
        }
    }
}

/// The live failure: the Queen opened a long with a rising price while the
/// other channels disagreed, and the engine refused the trade in BOTH
/// directions. The disagreement is reported, not subtracted from the
/// agreement, so the trade stands at the Queen's size.
#[tokio::test]
async fn a_conflicted_quorum_still_trades() {
    let memory = Arc::new(Memory::in_memory().unwrap());
    let exec = Arc::new(RecordingExec {
        orders: Mutex::new(Vec::new()),
        decisions_at_call: Mutex::new(Vec::new()),
        memory: memory.clone(),
        price: Decimal::from(100),
    });
    let queen = build(
        memory.clone(),
        Box::new(FakeMaker(QueenDecision {
            actions: vec![open(100)],
            rationale: "open".into(),
        })),
        exec.clone(),
        true,
    )
    .with_workers(Arc::new(ConflictedWorkers));

    queen.cycle(&StubVenue, Decimal::from(1_000)).await;

    let orders = exec.orders.lock().unwrap();
    assert_eq!(orders.len(), 1, "a conflicted quorum must still trade");
    assert!(!orders[0].reduce_only, "this is an open, not a reduction");
    // price structure and flow both support the long. The Queen's 100 is
    // final; there is no multiplier.
    assert_eq!(orders[0].notional, Decimal::from(100));
}

/// The conflict veto itself. The channels disagree AND the report is
/// conflicting, but the net score supports the side, so the trade stands.
/// Under the old side-independent veto this was refused in both directions.
#[tokio::test]
async fn a_genuinely_conflicted_quorum_that_nets_toward_the_side_trades() {
    let memory = Arc::new(Memory::in_memory().unwrap());
    let exec = Arc::new(RecordingExec {
        orders: Mutex::new(Vec::new()),
        decisions_at_call: Mutex::new(Vec::new()),
        memory: memory.clone(),
        price: Decimal::from(100),
    });
    let queen = build(
        memory.clone(),
        Box::new(FakeMaker(QueenDecision {
            actions: vec![open(100)],
            rationale: "open".into(),
        })),
        exec.clone(),
        true,
    )
    .with_workers(Arc::new(NetBullishButConflictedWorkers));

    queen.cycle(&StubVenue, Decimal::from(1_000)).await;

    let orders = exec.orders.lock().unwrap();
    assert_eq!(
        orders.len(),
        1,
        "a conflicted quorum whose net score supports the side must trade"
    );
    assert!(!orders[0].reduce_only, "this is an open, not a reduction");
    // trend +1 and flow +1 -> two agreeing channels; open interest -1 is
    // reported as an opposition, not subtracted. The Queen's 100 is final.
    assert_eq!(orders[0].notional, Decimal::from(100));
}

/// Evidence that nets against the side is a warning on the card, not a veto.
/// The Queen owns the choice; if she takes the short, it goes.
#[tokio::test]
async fn a_conflicted_quorum_that_nets_against_the_side_advises_only() {
    let memory = Arc::new(Memory::in_memory().unwrap());
    let exec = Arc::new(RecordingExec {
        orders: Mutex::new(Vec::new()),
        decisions_at_call: Mutex::new(Vec::new()),
        memory: memory.clone(),
        price: Decimal::from(100),
    });
    let queen = build(
        memory.clone(),
        Box::new(FakeMaker(QueenDecision {
            actions: vec![open_short(100)],
            rationale: "short".into(),
        })),
        exec.clone(),
        true,
    )
    .with_workers(Arc::new(NetBullishButConflictedWorkers));

    queen.cycle(&StubVenue, Decimal::from(1_000)).await;

    assert_eq!(
        exec.orders.lock().unwrap().len(),
        1,
        "the card reports the opposition; the Queen's short still goes"
    );
    let log = memory.recent_journal(20, None).unwrap();
    assert!(
        !log.iter().any(|e| e.text.contains("evidence veto")),
        "the execution path no longer refuses on evidence"
    );
}

/// A close must not be blocked by a missing price. Refusing to exit because
/// the feed is behind is the worst failure this system has.
#[tokio::test]
async fn close_works_without_a_mark() {
    let memory = Arc::new(Memory::in_memory().unwrap());
    let exec = Arc::new(RecordingExec {
        orders: Mutex::new(Vec::new()),
        decisions_at_call: Mutex::new(Vec::new()),
        memory: memory.clone(),
        price: Decimal::from(100),
    });
    let queen = build(
        memory.clone(),
        Box::new(FakeMaker(QueenDecision {
            actions: vec![unpriced_close()],
            rationale: "exit".into(),
        })),
        exec.clone(),
        true,
    );

    queen.ledger.write().await.positions.insert(
        "BTCUSDT".into(),
        autobees::ledger::Position {
            symbol: "BTCUSDT".into(),
            side: Side::Long,
            qty: Decimal::ONE,
            entry: Decimal::from(100),
            leverage: 1.0,
            stop_px: None,
            take_profit_px: None,
        },
    );
    // No mark for BTCUSDT at all.

    queen.cycle(&StubVenue, Decimal::from(1_000)).await;

    let orders = exec.orders.lock().unwrap();
    assert_eq!(orders.len(), 1, "a close must still go out");
    assert!(orders[0].reduce_only);
    assert_eq!(orders[0].side, Side::Short, "a close exits the long");
}

/// A judge that answers the reversion question with a fixed probability.
///
/// `FakeJudge::noul` returns `noul_p` for EVERY noul question, which is what
/// this needs: the loop's only noul call is the reversion question. Its
/// `choice` call errors, so `perceive` returns NO JUDGEMENT — and a missing
/// judgement does not skip the cycle, so the deep loop still runs and the
/// reading under test is reached. Neither affects the gate under test.
fn reversion_judge(p: f64) -> autobees::agent::perception::FakeJudge {
    autobees::agent::perception::FakeJudge {
        noul_p: p,
        ..Default::default()
    }
}

/// A judge that fails every call.
fn failing_judge() -> autobees::agent::perception::FakeJudge {
    autobees::agent::perception::FakeJudge {
        err: true,
        ..Default::default()
    }
}

/// The price-structure channel reports a downtrend AND a bullish setup for
/// an oversold coin: trend -1, setup +1. This is the live BCH case.
struct OversoldWithDowntrendWorkers;

#[async_trait]
impl autobees::agent::workers::WorkerService for OversoldWithDowntrendWorkers {
    async fn spawn(
        &self,
        spec: autobees::agent::workers::WorkerSpec,
        _ctx: &ToolCtx<'_>,
    ) -> autobees::agent::workers::WorkerMemo {
        let numbers = match spec.name.as_str() {
            "price-structure" => std::collections::HashMap::from([
                ("trend".to_string(), -1.0),
                ("setup".to_string(), 1.0),
            ]),
            "positioning" => std::collections::HashMap::from([
                // Negative funding: shorts pay longs, bullish for a long.
                ("funding_sign".to_string(), -1.0),
                ("oi_delta_sign".to_string(), 0.0),
            ]),
            _ => std::collections::HashMap::from([
                ("news_sentiment".to_string(), 1.0),
                ("mentions".to_string(), 3.0),
            ]),
        };
        autobees::agent::workers::WorkerMemo {
            name: spec.name,
            findings: "oversold with a downtrend".into(),
            numbers,
            confidence: 0.8,
            coin: spec.coin,
            ..Default::default()
        }
    }
}

/// A judge that answers a side per coin, keyed by the coin named in the state.
struct PerCoinJudge {
    answers: Vec<(&'static str, &'static str, f64)>,
}

#[async_trait]
impl autobees::agent::perception::Judge for PerCoinJudge {
    async fn noul(
        &self,
        _state: &str,
        _instructions: &str,
    ) -> Result<autobees::agent::perception::NoulOutcome, String> {
        Err("this judge answers only per-coin recommendations".into())
    }

    async fn choice(
        &self,
        state: &str,
        _instructions: &str,
        _options: &[autobees::agent::labels::ChoiceOption<'_>],
    ) -> Result<ChoiceOutcome, String> {
        for (coin, label, probability) in &self.answers {
            if state.contains(coin) {
                let rest = (1.0 - probability) / 2.0;
                let mut probabilities = HashMap::from([
                    ("LONG".to_string(), rest),
                    ("SHORT".to_string(), rest),
                    ("HOLD".to_string(), rest),
                ]);
                probabilities.insert((*label).to_string(), *probability);
                return Ok(ChoiceOutcome {
                    label: (*label).into(),
                    confidence: *probability,
                    probabilities,
                });
            }
        }
        Err("no answer for this coin".into())
    }
}

/// A `HOLD` card is advice about a coin, not a per-trade veto. The board has
/// a `LONG` card too, so the cycle reaches the deep loop; the Queen opens the
/// coin her card said to hold, and the order lands because the order-integrity
/// checks pass and nothing in the execution path reads a card.
#[tokio::test]
async fn a_hold_card_does_not_veto_the_queens_open() {
    let memory = Arc::new(Memory::in_memory().unwrap());
    let exec = Arc::new(RecordingExec {
        orders: Mutex::new(Vec::new()),
        decisions_at_call: Mutex::new(Vec::new()),
        memory: memory.clone(),
        price: Decimal::from(100),
    });
    let mut queen = build(
        memory.clone(),
        Box::new(FakeMaker(QueenDecision {
            actions: vec![open(50)],
            rationale: "I disagree with the card".into(),
        })),
        exec.clone(),
        true,
    )
    .with_workers(Arc::new(MissingRangeWorkers))
    .with_market(Arc::new(StructureMarket {
        lower_lows: false,
        reclaim: true,
        breakdown: false,
        fail_15m: false,
    }))
    .with_judge(Arc::new(PerCoinJudge {
        answers: vec![("BTCUSDT", "HOLD", 0.90), ("ETHUSDT", "LONG", 0.80)],
    }));
    queen.cfg.watchlist = vec!["BTCUSDT".into(), "ETHUSDT".into()];

    queen.cycle(&StubVenue, Decimal::from(1_000)).await;

    assert_eq!(
        exec.orders.lock().unwrap().len(),
        1,
        "the card advises; the Queen's action executes"
    );
}

/// The gate does not consult the judge, so a judge error cannot change the
/// outcome. The price structure supports the long on its setup reading, so
/// the trade stands whatever the judge says.
#[tokio::test]
async fn a_failing_judge_does_not_change_the_verdict() {
    let memory = Arc::new(Memory::in_memory().unwrap());
    let exec = Arc::new(RecordingExec {
        orders: Mutex::new(Vec::new()),
        decisions_at_call: Mutex::new(Vec::new()),
        memory: memory.clone(),
        price: Decimal::from(100),
    });
    let queen = build(
        memory.clone(),
        Box::new(FakeMaker(QueenDecision {
            actions: vec![open(100)],
            rationale: "oversold".into(),
        })),
        exec.clone(),
        true,
    )
    .with_workers(Arc::new(OversoldWithDowntrendWorkers))
    .with_judge(Arc::new(failing_judge()));

    queen.cycle(&StubVenue, Decimal::from(1_000)).await;

    let orders = exec.orders.lock().unwrap();
    assert_eq!(orders.len(), 1, "a failed judge must not cost the trade");
    assert_eq!(orders[0].notional, Decimal::from(100));
}

/// The live BCH case: an oversold coin making lower lows. The channel says
/// the price is falling (trend -1) and that it is washed out (setup +1).
/// A reversion long must be scored on the setup, and must trade.
#[tokio::test]
async fn a_reversion_long_is_scored_on_the_setup_reading() {
    let memory = Arc::new(Memory::in_memory().unwrap());
    let exec = Arc::new(RecordingExec {
        orders: Mutex::new(Vec::new()),
        decisions_at_call: Mutex::new(Vec::new()),
        memory: memory.clone(),
        price: Decimal::from(100),
    });
    let queen = build(
        memory.clone(),
        Box::new(FakeMaker(QueenDecision {
            actions: vec![open(100)],
            rationale: "oversold, shorts crowded".into(),
        })),
        exec.clone(),
        true,
    )
    .with_workers(Arc::new(OversoldWithDowntrendWorkers))
    .with_judge(Arc::new(reversion_judge(0.99)));

    queen.cycle(&StubVenue, Decimal::from(1_000)).await;

    let orders = exec.orders.lock().unwrap();
    assert_eq!(
        orders.len(),
        1,
        "a reversion long on a washed-out coin must trade"
    );
    assert!(!orders[0].reduce_only, "this is an open, not a reduction");
    // setup +1, funding -1 (inverted) +1, news +1 -> three channels agree.
    assert_eq!(orders[0].notional, Decimal::from(100));
}

/// A coin that is falling AND washed out supports a long on its setup
/// reading. Under the old rule the price structure was read on the trend
/// key alone, so this trade was refused; under the new rule it is allowed.
#[tokio::test]
async fn an_oversold_coin_in_a_downtrend_supports_the_long() {
    let memory = Arc::new(Memory::in_memory().unwrap());
    let exec = Arc::new(RecordingExec {
        orders: Mutex::new(Vec::new()),
        decisions_at_call: Mutex::new(Vec::new()),
        memory: memory.clone(),
        price: Decimal::from(100),
    });
    let queen = build(
        memory.clone(),
        Box::new(FakeMaker(QueenDecision {
            actions: vec![open(100)],
            rationale: "oversold, shorts crowded".into(),
        })),
        exec.clone(),
        true,
    )
    .with_workers(Arc::new(OversoldWithDowntrendWorkers));

    queen.cycle(&StubVenue, Decimal::from(1_000)).await;

    let orders = exec.orders.lock().unwrap();
    assert_eq!(
        orders.len(),
        1,
        "an oversold coin in a downtrend must support the long"
    );
    // price-structure (setup +1), positioning (funding -1 -> +1) and flow
    // (+1) all support the long: three channels, so the Queen's full size.
    assert_eq!(orders[0].notional, Decimal::from(100));
}

/// The judge does not rewrite the Queen's edge class.
///
/// The seven-way taxonomy was measured and rejected: the judge agreed
/// with the Queen 8/9 times, but the Queen declared `trend` for all three
/// refused trades even though their theses said "oversold ... capitulation
/// ... short-squeeze". The edge class is the Queen's to declare, and it
/// feeds the edge-attribution metric that retires never-paying classes.
#[tokio::test]
async fn the_judge_does_not_rewrite_the_queens_edge_class() {
    let memory = Arc::new(Memory::in_memory().unwrap());
    let exec = Arc::new(RecordingExec {
        orders: Mutex::new(Vec::new()),
        decisions_at_call: Mutex::new(Vec::new()),
        memory: memory.clone(),
        price: Decimal::from(100),
    });
    let maker = FakeMaker(QueenDecision {
        actions: vec![QueenIntent {
            edge_class: EdgeClass::MeanReversion,
            ..open(50)
        }],
        rationale: "oversold, short squeeze".into(),
    });
    // A judge that would name a DIFFERENT edge, if it were asked. Its label is
    // not one of the recommendation options, so it is no judgement at all and
    // the cycle reaches the deep loop; only the LABEL could change the edge
    // class, and that is exactly what must not happen.
    let judge = FakeJudge {
        choice: Some(ChoiceOutcome {
            label: "trend".into(),
            confidence: 0.9,
            probabilities: HashMap::from([
                ("LONG".to_string(), 0.9),
                ("SHORT".to_string(), 0.05),
                ("HOLD".to_string(), 0.05),
            ]),
        }),
        ..Default::default()
    };
    let queen = build(memory.clone(), Box::new(maker), exec, true).with_judge(Arc::new(judge));

    queen.cycle(&StubVenue, Decimal::from(1_000)).await;

    let theses = memory.open_theses().unwrap();
    assert_eq!(theses.len(), 1);
    assert_eq!(
        theses[0].edge_class, "mean-reversion",
        "the Queen's declared edge must survive the cycle"
    );
}

/// The position cap counts `open`, so the code used to size an `add` on an
/// unheld coin like an entry and insert an eleventh position. The add has
/// nothing to add to; it must be refused and recorded as a code veto.
#[tokio::test]
async fn an_add_on_an_unheld_coin_cannot_exceed_the_position_cap() {
    let memory = Arc::new(Memory::in_memory().unwrap());
    let exec = Arc::new(RecordingExec {
        orders: Mutex::new(Vec::new()),
        decisions_at_call: Mutex::new(Vec::new()),
        memory: memory.clone(),
        price: Decimal::from(100),
    });
    let queen = build(
        memory.clone(),
        Box::new(FakeMaker(QueenDecision {
            actions: vec![add_coin("ETHUSDT", 50)],
            rationale: "add".into(),
        })),
        exec.clone(),
        true,
    );
    queen
        .marks
        .write()
        .await
        .insert("ETHUSDT".into(), Decimal::from(100));
    {
        let mut ledger = queen.ledger.write().await;
        for i in 0..10 {
            let coin = format!("C{i}USDT");
            ledger.positions.insert(
                coin.clone(),
                position(&coin, Decimal::ONE, Decimal::from(100), None),
            );
        }
    }

    // The caller reports funded margin. `cycle` measures what the guard did
    // during the turn as a delta from this reading, so a lone add needs a
    // funded starting figure or it would be refused for insufficient margin
    // before the rule under test is reached.
    queen.cycle(&StubVenue, Decimal::from(1_000)).await;

    assert!(
        exec.orders.lock().unwrap().is_empty(),
        "an add with nothing to add to must not reach the executor"
    );
    let ledger = queen.ledger.read().await;
    assert!(!ledger.positions.contains_key("ETHUSDT"));
    assert_eq!(
        ledger.positions.len(),
        10,
        "the position cap is still ten after the refused add"
    );
    drop(ledger);

    let log = memory.recent_journal(20, None).unwrap();
    assert!(
        log.iter()
            .any(|e| e.kind == "code_veto" && e.text == "add_without_position"),
        "the refusal is a code veto, not a stale exit"
    );
    assert!(
        !log.iter()
            .any(|e| e.text.contains("position already closed")),
        "an add with no position is not an exit"
    );
}

/// A hold that repeats the levels already on the book is not a protection
/// event. Journaling it every cycle buries the real changes.
#[tokio::test]
async fn an_unchanged_protection_hold_writes_one_row() {
    let memory = Arc::new(Memory::in_memory().unwrap());
    let exec = Arc::new(RecordingExec {
        orders: Mutex::new(Vec::new()),
        decisions_at_call: Mutex::new(Vec::new()),
        memory: memory.clone(),
        price: Decimal::from(100),
    });
    let hold = QueenDecision {
        actions: vec![QueenIntent {
            action: Action::Hold,
            coin: Some("BTCUSDT".into()),
            side: Some(Side::Long),
            size_usd: None,
            leverage: None,
            stop_px: Some(Decimal::from(82_500)),
            take_profit_px: Some(Decimal::from(84_000)),
            edge_class: EdgeClass::Trend,
            thesis: "trail".into(),
            invalidation: "below shelf".into(),
            confidence: 0.6,
            evidence: Vec::new(),
        }],
        rationale: "trail stop".into(),
    };
    let queen = build(
        memory.clone(),
        Box::new(QueueMaker(Mutex::new(VecDeque::from([hold.clone(), hold])))),
        exec,
        true,
    );
    queen.ledger.write().await.positions.insert(
        "BTCUSDT".into(),
        Position {
            symbol: "BTCUSDT".into(),
            side: Side::Long,
            qty: Decimal::ONE,
            entry: Decimal::from(82_700),
            leverage: 5.0,
            stop_px: None,
            take_profit_px: None,
        },
    );
    queen
        .marks
        .write()
        .await
        .insert("BTCUSDT".into(), Decimal::from(82_700));

    queen.cycle(&StubVenue, Decimal::from(10_000)).await;
    queen.note_marks_now();
    queen.cycle(&StubVenue, Decimal::from(10_000)).await;

    let rows = memory.recent_journal_kinds(&["protect"], 10).unwrap();
    assert_eq!(
        rows.len(),
        1,
        "the second identical hold must not write again: {:?}",
        rows.iter().map(|r| r.text.as_str()).collect::<Vec<_>>()
    );
}

/// The 2026-11-04 19:46 HYPE cycle, replayed. The model had no market call
/// that cycle, copied a price from a six-hour-old journal line and the first
/// trade's stop, and moved a short's stop from 86.5 to 88.0 — widening the
/// per-unit risk from 2.8 to 4.3. The gate must refuse it and say why.
#[tokio::test]
async fn the_2026_11_04_hype_protection_change_is_refused() {
    let memory = Arc::new(Memory::in_memory().unwrap());
    let exec = Arc::new(RecordingExec {
        orders: Mutex::new(Vec::new()),
        decisions_at_call: Mutex::new(Vec::new()),
        memory: memory.clone(),
        price: Decimal::new(837, 1),
    });
    let decision = QueenDecision {
        actions: vec![QueenIntent {
            action: Action::Hold,
            coin: Some("HYPEUSDT".into()),
            side: Some(Side::Short),
            size_usd: None,
            leverage: None,
            stop_px: Some(Decimal::from(88)),
            take_profit_px: Some(Decimal::from(84)),
            edge_class: EdgeClass::Microstructure,
            thesis: "price ~87.5 below stop 88.0".into(),
            invalidation: String::new(),
            confidence: 0.55,
            evidence: Vec::new(),
        }],
        rationale: "HYPE short intact".into(),
    };
    let queen = build(
        memory.clone(),
        Box::new(FakeMaker(decision)),
        exec.clone(),
        true,
    );
    queen.ledger.write().await.positions.insert(
        "HYPEUSDT".into(),
        Position {
            symbol: "HYPEUSDT".into(),
            side: Side::Short,
            qty: Decimal::new(-59, 2),
            entry: Decimal::new(84665, 3),
            leverage: 5.0,
            stop_px: Some(Decimal::new(865, 1)),
            take_profit_px: Some(Decimal::from(83)),
        },
    );
    queen
        .marks
        .write()
        .await
        .insert("HYPEUSDT".into(), Decimal::new(837, 1));
    queen.note_marks_now();

    queen.cycle(&StubVenue, Decimal::from(10_000)).await;

    let ledger = queen.ledger.read().await;
    let pos = &ledger.positions["HYPEUSDT"];
    assert_eq!(
        pos.stop_px,
        Some(Decimal::new(865, 1)),
        "the stop must not widen"
    );
    assert_eq!(
        pos.take_profit_px,
        Some(Decimal::from(83)),
        "the take profit must not move"
    );

    let protect = memory.recent_journal_kinds(&["protect"], 10).unwrap();
    assert!(
        protect.is_empty(),
        "a refused change must not be journaled as a protection update"
    );
    let vetoes = memory.recent_journal_kinds(&["code_veto"], 10).unwrap();
    assert!(
        vetoes
            .iter()
            .any(|row| row.text == "protection_widens_risk"),
        "the veto reason must be visible: {:?}",
        vetoes
            .iter()
            .map(|row| row.text.as_str())
            .collect::<Vec<_>>()
    );
}

/// A live executor whose venue refuses every protective order. The engine
/// must journal the refusal: a stop that only moved in the local ledger is
/// not a stop, and the operator has to see that the venue disagrees.
struct RefusingProtection;

#[async_trait]
impl Executor for RefusingProtection {
    async fn place(&self, _req: OrderReq) -> Result<Fill, ExchangeError> {
        Err(ExchangeError::Other(
            "an order was not expected in this test".into(),
        ))
    }

    fn has_venue(&self) -> bool {
        true
    }

    async fn sync_protection(
        &self,
        symbol: &str,
        _side: Side,
        _qty: Decimal,
        _stop_px: Option<Decimal>,
        _take_profit_px: Option<Decimal>,
    ) -> Result<(), ExchangeError> {
        Err(ExchangeError::Other(format!(
            "venue refused protection for {symbol}"
        )))
    }
}

#[tokio::test]
async fn a_refused_venue_protection_is_journaled_not_hidden() {
    let memory = Arc::new(Memory::in_memory().unwrap());
    let hold = QueenDecision {
        actions: vec![QueenIntent {
            action: Action::Hold,
            coin: Some("BTCUSDT".into()),
            side: Some(Side::Long),
            size_usd: None,
            leverage: None,
            stop_px: Some(Decimal::from(82_500)),
            take_profit_px: Some(Decimal::from(84_000)),
            edge_class: EdgeClass::Trend,
            thesis: "trail".into(),
            invalidation: "below shelf".into(),
            confidence: 0.6,
            evidence: Vec::new(),
        }],
        rationale: "trail stop".into(),
    };
    let queen = build(
        memory.clone(),
        Box::new(FakeMaker(hold)),
        Arc::new(RefusingProtection),
        true,
    );
    queen.ledger.write().await.positions.insert(
        "BTCUSDT".into(),
        Position {
            symbol: "BTCUSDT".into(),
            side: Side::Long,
            qty: Decimal::ONE,
            entry: Decimal::from(82_700),
            leverage: 5.0,
            stop_px: None,
            take_profit_px: None,
        },
    );
    queen
        .marks
        .write()
        .await
        .insert("BTCUSDT".into(), Decimal::from(82_700));
    queen.note_marks_now();

    queen.cycle(&StubVenue, Decimal::from(10_000)).await;

    let refused = memory.recent_journal_kinds(&["protection"], 10).unwrap();
    assert!(
        refused
            .iter()
            .any(|row| row.text.contains("protection not synced for BTCUSDT")),
        "the venue refusal must be journaled: {:?}",
        refused
            .iter()
            .map(|row| row.text.as_str())
            .collect::<Vec<_>>()
    );
    let protect = memory.recent_journal_kinds(&["protect"], 10).unwrap();
    assert_eq!(protect.len(), 1, "the local intent still moved");
    assert_eq!(
        queen.ledger.read().await.positions["BTCUSDT"].stop_px,
        Some(Decimal::from(82_500))
    );
}

/// A fill the venue cannot price is not a placement failure. The book must not
/// pretend the position does not exist: reconcile is forced, the outcome is
/// journalled under its own kind, and no thesis is written for an entry that
/// was never booked.
struct UnpricedFillExec {
    orders: Mutex<Vec<OrderReq>>,
}

#[async_trait]
impl Executor for UnpricedFillExec {
    async fn place(&self, req: OrderReq) -> Result<Fill, ExchangeError> {
        self.orders.lock().unwrap().push(req.clone());
        Err(ExchangeError::FilledWithoutPrice {
            symbol: req.symbol,
            qty: req.qty,
            status: "FILLED".into(),
        })
    }
}

#[tokio::test]
async fn an_unpriced_fill_is_not_booked_and_is_journalled_as_unbooked() {
    let memory = Arc::new(Memory::in_memory().unwrap());
    let exec = Arc::new(UnpricedFillExec {
        orders: Mutex::new(Vec::new()),
    });
    let queen = build(
        memory.clone(),
        Box::new(FakeMaker(QueenDecision {
            actions: vec![open(50)],
            rationale: "open".into(),
        })),
        exec.clone(),
        true,
    );

    queen.cycle(&StubVenue, Decimal::from(1_000)).await;

    assert_eq!(exec.orders.lock().unwrap().len(), 1, "one order was sent");
    assert!(
        queen.ledger.read().await.positions.is_empty(),
        "an unpriced fill must not enter the book"
    );
    assert!(
        memory.open_theses().unwrap().is_empty(),
        "no thesis without a booked entry"
    );
    let rows = memory.recent_journal_kinds(&["unbooked_fill"], 5).unwrap();
    assert_eq!(rows.len(), 1, "the outcome has its own kind: {rows:?}");
    assert!(rows[0].text.contains("no price"), "{}", rows[0].text);
    assert!(rows[0].text.contains("FILLED"), "{}", rows[0].text);
    let vetoes = memory.recent_journal_kinds(&["code_veto"], 5).unwrap();
    assert!(
        !vetoes.iter().any(|e| e.text.contains("exec_error")),
        "a filled order is not a placement failure: {vetoes:?}"
    );
}

#[tokio::test]
async fn apply_exit_books_a_guard_close_once() {
    let memory = Arc::new(Memory::in_memory().unwrap());
    memory
        .upsert_thesis(&Thesis {
            id: 0,
            coin: "BTCUSDT".into(),
            side: "long".into(),
            thesis: "t".into(),
            invalidation: "i".into(),
            edge_class: "trend".into(),
            created: 0,
            closed: false,
            confidence: 0.6,
            entry_px: None,
            stop_px: None,
            size_usd: None,
        })
        .unwrap();
    let exec = Arc::new(NoopExec);
    let queen = build(
        memory.clone(),
        Box::new(FakeMaker(QueenDecision::hold("x"))),
        exec,
        true,
    );
    *queen.ledger.write().await = Ledger {
        cash: Decimal::from(1_000),
        margin_used: Decimal::ZERO,
        positions: HashMap::from([(
            "BTCUSDT".to_string(),
            position(
                "BTCUSDT",
                Decimal::ONE,
                Decimal::from(100),
                Some(Decimal::from(90)),
            ),
        )]),
    };
    let fill = Fill {
        symbol: "BTCUSDT".into(),
        side: Side::Short,
        qty: Decimal::ONE,
        price: Decimal::from(95),
        fee: Decimal::new(5, 2),
        leverage: 1.0,
    };

    let pnl = queen.book.apply_exit(&fill, "test", false).await;

    assert_eq!(pnl, Decimal::from(-5) - Decimal::new(5, 2));
    assert!(queen.ledger.read().await.positions.is_empty());
    assert_eq!(memory.closed_count().unwrap(), 1);
    assert_eq!(memory.calibration_rows(4).unwrap().len(), 1);
    assert_eq!(
        queen.marks.read().await.get("BTCUSDT"),
        Some(&Decimal::from(95))
    );
}

#[tokio::test]
async fn apply_exit_persists_the_paper_snapshot() {
    let memory = Arc::new(Memory::in_memory().unwrap());
    let queen = build(
        memory.clone(),
        Box::new(FakeMaker(QueenDecision::hold("x"))),
        Arc::new(NoopExec),
        true,
    );
    *queen.ledger.write().await = Ledger {
        cash: Decimal::from(1_000),
        margin_used: Decimal::ZERO,
        positions: HashMap::from([(
            "BTCUSDT".to_string(),
            position("BTCUSDT", Decimal::ONE, Decimal::from(100), None),
        )]),
    };
    let fill = Fill {
        symbol: "BTCUSDT".into(),
        side: Side::Short,
        qty: Decimal::ONE,
        price: Decimal::from(95),
        fee: Decimal::new(5, 2),
        leverage: 1.0,
    };

    queen.book.apply_exit(&fill, "test", false).await;

    let saved = memory
        .load_ledger("paper")
        .unwrap()
        .expect("paper snapshot");
    assert!(saved.ledger.positions.is_empty());
    assert_eq!(
        saved.ledger.cash,
        Decimal::from(1_000) - Decimal::from(5) - Decimal::new(5, 2)
    );
}

/// A venue that rejects every reduce-only order — the shape of `-2022
/// ReduceOnly Order is rejected` after the position was already closed — and
/// still reports the trade that filled it.
struct FailingCloseExec {
    fill: Option<VenueFill>,
    orders: Mutex<Vec<OrderReq>>,
    error: String,
}

#[async_trait]
impl Executor for FailingCloseExec {
    async fn place(&self, req: OrderReq) -> Result<Fill, ExchangeError> {
        self.orders.lock().unwrap().push(req);
        Err(ExchangeError::Other(self.error.clone()))
    }

    async fn last_fill(&self, _symbol: &str) -> Result<Option<VenueFill>, ExchangeError> {
        Ok(self.fill.clone())
    }
}

async fn close_fixture(fill: Option<VenueFill>) -> (Arc<Memory>, QueenLoop, Arc<FailingCloseExec>) {
    let memory = Arc::new(Memory::in_memory().unwrap());
    memory
        .upsert_thesis(&Thesis {
            id: 0,
            coin: "BTCUSDT".into(),
            side: "long".into(),
            thesis: "t".into(),
            invalidation: "i".into(),
            edge_class: "trend".into(),
            created: 0,
            closed: false,
            confidence: 0.6,
            entry_px: None,
            stop_px: None,
            size_usd: None,
        })
        .unwrap();
    let exec = Arc::new(FailingCloseExec {
        fill,
        orders: Mutex::new(Vec::new()),
        error: REDUCE_ONLY_REJECTED.into(),
    });
    let queen = build(
        memory.clone(),
        Box::new(FakeMaker(QueenDecision {
            actions: vec![close(1)],
            rationale: "x".into(),
        })),
        exec.clone(),
        true,
    );
    *queen.ledger.write().await = Ledger {
        cash: Decimal::from(1_000),
        margin_used: Decimal::ZERO,
        positions: HashMap::from([(
            "BTCUSDT".to_string(),
            position(
                "BTCUSDT",
                Decimal::ONE,
                Decimal::from(100),
                Some(Decimal::from(90)),
            ),
        )]),
    };
    (memory, queen, exec)
}

const REDUCE_ONLY_REJECTED: &str = "binance /fapi/v1/order 400 Bad Request: {\"code\":-2022,\"msg\":\"ReduceOnly Order is rejected.\"}";

fn venue_fill(qty: Decimal, price: Decimal, ts_ms: i64) -> VenueFill {
    VenueFill {
        symbol: "BTCUSDT".into(),
        side: Side::Short,
        qty,
        price,
        fee: Decimal::new(5, 2),
        ts_ms,
    }
}

#[tokio::test]
async fn a_rejected_reduce_only_close_is_booked_from_the_venue_fill() {
    let now = chrono::Utc::now().timestamp_millis();
    let (memory, queen, exec) =
        close_fixture(Some(venue_fill(Decimal::ONE, Decimal::from(95), now))).await;

    queen.cycle(&StubVenue, Decimal::from(1_000)).await;

    assert!(
        queen.ledger.read().await.positions.is_empty(),
        "the close must land"
    );
    assert_eq!(
        memory.closed_count().unwrap(),
        1,
        "the trade must be recorded"
    );
    assert_eq!(memory.calibration_rows(4).unwrap().len(), 1, "and scored");
    let vetoes = memory.recent_journal_kinds(&["code_veto"], 5).unwrap();
    assert!(
        !vetoes.iter().any(|e| e.text.contains("ReduceOnly")),
        "a filled close is not an exec error: {vetoes:?}"
    );
    assert_eq!(
        memory
            .recent_journal_kinds(&["close_recovered"], 5)
            .unwrap()
            .len(),
        1,
        "the recovery is journalled"
    );
    assert_eq!(exec.orders.lock().unwrap().len(), 1, "one close attempt");
}

#[tokio::test]
async fn a_stale_last_fill_does_not_book_the_close() {
    let stale = chrono::Utc::now().timestamp_millis() - 600_000;
    let (memory, queen, _) =
        close_fixture(Some(venue_fill(Decimal::ONE, Decimal::from(95), stale))).await;

    queen.cycle(&StubVenue, Decimal::from(1_000)).await;

    assert!(
        queen.ledger.read().await.positions.contains_key("BTCUSDT"),
        "an old fill is not this close"
    );
    assert_eq!(memory.closed_count().unwrap(), 0);
    let vetoes = memory.recent_journal_kinds(&["code_veto"], 5).unwrap();
    assert!(
        vetoes.iter().any(|e| e.text.contains("ReduceOnly")),
        "the rejection stands when the fill is stale: {vetoes:?}"
    );
}

#[tokio::test]
async fn a_partial_recovery_does_not_close_the_thesis() {
    let now = chrono::Utc::now().timestamp_millis();
    let (memory, queen, _) =
        close_fixture(Some(venue_fill(Decimal::new(4, 1), Decimal::from(95), now))).await;

    queen.cycle(&StubVenue, Decimal::from(1_000)).await;

    let positions = queen.ledger.read().await.positions.clone();
    let left = positions.get("BTCUSDT").expect("a remainder").qty;
    assert_eq!(left, Decimal::new(6, 1), "0.4 of 1.0 leaves 0.6");
    assert_eq!(memory.closed_count().unwrap(), 0, "a trim is not a close");
    assert_eq!(
        memory.calibration_rows(4).unwrap().len(),
        0,
        "a trim does not score the entry"
    );
    let trades = memory.closed_trades(10).unwrap();
    assert_eq!(trades.len(), 1, "but it is attributed");
    assert!(trades[0].partial, "as a partial, not a close");
}

/// A venue the engine only ever reads: it reports whatever book the test
/// wants and records every order it is asked to place.
struct FlatAccountExec {
    fill: Option<VenueFill>,
    account: VenueAccount,
    places: Mutex<Vec<OrderReq>>,
    syncs: Mutex<Vec<String>>,
}

#[async_trait]
impl Executor for FlatAccountExec {
    async fn place(&self, req: OrderReq) -> Result<Fill, ExchangeError> {
        self.places.lock().unwrap().push(req);
        Err(ExchangeError::Other("no orders".into()))
    }

    fn has_venue(&self) -> bool {
        true
    }

    async fn account(&self) -> Result<Option<VenueAccount>, ExchangeError> {
        Ok(Some(self.account.clone()))
    }

    async fn last_fill(&self, _symbol: &str) -> Result<Option<VenueFill>, ExchangeError> {
        Ok(self.fill.clone())
    }

    async fn sync_protection(
        &self,
        symbol: &str,
        _side: Side,
        _qty: Decimal,
        _stop_px: Option<Decimal>,
        _take_profit_px: Option<Decimal>,
    ) -> Result<(), ExchangeError> {
        self.syncs.lock().unwrap().push(symbol.to_string());
        Ok(())
    }
}

fn venue_account(wallet: i64) -> VenueAccount {
    VenueAccount {
        wallet: Decimal::from(wallet),
        equity: Decimal::from(wallet),
        positions: Vec::new(),
        orphan_orders: Vec::new(),
    }
}

fn live_queen(
    memory: Arc<Memory>,
    exec: Arc<dyn Executor>,
    venue: Option<Arc<dyn VenueView>>,
    venue_config: Option<String>,
) -> QueenLoop {
    let mut cfg = LoopConfig {
        agent_enabled: true,
        max_positions: 10,
        mode: "live".into(),
        ..LoopConfig::default()
    };
    if let Some(v) = venue_config {
        cfg.venue = v;
    }
    let mut queen = QueenLoop::new(
        memory,
        exec,
        Box::new(FakeMaker(QueenDecision::hold("x"))),
        cfg,
    );
    if let Some(v) = venue {
        queen = queen.with_venue(v);
    }
    queen
}

fn local_book(cash: i64, positions: Vec<Position>) -> Ledger {
    Ledger {
        cash: Decimal::from(cash),
        margin_used: Decimal::ZERO,
        positions: positions
            .into_iter()
            .map(|p| (p.symbol.clone(), p))
            .collect(),
    }
}

#[tokio::test]
async fn reconcile_books_a_position_the_venue_closed() {
    let memory = Arc::new(Memory::in_memory_with_mode("live").unwrap());
    let exec = Arc::new(FlatAccountExec {
        fill: Some(VenueFill {
            symbol: "BTCUSDT".into(),
            side: Side::Short,
            qty: Decimal::ONE,
            price: Decimal::from(75),
            fee: Decimal::ZERO,
            ts_ms: chrono::Utc::now().timestamp_millis(),
        }),
        account: venue_account(975),
        places: Mutex::new(Vec::new()),
        syncs: Mutex::new(Vec::new()),
    });
    let queen = live_queen(memory.clone(), exec, Some(Arc::new(StubVenue)), None);
    *queen.ledger.write().await = local_book(
        1_000,
        vec![position("BTCUSDT", Decimal::ONE, Decimal::from(100), None)],
    );

    assert!(queen.reconcile().await);

    assert_eq!(
        memory.closed_count().unwrap(),
        1,
        "the vanished close is booked"
    );
    assert_eq!(queen.ledger.read().await.cash, Decimal::from(975));
    assert!(queen.ledger.read().await.positions.is_empty());
    let rows = memory.recent_journal(10, None).unwrap();
    assert!(
        !rows.iter().any(|e| e.text.contains("unbooked_pnl")),
        "a booked close is not unbooked: {rows:?}"
    );
}

#[tokio::test]
async fn reconcile_without_a_fill_reports_unbooked_pnl() {
    let memory = Arc::new(Memory::in_memory_with_mode("live").unwrap());
    let exec = Arc::new(FlatAccountExec {
        fill: None,
        account: venue_account(975),
        places: Mutex::new(Vec::new()),
        syncs: Mutex::new(Vec::new()),
    });
    let queen = live_queen(memory.clone(), exec, Some(Arc::new(StubVenue)), None);
    *queen.ledger.write().await = local_book(
        1_000,
        vec![position("BTCUSDT", Decimal::ONE, Decimal::from(100), None)],
    );

    assert!(queen.reconcile().await);

    assert_eq!(memory.closed_count().unwrap(), 0, "nothing was booked");
    assert_eq!(queen.ledger.read().await.cash, Decimal::from(975));
    let rows = memory.recent_journal(10, None).unwrap();
    assert!(
        rows.iter().any(|e| e.text.contains("unbooked_pnl")),
        "the loss must not disappear: {rows:?}"
    );
}

/// Write the wallet checkpoint a previous process would have left behind.
fn set_wallet_checkpoint(memory: &Memory, venue: &str, wallet: i64, booked: i64) {
    memory
        .set_meta(
            &format!("wallet:live:{venue}"),
            &format!(r#"{{"wallet":"{wallet}","booked":"{booked}","ts":0}}"#),
        )
        .unwrap();
    memory.set_active_venue(venue).unwrap();
}

fn flat_exec(account: VenueAccount) -> Arc<FlatAccountExec> {
    Arc::new(FlatAccountExec {
        fill: None,
        account,
        places: Mutex::new(Vec::new()),
        syncs: Mutex::new(Vec::new()),
    })
}

/// The process was down while the venue lost 25 USDT. The next boot must not
/// reset the baseline and forget it: the wallet moved and no booked trade
/// explains the move, so the loss becomes one explicit adjustment row.
#[tokio::test]
async fn a_restart_does_not_absorb_an_unbooked_wallet_move() {
    let memory = Arc::new(Memory::in_memory_with_mode("live").unwrap());
    set_wallet_checkpoint(&memory, "mainnet", 1_000, 0);
    let queen = live_queen(
        memory.clone(),
        flat_exec(venue_account(975)),
        Some(Arc::new(StubVenue)),
        None,
    );
    *queen.ledger.write().await = local_book(1_000, Vec::new());

    assert!(queen.reconcile().await);

    assert_eq!(
        memory.adjustment_total().unwrap(),
        Decimal::from(-25),
        "the wallet move must be booked, not absorbed"
    );
    assert_eq!(
        queen.ledger.read().await.cash,
        Decimal::from(975),
        "the venue still owns the cash"
    );
    let rows = memory.recent_journal(10, None).unwrap();
    assert!(
        rows.iter().any(|e| e.text.contains("unbooked_pnl")),
        "the loss must be named: {rows:?}"
    );
}

/// A trade that is already in the book explains the wallet move, so the audit
/// must not book the same money twice.
#[tokio::test]
async fn a_booked_trade_is_not_double_counted_by_the_audit() {
    let memory = Arc::new(Memory::in_memory_with_mode("live").unwrap());
    set_wallet_checkpoint(&memory, "mainnet", 1_000, 0);
    memory
        .record_trade("BTCUSDT", "trend", Decimal::from(10), None)
        .unwrap();
    let queen = live_queen(
        memory.clone(),
        flat_exec(venue_account(1_010)),
        Some(Arc::new(StubVenue)),
        None,
    );
    *queen.ledger.write().await = local_book(1_010, Vec::new());

    assert!(queen.reconcile().await);

    assert_eq!(
        memory.adjustment_total().unwrap(),
        Decimal::ZERO,
        "the +10 is already a trade row"
    );
    assert_eq!(memory.closed_count().unwrap(), 1);
}

/// An adjustment explains cash; it is not an edge the Queen traded. It must
/// stay out of the cadence, the calibration and the prompt's attribution.
#[tokio::test]
async fn an_adjustment_is_not_a_strategy_trade() {
    let memory = Arc::new(Memory::in_memory_with_mode("live").unwrap());
    set_wallet_checkpoint(&memory, "mainnet", 1_000, 0);
    let queen = live_queen(
        memory.clone(),
        flat_exec(venue_account(975)),
        Some(Arc::new(StubVenue)),
        None,
    );
    *queen.ledger.write().await = local_book(1_000, Vec::new());

    assert!(queen.reconcile().await);

    assert_eq!(memory.adjustment_total().unwrap(), Decimal::from(-25));
    assert_eq!(memory.closed_count().unwrap(), 0, "not a closed trade");
    assert!(
        memory.closed_trades(10).unwrap().is_empty(),
        "not an attributed edge"
    );
    assert!(
        memory.calibration_rows(4).unwrap().is_empty(),
        "not a scored entry"
    );
    assert!(
        !memory
            .context_pack(None, 8_000, 0)
            .unwrap()
            .contains("ADJUSTMENT"),
        "no edge class may be invented for it"
    );
}

/// Demo and mainnet share one mode. Switching the venue changes the wallet by
/// thousands with no trade behind it; a checkpoint keyed by mode alone would
/// book that as an enormous loss.
#[tokio::test]
async fn a_venue_switch_does_not_book_the_balance_change() {
    let memory = Arc::new(Memory::in_memory_with_mode("live").unwrap());
    set_wallet_checkpoint(&memory, "demo", 2_790, 0);
    let queen = live_queen(
        memory.clone(),
        flat_exec(venue_account(447)),
        Some(Arc::new(StubVenue)),
        None,
    );
    *queen.ledger.write().await = local_book(447, Vec::new());

    assert!(queen.reconcile().await);

    assert_eq!(
        memory.adjustment_total().unwrap(),
        Decimal::ZERO,
        "a new venue starts a new baseline"
    );
    assert!(
        memory.meta("wallet:live:mainnet").unwrap().is_some(),
        "the mainnet baseline is written"
    );
    assert!(
        memory.meta("wallet:live:demo").unwrap().is_some(),
        "the demo baseline is not overwritten"
    );
}

/// Switching back is the same event. The demo checkpoint is old, and the rows
/// booked on mainnet are not demo `PnL`, so the first demo cycle after the
/// switch must rebaseline instead of booking the other venue's trades.
#[tokio::test]
async fn a_venue_switch_back_does_not_book_the_other_venues_trades() {
    let memory = Arc::new(Memory::in_memory_with_mode("live").unwrap());
    set_wallet_checkpoint(&memory, "demo", 2_790, 0);
    memory.set_active_venue("mainnet").unwrap();
    // A mainnet trade that the demo baseline knows nothing about.
    memory
        .record_trade("BTCUSDT", "trend", Decimal::from(10), None)
        .unwrap();
    let queen = live_queen(
        memory.clone(),
        flat_exec(venue_account(2_800)),
        Some(Arc::new(StubVenue)),
        Some("demo".into()),
    );
    *queen.ledger.write().await = local_book(2_800, Vec::new());

    assert!(queen.reconcile().await);

    assert_eq!(
        memory.adjustment_total().unwrap(),
        Decimal::ZERO,
        "a venue switch is not a loss"
    );
    assert_eq!(memory.active_venue().unwrap().as_deref(), Some("demo"));
}

/// The per-symbol branch books a vanished position, then the audit checks the
/// same window. The two must not book the same gap twice, and a restart on the
/// new baseline must not book it a third time.
#[tokio::test]
async fn a_second_reconcile_does_not_book_the_same_gap_twice() {
    let memory = Arc::new(Memory::in_memory_with_mode("live").unwrap());
    set_wallet_checkpoint(&memory, "mainnet", 1_000, 0);
    let queen = live_queen(
        memory.clone(),
        flat_exec(venue_account(975)),
        Some(Arc::new(StubVenue)),
        None,
    );
    *queen.ledger.write().await = local_book(
        1_000,
        vec![position("BTCUSDT", Decimal::ONE, Decimal::from(100), None)],
    );

    assert!(queen.reconcile().await);
    assert_eq!(memory.adjustment_total().unwrap(), Decimal::from(-25));

    // A restart: a fresh loop on the same memory, already flat at the wallet.
    let restarted = live_queen(
        memory.clone(),
        flat_exec(venue_account(975)),
        Some(Arc::new(StubVenue)),
        None,
    );
    *restarted.ledger.write().await = local_book(975, Vec::new());
    assert!(restarted.reconcile().await);

    assert_eq!(
        memory.adjustment_total().unwrap(),
        Decimal::from(-25),
        "the gap is booked once, not once per path"
    );
}

/// A failed checkpoint write leaves the old anchor in place. The adjustment
/// row is already part of the booked total, so the next check must treat the
/// move as explained rather than booking it again.
#[tokio::test]
async fn a_stale_checkpoint_does_not_double_book_an_adjustment() {
    let memory = Arc::new(Memory::in_memory_with_mode("live").unwrap());
    set_wallet_checkpoint(&memory, "mainnet", 1_000, 0);
    // The row landed but the checkpoint write did not: the anchor still says
    // wallet 1_000 and booked 0.
    memory.record_adjustment(Decimal::from(-25)).unwrap();
    let queen = live_queen(
        memory.clone(),
        flat_exec(venue_account(975)),
        Some(Arc::new(StubVenue)),
        None,
    );
    *queen.ledger.write().await = local_book(975, Vec::new());

    assert!(queen.reconcile().await);

    assert_eq!(
        memory.adjustment_total().unwrap(),
        Decimal::from(-25),
        "the existing row already explains the move"
    );
}

#[tokio::test]
async fn a_guard_close_is_not_booked_again_by_reconcile() {
    let memory = Arc::new(Memory::in_memory_with_mode("live").unwrap());
    let exec = Arc::new(FlatAccountExec {
        fill: Some(VenueFill {
            symbol: "BTCUSDT".into(),
            side: Side::Short,
            qty: Decimal::ONE,
            price: Decimal::from(75),
            fee: Decimal::ZERO,
            ts_ms: chrono::Utc::now().timestamp_millis(),
        }),
        account: venue_account(975),
        places: Mutex::new(Vec::new()),
        syncs: Mutex::new(Vec::new()),
    });
    let queen = live_queen(memory.clone(), exec, Some(Arc::new(StubVenue)), None);
    // The guard already booked the close: the local book is flat and its cash
    // already carries the loss.
    *queen.ledger.write().await = local_book(975, Vec::new());

    assert!(queen.reconcile().await);

    assert_eq!(memory.closed_count().unwrap(), 0, "already booked");
    assert!(memory.closed_trades(10).unwrap().is_empty());
}

#[tokio::test]
async fn two_vanished_positions_are_not_attributed_to_one() {
    let memory = Arc::new(Memory::in_memory_with_mode("live").unwrap());
    let exec = Arc::new(FlatAccountExec {
        fill: None,
        account: venue_account(940),
        places: Mutex::new(Vec::new()),
        syncs: Mutex::new(Vec::new()),
    });
    let queen = live_queen(memory.clone(), exec, Some(Arc::new(StubVenue)), None);
    *queen.ledger.write().await = local_book(
        1_000,
        vec![
            position("BTCUSDT", Decimal::ONE, Decimal::from(100), None),
            Position {
                side: Side::Short,
                qty: Decimal::ONE,
                ..position("ETHUSDT", Decimal::ONE, Decimal::from(100), None)
            },
        ],
    );

    assert!(queen.reconcile().await);

    assert_eq!(memory.closed_count().unwrap(), 0);
    assert_eq!(queen.ledger.read().await.cash, Decimal::from(940));
    let rows = memory.recent_journal(10, None).unwrap();
    let unbooked = rows
        .iter()
        .find(|e| e.text.contains("unbooked_pnl"))
        .expect("one unbooked row");
    assert!(unbooked.text.contains("BTCUSDT"), "{}", unbooked.text);
    assert!(unbooked.text.contains("ETHUSDT"), "{}", unbooked.text);
    assert!(
        unbooked.text.contains("-60"),
        "the total: {}",
        unbooked.text
    );
}

#[tokio::test]
async fn booking_a_vanished_position_places_no_market_order() {
    let memory = Arc::new(Memory::in_memory_with_mode("live").unwrap());
    let exec = Arc::new(FlatAccountExec {
        fill: Some(VenueFill {
            symbol: "BTCUSDT".into(),
            side: Side::Short,
            qty: Decimal::ONE,
            price: Decimal::from(75),
            fee: Decimal::ZERO,
            ts_ms: chrono::Utc::now().timestamp_millis(),
        }),
        account: venue_account(975),
        places: Mutex::new(Vec::new()),
        syncs: Mutex::new(Vec::new()),
    });
    let queen = live_queen(
        memory.clone(),
        exec.clone(),
        Some(Arc::new(StubVenue)),
        None,
    );
    *queen.ledger.write().await = local_book(
        1_000,
        vec![position("BTCUSDT", Decimal::ONE, Decimal::from(100), None)],
    );

    assert!(queen.reconcile().await);

    assert!(
        exec.places.lock().unwrap().is_empty(),
        "a reconcile never places an order"
    );
    assert!(
        exec.syncs.lock().unwrap().iter().any(|s| s == "BTCUSDT"),
        "the flat coin's resting legs are cancelled"
    );
}

fn eth_short_without_a_stop() -> VenuePosition {
    VenuePosition {
        symbol: "ETHUSDT".into(),
        side: Side::Short,
        qty: Decimal::new(1692, 3),
        entry: Decimal::from(2_125),
        leverage: 3.0,
        stop_px: None,
        take_profit_px: None,
    }
}

#[tokio::test]
async fn an_adopted_position_without_a_stop_is_reported() {
    let memory = Arc::new(Memory::in_memory_with_mode("live").unwrap());
    let exec = Arc::new(FlatAccountExec {
        fill: None,
        account: VenueAccount {
            wallet: Decimal::from(1_000),
            equity: Decimal::from(1_000),
            positions: vec![eth_short_without_a_stop()],
            orphan_orders: Vec::new(),
        },
        places: Mutex::new(Vec::new()),
        syncs: Mutex::new(Vec::new()),
    });
    let queen = live_queen(memory.clone(), exec, Some(Arc::new(StubVenue)), None);

    assert!(queen.reconcile().await);

    let rows = memory.recent_journal(10, None).unwrap();
    assert!(
        rows.iter().any(|e| e.text.contains("protection_gap")),
        "an unprotected position must be visible: {rows:?}"
    );
}

#[tokio::test]
async fn the_same_gap_produces_stable_alert_text() {
    let memory = Arc::new(Memory::in_memory_with_mode("live").unwrap());
    let exec = Arc::new(FlatAccountExec {
        fill: None,
        account: VenueAccount {
            wallet: Decimal::from(1_000),
            equity: Decimal::from(1_000),
            positions: vec![
                eth_short_without_a_stop(),
                VenuePosition {
                    symbol: "BTCUSDT".into(),
                    ..eth_short_without_a_stop()
                },
            ],
            orphan_orders: Vec::new(),
        },
        places: Mutex::new(Vec::new()),
        syncs: Mutex::new(Vec::new()),
    });
    let queen = live_queen(memory.clone(), exec, Some(Arc::new(StubVenue)), None);

    assert!(queen.reconcile().await);
    assert!(queen.reconcile().await);

    let texts: Vec<String> = memory
        .recent_journal(10, None)
        .unwrap()
        .into_iter()
        .filter(|e| e.text.contains("protection_gap"))
        .map(|e| e.text)
        .collect();
    assert_eq!(texts.len(), 2, "the gap is reported on both reconciles");
    assert_eq!(texts[0], texts[1], "identical text, so dedupe can work");
    assert!(
        texts[0].find("BTCUSDT").unwrap() < texts[0].find("ETHUSDT").unwrap(),
        "sorted by symbol: {}",
        texts[0]
    );
}

fn missing_range_cycle() -> (Arc<Memory>, Arc<RecordingExec>, QueenLoop) {
    let memory = Arc::new(Memory::in_memory().unwrap());
    let exec = Arc::new(RecordingExec {
        orders: Mutex::new(Vec::new()),
        decisions_at_call: Mutex::new(Vec::new()),
        memory: memory.clone(),
        price: Decimal::from(100),
    });
    let queen = build(
        memory.clone(),
        Box::new(FakeMaker(QueenDecision {
            actions: vec![open(50)],
            rationale: "long".into(),
        })),
        exec.clone(),
        true,
    )
    .with_workers(Arc::new(MissingRangeWorkers));
    (memory, exec, queen)
}

fn playbook_requiring_range() -> Playbook {
    Playbook {
        version: 10,
        body: "---\nselection.require_range_reading: true\n---\n\
             ## edge_thesis\nx\n## risk_model\nx\n## selection\nx\n\
             ## invalidation\nx\n## tool_preferences\nx\n"
            .into(),
        reason: "owner approved".into(),
        created: 1,
        active: true,
    }
}

/// An approved playbook asking for a range reading is advice on the card
/// (`range ?` when the feed cannot supply one), not a refusal. The Queen's
/// open goes in both configurations.
#[tokio::test]
async fn the_approved_playbook_no_longer_refuses_a_missing_range_reading() {
    let (_memory, exec, queen) = missing_range_cycle();
    queen.cycle(&StubVenue, Decimal::from(1_000)).await;
    assert_eq!(
        exec.orders.lock().unwrap().len(),
        1,
        "the default block does not require a range reading"
    );

    let (memory, exec, queen) = missing_range_cycle();
    memory
        .save_playbook_version(&playbook_requiring_range())
        .unwrap();
    queen.cycle(&StubVenue, Decimal::from(1_000)).await;
    assert_eq!(
        exec.orders.lock().unwrap().len(),
        1,
        "a playbook asking for a range reading is advice, not a veto"
    );
    let vetoes = memory.recent_journal_kinds(&["code_veto"], 5).unwrap();
    assert!(
        !vetoes
            .iter()
            .any(|e| e.text.contains("range reading missing")),
        "{vetoes:?}"
    );
}

#[tokio::test]
async fn the_code_structure_read_satisfies_the_range_gate() {
    let memory = Arc::new(Memory::in_memory().unwrap());
    let exec = Arc::new(RecordingExec {
        orders: Mutex::new(Vec::new()),
        decisions_at_call: Mutex::new(Vec::new()),
        memory: memory.clone(),
        price: Decimal::from(100),
    });
    let queen = build(
        memory.clone(),
        Box::new(FakeMaker(QueenDecision {
            actions: vec![open(50)],
            rationale: "long".into(),
        })),
        exec.clone(),
        true,
    )
    .with_workers(Arc::new(MissingRangeWorkers))
    .with_market(Arc::new(StructureMarket {
        lower_lows: false,
        reclaim: false,
        breakdown: false,
        fail_15m: true,
    }));
    memory
        .save_playbook_version(&playbook_requiring_range())
        .unwrap();

    queen.cycle(&StubVenue, Decimal::from(1_000)).await;

    assert_eq!(
        exec.orders.lock().unwrap().len(),
        1,
        "the code's 1h structure reading must satisfy the range gate"
    );
}

/// Two channels support a short; the price-structure worker reports no range.
struct MissingRangeWorkers;

#[async_trait]
impl autobees::agent::workers::WorkerService for MissingRangeWorkers {
    async fn spawn(
        &self,
        spec: autobees::agent::workers::WorkerSpec,
        _ctx: &ToolCtx<'_>,
    ) -> autobees::agent::workers::WorkerMemo {
        let numbers = match spec.name.as_str() {
            "price-structure" => {
                HashMap::from([("trend".to_string(), 1.0), ("setup".to_string(), 1.0)])
            }
            "positioning" => HashMap::from([("oi_delta_sign".to_string(), 1.0)]),
            _ => HashMap::from([
                ("news_sentiment".to_string(), 1.0),
                ("mentions".to_string(), 3.0),
            ]),
        };
        autobees::agent::workers::WorkerMemo {
            name: spec.name,
            findings: "stub".into(),
            numbers,
            confidence: 0.8,
            coin: spec.coin,
            ..Default::default()
        }
    }
}

#[tokio::test]
async fn a_zero_hit_record_still_gets_the_full_cap() {
    let memory = Arc::new(Memory::in_memory().unwrap());
    for _ in 0..3 {
        memory.append_calibration(0.6, 0.0, 0.36).unwrap();
        memory
            .record_trade("BTCUSDT", "trend", Decimal::from(-10), None)
            .unwrap();
    }
    let exec = Arc::new(RecordingExec {
        orders: Mutex::new(Vec::new()),
        decisions_at_call: Mutex::new(Vec::new()),
        memory: memory.clone(),
        price: Decimal::from(100),
    });
    let queen = build(
        memory.clone(),
        Box::new(FakeMaker(QueenDecision {
            actions: vec![open(60)],
            rationale: "x".into(),
        })),
        exec.clone(),
        true,
    );

    // The risk check is skipped at zero equity, so the book has to hold cash
    // for the cap to mean anything.
    *queen.ledger.write().await = local_book(1_000, Vec::new());
    // 60 notional at 100 with the fixture's stop at 90 is 6.0 of risk, 0.6%
    // of 1_000 equity: inside the approved 1% cap. A degraded record must not
    // halve the cap behind the prompt's back.
    queen.cycle(&StubVenue, Decimal::from(1_000)).await;

    assert_eq!(
        exec.orders.lock().unwrap().len(),
        1,
        "0.6% fits the approved 1% cap even on a zero-hit record"
    );
}

#[tokio::test]
async fn a_winning_record_keeps_the_full_risk_cap() {
    let memory = Arc::new(Memory::in_memory().unwrap());
    for _ in 0..3 {
        memory.append_calibration(0.6, 1.0, 0.16).unwrap();
        memory
            .record_trade("BTCUSDT", "trend", Decimal::from(10), None)
            .unwrap();
    }
    let exec = Arc::new(RecordingExec {
        orders: Mutex::new(Vec::new()),
        decisions_at_call: Mutex::new(Vec::new()),
        memory: memory.clone(),
        price: Decimal::from(100),
    });
    let queen = build(
        memory.clone(),
        Box::new(FakeMaker(QueenDecision {
            actions: vec![open(75)],
            rationale: "x".into(),
        })),
        exec.clone(),
        true,
    );

    *queen.ledger.write().await = local_book(1_000, Vec::new());
    queen.cycle(&StubVenue, Decimal::from(1_000)).await;

    assert_eq!(
        exec.orders.lock().unwrap().len(),
        1,
        "a record that has not degraded earns the full cap"
    );
}

fn paper_and_live(dir: &std::path::Path) -> (Arc<Memory>, Arc<Memory>) {
    let path = dir.join("memory.sqlite");
    (
        Arc::new(
            Memory::open_with_mode(&path, "live")
                .unwrap()
                .with_paper_weight(0.3),
        ),
        Arc::new(Memory::open_with_mode(&path, "paper").unwrap()),
    )
}

fn seed(memory: &Memory, samples: &[(f64, f64)]) {
    for (said, realised) in samples {
        memory
            .append_calibration(*said, *realised, (said - realised).powi(2))
            .unwrap();
    }
}

#[tokio::test]
async fn a_losing_live_record_still_gets_the_full_cap() {
    let dir = tempfile::tempdir().unwrap();
    let (live, paper) = paper_and_live(dir.path());
    seed(&live, &[(0.6, 0.0), (0.5, 0.0), (0.55, 0.0), (0.5, 1.0)]); // 1 of 4
    for _ in 0..27 {
        seed(&paper, &[(0.5, 1.0)]);
    }
    let exec = Arc::new(RecordingExec {
        orders: Mutex::new(Vec::new()),
        decisions_at_call: Mutex::new(Vec::new()),
        memory: live.clone(),
        price: Decimal::from(100),
    });
    let queen = build(
        live.clone(),
        Box::new(FakeMaker(QueenDecision {
            actions: vec![open(60)],
            rationale: "x".into(),
        })),
        exec.clone(),
        true,
    );
    *queen.ledger.write().await = local_book(1_000, Vec::new());

    queen.cycle(&StubVenue, Decimal::from(1_000)).await;

    assert_eq!(
        exec.orders.lock().unwrap().len(),
        1,
        "0.6% fits the approved 1% cap even when the live record is losing"
    );
}

#[tokio::test]
async fn a_winning_live_record_keeps_the_full_cap() {
    let dir = tempfile::tempdir().unwrap();
    let (live, _paper) = paper_and_live(dir.path());
    seed(&live, &[(0.6, 1.0), (0.5, 1.0), (0.55, 1.0), (0.5, 1.0)]);
    let exec = Arc::new(RecordingExec {
        orders: Mutex::new(Vec::new()),
        decisions_at_call: Mutex::new(Vec::new()),
        memory: live.clone(),
        price: Decimal::from(100),
    });
    let queen = build(
        live.clone(),
        Box::new(FakeMaker(QueenDecision {
            actions: vec![open(75)],
            rationale: "x".into(),
        })),
        exec.clone(),
        true,
    );
    *queen.ledger.write().await = local_book(1_000, Vec::new());

    queen.cycle(&StubVenue, Decimal::from(1_000)).await;

    assert_eq!(
        exec.orders.lock().unwrap().len(),
        1,
        "0.75% fits the full 1% cap"
    );
}

#[tokio::test]
async fn paper_losses_cannot_halve_a_cap_with_no_live_record() {
    let dir = tempfile::tempdir().unwrap();
    let (live, paper) = paper_and_live(dir.path());
    for _ in 0..27 {
        seed(&paper, &[(0.6, 0.0)]);
    }
    let exec = Arc::new(RecordingExec {
        orders: Mutex::new(Vec::new()),
        decisions_at_call: Mutex::new(Vec::new()),
        memory: live.clone(),
        price: Decimal::from(100),
    });
    let queen = build(
        live.clone(),
        Box::new(FakeMaker(QueenDecision {
            actions: vec![open(75)],
            rationale: "x".into(),
        })),
        exec.clone(),
        true,
    );
    *queen.ledger.write().await = local_book(1_000, Vec::new());

    queen.cycle(&StubVenue, Decimal::from(1_000)).await;

    assert_eq!(
        exec.orders.lock().unwrap().len(),
        1,
        "no live sample, no live degradation"
    );
}

#[tokio::test]
async fn an_add_can_exceed_the_old_one_percent_on_one_coin() {
    // Open 60 notional at mark 100 with stop 90: 6 USD risk = 0.6% of 1,000.
    // The add of 60 at the same stop is another 0.6%, so 1.2% used to be
    // refused by the removed cap. Sizing is the Queen's decision now: both
    // actions must land.
    let mut add = open(60);
    add.action = Action::Add;
    let memory = Arc::new(Memory::in_memory().unwrap());
    let exec = Arc::new(RecordingExec {
        orders: Mutex::new(Vec::new()),
        decisions_at_call: Mutex::new(Vec::new()),
        memory: memory.clone(),
        price: Decimal::from(100),
    });
    let queen = build(
        memory.clone(),
        Box::new(FakeMaker(QueenDecision {
            actions: vec![open(60), add],
            rationale: "stack".into(),
        })),
        exec.clone(),
        true,
    );
    *queen.ledger.write().await = local_book(1_000, Vec::new());

    queen.cycle(&StubVenue, Decimal::from(1_000)).await;

    assert_eq!(
        exec.orders.lock().unwrap().len(),
        2,
        "the open and the add must both land: no percentage cap on one coin"
    );
}

#[tokio::test]
async fn an_invalid_open_does_not_block_a_risk_reducing_close() {
    let mut bad = open(100);
    bad.coin = Some("ETHUSDT".into());
    bad.stop_px = None; // invalid new risk
    let memory = Arc::new(Memory::in_memory().unwrap());
    memory
        .upsert_thesis(&Thesis {
            id: 0,
            coin: "BTCUSDT".into(),
            side: "long".into(),
            thesis: "t".into(),
            invalidation: "i".into(),
            edge_class: "trend".into(),
            created: 0,
            closed: false,
            confidence: 0.6,
            entry_px: None,
            stop_px: None,
            size_usd: None,
        })
        .unwrap();
    let exec = Arc::new(RecordingExec {
        orders: Mutex::new(Vec::new()),
        decisions_at_call: Mutex::new(Vec::new()),
        memory: memory.clone(),
        price: Decimal::from(100),
    });
    let queen = build(
        memory.clone(),
        Box::new(FakeMaker(QueenDecision {
            actions: vec![close(1), bad],
            rationale: "reduce".into(),
        })),
        exec.clone(),
        true,
    );
    *queen.ledger.write().await = Ledger {
        cash: Decimal::from(1_000),
        margin_used: Decimal::ZERO,
        positions: HashMap::from([(
            "BTCUSDT".into(),
            position(
                "BTCUSDT",
                Decimal::ONE,
                Decimal::from(100),
                Some(Decimal::from(90)),
            ),
        )]),
    };

    queen.cycle(&StubVenue, Decimal::from(1_000)).await;

    let orders = exec.orders.lock().unwrap();
    assert_eq!(orders.len(), 1, "the close must be the order that lands");
    assert!(orders[0].reduce_only);
}

#[tokio::test]
async fn a_close_on_a_flat_book_invents_nothing() {
    let memory = Arc::new(Memory::in_memory().unwrap());
    let exec = Arc::new(RecordingExec {
        orders: Mutex::new(Vec::new()),
        decisions_at_call: Mutex::new(Vec::new()),
        memory: memory.clone(),
        price: Decimal::from(100),
    });
    let queen = build(
        memory.clone(),
        Box::new(FakeMaker(QueenDecision::hold("x"))),
        exec,
        true,
    );
    *queen.ledger.write().await = local_book(1_000, Vec::new());

    let pnl = queen
        .book
        .apply_exit(
            &Fill {
                symbol: "BTCUSDT".into(),
                side: Side::Short,
                qty: Decimal::ONE,
                price: Decimal::from(100),
                fee: Decimal::ZERO,
                leverage: 1.0,
            },
            "test",
            false,
        )
        .await;

    assert_eq!(pnl, Decimal::ZERO);
    assert!(queen.ledger.read().await.positions.is_empty());
    assert_eq!(queen.ledger.read().await.cash, Decimal::from(1_000));
}

#[tokio::test]
async fn a_close_without_a_thesis_is_attributed_to_other() {
    // A thesis-bearing close already agrees on both paths
    // (`a_close_is_attributed_and_scored_at_entry`). The arm that differs is
    // this one: with no thesis the cycle booked the exit intent's declared
    // class, while the guard booked "other". Both must say other.
    let memory = Arc::new(Memory::in_memory().unwrap());
    let mut exit = close(1);
    exit.edge_class = EdgeClass::MeanReversion;
    let exec = Arc::new(RecordingExec {
        orders: Mutex::new(Vec::new()),
        decisions_at_call: Mutex::new(Vec::new()),
        memory: memory.clone(),
        price: Decimal::from(100),
    });
    let queen = build(
        memory.clone(),
        Box::new(FakeMaker(QueenDecision {
            actions: vec![exit],
            rationale: "close".into(),
        })),
        exec,
        true,
    );
    *queen.ledger.write().await = Ledger {
        cash: Decimal::from(1_000),
        margin_used: Decimal::ZERO,
        positions: HashMap::from([(
            "BTCUSDT".into(),
            position(
                "BTCUSDT",
                Decimal::ONE,
                Decimal::from(100),
                Some(Decimal::from(90)),
            ),
        )]),
    };

    queen.cycle(&StubVenue, Decimal::from(1_000)).await;

    let trades = memory.closed_trades(5).unwrap();
    assert_eq!(trades.len(), 1);
    assert_eq!(
        trades[0].edge_class,
        EdgeClass::Other,
        "no thesis, no declared edge"
    );
}

/// The live record alone would not trigger a playbook rewrite: five trades at
/// Brier 0.30 against a 0.35 threshold, below the ten-trade cadence. Pooled
/// with paper's 27 rows at 0.45 the Brier crosses the threshold, and the
/// proposal is made — this is D7's second consumer.
#[tokio::test]
async fn paper_degradation_can_force_a_live_playbook_proposal() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("memory.sqlite");
    let memory = Arc::new(
        Memory::open_with_mode(&path, "live")
            .unwrap()
            .with_paper_weight(0.3),
    );
    let paper = Memory::open_with_mode(&path, "paper").unwrap();
    for _ in 0..5 {
        memory.append_calibration(0.6, 0.0, 0.30).unwrap();
        memory
            .record_trade("BTCUSDT", "trend", Decimal::from(-10), None)
            .unwrap();
    }
    for _ in 0..27 {
        paper.append_calibration(0.5, 0.0, 0.45).unwrap();
    }
    let proposals = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let maker = EvolvingMaker {
        // The shadow replay asks for one candidate decision per window slot.
        cand: Mutex::new(VecDeque::from([QueenDecision::hold("candidate")])),
        proposals: proposals.clone(),
    };
    let queen = QueenLoop::new(
        memory.clone(),
        Arc::new(NoopExec),
        Box::new(maker),
        LoopConfig {
            agent_enabled: true,
            max_positions: 10,
            shadow_trades: 1,
            ..LoopConfig::default()
        },
    );
    queen
        .marks
        .write()
        .await
        .insert("BTCUSDT".into(), Decimal::from(100));

    queen.cycle(&StubVenue, Decimal::from(10_000)).await;

    assert_eq!(
        proposals.load(std::sync::atomic::Ordering::Relaxed),
        1,
        "the pooled brier must open the proposal path"
    );
}

#[tokio::test]
async fn a_live_only_record_does_not_force_a_playbook_proposal() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("memory.sqlite");
    let memory = Arc::new(Memory::open_with_mode(&path, "live").unwrap());
    for _ in 0..5 {
        memory.append_calibration(0.6, 0.0, 0.30).unwrap();
        memory
            .record_trade("BTCUSDT", "trend", Decimal::from(-10), None)
            .unwrap();
    }
    let proposals = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let maker = EvolvingMaker {
        cand: Mutex::new(VecDeque::new()),
        proposals: proposals.clone(),
    };
    let queen = QueenLoop::new(
        memory.clone(),
        Arc::new(NoopExec),
        Box::new(maker),
        LoopConfig {
            agent_enabled: true,
            max_positions: 10,
            ..LoopConfig::default()
        },
    );
    queen
        .marks
        .write()
        .await
        .insert("BTCUSDT".into(), Decimal::from(100));

    queen.cycle(&StubVenue, Decimal::from(10_000)).await;

    assert_eq!(
        proposals.load(std::sync::atomic::Ordering::Relaxed),
        0,
        "the same live record without the paper prior is not degraded"
    );
}

/// A close that failed for some other reason must not be booked from an older
/// fill that happens to sit inside the recovery window.
#[tokio::test]
async fn a_generic_close_failure_does_not_book_an_old_fill() {
    let now = chrono::Utc::now().timestamp_millis();
    let memory = Arc::new(Memory::in_memory().unwrap());
    memory
        .upsert_thesis(&Thesis {
            id: 0,
            coin: "BTCUSDT".into(),
            side: "long".into(),
            thesis: "t".into(),
            invalidation: "i".into(),
            edge_class: "trend".into(),
            created: 0,
            closed: false,
            confidence: 0.6,
            entry_px: None,
            stop_px: None,
            size_usd: None,
        })
        .unwrap();
    let exec = Arc::new(FailingCloseExec {
        fill: Some(venue_fill(Decimal::new(4, 1), Decimal::from(95), now)),
        orders: Mutex::new(Vec::new()),
        error: "binance /fapi/v1/order 503 Service Unavailable".into(),
    });
    let queen = build(
        memory.clone(),
        Box::new(FakeMaker(QueenDecision {
            actions: vec![close(1)],
            rationale: "x".into(),
        })),
        exec.clone(),
        true,
    );
    *queen.ledger.write().await = local_book(
        1_000,
        vec![position("BTCUSDT", Decimal::ONE, Decimal::from(100), None)],
    );

    queen.cycle(&StubVenue, Decimal::from(1_000)).await;

    assert_eq!(
        queen
            .ledger
            .read()
            .await
            .positions
            .get("BTCUSDT")
            .map(|p| p.qty),
        Some(Decimal::ONE),
        "a 503 is not evidence that the close filled"
    );
    assert_eq!(memory.closed_count().unwrap(), 0);
}

/// Drive one open then one exit at a chosen mark, and report what the second
/// cycle did. The exit floor is the whole point of Task 2, so it is tested
/// through `execute_actions`, not only through the predicate.
async fn exit_cycle(
    mark: Decimal,
    intent: QueenIntent,
    stale: bool,
) -> (Arc<Memory>, Arc<RecordingExec>) {
    let memory = Arc::new(Memory::in_memory().unwrap());
    let exec = Arc::new(RecordingExec {
        orders: Mutex::new(Vec::new()),
        decisions_at_call: Mutex::new(Vec::new()),
        memory: memory.clone(),
        price: Decimal::from(100),
    });
    let maker = QueueMaker(Mutex::new(VecDeque::from([
        QueenDecision {
            actions: vec![open(50)],
            rationale: "open".into(),
        },
        QueenDecision {
            actions: vec![intent],
            rationale: "exit".into(),
        },
    ])));
    let mut queen = build(memory.clone(), Box::new(maker), exec.clone(), true);
    queen.cfg.min_profit_r = 1.0;
    queen.cfg.stale_bars = 8;
    queen.cycle(&StubVenue, Decimal::from(1_000)).await;

    if stale {
        // Reopening a closed row restarts its clock; that is how a position
        // that has sat for hours looks to the exit floor.
        let mut thesis = memory.open_thesis_by_coin("BTCUSDT").unwrap().unwrap();
        memory.close_thesis("BTCUSDT").unwrap();
        thesis.closed = false;
        thesis.created = chrono::Utc::now().timestamp() - 9 * 3_600;
        memory.upsert_thesis(&thesis).unwrap();
    }

    queen.marks.write().await.insert("BTCUSDT".into(), mark);
    queen.cycle(&StubVenue, Decimal::from(1_000)).await;
    (memory, exec)
}

#[tokio::test]
async fn a_small_profit_close_is_vetoed_but_a_loss_cut_executes() {
    // Entry 100, stop 90: 100.2 is +0.02R, not a trade worth taking.
    let (memory, exec) = exit_cycle(Decimal::new(10002, 2), close(50), false).await;
    assert_eq!(
        exec.orders.lock().unwrap().len(),
        1,
        "the +0.02R close must not execute"
    );
    let vetoes = memory.recent_journal_kinds(&["code_veto"], 5).unwrap();
    assert!(
        vetoes.iter().any(|e| e.text.contains("profit below min R")),
        "{vetoes:?}"
    );

    // 95 is -0.5R: a loss cut is always allowed to leave.
    let (_memory, exec) = exit_cycle(Decimal::from(95), close(50), false).await;
    assert_eq!(
        exec.orders.lock().unwrap().len(),
        2,
        "a loss cut must not be trapped"
    );
}

#[tokio::test]
async fn a_stale_position_may_leave_even_in_small_profit() {
    let (_memory, exec) = exit_cycle(Decimal::new(10020, 2), close(50), true).await;
    assert_eq!(
        exec.orders.lock().unwrap().len(),
        2,
        "a stale thesis must be able to leave"
    );
}

#[tokio::test]
async fn a_full_trim_is_a_close_and_is_held_to_the_floor() {
    // The position is 0.5 at 100, so a 50 notional trim is the whole thing.
    let (_memory, exec) = exit_cycle(Decimal::new(10002, 2), trim(51), false).await;
    assert_eq!(
        exec.orders.lock().unwrap().len(),
        1,
        "a full-size trim is a close and must respect the floor"
    );
}

#[tokio::test]
async fn a_partial_trim_still_executes() {
    let (_memory, exec) = exit_cycle(Decimal::new(10002, 2), trim(25), false).await;
    assert_eq!(
        exec.orders.lock().unwrap().len(),
        2,
        "a genuine partial trim is not a close"
    );
}

/// A market with interval-specific fixtures: the 1h series either makes lower
/// lows or rises, and the 15m series either confirms the v9 long or does not.
#[allow(clippy::struct_excessive_bools)]
struct StructureMarket {
    lower_lows: bool,
    reclaim: bool,
    breakdown: bool,
    fail_15m: bool,
}

#[async_trait]
impl MarketApi for StructureMarket {
    async fn candles(
        &self,
        _symbol: &str,
        interval: &str,
        _limit: usize,
    ) -> Result<Vec<Candle>, ExchangeError> {
        if interval == "15m" && self.fail_15m {
            return Err(ExchangeError::Other("15m feed down".into()));
        }
        // The cycle captures its clock before the fetch. Anchor the series one
        // bar earlier so the last bar has closed even with that gap; otherwise
        // the reclaim fixture's final bar is read as forming.
        let bar = if interval == "1h" { 3_600_000 } else { 900_000 };
        let now = chrono::Utc::now().timestamp_millis() - bar;
        let bars: Vec<Candle> = if interval == "1h" && self.breakdown {
            (0..30)
                .map(|i| {
                    let low = 300 - 2 * i;
                    let close = low + 1;
                    Candle {
                        open_time: now - (30 - i) * 3_600_000,
                        open: Decimal::from(close + 1),
                        high: Decimal::from(close + 2),
                        low: Decimal::from(low),
                        close: Decimal::from(close),
                        volume: Decimal::from(if i == 29 { 2_000 } else { 100 }),
                        quote_volume: Decimal::ZERO,
                        taker_buy_quote_volume: Decimal::ZERO,
                    }
                })
                .collect()
        } else if interval == "1h" {
            (0..30)
                .map(|i| {
                    let low = if self.lower_lows { 130 - i } else { 100 + i };
                    let close = low + 1;
                    Candle {
                        open_time: now - (30 - i) * 3_600_000,
                        open: Decimal::from(close),
                        high: Decimal::from(close + 1),
                        low: Decimal::from(low),
                        close: Decimal::from(close),
                        volume: Decimal::from(100),
                        quote_volume: Decimal::ZERO,
                        taker_buy_quote_volume: Decimal::ZERO,
                    }
                })
                .collect()
        } else {
            (0..30)
                .map(|i| {
                    let low = 100 + i;
                    let volume = if i == 29 && self.reclaim { 200 } else { 100 };
                    Candle {
                        open_time: now - (30 - i) * 900_000,
                        open: Decimal::from(low),
                        high: Decimal::from(low + 1),
                        low: Decimal::from(low),
                        close: Decimal::from(low),
                        volume: Decimal::from(volume),
                        quote_volume: Decimal::ZERO,
                        taker_buy_quote_volume: Decimal::ZERO,
                    }
                })
                .collect()
        };
        Ok(bars)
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

/// A market that serves 1h/15m structure plus per-symbol daily closes for the
/// correlation cap. `fail_1d` models an unreadable daily feed.
struct CorrelationMarket {
    series: HashMap<String, Vec<Candle>>,
    fail_1d: bool,
}

impl CorrelationMarket {
    fn new(series: HashMap<String, Vec<Candle>>, fail_1d: bool) -> Self {
        Self { series, fail_1d }
    }
}

fn series_candles(closes: &[i64], step_ms: i64) -> Vec<Candle> {
    let now = chrono::Utc::now().timestamp_millis();
    closes
        .iter()
        .enumerate()
        .map(|(index, close)| Candle {
            open_time: now - i64::try_from(closes.len() - index).unwrap_or(i64::MAX) * step_ms,
            open: Decimal::from(*close),
            high: Decimal::from(*close + 1),
            low: Decimal::from(*close - 1),
            close: Decimal::from(*close),
            volume: Decimal::ONE,
            quote_volume: Decimal::ZERO,
            taker_buy_quote_volume: Decimal::ZERO,
        })
        .collect()
}

fn daily_candles(closes: &[i64]) -> Vec<Candle> {
    series_candles(closes, 86_400_000)
}

fn rising() -> Vec<i64> {
    (0..30).map(|i| 100 + i).collect()
}

#[async_trait]
impl MarketApi for CorrelationMarket {
    async fn candles(
        &self,
        symbol: &str,
        interval: &str,
        _limit: usize,
    ) -> Result<Vec<Candle>, ExchangeError> {
        match interval {
            "1d" if self.fail_1d => Err(ExchangeError::Other("1d feed down".into())),
            "1d" => self
                .series
                .get(symbol)
                .cloned()
                .ok_or_else(|| ExchangeError::Other(format!("no 1d series for {symbol}"))),
            "1h" => Ok(series_candles(&rising(), 3_600_000)),
            _ => Ok(series_candles(&rising(), 900_000)),
        }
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

fn long_eth() -> Position {
    Position {
        symbol: "ETHUSDT".into(),
        side: Side::Long,
        qty: Decimal::ONE,
        entry: Decimal::from(2_000),
        leverage: 5.0,
        stop_px: Some(Decimal::from(1_900)),
        take_profit_px: None,
    }
}

async fn correlation_loop(
    memory: Arc<Memory>,
    exec: Arc<RecordingExec>,
    market: CorrelationMarket,
) -> QueenLoop {
    let queen = QueenLoop::new(
        memory,
        exec,
        Box::new(FakeMaker(QueenDecision {
            actions: vec![open(50)],
            rationale: "long".into(),
        })),
        LoopConfig {
            agent_enabled: true,
            correlation_cap: true,
            ..LoopConfig::default()
        },
    )
    .with_market(Arc::new(market));
    queen
        .marks
        .write()
        .await
        .insert("BTCUSDT".into(), Decimal::from(100));
    queen
        .marks
        .write()
        .await
        .insert("ETHUSDT".into(), Decimal::from(2_000));
    queen.note_marks_now();
    queen
}

#[tokio::test]
async fn a_correlated_second_long_is_refused() {
    let memory = Arc::new(Memory::in_memory().unwrap());
    let exec = Arc::new(RecordingExec {
        orders: Mutex::new(Vec::new()),
        decisions_at_call: Mutex::new(Vec::new()),
        memory: memory.clone(),
        price: Decimal::from(100),
    });
    let closes: Vec<i64> = (0..31).map(|i| 100 + (i % 5)).collect();
    let queen = correlation_loop(
        memory.clone(),
        exec.clone(),
        CorrelationMarket::new(
            HashMap::from([
                ("BTCUSDT".to_string(), daily_candles(&closes)),
                ("ETHUSDT".to_string(), daily_candles(&closes)),
            ]),
            false,
        ),
    )
    .await;
    *queen.ledger.write().await = local_book(1_000, vec![long_eth()]);

    queen.cycle(&StubVenue, Decimal::from(1_000)).await;

    assert!(exec.orders.lock().unwrap().is_empty());
    let vetoes = memory.recent_journal_kinds(&["code_veto"], 5).unwrap();
    assert!(
        vetoes
            .iter()
            .any(|entry| entry.text.contains("correlated with open ETHUSDT")),
        "{vetoes:?}"
    );
}

#[tokio::test]
async fn an_uncorrelated_second_long_is_allowed() {
    let memory = Arc::new(Memory::in_memory().unwrap());
    let exec = Arc::new(RecordingExec {
        orders: Mutex::new(Vec::new()),
        decisions_at_call: Mutex::new(Vec::new()),
        memory: memory.clone(),
        price: Decimal::from(100),
    });
    let btc: Vec<i64> = (0..31).map(|i| 100 + (i % 5)).collect();
    let eth: Vec<i64> = (0..31).map(|i| 100 + ((i * 3) % 7)).collect();
    let queen = correlation_loop(
        memory.clone(),
        exec.clone(),
        CorrelationMarket::new(
            HashMap::from([
                ("BTCUSDT".to_string(), daily_candles(&btc)),
                ("ETHUSDT".to_string(), daily_candles(&eth)),
            ]),
            false,
        ),
    )
    .await;
    *queen.ledger.write().await = local_book(1_000, vec![long_eth()]);

    queen.cycle(&StubVenue, Decimal::from(1_000)).await;

    assert_eq!(exec.orders.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn an_unreadable_daily_feed_refuses_the_open() {
    let memory = Arc::new(Memory::in_memory().unwrap());
    let exec = Arc::new(RecordingExec {
        orders: Mutex::new(Vec::new()),
        decisions_at_call: Mutex::new(Vec::new()),
        memory: memory.clone(),
        price: Decimal::from(100),
    });
    let queen = correlation_loop(
        memory.clone(),
        exec.clone(),
        CorrelationMarket::new(HashMap::new(), true),
    )
    .await;
    *queen.ledger.write().await = local_book(1_000, vec![long_eth()]);

    queen.cycle(&StubVenue, Decimal::from(1_000)).await;

    assert!(exec.orders.lock().unwrap().is_empty());
    let vetoes = memory.recent_journal_kinds(&["code_veto"], 5).unwrap();
    assert!(
        vetoes
            .iter()
            .any(|entry| entry.text.contains("correlation reading unreadable")),
        "{vetoes:?}"
    );
}

struct CaptureMemosMaker {
    memos: Arc<Mutex<Vec<autobees::agent::workers::WorkerMemo>>>,
}

#[async_trait]
impl DecisionMaker for CaptureMemosMaker {
    async fn decide(&self, _ctx: &ToolCtx<'_>) -> QueenDecision {
        QueenDecision::hold("capture")
    }

    async fn decide_with(
        &self,
        _ctx: &ToolCtx<'_>,
        memos: &[autobees::agent::workers::WorkerMemo],
        _cards: &[autobees::agent::recommend::RecommendationCard],
    ) -> QueenDecision {
        *self.memos.lock().unwrap() = memos.to_vec();
        QueenDecision::hold("capture")
    }
}

struct CaptureCardsMaker {
    cards: Arc<Mutex<Vec<autobees::agent::recommend::RecommendationCard>>>,
}

#[async_trait]
impl DecisionMaker for CaptureCardsMaker {
    async fn decide(&self, _ctx: &ToolCtx<'_>) -> QueenDecision {
        QueenDecision::hold("capture")
    }

    async fn decide_with(
        &self,
        _ctx: &ToolCtx<'_>,
        _memos: &[autobees::agent::workers::WorkerMemo],
        cards: &[autobees::agent::recommend::RecommendationCard],
    ) -> QueenDecision {
        *self.cards.lock().unwrap() = cards.to_vec();
        QueenDecision::hold("capture")
    }
}

#[tokio::test]
async fn the_queen_receives_the_card_with_the_canonical_numbers() {
    let captured: Arc<Mutex<Vec<autobees::agent::recommend::RecommendationCard>>> =
        Arc::new(Mutex::new(Vec::new()));
    let queen = QueenLoop::new(
        Arc::new(Memory::in_memory().unwrap()),
        Arc::new(NoopExec),
        Box::new(CaptureCardsMaker {
            cards: captured.clone(),
        }),
        LoopConfig {
            agent_enabled: true,
            watchlist: vec!["BTCUSDT".into()],
            ..LoopConfig::default()
        },
    )
    .with_market(Arc::new(StructureMarket {
        lower_lows: false,
        reclaim: false,
        breakdown: false,
        fail_15m: false,
    }));
    let _ = queen.cycle(&StubVenue, Decimal::from(1_000)).await;
    let cards = captured.lock().unwrap();
    let btc = cards
        .iter()
        .find(|card| card.coin == "BTCUSDT")
        .expect("a card for the watched coin");
    assert_eq!(
        btc.side, None,
        "no judge in this test, so the card carries no side"
    );
    assert_eq!(btc.readings.reclaim, Some(false));
    assert!(
        btc.readings.range_pos_1h.is_some(),
        "the card carries the gate's 1h range"
    );
}

#[tokio::test]
async fn the_queen_prompt_sees_the_15m_reclaim() {
    let captured = Arc::new(Mutex::new(Vec::new()));
    let queen = QueenLoop::new(
        Arc::new(Memory::in_memory().unwrap()),
        Arc::new(NoopExec),
        Box::new(CaptureMemosMaker {
            memos: captured.clone(),
        }),
        LoopConfig {
            agent_enabled: true,
            watchlist: vec!["BTCUSDT".into()],
            ..LoopConfig::default()
        },
    )
    .with_market(Arc::new(StructureMarket {
        lower_lows: false,
        reclaim: true,
        breakdown: false,
        fail_15m: false,
    }));
    let _ = queen.cycle(&StubVenue, Decimal::from(1_000)).await;
    let memos = captured.lock().unwrap();
    assert!(
        memos
            .iter()
            .any(|m| m.coin == "BTCUSDT" && m.name == "structure-15m"),
        "memos: {memos:?}"
    );
}

#[tokio::test]
async fn a_failed_15m_reclaim_is_named_not_omitted() {
    let captured = Arc::new(Mutex::new(Vec::new()));
    let queen = QueenLoop::new(
        Arc::new(Memory::in_memory().unwrap()),
        Arc::new(NoopExec),
        Box::new(CaptureMemosMaker {
            memos: captured.clone(),
        }),
        LoopConfig {
            agent_enabled: true,
            watchlist: vec!["BTCUSDT".into()],
            ..LoopConfig::default()
        },
    )
    .with_market(Arc::new(StructureMarket {
        lower_lows: false,
        reclaim: false,
        breakdown: false,
        fail_15m: false,
    }));

    let _ = queen.cycle(&StubVenue, Decimal::from(1_000)).await;
    let memos = captured.lock().unwrap();
    let memo = memos
        .iter()
        .find(|m| m.coin == "BTCUSDT" && m.name == "structure-15m")
        .expect("a failed reclaim must still be reported");
    assert_eq!(memo.numbers["reclaim"], 0.0);
    assert!(memo.findings.contains("higher_lows="), "{}", memo.findings);
    assert!(
        !autobees::agent::sizing::evidence_report("BTCUSDT", &memos)
            .long_votes
            .contains(&"structure-15m"),
        "a zero reclaim must not vote"
    );
}

#[tokio::test]
async fn an_unreadable_15m_feed_is_named_not_scored_zero() {
    let captured = Arc::new(Mutex::new(Vec::new()));
    let queen = QueenLoop::new(
        Arc::new(Memory::in_memory().unwrap()),
        Arc::new(NoopExec),
        Box::new(CaptureMemosMaker {
            memos: captured.clone(),
        }),
        LoopConfig {
            agent_enabled: true,
            watchlist: vec!["BTCUSDT".into()],
            ..LoopConfig::default()
        },
    )
    .with_market(Arc::new(StructureMarket {
        lower_lows: false,
        reclaim: true,
        breakdown: false,
        fail_15m: true,
    }));

    let _ = queen.cycle(&StubVenue, Decimal::from(1_000)).await;
    let memos = captured.lock().unwrap();
    let memo = memos
        .iter()
        .find(|m| m.coin == "BTCUSDT" && m.name == "structure-15m")
        .expect("an unreadable feed must still be reported");
    assert_eq!(memo.numbers["reclaim"], 0.0);
    assert!(memo.findings.contains("unreadable"), "{}", memo.findings);
}

#[tokio::test]
async fn a_1h_lower_low_run_adds_the_veto_memo_instead() {
    let captured = Arc::new(Mutex::new(Vec::new()));
    let queen = QueenLoop::new(
        Arc::new(Memory::in_memory().unwrap()),
        Arc::new(NoopExec),
        Box::new(CaptureMemosMaker {
            memos: captured.clone(),
        }),
        LoopConfig {
            agent_enabled: true,
            watchlist: vec!["BTCUSDT".into()],
            ..LoopConfig::default()
        },
    )
    .with_market(Arc::new(StructureMarket {
        lower_lows: true,
        reclaim: true,
        breakdown: false,
        fail_15m: false,
    }));
    let _ = queen.cycle(&StubVenue, Decimal::from(1_000)).await;
    let memos = captured.lock().unwrap();
    assert!(
        memos
            .iter()
            .any(|m| m.coin == "BTCUSDT" && m.name == "structure-1h"),
        "memos: {memos:?}"
    );
    assert!(!memos.iter().any(|m| m.name == "structure-15m"));
}

/// A worker set with one channel only: flow supports a long, and the
/// price-structure worker reports a reading that votes for neither side.
struct FlowOnlyWorkers;

#[async_trait]
impl autobees::agent::workers::WorkerService for FlowOnlyWorkers {
    async fn spawn(
        &self,
        spec: autobees::agent::workers::WorkerSpec,
        _ctx: &ToolCtx<'_>,
    ) -> autobees::agent::workers::WorkerMemo {
        let numbers = match spec.name.as_str() {
            "price-structure" => HashMap::from([
                ("trend".to_string(), 0.0),
                ("setup".to_string(), 0.0),
                ("range_pos_1h".to_string(), 0.5),
            ]),
            _ => HashMap::from([
                ("news_sentiment".to_string(), 1.0),
                ("mentions".to_string(), 3.0),
            ]),
        };
        autobees::agent::workers::WorkerMemo {
            name: spec.name,
            findings: "stub".into(),
            numbers,
            confidence: 0.8,
            coin: spec.coin,
            ..Default::default()
        }
    }
}

/// A short under the floor without a confirmed breakdown is a card warning
/// ("1h range 0.9x without a confirmed breakdown"), not a refusal.
#[tokio::test]
async fn a_short_under_the_floor_advises_but_does_not_refuse_the_queens_short() {
    let memory = Arc::new(Memory::in_memory().unwrap());
    let exec = Arc::new(RecordingExec {
        orders: Mutex::new(Vec::new()),
        decisions_at_call: Mutex::new(Vec::new()),
        memory: memory.clone(),
        price: Decimal::from(100),
    });
    let queen = build(
        memory.clone(),
        Box::new(FakeMaker(QueenDecision {
            actions: vec![open_short(100)],
            rationale: "x".into(),
        })),
        exec.clone(),
        true,
    )
    .with_workers(Arc::new(MissingRangeWorkers))
    .with_market(Arc::new(StructureMarket {
        lower_lows: true,
        reclaim: false,
        breakdown: false,
        fail_15m: false,
    }));

    queen.cycle(&StubVenue, Decimal::from(1_000)).await;

    assert_eq!(
        exec.orders.lock().unwrap().len(),
        1,
        "the card advises on the short's location; the Queen's short still goes"
    );
    let vetoes = memory.recent_journal_kinds(&["code_veto"], 10).unwrap();
    assert!(
        !vetoes
            .iter()
            .any(|entry| entry.text.contains("short at the range extreme")),
        "{vetoes:?}"
    );
}

/// A 1h lower-low run is on the card; it does not refuse the long the Queen
/// chose even when the 15m reclaims.
#[tokio::test]
async fn a_1h_lower_low_advises_but_does_not_refuse_the_queens_open() {
    let memory = Arc::new(Memory::in_memory().unwrap());
    let exec = Arc::new(RecordingExec {
        orders: Mutex::new(Vec::new()),
        decisions_at_call: Mutex::new(Vec::new()),
        memory: memory.clone(),
        price: Decimal::from(100),
    });
    let queen = build(
        memory.clone(),
        Box::new(FakeMaker(QueenDecision {
            actions: vec![open(10)],
            rationale: "x".into(),
        })),
        exec.clone(),
        true,
    )
    .with_workers(Arc::new(FlowOnlyWorkers))
    .with_market(Arc::new(StructureMarket {
        lower_lows: true,
        reclaim: true,
        breakdown: false,
        fail_15m: false,
    }));

    queen.cycle(&StubVenue, Decimal::from(1_000)).await;

    assert_eq!(
        exec.orders.lock().unwrap().len(),
        1,
        "the card reports the 1h lower-low run; the Queen's open still goes"
    );
    let vetoes = memory.recent_journal_kinds(&["code_veto"], 10).unwrap();
    assert!(
        !vetoes.iter().any(|entry| entry
            .text
            .contains("1h structure is still making lower lows")),
        "{vetoes:?}"
    );
}

#[tokio::test]
async fn a_named_coin_outside_the_watchlist_gets_a_structure_vote() {
    let memory = Arc::new(Memory::in_memory().unwrap());
    let exec = Arc::new(RecordingExec {
        orders: Mutex::new(Vec::new()),
        decisions_at_call: Mutex::new(Vec::new()),
        memory: memory.clone(),
        price: Decimal::from(100),
    });
    let mut queen = build(
        memory.clone(),
        Box::new(FakeMaker(QueenDecision {
            actions: vec![open_coin("ETHUSDT", 10)],
            rationale: "x".into(),
        })),
        exec.clone(),
        true,
    )
    .with_workers(Arc::new(FlowOnlyWorkers))
    .with_market(Arc::new(StructureMarket {
        lower_lows: false,
        reclaim: true,
        breakdown: false,
        fail_15m: false,
    }));
    queen.cfg.watchlist = vec!["BTCUSDT".into()];

    queen.cycle(&StubVenue, Decimal::from(1_000)).await;

    // Flow alone is one channel. The 15m reclaim the execution phase
    // computes for the named coin is the second; without it the gate would
    // refuse on the quorum before the missing mark is ever reached.
    let vetoes = memory.recent_journal_kinds(&["code_veto"], 10).unwrap();
    assert!(
        !vetoes
            .iter()
            .any(|entry| entry.text.contains("fewer than two channels agree")),
        "the 15m reclaim must count for a named coin: {vetoes:?}"
    );
}

/// A market with no candles and one ticker: the on-demand mark path.
struct MarkMarket {
    mark: Option<Decimal>,
}

#[async_trait]
impl MarketApi for MarkMarket {
    async fn candles(
        &self,
        _symbol: &str,
        _interval: &str,
        _limit: usize,
    ) -> Result<Vec<Candle>, ExchangeError> {
        Ok(Vec::new())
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
            mark: self.mark,
        })
    }
}

#[tokio::test]
async fn an_open_fetches_a_missing_mark() {
    let memory = Arc::new(Memory::in_memory().unwrap());
    let exec = Arc::new(RecordingExec {
        orders: Mutex::new(Vec::new()),
        decisions_at_call: Mutex::new(Vec::new()),
        memory: memory.clone(),
        price: Decimal::from(100),
    });
    let queen = build(
        memory.clone(),
        Box::new(FakeMaker(QueenDecision {
            actions: vec![open_coin("ETHUSDT", 10)],
            rationale: "x".into(),
        })),
        exec.clone(),
        true,
    )
    .with_market(Arc::new(MarkMarket {
        mark: Some(Decimal::from(100)),
    }));

    queen.cycle(&StubVenue, Decimal::from(1_000)).await;

    let orders = exec.orders.lock().unwrap();
    assert_eq!(orders.len(), 1, "the named coin is priced on demand");
    assert_eq!(orders[0].symbol, "ETHUSDT");
}

#[tokio::test]
async fn an_open_without_a_mark_is_missing_mark() {
    let memory = Arc::new(Memory::in_memory().unwrap());
    let exec = Arc::new(RecordingExec {
        orders: Mutex::new(Vec::new()),
        decisions_at_call: Mutex::new(Vec::new()),
        memory: memory.clone(),
        price: Decimal::from(100),
    });
    let queen = build(
        memory.clone(),
        Box::new(FakeMaker(QueenDecision {
            actions: vec![open_coin("ETHUSDT", 10)],
            rationale: "x".into(),
        })),
        exec.clone(),
        true,
    )
    .with_market(Arc::new(MarkMarket { mark: None }));

    queen.cycle(&StubVenue, Decimal::from(1_000)).await;

    assert!(exec.orders.lock().unwrap().is_empty());
    let vetoes = memory.recent_journal_kinds(&["code_veto"], 5).unwrap();
    assert!(
        vetoes
            .iter()
            .any(|entry| entry.text.contains("missing_mark: no mark for ETHUSDT")),
        "the refusal must name the missing mark: {vetoes:?}"
    );
}

#[tokio::test]
async fn risk_above_the_old_cap_is_executed() {
    // Sizing is the Queen's decision: 110 notional at a stop 10 points from
    // the mark is 11 USD of risk (1.1% of 1,000), which the removed cap used
    // to refuse. The order must reach the venue now.
    let memory = Arc::new(Memory::in_memory().unwrap());
    let exec = Arc::new(RecordingExec {
        orders: Mutex::new(Vec::new()),
        decisions_at_call: Mutex::new(Vec::new()),
        memory: memory.clone(),
        price: Decimal::from(100),
    });
    let queen = build(
        memory.clone(),
        Box::new(FakeMaker(QueenDecision {
            actions: vec![open(110)],
            rationale: "x".into(),
        })),
        exec.clone(),
        true,
    );
    *queen.ledger.write().await = local_book(1_000, Vec::new());

    queen.cycle(&StubVenue, Decimal::from(1_000)).await;

    assert_eq!(
        exec.orders.lock().unwrap().len(),
        1,
        "a size above the removed 1% cap must not be refused"
    );
    let vetoes = memory.recent_journal_kinds(&["code_veto"], 5).unwrap();
    assert!(
        !vetoes.iter().any(|e| e.text.contains("risk_too_high")),
        "the code must not veto on a percentage cap: {vetoes:?}"
    );
}

/// Workers for the AVAX-shaped case: flow and price structure both support
/// the long. Other coins get a neutral reading.
struct AvaLongWorkers;

#[async_trait]
impl autobees::agent::workers::WorkerService for AvaLongWorkers {
    async fn spawn(
        &self,
        spec: autobees::agent::workers::WorkerSpec,
        _ctx: &ToolCtx<'_>,
    ) -> autobees::agent::workers::WorkerMemo {
        let numbers = if spec.coin == "AVAXUSDT" {
            match spec.name.as_str() {
                "price-structure" => HashMap::from([
                    ("trend".to_string(), 1.0),
                    ("setup".to_string(), 0.0),
                    ("range_pos_1h".to_string(), 0.6),
                ]),
                _ => HashMap::from([
                    ("news_sentiment".to_string(), 1.0),
                    ("mentions".to_string(), 4.0),
                ]),
            }
        } else {
            HashMap::from([("trend".to_string(), 0.0)])
        };
        autobees::agent::workers::WorkerMemo {
            name: spec.name,
            findings: "stub".into(),
            numbers,
            confidence: 0.8,
            coin: spec.coin,
            ..Default::default()
        }
    }
}

/// AVAX's tape: a rising 1h series (no lower lows), a 15m reclaim, and the
/// 8.697 mark the live case carried.
struct AvaxMarket;

#[async_trait]
impl MarketApi for AvaxMarket {
    async fn candles(
        &self,
        symbol: &str,
        interval: &str,
        _limit: usize,
    ) -> Result<Vec<Candle>, ExchangeError> {
        if symbol != "AVAXUSDT" {
            return Ok(Vec::new());
        }
        // Leave one bar of slack: the cycle clock is captured before the
        // fetch, so the last bar must already have closed.
        let now = chrono::Utc::now().timestamp_millis() - 900_000;
        let bars = if interval == "1h" {
            (0..30)
                .map(|i| {
                    let low = 8.0 + f64::from(i) * 0.01;
                    Candle {
                        open_time: now - i64::from(30 - i) * 3_600_000,
                        open: Decimal::try_from(low).unwrap(),
                        high: Decimal::try_from(low + 0.02).unwrap(),
                        low: Decimal::try_from(low).unwrap(),
                        close: Decimal::try_from(low + 0.01).unwrap(),
                        volume: Decimal::from(100),
                        quote_volume: Decimal::ZERO,
                        taker_buy_quote_volume: Decimal::ZERO,
                    }
                })
                .collect()
        } else {
            (0..30)
                .map(|i| {
                    let low = 8.0 + f64::from(i) * 0.01;
                    let volume = if i == 29 { 200 } else { 100 };
                    Candle {
                        open_time: now - i64::from(30 - i) * 900_000,
                        open: Decimal::try_from(low).unwrap(),
                        high: Decimal::try_from(low + 0.02).unwrap(),
                        low: Decimal::try_from(low).unwrap(),
                        close: Decimal::try_from(low + 0.01).unwrap(),
                        volume: Decimal::from(volume),
                        quote_volume: Decimal::ZERO,
                        taker_buy_quote_volume: Decimal::ZERO,
                    }
                })
                .collect()
        };
        Ok(bars)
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
            last: Decimal::new(8697, 3),
            mark: Some(Decimal::new(8697, 3)),
        })
    }
}

#[tokio::test]
async fn an_avax_like_named_coin_opens_with_15m_reclaim_and_mark() {
    let memory = Arc::new(Memory::in_memory().unwrap());
    let exec = Arc::new(RecordingExec {
        orders: Mutex::new(Vec::new()),
        decisions_at_call: Mutex::new(Vec::new()),
        memory: memory.clone(),
        price: Decimal::new(8697, 3),
    });
    let mut queen = build(
        memory.clone(),
        Box::new(FakeMaker(QueenDecision {
            actions: vec![QueenIntent {
                size_usd: Some(Decimal::from(200)),
                stop_px: Some(Decimal::new(8545, 3)),
                ..open_coin("AVAXUSDT", 200)
            }],
            rationale: "avax reclaim".into(),
        })),
        exec.clone(),
        true,
    )
    .with_workers(Arc::new(AvaLongWorkers))
    .with_market(Arc::new(AvaxMarket));
    queen.cfg.watchlist = vec!["BTCUSDT".into()];
    *queen.ledger.write().await = local_book(1_000, Vec::new());

    queen.cycle(&StubVenue, Decimal::from(1_000)).await;

    let orders = exec.orders.lock().unwrap();
    assert_eq!(orders.len(), 1, "the named coin must open: {orders:?}");
    assert_eq!(orders[0].symbol, "AVAXUSDT");
    let risk = risk_of(&orders[0], Decimal::new(8697, 3), Decimal::new(8545, 3));
    assert!(
        risk < Decimal::from(10),
        "risk {risk} must stay under the 1% cap"
    );
}

fn risk_of(req: &OrderReq, mark: Decimal, stop: Decimal) -> Decimal {
    let distance = (mark - stop).abs();
    req.qty * distance
}

/// A 1h feed that fails while the 15m tape confirms. The code cannot prove
/// the 1h structure is not making lower lows, so it must refuse the long.
struct FailingHourlyMarket;

#[async_trait]
impl MarketApi for FailingHourlyMarket {
    async fn candles(
        &self,
        _symbol: &str,
        interval: &str,
        _limit: usize,
    ) -> Result<Vec<Candle>, ExchangeError> {
        if interval == "1h" {
            return Err(ExchangeError::Other("1h down".into()));
        }
        let now = chrono::Utc::now().timestamp_millis();
        Ok((0..30)
            .map(|i| {
                let low = 100 + i;
                let volume = if i == 29 { 200 } else { 100 };
                Candle {
                    open_time: now - i64::from(30 - i) * 900_000,
                    open: Decimal::from(low),
                    high: Decimal::from(low + 1),
                    low: Decimal::from(low),
                    close: Decimal::from(low),
                    volume: Decimal::from(volume),
                    quote_volume: Decimal::ZERO,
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

/// An unreadable 1h feed is named on the card (`range ?`); it is not a veto on
/// the Queen's long.
#[tokio::test]
async fn an_unreadable_1h_advises_but_does_not_refuse_the_queens_open() {
    let memory = Arc::new(Memory::in_memory().unwrap());
    let exec = Arc::new(RecordingExec {
        orders: Mutex::new(Vec::new()),
        decisions_at_call: Mutex::new(Vec::new()),
        memory: memory.clone(),
        price: Decimal::from(100),
    });
    let queen = build(
        memory.clone(),
        Box::new(FakeMaker(QueenDecision {
            actions: vec![open(10)],
            rationale: "x".into(),
        })),
        exec.clone(),
        true,
    )
    .with_workers(Arc::new(FlowOnlyWorkers))
    .with_market(Arc::new(FailingHourlyMarket));

    queen.cycle(&StubVenue, Decimal::from(1_000)).await;

    assert_eq!(
        exec.orders.lock().unwrap().len(),
        1,
        "an unreadable structure is unknown, not permission to refuse the Queen"
    );
    let vetoes = memory.recent_journal_kinds(&["code_veto"], 10).unwrap();
    assert!(
        !vetoes
            .iter()
            .any(|entry| entry.text.contains("1h structure could not be read")),
        "{vetoes:?}"
    );
}

#[tokio::test]
async fn an_old_shadow_window_is_restarted_not_evaluated() {
    use autobees::agent::evolution::ShadowWindow;

    let memory = Arc::new(Memory::in_memory().unwrap());
    // A window recorded before the replay rules changed: no fidelity stamp,
    // so evaluating it would compare two different rule sets.
    let mut window = ShadowWindow::new(9, "candidate body", 2);
    window.fidelity = 0;
    memory.save_shadow(Some(&window)).unwrap();

    let maker = QueueMaker(Mutex::new(VecDeque::from([QueenDecision::hold("nothing")])));
    let queen = build(memory.clone(), Box::new(maker), Arc::new(NoopExec), true);
    *queen.shadow.lock().await = Some(window);

    queen.cycle(&StubVenue, Decimal::from(1_000)).await;

    assert!(
        queen.shadow.lock().await.is_none(),
        "the stale window was dropped"
    );
    assert!(memory.load_shadow().is_none(), "and cleared from the store");
    let log = memory.recent_journal(20, None).unwrap();
    assert!(
        log.iter().any(|e| e.text.contains("shadow restart")),
        "the restart is journalled"
    );
}

#[tokio::test]
async fn a_shadow_window_for_the_active_playbook_is_not_resumed_at_boot() {
    use autobees::agent::evolution::ShadowWindow;

    let memory = Arc::new(Memory::in_memory().unwrap());
    let body: String = "## edge_thesis\nactive\n## risk_model\nx\n## selection\nx\n## invalidation\nx\n## tool_preferences\nx\n".into();
    memory
        .save_playbook_version(&Playbook {
            version: 11,
            body: body.clone(),
            reason: "owner approved".into(),
            created: 0,
            active: true,
        })
        .unwrap();
    memory
        .save_shadow(Some(&ShadowWindow::new(11, body, 25)))
        .unwrap();

    let maker = EvolvingMaker {
        cand: Mutex::new(VecDeque::new()),
        proposals: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
    };
    let queen = build(memory.clone(), Box::new(maker), Arc::new(NoopExec), true);

    assert!(
        queen.shadow.lock().await.is_none(),
        "the boot does not resume a window whose candidate is active"
    );
    assert!(memory.load_shadow().is_none());
    let journal = memory.recent_journal(20, None).unwrap();
    assert!(
        journal.iter().any(|entry| entry.kind == "playbook_change"
            && entry.text.contains("shadow_abandoned")
            && entry.text.contains("candidate became active")),
        "the abandonment is journalled: {journal:?}"
    );

    queen.cycle(&StubVenue, Decimal::from(1_000)).await;
}

#[tokio::test]
async fn an_activation_mid_window_abandons_the_shadow_before_any_candidate_call() {
    use autobees::agent::evolution::ShadowWindow;

    let memory = Arc::new(Memory::in_memory().unwrap());
    let body: String = "## edge_thesis\nnew\n## risk_model\nx\n## selection\nx\n## invalidation\nx\n## tool_preferences\nx\n".into();
    memory
        .save_playbook_version(&Playbook {
            version: 10,
            body: "## edge_thesis\nold\n## risk_model\nx\n## selection\nx\n## invalidation\nx\n## tool_preferences\nx\n".into(),
            reason: "owner seed".into(),
            created: 0,
            active: true,
        })
        .unwrap();
    memory
        .save_playbook_version(&Playbook {
            version: 11,
            body: body.clone(),
            reason: "queen proposal".into(),
            created: 0,
            active: false,
        })
        .unwrap();
    memory
        .save_shadow(Some(&ShadowWindow::new(11, body, 25)))
        .unwrap();

    let queen = build(
        memory.clone(),
        Box::new(EvolvingMaker {
            cand: Mutex::new(VecDeque::new()),
            proposals: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        }),
        Arc::new(NoopExec),
        true,
    );
    memory
        .activate_playbook(11, "owner", "owner approved after review")
        .unwrap();

    queen.cycle(&StubVenue, Decimal::from(1_000)).await;

    assert!(
        queen.shadow.lock().await.is_none(),
        "a mid-window activation abandons the candidate window"
    );
    assert!(memory.load_shadow().is_none());
    let journal = memory.recent_journal(20, None).unwrap();
    assert!(
        journal
            .iter()
            .any(|entry| entry.text.contains("shadow_abandoned")),
        "the abandonment is journalled: {journal:?}"
    );
}

#[tokio::test]
async fn a_close_without_a_thesis_is_still_held_to_the_floor() {
    let memory = Arc::new(Memory::in_memory().unwrap());
    let exec = Arc::new(RecordingExec {
        orders: Mutex::new(Vec::new()),
        decisions_at_call: Mutex::new(Vec::new()),
        memory: memory.clone(),
        price: Decimal::from(100),
    });
    let maker = QueueMaker(Mutex::new(VecDeque::from([
        QueenDecision {
            actions: vec![open(50)],
            rationale: "open".into(),
        },
        QueenDecision {
            actions: vec![close(50)],
            rationale: "exit".into(),
        },
    ])));
    let mut queen = build(memory.clone(), Box::new(maker), exec.clone(), true);
    queen.cfg.min_profit_r = 1.0;
    queen.cfg.stale_bars = 8;
    queen.cycle(&StubVenue, Decimal::from(1_000)).await;
    assert_eq!(exec.orders.lock().unwrap().len(), 1, "the open filled");

    // A position the book holds with no thesis — reconcile-adopted, or a
    // write that failed — used to skip the floor entirely.
    memory.close_thesis("BTCUSDT").unwrap();
    assert!(memory.open_thesis_by_coin("BTCUSDT").unwrap().is_none());

    queen
        .marks
        .write()
        .await
        .insert("BTCUSDT".into(), Decimal::new(1002, 1));
    queen.cycle(&StubVenue, Decimal::from(1_000)).await;

    assert_eq!(
        exec.orders.lock().unwrap().len(),
        1,
        "the +0.02R close must not execute without a thesis"
    );
    let vetoes = memory.recent_journal_kinds(&["code_veto"], 5).unwrap();
    assert!(
        vetoes.iter().any(|e| e.text.contains("profit below min R")),
        "{vetoes:?}"
    );
}

#[tokio::test]
async fn a_full_window_restored_from_a_crash_is_judged_not_frozen() {
    use autobees::agent::evolution::ShadowWindow;

    let memory = Arc::new(Memory::in_memory().unwrap());
    // A window that was recorded to its limit and never judged: the process
    // stopped between the save and the evaluation. Ignoring it would freeze
    // the evolution cadence forever.
    let mut window = ShadowWindow::new(1, "candidate body", 1);
    window.decisions = 1;
    memory.save_shadow(Some(&window)).unwrap();

    let maker = QueueMaker(Mutex::new(VecDeque::from([QueenDecision::hold("nothing")])));
    let queen = build(memory.clone(), Box::new(maker), Arc::new(NoopExec), true);
    assert!(
        queen.shadow.lock().await.is_some(),
        "the full window is restored"
    );

    queen.cycle(&StubVenue, Decimal::from(1_000)).await;

    assert!(
        queen.shadow.lock().await.is_none(),
        "the full window was judged and cleared"
    );
    let log = memory.recent_journal(20, None).unwrap();
    assert!(
        log.iter().any(|e| e.text.contains("discarded v1")),
        "the verdict is journalled"
    );
}

#[tokio::test]
async fn a_short_under_the_floor_with_confirmed_breakdown_reaches_the_other_checks() {
    let memory = Arc::new(Memory::in_memory().unwrap());
    let exec = Arc::new(RecordingExec {
        orders: Mutex::new(Vec::new()),
        decisions_at_call: Mutex::new(Vec::new()),
        memory: memory.clone(),
        price: Decimal::from(243),
    });
    let queen = build(
        memory.clone(),
        Box::new(FakeMaker(QueenDecision {
            actions: vec![open_short(100)],
            rationale: "x".into(),
        })),
        exec.clone(),
        true,
    )
    .with_workers(Arc::new(MissingRangeWorkers))
    .with_market(Arc::new(StructureMarket {
        lower_lows: true,
        reclaim: false,
        breakdown: true,
        fail_15m: false,
    }));

    queen.cycle(&StubVenue, Decimal::from(1_000)).await;

    let vetoes = memory.recent_journal_kinds(&["code_veto"], 10).unwrap();
    assert!(
        !vetoes
            .iter()
            .any(|entry| entry.text.contains("short at the range extreme")),
        "a confirmed breakdown must not be refused as an oversold short: {vetoes:?}"
    );
}
