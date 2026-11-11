use std::collections::HashMap;

use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use crate::agent::memory::{
    CalibrationPool, CalibrationRow, JournalEntry, Thesis, ToolStat, WorkerRow,
};
use crate::agent::metrics::ClosedTrade;
use crate::ledger::Position;
use crate::market::rss_news::Headline;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EquityPoint {
    pub ts: i64,
    pub equity: Decimal,
}

/// What the evidence gate did over a window: opens proposed and the refusal
/// that was binding. Without this a flat book is indistinguishable from a
/// gate that refuses every trade.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct GateSummary {
    pub proposed: i64,
    pub range_veto: i64,
    pub quorum_veto: i64,
    pub exit_veto: i64,
    pub missing_range: i64,
    pub other_veto: i64,
    pub window_secs: i64,
}

/// The pending playbook review, flattened for the board. `added`, `removed`,
/// `removed_guards` and `findings` are decoded from stored JSON; a malformed
/// row leaves them empty rather than failing the whole snapshot.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PlaybookReviewView {
    pub version: i64,
    /// When the Queen proposed it, from `queen_playbook`.
    pub created: i64,
    /// The Queen's own reason, from `queen_playbook`.
    pub reason: String,
    /// When the analyzer ran.
    pub reviewed_at: i64,
    pub model: String,
    pub verdict: String,
    pub summary: String,
    #[serde(default)]
    pub added: Vec<String>,
    #[serde(default)]
    pub removed: Vec<String>,
    #[serde(default)]
    pub removed_guards: Vec<String>,
    #[serde(default)]
    pub findings: Vec<String>,
    pub tape_ts: i64,
    pub status: String,
}

fn string_array(raw: &str) -> Vec<String> {
    serde_json::from_str::<Vec<String>>(raw).unwrap_or_default()
}

impl From<&crate::agent::memory::PendingReview> for PlaybookReviewView {
    fn from(pending: &crate::agent::memory::PendingReview) -> Self {
        let row = &pending.row;
        let diff = serde_json::from_str::<serde_json::Value>(&row.diff).unwrap_or_default();
        let field = |key: &str| {
            diff.get(key)
                .cloned()
                .and_then(|value| serde_json::from_value::<Vec<String>>(value).ok())
                .unwrap_or_default()
        };
        Self {
            version: row.version,
            created: pending.created,
            reason: pending.reason.clone(),
            reviewed_at: row.ts,
            model: row.model.clone(),
            verdict: row.verdict.clone(),
            summary: row.summary.clone(),
            added: field("added"),
            removed: field("removed"),
            removed_guards: field("removed_guards"),
            findings: string_array(&row.findings),
            tape_ts: row.tape_ts,
            status: row.status.clone(),
        }
    }
}

/// One screen's worth of Queen state. The dashboard reads this from
/// `/snapshot` and receives the same shape on the `snapshot` SSE event.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[allow(clippy::struct_excessive_bools)]
pub struct Snapshot {
    pub agent_enabled: bool,
    /// The owner's pause: no new decisions, the exit guard still runs.
    pub paused: bool,
    pub mode: String,
    pub dry_run: bool,
    /// True when the live path points at Binance's demo venue. The dashboard
    /// uses this to distinguish demo from real-money live.
    #[serde(default)]
    pub demo: bool,
    pub provider: String,
    pub model: String,
    /// The reasoning level the deep model is asked for, as configured.
    /// Empty means the provider applies the model's own default.
    pub reasoning_effort: String,
    pub perception_provider: String,
    pub started_at: i64,
    pub uptime_secs: u64,
    pub equity: Decimal,
    pub start_equity: Decimal,
    pub pnl: Decimal,
    pub pnl_pct: f64,
    pub free_margin: Decimal,
    pub margin_used: Decimal,
    pub positions: Vec<Position>,
    pub marks: HashMap<String, Decimal>,
    pub funding: HashMap<String, Decimal>,
    pub last_thought: Option<String>,
    pub closed_trades: usize,
    /// The live record alone, as written by this run's own closed trades.
    pub calibration: f64,
    pub calibration_samples: i64,
    /// The record the Queen is actually judged on: live plus paper's weighted
    /// prior. Equal to the live numbers when the paper weight is zero.
    #[serde(default)]
    pub calibration_pool: CalibrationPool,
    pub shadow: String,
    pub shadow_version: i64,
    pub shadow_decisions: usize,
    pub shadow_max: usize,
    pub decisions: i64,
    pub tool_calls: i64,
    pub workers: i64,
    pub review_min: u64,
    pub next_review_at: Option<i64>,
    pub last_cycle_at: Option<i64>,
    pub market_updated_at: Option<i64>,
    pub playbook_version: i64,
    pub playbook_reason: String,
    pub playbook_body: String,
    /// A Queen proposal awaiting the owner's Approve or Reject. `None` when
    /// nothing is pending, or when the analyzer has not reviewed it yet.
    #[serde(default)]
    pub pending_playbook: Option<PlaybookReviewView>,
    pub spend_today: Decimal,
    pub spend_cap: Decimal,
    pub spend_tokens: u64,
    /// True when a token price is missing, so the daily cap cannot trip.
    pub spend_unpriced: bool,
    pub equity_curve: Vec<EquityPoint>,
    pub theses: Vec<Thesis>,
    /// What the gate refused in the last 24h, and which reason bound.
    #[serde(default)]
    pub gate: GateSummary,
    /// The newest flat declaration, independent of the capped activity feed.
    pub standing_thesis: Option<JournalEntry>,
    pub recent_activity: Vec<JournalEntry>,
    pub recent_rejects: Vec<JournalEntry>,
    /// Faults the engine keeps repeating, diagnosed from its own code vetoes.
    /// Empty until a fault crosses the reporting threshold.
    #[serde(default)]
    pub engine_defects: Vec<JournalEntry>,
    pub workers_recent: Vec<WorkerRow>,
    pub tool_stats: Vec<ToolStat>,
    pub calibration_rows: Vec<CalibrationRow>,
    pub recent_trades: Vec<ClosedTrade>,
    pub headlines: Vec<Headline>,
    pub watchlist: Vec<String>,
    pub max_positions: usize,
    pub trigger: String,
    pub fee_bps: Decimal,
    pub db_bytes: u64,
}
