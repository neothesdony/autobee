use autobees::agent::channels::{Channel, coin_channels, spec_for};

#[test]
fn every_channel_has_a_spec() {
    for channel in [
        Channel::PriceStructure,
        Channel::Positioning,
        Channel::Flow,
        Channel::SelfReview,
    ] {
        let spec = spec_for(channel, "BTCUSDT");
        assert_ne!(spec.name, "");
        assert_ne!(spec.question, "");
        assert_ne!(spec.tools.len(), 0);
    }
    for channel in coin_channels() {
        let spec = spec_for(channel, "BTCUSDT");
        assert!(
            spec.question.contains("BTCUSDT"),
            "{channel:?} names the coin"
        );
    }
}

#[test]
fn channel_tools_are_read_only() {
    for channel in [
        Channel::PriceStructure,
        Channel::Positioning,
        Channel::Flow,
        Channel::SelfReview,
    ] {
        for tool in spec_for(channel, "BTCUSDT").tools {
            assert!(!tool.is_write(), "{channel:?} pulls a write tool");
        }
    }
}

#[test]
fn price_structure_asks_for_trend() {
    let spec = spec_for(Channel::PriceStructure, "BTCUSDT");
    assert!(spec.question.contains("trend"));
}

/// The price-structure channel must report BOTH readings: `trend` (which
/// way the price is going) and `setup` (whether the coin is washed out or
/// extended). The Queen reads the second one for a reversion trade, and the
/// two are opposites for exactly that case: an oversold coin making lower
/// lows is a downtrend AND a bullish entry.
#[test]
fn the_price_structure_channel_asks_for_both_trend_and_setup() {
    let spec = spec_for(Channel::PriceStructure, "BATUSDT");

    assert!(
        spec.question.contains("trend"),
        "the channel must still ask for the direction reading: {}",
        spec.question
    );
    assert!(
        spec.question.contains("setup"),
        "the channel must ask for the setup reading: {}",
        spec.question
    );
    assert!(
        spec.question.contains("BATUSDT"),
        "the question must name the coin"
    );
}

#[test]
fn the_price_structure_channel_does_not_report_range_pos_1h() {
    let spec = spec_for(Channel::PriceStructure, "BTCUSDT");
    assert!(
        !spec.question.contains("range_pos_1h"),
        "the code owns range_pos_1h: {}",
        spec.question
    );
    assert!(
        spec.question.contains("range_position"),
        "the setup judgment still uses the range: {}",
        spec.question
    );
}

#[test]
fn coin_channels_excludes_self_review() {
    let channels = coin_channels();
    assert_eq!(channels.len(), 3);
    assert!(!channels.contains(&Channel::SelfReview));
}

use std::collections::HashMap;

use async_trait::async_trait;
use autobees::agent::channels::{collect, evidence_block};
use autobees::agent::memory::Memory;
use autobees::agent::tools::ToolCtx;
use autobees::agent::workers::{WorkerMemo, WorkerService, WorkerSpec};
use autobees::events::EventBus;
use autobees::ledger::Ledger;
use rust_decimal::Decimal;

struct FakeWorkers;

#[async_trait]
impl WorkerService for FakeWorkers {
    async fn spawn(&self, spec: WorkerSpec, _ctx: &ToolCtx<'_>) -> WorkerMemo {
        if spec.name == "flow" {
            return WorkerMemo {
                name: spec.name,
                missing: true,
                ..Default::default()
            };
        }
        WorkerMemo::ok(spec.name)
    }
}

fn ctx_for<'a>(
    memory: &'a Memory,
    ledger: &'a Ledger,
    marks: &'a HashMap<String, Decimal>,
) -> ToolCtx<'a> {
    ToolCtx {
        trend_cal: None,
        memory,
        market: None,
        executor: None,
        ledger,
        marks,
        worker: false,
        workers: None,
        news: None,
        archive: None,
        spawned: None,
        max_workers: 0,
        universe_max: 0,
        bus: None,
        judge: None,
        playbook_auto_approve: false,
        gate: autobees::agent::levels::GateParams::default(),
        now_ms: 0,
    }
}

#[tokio::test]
async fn missing_memo_still_collected() {
    let memory = Memory::in_memory().unwrap();
    let ledger = Ledger::default();
    let marks = HashMap::new();
    let ctx = ctx_for(&memory, &ledger, &marks);
    let specs = vec![
        spec_for(Channel::Flow, "BTCUSDT"),
        spec_for(Channel::PriceStructure, "BTCUSDT"),
    ];

    let memos = collect(&FakeWorkers, &specs, 4, &ctx).await;

    assert_eq!(memos.len(), 2);
    assert!(memos.iter().any(|m| m.missing));
}

#[tokio::test]
async fn collect_runs_every_spec_with_bounded_concurrency() {
    let memory = Memory::in_memory().unwrap();
    let ledger = Ledger::default();
    let marks = HashMap::new();
    let ctx = ctx_for(&memory, &ledger, &marks);
    let specs = vec![
        spec_for(Channel::PriceStructure, "BTCUSDT"),
        spec_for(Channel::Positioning, "BTCUSDT"),
        spec_for(Channel::Flow, "BTCUSDT"),
    ];

    let memos = collect(&FakeWorkers, &specs, 1, &ctx).await;

    // All specs run; `max_workers` bounds concurrency, not coverage.
    assert_eq!(memos.len(), 3);
}

