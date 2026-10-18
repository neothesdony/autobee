use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

pub use crate::exchange::types::Side;

/// Which declared edge a trade expresses (spec §2.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum EdgeClass {
    Funding,
    Basis,
    Microstructure,
    Trend,
    MeanReversion,
    News,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Action {
    Open,
    Add,
    Trim,
    Close,
    Hold,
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
    /// Required: a trade with no declared edge holds instead.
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
