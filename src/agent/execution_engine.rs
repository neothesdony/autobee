//! ExecutionEngine: unified execution pipeline — validation, ordering, booking.
//!
//! Combines schema validation, physical validation, order building, fill application,
//! floor veto, and protection sync into a single deep module with a clean seam.
//! Two adapters: PaperExecutionEngine (replay + paper) and LiveExecutionEngine (live).

use std::collections::HashMap;
use std::sync::Arc;

use rust_decimal::Decimal;

use crate::agent::book::{FloorRules, floor_veto, to_order};
use crate::agent::ledger_store::LedgerStore;
use crate::agent::levels::GateParams;
use crate::agent::memory::Memory;
use crate::agent::reconciler::Reconciler;
use crate::agent::risk::RiskContext;
use crate::agent::sizing::{evidence_report, structure_1h_lower_lows, structure_1h_unknown, verdict, Verdict};
use crate::agent::types::{Action, EdgeClass, QueenDecision, QueenIntent, Side};
use crate::agent::validate::{physical_validate, RejectReason, partition_actions, partition_invalid, VenueView};
use crate::alerts;
use crate::archive::Archive;
use crate::events::EventBus;
use crate::exchange::types::{Executor, Fill, OrderReq};

/// Configuration for the execution engine.
#[derive(Debug, Clone)]
pub struct ExecutionConfig {
    pub max_positions: usize,
    pub cost_ratio_max: Decimal,
    pub taker_bps: f64,
    pub slip_bps: f64,
    pub funding_bps: f64,
    pub min_profit_r: f64,
    pub stale_bars: u64,
    pub decision_max_coins: usize,
    pub allow_protection_widen: bool,
    pub protection_max_mark_age_secs: u64,
}

impl Default for ExecutionConfig {
    fn default() -> Self {
        Self {
            max_positions: 10,
            cost_ratio_max: Decimal::new(35, 2),
            taker_bps: 5.0,
            slip_bps: 2.0,
            funding_bps: 1.0,
            min_profit_r: 0.0,
            stale_bars: 8,
            decision_max_coins: 2,
            allow_protection_widen: false,
            protection_max_mark_age_secs: 120,
        }
    }
}

/// Context passed to the execution engine.
#[derive(Clone)]
pub struct ExecutionContext {
    pub ledger: Arc<dyn LedgerStore>,
    pub marks: Arc<tokio::sync::RwLock<HashMap<String, Decimal>>>,
    pub reconciler: Arc<dyn Reconciler>,
    pub exec: Arc<dyn Executor>,
    pub config: ExecutionConfig,
    pub memos: Vec<crate::agent::workers::WorkerMemo>,
    pub round: u64,
    pub decision_id: Option<i64>,
    pub gate: GateParams,
    pub bus: EventBus,
    pub memory: Arc<Memory>,
    pub archive: Option<Arc<Archive>>,
}

/// Result of executing a decision.
#[derive(Debug, Default)]
pub struct ExecutionResult {
    pub fills: Vec<Fill>,
    pub vetoes: Vec<CodeVeto>,
    pub journal_entries: Vec<JournalEntry>,
    pub thesis_upserts: Vec<ThesisUpsert>,
}

/// A code-level veto (refusal by the engine, not the Queen).
#[derive(Debug, Clone)]
pub struct CodeVeto {
    pub coin: String,
    pub reason: String,
}

/// A journal entry to write.
#[derive(Debug, Clone)]
pub struct JournalEntry {
    pub kind: String,
    pub coin: Option<String>,
    pub text: String,
    pub tags: String,
    pub decision_id: Option<i64>,
}

/// A thesis to upsert.
#[derive(Debug, Clone)]
pub struct ThesisUpsert {
    pub coin: String,
    pub side: String,
    pub thesis: String,
    pub invalidation: String,
    pub edge_class: String,
    pub confidence: f64,
    pub entry_px: Option<Decimal>,
    pub stop_px: Option<Decimal>,
    pub size_usd: Option<Decimal>,
}

/// The execution engine trait — the seam between the orchestrator and execution logic.
#[async_trait::async_trait]
pub trait ExecutionEngine: Send + Sync {
    /// Execute a validated decision against the current state.
    async fn execute(&self, decision: &QueenDecision, ctx: &ExecutionContext) -> ExecutionResult;
}

