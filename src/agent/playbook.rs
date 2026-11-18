//! The playbook body contract.
//!
//! The playbook is subordinate to the core rules, so the text that is allowed
//! into the memory pack is checked before it is stored or activated. The
//! validator is deliberately textual: it catches the known contradictions the
//! model has actually written (a news veto, funding as the thesis, optional
//! stops) rather than trying to parse intent.

/// Sections every playbook body must contain, by exact heading token.
pub const REQUIRED_SECTIONS: [&str; 5] = [
    "edge_thesis",
    "risk_model",
    "selection",
    "invalidation",
    "tool_preferences",
];

/// The body cap. 500 leaves room to state the code contract without turning
/// the playbook into the code.
pub const MAX_WORDS: usize = 500;

/// Phrases that contradict core rules 3-5. Matched case-insensitively.
const FORBIDDEN_PHRASES: [&str; 4] = [
    "skip names with no coin-specific news",
    "flow absent, not neutral",
    "funding is the thesis",
    "without a stop",
];

/// Check a playbook body against the section, length, and contradiction
/// contract. Returns every reason, not just the first.
pub fn validate_playbook_body(body: &str) -> Result<(), Vec<String>> {
    let mut reasons = Vec::new();

    let headings: Vec<String> = body
        .lines()
        .filter_map(|line| line.trim_start().strip_prefix("## "))
        .map(|heading| {
            heading
                .split_whitespace()
                .next()
                .unwrap_or_default()
                .trim()
                .to_lowercase()
        })
        .collect();

    for required in REQUIRED_SECTIONS {
        if !headings.iter().any(|h| h == required) {
            reasons.push(format!("missing required section `## {required}`"));
        }
    }

    let words = crate::agent::levels::strip_gate_block(body)
        .split_whitespace()
        .count();
    if words > MAX_WORDS {
        reasons.push(format!("body is {words} words; the cap is {MAX_WORDS}"));
    }

    // The parameter block drives the live gate, so a typo in it would silently
    // fall back to code defaults while the prose claims otherwise. Refuse the
    // body instead.
    if let Err(param_reasons) = crate::agent::levels::parse_gate_params(body) {
        reasons.extend(param_reasons);
    }

    let lower = body.to_lowercase();
    for phrase in FORBIDDEN_PHRASES {
        if lower.contains(phrase) {
            reasons.push(format!("forbidden phrase: \"{phrase}\""));
        }
    }

    if reasons.is_empty() {
        Ok(())
    } else {
        Err(reasons)
    }
}

/// The full contract: the textual checks, then — when a judge is wired —
/// the judged rules. A judge failure refuses the body: this text gates
/// money, and a silent fallback to the weaker check is worse than a refusal.
pub async fn validate_playbook_body_with_judge(
    judge: Option<&dyn crate::agent::perception::Judge>,
    body: &str,
) -> Result<(), Vec<String>> {
    validate_playbook_body(body)?;
    let Some(judge) = judge else {
        return Ok(());
    };
    match crate::agent::questions::contract_breaches(judge, body).await {
        Ok(reasons) if reasons.is_empty() => Ok(()),
        Ok(reasons) => Err(reasons),
        Err(err) => Err(vec![format!("judgment unavailable: {err}")]),
    }
}
