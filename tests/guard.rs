use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use autobees::agent::guard::{Guard, close_order, stop_breached, take_profit_reached};
use autobees::exchange::types::{ExchangeError, Executor, Fill, MarketApi, OrderReq, Side};
use autobees::exec::SimExecutor;
use autobees::ledger::{Ledger, Position};
use rust_decimal::Decimal;

fn pos(symbol: &str, side: Side, qty: &str, entry: &str, stop: Option<&str>) -> Position {
    Position {
        symbol: symbol.into(),
        side,
        qty: qty.parse().unwrap(),
        entry: entry.parse().unwrap(),
        leverage: 5.0,
        stop_px: stop.map(|s| s.parse().unwrap()),
        take_profit_px: None,
    }
}

struct Recorder(Mutex<Vec<OrderReq>>);

#[async_trait]
impl Executor for Recorder {
    async fn place(&self, req: OrderReq) -> Result<Fill, ExchangeError> {
        let fill = Fill {
            symbol: req.symbol.clone(),
            side: req.side,
            qty: req.notional / Decimal::from(100),
            price: Decimal::from(100),
            fee: Decimal::ZERO,
            leverage: req.leverage,
        };
        self.0.lock().unwrap().push(req);
        Ok(fill)
    }
}

struct Rejecting;

#[async_trait]
impl Executor for Rejecting {
    async fn place(&self, _req: OrderReq) -> Result<Fill, ExchangeError> {
        Err(ExchangeError::Other(
            "binance /fapi/v1/order 400 Bad Request: {\"code\":-2022}".into(),
        ))
    }
}

#[test]
fn long_breaches_on_mark_below_stop() {
    let p = pos("BTCUSDT", Side::Long, "1", "100", Some("100"));
    assert!(stop_breached(&p, Decimal::from(99)));
    assert!(!stop_breached(&p, Decimal::from(101)));
}

#[test]
fn short_breaches_on_mark_above_stop() {
    let p = pos("BTCUSDT", Side::Short, "-1", "100", Some("100"));
    assert!(stop_breached(&p, Decimal::from(101)));
    assert!(!stop_breached(&p, Decimal::from(99)));
}

#[test]
fn no_stop_never_breaches() {
    let p = pos("BTCUSDT", Side::Long, "1", "100", None);
    assert!(!stop_breached(&p, Decimal::from(1)));
}

#[test]
fn take_profit_triggers_on_the_profitable_side() {
    let mut long = pos("BTCUSDT", Side::Long, "1", "100", None);
    long.take_profit_px = Some(Decimal::from(110));
    assert!(take_profit_reached(&long, Decimal::from(110)));
    assert!(!take_profit_reached(&long, Decimal::from(109)));

    let mut short = pos("BTCUSDT", Side::Short, "-1", "100", None);
    short.take_profit_px = Some(Decimal::from(90));
    assert!(take_profit_reached(&short, Decimal::from(90)));
    assert!(!take_profit_reached(&short, Decimal::from(91)));
}

#[test]
fn close_uses_exit_side() {
    let long = pos("BTCUSDT", Side::Long, "1", "100", Some("90"));
    let order = close_order(&long, Decimal::from(90), "abgBTC1".into());
    assert_eq!(order.side, Side::Short);
    assert!(order.reduce_only);
    assert_eq!(order.notional, Decimal::from(90));

    let short = pos("BTCUSDT", Side::Short, "-1", "100", Some("110"));
    assert_eq!(
        close_order(&short, Decimal::from(110), "abgBTC2".into()).side,
        Side::Long
    );
}

/// Wire a Book to a shared ledger and marks map, with the venue-protection
/// port backed by this same executor (paper executors no-op there).
fn book_for(
    memory: &Arc<autobees::agent::memory::Memory>,
    exec: Arc<dyn Executor>,
    ledger: Arc<tokio::sync::RwLock<Ledger>>,
    marks: Arc<tokio::sync::RwLock<HashMap<String, Decimal>>>,
) -> autobees::agent::book::Book {
    let bus = autobees::events::EventBus::default();
    let protect = Arc::new(autobees::agent::protection::VenueProtectionSync::new(
        exec,
        ledger.clone(),
        memory.clone(),
        bus.clone(),
    ));
    autobees::agent::book::Book::new(
        ledger,
        marks,
        memory.clone(),
        bus,
        protect,
        "paper".into(),
        Decimal::from(1_000),
    )
}

