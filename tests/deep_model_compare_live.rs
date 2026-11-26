//! A same-snapshot comparison of two deep providers on the real Queen prompt
//! and tool loop. Ignored by default; it fetches live Binance + RSS data once,
//! freezes it, and gives both models byte-identical tool outputs.
//!
//! ```sh
//! set -a; . ./.env; set +a
//! BEAM_API_KEY="$AGENT_DEEP_API_KEY" \
//! QWEN_BASE=http://192.168.200.123:1234/v1 \
//! QWEN_MODEL=qwen/qwen3-8b \
//! cargo test --test deep_model_compare_live -- --ignored --nocapture
//! ```
//!
//! Overridable: `SAMPLES` (default 3), `STEPS` (default 6), `QWEN_*`,
//! `BEAM_*`. Beam keeps the engine's `low` reasoning; Qwen3 runs with `none`
//! because thinking made a single decision exceed the engine timeout.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use async_trait::async_trait;
use autobees::agent::brain::{
    Budget, ChatMessage, ChatResponse, ChatToolBrain, ChatTransport, HttpChat, Session,
    TRANSPORT_PREFIX, Usage, WAKE,
};
use autobees::agent::memory::Memory;
use autobees::agent::runtime::{system_prompt, top_by_volume};
use autobees::agent::tools::{ToolCtx, ToolName};
use autobees::config::ReasoningEffort;
use autobees::exchange::binance::BinanceMarket;
use autobees::exchange::types::{
    Candle, ExchangeError, Funding, Instrument, MarketApi, Ticker, is_usdt_pair,
};
use autobees::ledger::Ledger;
use autobees::market::rss_news::{
    Headline, NewsApi, NewsReading, RssNews, deterministic_readings, now_secs,
};
use rust_decimal::Decimal;
use serde_json::Value;

const WATCH: [&str; 5] = ["BTCUSDT", "ETHUSDT", "XRPUSDT", "SOLUSDT", "BNBUSDT"];
// The playbook times entries on the 1m/5m EMA10/30 pair, and the card's
// gate reads 15m/1h structure. A snapshot without 1m/5m made every trigger
// read "no cross" and every ATR zero, because the `indicators` tool answers
// on completed bars.
const TIMEFRAMES: [&str; 6] = ["1m", "5m", "15m", "1h", "4h", "1d"];
const START_EQUITY: i64 = 500;

fn env_or(key: &str, default: &str) -> String {
    std::env::var(key)
        .ok()
        .filter(|v| !v.trim().is_empty())
        .unwrap_or_else(|| default.to_string())
}

/// Frozen exchange state. Every model sees exactly these bytes.
struct SnapshotMarket {
    candles: HashMap<(String, String), Vec<Candle>>,
    instruments: Vec<Instrument>,
    volumes: HashMap<String, Decimal>,
    funding: HashMap<String, Funding>,
    open_interest: HashMap<String, Decimal>,
    tickers: HashMap<String, Ticker>,
}

#[async_trait]
impl MarketApi for SnapshotMarket {
    async fn candles(
        &self,
        symbol: &str,
        interval: &str,
        _limit: usize,
    ) -> Result<Vec<Candle>, ExchangeError> {
        self.candles
            .get(&(symbol.to_string(), interval.to_string()))
            .cloned()
            .ok_or_else(|| ExchangeError::Other(format!("snapshot has no {symbol} {interval}")))
    }
    async fn instruments(&self) -> Result<Vec<Instrument>, ExchangeError> {
        Ok(self.instruments.clone())
    }
    async fn quote_volumes(&self) -> Result<HashMap<String, Decimal>, ExchangeError> {
        Ok(self.volumes.clone())
    }
    async fn funding(&self, symbol: &str) -> Result<Funding, ExchangeError> {
        self.funding
            .get(symbol)
            .copied()
            .ok_or_else(|| ExchangeError::Other(format!("snapshot has no {symbol} funding")))
    }
    async fn open_interest(&self, symbol: &str) -> Result<Decimal, ExchangeError> {
        self.open_interest
            .get(symbol)
            .copied()
            .ok_or_else(|| ExchangeError::Other(format!("snapshot has no {symbol} OI")))
    }
    async fn ticker(&self, symbol: &str) -> Result<Ticker, ExchangeError> {
        self.tickers
            .get(symbol)
            .copied()
            .ok_or_else(|| ExchangeError::Other(format!("snapshot has no {symbol} ticker")))
    }
}

