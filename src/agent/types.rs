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
    #[serde(default)]
    pub rationale: String,
}

impl QueenDecision {
    pub fn hold(reason: impl Into<String>) -> Self {
        Self {
            actions: Vec::new(),
            rationale: reason.into(),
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
