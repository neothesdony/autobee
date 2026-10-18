use std::collections::HashMap;

use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use crate::ledger::Position;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Snapshot {
    pub agent_enabled: bool,
    pub equity: Decimal,
    pub free_margin: Decimal,
    pub margin_used: Decimal,
    pub positions: Vec<Position>,
    pub marks: HashMap<String, Decimal>,
    pub last_thought: Option<String>,
    pub closed_trades: usize,
    pub calibration: f64,
    pub shadow: String,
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
            last_thought: None,
            closed_trades: 0,
            calibration: 0.0,
            shadow: String::new(),
        }
    }
}
