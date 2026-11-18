use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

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
use serde_json::json;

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

struct FakeTransport {
    responses: Mutex<VecDeque<ChatResponse>>,
    calls: Arc<AtomicUsize>,
}

#[async_trait]
impl ChatTransport for FakeTransport {
    async fn complete(
        &self,
        _model: &str,
        _messages: &[ChatMessage],
        _tools: &[serde_json::Value],
    ) -> Result<ChatResponse, String> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(self
            .responses
            .lock()
            .unwrap()
            .pop_front()
            .expect("scripted response"))
    }
}

fn market_call() -> ToolCall {
    ToolCall {
        id: "call-1".into(),
        name: "market".into(),
        arguments: json!({"coin": "BTCUSDT", "tf": "15m", "n": 10}),
    }
}

fn final_json() -> String {
    json!({
        "actions": [{
            "action": "open",
            "coin": "BTCUSDT",
            "side": "long",
            "size_usd": "100",
            "leverage": 5,
            "stop_px": "90",
            "take_profit_px": null,
            "edge_class": "funding",
            "thesis": "funding flip",
            "invalidation": "funding normalises",
            "confidence": 0.6,
            "evidence": ["market"]
        }],
        "rationale": "funding edge"
    })
    .to_string()
}

fn reply_with_usage(content: String, input_tokens: u64, output_tokens: u64) -> ChatResponse {
    ChatResponse {
        content: Some(content),
        tool_calls: Vec::new(),
        usage: Usage {
            input_tokens,
            output_tokens,
        },
    }
}

#[tokio::test]
async fn tool_loop_runs_and_concludes() {
    let memory = Memory::in_memory().unwrap();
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
    };
    let transport = FakeTransport {
        responses: Mutex::new(VecDeque::from(vec![
            ChatResponse {
                content: None,
                tool_calls: vec![market_call()],
                usage: Usage::default(),
            },
            ChatResponse {
                content: Some(final_json()),
                tool_calls: Vec::new(),
                usage: Usage::default(),
            },
        ])),
        calls: Arc::new(AtomicUsize::new(0)),
    };
    let brain = ChatToolBrain::new(transport, Vec::new());
    let mut session = Session {
        model: "deepseek".into(),
        system: "you are the queen".into(),
        messages: Vec::new(),
    };

    let decision = brain.run(&mut session, Budget { steps: 5 }, &ctx).await;

    assert_eq!(decision.actions.len(), 1);
    assert_eq!(decision.actions[0].coin.as_deref(), Some("BTCUSDT"));
    // the tool result was fed back
    assert!(session.messages.iter().any(|m| m.role == "tool"));
}

