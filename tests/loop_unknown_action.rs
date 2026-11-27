//! Verify the loop-layer partition: a maker that is not the brain can
//! return a decision with an unknown action, and it must not kill the
//! good action beside it.
use std::sync::Arc;

use async_trait::async_trait;
use autobees::agent::r#loop::{DecisionMaker, LoopConfig, QueenLoop};
use autobees::agent::memory::Memory;
use autobees::agent::tools::ToolCtx;
use autobees::agent::types::{Action, FloorDecision, QueenDecision, QueenIntent, Side};
use autobees::agent::validate::VenueView;
use autobees::exchange::types::{ExchangeError, Executor, Fill, OrderReq};
use rust_decimal::Decimal;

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

struct StubVenue;

impl VenueView for StubVenue {
    fn symbol_exists(&self, _s: &str) -> bool {
        true
    }
    fn min_notional(&self, _s: &str) -> Decimal {
        Decimal::ONE
    }
    fn bracket_max_leverage(&self, _s: &str, _n: Decimal) -> f64 {
        20.0
    }
    fn lot_size(&self, _s: &str) -> Decimal {
        Decimal::new(1, 3)
    }
    fn tick_size(&self, _s: &str) -> Decimal {
        Decimal::new(1, 2)
    }
    fn position_qty(&self, _s: &str) -> Decimal {
        Decimal::ZERO
    }
    fn position_mark(&self, _s: &str) -> Decimal {
        Decimal::ZERO
    }
    fn position_side(&self, _s: &str) -> Option<Side> {
        None
    }
}

struct MixedMaker;

#[async_trait]
impl DecisionMaker for MixedMaker {
    async fn decide(&self, _ctx: &ToolCtx<'_>) -> QueenDecision {
        QueenDecision {
            actions: vec![
                QueenIntent {
                    action: Action::Open,
                    coin: Some("BTCUSDT".into()),
                    side: Some(Side::Long),
                    size_usd: Some(Decimal::from(100)),
                    leverage: Some(1.0),
                    stop_px: Some(Decimal::from(99)),
                    take_profit_px: None,
                    edge_class: autobees::agent::types::EdgeClass::Trend,
                    thesis: "t".into(),
                    invalidation: String::new(),
                    confidence: 0.6,
                    evidence: Vec::new(),
                    floor_decision: FloorDecision::Admit,
                    floor_reason: String::new(),
                    stop_distance_pct: None,
                    target_multiple: None,
                },
                QueenIntent {
                    action: Action::Unknown,
                    coin: Some("BTCUSDT".into()),
                    side: Some(Side::Long),
                    size_usd: Some(Decimal::from(100)),
                    leverage: Some(1.0),
                    stop_px: None,
                    take_profit_px: None,
                    edge_class: autobees::agent::types::EdgeClass::Trend,
                    thesis: "t".into(),
                    invalidation: String::new(),
                    confidence: 0.6,
                    evidence: Vec::new(),
                    floor_decision: FloorDecision::Admit,
                    floor_reason: String::new(),
                    stop_distance_pct: None,
                    target_multiple: None,
                },
            ],
            reviewed: vec![autobees::agent::types::ReviewedCoin::Name("BTCUSDT".into())],
            rationale: "mixed".into(),
        }
    }
}

#[tokio::test]
async fn a_maker_returning_an_unknown_action_still_trades() {
    let memory = Arc::new(Memory::in_memory().unwrap());
    let queen = QueenLoop::new(
        memory.clone(),
        Arc::new(NoopExec),
        Box::new(MixedMaker),
        LoopConfig {
            agent_enabled: true,
            max_positions: 10,
            ..LoopConfig::default()
        },
    );

    // A size needs a price: the fixture models a feed that reached BTCUSDT.
    queen
        .marks
        .write()
        .await
        .insert("BTCUSDT".into(), Decimal::from(100));

    let decision = queen.cycle(&StubVenue, Decimal::from(1_000)).await;

    println!("\n  rationale: {}", decision.rationale);
    println!("  actions:   {}", decision.actions.len());
    println!();

    let theses = memory.open_theses().unwrap();
    assert_eq!(
        theses.len(),
        1,
        "the good open must be recorded; the unknown action is dropped"
    );
    assert_eq!(theses[0].coin, "BTCUSDT");
}
