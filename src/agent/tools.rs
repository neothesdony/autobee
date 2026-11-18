use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};

use rust_decimal::Decimal;
use rust_decimal::prelude::ToPrimitive;
use serde_json::{Value, json};

use crate::agent::levels::{GateParams, RECLAIM_EMA_BARS, breakdown_confirmed, reclaim_reading};
use crate::agent::memory::Memory;
use crate::agent::perception::{Judge, NoulAsk};
use crate::agent::playbook_review::{higher_lows, lower_lows, volume_ratio_with};
use crate::agent::workers::{WorkerService, WorkerSpec, announce_spawn, record_memo};
use crate::archive::Archive;
use crate::events::EventBus;
use crate::exchange::types::{Candle, Executor, MarketApi};
use crate::ledger::Ledger;
use crate::market::candles::{completed_bars_with, interval_ms};
use crate::market::indicators::{
    NIS_MISFIT_MAX, TREND_TARGET_BARS, TrendReading, ema, range_position,
};
use crate::market::rss_news::NewsApi;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ToolName {
    Market,
    Indicators,
    Funding,
    OpenInterest,
    News,
    Universe,
    Positions,
    Equity,
    History,
    Calibration,
    JournalRead,
    JournalWrite,
    LessonWrite,
    PlaybookWrite,
    SpawnWorker,
    Order,
}

impl ToolName {
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "market" => Self::Market,
            "indicators" => Self::Indicators,
            "funding" => Self::Funding,
            "open_interest" => Self::OpenInterest,
            "news" => Self::News,
            "universe" => Self::Universe,
            "positions" => Self::Positions,
            "equity" => Self::Equity,
            "history" => Self::History,
            "calibration" => Self::Calibration,
            "journal_read" => Self::JournalRead,
            "journal_write" => Self::JournalWrite,
            "lesson_write" => Self::LessonWrite,
            "playbook_write" => Self::PlaybookWrite,
            "spawn_worker" => Self::SpawnWorker,
            "order" => Self::Order,
            _ => return None,
        })
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Market => "market",
            Self::Indicators => "indicators",
            Self::Funding => "funding",
            Self::OpenInterest => "open_interest",
            Self::News => "news",
            Self::Universe => "universe",
            Self::Positions => "positions",
            Self::Equity => "equity",
            Self::History => "history",
            Self::Calibration => "calibration",
            Self::JournalRead => "journal_read",
            Self::JournalWrite => "journal_write",
            Self::LessonWrite => "lesson_write",
            Self::PlaybookWrite => "playbook_write",
            Self::SpawnWorker => "spawn_worker",
            Self::Order => "order",
        }
    }

    pub fn is_write(self) -> bool {
        matches!(
            self,
            Self::JournalWrite
                | Self::LessonWrite
                | Self::PlaybookWrite
                | Self::SpawnWorker
                | Self::Order
        )
    }

    pub fn description(self) -> &'static str {
        match self {
            Self::Market => "OHLCV candles for one perpetual, with completed-bar gate stats.",
            Self::Indicators => "SMA20, EMA20, RSI14 and ATR14 for one symbol.",
            Self::Funding => "Read the current funding rate for one symbol.",
            Self::OpenInterest => "Read the current open interest for one symbol.",
            Self::News => "Recent crypto headlines with sentiment; omit coin for macro.",
            Self::Universe => "Tradable perpetuals with venue rules, highest 24h volume first.",
            Self::Positions => "Read the Queen's open positions from the ledger.",
            Self::Equity => "Current equity and free collateral.",
            Self::History | Self::JournalRead => "Read recent journal entries.",
            Self::Calibration => "Calibration samples and mean Brier score.",
            Self::JournalWrite => "Write one thought to the journal.",
            Self::LessonWrite => "Write one lesson to the journal.",
            Self::PlaybookWrite => "Propose a new inactive playbook version.",
            Self::SpawnWorker => "Commission one read-only worker for a bounded research question.",
            Self::Order => "Place a market order. This is a write and commits real or paper risk.",
        }
    }

    pub fn parameters(self) -> Value {
        match self {
            Self::Market => json!({
                "type": "object",
                "properties": {
                    "coin": { "type": "string", "description": "e.g. BTCUSDT" },
                    "tf": { "type": "string", "description": "e.g. 15m or 1h", "default": "15m" },
                    "n": { "type": "integer", "minimum": 1, "maximum": 500, "default": 50 }
                },
                "required": ["coin"]
            }),
            Self::Indicators => json!({
                "type": "object",
                "properties": {
                    "coin": { "type": "string" },
                    "tf": { "type": "string", "default": "15m" }
                },
                "required": ["coin"]
            }),
            Self::Funding | Self::OpenInterest => json!({
                "type": "object",
                "properties": { "coin": { "type": "string" } },
                "required": ["coin"]
            }),
            Self::News => json!({
                "type": "object",
                "properties": {
                    "coin": { "type": "string", "description": "Optional; omit for macro" }
                }
            }),
            Self::Universe | Self::Positions | Self::Equity | Self::Calibration => json!({
                "type": "object",
                "properties": {}
            }),
            Self::History | Self::JournalRead => json!({
                "type": "object",
                "properties": {
                    "n": { "type": "integer", "minimum": 1, "maximum": 100, "default": 20 }
                }
            }),
            Self::JournalWrite | Self::LessonWrite => json!({
                "type": "object",
                "properties": {
                    "text": { "type": "string" },
                    "coin": { "type": "string" }
                },
                "required": ["text"]
            }),
            Self::PlaybookWrite => json!({
                "type": "object",
                "properties": {
                    "body": { "type": "string", "description": "Full Markdown body; must start with the `---` block holding selection.volume_bars, selection.volume_ratio, selection.require_range_reading." },
                    "reason": { "type": "string" },
                    "evidence": { "type": "array", "items": { "type": "string" } }
                },
                "required": ["body"]
            }),
            Self::SpawnWorker => json!({
                "type": "object",
                "properties": {
                    "name": { "type": "string" },
                    "question": { "type": "string" },
                    "tools": {
                        "type": "array",
                        "items": { "type": "string", "enum": [
                            "market", "indicators", "funding", "open_interest", "news",
                            "universe", "positions", "equity", "history", "calibration",
                            "journal_read"
                        ] }
                    },
                    "budgetTokens": { "type": "integer", "minimum": 1 },
                    "deadlineMs": { "type": "integer", "minimum": 1 }
                },
                "required": ["name", "question"]
            }),
            Self::Order => json!({
                "type": "object",
                "properties": {
                    "coin": { "type": "string" },
                    "side": { "type": "string", "enum": ["long", "short"] },
                    "notional": { "type": "string", "description": "USD notional" },
                    "leverage": { "type": "number", "minimum": 1 },
                    "stop_px": { "type": "string" },
                    "take_profit_px": { "type": "string" },
                    "reduce_only": { "type": "boolean" }
                },
                "required": ["coin", "side", "notional"]
            }),
        }
    }
}

