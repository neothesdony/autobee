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
fn rejects_more_than_500_words() {
    let b = body(&[
        ("edge_thesis", &"word ".repeat(487)),
        ("risk_model", "x"),
        ("selection", "x"),
        ("invalidation", "x"),
        ("tool_preferences", "x"),
    ]);
    // 487 prose words + four one-word sections + ten heading tokens = 501.
    assert!(validate_playbook_body(&b).is_err());
}

#[test]
fn accepts_a_body_at_the_new_cap() {
    let b = body(&[
        ("edge_thesis", &"word ".repeat(486)),
        ("risk_model", "x"),
        ("selection", "x"),
        ("invalidation", "x"),
        ("tool_preferences", "x"),
    ]);
    // 486 prose words + four one-word sections + ten heading tokens = 500.
    assert!(validate_playbook_body(&b).is_ok());
}

#[test]
fn the_active_v13_body_still_validates() {
    let body = std::fs::read_to_string("docs/playbook/v13.md").unwrap();
    assert!(validate_playbook_body(&body).is_ok());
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

fn with_block(block: &str) -> String {
    format!(
        "---\n{block}---\n{}",
        body(&[
            ("edge_thesis", "x"),
            ("risk_model", "x"),
            ("selection", "x"),
            ("invalidation", "x"),
            ("tool_preferences", "x"),
        ])
    )
}

#[test]
fn accepts_a_valid_parameter_block() {
    let b = with_block(
        "selection.short_floor: 0.22\n\
         selection.volume_ratio: 1.8\n\
         selection.require_range_reading: true\n",
    );
    assert!(validate_playbook_body(&b).is_ok());
}

#[test]
fn rejects_an_unknown_parameter() {
    let b = with_block("selection.short_flor: 0.22\n");
    let err = validate_playbook_body(&b).unwrap_err();
    assert!(
        err.iter().any(|e| e.contains("unknown parameter")),
        "{err:?}"
    );
}

#[test]
fn rejects_a_parameter_outside_its_range() {
    let b = with_block("selection.volume_ratio: 0.5\n");
    assert!(validate_playbook_body(&b).is_err());
}

#[test]
fn the_parameter_block_does_not_spend_the_word_cap() {
    let mut prose = body(&[
        ("edge_thesis", &"word ".repeat(60)),
        ("risk_model", &"word ".repeat(60)),
        ("selection", &"word ".repeat(60)),
        ("invalidation", &"word ".repeat(60)),
        ("tool_preferences", "x"),
    ]);
    prose = format!("---\nselection.short_floor: 0.25\n---\n{prose}");
    assert!(
        validate_playbook_body(&prose).is_ok(),
        "metadata is not prose and must not be counted against the 400-word cap"
    );
}

#[test]
fn the_tracked_v10_body_is_valid() {
    let body = std::fs::read_to_string("docs/playbook/v10.md").unwrap();
    assert!(validate_playbook_body(&body).is_ok());
}
