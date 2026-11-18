//! A symmetric correlation cap on new risk.
//!
//! The playbook's "one correlated position per direction" was prose until
//! this module: a second BTC/ETH/SOL long is one factor bet, not two. The cap
//! is a position-count rule, not a percentage risk cap; there is no risk unit
//! to aggregate.

use std::collections::HashMap;

use rust_decimal::Decimal;
use rust_decimal::prelude::ToPrimitive;

use crate::exchange::types::{MarketApi, Side};
use crate::ledger::Position;

pub const CORRELATION_THRESHOLD: f64 = 0.7;
pub const CORRELATION_BARS: usize = 30;
pub const MIN_RETURNS: usize = 20;
const DAY_MS: i64 = 86_400_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CorrelationVeto {
    Clear,
    Correlated(String),
    Unreadable(String),
}

/// Daily returns from completed closes. A non-positive close makes the whole
/// series unreadable instead of quietly shifting the alignment.
#[must_use]
pub fn returns_from_closes(closes: &[Decimal]) -> Option<Vec<f64>> {
    let mut out = Vec::with_capacity(closes.len().saturating_sub(1));
    for pair in closes.windows(2) {
        let previous = pair[0].to_f64()?;
        let current = pair[1].to_f64()?;
        if previous <= 0.0 || current <= 0.0 {
            return None;
        }
        out.push((current - previous) / previous);
    }
    Some(out)
}

/// Pearson correlation. `None` for a length mismatch, too few observations,
/// non-finite input, or a zero-variance series.
#[must_use]
pub fn pearson(a: &[f64], b: &[f64]) -> Option<f64> {
    if a.len() != b.len() || a.len() < MIN_RETURNS {
        return None;
    }
    if a.iter().chain(b).any(|value| !value.is_finite()) {
        return None;
    }
    let n = a.len() as f64;
    let mean_a = a.iter().sum::<f64>() / n;
    let mean_b = b.iter().sum::<f64>() / n;
    let mut covariance = 0.0;
    let mut variance_a = 0.0;
    let mut variance_b = 0.0;
    for (x, y) in a.iter().zip(b) {
        let dx = x - mean_a;
        let dy = y - mean_b;
        covariance += dx * dy;
        variance_a += dx * dx;
        variance_b += dy * dy;
    }
    if variance_a <= f64::EPSILON || variance_b <= f64::EPSILON {
        return None;
    }
    Some(covariance / (variance_a.sqrt() * variance_b.sqrt()))
}

/// The first same-direction peer whose |rho| clears the threshold, in symbol
/// order. Missing or undefined returns are unreadable, never "uncorrelated".
#[must_use]
#[allow(clippy::implicit_hasher)]
pub fn correlated_peer(
    returns: &HashMap<String, Vec<f64>>,
    positions: &HashMap<String, Position>,
    candidate: &str,
    side: Side,
) -> CorrelationVeto {
    let Some(candidate_returns) = returns.get(candidate) else {
        return CorrelationVeto::Unreadable(format!("no daily returns for {candidate}"));
    };
    let mut peers: Vec<&Position> = positions
        .values()
        .filter(|position| position.side == side && position.symbol != candidate)
        .collect();
    peers.sort_by(|a, b| a.symbol.cmp(&b.symbol));
    for peer in peers {
        let Some(peer_returns) = returns.get(&peer.symbol) else {
            return CorrelationVeto::Unreadable(format!("no daily returns for {}", peer.symbol));
        };
        match pearson(candidate_returns, peer_returns) {
            Some(rho) if rho.abs() >= CORRELATION_THRESHOLD => {
                return CorrelationVeto::Correlated(peer.symbol.clone());
            }
            Some(_) => {}
            None => {
                return CorrelationVeto::Unreadable(format!(
                    "correlation undefined for {} and {}",
                    candidate, peer.symbol
                ));
            }
        }
    }
    CorrelationVeto::Clear
}

/// Fetch the daily series and apply the cap. No same-direction positions is
/// `Clear` without a fetch; any fetch or data failure is `Unreadable`.
#[allow(clippy::implicit_hasher)]
pub async fn correlation_veto(
    market: &dyn MarketApi,
    candidate: &str,
    side: Side,
    positions: &HashMap<String, Position>,
) -> CorrelationVeto {
    let peers: Vec<String> = {
        let mut peers: Vec<String> = positions
            .values()
            .filter(|position| position.side == side && position.symbol != candidate)
            .map(|position| position.symbol.clone())
            .collect();
        peers.sort();
        peers
    };
    if peers.is_empty() {
        return CorrelationVeto::Clear;
    }

    let mut symbols = vec![candidate.to_string()];
    symbols.extend(peers);
    let mut returns = HashMap::new();
    let now = chrono::Utc::now().timestamp_millis();
    for symbol in &symbols {
        let candles = match market.candles(symbol, "1d", CORRELATION_BARS + 1).await {
            Ok(candles) => candles,
            Err(err) => {
                return CorrelationVeto::Unreadable(format!("{symbol}: {err}"));
            }
        };
        let completed = crate::market::candles::completed_bars_with(&candles, now, DAY_MS);
        let closes: Vec<Decimal> = completed.iter().map(|candle| candle.close).collect();
        let Some(series) = returns_from_closes(&closes) else {
            return CorrelationVeto::Unreadable(format!("{symbol}: non-positive daily close"));
        };
        if series.len() < MIN_RETURNS {
            return CorrelationVeto::Unreadable(format!(
                "{symbol}: fewer than {MIN_RETURNS} daily returns"
            ));
        }
        returns.insert(symbol.clone(), series);
    }
    correlated_peer(&returns, positions, candidate, side)
}