/// The read-only research set a worker gets when the Queen omits `tools`.
pub fn worker_default_tools() -> Vec<ToolName> {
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
    ]
}

/// OpenAI-compatible function definitions for the selected tools.
pub fn definitions(tools: &[ToolName]) -> Vec<Value> {
    tools
        .iter()
        .map(|tool| {
            json!({
                "type": "function",
                "function": {
                    "name": tool.as_str(),
                    "description": tool.description(),
                    "parameters": tool.parameters(),
                }
            })
        })
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolErrorCode {
    UnknownTool,
    NoExecutor,
    NotAvailable,
    ReadOnly,
    BadArgs,
    WorkerCap,
    Internal,
}

#[derive(Debug, Clone)]
pub struct ToolError {
    pub code: ToolErrorCode,
    pub message: String,
}

impl ToolError {
    pub fn new(code: ToolErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct ToolOutput(pub Value);

/// Whether a successful call actually carried data. `Ok` only says the tool
/// did not fail: an empty feed, an empty array and a blank string are misses.
/// A tool that reports its rows under `items` is as useful as that array.
pub fn returned_data(out: &ToolOutput) -> bool {
    fn blank(value: &Value) -> bool {
        match value {
            Value::Null => true,
            Value::Array(items) => items.is_empty(),
            Value::Object(map) => map.is_empty(),
            Value::String(text) => text.trim().is_empty(),
            _ => false,
        }
    }

    match &out.0 {
        Value::Object(map) => match map.get("items") {
            Some(Value::Array(items)) => !items.is_empty(),
            _ => !blank(&out.0),
        },
        other => !blank(other),
    }
}

pub struct ToolCtx<'a> {
    /// Per-symbol trend calibrations; `None` disables the `trend` reading.
    pub trend_cal: Option<&'a crate::market::trend_cal::TrendCalCache>,
    pub memory: &'a Memory,
    pub market: Option<&'a dyn MarketApi>,
    pub executor: Option<&'a dyn Executor>,
    pub ledger: &'a Ledger,
    pub marks: &'a HashMap<String, Decimal>,
    pub worker: bool,
    pub workers: Option<&'a dyn WorkerService>,
    pub news: Option<&'a dyn NewsApi>,
    pub archive: Option<&'a Archive>,
    pub spawned: Option<&'a AtomicUsize>,
    pub max_workers: usize,
    /// Cap on instruments returned by `universe`; `0` = no cap.
    pub universe_max: usize,
    pub bus: Option<&'a EventBus>,
    pub judge: Option<&'a dyn Judge>,
    /// When true, `playbook_write` activates the candidate immediately
    /// instead of leaving it for the shadow A/B gate.
    pub playbook_auto_approve: bool,
    /// The gate numbers the active playbook carried at decision time.
    pub gate: crate::agent::levels::GateParams,
    /// The cycle's clock. The gate, the structure memos and the candle tool's
    /// completed-bar stats all read the same boundary.
    pub now_ms: i64,
}

impl ToolCtx<'_> {
    /// Same tools, read-only: write tools are refused.
    #[must_use]
    pub fn as_worker(&self) -> Self {
        Self {
            memory: self.memory,
            trend_cal: self.trend_cal,
            market: self.market,
            executor: self.executor,
            ledger: self.ledger,
            marks: self.marks,
            worker: true,
            workers: None,
            news: self.news,
            archive: self.archive,
            spawned: self.spawned,
            max_workers: self.max_workers,
            universe_max: self.universe_max,
            bus: self.bus,
            judge: self.judge,
            playbook_auto_approve: self.playbook_auto_approve,
            gate: self.gate,
            now_ms: self.now_ms,
        }
    }
}

pub async fn call_named(
    name: &str,
    args: Value,
    ctx: &ToolCtx<'_>,
) -> Result<ToolOutput, ToolError> {
    let tool = ToolName::parse(name).ok_or_else(|| {
        ToolError::new(ToolErrorCode::UnknownTool, format!("unknown tool: {name}"))
    })?;
    call(tool, args, ctx).await
}

/// The `Indicators` result. Pure so the JSON contract is testable without a
/// `ToolCtx`: a missing calibration must be `null`, never zeros or NaN.
fn indicator_payload(
    candles: &[Candle],
    candles_1h: Option<&[Candle]>,
    trend: Option<&TrendReading>,
    tf: &str,
) -> Value {
    let closes: Vec<Decimal> = candles.iter().map(|c| c.close).collect();
    let last = closes.last().copied().unwrap_or(Decimal::ZERO);
    let ema20 = crate::market::indicators::ema(&closes, 20);
    // The trend vote is 1h even when the caller asked for 15m setup numbers,
    // so slope and close-vs-EMA come from the 1h series, not the requested tf.
    let closes_1h: Option<Vec<Decimal>> = candles_1h.map(|cs| cs.iter().map(|c| c.close).collect());
    let last_1h = closes_1h
        .as_ref()
        .and_then(|cs| cs.last().copied())
        .unwrap_or(Decimal::ZERO);
    let ema20_1h = closes_1h
        .as_deref()
        .and_then(|cs| crate::market::indicators::ema(cs, 20));
    let ema20_slope_pct = match (
        ema20_1h,
        closes_1h
            .as_deref()
            .and_then(|cs| crate::market::indicators::ema(&cs[..cs.len().saturating_sub(1)], 20)),
    ) {
        (Some(a), Some(b)) => crate::market::indicators::pct_change(a, b),
        _ => None,
    };
    let close_vs_ema_pct = ema20_1h.and_then(|a| crate::market::indicators::pct_change(last_1h, a));
    let range_position =
        crate::market::indicators::range_position(crate::market::indicators::range_window(candles));
    let atr14 = crate::market::indicators::atr(candles, 14);
    // ATR as a share of price, not a change: `pct_change(atr, price)` would
    // subtract the price and report a near -100% reading.
    let atr_pct = (!last.is_zero()).then(|| atr14 / last * Decimal::from(100));
    let (trend_json, trend_misfit) = match trend {
        Some(t) if !t.nis_mean.is_finite() || t.nis_mean > NIS_MISFIT_MAX => (Value::Null, true),
        Some(t) => (
            json!({
                "level": t.level.to_string(),
                "velocity_pct": t.velocity_pct,
                "velocity_z": t.velocity_z,
                "unc_pct": t.unc_pct,
                "nis_mean": t.nis_mean,
                "target_bars": TREND_TARGET_BARS,
            }),
            false,
        ),
        None => (Value::Null, false),
    };
    json!({
        // The absolute price the rest of the requested timeframe describes.
        // Without it a stop can only be priced by arithmetic on an EMA, and a
        // model reading a compacted candle series has no newest bar to fall
        // back on. The 1h series carries its own close, because the slope and
        // close-vs-EMA fields beside it are computed from 1h bars: pairing this
        // 15m close with those 1h ratios would invent a third price.
        "tf": tf,
        "close": last.to_string(),
        "close_1h": candles_1h.map(|_| last_1h.to_string()),
        "sma20": crate::market::indicators::sma(&closes, 20).map(|d| d.to_string()),
        "ema20": ema20.map(|d| d.to_string()),
        "rsi14": crate::market::indicators::rsi(&closes, 14).map(|d| d.to_string()),
        "atr14": atr14.to_string(),
        "ema20_slope_pct": ema20_slope_pct.map(|d| d.to_string()),
        "close_vs_ema_pct": close_vs_ema_pct.map(|d| d.to_string()),
        "range_position": range_position.map(|d| d.to_string()),
        "range_position_bars": crate::market::indicators::RANGE_POSITION_BARS,
        "atr_pct": atr_pct.map(|d| d.to_string()),
        "trend": trend_json,
        "trend_misfit": trend_misfit,
    })
}

pub async fn call(name: ToolName, args: Value, ctx: &ToolCtx<'_>) -> Result<ToolOutput, ToolError> {
    tracing::debug!(
        target: crate::agent::brain::BRAIN_LOG_TARGET,
        tool = name.as_str(),
        worker = ctx.worker,
        arguments = %crate::redact::redact(&args.to_string()),
        "tool call"
    );
    let result = call_inner(name, args, ctx).await;
    let useful = matches!(&result, Ok(out) if returned_data(out));
    if tracing::enabled!(tracing::Level::DEBUG) {
        match &result {
            Ok(out) => {
                let rendered = out.0.to_string();
                let preview: String = rendered.chars().take(1_000).collect();
                tracing::debug!(
                    target: crate::agent::brain::BRAIN_LOG_TARGET,
                    tool = name.as_str(),
                    useful,
                    chars = rendered.chars().count(),
                    result = %crate::redact::redact(&preview),
                    "tool result"
                );
            }
            Err(err) => {
                tracing::debug!(
                    target: crate::agent::brain::BRAIN_LOG_TARGET,
                    tool = name.as_str(),
                    code = ?err.code,
                    error = %err.message,
                    "tool failed"
                );
            }
        }
    }
    let _ = ctx.memory.bump_tool(name.as_str(), useful);
    if let Some(bus) = ctx.bus {
        let payload = match &result {
            Ok(_) => serde_json::json!({ "tool": name.as_str(), "ok": true }),
            Err(err) => serde_json::json!({
                "tool": name.as_str(),
                "ok": false,
                "reason": err.message,
            }),
        };
        bus.publish("tool_call", payload);
    }
    result
}

/// The `market` tool's payload: the raw bars, each marked with whether its
/// window has closed, and the gate's own completed-bar numbers. Computing the
/// stats here is the point: a model that divides a live bar by an average that
/// includes it reports a confirmation the gate never saw.
#[must_use]
pub fn market_payload(
    coin: &str,
    tf: &str,
    n: usize,
    candles: &[Candle],
    now_ms: i64,
    gate: &GateParams,
) -> Value {
    let bar_ms = interval_ms(tf);
    let completed: &[Candle] = match bar_ms {
        Some(ms) => completed_bars_with(candles, now_ms, ms),
        None => &[],
    };
    let bars: Vec<Value> = candles
        .iter()
        .skip(candles.len().saturating_sub(n))
        .map(|candle| {
            let mut value = serde_json::to_value(candle).unwrap_or(Value::Null);
            if let (Some(ms), Value::Object(map)) = (bar_ms, &mut value) {
                map.insert(
                    "complete".to_string(),
                    Value::Bool(candle.open_time + ms <= now_ms),
                );
            }
            value
        })
        .collect();

    let stats = match bar_ms {
        None => Value::Null,
        Some(ms) => {
            let mut stats = serde_json::Map::new();
            stats.insert("bar_ms".to_string(), json!(ms));
            stats.insert(
                "last_completed_open_time".to_string(),
                completed
                    .last()
                    .map_or(Value::Null, |candle| json!(candle.open_time)),
            );
            if completed.len() >= gate.volume_bars + 1 {
                let closes: Vec<Decimal> = completed.iter().map(|c| c.close).collect();
                stats.insert(
                    "volume_ratio".to_string(),
                    json!(volume_ratio_with(completed, gate.volume_bars)),
                );
                stats.insert("volume_bars".to_string(), json!(gate.volume_bars));
                stats.insert(
                    "volume_ratio_required".to_string(),
                    json!(gate.volume_ratio),
                );
                stats.insert("higher_lows".to_string(), json!(higher_lows(completed)));
                stats.insert(
                    "close_above_ema20".to_string(),
                    ema(&closes, RECLAIM_EMA_BARS).map_or(Value::Null, |average| {
                        Value::Bool(
                            completed
                                .last()
                                .is_some_and(|candle| candle.close > average),
                        )
                    }),
                );
            }
            if tf == "15m" {
                stats.insert(
                    "reclaim_confirmed".to_string(),
                    json!(reclaim_reading(candles, now_ms, gate).confirmed),
                );
            }
            if tf == "1h" {
                stats.insert(
                    "range_pos".to_string(),
                    range_position(crate::market::indicators::range_window(completed))
                        .and_then(|value| value.to_f64())
                        .map_or(Value::Null, |value| json!(value)),
                );
                stats.insert(
                    "range_position_bars".to_string(),
                    json!(crate::market::indicators::RANGE_POSITION_BARS),
                );
                stats.insert("lower_lows".to_string(), json!(lower_lows(completed)));
                stats.insert(
                    "breakdown_confirmed".to_string(),
                    json!(breakdown_confirmed(completed, gate)),
                );
            }
            Value::Object(stats)
        }
    };

    json!({
        "coin": coin,
        "tf": tf,
        "n": n,
        "bars": bars,
        "stats": stats,
    })
}

async fn call_inner(
    name: ToolName,
    args: Value,
    ctx: &ToolCtx<'_>,
) -> Result<ToolOutput, ToolError> {
    if ctx.worker && name.is_write() {
        return Err(ToolError::new(
            ToolErrorCode::ReadOnly,
            format!("worker may not call {name:?}"),
        ));
    }

    match name {
        ToolName::Market => {
            let market = ctx
                .market
                .ok_or_else(|| ToolError::new(ToolErrorCode::NotAvailable, "no market feed"))?;
            let coin =
                crate::agent::symbol::resolve_coin(ctx.market, &str_arg(&args, "coin")?).await?;
            let tf = args.get("tf").and_then(Value::as_str).unwrap_or("15m");
            let n = args.get("n").and_then(Value::as_u64).unwrap_or(50) as usize;
            // One window for every range reading: the tool may show `n` bars,
            // but the range it reports is the gate's 50-bar one, so the two
            // numbers cannot disagree.
            let fetch = n.max(crate::market::indicators::RANGE_POSITION_BARS);
            let candles = market
                .candles(&coin, tf, fetch)
                .await
                .map_err(|e| ToolError::new(ToolErrorCode::Internal, e.to_string()))?;
            if let Some(archive) = ctx.archive {
                archive.append_market(
                    "candles",
                    &json!({"coin": coin, "tf": tf, "n": fetch, "candles": &candles}),
                );
            }
            Ok(ToolOutput(market_payload(
                &coin, tf, n, &candles, ctx.now_ms, &ctx.gate,
            )))
        }
        ToolName::Funding => {
            let market = ctx
                .market
                .ok_or_else(|| ToolError::new(ToolErrorCode::NotAvailable, "no market feed"))?;
            let coin =
                crate::agent::symbol::resolve_coin(ctx.market, &str_arg(&args, "coin")?).await?;
            let funding = market
                .funding(&coin)
                .await
                .map_err(|e| ToolError::new(ToolErrorCode::Internal, e.to_string()))?;
            if let Some(archive) = ctx.archive {
                archive.append_market("funding", &json!({"coin": coin, "funding": funding}));
            }
            Ok(ToolOutput(json!(funding)))
        }
        ToolName::OpenInterest => {
            let market = ctx
                .market
                .ok_or_else(|| ToolError::new(ToolErrorCode::NotAvailable, "no market feed"))?;
            let coin =
                crate::agent::symbol::resolve_coin(ctx.market, &str_arg(&args, "coin")?).await?;
            let oi = market
                .open_interest(&coin)
                .await
                .map_err(|e| ToolError::new(ToolErrorCode::Internal, e.to_string()))?;
            if let Some(archive) = ctx.archive {
                archive.append_market("open-interest", &json!({"coin": coin, "oi": oi}));
            }
            Ok(ToolOutput(json!(oi)))
        }
        ToolName::Universe => {
            let market = ctx
                .market
                .ok_or_else(|| ToolError::new(ToolErrorCode::NotAvailable, "no market feed"))?;
            let mut instruments = market
                .instruments()
                .await
                .map_err(|e| ToolError::new(ToolErrorCode::Internal, e.to_string()))?;
            instruments.retain(crate::agent::runtime::is_tradeable_usdt_coin);
            if ctx.universe_max > 0 {
                // Rank by 24h quote volume, the same ordering the auto-watchlist
                // uses. `exchangeInfo` order is venue-internal, not the liquid
                // set: truncating it hides the high-volume movers.
                let volumes = market.quote_volumes().await.unwrap_or_default();
                if volumes.is_empty() {
                    // A provider that cannot supply volumes keeps the old order.
                    instruments.truncate(ctx.universe_max);
                } else {
                    let ranked = crate::agent::runtime::top_by_volume(
                        &instruments,
                        &volumes,
                        ctx.universe_max,
                    );
                    let by_symbol: HashMap<_, _> = instruments
                        .drain(..)
                        .map(|instrument| (instrument.symbol.clone(), instrument))
                        .collect();
                    instruments = ranked
                        .into_iter()
                        .filter_map(|symbol| by_symbol.get(&symbol).cloned())
                        .collect();
                }
            }
            if let Some(archive) = ctx.archive {
                archive.append_market("instruments", &json!({"instruments": &instruments}));
            }
            Ok(ToolOutput(json!(instruments)))
        }
        ToolName::Positions => Ok(ToolOutput(json!(crate::agent::position_view::view_all(
            ctx.ledger, ctx.marks
        )))),
        ToolName::Equity => Ok(ToolOutput(json!(ctx.ledger.equity(ctx.marks)))),
        ToolName::History | ToolName::JournalRead => {
            let n = args.get("n").and_then(Value::as_u64).unwrap_or(20) as usize;
            let entries = ctx
                .memory
                .recent_journal(n, None)
                .map_err(|e| ToolError::new(ToolErrorCode::Internal, e.to_string()))?;
            Ok(ToolOutput(json!(entries)))
        }
        ToolName::JournalWrite | ToolName::LessonWrite => {
            let text = str_arg(&args, "text")?;
            let coin = args.get("coin").and_then(Value::as_str);
            let kind = if name == ToolName::LessonWrite {
                "lesson"
            } else {
                "thought"
            };
            let id = ctx
                .memory
                .append_journal(kind, coin, &text, "", None)
                .map_err(|e| ToolError::new(ToolErrorCode::Internal, e.to_string()))?;
            Ok(ToolOutput(json!({ "id": id })))
        }
        ToolName::Indicators => {
            let market = ctx
                .market
                .ok_or_else(|| ToolError::new(ToolErrorCode::NotAvailable, "no market feed"))?;
            let coin =
                crate::agent::symbol::resolve_coin(ctx.market, &str_arg(&args, "coin")?).await?;
            let tf = args.get("tf").and_then(Value::as_str).unwrap_or("15m");
            let candles = market
                .candles(&coin, tf, 200)
                .await
                .map_err(|e| ToolError::new(ToolErrorCode::Internal, e.to_string()))?;
            // The trend horizon is always 1h: a 15m 1xATR stop leaves too
            // little room for the round trip. Setup stays on the caller's tf.
            // A failed 1h fetch degrades the trend and slope to null rather
            // than failing the whole tool: the setup numbers are still real.
            let candles_1h = if tf == "1h" {
                Some(candles.clone())
            } else {
                market.candles(&coin, "1h", 200).await.ok()
            };
            let trend = match (&ctx.trend_cal, candles_1h.as_deref()) {
                (Some(cache), Some(candles_1h)) => cache
                    .get(market, &coin, "1h", TREND_TARGET_BARS)
                    .await
                    .and_then(|cal| crate::market::indicators::trend(candles_1h, cal)),
                _ => None,
            };
            Ok(ToolOutput(indicator_payload(
                &candles,
                candles_1h.as_deref(),
                trend.as_ref(),
                tf,
            )))
        }
        ToolName::News => {
            let topic = args
                .get("coin")
                .and_then(Value::as_str)
                .unwrap_or("macro")
                .to_string();
            let Some(news) = ctx.news else {
                return Ok(ToolOutput(json!({
                    "items": [],
                    "note": "no news provider configured",
                })));
            };
            let items = news.headlines().await;
            let response = if topic == "macro" {
                let text = items
                    .iter()
                    .map(|h| h.title.as_str())
                    .collect::<Vec<_>>()
                    .join(" ");
                // Both sides of the direction are named: a noul that asks
                // whether the feed is "bullish" and names no options is the
                // documented shape that can answer no for every state.
                let (yes, no) = crate::agent::labels::macro_direction_criteria();
                let asks = [NoulAsk::noul(
                    "macro",
                    "Is the overall sentiment of these crypto headlines bullish?",
                )
                .with_criteria(yes, no)];
                let (sentiment, source) = match ctx.judge {
                    Some(judge) if !text.is_empty() => match judge.nouls(&text, &asks).await {
                        Ok(answers) => match answers.get("macro").copied() {
                            Some(p) => (p, "jev"),
                            None => (crate::market::rss_news::score_headlines(&text), "keyword"),
                        },
                        Err(_) => (crate::market::rss_news::score_headlines(&text), "keyword"),
                    },
                    _ => (crate::market::rss_news::score_headlines(&text), "keyword"),
                };
                json!({
                    "topic": "macro",
                    "items": &items,
                    "sentiment": sentiment,
                    "source": source,
                })
            } else {
                let reading = news.reading(std::slice::from_ref(&topic)).await;
                // The deterministic mention histogram for this coin, before
                // the judge replaces the reading. It is the only count the
                // code owns: the judge's relevance set is 0 or 1 titles at
                // its 0.5 threshold and cannot serve as a count.
                let histogram = reading
                    .get(&topic)
                    .map(|reading| reading.mentions.clone())
                    .unwrap_or_default();
                // The flow channel votes per coin, and the deterministic
                // reading is one macro number copied to every coin. The
                // judge reads the news FOR THIS COIN. A judge failure falls
                // back to the deterministic reading, which says so.
                //
                // `items` is what the brain reads back. Returning the whole
                // macro feed here made a per-coin call carry every other
                // coin's headlines, which is not evidence this channel
                // scored.
                let candidates = crate::market::rss_news::candidate_headlines(&items, &topic);
                let (reading, source) = match ctx.judge {
                    Some(judge) => {
                        match crate::agent::perception::judge_news(judge, &topic, &candidates).await
                        {
                            Some(judgement) => {
                                let mut reading = reading;
                                reading.insert(
                                    topic.clone(),
                                    crate::market::rss_news::NewsReading {
                                        mentions: histogram.clone(),
                                        sentiment: Some(judgement.sentiment),
                                        coin: Some(topic.clone()),
                                        source: Some("jev".into()),
                                    },
                                );
                                (reading, "jev")
                            }
                            None => (reading, "keyword"),
                        }
                    }
                    None => (reading, "keyword"),
                };
                let count: u32 = histogram.iter().sum();
                json!({
                    "topic": &topic,
                    "items": &candidates,
                    "reading": &reading,
                    "coin": &topic,
                    "source": source,
                    "mentions": count,
                })
            };
            if let Some(archive) = ctx.archive {
                archive.append_market("news", &response);
            }
            Ok(ToolOutput(response))
        }
        ToolName::PlaybookWrite => {
            let body = str_arg(&args, "body")?;
            if let Err(reasons) = crate::agent::playbook::validate_playbook_body(&body) {
                return Err(ToolError::new(ToolErrorCode::BadArgs, reasons.join("; ")));
            }
            let reason = args
                .get("reason")
                .and_then(Value::as_str)
                .unwrap_or("queen proposal");
            let evidence: Vec<String> = args
                .get("evidence")
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .filter_map(Value::as_str)
                        .map(ToString::to_string)
                        .collect()
                })
                .unwrap_or_default();
            let version = crate::agent::evolution::propose_playbook_edit(
                ctx.memory, &body, reason, &evidence,
            )
            .map_err(|e| ToolError::new(ToolErrorCode::Internal, e.to_string()))?;
            // A Queen proposal always shadows. The tool stores it inactive;
            // activation is the owner's call after the A/B window.
            let active = false;
            if let Some(archive) = ctx.archive {
                archive.write_text(&format!("playbook/v{version}.md"), &body);
            }
            Ok(ToolOutput(json!({ "version": version, "active": active })))
        }
        ToolName::Calibration => {
            // The record the Queen is judged on is live plus paper's weighted
            // prior. Reporting the live rows alone told the self-review worker
            // "n=4" while every decision was being scored on 12.1.
            let pool = ctx
                .memory
                .pooled_calibration()
                .map_err(|e| ToolError::new(ToolErrorCode::Internal, e.to_string()))?;
            let buckets = ctx
                .memory
                .calibration_buckets(ctx.memory.mode(), 50)
                .map_err(|e| ToolError::new(ToolErrorCode::Internal, e.to_string()))?;
            let paper_buckets = if pool.paper_samples > 0 {
                ctx.memory
                    .calibration_buckets("paper", 50)
                    .unwrap_or_default()
            } else {
                Vec::new()
            };
            Ok(ToolOutput(json!({
                // `samples` stays a whole number for consumers that count
                // rows; `effective_samples` carries the fractional weight.
                "samples": pool.effective_samples.round() as i64,
                "effective_samples": pool.effective_samples,
                "mean_brier": pool.effective_brier,
                "live_samples": pool.live_samples,
                "live_mean_brier": pool.live_brier,
                "paper_samples": pool.paper_samples,
                "paper_mean_brier": pool.paper_brier,
                "paper_weight": ctx.memory.paper_weight(),
                "buckets": buckets,
                "paper_buckets": paper_buckets,
            })))
        }
        ToolName::SpawnWorker => {
            let service = ctx
                .workers
                .ok_or_else(|| ToolError::new(ToolErrorCode::NotAvailable, "no worker service"))?;
            if let Some(counter) = ctx.spawned {
                // `try_update` on newer compilers; `fetch_update` is the 1.85 name.
                #[allow(deprecated)]
                let admitted = counter
                    .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
                        (n < ctx.max_workers).then_some(n + 1)
                    })
                    .is_ok();
                if !admitted {
                    return Err(ToolError::new(
                        ToolErrorCode::WorkerCap,
                        "worker_cap: per-decision worker budget exhausted",
                    ));
                }
            }
            let requested: Vec<ToolName> = args
                .get("tools")
                .and_then(Value::as_array)
                .map(|tools| {
                    tools
                        .iter()
                        .filter_map(Value::as_str)
                        .filter_map(ToolName::parse)
                        .filter(|tool| !tool.is_write())
                        .collect()
                })
                .unwrap_or_default();
            let mut tools: Vec<ToolName> = Vec::new();
            for tool in requested {
                if !tools.contains(&tool) {
                    tools.push(tool);
                }
            }
            if tools.is_empty() {
                tools = worker_default_tools();
            }
            let spec = WorkerSpec {
                name: str_arg(&args, "name")?,
                question: str_arg(&args, "question")?,
                tools,
                budget_tokens: args
                    .get("budgetTokens")
                    .and_then(Value::as_u64)
                    .map_or(0, |n| u32::try_from(n).unwrap_or(u32::MAX)),
                deadline_ms: args.get("deadlineMs").and_then(Value::as_u64).unwrap_or(0),
                coin: args
                    .get("coin")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
            };
            announce_spawn(ctx, &spec);
            let memo = service.spawn(spec.clone(), ctx).await;
            let memo_id = record_memo(ctx, &spec, &memo);
            Ok(ToolOutput(json!({ "memo": memo, "memo_id": memo_id })))
        }
        ToolName::Order => {
            // Orders are not a model tool. The Queen returns `actions` and the
            // engine runs them through check_decision + physical_validate; a
            // model-reachable order path would bypass both, and the executor
            // in this context is the live one. The name is kept so a
            // hallucinated call gets an explicit refusal rather than an
            // "unknown tool" that invites a retry.
            Err(ToolError::new(
                ToolErrorCode::NotAvailable,
                "orders are not a model tool; return an action instead",
            ))
        }
    }
}

