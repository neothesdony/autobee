//! The dashboard cards read the engine's memory. These tests pin the three
//! behaviours the board depends on:
//!
//! 1. A code-level refusal reaches the "Code vetoes" card.
//! 2. A stop-guard exit leaves a calibration sample, so the Calibration card
//!    counts every closed trade.
//! 3. The stated confidence survives the round trip through the thesis, so a
//!    guard exit can be scored against what the Queen said.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use autobees::agent::guard::Guard;
use autobees::agent::r#loop::{DecisionMaker, LoopConfig, QueenLoop};
use autobees::agent::memory::{Memory, Thesis};
use autobees::agent::types::{Action, EdgeClass, QueenDecision, QueenIntent, Side};
use autobees::agent::validate::VenueView;
use autobees::archive::{Archive, utc_day};
use autobees::exchange::types::{ExchangeError, Executor, Fill, OrderReq};
use rust_decimal::Decimal;
use tempfile::tempdir;

struct FakeMaker(QueenDecision);

#[async_trait]
impl DecisionMaker for FakeMaker {
    async fn decide(&self, _ctx: &autobees::agent::tools::ToolCtx<'_>) -> QueenDecision {
        self.0.clone()
    }
}

struct StubVenue;

#[async_trait]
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

/// A guard exit is a closed trade, and every closed trade must be scored.
/// The BCHUSDT trade of 2026-10-20 closed through the stop guard and left
/// no calibration sample, so the Calibration card read "0 scored entries"
/// while a trade was on the board.
#[tokio::test]
async fn a_guard_exit_leaves_a_calibration_sample() {
    let memory = Arc::new(Memory::in_memory().unwrap());
    let exec = Arc::new(RecordingExec {
        orders: Mutex::new(Vec::new()),
        price: Decimal::from(99),
    });
    let queen = QueenLoop::new(
        memory.clone(),
        exec.clone(),
        Box::new(FakeMaker(QueenDecision::hold("no edge"))),
        LoopConfig {
            agent_enabled: true,
            ..LoopConfig::default()
        },
    )
    .with_guard_runner(Arc::new(
        autobees::agent::guard_runner::GuardRunnerImpl::new(),
    ));

    // The Queen opened this with a stated confidence of 0.6, so the thesis
    // carries it. Without it the exit cannot be scored.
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
            confidence: 0.6,
            entry_px: None,
            stop_px: None,
            size_usd: None,
        })
        .unwrap();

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

    let ctx = autobees::agent::guard_runner::GuardContext {
        ledger: Arc::new(autobees::agent::ledger_store::RwLockLedgerStore::new(
            queen.ledger.clone(),
        )),
        marks: queen.marks.clone(),
        reconciler: queen.reconciler.clone(),
        exec: queen.exec.clone(),
        config: autobees::agent::guard_runner::GuardConfig::default(),
        bus: queen.bus.clone(),
        memory: queen.memory.clone(),
        archive: queen.archive.clone(),
        market_updated_at: queen.market_updated_at.clone(),
    };
    queen.guard_runner.run(&ctx).await;

    let (samples, _mean) = memory.calibration_summary().unwrap();
    assert_eq!(
        samples, 1,
        "a closed trade must leave a calibration sample; the Calibration card reads this table"
    );
}

