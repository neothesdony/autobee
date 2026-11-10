use autobees::agent::playbook::validate_playbook_body;

use std::fmt::Write as _;

fn body(sections: &[(&str, &str)]) -> String {
    let mut out = String::new();
    for (h, b) in sections {
        let _ = writeln!(out, "## {h}\n{b}");
    }
    out
}

#[test]
fn rejects_a_missing_section() {
    let b = body(&[
        ("edge_thesis", "x"),
        ("risk_model", "x"),
        ("selection", "x"),
        ("invalidation", "x"),
    ]);
    let err = validate_playbook_body(&b).unwrap_err();
    assert!(err.iter().any(|e| e.contains("tool_preferences")));
}

#[test]
fn rejects_more_than_400_words() {
    let b = body(&[
        ("edge_thesis", &"word ".repeat(401)),
        ("risk_model", "x"),
        ("selection", "x"),
        ("invalidation", "x"),
        ("tool_preferences", "x"),
    ]);
    assert!(validate_playbook_body(&b).is_err());
}

#[test]
fn rejects_the_news_veto() {
    let b = body(&[
        ("edge_thesis", "x"),
        ("risk_model", "x"),
        (
            "selection",
            "Skip names with no coin-specific news: flow absent, not neutral.",
        ),
        ("invalidation", "x"),
        ("tool_preferences", "x"),
    ]);
    assert!(validate_playbook_body(&b).is_err());
}

#[test]
fn rejects_funding_as_the_thesis() {
    let b = body(&[
        ("edge_thesis", "Funding is the thesis."),
        ("risk_model", "x"),
        ("selection", "x"),
        ("invalidation", "x"),
        ("tool_preferences", "x"),
    ]);
    assert!(validate_playbook_body(&b).is_err());
}

#[test]
fn rejects_stop_optional_language() {
    let b = body(&[
        ("edge_thesis", "x"),
        ("risk_model", "Stops are optional; trade without a stop."),
        ("selection", "x"),
        ("invalidation", "x"),
        ("tool_preferences", "x"),
    ]);
    assert!(validate_playbook_body(&b).is_err());
}

#[test]
fn accepts_a_well_formed_body() {
    let b = body(&[
        ("edge_thesis", "Fade confirmed extension."),
        ("risk_model", "Risk at the stop is capped by the code."),
        ("selection", "Two agreeing channels."),
        ("invalidation", "Exit on the structure break."),
        ("tool_preferences", "Indicators on 15m and 1h."),
    ]);
    assert!(validate_playbook_body(&b).is_ok());
}
