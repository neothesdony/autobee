//! The label vocabulary every judge question uses.
//!
//! A label is code-owned: the model returns it verbatim, the description is
//! what the model reads, and a label this module does not know is no
//! judgement.

/// The three labels the per-coin recommendation answers, and the answer must
/// be one of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecommendationLabel {
    Long,
    Short,
    Hold,
}

impl RecommendationLabel {
    /// The label exactly as it is sent to the judge.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Long => "LONG",
            Self::Short => "SHORT",
            Self::Hold => "HOLD",
        }
    }

    /// The label an answer names, or `None` when the answer is not one of ours.
    ///
    /// Exact match only: a server or a fine-tune that answers `KEEP`, `Long`,
    /// or `no_edge` has not answered this question, and reading it as an
    /// answer would be a judgement the engine never asked for.
    #[must_use]
    pub fn from_choice_label(label: &str) -> Option<Self> {
        match label {
            "LONG" => Some(Self::Long),
            "SHORT" => Some(Self::Short),
            "HOLD" => Some(Self::Hold),
            _ => None,
        }
    }
}

impl std::fmt::Display for RecommendationLabel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// One option of a `choice` question: the string the model returns and the
/// text it reads.
///
/// The description is required because a bare label gives the model nothing to
/// distinguish the options.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChoiceOption<'a> {
    pub label: &'a str,
    pub description: &'a str,
}

/// The horizon the direction question is scored over. A label with no horizon
/// cannot be calibrated: the answer is a probability of a price outcome over
/// this window, and the outcome archive is scored at the same window.
pub const DIRECTION_HORIZON_MINUTES: u32 = 60;

/// The per-coin direction question.
///
/// Forecast framing: probability that close > mid-price over 4 completed 15m bars.
/// The state contains 1h/15m/5m/1m structure, volume, and flow.
/// Answer is a calibrated probability, not a preference.
pub const RECOMMENDATION_INSTRUCTIONS: &str = 
    "Forecast: over the next 4 completed 15m bars (60 minutes), \
     what is the probability this coin's close > current mid-price? \
     The state below contains 1h/15m/5m/1m structure, volume, and flow. \
     Answer is a calibrated probability, not a preference.";

/// The three options the recommendation question offers (V1 — deprecated).
///
/// The wire id the V1 recommendation question is asked under.
///
/// Laya keys the fitted heads and the per-question calibration by this id, so
/// the runtime has to send the same string the fit used. Ask it as anything
/// else and the answer comes back from the raw engine, uncalibrated.
pub const GATE_QUESTION_ID: &str = "gate";

/// The wire id the V2 direction question is asked under.
pub const DIRECTION_QUESTION_ID: &str = "gate_v2";

/// Explicit probability thresholds make labels mutually exclusive and
/// collectively exhaustive. Swapping order is the second encoding for
/// presentation-invariance (guide: option order moves answer on every checkpoint).
pub const RECOMMENDATION_OPTIONS: [ChoiceOption<'static>; 3] = [
    ChoiceOption {
        label: "LONG",
        description: "P(close > mid) ≥ 0.60 — clear bullish edge over 60 min",
    },
    ChoiceOption {
        label: "SHORT",
        description: "P(close > mid) ≤ 0.40 — clear bearish edge over 60 min",
    },
    ChoiceOption {
        label: "HOLD",
        description: "0.40 < P(close > mid) < 0.60 — no tradable edge",
    },
];

/// Two-option direction question for V2 perception gate.
///
/// No HOLD option — the model must pick a direction. Code enforces the
/// probability thresholds by checking P(up) in both option orders.
/// Forward: up-first. Reversed: down-first. Agreement required.
pub const DIRECTION_2WAY_INSTRUCTIONS: &str = 
    "Forecast: over the next 4 completed 15m bars (60 minutes), \
     which way does this coin's close move relative to the current mid-price? \
     The state contains 1h/15m/5m/1m structure, volume, and flow.";

pub const DIRECTION_2WAY_OPTIONS_FORWARD: [ChoiceOption<'static>; 2] = [
    ChoiceOption {
        label: "UP",
        description: "close > mid-price",
    },
    ChoiceOption {
        label: "DOWN",
        description: "close < mid-price",
    },
];

pub const DIRECTION_2WAY_OPTIONS_REVERSED: [ChoiceOption<'static>; 2] = [
    ChoiceOption {
        label: "DOWN",
        description: "close < mid-price",
    },
    ChoiceOption {
        label: "UP",
        description: "close > mid-price",
    },
];

/// Past this many options the model's distributions degrade, and a relevance
/// threshold fitted at one option count does not transfer to another.
pub const NEWS_MAX_OPTIONS: usize = 12;

/// The gate question: opportunity vs no_edge, asked over one coin's state.
///
/// The criteria labels are the training labels the vegaml head learns:
/// `opportunity` means a tradable edge exists; `no_edge` means it does not.
/// The model's answer is mapped from the wire label `LONG`/`SHORT` →
/// `opportunity`, `HOLD` → `no_edge` before it lands in a training row.
pub const GATE_INSTRUCTIONS: &str =
    "Is there a tradable edge for this coin over the next 60 minutes? \
     Answer opportunity if price structure and flow agree on a side with a \
     confirmed trigger; answer no_edge otherwise.";