fn str_arg(args: &Value, key: &str) -> Result<String, ToolError> {
    args.get(key)
        .and_then(Value::as_str)
        .map(ToString::to_string)
        .ok_or_else(|| ToolError::new(ToolErrorCode::BadArgs, format!("missing string arg: {key}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::exchange::types::Candle;
    use crate::market::indicators::TrendReading;
    use rust_decimal::prelude::FromPrimitive;

    /// Deterministic LCG walk, same generator as the indicator tests.
    fn walk(n: usize, vol: f64, seed: u64) -> Vec<Candle> {
        let mut state = seed;
        let mut price = 100_000.0_f64;
        let mut out = Vec::with_capacity(n);
        for index in 0..n {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            let uniform = ((state >> 11) as f64) / ((1u64 << 53) as f64);
            let normal = (uniform - 0.5) * 3.464_101_616_137_663;
            price *= (vol * normal).exp();
            let decimal = Decimal::from_f64(price).unwrap();
            out.push(Candle {
                open_time: i64::try_from(index).unwrap_or(i64::MAX),
                open: decimal,
                high: decimal,
                low: decimal,
                close: decimal,
                volume: Decimal::ZERO,
                quote_volume: Decimal::ZERO,
                taker_buy_quote_volume: Decimal::ZERO,
            });
        }
        out
    }

    fn reading() -> TrendReading {
        TrendReading {
            level: Decimal::from(100_000),
            velocity_pct: 0.1,
            velocity_z: 1.5,
            unc_pct: 0.4,
            nis_mean: 0.9,
        }
    }

    fn flat(price: f64, n: usize) -> Vec<Candle> {
        (0..n)
            .map(|i| {
                let d = Decimal::from_f64(price).unwrap();
                Candle {
                    open_time: i64::try_from(i).unwrap_or(i64::MAX),
                    open: d,
                    high: d,
                    low: d,
                    close: d,
                    volume: Decimal::ZERO,
                    quote_volume: Decimal::ZERO,
                    taker_buy_quote_volume: Decimal::ZERO,
                }
            })
            .collect()
    }

    #[test]
    fn no_calibration_emits_a_null_trend() {
        let payload = indicator_payload(
            &walk(200, 0.006, 3),
            Some(&walk(200, 0.006, 4)),
            None,
            "15m",
        );
        assert!(payload["trend"].is_null(), "trend={}", payload["trend"]);
        assert_eq!(payload["trend_misfit"], json!(false));
        assert!(payload["ema20_slope_pct"].is_string());
        assert!(payload["close_vs_ema_pct"].is_string());
        assert!(payload["range_position"].is_string());
        assert!(payload["atr_pct"].is_string());
    }

    #[test]
    fn a_reading_is_emitted_with_its_target() {
        let payload = indicator_payload(
            &walk(200, 0.006, 3),
            Some(&walk(200, 0.006, 4)),
            Some(&reading()),
            "15m",
        );
        assert_eq!(payload["trend"]["level"], "100000");
        assert_eq!(payload["trend"]["target_bars"], json!(20.0));
        assert_eq!(payload["trend"]["velocity_z"], json!(1.5));
        assert_eq!(payload["trend_misfit"], json!(false));
    }

    #[test]
    fn a_reading_at_the_nis_limit_is_not_gated() {
        let mut at_limit = reading();
        at_limit.nis_mean = 4.0;
        let payload = indicator_payload(
            &walk(200, 0.006, 3),
            Some(&walk(200, 0.006, 4)),
            Some(&at_limit),
            "15m",
        );
        assert!(!payload["trend"].is_null(), "trend={}", payload["trend"]);
        assert_eq!(payload["trend_misfit"], json!(false));
    }

    #[test]
    fn a_misfit_reading_is_nulled_and_flagged() {
        let mut hot = reading();
        hot.nis_mean = 4.01;
        let payload = indicator_payload(
            &walk(200, 0.006, 3),
            Some(&walk(200, 0.006, 4)),
            Some(&hot),
            "15m",
        );
        assert!(payload["trend"].is_null(), "trend={}", payload["trend"]);
        assert!(payload["ema20_slope_pct"].is_string());
        assert_eq!(payload["trend_misfit"], json!(true));
    }

    #[test]
    fn a_non_finite_nis_is_gated() {
        for nis in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let mut bad = reading();
            bad.nis_mean = nis;
            let payload = indicator_payload(
                &walk(200, 0.006, 3),
                Some(&walk(200, 0.006, 4)),
                Some(&bad),
                "15m",
            );
            assert!(payload["trend"].is_null(), "nis={nis}");
            assert_eq!(payload["trend_misfit"], json!(true), "nis={nis}");
        }
    }

    #[test]
    fn a_total_feed_failure_is_absent_not_misfit() {
        let payload = indicator_payload(&walk(200, 0.006, 3), None, None, "15m");
        assert!(payload["trend"].is_null(), "trend={}", payload["trend"]);
        assert!(payload["ema20_slope_pct"].is_null());
        assert_eq!(payload["trend_misfit"], json!(false));
    }

    #[test]
    fn every_range_reading_uses_the_gate_window() {
        let candles = walk(200, 0.006, 3);
        let ind = indicator_payload(&candles, Some(&candles), None, "1h");
        let mkt = market_payload(
            "BTCUSDT",
            "1h",
            20,
            &candles,
            10_000_000,
            &GateParams::default(),
        );
        let expected = crate::market::indicators::range_position(&candles[150..])
            .expect("a range in the window");
        assert_eq!(ind["range_position"], json!(expected.to_string()));
        assert_eq!(ind["range_position_bars"], json!(50));
        assert_eq!(
            mkt["stats"]["range_pos"],
            json!(expected.to_f64().expect("finite"))
        );
        assert_eq!(mkt["stats"]["range_position_bars"], json!(50));
        assert_eq!(mkt["bars"].as_array().map(Vec::len), Some(20));
    }

    #[test]
    fn the_slope_comes_from_the_one_hour_series() {
        // A flat 1h series has exactly zero slope; the 15m walk does not.
        let payload = indicator_payload(
            &walk(200, 0.006, 3),
            Some(&flat(100_000.0, 200)),
            None,
            "15m",
        );
        assert_eq!(payload["ema20_slope_pct"], "0");
    }

    struct FailingOneHour;

    #[async_trait::async_trait]
    impl MarketApi for FailingOneHour {
        async fn candles(
            &self,
            _symbol: &str,
            interval: &str,
            _limit: usize,
        ) -> Result<Vec<Candle>, crate::exchange::types::ExchangeError> {
            if interval == "1h" {
                return Err(crate::exchange::types::ExchangeError::Other(
                    "1h feed down".into(),
                ));
            }
            Ok(walk(200, 0.006, 5))
        }

        async fn instruments(
            &self,
        ) -> Result<Vec<crate::exchange::types::Instrument>, crate::exchange::types::ExchangeError>
        {
            Err(crate::exchange::types::ExchangeError::Other(
                "unused".into(),
            ))
        }

        async fn funding(
            &self,
            _symbol: &str,
        ) -> Result<crate::exchange::types::Funding, crate::exchange::types::ExchangeError>
        {
            Err(crate::exchange::types::ExchangeError::Other(
                "unused".into(),
            ))
        }

        async fn open_interest(
            &self,
            _symbol: &str,
        ) -> Result<Decimal, crate::exchange::types::ExchangeError> {
            Err(crate::exchange::types::ExchangeError::Other(
                "unused".into(),
            ))
        }

        async fn ticker(
            &self,
            _symbol: &str,
        ) -> Result<crate::exchange::types::Ticker, crate::exchange::types::ExchangeError> {
            Err(crate::exchange::types::ExchangeError::Other(
                "unused".into(),
            ))
        }
    }

    #[tokio::test]
    async fn a_failed_one_hour_fetch_keeps_the_setup_numbers() {
        let memory = Memory::in_memory().unwrap();
        let ledger = Ledger::default();
        let marks = HashMap::new();
        let cache = crate::market::trend_cal::TrendCalCache::new();
        let ctx = ToolCtx {
            memory: &memory,
            trend_cal: Some(&cache),
            market: Some(&FailingOneHour),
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
            gate: crate::agent::levels::GateParams::default(),
            now_ms: 0,
        };
        let out = call(ToolName::Indicators, json!({"coin": "BTCUSDT"}), &ctx)
            .await
            .expect("a 1h feed failure must not kill the setup numbers");
        assert!(out.0["trend"].is_null());
        assert!(out.0["rsi14"].is_string());
    }

    /// The self-review worker reads this tool. Reporting the live rows alone
    /// made it say "n=4" while every decision was scored on the pooled 12.1.
    #[tokio::test]
    async fn the_calibration_tool_reports_the_pooled_record() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("memory.sqlite");
        let memory = Memory::open_with_mode(&path, "live")
            .unwrap()
            .with_paper_weight(0.3);
        let paper = Memory::open_with_mode(&path, "paper").unwrap();
        for _ in 0..4 {
            memory.append_calibration(0.6, 0.25, 0.29).unwrap();
        }
        for _ in 0..27 {
            paper.append_calibration(0.5, 1.0, 0.2718).unwrap();
        }
        let ledger = Ledger::default();
        let marks = HashMap::new();
        let ctx = ToolCtx {
            memory: &memory,
            trend_cal: None,
            market: None,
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
            gate: crate::agent::levels::GateParams::default(),
            now_ms: 0,
        };

        let out = call(ToolName::Calibration, json!({}), &ctx)
            .await
            .expect("the calibration tool");

        assert_eq!(out.0["live_samples"], json!(4));
        assert_eq!(out.0["paper_samples"], json!(27));
        assert_eq!(out.0["samples"], json!(12));
        let effective = out.0["effective_samples"].as_f64().unwrap();
        assert!(
            (effective - 12.1).abs() < 1e-9,
            "effective samples {effective}"
        );
        let brier = out.0["mean_brier"].as_f64().unwrap();
        assert!((brier - 0.277_81).abs() < 1e-4, "pooled brier {brier}");
    }

    fn inst(symbol: &str) -> crate::exchange::types::Instrument {
        crate::exchange::types::Instrument {
            symbol: symbol.to_string(),
            min_notional: Decimal::from(5),
            lot_size: Decimal::ONE,
            tick_size: Decimal::new(1, 2),
            underlying_type: "COIN".to_string(),
            status: "TRADING".to_string(),
            quote_asset: "USDT".to_string(),
        }
    }

    /// Records which symbols the read tools ask the venue for, and can fail
    /// the instruments fetch to exercise the fail-open path.
    struct SymbolMarket {
        funding_calls: std::sync::Mutex<Vec<String>>,
        candles_calls: std::sync::atomic::AtomicUsize,
        fail_instruments: bool,
    }

    #[async_trait::async_trait]
    impl MarketApi for SymbolMarket {
        async fn candles(
            &self,
            _symbol: &str,
            _interval: &str,
            _limit: usize,
        ) -> Result<Vec<Candle>, crate::exchange::types::ExchangeError> {
            self.candles_calls
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(walk(200, 0.006, 5))
        }

        async fn instruments(
            &self,
        ) -> Result<Vec<crate::exchange::types::Instrument>, crate::exchange::types::ExchangeError>
        {
            if self.fail_instruments {
                return Err(crate::exchange::types::ExchangeError::Other(
                    "exchangeInfo unavailable".into(),
                ));
            }
            Ok(vec![inst("BTCUSDT"), inst("ETHUSDT"), inst("1000PEPEUSDT")])
        }

        async fn funding(
            &self,
            symbol: &str,
        ) -> Result<crate::exchange::types::Funding, crate::exchange::types::ExchangeError>
        {
            self.funding_calls.lock().unwrap().push(symbol.to_string());
            Ok(crate::exchange::types::Funding {
                rate: Decimal::ZERO,
            })
        }

        async fn open_interest(
            &self,
            _symbol: &str,
        ) -> Result<Decimal, crate::exchange::types::ExchangeError> {
            Ok(Decimal::from(1))
        }

        async fn ticker(
            &self,
            _symbol: &str,
        ) -> Result<crate::exchange::types::Ticker, crate::exchange::types::ExchangeError> {
            Err(crate::exchange::types::ExchangeError::Other(
                "unused".into(),
            ))
        }
    }

    fn symbol_ctx<'a>(
        market: &'a SymbolMarket,
        memory: &'a Memory,
        ledger: &'a Ledger,
        marks: &'a HashMap<String, Decimal>,
    ) -> ToolCtx<'a> {
        ToolCtx {
            memory,
            trend_cal: None,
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
            gate: crate::agent::levels::GateParams::default(),
            now_ms: 0,
        }
    }

    #[tokio::test]
    async fn funding_normalizes_case_and_whitespace() {
        let memory = Memory::in_memory().unwrap();
        let ledger = Ledger::default();
        let marks = HashMap::new();
        let market = SymbolMarket {
            funding_calls: std::sync::Mutex::new(Vec::new()),
            candles_calls: std::sync::atomic::AtomicUsize::new(0),
            fail_instruments: false,
        };
        let ctx = symbol_ctx(&market, &memory, &ledger, &marks);
        let out = call(ToolName::Funding, json!({"coin": "  ethusdt\n"}), &ctx)
            .await
            .expect("normalized symbol must reach the venue");
        assert_eq!(out.0["rate"], json!("0"));
        assert_eq!(market.funding_calls.lock().unwrap().as_slice(), ["ETHUSDT"]);
    }

    #[tokio::test]
    async fn unknown_symbol_suggests_closest_match() {
        let memory = Memory::in_memory().unwrap();
        let ledger = Ledger::default();
        let marks = HashMap::new();
        let market = SymbolMarket {
            funding_calls: std::sync::Mutex::new(Vec::new()),
            candles_calls: std::sync::atomic::AtomicUsize::new(0),
            fail_instruments: false,
        };
        let ctx = symbol_ctx(&market, &memory, &ledger, &marks);
        let err = call(ToolName::Funding, json!({"coin": "BTCUSMA"}), &ctx)
            .await
            .expect_err("a typo must not reach the venue");
        assert_eq!(err.code, ToolErrorCode::BadArgs);
        assert!(err.message.contains("BTCUSDT"), "{}", err.message);
        assert!(market.funding_calls.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn short_prefix_suggests_full_symbol() {
        let memory = Memory::in_memory().unwrap();
        let ledger = Ledger::default();
        let marks = HashMap::new();
        let market = SymbolMarket {
            funding_calls: std::sync::Mutex::new(Vec::new()),
            candles_calls: std::sync::atomic::AtomicUsize::new(0),
            fail_instruments: false,
        };
        let ctx = symbol_ctx(&market, &memory, &ledger, &marks);
        let err = call(ToolName::OpenInterest, json!({"coin": "ETH"}), &ctx)
            .await
            .expect_err("a bare base asset must not reach the venue");
        assert_eq!(err.code, ToolErrorCode::BadArgs);
        assert!(err.message.contains("ETHUSDT"), "{}", err.message);
    }

    #[tokio::test]
    async fn instruments_fetch_failure_fails_open() {
        let memory = Memory::in_memory().unwrap();
        let ledger = Ledger::default();
        let marks = HashMap::new();
        let market = SymbolMarket {
            funding_calls: std::sync::Mutex::new(Vec::new()),
            candles_calls: std::sync::atomic::AtomicUsize::new(0),
            fail_instruments: true,
        };
        let ctx = symbol_ctx(&market, &memory, &ledger, &marks);
        let out = call(ToolName::Funding, json!({"coin": "WHATEVERUSDT"}), &ctx)
            .await
            .expect("an unavailable instrument list must not block the call");
        assert_eq!(out.0["rate"], json!("0"));
        assert_eq!(
            market.funding_calls.lock().unwrap().as_slice(),
            ["WHATEVERUSDT"]
        );
    }

    #[tokio::test]
    async fn market_tool_rejects_unknown_symbol_before_fetching_candles() {
        let memory = Memory::in_memory().unwrap();
        let ledger = Ledger::default();
        let marks = HashMap::new();
        let market = SymbolMarket {
            funding_calls: std::sync::Mutex::new(Vec::new()),
            candles_calls: std::sync::atomic::AtomicUsize::new(0),
            fail_instruments: false,
        };
        let ctx = symbol_ctx(&market, &memory, &ledger, &marks);
        let err = call(ToolName::Market, json!({"coin": "BTCUSMA"}), &ctx)
            .await
            .expect_err("a typo must not reach the candle feed");
        assert_eq!(err.code, ToolErrorCode::BadArgs);
        assert_eq!(
            market
                .candles_calls
                .load(std::sync::atomic::Ordering::SeqCst),
            0
        );
    }
}