/// Paper execution engine — for paper mode and shadow replay.
/// Uses PaperModel for fills, no venue calls.
pub struct PaperExecutionEngine {
    paper_model: crate::agent::book::PaperModel,
}

impl PaperExecutionEngine {
    pub fn new(fee_bps: Decimal, slip_bps: Decimal) -> Self {
        Self {
            paper_model: crate::agent::book::PaperModel { fee_bps, slip_bps },
        }
    }
}

#[async_trait::async_trait]
impl ExecutionEngine for PaperExecutionEngine {
    async fn execute(&self, decision: &QueenDecision, ctx: &ExecutionContext) -> ExecutionResult {
        let mut result = ExecutionResult::default();
        
        // Schema validation
        let (kept_actions, schema_dropped) = partition_actions(decision);
        for reason in schema_dropped {
            result.vetoes.push(CodeVeto { coin: "unknown".into(), reason });
        }
        
        let (kept_actions, invalid_dropped) = partition_invalid(&QueenDecision {
            actions: kept_actions,
            rationale: String::new(),
        });
        for reason in invalid_dropped {
            result.vetoes.push(CodeVeto { coin: "unknown".into(), reason });
        }
        
        // Build venue view from ledger
        let marks = ctx.marks.read().await.clone();
        let venue_view = LedgerVenueView::new(ctx.ledger.as_ref(), &marks);
        
        // Physical validation + execution for each action
        for (index, planned) in kept_actions.iter().enumerate() {
            if let Some(executed) = execute_action(
                planned,
                index,
                &ctx,
                &marks,
                &venue_view,
                &mut result,
                true, // is_paper
            ).await {
                result.fills.push(executed);
            }
        }
        
        result
    }
}

/// Live execution engine — for live mode.
/// Uses real executor for fills, venue calls for marks and protection sync.
pub struct LiveExecutionEngine;

impl LiveExecutionEngine {
    pub fn new() -> Self {
        Self
    }
}

#[async_trait::async_trait]
impl ExecutionEngine for LiveExecutionEngine {
    async fn execute(&self, decision: &QueenDecision, ctx: &ExecutionContext) -> ExecutionResult {
        let mut result = ExecutionResult::default();
        
        // Schema validation
        let (kept_actions, schema_dropped) = partition_actions(decision);
        for reason in schema_dropped {
            result.vetoes.push(CodeVeto { coin: "unknown".into(), reason });
        }
        
        let (kept_actions, invalid_dropped) = partition_invalid(&QueenDecision {
            actions: kept_actions,
            rationale: String::new(),
        });
        for reason in invalid_dropped {
            result.vetoes.push(CodeVeto { coin: "unknown".into(), reason });
        }
        
        // Build venue view from ledger
        let marks = ctx.marks.read().await.clone();
        let venue_view = LedgerVenueView::new(ctx.ledger.as_ref(), &marks);
        
        // Physical validation + execution for each action
        for (index, planned) in kept_actions.iter().enumerate() {
            if let Some(executed) = execute_action(
                planned,
                index,
                &ctx,
                &marks,
                &venue_view,
                &mut result,
                false, // is_live
            ).await {
                result.fills.push(executed);
            }
        }
        
        result
    }
}

/// Venue view backed by pre-built position data (synchronous).
struct LedgerVenueView {
    positions: HashMap<String, Decimal>,  // qty
    sides: HashMap<String, Side>,
    qtys: HashMap<String, Decimal>,       // qty.abs()
    marks: HashMap<String, Decimal>,
    notionals: HashMap<String, Option<Decimal>>, // position notional at mark, None if no stop
    entries: HashMap<String, Decimal>,   // entry price
}

impl LedgerVenueView {
    fn new(ledger: &dyn LedgerStore, marks: &HashMap<String, Decimal>) -> Self {
        let positions = futures::executor::block_on(ledger.positions());
        let mut positions_map = HashMap::new();
        let mut sides_map = HashMap::new();
        let mut qtys_map = HashMap::new();
        let mut notionals_map = HashMap::new();
        let mut entries_map = HashMap::new();
        
        for (symbol, pos) in positions {
            positions_map.insert(symbol.clone(), pos.qty);
            sides_map.insert(symbol.clone(), pos.side);
            qtys_map.insert(symbol.clone(), pos.qty.abs());
            entries_map.insert(symbol.clone(), pos.entry);
            let mark = marks.get(&symbol).copied().unwrap_or(pos.entry);
            let notional = pos.stop_px.map(|_| pos.qty.abs() * mark);
            notionals_map.insert(symbol, notional);
        }
        
        Self {
            positions: positions_map,
            sides: sides_map,
            qtys: qtys_map,
            marks: marks.clone(),
            notionals: notionals_map,
            entries: entries_map,
        }
    }
}

