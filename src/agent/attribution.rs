//! What the Queen's realised trades say about each edge she claims.
//!
//! The playbook is edited on the strength of the journal and the calibration
//! record, but neither says which *declared edge* actually made money. This
//! module turns the closed-trade ledger into that statement, so the decision
//! prompt and the playbook proposal see the same numbers the operator's edge
//! attribution card does.

use std::collections::HashMap;
use std::fmt::Write as _;

use rust_decimal::Decimal;

use crate::agent::metrics::ClosedTrade;
use crate::agent::types::EdgeClass;

/// How many rows a rendered attribution block shows by default.
pub const MAX_RENDERED: usize = 6;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EdgeSummary {
    pub edge_class: EdgeClass,
    pub trades: usize,
    pub wins: usize,
    pub pnl: Decimal,
}

/// One row per edge class that actually closed a trade.
///
/// Sorted by net PnL descending, ties broken by the edge's name so two runs
/// over the same ledger render the same prompt.
pub fn summarize(trades: &[ClosedTrade]) -> Vec<EdgeSummary> {
    let mut rows: HashMap<EdgeClass, EdgeSummary> = HashMap::new();
    for trade in trades {
        let row = rows.entry(trade.edge_class).or_insert(EdgeSummary {
            edge_class: trade.edge_class,
            trades: 0,
            wins: 0,
            pnl: Decimal::ZERO,
        });
        row.trades += 1;
        // A break-even trade is not a win. The win rate is what the Queen
        // reads as evidence of skill, so the cut has to be strict.
        if trade.pnl > Decimal::ZERO {
            row.wins += 1;
        }
        row.pnl += trade.pnl;
    }
    let mut out: Vec<EdgeSummary> = rows.into_values().collect();
    out.sort_by(|a, b| {
        b.pnl
            .cmp(&a.pnl)
            .then_with(|| a.edge_class.as_str().cmp(b.edge_class.as_str()))
    });
    out
}

/// The prompt block. Empty history renders nothing at all, so a fresh account
/// does not grow a dangling header.
pub fn render(summaries: &[EdgeSummary], max: usize) -> String {
    if summaries.is_empty() {
        return String::new();
    }
    let mut out = String::from("EDGE ATTRIBUTION (realised, closed trades):");
    for row in summaries.iter().take(max) {
        let pnl = row.pnl.round_dp(2);
        let sign = if pnl >= Decimal::ZERO { "+" } else { "" };
        let pct = row
            .wins
            .checked_mul(100)
            .and_then(|n| n.checked_div(row.trades))
            .unwrap_or(0);
        let _ = write!(
            out,
            "\n- {}: {} trades, net {sign}{pnl:.2}, {pct}% win",
            row.edge_class.as_str(),
            row.trades
        );
    }
    let rest = summaries.len().saturating_sub(max);
    if rest > 0 {
        let _ = write!(out, "\n- ... {rest} more edge classes");
    }
    out
}
