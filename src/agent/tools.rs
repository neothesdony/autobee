use std::collections::HashMap;

use rust_decimal::Decimal;
use serde_json::{Value, json};

use crate::agent::memory::Memory;
use crate::exchange::types::{Executor, MarketApi, OrderReq, Side};
use crate::ledger::Ledger;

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
            "spawn_worker" => Self::SpawnWorker,
            "order" => Self::Order,
            _ => return None,
        })
    }

    pub fn is_write(self) -> bool {
        matches!(
            self,
            Self::JournalWrite | Self::LessonWrite | Self::SpawnWorker | Self::Order
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolErrorCode {
    UnknownTool,
    NoExecutor,
    NotAvailable,
    ReadOnly,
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

pub struct ToolCtx<'a> {
    pub memory: &'a Memory,
    pub market: Option<&'a dyn MarketApi>,
    pub executor: Option<&'a dyn Executor>,
    pub ledger: &'a Ledger,
    pub marks: &'a HashMap<String, Decimal>,
    pub worker: bool,
}

impl ToolCtx<'_> {
    /// Same tools, read-only: write tools are refused.
    #[must_use]
    pub fn as_worker(&self) -> Self {
        Self {
            memory: self.memory,
            market: self.market,
            executor: self.executor,
            ledger: self.ledger,
            marks: self.marks,
            worker: true,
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

pub async fn call(name: ToolName, args: Value, ctx: &ToolCtx<'_>) -> Result<ToolOutput, ToolError> {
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
            let coin = str_arg(&args, "coin")?;
            let tf = args.get("tf").and_then(Value::as_str).unwrap_or("15m");
            let n = args.get("n").and_then(Value::as_u64).unwrap_or(50) as usize;
            let candles = market
                .candles(&coin, tf, n)
                .await
                .map_err(|e| ToolError::new(ToolErrorCode::Internal, e.to_string()))?;
            Ok(ToolOutput(json!(candles)))
        }
        ToolName::Funding => {
            let market = ctx
                .market
                .ok_or_else(|| ToolError::new(ToolErrorCode::NotAvailable, "no market feed"))?;
            let coin = str_arg(&args, "coin")?;
            let funding = market
                .funding(&coin)
                .await
                .map_err(|e| ToolError::new(ToolErrorCode::Internal, e.to_string()))?;
            Ok(ToolOutput(json!(funding)))
        }
        ToolName::OpenInterest => {
            let market = ctx
                .market
                .ok_or_else(|| ToolError::new(ToolErrorCode::NotAvailable, "no market feed"))?;
            let coin = str_arg(&args, "coin")?;
            let oi = market
                .open_interest(&coin)
                .await
                .map_err(|e| ToolError::new(ToolErrorCode::Internal, e.to_string()))?;
            Ok(ToolOutput(json!(oi)))
        }
        ToolName::Universe => {
            let market = ctx
                .market
                .ok_or_else(|| ToolError::new(ToolErrorCode::NotAvailable, "no market feed"))?;
            let instruments = market
                .instruments()
                .await
                .map_err(|e| ToolError::new(ToolErrorCode::Internal, e.to_string()))?;
            Ok(ToolOutput(json!(instruments)))
        }
        ToolName::Positions => Ok(ToolOutput(json!(ctx.ledger.positions))),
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
        ToolName::Calibration => Ok(ToolOutput(json!([]))),
        ToolName::Indicators | ToolName::News | ToolName::SpawnWorker => Err(ToolError::new(
            ToolErrorCode::NotAvailable,
            format!("{name:?} is not wired yet"),
        )),
        ToolName::Order => {
            let executor = ctx
                .executor
                .ok_or_else(|| ToolError::new(ToolErrorCode::NoExecutor, "no executor"))?;
            let req = order_arg(&args)?;
            let fill = executor
                .place(req)
                .await
                .map_err(|e| ToolError::new(ToolErrorCode::Internal, e.to_string()))?;
            Ok(ToolOutput(json!({
                "symbol": fill.symbol,
                "side": fill.side,
                "qty": fill.qty.to_string(),
                "price": fill.price.to_string(),
            })))
        }
    }
}

fn str_arg(args: &Value, key: &str) -> Result<String, ToolError> {
    args.get(key)
        .and_then(Value::as_str)
        .map(ToString::to_string)
        .ok_or_else(|| ToolError::new(ToolErrorCode::BadArgs, format!("missing string arg: {key}")))
}

fn order_arg(args: &Value) -> Result<OrderReq, ToolError> {
    let symbol = str_arg(args, "coin")?;
    let side = match args.get("side").and_then(Value::as_str) {
        Some("long") => Side::Long,
        Some("short") => Side::Short,
        _ => {
            return Err(ToolError::new(
                ToolErrorCode::BadArgs,
                "side must be long|short",
            ));
        }
    };
    let notional = args
        .get("notional")
        .and_then(Value::as_str)
        .and_then(|s| s.parse::<Decimal>().ok())
        .ok_or_else(|| {
            ToolError::new(ToolErrorCode::BadArgs, "notional must be a decimal string")
        })?;
    Ok(OrderReq {
        symbol,
        side,
        notional,
        leverage: args.get("leverage").and_then(Value::as_f64).unwrap_or(1.0),
        stop_px: args
            .get("stop_px")
            .and_then(Value::as_str)
            .and_then(|s| s.parse().ok()),
        take_profit_px: args
            .get("take_profit_px")
            .and_then(Value::as_str)
            .and_then(|s| s.parse().ok()),
        reduce_only: args
            .get("reduce_only")
            .and_then(Value::as_bool)
            .unwrap_or(false),
    })
}
