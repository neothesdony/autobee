//! The hive's sensing shifts. One worker per evidence channel, each with a
//! fixed read-only tool subset and a required `metrics` object in its final
//! JSON. `evidence_report` (sizing) combines the numbers; this module only
//! defines the shifts.

use crate::agent::tools::ToolName;
use crate::agent::workers::WorkerSpec;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Channel {
    PriceStructure,
    Positioning,
    Flow,
    SelfReview,
}

impl Channel {
    pub fn name(self) -> &'static str {
        match self {
            Self::PriceStructure => "price-structure",
            Self::Positioning => "positioning",
            Self::Flow => "flow",
            Self::SelfReview => "self-review",
        }
    }

    pub fn question(self, coin: &str) -> String {
        match self {
            Self::PriceStructure => format!(
                "Assess {coin} price structure with market and indicators. \
                 Return {{\"actions\":[],\"rationale\":\"<numbers you used>\",\
                 \"metrics\":{{\"trend\":1}}}} where trend is 1 (up), 0 (flat), \
                 or -1 (down), judged from EMA20 slope, close vs EMA20, and \
                 recent higher or lower lows."
            ),
            Self::Positioning => format!(
                "Assess {coin} positioning with funding and open_interest. \
                 Return {{\"actions\":[],\"rationale\":\"<numbers you used>\",\
                 \"metrics\":{{\"funding_sign\":1,\"oi_delta_sign\":1}}}} where \
                 each sign is 1 (positive or rising), 0 (flat), or -1 (negative \
                 or falling)."
            ),
            Self::Flow => format!(
                "Scan recent news for {coin}. Return \
                 {{\"actions\":[],\"rationale\":\"<headlines and numbers>\",\
                 \"metrics\":{{\"news_sentiment\":1}}}} where news_sentiment is \
                 1 (bullish), 0 (neutral), or -1 (bearish) for {coin}."
            ),
            Self::SelfReview => {
                "Review recent decisions and calibration. Return \
                 {\"actions\":[],\"rationale\":\"<what the record shows>\",\
                 \"metrics\":{\"calibration_ok\":1}} where calibration_ok is 1 \
                 when recent calls are well calibrated, else 0."
                    .to_string()
            }
        }
    }

    pub fn tools(self) -> Vec<ToolName> {
        match self {
            Self::PriceStructure => vec![ToolName::Market, ToolName::Indicators],
            Self::Positioning => vec![ToolName::Funding, ToolName::OpenInterest],
            Self::Flow => vec![ToolName::News],
            Self::SelfReview => vec![ToolName::History, ToolName::Calibration],
        }
    }
}

/// A worker shift for one channel. Zero budget/deadline means "use the
/// service defaults" (`AGENT_WORKER_TOKENS`, `AGENT_WORKER_DEADLINE_MS`).
pub fn spec_for(channel: Channel, coin: &str) -> WorkerSpec {
    WorkerSpec {
        name: channel.name().to_string(),
        question: channel.question(coin),
        tools: channel.tools(),
        budget_tokens: 0,
        deadline_ms: 0,
    }
}

/// The per-coin shifts. `SelfReview` runs once per decision, not per symbol.
pub fn coin_channels() -> Vec<Channel> {
    vec![
        Channel::PriceStructure,
        Channel::Positioning,
        Channel::Flow,
    ]
}