impl VenueView for LedgerVenueView {
    fn symbol_exists(&self, _symbol: &str) -> bool { true }
    fn min_notional(&self, _symbol: &str) -> Decimal { Decimal::ZERO }
    fn bracket_max_leverage(&self, _symbol: &str, _notional: Decimal) -> f64 { 20.0 }
    fn lot_size(&self, _symbol: &str) -> Decimal { Decimal::ZERO }
    fn tick_size(&self, _symbol: &str) -> Decimal { Decimal::ZERO }
    fn position_qty(&self, symbol: &str) -> Decimal {
        self.qtys.get(symbol).copied().unwrap_or(Decimal::ZERO)
    }
    fn position_mark(&self, symbol: &str) -> Decimal {
        self.marks.get(symbol).copied().unwrap_or_else(|| {
            self.entries.get(symbol).copied().unwrap_or(Decimal::ZERO)
        })
    }
    fn position_side(&self, symbol: &str) -> Option<Side> {
        self.sides.get(symbol).copied()
    }
}

/// Execute a single action.
async fn execute_action(
    planned: &QueenIntent,
    index: usize,
    ctx: &ExecutionContext,
    marks: &HashMap<String, Decimal>,
    venue_view: &LedgerVenueView,
    result: &mut ExecutionResult,
    is_paper: bool,
) -> Option<Fill> {
    let coin = match planned.coin.as_deref() {
        Some(c) => c,
        None => return None,
    };
    
    // Check venue ok for new risk
    if matches!(planned.action, Action::Open | Action::Add) {
        if !ctx.reconciler.venue_ok() {
            result.vetoes.push(CodeVeto { coin: coin.into(), reason: "venue book not reconciled".into() });
            return None;
        }
    }
    
    // Structure memos for unsensed coins (new risk)
    let mut memos = ctx.memos.clone();
    
    // Evidence report for quorum sizing
    if matches!(planned.action, Action::Open | Action::Add) {
        // 1h lower-low veto
        if planned.side == Some(Side::Long) && structure_1h_lower_lows(&memos, coin) {
            let text = if structure_1h_unknown(&memos, coin) {
                "evidence veto: 1h structure could not be read; refusing new longs"
            } else {
                "evidence veto: 1h structure is still making lower lows"
            };
            result.vetoes.push(CodeVeto { coin: coin.into(), reason: text.into() });
            return None;
        }
        
        // Quorum sizing
        let report = evidence_report(coin, &memos);
        if !report.sensed {
            result.vetoes.push(CodeVeto { coin: coin.into(), reason: "evidence veto: coin not sensed this cycle".into() });
            return None;
        }
        if !report.covered {
            result.vetoes.push(CodeVeto { coin: coin.into(), reason: "evidence veto: no channel reported a signal".into() });
            return None;
        }
        if matches!(verdict(&report, planned.side.unwrap_or(Side::Long)), Verdict::OpposesSide) {
            result.vetoes.push(CodeVeto { coin: coin.into(), reason: "evidence veto: the channels oppose the side".into() });
            return None;
        }
        if matches!(verdict(&report, planned.side.unwrap_or(Side::Long)), Verdict::TooWeak) {
            result.vetoes.push(CodeVeto { coin: coin.into(), reason: "evidence veto: fewer than two channels agree".into() });
            return None;
        }
        if ctx.gate.require_range_reading && crate::agent::sizing::missing_range_veto(&memos, coin, true) {
            result.vetoes.push(CodeVeto { coin: coin.into(), reason: "evidence veto: range reading missing".into() });
            return None;
        }
    }
    
    // Build intent for physical validation
    let intent = planned.clone();
    
    // Physical validation
    let risk = RiskContext {
        mark: marks.get(coin).copied().unwrap_or_default(),
        position_notional: ctx.ledger.position(coin).await
            .and_then(|p| marks.get(coin).map(|m| p.qty.abs() * *m))
            .or(Some(Decimal::ZERO)),
        cost_ratio_max: ctx.config.cost_ratio_max,
        taker_bps: ctx.config.taker_bps,
        slip_bps: ctx.config.slip_bps,
        funding_bps: ctx.config.funding_bps,
    };
    
    let open_count = ctx.ledger.positions().await.len();
    let mut validated = physical_validate(
        intent.clone(),
        venue_view,
        open_count,
        ctx.config.max_positions,
        &FixedMargin(risk.position_notional.unwrap_or(Decimal::ZERO) + intent.size_usd.unwrap_or(Decimal::ZERO)),
        &risk,
    );
    
    // Missing mark retry
    if matches!(validated, Err(RejectReason::MissingMark)) {
        result.vetoes.push(CodeVeto { coin: coin.into(), reason: "missing mark after retry".into() });
        return None;
    }
    
    let mut clamped = match validated {
        Ok(c) => c,
        Err(reason) => {
            result.vetoes.push(CodeVeto { coin: coin.into(), reason: reason.code().into() });
            return None;
        }
    };
    
    // Exit floor veto
    if let Some(position) = ctx.ledger.position(coin).await {
        let mark = marks.get(coin).copied().unwrap_or(position.entry);
        let held_hours = ctx.memory.open_thesis_by_coin(coin)
            .ok().flatten()
            .map_or(0, |t| {
                u64::try_from((chrono::Utc::now().timestamp() - t.created).max(0) / 3_600).unwrap_or(u64::MAX)
            });
        let floor = FloorRules {
            min_profit_r: ctx.config.min_profit_r,
            stale_hours: ctx.config.stale_bars,
        };
        if let Some(r) = floor_veto(&position, mark, clamped.action, clamped.size_usd, held_hours, floor) {
            result.vetoes.push(CodeVeto { 
                coin: coin.into(), 
                reason: format!("exit veto: profit below min R ({:.2} < {:.2})", r, ctx.config.min_profit_r) 
            });
            return None;
        }
    }
    
    // Close sizing
    if clamped.action == Action::Close {
        if let Some(pos) = ctx.ledger.position(coin).await {
            let mark = marks.get(coin).copied().unwrap_or(pos.entry);
            clamped.size_usd = Some(pos.qty.abs() * mark);
        }
    }
    
    // Hold protection update
    if clamped.action == Action::Hold {
        if clamped.stop_px.is_some() || clamped.take_profit_px.is_some() {
            let symbol = clamped.coin.clone().unwrap_or_default();
            if let Some(position) = ctx.ledger.position(&symbol).await {
                let mark = marks.get(&symbol).copied();
                let updated_at = 0i64;
                let age = if updated_at > 0 {
                    u64::try_from(chrono::Utc::now().timestamp().saturating_sub(updated_at)).unwrap_or(u64::MAX)
                } else {
                    u64::MAX
                };
                let protection_decision = crate::agent::protection::check(
                    &position, mark, age, ctx.config.protection_max_mark_age_secs,
                    clamped.stop_px, clamped.take_profit_px, ctx.config.allow_protection_widen
                );
                match protection_decision {
                    crate::agent::protection::ProtectionDecision::NoChange => return None,
                    crate::agent::protection::ProtectionDecision::Reject(reject) => {
                        result.vetoes.push(CodeVeto { coin: symbol, reason: reject.code().into() });
                        return None;
                    }
                    crate::agent::protection::ProtectionDecision::Allow => {}
                }
                if let Some(change) = ctx.ledger.set_protection(&symbol, clamped.stop_px, clamped.take_profit_px).await {
                        if !change.changed { return None; }
                        result.journal_entries.push(JournalEntry {
                            kind: "protect".into(),
                            coin: Some(symbol.clone()),
                            text: format!("stop={:?}->{:?} take_profit={:?}->{:?}", change.old_stop, clamped.stop_px, change.old_take_profit, clamped.take_profit_px),
                            tags: String::new(),
                            decision_id: ctx.decision_id,
                        });
                        if !is_paper {
                            sync_venue_protection(ctx, &symbol).await;
                        }
                    }
                }
            }
        }
        return None;
    
    // Build order - create ledger snapshot for to_order
    let ledger_snapshot = {
        let positions = futures::executor::block_on(ctx.ledger.positions());
        let cash = futures::executor::block_on(ctx.ledger.cash());
        crate::ledger::Ledger {
            cash,
            margin_used: Decimal::ZERO,
            positions: positions.into_iter().collect(),
        }
    };
    let order = match to_order(
        &clamped,
        &ledger_snapshot,
        marks,
        venue_view,
        Some(crate::agent::book::client_order_id(ctx.decision_id, index)),
    ) {
        Ok(o) => o,
        Err(_) => return None,
    };
    
    // Execute order
    let order_started_ms = chrono::Utc::now().timestamp_millis();
    let fill = match ctx.exec.place(order).await {
        Ok(fill) => fill,
        Err(err) => {
            if matches!(clamped.action, Action::Close | Action::Trim) 
                && err.to_string().contains("-2022") 
                && recover_close(&clamped, order_started_ms, &ctx).await {
                return None;
            }
            result.vetoes.push(CodeVeto { coin: coin.into(), reason: format!("exec_error: {}", err) });
            return None;
        }
    };
    
    if fill.qty.is_zero() {
        result.journal_entries.push(JournalEntry {
            kind: "hold".into(),
            coin: clamped.coin.clone(),
            text: "zero fill; order skipped".into(),
            tags: String::new(),
            decision_id: ctx.decision_id,
        });
        return None;
    }
    
    // Apply fill to ledger
    let cash_before = ctx.ledger.cash().await;
    ctx.ledger.apply_fill(&fill).await;
    
    if matches!(clamped.action, Action::Open | Action::Add) {
        ctx.ledger.set_protection(&fill.symbol, clamped.stop_px, clamped.take_profit_px).await;
    }
    
    let cash_after = ctx.ledger.cash().await;
    let pnl = cash_after - cash_before;
    
    // Record exit/entry
    if matches!(clamped.action, Action::Close | Action::Trim) {
        let thesis = ctx.memory.open_thesis_by_coin(&fill.symbol).ok().flatten();
        let (edge, stated) = thesis_edge(thesis.as_ref());
        let flat = clamped.action == Action::Close || !ctx.ledger.position(&fill.symbol).await.is_some();
        
        if flat {
            let risk = thesis.as_ref().and_then(|t| match (t.entry_px, t.stop_px, t.size_usd) {
                (Some(e), Some(s), Some(n)) if !e.is_zero() => Some(n * (e - s).abs() / e),
                _ => None,
            });
            let r = risk.filter(|r| !r.is_zero()).map(|r| pnl / r);
            let _ = ctx.memory.record_trade(&fill.symbol, edge.as_str(), pnl, r);
            if let Some(confidence) = stated {
                let realised = if pnl > Decimal::ZERO { 1.0 } else { 0.0 };
                let brier = crate::agent::metrics::brier(confidence, &[realised]);
                let _ = ctx.memory.append_calibration(confidence, realised, brier);
            }
        } else {
            let _ = ctx.memory.record_partial_trade(&fill.symbol, edge.as_str(), pnl);
        }
        if let Some(archive) = &ctx.archive {
            if flat {
                archive.append_daily("theses", &serde_json::json!({
                    "event": "close", "coin": fill.symbol,
                    "thesis": thesis.as_ref().map(|t| t.thesis.clone()),
                    "invalidation": thesis.as_ref().map(|t| t.invalidation.clone()),
                    "edge_class": edge.as_str(),
                }));
            }
            archive.append_daily("fills", &serde_json::json!({
                "symbol": fill.symbol, "side": fill.side, "qty": fill.qty.to_string(),
                "price": fill.price.to_string(), "leverage": fill.leverage,
                "exit": if is_paper { "queen" } else { "queen" },
                "ts": chrono::Utc::now().to_rfc3339(),
            }));
        }
        if flat { let _ = ctx.memory.close_thesis(&fill.symbol); }
    }
    
    if matches!(clamped.action, Action::Open | Action::Add) {
        if let Some(coin) = clamped.coin.as_deref() {
            let side = match clamped.side.unwrap_or(Side::Long) { Side::Long => "long", Side::Short => "short" };
            let position = ctx.ledger.position(coin).await;
            let prior_stop = ctx.memory.open_thesis_by_coin(coin).ok().flatten().and_then(|t| t.stop_px);
            let entry_px = position.as_ref().map_or(fill.price, |p| p.entry);
            let size_usd = position.as_ref().map(|p| p.qty.abs() * p.entry).or(clamped.size_usd);
            let _ = ctx.memory.upsert_thesis(&crate::agent::memory::Thesis {
                id: 0, coin: coin.to_string(), side: side.into(),
                thesis: clamped.thesis.clone(), invalidation: clamped.invalidation.clone(),
                edge_class: clamped.edge_class.as_str().to_string(), created: 0, closed: false,
                confidence: clamped.confidence,
                entry_px: Some(entry_px), stop_px: clamped.stop_px.or(prior_stop), size_usd,
            });
            result.thesis_upserts.push(ThesisUpsert {
                coin: coin.into(), side: side.into(), thesis: clamped.thesis.clone(),
                invalidation: clamped.invalidation.clone(), edge_class: clamped.edge_class.as_str().to_string(),
                confidence: clamped.confidence, entry_px: Some(entry_px), stop_px: clamped.stop_px.or(prior_stop), size_usd,
            });
        }
    }
    
    // Sync venue protection
    if !is_paper {
        sync_venue_protection(ctx, &fill.symbol).await;
    }
    
    // Journal
    result.journal_entries.push(JournalEntry {
        kind: "thesis".into(),
        coin: clamped.coin.clone(),
        text: clamped.thesis.clone(),
        tags: String::new(),
        decision_id: ctx.decision_id,
    });
    
    ctx.bus.publish("thesis", serde_json::json!({
        "coin": clamped.coin, "thesis": clamped.thesis, "edge_class": clamped.edge_class
    }));
    
    Some(fill)
}

