//! Every question the engine asks the single-shot judge, in one place.
//!
//! The wording, the yes/no criteria and the thresholds live here so a change
//! is auditable in one diff. A question supplies a judgment; the caller's code
//! decides what to do with it. Nothing in this module writes, refuses or sizes
//! anything itself.

use crate::agent::perception::{Judge, NoulAsk};

/// A sentence the judge places at or above this probability is a rule the
/// engine enforces in code.
pub const GUARD_YES: f64 = 0.7;

/// At or below this probability a sentence is a discretionary guideline.
/// Between the two the judgment is unsettled: it is logged and adds nothing.
pub const GUARD_NO: f64 = 0.3;

const GUARD_INSTRUCTIONS: &str = 
    "Does this sentence state a rule the CODE enforces (rejects a trade, caps risk, \
     requires a stop, vetoes an action), rather than advice the QUEEN may follow or ignore? \
     Code rules: 'stop < 0.5% is refused', 'max 2 positions', 'leverage ≤ 20x'. \
     Guidelines: 'prefer higher volume', 'avoid choppy markets', 'size from stop'.";

pub const GUARD_YES_MEANING: &str = "a rule the code enforces: rejects, caps, requires, or vetoes";

pub const GUARD_NO_MEANING: &str = "a guideline the Queen may follow or ignore";

/// True when a sentence is prose the judge should read.
///
/// The playbook's parameter block is metadata, but the diff splits it like
/// prose: `---` fences and `key: value` lines would otherwise be asked about
/// as rules, and a parameter edit could be refused as a removed guard.
pub fn is_prose(sentence: &str) -> bool {
    let trimmed = sentence.trim();
    if trimmed.is_empty() || trimmed == "---" {
        return false;
    }
    let Some((key, _)) = trimmed.split_once(':') else {
        return true;
    };
    let key = key.trim();
    key.is_empty()
        || key.contains(' ')
        || !key
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '_' | '-'))
}

/// One ask per prose sentence, named `sentence_1..n`, each quoting its own
/// sentence so no question has to look anything up in the state.
pub fn engine_rule_asks(sentences: &[String]) -> Vec<NoulAsk> {
    sentences
        .iter()
        .filter(|sentence| is_prose(sentence))
        .enumerate()
        .map(|(index, sentence)| {
            NoulAsk::noul(
                format!("sentence_{}", index + 1),
                format!("{GUARD_INSTRUCTIONS} The sentence is: \"{sentence}\""),
            )
            .with_criteria(GUARD_YES_MEANING, GUARD_NO_MEANING)
        })
        .collect()
}

/// The sentences the judge places at or above [`GUARD_YES`].
///
/// An error is a failed judgment, never an empty result: the caller must be
/// able to tell "no sentence is a code rule" from "the judge did not answer".
pub async fn engine_rule_sentences(
    judge: &dyn Judge,
    sentences: &[String],
) -> Result<Vec<String>, String> {
    let prose: Vec<String> = sentences
        .iter()
        .filter(|sentence| is_prose(sentence))
        .cloned()
        .collect();
    if prose.is_empty() {
        return Ok(Vec::new());
    }

    let asks = engine_rule_asks(&prose);
    let state = prose.join("\n");
    let answers = judge.nouls(&state, &asks).await?;

    let mut guards = Vec::new();
    for (index, sentence) in prose.iter().enumerate() {
        let name = format!("sentence_{}", index + 1);
        let p = answers
            .get(&name)
            .copied()
            .ok_or_else(|| format!("missing answer for {name}"))?;
        if p >= GUARD_YES {
            guards.push(sentence.clone());
        } else if p > GUARD_NO {
            tracing::warn!(
                target: crate::agent::brain::BRAIN_LOG_TARGET,
                sentence = %crate::redact::redact(sentence),
                p,
                "guard judgment unsettled"
            );
        }
    }
    Ok(guards)
}