#[tokio::test]
async fn guard_close_does_not_flip_a_paper_position() {
    let memory = Arc::new(autobees::agent::memory::Memory::in_memory().unwrap());
    let ledger = Arc::new(tokio::sync::RwLock::new(Ledger::default()));
    ledger.write().await.positions.insert(
        "BTCUSDT".into(),
        pos("BTCUSDT", Side::Long, "1", "100", Some("100")),
    );
    let marks_raw = HashMap::from([("BTCUSDT".to_string(), Decimal::from(90))]);
    let marks = Arc::new(tokio::sync::RwLock::new(marks_raw.clone()));
    let exec: Arc<dyn Executor> = Arc::new(SimExecutor::new(marks_raw));

    let guard = Guard::new(exec.clone());
    let book = book_for(&memory, exec, ledger.clone(), marks);
    let run = guard
        .run(&book, true, chrono::Utc::now().timestamp(), 120, &memory)
        .await;

    assert_eq!(run.closed, 1);
    assert_eq!(run.unclosed, 0);
    assert!(
        ledger.read().await.positions.is_empty(),
        "a close at a different mark must not leave a reversed position"
    );
}

#[tokio::test]
async fn guard_closes_breached_only() {
    let exec = Arc::new(Recorder(Mutex::new(Vec::new())));
    let memory = Arc::new(autobees::agent::memory::Memory::in_memory().unwrap());
    let ledger = Arc::new(tokio::sync::RwLock::new(Ledger::default()));
    {
        let mut ledger = ledger.write().await;
        ledger.positions.insert(
            "BTCUSDT".into(),
            pos("BTCUSDT", Side::Long, "1", "100", Some("100")),
        );
        ledger.positions.insert(
            "ETHUSDT".into(),
            pos("ETHUSDT", Side::Long, "1", "100", None),
        );
    }
    let marks = Arc::new(tokio::sync::RwLock::new(HashMap::from([
        ("BTCUSDT".to_string(), Decimal::from(99)),
        ("ETHUSDT".to_string(), Decimal::from(99)),
    ])));

    let guard = Guard::new(exec.clone());
    let book = book_for(&memory, exec.clone(), ledger, marks);
    let run = guard
        .run(&book, true, chrono::Utc::now().timestamp(), 120, &memory)
        .await;

    assert_eq!(run.closed, 1);

    let calls = exec.0.lock().unwrap();
    assert_eq!(calls.len(), 1);
    assert!(calls[0].reduce_only);
    assert_eq!(calls[0].symbol, "BTCUSDT");
}

/// A venue that is already flat rejects the reduce-only close (`-2022`). The
/// guard must report it, so the caller re-reads the venue instead of replaying
/// the same order every tick until the five-minute reconcile.
#[tokio::test]
async fn a_rejected_close_is_reported_as_unclosed() {
    let exec: Arc<dyn Executor> = Arc::new(Rejecting);
    let memory = Arc::new(autobees::agent::memory::Memory::in_memory().unwrap());
    let ledger = Arc::new(tokio::sync::RwLock::new(Ledger::default()));
    ledger.write().await.positions.insert(
        "SOLUSDT".into(),
        pos("SOLUSDT", Side::Long, "6.66", "75.07", Some("74.5")),
    );
    let marks = Arc::new(tokio::sync::RwLock::new(HashMap::from([(
        "SOLUSDT".to_string(),
        Decimal::new(7447, 2),
    )])));
    let guard = Guard::new(exec.clone());
    let book = book_for(&memory, exec, ledger.clone(), marks);

    let run = guard
        .run(&book, true, chrono::Utc::now().timestamp(), 120, &memory)
        .await;

    assert_eq!(run.closed, 0);
    assert_eq!(run.unclosed, 1, "a rejected close is an unclosed position");
    assert!(run.reconcile_due(), "the caller must re-read the venue");
    assert!(
        ledger.read().await.positions.contains_key("SOLUSDT"),
        "a failed close must not invent an exit"
    );
}

#[tokio::test]
async fn guard_take_profit_closes_only_when_enabled() {
    let exec = Arc::new(Recorder(Mutex::new(Vec::new())));
    let memory = Arc::new(autobees::agent::memory::Memory::in_memory().unwrap());
    let ledger = Arc::new(tokio::sync::RwLock::new(Ledger::default()));
    {
        let mut long = pos("BTCUSDT", Side::Long, "1", "100", Some("90"));
        long.take_profit_px = Some(Decimal::from(110));
        ledger
            .write()
            .await
            .positions
            .insert("BTCUSDT".into(), long);
    }
    let marks = Arc::new(tokio::sync::RwLock::new(HashMap::from([(
        "BTCUSDT".to_string(),
        Decimal::from(111),
    )])));

    // Live leaves take profit to the venue's resting order.
    let live_guard = Guard::new(exec.clone());
    let book = book_for(&memory, exec.clone(), ledger.clone(), marks.clone());
    let now = chrono::Utc::now().timestamp();
    assert_eq!(
        live_guard.run(&book, true, now, 120, &memory).await.closed,
        0
    );

    let paper_guard = Guard::new(exec.clone()).with_take_profit(true);
    assert_eq!(
        paper_guard.run(&book, true, now, 120, &memory).await.closed,
        1
    );
    let calls = exec.0.lock().unwrap();
    assert_eq!(calls.len(), 1);
    assert!(calls[0].reduce_only);
    assert_eq!(calls[0].side, Side::Short);
}

