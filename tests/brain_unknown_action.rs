//! Verification: the live trace that returned "parse failure" now parses.
use std::collections::HashMap;

use async_trait::async_trait;
use autobees::agent::brain::{
    Budget, ChatMessage, ChatResponse, ChatToolBrain, ChatTransport, Session, ToolCall, Usage,
};
use autobees::agent::memory::Memory;
use autobees::agent::tools::{ToolCtx, ToolName};
use autobees::agent::types::Action;
use autobees::exchange::types::{Candle, ExchangeError, Funding, Instrument, MarketApi, Ticker};
use autobees::ledger::Ledger;
use rust_decimal::Decimal;

struct StubMarket;

#[async_trait]
impl MarketApi for StubMarket {
    async fn candles(&self, _s: &str, _i: &str, _l: usize) -> Result<Vec<Candle>, ExchangeError> {
        Ok(Vec::new())
    }
    async fn instruments(&self) -> Result<Vec<Instrument>, ExchangeError> {
        Ok(Vec::new())
    }
    async fn funding(&self, _s: &str) -> Result<Funding, ExchangeError> {
        Ok(Funding {
            rate: Decimal::ZERO,
        })
    }
    async fn open_interest(&self, _s: &str) -> Result<Decimal, ExchangeError> {
        Ok(Decimal::ZERO)
    }
    async fn ticker(&self, _s: &str) -> Result<Ticker, ExchangeError> {
        Ok(Ticker {
            last: Decimal::from(100),
            mark: None,
        })
    }
}

/// The exact final decision content from the live trace
/// `data/traces/20261020-133200-127690.json` (2026-10-20 20:32 UTC),
/// which contains a SECOND action with `"action":"journal"`.
const LIVE_CONTENT: &str = r#"{"actions":[{"action":"open","coin":"BCHUSDT","side":"long","size_usd":"100","leverage":3,"stop_px":"270.5","take_profit_px":"278","edge_class":"mean-reversion","thesis":"1h RSI 25.4 deeply oversold","invalidation":"1h close below 270","confidence":0.55,"evidence":["1h RSI14 25.42"]},{"action":"journal","coin":"BCHUSDT","text":"Opened modest BCH long"}],"rationale":"BCH offers the clearest mean-reversion edge"}"#;

struct Scripted(String);

#[async_trait]
impl ChatTransport for Scripted {
    async fn complete(
        &self,
        _model: &str,
        _messages: &[ChatMessage],
        _tools: &[serde_json::Value],
    ) -> Result<ChatResponse, String> {
        Ok(ChatResponse {
            content: Some(self.0.clone()),
            tool_calls: Vec::<ToolCall>::new(),
            usage: Usage::default(),
        })
    }
}

fn brain_ctx<'a>(
    memory: &'a Memory,
    market: &'a StubMarket,
    ledger: &'a Ledger,
    marks: &'a HashMap<String, Decimal>,
) -> ToolCtx<'a> {
    ToolCtx {
        trend_cal: None,
        memory,
        market: Some(market),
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
async fn the_live_trace_no_longer_parses_as_a_failure() {
    let memory = Memory::in_memory().unwrap();
    let ledger = Ledger::default();
    let marks = HashMap::new();
    let market = StubMarket;
    let ctx = brain_ctx(&memory, &market, &ledger, &marks);
    let brain = ChatToolBrain::new(Scripted(LIVE_CONTENT.into()), vec![ToolName::Market]);
    let mut session = Session {
        model: "m".into(),
        system: "s".into(),
        messages: vec![ChatMessage {
            role: "user".into(),
            content: Some("go".into()),
            ..Default::default()
        }],
    };
    let decision = brain.run(&mut session, Budget { steps: 1 }, &ctx).await;

    println!("\n  RATIONALE: {}", decision.rationale);
    println!("  ACTIONS:   {}", decision.actions.len());
    for a in &decision.actions {
        println!("    - action={:?} coin={:?}", a.action, a.coin);
    }
    println!();

    assert_ne!(
        decision.rationale, "parse failure",
        "the live trace must no longer be a parse failure"
    );
    assert_eq!(
        decision.actions.len(),
        1,
        "the valid open survives; the journal action is dropped"
    );
    assert_eq!(decision.actions[0].action, Action::Open);
    assert_eq!(decision.actions[0].coin.as_deref(), Some("BCHUSDT"));
}
