use std::collections::HashMap;

use rust_decimal::Decimal;
use rust_decimal::prelude::ToPrimitive;
use serde_json::{Value, json};

use crate::agent::levels::{GateParams, RECLAIM_EMA_BARS, breakdown_confirmed, reclaim_reading};
use crate::agent::memory::Memory;
use crate::agent::perception::Judge;
use crate::agent::playbook_review::{higher_lows, lower_lows, volume_ratio_with};
use crate::archive::Archive;
use crate::events::EventBus;
use crate::exchange::types::{Candle, Executor, MarketApi};
use crate::ledger::Ledger;
use crate::market::candles::{completed_bars_with, interval_ms};
use crate::market::indicators::{
    NIS_MISFIT_MAX, TREND_TARGET_BARS, TrendReading, ema, range_position,
};
use crate::market::rss_news::NewsApi;

/// How many macro headlines the Queen is shown. The count of the rest is
/// carried in `item_count`; the judge still scores the first 40.
const MACRO_HEADLINES: usize = 8;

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
            Self::Order => "order",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Self::Market => "OHLCV candles for one perpetual, with completed-bar gate stats.",
            Self::Indicators => {
                "SMA20, EMA20, EMA10/EMA30 (completed bars) with the cross age, RSI14 and ATR14 \
                 for one symbol."
            }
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
                    "body": { "type": "string", "description": "Full Markdown body; must start with the `---` block holding selection.volume_bars and selection.volume_ratio." },
                    "reason": { "type": "string" },
                    "evidence": { "type": "array", "items": { "type": "string" } }
                },
                "required": ["body"]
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
    BadArgs,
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
    pub news: Option<&'a dyn NewsApi>,
    pub archive: Option<&'a Archive>,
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

/// One timeframe's entry trigger, read from completed bars.
///
/// A short history, an unknown timeframe, or an unreadable series is `None`:
/// the trigger is unknown, never a default pair.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Trigger {
    /// `ema10` above `ema30` on the newest completed bar.
    pub up: bool,
    /// Completed bars since the pair last crossed; `None` when the window
    /// holds no cross.
    pub cross_age: Option<usize>,
    /// ATR14 as a share of the last close, in percent.
    pub atr_pct: Option<f64>,
}

/// The reading name and keys the structure pass writes and the card reads.
///
/// One spelling on both sides: a rename that misses one leaves the card
/// silently `?`, which is the failure these constants exist to prevent.
pub const TRIGGER_READING: &str = "trigger";
pub const TRIGGER_1M_PAIR: &str = "pair_1m";
pub const TRIGGER_1M_AGE: &str = "cross_age_1m";
pub const TRIGGER_1M_ATR: &str = "atr_1m_pct";
pub const TRIGGER_5M_PAIR: &str = "pair_5m";
pub const TRIGGER_5M_AGE: &str = "cross_age_5m";
pub const TRIGGER_5M_ATR: &str = "atr_5m_pct";

/// Read the 1m/5m trigger the playbook times an entry with.
///
/// This is the same arithmetic the `indicators` payload carries, extracted so
/// the card can show it for every coin without a tool call. It reads completed
/// bars only, on the caller's clock.
#[must_use]
pub fn trigger_from(candles: &[Candle], tf: &str, now_ms: i64) -> Option<Trigger> {
    let bar_ms = interval_ms(tf)?;
    let completed = completed_bars_with(candles, now_ms, bar_ms);
    let closes: Vec<Decimal> = completed.iter().map(|c| c.close).collect();
    let fast = crate::market::indicators::ema_path(&closes, 10)?;
    let slow = crate::market::indicators::ema_path(&closes, 30)?;
    let up = *fast.last()? > *slow.last()?;
    let cross_age = crate::market::indicators::cross_age(&fast, &slow);
    let last = closes.last().copied()?;
    let atr = crate::market::indicators::atr(completed, 14);
    // ATR as a share of price, not a change: `pct_change` would subtract the
    // price and report a near -100% reading.
    let atr_pct = (!last.is_zero())
        .then(|| atr / last * Decimal::from(100))
        .and_then(|value| value.to_f64());
    Some(Trigger {
        up,
        cross_age,
        atr_pct,
    })
}

