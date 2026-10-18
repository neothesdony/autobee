use std::collections::HashMap;

use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use crate::agent::types::EdgeClass;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClosedTrade {
    pub edge_class: EdgeClass,
    pub pnl: Decimal,
}

#[derive(Debug, Clone, Default)]
pub struct EdgeStats {
    pub n: usize,
    pub expectancy: Decimal,
}

#[derive(Debug, Clone, Default)]
pub struct Readiness {
    pub closed_trades: usize,
    pub calibration: f64,
    pub shadow: String,
}

/// Mean squared error of stated probabilities against binary outcomes.
pub fn brier(said: f64, outcomes: &[f64]) -> f64 {
    if outcomes.is_empty() {
        return 0.0;
    }
    outcomes.iter().map(|o| (said - o).powi(2)).sum::<f64>() / outcomes.len() as f64
}

pub fn edge_attribution(trades: &[ClosedTrade]) -> HashMap<EdgeClass, EdgeStats> {
    let mut out: HashMap<EdgeClass, EdgeStats> = HashMap::new();
    for trade in trades {
        let entry = out.entry(trade.edge_class).or_default();
        entry.n += 1;
        entry.expectancy += trade.pnl;
    }
    for stats in out.values_mut() {
        if stats.n > 0 {
            stats.expectancy /= Decimal::from(stats.n as u64);
        }
    }
    out
}

pub fn readiness(closed_trades: usize, calibration: f64, shadow: impl Into<String>) -> Readiness {
    Readiness {
        closed_trades,
        calibration,
        shadow: shadow.into(),
    }
}