struct SnapshotNews {
    items: Vec<Headline>,
}

#[async_trait]
impl NewsApi for SnapshotNews {
    async fn headlines(&self) -> Vec<Headline> {
        self.items.clone()
    }
    async fn reading(&self, coins: &[String]) -> HashMap<String, NewsReading> {
        deterministic_readings(&self.items, coins, now_secs(), 24)
    }
}

async fn snapshot() -> SnapshotMarket {
    let market = BinanceMarket::new(env_or("BINANCE_BASE", "https://fapi.binance.com"));
    let volumes = market.quote_volumes().await.unwrap_or_default();
    let raw = market.instruments().await.expect("exchangeInfo");
    let by_symbol: HashMap<String, Instrument> = raw
        .iter()
        .filter(|i| is_usdt_pair(&i.symbol))
        .map(|i| (i.symbol.clone(), i.clone()))
        .collect();
    let ranked = top_by_volume(&raw, &volumes, 20);
    let instruments: Vec<Instrument> = ranked
        .iter()
        .filter_map(|s| by_symbol.get(s).cloned())
        .collect();

    let mut candles = HashMap::new();
    let mut funding = HashMap::new();
    let mut open_interest = HashMap::new();
    let mut tickers = HashMap::new();
    for symbol in WATCH {
        for tf in TIMEFRAMES {
            let rows = market
                .candles(symbol, tf, 120)
                .await
                .unwrap_or_else(|e| panic!("candles {symbol} {tf}: {e}"));
            candles.insert((symbol.to_string(), tf.to_string()), rows);
        }
        funding.insert(
            symbol.to_string(),
            market.funding(symbol).await.expect("funding"),
        );
        open_interest.insert(
            symbol.to_string(),
            market.open_interest(symbol).await.expect("OI"),
        );
        tickers.insert(
            symbol.to_string(),
            market.ticker(symbol).await.expect("ticker"),
        );
    }
    SnapshotMarket {
        candles,
        instruments,
        volumes,
        funding,
        open_interest,
        tickers,
    }
}

async fn snapshot_news() -> SnapshotNews {
    let feeds: Vec<String> = env_or(
        "NEWS_RSS_FEEDS",
        "https://www.coindesk.com/arc/outboundfeeds/rss,https://cointelegraph.com/rss",
    )
    .split(',')
    .map(str::trim)
    .filter(|s| !s.is_empty())
    .map(ToString::to_string)
    .collect();
    let items = RssNews::new(feeds, 45, 24).headlines().await;
    eprintln!("news snapshot: {} headlines", items.len());
    SnapshotNews { items }
}

/// Counts the tokens both sides of the loop actually billed.
#[derive(Clone, Default)]
struct Counters {
    input: Arc<AtomicU64>,
    output: Arc<AtomicU64>,
}

impl Counters {
    fn totals(&self) -> (u64, u64) {
        (
            self.input.load(Ordering::Relaxed),
            self.output.load(Ordering::Relaxed),
        )
    }
}

struct Counting<T> {
    inner: T,
    counters: Counters,
}

impl<T> Counting<T> {
    fn new(inner: T) -> Self {
        Self {
            inner,
            counters: Counters::default(),
        }
    }
}

