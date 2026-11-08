//! The engine's own defect record.
//!
//! A code veto is a refusal the *code* made — the evidence gate, the venue
//! rules, the executor. One veto is a normal no. The same veto repeated every
//! cycle is the engine telling its owner that a mechanism is broken. This
//! module turns a run of identical vetoes inside one window into a single
//! diagnosis with a suggested repair, so a persistent fault costs one
//! actionable line instead of a wall of repeated refusals.

use std::collections::HashMap;
use std::fmt::Write as _;

use crate::agent::memory::JournalEntry;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fault {
    pub reason: String,
    pub count: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnosis {
    pub code: String,
    pub count: i64,
    pub action: &'static str,
}

/// Faults repeated at least `min_count` times inside `window_secs`.
///
/// `entries` may contain any journal kind; only `code_veto` rows count. Rows
/// older than the window are ignored, so a fault that stopped happening stops
/// being reported.
pub fn summarize(
    entries: &[JournalEntry],
    window_secs: i64,
    now: i64,
    min_count: i64,
) -> Vec<Fault> {
    if min_count < 1 {
        return Vec::new();
    }
    let floor = now.saturating_sub(window_secs);
    let mut counts: HashMap<String, i64> = HashMap::new();
    for entry in entries {
        if entry.kind != "code_veto" || entry.ts < floor {
            continue;
        }
        *counts.entry(entry.text.clone()).or_insert(0) += 1;
    }
    let mut out: Vec<Fault> = counts
        .into_iter()
        .filter(|(_, count)| *count >= min_count)
        .map(|(reason, count)| Fault { reason, count })
        .collect();
    out.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.reason.cmp(&b.reason)));
    out
}

/// What to look at first, keyed off the veto's own wording.
///
/// The veto strings are code-authored constants, so substring matching here is
/// stable in a way it would not be for model output.
pub fn action_for(reason: &str) -> &'static str {
    if reason.contains("reconcil") || reason.contains("venue book") {
        "check venue reconciliation; new risk stays refused until green"
    } else if reason.contains("stale") || reason.contains("mark") {
        "inspect the mark feed and AGENT_TICK_SECS"
    } else if reason.contains("stop") || reason.contains("protect") {
        "inspect guard sync and resting venue orders"
    } else if reason.contains("margin")
        || reason.contains("notional")
        || reason.contains("leverage")
    {
        "review sizing against venue limits"
    } else {
        "inspect the veto and the playbook risk_model"
    }
}

/// One line per fault, ready for the journal and the board.
pub fn render(faults: &[Fault]) -> String {
    let mut out = String::new();
    for (i, fault) in faults.iter().enumerate() {
        if i > 0 {
            out.push('\n');
        }
        let _ = write!(
            out,
            "- {}x {} → {}",
            fault.count,
            fault.reason,
            action_for(&fault.reason)
        );
    }
    out
}

/// Whether a fault deserves a new report now.
///
/// `last` is the meta value saved the previous time this fault was reported.
/// A fault reported inside the current window stays quiet, so a persistent
/// breakage costs one line per window instead of one per cycle.
pub fn should_report(last: Option<&str>, now: i64, window_secs: i64) -> bool {
    last.and_then(|ts| ts.parse::<i64>().ok())
        .is_none_or(|ts| ts <= now.saturating_sub(window_secs))
}

/// A stable meta key for one fault, safe for SQLite's `meta` table.
pub fn meta_key(reason: &str) -> String {
    let mut key: String = reason
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '_'
            }
        })
        .collect();
    key.truncate(120);
    key
}
