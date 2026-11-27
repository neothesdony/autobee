use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use autobees::agent::r#loop::{DecisionMaker, LoopConfig, QueenLoop};
use autobees::agent::memory::Memory;
use autobees::agent::tools::ToolCtx;
use autobees::agent::types::{Action, EdgeClass, FloorDecision, QueenDecision, QueenIntent, Side};
use autobees::agent::validate::VenueView;
use autobees::exec::SimExecutor;
use rust_decimal::Decimal;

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

async fn run_once() -> (Vec<(i64, String, String)>, Vec<String>, String) {
    let memory = Arc::new(Memory::in_memory().unwrap());
    let marks = HashMap::from([("BTCUSDT".to_string(), Decimal::from(100))]);
    let sim = Arc::new(SimExecutor::new(marks.clone()));

    let decision = QueenDecision {
        reviewed: Vec::new(),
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
            evidence: Vec::new(),
            floor_decision: FloorDecision::Admit,
            floor_reason: String::new(),
            stop_distance_pct: None,
            target_multiple: None,
        }],
        rationale: "go".into(),
    };

    let queen = QueenLoop::new(
        memory.clone(),
        sim,
        Box::new(Scripted(decision)),
        LoopConfig {
            agent_enabled: true,
            max_positions: 10,
            ..LoopConfig::default()
        },
    );
    queen.marks.write().await.extend(marks);
    queen.ledger.write().await.cash = Decimal::from(1_000);

    queen.cycle(&Venue, Decimal::from(1_000)).await;

    let mut symbols: Vec<String> = queen
        .ledger
        .read()
        .await
        .positions
        .keys()
        .cloned()
        .collect();
    symbols.sort();
    (
        memory.decision_rows().unwrap(),
        symbols,
        queen.snapshot.read().await.equity.to_string(),
    )
}

#[tokio::test]
async fn loop_replay_reproduces_decisions_and_book() {
    let first = run_once().await;
    let second = run_once().await;
    assert_eq!(first, second);
    assert_eq!(first.1, vec!["BTCUSDT".to_string()]);
    assert_eq!(first.2, "1000");
}
