//! A live check that the configured deep provider can drive the Queen's own
//! tool loop: the OpenAI-compatible transport, the real tool definitions, and
//! a parseable final decision. Ignored by default; it costs minutes on a local
//! model and needs the endpoint reachable.
//!
//! ```sh
//! set -a; . ./.env; set +a
//! cargo test --test deep_provider_live -- --ignored --nocapture
//! ```
//!
//! It reads the same variables the engine does: `AGENT_DEEP_API_BASE`,
//! `AGENT_DEEP_MODEL`, `AGENT_DEEP_API_KEY`, `AGENT_DEEP_TIMEOUT_MS`,
//! `AGENT_DEEP_TEMPERATURE` and `REASONING_EFFORT`.

use std::collections::HashMap;

use async_trait::async_trait;
use autobees::agent::brain::{
    Budget, ChatMessage, ChatToolBrain, HttpChat, Session, TRANSPORT_PREFIX, WAKE,
};
use autobees::agent::memory::Memory;
use autobees::agent::tools::{ToolCtx, ToolName};
use autobees::config::ReasoningEffort;
use autobees::exchange::types::{Candle, ExchangeError, Funding, Instrument, MarketApi, Ticker};
use autobees::ledger::Ledger;
use rust_decimal::Decimal;

struct StubMarket;

#[async_trait]
impl MarketApi for StubMarket {
    async fn candles(
        &self,
        _symbol: &str,
        _interval: &str,
        limit: usize,
    ) -> Result<Vec<Candle>, ExchangeError> {
        Ok((0..limit)
            .map(|i| Candle {
                open_time: i64::try_from(i).unwrap_or(i64::MAX),
                open: Decimal::ONE,
                high: Decimal::ONE,
                low: Decimal::ONE,
                close: Decimal::ONE,
                volume: Decimal::ONE,
                quote_volume: Decimal::ONE,
                taker_buy_quote_volume: Decimal::ZERO,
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
            mark: None,
        })
    }
}

fn env_or(key: &str, default: &str) -> String {
    std::env::var(key)
        .ok()
        .filter(|v| !v.trim().is_empty())
        .unwrap_or_else(|| default.to_string())
}

fn effort() -> ReasoningEffort {
    match env_or("REASONING_EFFORT", "").to_ascii_lowercase().as_str() {
        "none" => ReasoningEffort::None,
        "low" => ReasoningEffort::Low,
        "medium" => ReasoningEffort::Medium,
        "high" => ReasoningEffort::High,
        _ => ReasoningEffort::Provider,
    }
}

/// The tool set `runtime::init` gives the Queen, minus the order tool (which
/// the engine deliberately withholds from the model).
fn queen_tools() -> Vec<ToolName> {
    vec![
        ToolName::Market,
        ToolName::Indicators,
        ToolName::Funding,
        ToolName::OpenInterest,
        ToolName::News,
        ToolName::Universe,
        ToolName::Positions,
        ToolName::Equity,
        ToolName::History,
        ToolName::Calibration,
        ToolName::JournalWrite,
        ToolName::LessonWrite,
        ToolName::PlaybookWrite,
    ]
}

#[tokio::test]
#[ignore = "calls the live deep provider; needs the endpoint reachable"]
async fn the_live_model_drives_the_queen_tool_loop() {
    let base = env_or("AGENT_DEEP_API_BASE", "http://127.0.0.1:1234/v1");
    let model = env_or("AGENT_DEEP_MODEL", "qwen/qwen3-8b");
    let key = std::env::var("AGENT_DEEP_API_KEY")
        .ok()
        .filter(|v| !v.trim().is_empty());
    let timeout_ms: u64 = env_or("AGENT_DEEP_TIMEOUT_MS", "60000")
        .parse()
        .expect("AGENT_DEEP_TIMEOUT_MS is a number");
    let temperature: f64 = env_or("AGENT_DEEP_TEMPERATURE", "0.2")
        .parse()
        .expect("AGENT_DEEP_TEMPERATURE is a number");
    let effort = effort();

    eprintln!(
        "deep provider: base={base} model={model} timeout={timeout_ms}ms temperature={temperature} effort={effort:?}"
    );

    // The same client construction `runtime::init` uses.
    let transport = HttpChat::new(base.clone(), key, timeout_ms)
        .with_reasoning_effort(effort)
        .with_temperature(temperature)
        .with_retries(0);
    let brain = ChatToolBrain::new(transport, queen_tools());

    let memory = Memory::in_memory().expect("memory");
    let ledger = Ledger::default();
    let marks = HashMap::new();
    let market = StubMarket;
    let ctx = ToolCtx {
        trend_cal: None,
        memory: &memory,
        market: Some(&market),
        executor: None,
        ledger: &ledger,
        marks: &marks,
        news: None,
        archive: None,
        universe_max: 50,
        bus: None,
        judge: None,
        playbook_auto_approve: false,
        gate: autobees::agent::levels::GateParams::default(),
        now_ms: 0,
    };

    let mut session = Session {
        model: model.clone(),
        system: "You are the Queen of an autonomous USDT-perpetual futures desk. \
Inspect the book and market with your tools before deciding. When the evidence is in, \
return ONLY one JSON object with this shape: {\"actions\": [], \"rationale\": \"...\"}. \
An empty actions array is a hold, which is the correct answer when there is no edge."
            .into(),
        // The engine seeds every turn with the wake user message
        // (`runtime::run_with_system`); a provider whose template requires a
        // user turn fails without it once tool results arrive.
        messages: vec![ChatMessage {
            role: "user".into(),
            content: Some(WAKE.into()),
            ..Default::default()
        }],
    };

    let started = std::time::Instant::now();
    let decision = brain.run(&mut session, Budget { steps: 2 }, &ctx).await;
    let elapsed = started.elapsed();

    let tool_calls: Vec<String> = session
        .messages
        .iter()
        .flat_map(|m| m.tool_calls.iter().map(|c| c.name.clone()))
        .collect();
    let secs = elapsed.as_secs_f64();
    let actions = decision.actions.len();
    let rationale: String = decision.rationale.chars().take(300).collect();
    eprintln!(
        "elapsed {secs:.1}s tool_calls={tool_calls:?} actions={actions} rationale={rationale:?}"
    );

    assert!(
        !decision.rationale.starts_with(TRANSPORT_PREFIX),
        "the engine's transport could not reach the model: {}",
        decision.rationale
    );
    assert_ne!(
        decision.rationale, "parse failure",
        "the model answered but not with a decision the engine can parse"
    );
    assert_ne!(
        decision.rationale, "step limit",
        "the model never concluded inside the step budget"
    );
    assert!(
        !tool_calls.is_empty() || decision.actions.is_empty(),
        "a non-empty decision must be backed by at least one tool read"
    );
}
