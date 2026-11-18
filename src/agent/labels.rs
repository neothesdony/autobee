//! The label vocabulary every judge question uses.
//!
//! A label is code-owned: the model returns it verbatim, the description is
//! what the model reads, and a label this module does not know is no
//! judgement.

/// The two labels the perception gate offers, and the answer must be one of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PerceptionLabel {
    Opportunity,
    NoEdge,
}

impl PerceptionLabel {
    /// The label exactly as it is sent to the judge.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Opportunity => "opportunity",
            Self::NoEdge => "no_edge",
        }
    }

    /// The label an answer names, or `None` when the answer is not one of ours.
    ///
    /// Exact match only: a server or a fine-tune that answers `KEEP`,
    /// `No_Edge`, or `no edge` has not answered this question, and reading it
    /// as an answer would be a judgement the engine never asked for.
    #[must_use]
    pub fn from_choice_label(label: &str) -> Option<Self> {
        match label {
            "opportunity" => Some(Self::Opportunity),
            "no_edge" => Some(Self::NoEdge),
            _ => None,
        }
    }
}

impl std::fmt::Display for PerceptionLabel {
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

/// The perception gate's question.
pub const PERCEPTION_INSTRUCTIONS: &str =
    "Is there a tradable opportunity right now, or is there no edge?";

/// The two options the gate offers, in the order the first reading asks them.
/// Swapping them is the second encoding the confirm call uses.
pub const PERCEPTION_OPTIONS: [ChoiceOption<'static>; 2] = [
    ChoiceOption {
        label: "opportunity",
        description: "a tradable edge the sensed channels agree on, worth opening new risk now",
    },
    ChoiceOption {
        label: "no_edge",
        description: "no such edge: the channels disagree, or are too weak to trade",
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

/// The perception gate's question as the wire object a training row carries.
///
/// The same table the runtime sends, so a fine-tune cannot learn a question
/// the engine does not ask.
#[must_use]
pub fn perception_question() -> serde_json::Value {
    let criteria: serde_json::Map<String, serde_json::Value> = PERCEPTION_OPTIONS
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
        "instructions": PERCEPTION_INSTRUCTIONS,
        "criteria": criteria,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_perception_question_carries_the_table() {
        let question = perception_question();
        assert_eq!(question["type"], "choice");
        assert_eq!(question["instructions"], PERCEPTION_INSTRUCTIONS);
        assert_eq!(
            question["criteria"]["opportunity"],
            PERCEPTION_OPTIONS[0].description
        );
        assert_eq!(
            question["criteria"]["no_edge"],
            PERCEPTION_OPTIONS[1].description
        );
    }

    #[test]
    fn every_perception_option_parses_back_to_its_label() {
        assert_eq!(
            PerceptionLabel::from_choice_label(PERCEPTION_OPTIONS[0].label),
            Some(PerceptionLabel::Opportunity)
        );
        assert_eq!(
            PerceptionLabel::from_choice_label(PERCEPTION_OPTIONS[1].label),
            Some(PerceptionLabel::NoEdge)
        );
    }

    #[test]
    fn a_label_is_read_only_in_its_canonical_spelling() {
        assert_eq!(PerceptionLabel::NoEdge.as_str(), "no_edge");
        assert_eq!(
            PerceptionLabel::from_choice_label("no_edge"),
            Some(PerceptionLabel::NoEdge)
        );
        assert_eq!(PerceptionLabel::from_choice_label("No_Edge"), None);
        assert_eq!(PerceptionLabel::from_choice_label("no edge"), None);
        assert_eq!(PerceptionLabel::from_choice_label("KEEP"), None);
    }

    #[test]
    fn every_perception_option_is_described() {
        for option in PERCEPTION_OPTIONS {
            assert!(
                !option.description.trim().is_empty(),
                "{} is bare",
                option.label
            );
        }
        assert_ne!(
            PERCEPTION_OPTIONS[0].description,
            PERCEPTION_OPTIONS[1].description
        );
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