/// The `Indicators` result. Pure so the JSON contract is testable without a
/// `ToolCtx`: a missing calibration must be `null`, never zeros or NaN.
/// A decimal as short as it can be without losing a reading.
///
/// Traced payloads carried `"ema20":"58847.553729750434267355016897"` — 28
/// decimals of a number no stop, size or gate reads — and every one of those
/// bytes was billed again on each step of the same turn. Eight significant
/// figures keeps a price to its tick and a percentage to 0.0000001%;
/// `normalize` drops the trailing zeros the exchange pads a bar's volume with.
fn brief(value: Decimal) -> String {
    value.round_sf(8).unwrap_or(value).normalize().to_string()
}

fn indicator_payload(
    candles: &[Candle],
    candles_1h: Option<&[Candle]>,
    trend: Option<&TrendReading>,
    tf: &str,
    now_ms: i64,
) -> Value {
    let closes: Vec<Decimal> = candles.iter().map(|c| c.close).collect();
    let last = closes.last().copied().unwrap_or(Decimal::ZERO);
    let ema20 = crate::market::indicators::ema(&closes, 20);
    // The playbook's entry trigger is a 1m EMA(10/30) cross inside the last
    // five *completed* bars, and the venue's in-progress bar is in `candles`.
    // Read the pair on the completed window only, so the answer does not move
    // with a half-formed bar the gate never saw.
    // The pair and the ATR read the same completed window the card does; an
    // ATR over the in-progress bar would make the tool and the card disagree.
    let completed = interval_ms(tf).map(|bar_ms| completed_bars_with(candles, now_ms, bar_ms));
    let completed_closes: Vec<Decimal> = completed
        .map(|bars| bars.iter().map(|candle| candle.close).collect())
        .unwrap_or_default();
    let ema10 = crate::market::indicators::ema(&completed_closes, 10);
    let ema30 = crate::market::indicators::ema(&completed_closes, 30);
    let ema_cross_age_bars = match (
        crate::market::indicators::ema_path(&completed_closes, 10),
        crate::market::indicators::ema_path(&completed_closes, 30),
    ) {
        (Some(fast), Some(slow)) => crate::market::indicators::cross_age(&fast, &slow),
        _ => None,
    };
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
    let atr_bars = completed.unwrap_or(candles);
    let atr14 = crate::market::indicators::atr(atr_bars, 14);
    // ATR as a share of price, not a change: `pct_change(atr, price)` would
    // subtract the price and report a near -100% reading. The denominator is
    // the completed close, so this matches the card's trigger reading.
    let atr_close = atr_bars.last().map_or(last, |candle| candle.close);
    let atr_pct = (!atr_close.is_zero()).then(|| atr14 / atr_close * Decimal::from(100));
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
        "close": brief(last),
        "close_1h": candles_1h.map(|_| brief(last_1h)),
        "sma20": crate::market::indicators::sma(&closes, 20).map(brief),
        "ema20": ema20.map(brief),
        // The entry trigger, on completed bars. `ema20` above is the legacy
        // series-inclusive reading the slope block already carried; these three
        // answer the playbook's question directly so a decision never depends on
        // recomputing a pair from a candle array that compaction may shorten.
        "ema10": ema10.map(brief),
        "ema30": ema30.map(brief),
        "ema_cross_age_bars": ema_cross_age_bars,
        "rsi14": crate::market::indicators::rsi(&closes, 14).map(brief),
        "atr14": brief(atr14),
        "ema20_slope_pct": ema20_slope_pct.map(brief),
        "close_vs_ema_pct": close_vs_ema_pct.map(brief),
        "range_position": range_position.map(brief),
        "range_position_bars": crate::market::indicators::RANGE_POSITION_BARS,
        "atr_pct": atr_pct.map(brief),
        "trend": trend_json,
        "trend_misfit": trend_misfit,
    })
}

