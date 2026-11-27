use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

pub use crate::exchange::types::Side;

/// Which declared edge a trade expresses (spec §2.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum EdgeClass {
    Funding,
    Basis,
    Microstructure,
    Trend,
    MeanReversion,
    News,
    /// Catch-all for a missing or unknown edge. Jev re-classifies from the
    /// thesis; if it cannot, the trade stays "unexplained" rather than being
    /// rejected at the serde boundary.
    #[default]
    #[serde(other)]
    Other,
}

impl EdgeClass {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Funding => "funding",
            Self::Basis => "basis",
            Self::Microstructure => "microstructure",
            Self::Trend => "trend",
            Self::MeanReversion => "mean-reversion",
            Self::News => "news",
            Self::Other => "other",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "funding" => Self::Funding,
            "basis" => Self::Basis,
            "microstructure" => Self::Microstructure,
            "trend" => Self::Trend,
            "mean-reversion" => Self::MeanReversion,
            "news" => Self::News,
            "other" => Self::Other,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Action {
    Open,
    Add,
    Trim,
    Close,
    Hold,
    /// An action the engine does not recognise. `#[serde(other)]` maps every
    /// unknown string onto this variant, so one bad action cannot fail the
    /// deserialisation of the whole array. `partition_actions` drops it, so
    /// it never reaches an order.
    #[serde(other)]
    Unknown,
}

/// One think cycle's decision. Empty `actions` is a hold.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QueenDecision {
    #[serde(default)]
    pub actions: Vec<QueenIntent>,
    /// The card coins this decision accounts for.
    ///
    /// A flat-book hold must name every card; the loop refuses once and asks
    /// again when one is missing. An order is never gated by this list.
    #[serde(default)]
    pub reviewed: Vec<ReviewedCoin>,
    #[serde(default)]
    pub rationale: String,
}

impl QueenDecision {
    pub fn hold(reason: impl Into<String>) -> Self {
        Self {
            actions: Vec::new(),
            reviewed: Vec::new(),
            rationale: reason.into(),
        }
    }
}

/// One card coin a decision accounted for.
///
/// The older shape is a bare symbol; it still parses so old decisions read,
/// but a flat-book hold that uses it has not said which reading gated the
/// coin, so the coverage gate treats it as a shortfall.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ReviewedCoin {
    Name(String),
    Gate { coin: String, gate: String },
}

impl ReviewedCoin {
    #[must_use]
    pub fn coin(&self) -> &str {
        match self {
            Self::Name(coin) => coin,
            Self::Gate { coin, .. } => coin,
        }
    }

    #[must_use]
    pub fn gate(&self) -> Option<&str> {
        match self {
            Self::Name(_) => None,
            Self::Gate { gate, .. } => Some(gate),
        }
    }

    /// True when the entry carries a non-blank gate clause.
    #[must_use]
    pub fn has_gate(&self) -> bool {
        self.gate().is_some_and(|gate| !gate.trim().is_empty())
    }
}

/// What one decision turn examined: the board it was shown, the coins it asked
/// a tool about, and the cards its decision accounted for.
///
/// `cards` and `coins` are telemetry: a cycle that saw ten cards and read one
/// coin is visible instead of inferred from the rationale. `reviewed` is the
/// hold gate's accounting: a flat-book, order-free hold must name every card,
/// and the loop refuses it once when one is missing. An order is never gated.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Coverage {
    /// Recommendation cards the turn was shown.
    pub cards: usize,
    /// Distinct coins the turn asked a tool about, in first-seen order.
    pub coins: Vec<String>,
    /// The card coins the decision named in `reviewed`.
    pub reviewed: Vec<String>,
}

impl Coverage {
    /// Record one coin once, keeping the order it was first read in.
    pub fn note(&mut self, coin: &str) {
        if !coin.is_empty() && !self.coins.iter().any(|seen| seen == coin) {
            self.coins.push(coin.to_string());
        }
    }

    /// How many distinct coins the turn read.
    #[must_use]
    pub fn inspected(&self) -> usize {
        self.coins.len()
    }
}

/// Queen's floor decision on the 0.5% cost floor (prose rule).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FloorDecision {
    Admit,
    Reject,
    Override,
}

impl Default for FloorDecision {
    fn default() -> Self {
        Self::Admit
    }
}

impl std::fmt::Display for FloorDecision {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Admit => write!(f, "admit"),
            Self::Reject => write!(f, "reject"),
            Self::Override => write!(f, "override"),
        }
    }
}

impl std::str::FromStr for FloorDecision {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.to_lowercase().as_str() {
            "admit" => Ok(Self::Admit),
            "reject" => Ok(Self::Reject),
            "override" => Ok(Self::Override),
            _ => Err(format!("invalid floor_decision: {s}")),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QueenIntent {
    pub action: Action,
    #[serde(default)]
    pub coin: Option<String>,
    #[serde(default)]
    pub side: Option<Side>,
    /// Notional, chosen from equity. Money, so `Decimal`.
    #[serde(default)]
    pub size_usd: Option<Decimal>,
    #[serde(default)]
    pub leverage: Option<f64>,
    #[serde(default)]
    pub stop_px: Option<Decimal>,
    #[serde(default)]
    pub take_profit_px: Option<Decimal>,
    /// Missing/unknown maps to `Other`; Jev re-classifies from the thesis.
    #[serde(default)]
    pub edge_class: EdgeClass,
    #[serde(default)]
    pub thesis: String,
    #[serde(default)]
    pub invalidation: String,
    /// 0..1, self-reported, tracked for calibration.
    #[serde(default)]
    pub confidence: f64,
    #[serde(default)]
    pub evidence: Vec<String>,
    /// Queen's decision on the 0.5% prose floor (admit/reject/override).
    #[serde(default)]
    pub floor_decision: FloorDecision,
    /// Free-text reason for the floor decision.
    #[serde(default)]
    pub floor_reason: String,
    /// Stop distance as % of entry price (computed at entry).
    #[serde(default)]
    pub stop_distance_pct: Option<f64>,
    /// Target multiple in R (e.g., 6.96).
    #[serde(default)]
    pub target_multiple: Option<f64>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_edge_class_defaults_to_other() {
        let intent: QueenIntent = serde_json::from_str(r#"{"action":"hold"}"#).unwrap();
        assert_eq!(intent.edge_class, EdgeClass::Other);
    }

    #[test]
    fn unknown_edge_class_defaults_to_other() {
        let intent: QueenIntent =
            serde_json::from_str(r#"{"action":"hold","edge_class":"momentum"}"#).unwrap();
        assert_eq!(intent.edge_class, EdgeClass::Other);
    }

    #[test]
    fn known_edge_class_round_trips() {
        let intent: QueenIntent =
            serde_json::from_str(r#"{"action":"hold","edge_class":"mean-reversion"}"#).unwrap();
        assert_eq!(intent.edge_class, EdgeClass::MeanReversion);
    }
}
