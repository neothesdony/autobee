use autobees::agent::diagnose::{action_for, render, summarize};
use autobees::agent::memory::JournalEntry;

fn veto(ts: i64, text: &str) -> JournalEntry {
    JournalEntry {
        id: ts,
        ts,
        kind: "code_veto".into(),
        coin: Some("BTCUSDT".into()),
        text: text.into(),
        tags: String::new(),
        decision_id: None,
    }
}

#[test]
fn only_faults_at_or_above_the_threshold_are_reported() {
    let now = 1_000;
    let entries = vec![
        veto(990, "venue book not reconciled"),
        veto(995, "venue book not reconciled"),
        veto(999, "venue book not reconciled"),
        veto(998, "stop too close to mark"),
        veto(900, "venue book not reconciled"), // outside the window
    ];
    let faults = summarize(&entries, 60, now, 3);
    assert_eq!(faults.len(), 1);
    assert_eq!(faults[0].reason, "venue book not reconciled");
    assert_eq!(faults[0].count, 3);
}

#[test]
fn a_repeated_fault_renders_one_actionable_line() {
    let faults = summarize(
        &[
            veto(990, "venue book not reconciled"),
            veto(995, "venue book not reconciled"),
        ],
        60,
        1_000,
        2,
    );
    assert_eq!(
        render(&faults),
        "- 2x venue book not reconciled → check venue reconciliation; new risk stays refused until green"
    );
}

#[test]
fn unrelated_reasons_get_the_generic_action() {
    assert_eq!(
        action_for("evidence below quorum"),
        "inspect the veto and the playbook risk_model"
    );
    assert_eq!(
        action_for("venue book not reconciled"),
        "check venue reconciliation; new risk stays refused until green"
    );
}

#[test]
fn thresholds_below_one_report_nothing() {
    let entries = vec![veto(995, "venue book not reconciled")];
    assert_eq!(summarize(&entries, 60, 1_000, 0).len(), 0);
}

#[test]
fn meta_keys_are_stable_and_filesystem_safe() {
    use autobees::agent::diagnose::meta_key;
    assert_eq!(
        meta_key("venue book not reconciled"),
        "venue_book_not_reconciled"
    );
    assert_eq!(
        meta_key("stop too close: 101.50 / BTCUSDT"),
        "stop_too_close__101_50___btcusdt"
    );
}

#[test]
fn a_fault_reports_once_per_window() {
    use autobees::agent::diagnose::should_report;
    // Never reported before.
    assert!(should_report(None, 1_000, 60));
    // Reported inside the current window.
    assert!(!should_report(Some("950"), 1_000, 60));
    // Reported before the window opened.
    assert!(should_report(Some("900"), 1_000, 60));
    // A corrupt marker must not silence a fault forever.
    assert!(should_report(Some("not-a-timestamp"), 1_000, 60));
}