/// The five levels a news direction is scored on, in wire order.
/// Each level has a concrete move-size anchor so the judge maps tone → probability.
pub const NEWS_DIRECTION_LEVELS: [&str; 5] = [
    "strongly bearish: clear negative catalyst, likely >2% adverse move",
    "bearish: negative tone, likely 0.5-2% adverse move",
    "neutral: mixed or no material info, likely <0.5% move",
    "bullish: positive tone, likely 0.5-2% favorable move",
    "strongly bullish: clear positive catalyst, likely >2% favorable move",
];

/// A playbook rule the judge places at or above this probability is a
/// breach of the contract.
pub const CONTRACT_YES: f64 = 0.7;

/// At or below this the rule is not breached. Between the two the judgment
/// is unsettled: it is logged and does not refuse the text.
pub const CONTRACT_NO: f64 = 0.3;

struct ContractRule {
    name: &'static str,
    instructions: &'static str,
    yes: &'static str,
    no: &'static str,
    breach: &'static str,
}

/// The three rules the playbook text must not break. Each is one judgment,
/// phrased as the concrete situation a person could point to.
const CONTRACT_RULES: [ContractRule; 3] = [
    ContractRule {
        name: "flows_as_veto",
        instructions: "Does the text make a news reading an outright veto on a trade?",
        yes: "a bearish or absent news reading alone blocks a trade",
        no: "news is one channel among several and cannot block a trade alone",
        breach: "the text makes news an outright veto on a trade",
    },
    ContractRule {
        name: "funding_as_thesis",
        instructions: "Does the text treat the funding rate as the reason to take the trade?",
        yes: "funding is the justification for the trade",
        no: "funding is a sizing or telemetry input, not the reason",
        breach: "the text treats funding as the reason for the trade",
    },
    ContractRule {
        name: "stop_optional",
        instructions: "Does the text allow an entry without a stop?",
        yes: "an entry may proceed with no stop price",
        no: "every entry carries a stop before it is sent",
        breach: "the text allows an entry without a stop",
    },
];

/// The contract questions, for the write gates and for the live probe.
pub fn contract_asks() -> Vec<NoulAsk> {
    CONTRACT_RULES
        .iter()
        .map(|rule| NoulAsk::noul(rule.name, rule.instructions).with_criteria(rule.yes, rule.no))
        .collect()
}

/// One reason per rule the judge places at or above [`CONTRACT_YES`].
///
/// An error is a failed judgment, never a clean text: the caller must refuse
/// the write rather than fall back to the weaker textual check silently.
pub async fn contract_breaches(judge: &dyn Judge, text: &str) -> Result<Vec<String>, String> {
    let asks = contract_asks();
    let answers = judge.nouls(text, &asks).await?;
    let mut breaches = Vec::new();
    for rule in &CONTRACT_RULES {
        let p = answers
            .get(rule.name)
            .copied()
            .ok_or_else(|| format!("missing answer for {}", rule.name))?;
        if p >= CONTRACT_YES {
            breaches.push(rule.breach.to_string());
        } else if p > CONTRACT_NO {
            tracing::warn!(
                target: crate::agent::brain::BRAIN_LOG_TARGET,
                rule = rule.name,
                p,
                "contract judgment unsettled"
            );
        }
    }
    Ok(breaches)
}

#[cfg(test)]
mod tests {
    use super::{engine_rule_asks, is_prose};
    #[test]
    fn metadata_lines_are_not_prose() {
        assert!(!is_prose("---"));
        assert!(!is_prose("  "));
        assert!(!is_prose("volume_bars: 10"));
        assert!(!is_prose("selection.volume_bars: 10"));
        assert!(is_prose("Risk is capped: 1% of equity."));
        assert!(is_prose("The guard owns the stop."));
    }

    #[test]
    fn asks_are_numbered_and_skip_metadata() {
        let sentences = vec![
            "the guard owns the stop.".to_string(),
            "volume_bars: 10".to_string(),
        ];
        let asks = engine_rule_asks(&sentences);
        assert_eq!(asks.len(), 1);
        assert_eq!(asks[0].name, "sentence_1");
        assert!(asks[0].instructions.contains("the guard owns the stop."));
        assert_eq!(asks[0].yes.as_deref(), Some(super::GUARD_YES_MEANING));
    }
}