#[tokio::test]
async fn step_limit_yields_hold() {
    let memory = Memory::in_memory().unwrap();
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
    };
    let calls = Arc::new(AtomicUsize::new(0));
    let transport = FakeTransport {
        responses: Mutex::new(VecDeque::from(vec![
            ChatResponse {
                content: None,
                tool_calls: vec![market_call()],
                usage: Usage::default(),
            },
            ChatResponse {
                content: None,
                tool_calls: vec![market_call()],
                usage: Usage::default(),
            },
            ChatResponse {
                content: None,
                tool_calls: vec![market_call()],
                usage: Usage::default(),
            },
        ])),
        calls: calls.clone(),
    };
    let brain = ChatToolBrain::new(transport, Vec::new());
    let mut session = Session::default();

    let decision = brain.run(&mut session, Budget { steps: 2 }, &ctx).await;

    assert!(decision.actions.is_empty());
    assert_eq!(decision.rationale, "step limit");
    assert_eq!(calls.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn malformed_json_yields_hold() {
    let memory = Memory::in_memory().unwrap();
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
    };
    let transport = FakeTransport {
        responses: Mutex::new(VecDeque::from(vec![
            ChatResponse {
                content: Some("not json at all".into()),
                tool_calls: Vec::new(),
                usage: Usage::default(),
            },
            ChatResponse {
                content: Some("still not json".into()),
                tool_calls: Vec::new(),
                usage: Usage::default(),
            },
        ])),
        calls: Arc::new(AtomicUsize::new(0)),
    };
    let calls = transport.calls.clone();
    let brain = ChatToolBrain::new(transport, Vec::new());
    let mut session = Session::default();

    let decision = brain.run(&mut session, Budget { steps: 3 }, &ctx).await;

    assert!(decision.actions.is_empty());
    assert_eq!(decision.rationale, "parse failure");
    // One normal turn plus one repair turn.
    assert_eq!(calls.load(Ordering::SeqCst), 2);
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
async fn repairs_missing_action_close() {
    let memory = Memory::in_memory().unwrap();
    let ledger = Ledger::default();
    let marks = HashMap::new();
    let market = StubMarket;
    let ctx = brain_ctx(&memory, &market, &ledger, &marks);
    let responses = Mutex::new(VecDeque::from(vec![ChatResponse {
        content: Some(
            r#"{"actions":[{"action":"hold","coin":"BTCUSDT","stop_px":"90","evidence":["x"]],"rationale":"hold"}"#
                .into(),
        ),
        tool_calls: Vec::new(),
        usage: Usage::default(),
    }]));
    let transport = FakeTransport {
        responses,
        calls: Arc::new(AtomicUsize::new(0)),
    };
    let brain = ChatToolBrain::new(transport, Vec::new());
    let mut session = Session::default();

    let decision = brain.run(&mut session, Budget { steps: 3 }, &ctx).await;

    assert_eq!(decision.rationale, "hold");
    assert_eq!(decision.actions.len(), 1);
    assert_eq!(decision.actions[0].action, Action::Hold);
    assert_eq!(decision.actions[0].stop_px, Some(Decimal::from(90)));
}

#[tokio::test]
async fn repairs_extra_actions_bracket() {
    let memory = Memory::in_memory().unwrap();
    let ledger = Ledger::default();
    let marks = HashMap::new();
    let market = StubMarket;
    let ctx = brain_ctx(&memory, &market, &ledger, &marks);
    let responses = Mutex::new(VecDeque::from(vec![ChatResponse {
        content: Some(
            r#"{"actions":[{"action":"hold","coin":"BTCUSDT","take_profit_px":"110","evidence":["x"]]}],"rationale":"hold"}"#
                .into(),
        ),
        tool_calls: Vec::new(),
        usage: Usage::default(),
    }]));
    let transport = FakeTransport {
        responses,
        calls: Arc::new(AtomicUsize::new(0)),
    };
    let brain = ChatToolBrain::new(transport, Vec::new());
    let mut session = Session::default();

    let decision = brain.run(&mut session, Budget { steps: 3 }, &ctx).await;

    assert_eq!(decision.rationale, "hold");
    assert_eq!(decision.actions.len(), 1);
    assert_eq!(decision.actions[0].take_profit_px, Some(Decimal::from(110)));
}

#[tokio::test]
async fn repairs_missing_actions_array_close() {
    let memory = Memory::in_memory().unwrap();
    let ledger = Ledger::default();
    let marks = HashMap::new();
    let market = StubMarket;
    let ctx = brain_ctx(&memory, &market, &ledger, &marks);
    let responses = Mutex::new(VecDeque::from(vec![ChatResponse {
        content: Some(
            r#"{"actions":[{"action":"hold","coin":"BTCUSDT","stop_px":"90","evidence":["x"]},"rationale":"hold"}"#
                .into(),
        ),
        tool_calls: Vec::new(),
        usage: Usage::default(),
    }]));
    let transport = FakeTransport {
        responses,
        calls: Arc::new(AtomicUsize::new(0)),
    };
    let brain = ChatToolBrain::new(transport, Vec::new());
    let mut session = Session::default();

    let decision = brain.run(&mut session, Budget { steps: 3 }, &ctx).await;

    assert_eq!(decision.rationale, "hold");
    assert_eq!(decision.actions.len(), 1);
    assert_eq!(decision.actions[0].action, Action::Hold);
    assert_eq!(decision.actions[0].stop_px, Some(Decimal::from(90)));
}

#[tokio::test]
async fn repairs_stray_quote_before_rationale() {
    let memory = Memory::in_memory().unwrap();
    let ledger = Ledger::default();
    let marks = HashMap::new();
    let market = StubMarket;
    let ctx = brain_ctx(&memory, &market, &ledger, &marks);
    let responses = Mutex::new(VecDeque::from(vec![ChatResponse {
        content: Some(
            r#"{"actions":[{"action":"hold","coin":"BTCUSDT","stop_px":"82400","take_profit_px":"83200","edge_class":"trend","thesis":"t","invalidation":"i","confidence":0.6,"evidence":["x"]}]","rationale":"hold"}"#
                .into(),
        ),
        tool_calls: Vec::new(),
        usage: Usage::default(),
    }]));
    let transport = FakeTransport {
        responses,
        calls: Arc::new(AtomicUsize::new(0)),
    };
    let brain = ChatToolBrain::new(transport, Vec::new());
    let mut session = Session::default();

    let decision = brain.run(&mut session, Budget { steps: 3 }, &ctx).await;

    assert_eq!(decision.rationale, "hold");
    assert_eq!(decision.actions.len(), 1);
    assert_eq!(decision.actions[0].stop_px, Some(Decimal::from(82400)));
}

#[tokio::test]
async fn keeps_rationale_after_early_root_close() {
    let memory = Memory::in_memory().unwrap();
    let ledger = Ledger::default();
    let marks = HashMap::new();
    let market = StubMarket;
    let ctx = brain_ctx(&memory, &market, &ledger, &marks);
    let responses = Mutex::new(VecDeque::from(vec![ChatResponse {
        content: Some(
            r#"{"actions":[{"action":"hold","coin":"BTCUSDT","stop_px":"82650","take_profit_px":"83200","edge_class":"trend","thesis":"t","invalidation":"i","confidence":0.55,"evidence":["x"]},{"rationale":"tightened protection only"}"#
                .into(),
        ),
        tool_calls: Vec::new(),
        usage: Usage::default(),
    }]));
    let transport = FakeTransport {
        responses,
        calls: Arc::new(AtomicUsize::new(0)),
    };
    let brain = ChatToolBrain::new(transport, Vec::new());
    let mut session = Session::default();

    let decision = brain.run(&mut session, Budget { steps: 3 }, &ctx).await;

    assert_eq!(decision.rationale, "tightened protection only");
    assert_eq!(decision.actions.len(), 1);
    assert_eq!(decision.actions[0].stop_px, Some(Decimal::from(82650)));
}

#[tokio::test]
async fn retries_once_after_invalid_json() {
    let memory = Memory::in_memory().unwrap();
    let ledger = Ledger::default();
    let marks = HashMap::new();
    let market = StubMarket;
    let ctx = brain_ctx(&memory, &market, &ledger, &marks);
    let responses = Mutex::new(VecDeque::from(vec![
        ChatResponse {
            content: Some("I will inspect the market.".into()),
            tool_calls: Vec::new(),
            usage: Usage::default(),
        },
        ChatResponse {
            content: Some(final_json()),
            tool_calls: Vec::new(),
            usage: Usage::default(),
        },
    ]));
    let transport = FakeTransport {
        responses,
        calls: Arc::new(AtomicUsize::new(0)),
    };
    let calls = transport.calls.clone();
    let brain = ChatToolBrain::new(transport, Vec::new());
    let mut session = Session::default();

    let decision = brain.run(&mut session, Budget { steps: 3 }, &ctx).await;

    assert_eq!(decision.actions.len(), 1);
    assert_eq!(decision.actions[0].coin.as_deref(), Some("BTCUSDT"));
    assert_eq!(calls.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn a_blank_hold_is_retried_instead_of_recorded() {
    let memory = Memory::in_memory().unwrap();
    let ledger = Ledger::default();
    let marks = HashMap::new();
    let market = StubMarket;
    let ctx = brain_ctx(&memory, &market, &ledger, &marks);
    // The observed shape: a tool call written as prose, then the stub the
    // parser lifts out of it. No action and no reason is not an answer.
    let responses = Mutex::new(VecDeque::from(vec![
        ChatResponse {
            content: Some(
                r#"{"action":"market","coin":"BTCUSDT","n":20,"tf":"15m"}{"actions":[],"rationale":""}"#
                    .into(),
            ),
            tool_calls: Vec::new(),
            usage: Usage::default(),
        },
        ChatResponse {
            content: Some(final_json()),
            tool_calls: Vec::new(),
            usage: Usage::default(),
        },
    ]));
    let transport = FakeTransport {
        responses,
        calls: Arc::new(AtomicUsize::new(0)),
    };
    let calls = transport.calls.clone();
    let brain = ChatToolBrain::new(transport, Vec::new());
    let mut session = Session::default();

    let decision = brain.run(&mut session, Budget { steps: 3 }, &ctx).await;

    assert_eq!(calls.load(Ordering::SeqCst), 2, "the blank hold is retried");
    assert_eq!(decision.actions.len(), 1, "the retry's actions are kept");
    assert_ne!(decision.rationale.trim(), "", "the reason is present");
}

type SeenRequests = Arc<Mutex<Vec<(Vec<ChatMessage>, Vec<serde_json::Value>)>>>;

struct CapturingTransport {
    seen: SeenRequests,
}

#[async_trait]
impl ChatTransport for CapturingTransport {
    async fn complete(
        &self,
        _model: &str,
        messages: &[ChatMessage],
        tools: &[serde_json::Value],
    ) -> Result<ChatResponse, String> {
        self.seen
            .lock()
            .unwrap()
            .push((messages.to_vec(), tools.to_vec()));
        Ok(ChatResponse {
            content: Some(final_json()),
            tool_calls: Vec::new(),
            usage: Usage::default(),
        })
    }
}

#[tokio::test]
async fn request_has_system_wake_and_tool_schema() {
    let memory = Memory::in_memory().unwrap();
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
        worker: false,
        workers: None,
        news: None,
        archive: None,
        spawned: Some(&AtomicUsize::new(0)),
        max_workers: 0,
        universe_max: 0,
        bus: None,
        judge: None,
        playbook_auto_approve: false,
        gate: autobees::agent::levels::GateParams::default(),
        now_ms: 0,
    };
    let seen = Arc::new(Mutex::new(Vec::new()));
    let brain = ChatToolBrain::new(
        CapturingTransport { seen: seen.clone() },
        vec![ToolName::Market],
    );
    let mut session = Session {
        model: "model".into(),
        system: "SYSTEM PROMPT".into(),
        messages: Vec::new(),
    };

    brain.run(&mut session, Budget { steps: 2 }, &ctx).await;

    let seen = seen.lock().unwrap();
    let (messages, tools) = &seen[0];
    assert_eq!(messages[0].role, "system");
    assert_eq!(messages[0].content.as_deref(), Some("SYSTEM PROMPT"));
    assert_eq!(messages[1].role, "user");
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0]["function"]["name"], "market");
    assert_eq!(tools[0]["function"]["parameters"]["required"][0], "coin");
}