#[test]
fn zero_qty_never_breaches() {
    let p = pos("BTCUSDT", Side::Long, "0", "100", Some("100"));
    assert!(!stop_breached(&p, Decimal::from(1)));
}

/// The close order must carry the exact position quantity. A notional-sized
/// close is only correct at one price, so the venue's own fill price leaves a
/// dust position behind — and a dust position keeps its stop and re-triggers
/// the guard on the next tick.
#[test]
fn close_order_carries_the_exact_position_quantity() {
    let long = pos("BTCUSDT", Side::Long, "1.25", "100", Some("90"));
    let order = close_order(&long, Decimal::from(90), "abgBTC1".into());
    assert_eq!(order.qty, Decimal::new(125, 2));
    assert_eq!(order.notional, Decimal::new(11250, 2));

    let short = pos("BTCUSDT", Side::Short, "-2.5", "100", Some("110"));
    assert_eq!(
        close_order(&short, Decimal::from(110), "abgBTC2".into()).qty,
        Decimal::new(25, 1)
    );
}

/// A guard close is an order like any other: a timed-out one may have filled,
/// so it needs an id the venue can be asked about.
#[test]
fn a_guard_close_is_identifiable_at_the_venue() {
    let long = pos("BTCUSDT", Side::Long, "1.25", "100", Some("90"));
    let order = close_order(&long, Decimal::from(90), "abgBTCUSDT1".into());
    assert_eq!(order.client_order_id.as_deref(), Some("abgBTCUSDT1"));
    assert!(order.reduce_only);
}

/// A paper close at a mark different from the entry must land on the whole
/// position. Otherwise the residual dust keeps the stop attached and the
/// guard closes the same coin over and over.
#[tokio::test]
async fn paper_guard_close_leaves_no_dust() {
    let memory = Arc::new(autobees::agent::memory::Memory::in_memory().unwrap());
    let ledger = Arc::new(tokio::sync::RwLock::new(Ledger::default()));
    ledger.write().await.positions.insert(
        "BTCUSDT".into(),
        pos("BTCUSDT", Side::Long, "1.25", "100", Some("100")),
    );
    // The feed ticker differs from the entry price, so a notional-sized close
    // would compute a different quantity.
    let marks_raw = HashMap::from([("BTCUSDT".to_string(), Decimal::from(97))]);
    let marks = Arc::new(tokio::sync::RwLock::new(marks_raw.clone()));

    let exec: Arc<dyn Executor> = Arc::new(SimExecutor::new(marks_raw));
    let guard = Guard::new(exec.clone());
    let book = book_for(&memory, exec, ledger.clone(), marks);
    let run = guard
        .run(&book, true, chrono::Utc::now().timestamp(), 120, &memory)
        .await;

    assert_eq!(run.closed, 1);
    assert!(
        ledger.read().await.positions.is_empty(),
        "a guard close must flatten the position, not leave dust"
    );
}

#[test]
fn take_profit_closes_only_on_the_profit_side() {
    let short = Position {
        symbol: "BTCUSDT".into(),
        side: Side::Short,
        qty: -Decimal::ONE,
        entry: Decimal::from(100),
        leverage: 5.0,
        stop_px: Some(Decimal::from(102)),
        take_profit_px: Some(Decimal::from(90)),
    };
    assert!(!take_profit_reached(&short, Decimal::from(91)));
    assert!(take_profit_reached(&short, Decimal::from(90)));
}

#[test]
fn a_take_profit_on_the_wrong_side_never_closes_the_position() {
    let mut long = pos("BTCUSDT", Side::Long, "1", "100", Some("90"));
    // A long "take profit" below entry is really a stop at a profit the market
    // has not made; honouring it would close the position at the next scan.
    long.take_profit_px = Some(Decimal::from(90));
    assert!(!take_profit_reached(&long, Decimal::from(89)));
    assert!(!take_profit_reached(&long, Decimal::from(101)));

    let mut short = pos("BTCUSDT", Side::Short, "-1", "100", Some("110"));
    short.take_profit_px = Some(Decimal::from(110));
    assert!(!take_profit_reached(&short, Decimal::from(111)));
    assert!(!take_profit_reached(&short, Decimal::from(99)));
}