pub const GATE_OPTIONS: [ChoiceOption<'static>; 2] = [
    ChoiceOption {
        label: "opportunity",
        description: "A tradable edge exists — structure and flow agree, \
                     trigger confirmed, worth opening new risk now.",
    },
    ChoiceOption {
        label: "no_edge",
        description: "No tradable edge — channels disagree or are too weak \
                     to trade, stay flat.",
    },
];

/// The gate question as the wire object a training row carries.
///
/// Mirrors `recommendation_question()`: the same table the runtime sends,
/// so a fine-tune cannot learn a question the engine does not ask.
#[must_use]
pub fn gate_question() -> serde_json::Value {
    let criteria: serde_json::Map<String, serde_json::Value> = GATE_OPTIONS
        .iter()
        .map(|option| {
            (
                option.label.to_string(),
                serde_json::Value::from(option.description),
            )
        })
        .collect();
    serde_json::json!({
        "type": "choice",
        "instructions": GATE_INSTRUCTIONS,
        "criteria": criteria,
    })
}

/// Map a wire label to its vegaml training label.
///
/// `LONG` and `SHORT` both mean an opportunity was taken; `HOLD` means no
/// edge. Anything else is unknown and maps to `None`.
#[must_use]
pub fn label_to_vegaml_gold(label: &str) -> Option<&'static str> {
    match label {
        "LONG" | "SHORT" => Some("opportunity"),
        "HOLD" => Some("no_edge"),
        _ => None,
    }
}

/// The recommendation question as the wire object a training row carries.
///
/// The same table the runtime sends, so a fine-tune cannot learn a question
/// the engine does not ask.
#[must_use]
pub fn recommendation_question() -> serde_json::Value {
    let criteria: serde_json::Map<String, serde_json::Value> = RECOMMENDATION_OPTIONS
        .iter()
        .map(|option| {
            (
                option.label.to_string(),
                serde_json::Value::from(option.description),
            )
        })
        .collect();
    serde_json::json!({
        "type": "choice",
        "instructions": RECOMMENDATION_INSTRUCTIONS,
        "criteria": criteria,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_recommendation_question_carries_the_table() {
        let question = recommendation_question();
        assert_eq!(question["type"], "choice");
        assert_eq!(question["instructions"], RECOMMENDATION_INSTRUCTIONS);
        for option in RECOMMENDATION_OPTIONS {
            assert_eq!(question["criteria"][option.label], option.description);
        }
    }

    #[test]
    fn every_recommendation_option_parses_back_to_its_label() {
        assert_eq!(
            RecommendationLabel::from_choice_label(RECOMMENDATION_OPTIONS[0].label),
            Some(RecommendationLabel::Long)
        );
        assert_eq!(
            RecommendationLabel::from_choice_label(RECOMMENDATION_OPTIONS[1].label),
            Some(RecommendationLabel::Short)
        );
        assert_eq!(
            RecommendationLabel::from_choice_label(RECOMMENDATION_OPTIONS[2].label),
            Some(RecommendationLabel::Hold)
        );
    }

    #[test]
    fn a_label_is_read_only_in_its_canonical_spelling() {
        assert_eq!(RecommendationLabel::Long.as_str(), "LONG");
        assert_eq!(
            RecommendationLabel::from_choice_label("LONG"),
            Some(RecommendationLabel::Long)
        );
        assert_eq!(RecommendationLabel::from_choice_label("Long"), None);
        assert_eq!(RecommendationLabel::from_choice_label("long"), None);
        assert_eq!(RecommendationLabel::from_choice_label("KEEP"), None);
        assert_eq!(RecommendationLabel::from_choice_label("no_edge"), None);
    }

    #[test]
    fn every_recommendation_option_is_described() {
        for (index, option) in RECOMMENDATION_OPTIONS.iter().enumerate() {
            assert!(
                !option.description.trim().is_empty(),
                "{} is bare",
                option.label
            );
            for other in &RECOMMENDATION_OPTIONS[index + 1..] {
                assert_ne!(option.description, other.description);
            }
        }
    }

    #[test]
    fn the_gate_question_carries_the_table() {
        let question = gate_question();
        assert_eq!(question["type"], "choice");
        assert_eq!(question["instructions"], GATE_INSTRUCTIONS);
        for option in GATE_OPTIONS {
            assert_eq!(question["criteria"][option.label], option.description);
        }
        assert_eq!(question["criteria"].as_object().map(|m| m.len()), Some(GATE_OPTIONS.len()));
    }

    #[test]
    fn label_to_vegaml_gold_maps_long_and_short_to_opportunity() {
        assert_eq!(
            label_to_vegaml_gold("LONG"),
            Some("opportunity")
        );
        assert_eq!(
            label_to_vegaml_gold("SHORT"),
            Some("opportunity")
        );
        assert_eq!(
            label_to_vegaml_gold("HOLD"),
            Some("no_edge")
        );
        assert_eq!(label_to_vegaml_gold("KEEP"), None);
        assert_eq!(label_to_vegaml_gold("no_edge"), None);
        assert_eq!(label_to_vegaml_gold("long"), None);
    }
}