#[tokio::test]
async fn parses_json_after_model_narration() {
    let memory = Memory::in_memory().unwrap();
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
        worker: false,
        workers: None,
        news: None,
        archive: None,
        spawned: Some(&AtomicUsize::new(0)),
        max_workers: 0,
        universe_max: 0,
        bus: None,
        judge: None,
        playbook_auto_approve: false,
        gate: autobees::agent::levels::GateParams::default(),
        now_ms: 0,
    };
    let transport = FakeTransport {
        responses: Mutex::new(VecDeque::from(vec![ChatResponse {
            content: Some(
                "I checked the tape.\n\n```json\n{\"actions\":[],\"rationale\":\"no edge\"}\n```"
                    .into(),
            ),
            tool_calls: Vec::new(),
            usage: Usage::default(),
        }])),
        calls: Arc::new(AtomicUsize::new(0)),
    };
    let brain = ChatToolBrain::new(transport, Vec::new());
    let mut session = Session {
        model: "model".into(),
        system: "SYSTEM".into(),
        messages: vec![ChatMessage {
            role: "user".into(),
            content: Some("wake".into()),
            ..Default::default()
        }],
    };
    let decision = brain.run(&mut session, Budget { steps: 1 }, &ctx).await;
    assert!(decision.actions.is_empty());
    assert_eq!(decision.rationale, "no edge");
}