#[tokio::test]
async fn collected_memos_are_persisted_and_broadcast() {
    let memory = Memory::in_memory().unwrap();
    let ledger = Ledger::default();
    let marks = HashMap::new();
    let bus = EventBus::new(32);
    let mut rx = bus.subscribe();
    let mut ctx = ctx_for(&memory, &ledger, &marks);
    ctx.bus = Some(&bus);
    let specs = vec![
        spec_for(Channel::PriceStructure, "BTCUSDT"),
        spec_for(Channel::Flow, "BTCUSDT"),
    ];

    let memos = collect(&FakeWorkers, &specs, 4, &ctx).await;
    assert_eq!(memos.len(), 2);

    // The dashboard's staff count and history read these rows.
    assert_eq!(memory.worker_count().unwrap(), 2);
    let rows = memory.recent_workers(2).unwrap();
    assert_eq!(rows.len(), 2);
    assert!(rows.iter().any(|w| w.name == "price-structure"));
    assert!(
        rows.iter()
            .any(|w| w.name == "flow" && w.outcome == "missing")
    );

    // The live staff card subscribes to these events.
    let mut spawned = 0;
    let mut recorded = 0;
    while let Ok(event) = rx.try_recv() {
        match event.kind.as_str() {
            "worker_spawned" => spawned += 1,
            "worker_memo" => recorded += 1,
            _ => {}
        }
    }
    assert_eq!(spawned, 2);
    assert_eq!(recorded, 2);
}

#[tokio::test]
async fn collect_covers_more_than_four_specs() {
    let memory = Memory::in_memory().unwrap();
    let ledger = Ledger::default();
    let marks = HashMap::new();
    let ctx = ctx_for(&memory, &ledger, &marks);
    let specs: Vec<_> = (0..6)
        .map(|n| spec_for(Channel::PriceStructure, &format!("COIN{n}")))
        .collect();

    let memos = collect(&FakeWorkers, &specs, 10, &ctx).await;

    assert_eq!(memos.len(), 6);
}

fn memo(name: &str, coin: &str, numbers: &[(&str, f64)]) -> WorkerMemo {
    let mut numbers = numbers
        .iter()
        .map(|(key, value)| ((*key).to_string(), *value))
        .collect::<HashMap<_, _>>();
    // A flow memo carries a mention count that clears the vote floor; a test
    // about the floor sets its own.
    if name == "flow" {
        numbers.entry("mentions".into()).or_insert(3.0);
    }
    WorkerMemo {
        name: name.into(),
        coin: coin.into(),
        findings: String::new(),
        numbers,
        confidence: 1.0,
        ..Default::default()
    }
}

#[test]
fn self_review_reads_calibration_not_the_journal() {
    let spec = spec_for(Channel::SelfReview, "");
    assert!(spec.question.contains("calibration"), "{}", spec.question);
    assert!(
        spec.question.contains("Do not restate"),
        "{}",
        spec.question
    );
    assert!(
        !spec.question.contains("perception"),
        "the self-review must not summarize perception: {}",
        spec.question
    );
    assert!(
        spec.tools.iter().any(|tool| tool.as_str() == "calibration"),
        "{:?}",
        spec.tools
    );
    assert!(
        !spec.tools.iter().any(|tool| tool.as_str() == "history"),
        "the self-review must not read the journal: {:?}",
        spec.tools
    );
}

#[test]
fn evidence_block_shows_the_eth_two_channel_long() {
    let memos = vec![
        memo(
            "price-structure",
            "ETHUSDT",
            &[("trend", 1.0), ("setup", 1.0)],
        ),
        memo(
            "positioning",
            "ETHUSDT",
            &[("funding_sign", 1.0), ("oi_delta_sign", 0.0)],
        ),
        memo("flow", "ETHUSDT", &[("news_sentiment", 1.0)]),
        memo("self-review", "", &[("calibration_ok", 0.0)]),
    ];

    let block = evidence_block(&memos);
    assert!(block.contains("EVIDENCE (code arithmetic; an opposing channel is not a veto):"));
    assert!(block.contains(
        "- ETHUSDT: long=[flow, price-structure] short=[] | long=Allow short=OpposesSide"
    ));
    assert_eq!(block.matches("ETHUSDT").count(), 1);
    assert!(!block.contains("self-review"));
}

#[test]
fn evidence_block_renders_a_one_channel_coin_on_both_sides() {
    let block = evidence_block(&[memo("flow", "ETHUSDT", &[("news_sentiment", 1.0)])]);
    assert!(
        block.contains("long=[flow] short=[] | long=TooWeak short=OpposesSide"),
        "{block}"
    );
}

#[test]
fn evidence_block_is_empty_without_a_coin() {
    assert_eq!(evidence_block(&[]), "");
    assert_eq!(evidence_block(&[memo("self-review", "", &[])]), "");
}