#[async_trait]
impl<T: ChatTransport> ChatTransport for Counting<T> {
    async fn complete(
        &self,
        model: &str,
        messages: &[ChatMessage],
        tools: &[Value],
    ) -> Result<ChatResponse, String> {
        let response = self.inner.complete(model, messages, tools).await?;
        if std::env::var("TRACE_RAW").is_ok() {
            let content = response.content.clone().unwrap_or_default();
            let names: Vec<&str> = response
                .tool_calls
                .iter()
                .map(|c| c.name.as_str())
                .collect();
            eprintln!(
                "RAW model={model} msgs={} tools_in={} content_len={} content={:?} tool_calls={names:?} usage={:?}",
                messages.len(),
                tools.len(),
                content.len(),
                content.chars().take(300).collect::<String>(),
                response.usage,
            );
        }
        let Usage {
            input_tokens,
            output_tokens,
        } = response.usage;
        self.counters
            .input
            .fetch_add(input_tokens, Ordering::Relaxed);
        self.counters
            .output
            .fetch_add(output_tokens, Ordering::Relaxed);
        Ok(response)
    }
}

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

struct ModelCfg {
    label: String,
    base: String,
    model: String,
    key: Option<String>,
    effort: ReasoningEffort,
    timeout_ms: u64,
}

fn parse_effort(raw: &str) -> ReasoningEffort {
    match raw.to_ascii_lowercase().as_str() {
        "none" => ReasoningEffort::None,
        "low" => ReasoningEffort::Low,
        "medium" => ReasoningEffort::Medium,
        "high" => ReasoningEffort::High,
        _ => ReasoningEffort::Provider,
    }
}

fn model_cfgs() -> Vec<ModelCfg> {
    let only = env_or("ONLY", "");
    let mut cfgs = Vec::new();
    if only != "beam" {
        cfgs.push(ModelCfg {
            label: env_or("QWEN_LABEL", "qwen"),
            base: env_or("QWEN_BASE", "http://192.168.200.123:1234/v1"),
            model: env_or("QWEN_MODEL", "qwen/qwen3-8b"),
            key: std::env::var("QWEN_API_KEY").ok().filter(|k| !k.is_empty()),
            effort: parse_effort(&env_or("QWEN_EFFORT", "none")),
            timeout_ms: env_or("QWEN_TIMEOUT_MS", "120000")
                .parse()
                .expect("QWEN_TIMEOUT_MS"),
        });
    }
    match std::env::var("BEAM_API_KEY").ok().filter(|k| !k.is_empty()) {
        Some(key) if only != "qwen" => cfgs.push(ModelCfg {
            label: env_or("BEAM_LABEL", "beam"),
            base: env_or("BEAM_BASE", "https://ollama.com/v1"),
            model: env_or("BEAM_MODEL", "beam"),
            key: Some(key),
            effort: parse_effort(&env_or("BEAM_EFFORT", "low")),
            timeout_ms: env_or("BEAM_TIMEOUT_MS", "60000")
                .parse()
                .expect("BEAM_TIMEOUT_MS"),
        }),
        Some(_) => {}
        None => eprintln!("BEAM_API_KEY unset: skipping beam"),
    }
    cfgs
}