struct StepTransport {
    seen: SeenRequests,
    responses: Mutex<VecDeque<ChatResponse>>,
}

#[async_trait]
impl ChatTransport for StepTransport {
    async fn complete(
        &self,
        _model: &str,
        messages: &[ChatMessage],
        tools: &[serde_json::Value],
    ) -> Result<ChatResponse, String> {
        self.seen
            .lock()
            .unwrap()
            .push((messages.to_vec(), tools.to_vec()));
        Ok(self
            .responses
            .lock()
            .unwrap()
            .pop_front()
            .expect("scripted response"))
    }
}

#[tokio::test]
async fn final_step_removes_tools_and_asks_for_json() {
    let memory = Memory::in_memory().unwrap();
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
        worker: false,
        workers: None,
        news: None,
        archive: None,
        spawned: Some(&AtomicUsize::new(0)),
        max_workers: 0,
        universe_max: 0,
        bus: None,
        judge: None,
        playbook_auto_approve: false,
        gate: autobees::agent::levels::GateParams::default(),
        now_ms: 0,
    };
    let seen = Arc::new(Mutex::new(Vec::new()));
    let transport = StepTransport {
        seen: seen.clone(),
        responses: Mutex::new(VecDeque::from(vec![
            ChatResponse {
                content: None,
                tool_calls: vec![market_call()],
                usage: Usage::default(),
            },
            ChatResponse {
                content: Some(final_json()),
                tool_calls: Vec::new(),
                usage: Usage::default(),
            },
        ])),
    };
    let brain = ChatToolBrain::new(transport, vec![ToolName::Market]);
    let mut session = Session {
        model: "model".into(),
        system: "SYSTEM".into(),
        messages: vec![ChatMessage {
            role: "user".into(),
            content: Some("wake".into()),
            ..Default::default()
        }],
    };
    let decision = brain.run(&mut session, Budget { steps: 2 }, &ctx).await;
    assert_eq!(decision.actions.len(), 1);

    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 2);
    assert!(!seen[0].1.is_empty(), "first step should offer tools");
    assert!(seen[1].1.is_empty(), "final step should withhold tools");
    let last = seen[1].0.last().unwrap();
    assert_eq!(last.role, "user");
    assert!(last.content.as_deref().unwrap().contains("step budget"));
}