/// The sample is scored against what the Queen actually said, not against a
/// default. A guard exit that lost money against a stated 0.6 confidence
/// scores 0.36; the same exit against a stated 0.2 scores 0.04.
#[tokio::test]
async fn a_guard_exit_is_scored_against_the_stated_confidence() {
    let memory = Arc::new(Memory::in_memory().unwrap());
    let exec = Arc::new(RecordingExec {
        orders: Mutex::new(Vec::new()),
        price: Decimal::from(99),
    });
    let queen = QueenLoop::new(
        memory.clone(),
        exec.clone(),
        Box::new(FakeMaker(QueenDecision::hold("no edge"))),
        LoopConfig {
            agent_enabled: true,
            ..LoopConfig::default()
        },
    )
    .with_guard_runner(Arc::new(
        autobees::agent::guard_runner::GuardRunnerImpl::new(),
    ));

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
            confidence: 0.6,
            entry_px: None,
            stop_px: None,
            size_usd: None,
        })
        .unwrap();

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

    let ctx = autobees::agent::guard_runner::GuardContext {
        ledger: Arc::new(autobees::agent::ledger_store::RwLockLedgerStore::new(
            queen.ledger.clone(),
        )),
        marks: queen.marks.clone(),
        reconciler: queen.reconciler.clone(),
        exec: queen.exec.clone(),
        config: autobees::agent::guard_runner::GuardConfig::default(),
        bus: queen.bus.clone(),
        memory: queen.memory.clone(),
        archive: queen.archive.clone(),
        market_updated_at: queen.market_updated_at.clone(),
    };
    queen.guard_runner.run(&ctx).await;

    let rows = memory.calibration_rows(4).unwrap();
    assert_eq!(rows.len(), 1);
    assert!(
        (rows[0].said - 0.6).abs() < 1e-9,
        "the sample records what the Queen said, got {}",
        rows[0].said
    );
    // A losing exit against a stated 0.6: (0.6 - 0)^2 = 0.36.
    assert!(
        (rows[0].brier - 0.36).abs() < 1e-9,
        "the sample is scored against the stated confidence, got {}",
        rows[0].brier
    );
}

/// A guard exit with no thesis behind it has no stated confidence to score
/// against. It must still be a closed trade, but it must not invent a
/// confidence: a fabricated 0.5 would be a calibration lie.
#[tokio::test]
async fn a_guard_exit_without_a_thesis_is_not_scored() {
    let memory = Arc::new(Memory::in_memory().unwrap());
    let exec = Arc::new(RecordingExec {
        orders: Mutex::new(Vec::new()),
        price: Decimal::from(99),
    });
    let queen = QueenLoop::new(
        memory.clone(),
        exec.clone(),
        Box::new(FakeMaker(QueenDecision::hold("no edge"))),
        LoopConfig {
            agent_enabled: true,
            ..LoopConfig::default()
        },
    )
    .with_guard_runner(Arc::new(
        autobees::agent::guard_runner::GuardRunnerImpl::new(),
    ));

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

    let ctx = autobees::agent::guard_runner::GuardContext {
        ledger: Arc::new(autobees::agent::ledger_store::RwLockLedgerStore::new(
            queen.ledger.clone(),
        )),
        marks: queen.marks.clone(),
        reconciler: queen.reconciler.clone(),
        exec: queen.exec.clone(),
        config: autobees::agent::guard_runner::GuardConfig::default(),
        bus: queen.bus.clone(),
        memory: queen.memory.clone(),
        archive: queen.archive.clone(),
        market_updated_at: queen.market_updated_at.clone(),
    };
    queen.guard_runner.run(&ctx).await;

    assert_eq!(
        memory.closed_count().unwrap(),
        1,
        "it is still a closed trade"
    );
    let (samples, _) = memory.calibration_summary().unwrap();
    assert_eq!(
        samples, 0,
        "no stated confidence means no sample; a default would be a fiction"
    );
}

/// The confidence the Queen stated must survive the round trip through the
/// thesis, or the guard exit can never be scored.
#[tokio::test]
async fn a_thesis_keeps_the_stated_confidence() {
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
            confidence: 0.72,
            entry_px: None,
            stop_px: None,
            size_usd: None,
        })
        .unwrap();

    let thesis = memory.thesis_by_coin("BTCUSDT").unwrap().unwrap();
    assert!(
        (thesis.confidence - 0.72).abs() < 1e-9,
        "the stated confidence must round trip, got {}",
        thesis.confidence
    );
}

