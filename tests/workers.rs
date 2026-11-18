use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use autobees::agent::brain::{ChatMessage, ChatResponse, ChatTransport, Usage};
use autobees::agent::memory::Memory;
use autobees::agent::perception::{FakeJudge, Judge};
use autobees::agent::tools::ToolCtx;
use autobees::agent::workers::{
    BrainWorkerService, WorkerError, WorkerMemo, WorkerPool, WorkerService, WorkerSpec,
    spawn_worker,
};
use autobees::ledger::Ledger;
use rust_decimal::Decimal;

fn make_ctx<'a>(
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

fn spec(name: &str, deadline_ms: u64) -> WorkerSpec {
    WorkerSpec {
        name: name.into(),
        question: "q".into(),
        tools: Vec::new(),
        budget_tokens: 2000,
        deadline_ms,
        coin: String::new(),
    }
}

#[tokio::test]
async fn deadline_returns_missing_memo() {
    let pool = WorkerPool::new(4);
    let memo = spawn_worker(&spec("scout", 10), &pool, async {
        tokio::time::sleep(Duration::from_millis(100)).await;
        WorkerMemo::ok("scout")
    })
    .await
    .unwrap();

    assert!(memo.missing);
    assert_eq!(memo.name, "scout");
}

#[tokio::test]
async fn concurrency_cap() {
    let pool = Arc::new(WorkerPool::new(4));

    for _ in 0..4 {
        let pool = pool.clone();
        tokio::spawn(async move {
            let _ = spawn_worker(&spec("holder", 2_000), &pool, async {
                tokio::time::sleep(Duration::from_millis(500)).await;
                WorkerMemo::ok("holder")
            })
            .await;
        });
    }

    tokio::time::sleep(Duration::from_millis(50)).await;

    let err = spawn_worker(&spec("late", 100), &pool, async { WorkerMemo::ok("late") })
        .await
        .unwrap_err();
    assert_eq!(err, WorkerError::WorkerCap);
}

struct ScriptedChat;

