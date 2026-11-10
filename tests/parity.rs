#![allow(unsafe_code)]

use std::collections::HashMap;
use std::sync::Arc;

use autobees::agent::memory::Memory;
use autobees::agent::runtime;
use autobees::agent::types::QueenDecision;
use autobees::config::Config;
use autobees::exchange::types::Executor;
use autobees::exec::SimExecutor;
use autobees::replay::run_transcript;

#[test]
fn disabled_is_byte_identical() {
    unsafe { std::env::set_var("AGENT_ENABLED", "false") };

    let cfg = Config::from_env().unwrap();
    let memory = Arc::new(Memory::in_memory().unwrap());
    let exec: Arc<dyn Executor> = Arc::new(SimExecutor::new(HashMap::new()));

    assert!(runtime::init(&cfg, memory, exec, None, None, None, Vec::new()).is_none());
    assert_eq!(runtime::boot_line(), "autobees boot — agent disabled");
}

#[test]
fn replay_reproduces_decisions() {
    let transcript = vec![
        QueenDecision::hold("a"),
        QueenDecision::hold("b"),
        QueenDecision {
            actions: Vec::new(),
            rationale: "c".into(),
        },
    ];

    let first = Memory::in_memory().unwrap();
    let second = Memory::in_memory().unwrap();
    run_transcript(&first, &transcript).unwrap();
    run_transcript(&second, &transcript).unwrap();

    assert_eq!(
        first.decision_rows().unwrap(),
        second.decision_rows().unwrap()
    );
}

/// The paper path and the live path must produce the same book for the same
/// intents. "Silent divergence from paper" is a listed anti-goal: a
/// strategy that behaves differently in paper than in live has never been
/// tested at all.
///
/// The quantity is the order's unit: the loop sizes it once, at the mark the
/// decision was made on, and both venues trade that number. Paper must not
/// re-derive it from a notional at whatever price the feed reports later.
#[test]
fn paper_fills_the_quantity_the_intent_asked_for() {
    use autobees::exchange::types::{OrderReq, Side};
    use rust_decimal::Decimal;

    let marks = HashMap::from([("BTCUSDT".to_string(), Decimal::from(95))]);
    let paper = SimExecutor::new(marks).with_fee_bps(Decimal::from(4));
    let fill = futures_executor_block_on(paper.place(OrderReq {
        symbol: "BTCUSDT".into(),
        side: Side::Long,
        notional: Decimal::from(1_000),
        qty: Decimal::from(10),
        client_order_id: None,
        leverage: 5.0,
        stop_px: None,
        take_profit_px: None,
        reduce_only: false,
    }))
    .unwrap();

    assert_eq!(fill.qty, Decimal::from(10));
    assert_eq!(fill.price, Decimal::from(95));
    // 4 basis points on a $950 fill is $0.38.
    assert_eq!(fill.fee, Decimal::new(38, 2));
}

/// A reduction must trade the same base quantity in paper as it would live,
/// and must leave no dust behind in either.
#[test]
fn paper_and_live_reduce_by_the_same_quantity() {
    use autobees::exchange::types::{OrderReq, Side};
    use autobees::ledger::Ledger;
    use rust_decimal::Decimal;

    let price = Decimal::from(97);
    let marks = HashMap::from([("BTCUSDT".to_string(), price)]);
    let exec = SimExecutor::new(marks.clone());

    // The position was opened at 100 and the mark is now 97: a notional-sized
    // close computed at 100 would fill fewer units than the position holds.
    let mut ledger = Ledger {
        cash: Decimal::from(1_000),
        ..Ledger::default()
    };
    ledger
        .apply_fill(&autobees::exchange::types::Fill {
            symbol: "BTCUSDT".into(),
            side: Side::Long,
            qty: Decimal::new(125, 2),
            price: Decimal::from(100),
            fee: Decimal::ZERO,
            leverage: 5.0,
        })
        .unwrap();

    let fill = futures_executor_block_on(exec.place(OrderReq {
        symbol: "BTCUSDT".into(),
        side: Side::Short,
        notional: Decimal::new(125, 2) * price,
        qty: Decimal::new(125, 2),
        client_order_id: None,
        leverage: 5.0,
        stop_px: None,
        take_profit_px: None,
        reduce_only: true,
    }))
    .unwrap();

    ledger.apply_fill(&fill).unwrap();
    assert!(
        ledger.positions.is_empty(),
        "a reduction must land on the whole position, not leave dust"
    );
}

/// A tiny blocking executor for the sync parity assertions.
fn futures_executor_block_on<F: std::future::Future>(future: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(future)
}
