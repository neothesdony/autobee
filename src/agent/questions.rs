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

const GUARD_INSTRUCTIONS: &str = "Does this sentence state a limit the engine enforces in code, rather than a discretionary guideline for the trader?";

const GUARD_YES_MEANING: &str = "a rule the engine implements: a risk cap, a venue rejection, a mandatory stop, or a hard veto on an action";

const GUARD_NO_MEANING: &str = "a discretionary guideline the Queen may follow or ignore";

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