#[tokio::test]
async fn each_brain_counts_its_own_tokens() {
    use autobees::agent::spend::SpendTracker;

    // Two workers share one spend tracker; each brain reports only its own.
    let spend = Arc::new(SpendTracker::new(
        Decimal::from(100),
        Decimal::ONE,
        Decimal::ONE,
    ));
    let slow = ChatToolBrain::new(
        FakeTransport {
            responses: Mutex::new(VecDeque::from(vec![reply_with_usage(final_json(), 10, 0)])),
            calls: Arc::new(AtomicUsize::new(0)),
        },
        Vec::new(),
    )
    .with_spend(spend.clone());
    let quick = ChatToolBrain::new(
        FakeTransport {
            responses: Mutex::new(VecDeque::from(vec![reply_with_usage(final_json(), 1, 1)])),
            calls: Arc::new(AtomicUsize::new(0)),
        },
        Vec::new(),
    )
    .with_spend(spend.clone());
    // A brain with no tracker still counts: tests, paper, the proposer.
    let unattached = ChatToolBrain::new(
        FakeTransport {
            responses: Mutex::new(VecDeque::from(vec![reply_with_usage(final_json(), 2, 2)])),
            calls: Arc::new(AtomicUsize::new(0)),
        },
        Vec::new(),
    );

    let memory = Memory::in_memory().unwrap();
    let market = StubMarket;
    let ledger = Ledger::default();
    let marks = HashMap::new();
    let ctx = brain_ctx(&memory, &market, &ledger, &marks);
    for brain in [&slow, &quick, &unattached] {
        let mut session = Session::default();
        let _ = brain.run(&mut session, Budget { steps: 1 }, &ctx).await;
    }

    assert_eq!(slow.used_tokens(), 10);
    assert_eq!(quick.used_tokens(), 2);
    assert_eq!(unattached.used_tokens(), 4);
    assert_eq!(unattached.used_cost(), Decimal::ZERO);
    assert!(
        !slow.stopped_by_budget(),
        "a finished run did not stop at a ceiling"
    );
}