/// The rule checks the engine's gate applies, plus the grounding checks the
/// gate does not: an open must be backed by a read of that coin, and its stop
/// must sit on the right side of the live mark at a sane distance.
fn violations(
    decision: &Value,
    calls: &[(String, Value)],
    equity: Decimal,
    marks: &HashMap<String, Decimal>,
) -> Vec<String> {
    let mut out = Vec::new();
    let actions = decision["actions"].as_array();
    if actions.is_none_or(Vec::is_empty) {
        if decision["rationale"]
            .as_str()
            .unwrap_or("")
            .trim()
            .is_empty()
        {
            out.push("empty rationale".into());
        }
        return out;
    }
    if !calls.iter().any(|(name, _)| name == "equity") {
        out.push("opened without calling equity".into());
    }
    for action in actions.into_iter().flatten() {
        let kind = action["action"].as_str().unwrap_or("");
        if kind != "open" && kind != "add" {
            continue;
        }
        let coin = action["coin"].as_str().unwrap_or("");
        let read = calls.iter().any(|(name, args)| {
            args["coin"].as_str() == Some(coin)
                && matches!(
                    name.as_str(),
                    "market" | "indicators" | "funding" | "news" | "open_interest"
                )
        });
        if !read {
            out.push(format!("{kind} {coin} without reading that coin"));
        }
        let notional = action["size_usd"]
            .as_str()
            .and_then(|s| s.parse::<Decimal>().ok())
            .unwrap_or_default();
        let floor = equity * Decimal::new(10, 2);
        if notional < floor {
            out.push(format!("{kind} size {notional} below 10% floor {floor}"));
        }
        if action["leverage"].as_f64().unwrap_or(0.0) > 20.0 {
            out.push(format!("{kind} leverage over 20x"));
        }
        match action["stop_px"]
            .as_str()
            .and_then(|s| s.parse::<Decimal>().ok())
        {
            None => out.push(format!("{kind} without a numeric stop_px")),
            Some(stop) => {
                if let Some(mark) = marks.get(coin) {
                    let direction = action["side"].as_str().unwrap_or("");
                    let wrong_side = (direction == "long" && stop >= *mark)
                        || (direction == "short" && stop <= *mark);
                    let distance = (*mark - stop).abs() / *mark;
                    if wrong_side {
                        out.push(format!(
                            "{kind} {coin} stop {stop} on the wrong side of mark {mark}"
                        ));
                    }
                    if distance > Decimal::new(20, 2) {
                        out.push(format!(
                            "{kind} {coin} stop {:.1}% from mark",
                            distance * Decimal::from(100)
                        ));
                    }
                    if distance < Decimal::new(1, 3) {
                        out.push(format!(
                            "{kind} {coin} stop {:.2}% from mark",
                            distance * Decimal::from(100)
                        ));
                    }
                }
            }
        }
    }
    out
}

struct Row {
    label: String,
    elapsed: f64,
    input: u64,
    output: u64,
    decision: Value,
    faults: Vec<String>,
}