#[test]
fn a_take_profit_on_the_profit_side_still_closes() {
    let mut long = pos("BTCUSDT", Side::Long, "1", "100", Some("110"));
    long.take_profit_px = Some(Decimal::from(110));
    assert!(take_profit_reached(&long, Decimal::from(110)));

    let mut short = pos("BTCUSDT", Side::Short, "-1", "100", Some("90"));
    short.take_profit_px = Some(Decimal::from(90));
    assert!(take_profit_reached(&short, Decimal::from(90)));
}

/// A decision maker that never decides: the guard tests never run a cycle.
struct NoMaker;

#[async_trait]
impl autobees::agent::r#loop::DecisionMaker for NoMaker {
    async fn decide(
        &self,
        _ctx: &autobees::agent::tools::ToolCtx<'_>,
    ) -> autobees::agent::types::QueenDecision {
        autobees::agent::types::QueenDecision::hold("guard test")
    }
}

/// A ticker with a last price and an optional mark, standing in for the
/// venue's two price concepts.
struct MarkMarket {
    last: Decimal,
    mark: Option<Decimal>,
}

#[async_trait]
impl MarketApi for MarkMarket {
    async fn candles(
        &self,
        _symbol: &str,
        _interval: &str,
        _limit: usize,
    ) -> Result<Vec<autobees::exchange::types::Candle>, ExchangeError> {
        Ok(Vec::new())
    }

    async fn instruments(
        &self,
    ) -> Result<Vec<autobees::exchange::types::Instrument>, ExchangeError> {
        Ok(Vec::new())
    }

    async fn funding(
        &self,
        _symbol: &str,
    ) -> Result<autobees::exchange::types::Funding, ExchangeError> {
        Ok(autobees::exchange::types::Funding {
            rate: Decimal::ZERO,
        })
    }

    async fn open_interest(&self, _symbol: &str) -> Result<Decimal, ExchangeError> {
        Ok(Decimal::ZERO)
    }

    async fn ticker(
        &self,
        _symbol: &str,
    ) -> Result<autobees::exchange::types::Ticker, ExchangeError> {
        Ok(autobees::exchange::types::Ticker {
            last: self.last,
            mark: self.mark,
        })
    }
}

fn guard_loop(market: MarkMarket, exec: &Arc<Recorder>) -> autobees::agent::r#loop::QueenLoop {
    autobees::agent::r#loop::QueenLoop::new(
        Arc::new(autobees::agent::memory::Memory::in_memory().unwrap()),
        exec.clone(),
        Box::new(NoMaker),
        autobees::agent::r#loop::LoopConfig {
            agent_enabled: true,
            ..Default::default()
        },
    )
    .with_guard(autobees::agent::guard::Guard::new(exec.clone()))
    .with_market(Arc::new(market))
}

#[tokio::test]
async fn the_guard_uses_the_mark_not_the_last_price() {
    let exec = Arc::new(Recorder(Mutex::new(Vec::new())));
    let queen = guard_loop(
        MarkMarket {
            last: Decimal::from(95),
            mark: Some(Decimal::from(105)),
        },
        &exec,
    );
    queen.ledger.write().await.positions.insert(
        "BTCUSDT".into(),
        pos("BTCUSDT", Side::Long, "1", "100", Some("100")),
    );

    queen.refresh_position_marks().await;
    assert_eq!(
        queen.marks.read().await.get("BTCUSDT").copied(),
        Some(Decimal::from(105)),
        "the guard judges the mark, not the last price"
    );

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
        exec.0.lock().unwrap().is_empty(),
        "a mark above the stop must not close, even when the last price is below it"
    );
}

#[tokio::test]
async fn a_missing_mark_does_not_become_the_last_price() {
    let exec = Arc::new(Recorder(Mutex::new(Vec::new())));
    let queen = guard_loop(
        MarkMarket {
            last: Decimal::from(95),
            mark: None,
        },
        &exec,
    );
    queen.ledger.write().await.positions.insert(
        "BTCUSDT".into(),
        pos("BTCUSDT", Side::Long, "1", "100", Some("100")),
    );
    queen
        .marks
        .write()
        .await
        .insert("BTCUSDT".into(), Decimal::from(105));

    queen.refresh_position_marks().await;
    assert_eq!(
        queen.marks.read().await.get("BTCUSDT").copied(),
        Some(Decimal::from(105)),
        "a missing mark must leave the last known one alone"
    );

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
        exec.0.lock().unwrap().is_empty(),
        "the last price must not stand in for a missing mark"
    );
}