#[tokio::test]
async fn a_brain_stops_before_the_request_that_breaks_its_budget() {
    use autobees::agent::brain::TOKEN_BUDGET_HOLD;

    let memory = Memory::in_memory().unwrap();
    let market = StubMarket;
    let ledger = Ledger::default();
    let marks = HashMap::new();
    let ctx = brain_ctx(&memory, &market, &ledger, &marks);
    // Step 0 returns a tool call and costs 10 tokens; the next request would
    // exceed a 10-token ceiling, so the run must stop with TOKEN_BUDGET_HOLD.
    let transport = FakeTransport {
        responses: Mutex::new(VecDeque::from(vec![
            ChatResponse {
                content: Some("looking".into()),
                tool_calls: vec![market_call()],
                usage: Usage {
                    input_tokens: 5,
                    output_tokens: 5,
                },
            },
            ChatResponse {
                content: Some(final_json()),
                tool_calls: Vec::new(),
                usage: Usage::default(),
            },
        ])),
        calls: Arc::new(AtomicUsize::new(0)),
    };
    let calls = transport.calls.clone();
    let brain = ChatToolBrain::new(transport, vec![ToolName::Market]).with_token_budget(10);

    let decision = brain
        .run(&mut Session::default(), Budget { steps: 3 }, &ctx)
        .await;

    assert_eq!(decision.rationale, TOKEN_BUDGET_HOLD);
    assert!(brain.stopped_by_budget());
    assert_eq!(calls.load(Ordering::SeqCst), 1, "no second request");
}

#[tokio::test]
async fn a_worker_cut_by_its_budget_is_missing_not_wrong() {
    use autobees::agent::workers::{BrainWorkerService, WorkerPool, WorkerService, WorkerSpec};

    let service = BrainWorkerService {
        pool: Arc::new(WorkerPool::new(1)),
        chat: Arc::new(FakeTransport {
            responses: Mutex::new(VecDeque::from(vec![
                ChatResponse {
                    content: Some("reading".into()),
                    tool_calls: vec![market_call()],
                    usage: Usage {
                        input_tokens: 1200,
                        output_tokens: 1200,
                    },
                },
                ChatResponse {
                    content: Some(final_json()),
                    tool_calls: Vec::new(),
                    usage: Usage::default(),
                },
            ])),
            calls: Arc::new(AtomicUsize::new(0)),
        }),
        model: "m".into(),
        // 2000 tokens is 3 steps by the existing `budget_tokens / 512` rule, so
        // the loop really does reach the second budget check.
        max_tokens: 2000,
        deadline_ms: 5_000,
        spend: None,
        judge: None,
    };
    let spec = WorkerSpec {
        name: "market".into(),
        question: "read the 15m bars".into(),
        tools: vec![ToolName::Market],
        budget_tokens: 2000,
        deadline_ms: 5_000,
        coin: "BTCUSDT".into(),
    };
    let memory = Memory::in_memory().unwrap();
    let market = StubMarket;
    let ledger = Ledger::default();
    let marks = HashMap::new();
    let ctx = brain_ctx(&memory, &market, &ledger, &marks);

    let memo = service.spawn(spec, &ctx).await;

    assert!(memo.missing, "a cut worker has no answer: {memo:?}");
    assert!(
        memo.tokens >= 2000,
        "its own tokens, not the cycle's: {memo:?}"
    );
    assert_eq!(memo.confidence, 0.0);
}