/// The confidence the Queen stated on an OPEN must reach the thesis, so a
/// later stop-out is scored against the right number.
#[tokio::test]
async fn an_open_persists_the_stated_confidence() {
    let memory = Arc::new(Memory::in_memory().unwrap());
    let exec = Arc::new(RecordingExec {
        orders: Mutex::new(Vec::new()),
        price: Decimal::from(100),
    });
    let queen = QueenLoop::new(
        memory.clone(),
        exec.clone(),
        Box::new(FakeMaker(QueenDecision {
            actions: vec![open(50)],
            rationale: "open".into(),
        })),
        LoopConfig {
            agent_enabled: true,
            max_positions: 10,
            ..LoopConfig::default()
        },
    );

    // An order is sized at a price, so the cycle needs the mark the live
    // engine would have refreshed from the feed. Without one the open is
    // vetoed ("no mark for BTCUSDT") rather than sized at a guess.
    queen
        .marks
        .write()
        .await
        .insert("BTCUSDT".into(), Decimal::from(100));

    queen.cycle(&StubVenue, Decimal::from(1_000)).await;

    let thesis = memory.thesis_by_coin("BTCUSDT").unwrap().unwrap();
    assert!(
        (thesis.confidence - 0.6).abs() < 1e-9,
        "the thesis must carry the confidence the Queen stated, got {}",
        thesis.confidence
    );
}

/// The "Code vetoes" card reads the code-level refusals. The evidence gate
/// is one: the code refused the trade, so it belongs on that card. A
/// Queen-level hold — no actions, her own rationale — is not a code veto
/// and must not appear there.
#[tokio::test]
async fn an_evidence_veto_is_a_code_veto() {
    let memory = Arc::new(Memory::in_memory().unwrap());
    let exec = Arc::new(RecordingExec {
        orders: Mutex::new(Vec::new()),
        price: Decimal::from(100),
    });
    let queen = QueenLoop::new(
        memory.clone(),
        exec.clone(),
        Box::new(FakeMaker(QueenDecision {
            actions: vec![open(50)],
            rationale: "open".into(),
        })),
        LoopConfig {
            agent_enabled: true,
            max_positions: 10,
            ..LoopConfig::default()
        },
    )
    .with_workers(Arc::new(NeutralVetoWorkers));

    queen.cycle(&StubVenue, Decimal::from(1_000)).await;

    let vetoes = memory.recent_journal_kinds(&["code_veto"], 6).unwrap();
    assert_eq!(
        vetoes.len(),
        1,
        "the evidence gate refused the trade, so it must be journalled as a code veto"
    );
    assert!(
        vetoes[0].text.contains("evidence veto"),
        "the refusal must keep its reason, got {}",
        vetoes[0].text
    );
    assert_eq!(vetoes[0].coin.as_deref(), Some("BTCUSDT"));
}

/// A Queen-level hold is her own judgement, not a code refusal. It must not
/// be counted as a code veto, or the card claims the code stopped something
/// the Queen stopped.
#[tokio::test]
async fn a_queen_level_hold_is_not_a_code_veto() {
    let memory = Arc::new(Memory::in_memory().unwrap());
    let exec = Arc::new(RecordingExec {
        orders: Mutex::new(Vec::new()),
        price: Decimal::from(100),
    });
    let queen = QueenLoop::new(
        memory.clone(),
        exec.clone(),
        Box::new(FakeMaker(QueenDecision::hold("no stated edge"))),
        LoopConfig {
            agent_enabled: true,
            max_positions: 10,
            ..LoopConfig::default()
        },
    );

    queen.cycle(&StubVenue, Decimal::from(1_000)).await;

    let vetoes = memory.recent_journal_kinds(&["code_veto"], 6).unwrap();
    assert!(
        vetoes.is_empty(),
        "a Queen-level hold is not a code veto, found {:?}",
        vetoes.iter().map(|v| &v.text).collect::<Vec<_>>()
    );
    // It is still on the board as a hold.
    let holds = memory.recent_journal_kinds(&["hold"], 6).unwrap();
    assert!(
        holds.iter().any(|h| h.text == "no stated edge"),
        "the hold must still be journalled"
    );
}

