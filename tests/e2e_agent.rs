use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use autobees::agent::r#loop::{DecisionMaker, LoopConfig, QueenLoop};
use autobees::agent::memory::Memory;
use autobees::agent::tools::ToolCtx;
use autobees::agent::types::{Action, EdgeClass, FloorDecision, QueenDecision, QueenIntent, Side};
use autobees::agent::validate::VenueView;
use autobees::archive::{Archive, utc_day};
use autobees::exec::SimExecutor;
use rust_decimal::Decimal;
use tempfile::tempdir;

struct Scripted(QueenDecision);

#[async_trait]
impl DecisionMaker for Scripted {
    async fn decide(&self, _ctx: &ToolCtx<'_>) -> QueenDecision {
        self.0.clone()
    }
}

struct Venue;

impl VenueView for Venue {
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
        Decimal::from(100)
    }
    fn position_mark(&self, _symbol: &str) -> Decimal {
        Decimal::from(100)
    }
    fn position_side(&self, _symbol: &str) -> Option<Side> {
        Some(Side::Long)
    }
}

#[tokio::test]
async fn e2e_open_lands_on_sim() {
    let memory = Arc::new(Memory::in_memory().unwrap());
    let marks = HashMap::from([("BTCUSDT".to_string(), Decimal::from(100))]);
    let sim = Arc::new(SimExecutor::new(marks.clone()));

    let decision = QueenDecision {
        actions: vec![QueenIntent {
            action: Action::Open,
            coin: Some("BTCUSDT".into()),
            side: Some(Side::Long),
            size_usd: Some(Decimal::from(200)),
            leverage: Some(2.0),
            stop_px: Some(Decimal::from(95)),
            take_profit_px: None,
            edge_class: EdgeClass::Funding,
            thesis: "funding flip".into(),
            invalidation: "funding normalises".into(),
            confidence: 0.6,
            evidence: vec!["market".into()],
            floor_decision: FloorDecision::Admit,
            floor_reason: String::new(),
            stop_distance_pct: None,
            target_multiple: None,
        }],
        reviewed: Vec::new(),
        rationale: "go".into(),
    };

    let dir = tempdir().unwrap();
    let archive = Arc::new(Archive::new(dir.path(), "paper", 365));
    let queen = QueenLoop::new(
        memory.clone(),
        sim,
        Box::new(Scripted(decision)),
        LoopConfig {
            agent_enabled: true,
            max_positions: 10,
            ..LoopConfig::default()
        },
    )
    .with_archive(archive);
    queen.marks.write().await.extend(marks);
    queen.ledger.write().await.cash = Decimal::from(1_000);

    queen.cycle(&Venue, Decimal::from(1_000)).await;

    let ledger = queen.ledger.read().await;
    assert_eq!(ledger.positions.len(), 1);
    let saved = memory
        .load_ledger("paper")
        .unwrap()
        .expect("paper ledger saved");
    assert_eq!(saved.ledger.positions.len(), 1);
    assert_eq!(saved.ledger.cash, ledger.cash);
    assert_eq!(memory.decision_count().unwrap(), 1);
    let log = memory.recent_journal(10, None).unwrap();
    assert!(log.iter().any(|e| e.kind == "thesis"));

    let snapshot = queen.snapshot.read().await;
    assert_eq!(snapshot.positions.len(), 1);
    assert_eq!(snapshot.equity, Decimal::from(1_000));

    let date = utc_day();
    assert!(dir.path().join(format!("decisions/{date}.jsonl")).exists());
    assert!(dir.path().join(format!("equity/{date}.jsonl")).exists());
    let metrics = dir.path().join(format!("metrics/daily-{date}.json"));
    assert!(metrics.exists());
    let body = std::fs::read_to_string(metrics).unwrap();
    assert!(body.contains("\"positions\": 1"));
}