#[async_trait]
impl ChatTransport for ScriptedChat {
    async fn complete(
        &self,
        _model: &str,
        _messages: &[ChatMessage],
        _tools: &[serde_json::Value],
    ) -> Result<ChatResponse, String> {
        Ok(ChatResponse {
            content: Some(r#"{"actions":[],"rationale":"sma20 is 123.4"}"#.into()),
            usage: Usage {
                input_tokens: 100,
                output_tokens: 50,
            },
            ..Default::default()
        })
    }
}

fn service(judge: Option<Arc<dyn Judge>>) -> BrainWorkerService {
    BrainWorkerService {
        pool: Arc::new(WorkerPool::new(4)),
        chat: Arc::new(ScriptedChat),
        model: "test".into(),
        max_tokens: 2000,
        deadline_ms: 5_000,
        spend: None,
        judge,
    }
}

#[tokio::test]
async fn worker_records_actual_tokens_and_cost() {
    use autobees::agent::spend::SpendTracker;
    use autobees::agent::workers::record_memo;

    let memory = Memory::in_memory().unwrap();
    let ledger = Ledger::default();
    let marks = HashMap::new();
    let ctx = make_ctx(&memory, &ledger, &marks);
    let spend = Arc::new(SpendTracker::new(
        Decimal::from(10),
        Decimal::ONE,
        Decimal::from(2),
    ));
    let mut service = service(None);
    service.spend = Some(spend);

    let memo = service.spawn(spec("scout", 2_000), &ctx).await;

    // One completion (the scripted model concludes on the first step):
    // 100 input + 50 output; $1/Mtok in, $2/Mtok out.
    assert_eq!(memo.tokens, 150);
    assert_eq!(memo.cost, Decimal::new(2, 4));

    let id = record_memo(&ctx, &spec("scout", 2_000), &memo).unwrap();
    let rows = memory.recent_workers(1).unwrap();
    assert_eq!(rows[0].tokens, 150);
    assert_eq!(rows[0].cost, "0.0002");
    assert_eq!(rows[0].memo_id, Some(id));
}

/// The worker deadline must outlive the deep model's own timeout. A worker
/// that is cut off while its model call is still within its allowed window
/// returns a missing memo, and a missing memo is a silent hole in the
/// evidence: the channel contributes no signal, the score shrinks, and a
/// coin can fall below the quorum for want of a reading rather than for
/// want of agreement.
#[test]
fn the_worker_deadline_outlives_the_deep_model_timeout() {
    let cfg = autobees::config::Config::from_env().expect("config from the environment");
    assert!(
        cfg.agent_worker_deadline_ms > cfg.deep_timeout_ms,
        "worker deadline {}ms must exceed the deep model timeout {}ms, \
         or a worker is killed while its model is still answering",
        cfg.agent_worker_deadline_ms,
        cfg.deep_timeout_ms
    );
}

/// The fallback deadline in `spawn_worker` must be the same number the
/// config default uses. A worker spec that carries no deadline of its own
/// falls back to this constant, and a fallback that disagrees with the
/// configured value is a second system wearing the same name.
#[test]
fn the_worker_deadline_fallback_matches_the_config_default() {
    let cfg = autobees::config::Config::from_env().expect("config from the environment");
    assert_eq!(
        cfg.agent_worker_deadline_ms,
        autobees::config::WORKER_DEADLINE_MS,
        "the config default and the spawn_worker fallback must be one number"
    );
}

#[test]
fn record_memo_redacts_before_persisting_and_broadcasting() {
    use autobees::agent::workers::record_memo;
    use autobees::events::EventBus;

    let memory = Memory::in_memory().unwrap();
    let ledger = Ledger::default();
    let marks = HashMap::new();
    let bus = EventBus::new(16);
    let mut rx = bus.subscribe();
    let mut ctx = make_ctx(&memory, &ledger, &marks);
    ctx.bus = Some(&bus);
    let spec = WorkerSpec {
        name: "scout".into(),
        question: "check API_KEY=supersecret".into(),
        tools: Vec::new(),
        budget_tokens: 0,
        deadline_ms: 0,
        coin: String::new(),
    };
    let memo = WorkerMemo {
        findings: "token=abc123 leaked".into(),
        ..WorkerMemo::ok("scout")
    };

    record_memo(&ctx, &spec, &memo).unwrap();

    let rows = memory.recent_workers(1).unwrap();
    assert!(!rows[0].question.contains("supersecret"));
    let memos = memory.recent_memos(1).unwrap();
    assert!(!memos[0].findings.contains("abc123"));

    let mut saw_memo = false;
    while let Ok(event) = rx.try_recv() {
        if event.kind == "worker_memo" {
            saw_memo = true;
            assert!(!event.payload.to_string().contains("abc123"));
        }
    }
    assert!(saw_memo);
}

#[tokio::test]
async fn worker_memo_gets_real_confidence() {
    let memory = Memory::in_memory().unwrap();
    let ledger = Ledger::default();
    let marks = HashMap::new();
    let judge: Arc<dyn Judge> = Arc::new(FakeJudge {
        noul_p: 0.72,
        ..Default::default()
    });
    let service = service(Some(judge));
    let ctx = make_ctx(&memory, &ledger, &marks);

    let memo = service.spawn(spec("scout", 5_000), &ctx).await;
    assert!((memo.confidence - 0.72).abs() < 1e-9);
    assert!(!memo.missing);
}

#[tokio::test]
async fn worker_without_judge_uses_default_confidence() {
    let memory = Memory::in_memory().unwrap();
    let ledger = Ledger::default();
    let marks = HashMap::new();
    let service = service(None);
    let ctx = make_ctx(&memory, &ledger, &marks);

    let memo = service.spawn(spec("scout", 5_000), &ctx).await;
    assert!((memo.confidence - 0.5).abs() < 1e-9);
}

fn memo(name: &str, numbers: &[(&str, f64)], confidence: f64) -> WorkerMemo {
    WorkerMemo {
        name: name.into(),
        findings: "finding".into(),
        numbers: numbers
            .iter()
            .map(|(key, value)| ((*key).to_string(), *value))
            .collect::<HashMap<_, _>>(),
        confidence,
        ..Default::default()
    }
}

#[test]
fn prompt_line_shows_confidence_and_channel_numbers() {
    let line = memo("flow", &[("news_sentiment", 1.0)], 0.9722).prompt_line();
    assert_eq!(
        line,
        "- flow (confidence 0.972) [news_sentiment=1]: finding\n"
    );
}

#[test]
fn prompt_line_marks_self_review_as_meta() {
    let line = memo(
        "self-review",
        &[("samples", 7.0), ("mean_brier", 0.292)],
        0.0034,
    )
    .prompt_line();
    assert_eq!(
        line,
        "- self-review [META: not a trade channel] (confidence 0.003) [samples=7, mean_brier=0.292]: finding\n"
    );
}

#[test]
fn prompt_line_marks_missing_and_omits_tool_scalars() {
    let mut missing = memo("positioning", &[], 0.0);
    missing.missing = true;
    missing.findings = "deadline".into();
    assert_eq!(
        missing.prompt_line(),
        "- positioning [missing] [META: telemetry, not a vote] (confidence 0.000): deadline\n"
    );

    let line = memo(
        "price-structure",
        &[("trend", 1.0), ("setup", 0.0), ("ema20", 2283.9)],
        0.8,
    )
    .prompt_line();
    assert!(line.contains("[trend=1, setup=0]"), "{line}");
    assert!(!line.contains("ema20"), "{line}");
}

/// The prompt is a budget, not a transcript. A worker that returns a wall of
/// prose must not crowd the other channels out of the context window.
#[test]
fn a_long_memo_is_truncated_in_the_prompt_line() {
    let memo = WorkerMemo {
        name: "flow".into(),
        findings: "x".repeat(5_000),
        confidence: 0.5,
        ..Default::default()
    };
    let line = memo.prompt_line();
    assert!(line.contains('…'), "the truncation marker is missing");
    assert!(
        line.chars().count() < 1_400,
        "line length {}",
        line.chars().count()
    );
}

#[test]
fn prompt_line_names_the_coin_when_the_memo_belongs_to_one() {
    let mut m = memo("flow", &[("news_sentiment", -1.0), ("mentions", 51.0)], 1.0);
    m.coin = "BTCUSDT".into();
    let line = m.prompt_line();
    assert!(
        line.starts_with(
            "- flow [BTCUSDT] (confidence 1.000) [news_sentiment=-1, mentions=51]: finding"
        ),
        "{line}"
    );
}

#[test]
fn prompt_line_omits_the_coin_when_the_memo_is_cross_coin() {
    let line = memo("flow", &[("news_sentiment", -1.0)], 1.0).prompt_line();
    assert!(line.starts_with("- flow (confidence 1.000) "), "{line}");
    assert!(!line.contains(" [BTCUSDT]"), "{line}");
}