/// A physical validation refusal is a code veto too: the venue rules
/// refused the order. It must be on the same card as the evidence gate.
#[tokio::test]
async fn a_physical_refusal_is_a_code_veto() {
    let memory = Arc::new(Memory::in_memory().unwrap());
    let exec = Arc::new(RecordingExec {
        orders: Mutex::new(Vec::new()),
        price: Decimal::from(100),
    });
    let queen = QueenLoop::new(
        memory.clone(),
        exec.clone(),
        Box::new(FakeMaker(QueenDecision {
            actions: vec![open(50)],
            rationale: "open".into(),
        })),
        LoopConfig {
            agent_enabled: true,
            max_positions: 10,
            ..LoopConfig::default()
        },
    );

    // max_positions 0 refuses the open at the physical layer.
    let blocked = QueenLoop::new(
        memory.clone(),
        exec.clone(),
        Box::new(FakeMaker(QueenDecision {
            actions: vec![open(50)],
            rationale: "open".into(),
        })),
        LoopConfig {
            agent_enabled: true,
            max_positions: 0,
            ..LoopConfig::default()
        },
    );
    blocked.cycle(&StubVenue, Decimal::from(1_000)).await;

    let vetoes = memory.recent_journal_kinds(&["code_veto"], 6).unwrap();
    assert_eq!(
        vetoes.len(),
        1,
        "a physical refusal must be journalled as a code veto"
    );
    assert_eq!(vetoes[0].text, "position_cap");
    drop(queen);
}

/// A code veto still reaches the "Decision ledger", so the Queen can see
/// what the code refused alongside what she decided.
#[tokio::test]
async fn a_code_veto_is_in_the_decision_ledger() {
    let memory = Arc::new(Memory::in_memory().unwrap());
    let exec = Arc::new(RecordingExec {
        orders: Mutex::new(Vec::new()),
        price: Decimal::from(100),
    });
    let queen = QueenLoop::new(
        memory.clone(),
        exec.clone(),
        Box::new(FakeMaker(QueenDecision {
            actions: vec![open(50)],
            rationale: "open".into(),
        })),
        LoopConfig {
            agent_enabled: true,
            max_positions: 10,
            ..LoopConfig::default()
        },
    )
    .with_workers(Arc::new(NeutralVetoWorkers));

    queen.cycle(&StubVenue, Decimal::from(1_000)).await;

    let ledger = memory
        .recent_journal_kinds(&["thesis", "hold", "validation_reject", "code_veto"], 20)
        .unwrap();
    assert!(
        ledger.iter().any(|e| e.text.contains("evidence veto")),
        "the refusal must be on the decision ledger"
    );
}

/// A code veto must reach the live feed, not just the journal. The dashboard
/// subscribes to the `code_veto` SSE event to show a refusal the moment it
/// happens; if the event never fires, the activity stream stays silent while
/// the engine is refusing trades.
#[tokio::test]
async fn a_code_veto_is_published_to_the_live_feed() {
    let memory = Arc::new(Memory::in_memory().unwrap());
    let exec = Arc::new(RecordingExec {
        orders: Mutex::new(Vec::new()),
        price: Decimal::from(100),
    });
    let queen = QueenLoop::new(
        memory.clone(),
        exec.clone(),
        Box::new(FakeMaker(QueenDecision {
            actions: vec![open(50)],
            rationale: "open".into(),
        })),
        LoopConfig {
            agent_enabled: true,
            max_positions: 10,
            ..LoopConfig::default()
        },
    )
    .with_workers(Arc::new(NeutralVetoWorkers));

    let mut rx = queen.bus.subscribe();
    queen.cycle(&StubVenue, Decimal::from(1_000)).await;

    let mut found = false;
    // The feed carries other events too; look for the veto among them.
    while let Ok(event) = rx.try_recv() {
        if event.kind == "code_veto" {
            found = true;
            assert_eq!(event.payload["coin"], "BTCUSDT");
            assert!(
                event.payload["reason"]
                    .as_str()
                    .is_some_and(|r| r.contains("evidence veto")),
                "the event must carry the reason, got {}",
                event.payload["reason"]
            );
        }
    }
    assert!(found, "a code veto must be published to the live feed");
}

