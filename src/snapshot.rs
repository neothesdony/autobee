use std::collections::HashMap;

use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use crate::agent::memory::{CalibrationRow, JournalEntry, Thesis, ToolStat, WorkerRow};
use crate::agent::metrics::ClosedTrade;
use crate::ledger::Position;
use crate::market::rss_news::Headline;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EquityPoint {
    pub ts: i64,
    pub equity: Decimal,
}

/// One screen's worth of Queen state. The dashboard reads this from
/// `/snapshot` and receives the same shape on the `snapshot` SSE event.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Snapshot {
    pub agent_enabled: bool,
    pub mode: String,
    pub dry_run: bool,
    pub provider: String,
    pub model: String,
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
    pub calibration: f64,
    pub shadow: String,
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
    pub spend_today: Decimal,
    pub spend_cap: Decimal,
    pub spend_tokens: u64,
    pub equity_curve: Vec<EquityPoint>,
    pub theses: Vec<Thesis>,
    pub recent_activity: Vec<JournalEntry>,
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

impl Snapshot {
    pub fn from_ledger(ledger: &crate::ledger::Ledger, marks: HashMap<String, Decimal>) -> Self {
        Self {
            agent_enabled: true,
            equity: ledger.equity(&marks),
            free_margin: ledger.free_margin(&marks),
            margin_used: ledger.margin_used,
            positions: ledger.positions.values().cloned().collect(),
            marks,
            ..Self::default()
        }
    }
}
