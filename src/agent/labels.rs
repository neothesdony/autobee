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
/// It names the outcome (close against the current mark), the horizon (four
/// completed 15m bars) and the comparison, so an answer is a forecast that can
/// be scored rather than a preference for a side. The checkpoint's own labels
/// (`LONG`/`SHORT`/`HOLD`) are kept, and the descriptions define them as
/// direction over that window.
pub const RECOMMENDATION_INSTRUCTIONS: &str = "Over the next 60 minutes (four completed 15m bars), will this coin's close be above its current mark?";

/// The three options the recommendation question offers.
///
/// Swapping the order is the second encoding the cycle's fast path confirms a
/// `HOLD` with; the first pass averages both orders, because the guide says
/// option order moves the answer on every checkpoint.
pub const RECOMMENDATION_OPTIONS: [ChoiceOption<'static>; 3] = [
    ChoiceOption {
        label: "LONG",
        description: "the close is more likely above the mark than below it over the next 60 minutes",
    },
    ChoiceOption {
        label: "SHORT",
        description: "the close is more likely below the mark than above it over the next 60 minutes",
    },
    ChoiceOption {
        label: "HOLD",
        description: "no clear direction over the next 60 minutes: the two outcomes are close",
    },
];

/// Past this many options the model's distributions degrade, and a relevance
/// threshold fitted at one option count does not transfer to another.
pub const NEWS_MAX_OPTIONS: usize = 12;

/// The `(yes, no)` meanings for the news-direction noul, naming both sides.
///
/// A noul that asks whether something is "bullish" and names no sides is the
/// documented shape that can answer no for every state at full confidence.
#[must_use]
pub fn direction_criteria(coin: &str) -> (String, String) {
    (
        format!("the headlines are bullish for {coin}"),
        format!("the headlines are bearish for {coin}, or they give no direction"),
    )
}

/// The `(yes, no)` meanings for the macro-feed noul, naming both sides.
#[must_use]
pub const fn macro_direction_criteria() -> (&'static str, &'static str) {
    (
        "the headlines read bullish for crypto overall",
        "the headlines read bearish or directionless for crypto overall",
    )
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
    fn both_direction_questions_name_both_sides() {
        let (yes, no) = direction_criteria("BTCUSDT");
        assert!(yes.contains("bullish") && yes.contains("BTCUSDT"));
        assert!(no.contains("bearish") && no.contains("BTCUSDT"));

        let (yes, no) = macro_direction_criteria();
        assert!(yes.contains("bullish"));
        assert!(no.contains("bearish"));
    }
}