/// Workers that report nothing usable: the quorum refuses the trade.
struct NeutralVetoWorkers;

#[async_trait]
impl autobees::agent::workers::WorkerService for NeutralVetoWorkers {
    async fn spawn(
        &self,
        spec: autobees::agent::workers::WorkerSpec,
        _ctx: &autobees::agent::tools::ToolCtx<'_>,
    ) -> autobees::agent::workers::WorkerMemo {
        autobees::agent::workers::WorkerMemo {
            name: spec.name,
            findings: "neutral".into(),
            numbers: HashMap::from([("trend".to_string(), 0.0)]),
            confidence: 0.8,
            coin: spec.coin,
            ..Default::default()
        }
    }
}

/// A refusal must be triageable from the archive alone. `bad_intent` on its
/// own says nothing about which input was wrong; the mark and the stop do.
/// The live card read only `BTCUSDT bad_intent`, and finding out why took log
/// archaeology across three directories.
#[tokio::test]
async fn a_physical_refusal_records_the_prices_it_was_judged_against() {
    let dir = tempdir().unwrap();
    let archive = Arc::new(Archive::new(dir.path(), "paper", 365));
    let memory = Arc::new(Memory::in_memory().unwrap());
    let exec = Arc::new(RecordingExec {
        orders: Mutex::new(Vec::new()),
        price: Decimal::from(100),
    });
    let mut wrong_side = open(50);
    wrong_side.stop_px = Some(Decimal::from(101)); // long stop above the mark
    let queen = QueenLoop::new(
        memory.clone(),
        exec.clone(),
        Box::new(FakeMaker(QueenDecision {
            actions: vec![wrong_side],
            rationale: "open".into(),
        })),
        LoopConfig {
            agent_enabled: true,
            max_positions: 10,
            ..LoopConfig::default()
        },
    )
    .with_archive(archive);
    queen
        .marks
        .write()
        .await
        .insert("BTCUSDT".into(), Decimal::from(100));

    queen.cycle(&StubVenue, Decimal::from(1_000)).await;

    let path = dir
        .path()
        .join("rejections")
        .join(format!("{}.jsonl", utc_day()));
    let text = std::fs::read_to_string(&path).expect("the refusal is archived");
    let row: serde_json::Value = serde_json::from_str(text.lines().next().unwrap()).unwrap();
    assert_eq!(row["kind"], "physical");
    assert_eq!(row["reason"], "stop_wrong_side");
    assert_eq!(
        row["mark"], "100",
        "the mark the stop was judged against: {row}"
    );
    assert_eq!(row["stop_px"], "101", "the stop that was refused: {row}");
    assert_eq!(row["side"], "long");
    assert_eq!(
        row["total_notional"], "50",
        "a refusal names the book the stop had to protect: {row}"
    );
    assert_eq!(row["position_notional"], "0");
    assert!(
        row["ts"].is_string(),
        "a refusal without a timestamp cannot be found later: {row}"
    );
}

#[test]
fn snapshot_carries_engine_defects() {
    let snap = autobees::snapshot::Snapshot {
        engine_defects: vec![autobees::agent::memory::JournalEntry {
            id: 1,
            ts: 0,
            kind: "engine_defect".into(),
            coin: None,
            text: "- 3x venue book not reconciled → check venue reconciliation".into(),
            tags: "engine".into(),
            decision_id: None,
        }],
        ..Default::default()
    };
    let json = serde_json::to_value(&snap).unwrap();
    assert_eq!(json["engine_defects"][0]["kind"], "engine_defect");
}