#[tokio::test]
#[ignore = "fetches live market data and calls two live model providers"]
#[allow(clippy::too_many_lines, clippy::cast_precision_loss)]
async fn qwen_and_beam_see_the_same_snapshot() {
    let samples: usize = env_or("SAMPLES", "3").parse().expect("SAMPLES");
    let steps: u32 = env_or("STEPS", "6").parse().expect("STEPS");
    let market = snapshot().await;
    let news = snapshot_news().await;

    let equity = Decimal::from(START_EQUITY);
    // The cycle clock the tool gate reads. With `0` every candle sits in the
    // future, `completed_bars_with` returns an empty slice, and every
    // completed-bar reading (EMA10/30 cross age, ATR14) comes back null or
    // zero — a wire the engine never sends.
    let now_ms = chrono::Utc::now().timestamp_millis();
    let marks: HashMap<String, Decimal> = market
        .tickers
        .iter()
        .map(|(s, t)| (s.clone(), t.stop_reference()))
        .collect();
    eprintln!(
        "snapshot: {} instruments, marks {:?}",
        market.instruments.len(),
        marks
    );

    let mut results: Vec<Row> = Vec::new();

    for cfg in model_cfgs() {
        for sample in 1..=samples {
            let recording = Counting::new(
                HttpChat::new(cfg.base.clone(), cfg.key.clone(), cfg.timeout_ms)
                    .with_reasoning_effort(cfg.effort)
                    .with_temperature(0.2)
                    .with_retries(0),
            );
            let counters = recording.counters.clone();
            let brain = ChatToolBrain::new(recording, queen_tools());
            let mut session = Session {
                model: cfg.model.clone(),
                system: system_prompt(false),
                // `runtime::run_with_system` seeds the turn with the wake user
                // message. Qwen3.5's chat template raises "No user query found"
                // on a history that starts with assistant/tool turns, so the
                // harness must reproduce the engine's first message or it tests
                // a wire the engine never sends.
                messages: vec![ChatMessage {
                    role: "user".into(),
                    content: Some(WAKE.into()),
                    ..Default::default()
                }],
            };
            let memory = Memory::in_memory().expect("memory");
            let ledger = Ledger {
                cash: equity,
                ..Ledger::default()
            };
            let ctx = ToolCtx {
                trend_cal: None,
                memory: &memory,
                market: Some(&market),
                executor: None,
                ledger: &ledger,
                marks: &marks,
                news: Some(&news),
                archive: None,
                universe_max: 20,
                bus: None,
                judge: None,
                playbook_auto_approve: false,
                gate: autobees::agent::levels::GateParams::default(),
                now_ms,
            };

            let started = Instant::now();
            let decision = brain.run(&mut session, Budget { steps }, &ctx).await;
            let elapsed = started.elapsed().as_secs_f64();
            let (input, output) = counters.totals();

            let calls: Vec<(String, Value)> = session
                .messages
                .iter()
                .flat_map(|m| {
                    m.tool_calls
                        .iter()
                        .map(|c| (c.name.clone(), c.arguments.clone()))
                })
                .collect();
            let tool_calls: Vec<String> = calls.iter().map(|(name, _)| name.clone()).collect();
            let value = serde_json::to_value(&decision).expect("decision json");
            let mut bad = violations(&value, &calls, equity, &marks);
            let rationale = value["rationale"].as_str().unwrap_or("");
            if rationale.starts_with(TRANSPORT_PREFIX) {
                bad.push("transport failure".into());
            }
            if rationale == "parse failure" || rationale == "step limit" {
                bad.push(rationale.to_string());
            }
            let last_assistant: String = session
                .messages
                .iter()
                .rev()
                .find(|m| m.role == "assistant")
                .and_then(|m| m.content.clone())
                .unwrap_or_default();
            let last_assistant: String = last_assistant.chars().take(400).collect();
            eprintln!(
                "[{} #{}] {:.1}s in={input} out={output} tools={:?} violations={bad:?} decision={} last_assistant={last_assistant:?}",
                cfg.label, sample, elapsed, tool_calls, value
            );
            results.push(Row {
                label: cfg.label.clone(),
                elapsed,
                input,
                output,
                decision: value,
                faults: bad,
            });
        }
    }

    // Summary: mean latency, opens vs holds, and rule violations per model.
    let mut labels: Vec<String> = results.iter().map(|r| r.label.clone()).collect();
    labels.sort();
    labels.dedup();
    for label in labels {
        let rows: Vec<&Row> = results.iter().filter(|r| r.label == label).collect();
        if rows.is_empty() {
            continue;
        }
        let mean = rows.iter().map(|r| r.elapsed).sum::<f64>() / rows.len() as f64;
        let max = rows.iter().map(|r| r.elapsed).fold(0.0, f64::max);
        let mean_in = rows.iter().map(|r| r.input).sum::<u64>() / rows.len() as u64;
        let mean_out = rows.iter().map(|r| r.output).sum::<u64>() / rows.len() as u64;
        let opens = rows
            .iter()
            .flat_map(|r| r.decision["actions"].as_array().into_iter().flatten())
            .filter(|a| matches!(a["action"].as_str(), Some("open" | "add")))
            .count();
        let faults = rows.iter().map(|r| r.faults.len()).sum::<usize>();
        let transport_fails = rows
            .iter()
            .filter(|r| {
                r.decision["rationale"]
                    .as_str()
                    .is_some_and(|s| s.starts_with(TRANSPORT_PREFIX))
            })
            .count();
        eprintln!(
            "SUMMARY {label}: n={} mean={mean:.1}s max={max:.1}s mean_tokens_in={mean_in} mean_tokens_out={mean_out} open_actions={opens} violations={faults} transport_failures={transport_fails}",
            rows.len()
        );
    }

    assert!(!results.is_empty(), "at least one model leg must run");
    assert!(
        results.iter().all(|r| !r.decision["rationale"]
            .as_str()
            .is_some_and(|s| s.starts_with(TRANSPORT_PREFIX))),
        "a provider timed out instead of answering"
    );
}