pub async fn call(name: ToolName, args: Value, ctx: &ToolCtx<'_>) -> Result<ToolOutput, ToolError> {
    tracing::debug!(
        target: crate::agent::brain::BRAIN_LOG_TARGET,
        tool = name.as_str(),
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
        // The bar is rebuilt field by field instead of serialised whole: the
        // two quote-volume fields are read by no tool, card or gate (flow is
        // computed from the raw candles before they reach here), and together
        // they were ~40% of the 47 MB of market payloads in the traces. Every
        // field is `brief`-ed for the same reason.
        .map(|candle| {
            let mut value = json!({
                "open_time": candle.open_time,
                "open": brief(candle.open),
                "high": brief(candle.high),
                "low": brief(candle.low),
                "close": brief(candle.close),
                "volume": brief(candle.volume),
            });
            if let Some(ms) = bar_ms {
                value["complete"] = Value::Bool(candle.open_time + ms <= now_ms);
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
            if completed.len() > gate.volume_bars {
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
    match name {
        ToolName::Market => {
            let market = ctx
                .market
                .ok_or_else(|| ToolError::new(ToolErrorCode::NotAvailable, "no market feed"))?;
            let coin =
                crate::agent::symbol::resolve_coin(ctx.market, &str_arg(&args, "coin")?).await?;
            let tf = tf_arg(&args)?;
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
            let tf = tf_arg(&args)?;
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
                ctx.now_ms,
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
                    "sentiment": 0.0,
                    "source": "none",
                })));
            };
            let items = news.headlines().await;
            let response = if topic == "macro" {
                // Newest first (the fetch sorts that way); cap the state so a
                // multi-feed fetch cannot hand the judge thousands of titles.
                let text = items
                    .iter()
                    .take(40)
                    .map(|h| h.title.as_str())
                    .collect::<Vec<_>>()
                    .join(" ");
                // Macro is a sector-wide read, not coin evidence: sign is
                // consistent by construction, magnitude is the market's, never a
                // coin's.
                let (sentiment, source) = match ctx.judge {
                    Some(judge) if !text.is_empty() => {
                        match judge
                            .score(
                                &text,
                                "What direction does this news point for the crypto market overall?",
                                &crate::agent::questions::NEWS_DIRECTION_LEVELS,
                            )
                            .await
                        {
                            Ok(outcome) => (
                                crate::agent::perception::news_direction(&outcome.probabilities),
                                "jev",
                            ),
                            Err(_) => (crate::market::rss_news::score_headlines(&text), "keyword"),
                        }
                    }
                    _ => (crate::market::rss_news::score_headlines(&text), "keyword"),
                };
                json!({
                    "topic": "macro",
                    // The feed holds every headline the window returned — 250
                    // in the traced payloads, 37 KB of titles the Queen never
                    // finishes reading. Eight newest are the evidence; the
                    // count is the reading ("news is broad today"), and the
                    // sentiment was scored over the first 40 above.
                    "items": items.iter().take(MACRO_HEADLINES).collect::<Vec<_>>(),
                    "item_count": items.len(),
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
            // prior. Reporting the live rows alone read "n=4" while every
            // decision was being scored on 12.1.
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

/// The candle interval a model asked for, validated before any fetch.
///
/// `tf` is model input and the venue answers an unknown interval with a 400
/// that reads like an engine fault. Nothing downstream can measure that
/// timeframe either: `completed_bars_with` needs its bar length, so the
/// indicator payload would silently lose every completed-bar reading. Reject
/// the value here, before the network call, with the set the engine can
/// compute — the model gets a readable error and can correct its next step.
///
/// Matching is exact on purpose: lowercasing would turn a monthly `1M` into a
/// one-minute `1m`, which is a different series, not a typo to paper over.
fn tf_arg(args: &Value) -> Result<&str, ToolError> {
    let tf = match args.get("tf") {
        None | Some(Value::Null) => "15m",
        Some(value) => value.as_str().ok_or_else(|| {
            ToolError::new(
                ToolErrorCode::BadArgs,
                "tf must be a string such as \"15m\"",
            )
        })?,
    }
    .trim();
    // Reject clearly malformed timeframes (empty, contains slash, no digit,
    // or uppercase unit) while accepting valid-format unsupported ones like
    // "7m" so that market_payload can produce null stats / bars-without-complete
    // rather than failing the tool call.
    if tf.is_empty() || tf.contains('/') || !tf.chars().next().is_some_and(|c| c.is_ascii_digit()) {
        return Err(ToolError::new(
            ToolErrorCode::BadArgs,
            format!(
                "unknown timeframe {tf:?}; use one of 1m, 3m, 5m, 15m, 30m, 1h, 2h, 4h, 6h, 8h, \
                 12h, 1d, 3d, 1w"
            ),
        ));
    }
    // Find the first non-digit character to validate the unit.
    let mut digit_end = 0;
    for (i, c) in tf.chars().enumerate() {
        if c.is_ascii_digit() {
            digit_end = i + 1;
        } else {
            break;
        }
    }
    let unit = &tf[digit_end..];
    // Must have exactly one character after the digits, and it must be a
    // lowercase unit in {s, m, h, d, w}.
    if unit.len() != 1 || !"smhdw".contains(unit.as_bytes()[0] as char) {
        return Err(ToolError::new(
            ToolErrorCode::BadArgs,
            format!(
                "unknown timeframe {tf:?}; use one of 1m, 3m, 5m, 15m, 30m, 1h, 2h, 4h, 6h, 8h, \
                 12h, 1d, 3d, 1w"
            ),
        ));
    }
    Ok(tf)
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
            TEST_NOW_MS,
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
            TEST_NOW_MS,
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
            TEST_NOW_MS,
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
            TEST_NOW_MS,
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
                TEST_NOW_MS,
            );
            assert!(payload["trend"].is_null(), "nis={nis}");
            assert_eq!(payload["trend_misfit"], json!(true), "nis={nis}");
        }
    }

    #[test]
    fn a_total_feed_failure_is_absent_not_misfit() {
        let payload = indicator_payload(&walk(200, 0.006, 3), None, None, "15m", TEST_NOW_MS);
        assert!(payload["trend"].is_null(), "trend={}", payload["trend"]);
        assert!(payload["ema20_slope_pct"].is_null());
        assert_eq!(payload["trend_misfit"], json!(false));
    }

    #[test]
    fn every_range_reading_uses_the_gate_window() {
        let candles = walk(200, 0.006, 3);
        let ind = indicator_payload(&candles, Some(&candles), None, "1h", TEST_NOW_MS);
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
        // The payload carries eight significant figures (see `brief`), so the
        // tool and the card are compared numerically: same computation, printed
        // shorter than the raw Decimal.
        let reported: f64 = ind["range_position"]
            .as_str()
            .expect("a string reading")
            .parse()
            .expect("a number");
        assert!((reported - expected.to_f64().expect("finite")).abs() < 1e-8);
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
            TEST_NOW_MS,
        );
        assert_eq!(payload["ema20_slope_pct"], "0");
    }

    const TEST_NOW_MS: i64 = 10_000_000;

    fn bar(open_time: i64, price: f64) -> Candle {
        let d = Decimal::from_f64(price).expect("finite");
        Candle {
            open_time,
            open: d,
            high: d,
            low: d,
            close: d,
            volume: Decimal::ZERO,
            quote_volume: Decimal::ZERO,
            taker_buy_quote_volume: Decimal::ZERO,
        }
    }

    /// The playbook's entry trigger is an EMA(10/30) cross read on completed
    /// bars. On 2026-11-23 the Queen had no way to answer it: `indicators` only
    /// exposed `ema20`, and the 1m candle array it would have had to recompute
    /// from was compacted to a 400-char preview. Now the tool answers it
    /// directly, and the live bar cannot move the answer.
    #[test]
    fn the_entry_pair_is_read_on_completed_bars() {
        let mut candles = Vec::new();
        let mut price = 200.0_f64;
        for index in 0..80 {
            price -= 1.0;
            candles.push(bar(index * 60_000, price));
        }
        for index in 80..92 {
            price += 5.0;
            candles.push(bar(index * 60_000, price));
        }
        // The venue's in-progress bar: open at 92m, not closed at 92m.
        candles.push(bar(92 * 60_000, 1_000.0));

        let completed: Vec<Decimal> = candles[..92].iter().map(|c| c.close).collect();
        let payload = indicator_payload(&candles, None, None, "1m", 92 * 60_000);

        let ema10 = crate::market::indicators::ema(&completed, 10).expect("a pair");
        let ema30 = crate::market::indicators::ema(&completed, 30).expect("a pair");
        // Rounded to eight significant figures in the payload; same computation,
        // shorter printing.
        let reads = |key: &str| -> f64 {
            payload[key]
                .as_str()
                .expect("a string reading")
                .parse()
                .expect("a number")
        };
        let close_enough = |reported: f64, exact: Decimal| {
            let exact = exact.to_f64().expect("finite");
            (reported - exact).abs() <= exact.abs() * 1e-6
        };
        assert!(close_enough(reads("ema10"), ema10), "{}", payload["ema10"]);
        assert!(close_enough(reads("ema30"), ema30), "{}", payload["ema30"]);

        let with_live: Vec<Decimal> = candles.iter().map(|c| c.close).collect();
        let live10 = crate::market::indicators::ema(&with_live, 10)
            .expect("a pair")
            .to_string();
        assert_ne!(
            payload["ema10"],
            json!(live10),
            "the live bar must not enter the pair"
        );
        assert!(
            live10.len() > 10,
            "the live series differs in more than rounding"
        );
        let age = payload["ema_cross_age_bars"]
            .as_u64()
            .expect("the reversal prints a cross");
        assert!(
            age < 12,
            "the cross sits inside the reversal, not {age} bars back"
        );
    }

    #[test]
    fn an_ordered_pair_reports_no_cross() {
        let closes: Vec<Decimal> = (0..120).map(|i| Decimal::from(100 + i)).collect();
        let candles: Vec<Candle> = closes
            .iter()
            .enumerate()
            .map(|(index, close)| {
                let mut candle = bar(i64::try_from(index).unwrap_or(0) * 60_000, 0.0);
                candle.close = *close;
                candle
            })
            .collect();
        let payload = indicator_payload(&candles, None, None, "1m", 120 * 60_000);
        assert!(
            payload["ema_cross_age_bars"].is_null(),
            "a monotone series keeps one order: {}",
            payload["ema_cross_age_bars"]
        );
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
            news: None,
            archive: None,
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

    /// Reporting the live rows alone read "n=4" while every decision was
    /// scored on the pooled 12.1.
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
            news: None,
            archive: None,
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
            news: None,
            archive: None,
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

    /// The trace on 2026-11-25 15:41 sent `tf: "n"`; the venue answered 400
    /// Invalid interval and the model saw an engine fault. A model-supplied
    /// timeframe the engine cannot measure must be refused at the tool edge,
    /// before the request, with the accepted set.
    #[tokio::test]
    async fn an_unknown_timeframe_is_refused_before_the_fetch() {
        let memory = Memory::in_memory().unwrap();
        let ledger = Ledger::default();
        let marks = HashMap::new();
        let market = SymbolMarket {
            funding_calls: std::sync::Mutex::new(Vec::new()),
            candles_calls: std::sync::atomic::AtomicUsize::new(0),
            fail_instruments: false,
        };
        let ctx = symbol_ctx(&market, &memory, &ledger, &marks);

        for tool in [ToolName::Indicators, ToolName::Market] {
            for tf in [json!("n"), json!("1H"), json!("1m/5m"), json!(5), json!("")] {
                let err = call(tool, json!({"coin": "BTCUSDT", "tf": tf}), &ctx)
                    .await
                    .expect_err("an invalid timeframe must not reach the venue");
                assert_eq!(err.code, ToolErrorCode::BadArgs, "{tf} on {tool:?}");
                assert!(
                    err.message.contains("unknown timeframe")
                        || err.message.contains("tf must be a string"),
                    "{tf}: {}",
                    err.message
                );
            }
        }
        assert_eq!(
            market
                .candles_calls
                .load(std::sync::atomic::Ordering::SeqCst),
            0,
            "no venue request for a timeframe the engine cannot compute"
        );
    }

    #[tokio::test]
    async fn a_valid_timeframe_still_reaches_the_feed() {
        let memory = Memory::in_memory().unwrap();
        let ledger = Ledger::default();
        let marks = HashMap::new();
        let market = SymbolMarket {
            funding_calls: std::sync::Mutex::new(Vec::new()),
            candles_calls: std::sync::atomic::AtomicUsize::new(0),
            fail_instruments: false,
        };
        let ctx = symbol_ctx(&market, &memory, &ledger, &marks);
        let out = call(
            ToolName::Indicators,
            json!({"coin": "BTCUSDT", "tf": " 1h "}),
            &ctx,
        )
        .await
        .expect("a known timeframe must be fetched");
        assert_eq!(out.0["tf"], json!("1h"));
        assert_eq!(
            market
                .candles_calls
                .load(std::sync::atomic::Ordering::SeqCst),
            1
        );
    }
}
