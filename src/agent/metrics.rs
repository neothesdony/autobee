use std::collections::HashMap;

use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use crate::agent::types::EdgeClass;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClosedTrade {
    pub coin: String,
    pub edge_class: EdgeClass,
    pub pnl: Decimal,
    pub ts: i64,
    /// A trim realises PnL but leaves the position open. It belongs in edge
    /// attribution; it is not a closed trade, and the board has to say so.
    #[serde(default)]
    pub partial: bool,
    /// Realised PnL divided by the cash risked at open. `None` when the entry,
    /// stop or notional was never recorded, or on a trim.
    #[serde(default)]
    pub r_multiple: Option<Decimal>,
}

#[derive(Debug, Clone, Default)]
pub struct EdgeStats {
    pub n: usize,
    pub expectancy: Decimal,
}

/// The book's realised record for one setup class, as the recommendation card
/// reports it.
///
/// `avg_r` is `None` when no closed trade in the class carries an R multiple:
/// a missing denominator is not a zero, and a card that printed `0.00` would
/// read as a measured break-even.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClassStat {
    pub edge_class: String,
    pub n: u32,
    pub wins: u32,
    pub avg_r: Option<f64>,
    pub net: Decimal,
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