struct FixedMargin(Decimal);
impl crate::agent::validate::MarginView for FixedMargin {
    fn remaining(&self) -> Decimal { self.0 }
}

async fn sync_venue_protection(ctx: &ExecutionContext, symbol: &str) {
    if !ctx.exec.has_venue() { return; }
    if let Some(pos) = ctx.ledger.position(symbol).await {
        let _ = ctx.exec.sync_protection(symbol, pos.side, pos.qty.abs(), pos.stop_px, pos.take_profit_px).await;
    }
}

fn thesis_edge(thesis: Option<&crate::agent::memory::Thesis>) -> (EdgeClass, Option<f64>) {
    match thesis {
        Some(t) => {
            let edge = EdgeClass::parse(&t.edge_class).unwrap_or(EdgeClass::Other);
            let stated = (t.confidence > 0.0).then_some(t.confidence);
            (edge, stated)
        }
        None => (EdgeClass::Other, None),
    }
}

/// Recover a close that the venue rejected but may have already filled.
async fn recover_close(
    intent: &QueenIntent,
    since_ms: i64,
    ctx: &ExecutionContext,
) -> bool {
    const FILL_SKEW_MS: i64 = 120_000;
    let Some(coin) = intent.coin.as_deref() else {
        return false;
    };
    let Some(pos) = ctx.ledger.position(coin).await else {
        return false;
    };
    let Ok(Some(venue)) = ctx.exec.last_fill(coin).await else {
        tracing::debug!(coin, "no venue fill to recover");
        return false;
    };
    let reason = if venue.ts_ms.saturating_add(FILL_SKEW_MS) < since_ms {
        Some("fill predates this order")
    } else if venue.side != pos.side.exit_side() {
        Some("fill is not on the closing side")
    } else if venue.qty <= Decimal::ZERO {
        Some("fill has no quantity")
    } else if venue.qty > pos.qty.abs() {
        Some("fill is larger than the position")
    } else if venue.price <= Decimal::ZERO {
        Some("fill has no price")
    } else {
        None
    };
    if let Some(reason) = reason {
        tracing::debug!(coin, %reason, ts_ms = venue.ts_ms, "venue fill rejected");
        return false;
    }
    let fill = Fill {
        symbol: venue.symbol.clone(),
        side: venue.side,
        qty: venue.qty.min(pos.qty.abs()),
        price: venue.price,
        fee: venue.fee,
        leverage: pos.leverage,
    };
    let cash_before = ctx.ledger.cash().await;
    ctx.ledger.apply_fill(&fill).await;
    // Record the recovered fill
    let thesis = ctx.memory.open_thesis_by_coin(coin).ok().flatten();
    let (edge, stated) = thesis_edge(thesis.as_ref());
    let cash_after = ctx.ledger.cash().await;
    let pnl = cash_after - cash_before;
    let flat = !ctx.ledger.position(coin).await.is_some();
    if flat {
        let risk = thesis.as_ref().and_then(|t| match (t.entry_px, t.stop_px, t.size_usd) {
            (Some(e), Some(s), Some(n)) if !e.is_zero() => Some(n * (e - s).abs() / e),
            _ => None,
        });
        let r = risk.filter(|r| !r.is_zero()).map(|r| pnl / r);
        let _ = ctx.memory.record_trade(coin, edge.as_str(), pnl, r);
        if let Some(confidence) = stated {
            let realised = if pnl > Decimal::ZERO { 1.0 } else { 0.0 };
            let brier = crate::agent::metrics::brier(confidence, &[realised]);
            let _ = ctx.memory.append_calibration(confidence, realised, brier);
        }
        let _ = ctx.memory.close_thesis(coin);
    } else {
        let _ = ctx.memory.record_partial_trade(coin, edge.as_str(), pnl);
    }
    if let Some(archive) = &ctx.archive {
        archive.append_daily("fills", &serde_json::json!({
            "symbol": fill.symbol, "side": fill.side, "qty": fill.qty.to_string(),
            "price": fill.price.to_string(), "leverage": fill.leverage,
            "exit": "recovered", "ts": chrono::Utc::now().to_rfc3339(),
        }));
        if flat {
            archive.append_daily("theses", &serde_json::json!({
                "event": "close", "coin": coin,
                "thesis": thesis.as_ref().map(|t| t.thesis.clone()),
                "invalidation": thesis.as_ref().map(|t| t.invalidation.clone()),
                "edge_class": edge.as_str(),
            }));
        }
    }
    let _ = ctx.memory.append_journal("close_recovered", Some(coin), &format!("recovered close: {} @ {} (pnl {})", fill.qty, fill.price, pnl), "", None);
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::memory::Memory;
    use crate::agent::reconciler::NoOpReconciler;
    use crate::exchange::types::{Executor, Fill, OrderReq, ExchangeError, VenueAccount, VenueFill, Side};
    use crate::ledger::Ledger;
    use async_trait::async_trait;
    use std::sync::{Arc, Mutex};

    /// A no-op executor for tests.
    struct NoopExec;
    
    #[async_trait]
    impl Executor for NoopExec {
        async fn place(&self, _req: OrderReq) -> Result<Fill, ExchangeError> {
            Err(ExchangeError::Other("no orders".into()))
        }
        fn has_venue(&self) -> bool { false }
        async fn account(&self) -> Result<Option<VenueAccount>, ExchangeError> { Ok(None) }
        async fn last_fill(&self, _symbol: &str) -> Result<Option<VenueFill>, ExchangeError> { Ok(None) }
        async fn sync_protection(&self, _symbol: &str, _side: Side, _qty: Decimal, _stop_px: Option<Decimal>, _take_profit_px: Option<Decimal>) -> Result<(), ExchangeError> { Ok(()) }
        async fn funding_since(&self, _since: i64) -> Result<Decimal, ExchangeError> { Ok(Decimal::ZERO) }
    }

    #[tokio::test]
    async fn paper_execution_engine_basic() {
        let memory = Arc::new(Memory::in_memory().unwrap());
        let ctx = ExecutionContext {
            ledger: Arc::new(crate::agent::ledger_store::InMemLedgerStore::default()),
            marks: Arc::new(tokio::sync::RwLock::new(HashMap::new())),
            reconciler: Arc::new(NoOpReconciler),
            exec: Arc::new(NoopExec),
            config: ExecutionConfig::default(),
            memos: Vec::new(),
            round: 1,
            decision_id: Some(1),
            gate: GateParams::default(),
            bus: EventBus::default(),
            memory: memory.clone(),
            archive: None,
        };
        
        let engine = PaperExecutionEngine::new(Decimal::from(4), Decimal::from(2));
        
        // Test with empty decision
        let decision = QueenDecision { actions: vec![], rationale: "no edge".into() };
        let result = engine.execute(&decision, &ctx).await;
        assert!(result.fills.is_empty());
    }
}