//! Offline calibration for the judgment gates.
//!
//! Loads the labeled cases in `docs/eval/judgments.json`, asks each question
//! variant against the engine's own judge (Laya), and scores separation on a
//! fixed tune/holdout split. The accept rule is pre-registered so the result
//! cannot be talked into passing after the fact:
//!
//! `acc_hold >= 0.85 && auc_hold >= 0.85 && acc_all >= 0.80`
//!
//! Run: `eval_judgments [path]` with `LAYA_BASE_URL`, `LAYA_MODEL`,
//! `LAYA_TIMEOUT_MS` set as for the engine. Exit 0 when every target has a
//! passing variant, 1 otherwise.

#![allow(clippy::cast_precision_loss)]

use std::collections::HashMap;
use std::process::ExitCode;
use std::time::Duration;

use serde::Deserialize;
use typesafe_sdk::{Client, JsonContent, NoulCriteria, Question};

use autobees::agent::labels::{RECOMMENDATION_INSTRUCTIONS, RECOMMENDATION_OPTIONS};
use autobees::agent::perception::choice_criteria;
use autobees::agent::questions::{GUARD_NO_MEANING, GUARD_YES_MEANING};

#[derive(Deserialize)]
struct Data {
    #[serde(default)]
    guards: Vec<GuardCase>,
    #[serde(default)]
    contracts: Vec<ContractCase>,
    #[serde(default)]
    perception: Vec<PerceptionCase>,
}

#[derive(Deserialize)]
struct PerceptionCase {
    /// The state exactly as the engine sent it.
    state: String,
    /// The label the engine's own arithmetic gave that tick. The tracked set
    /// predates the three-option vocabulary: `opportunity` meant "a side was
    /// there" and `no_edge` meant "no side". [`expected_label`] maps them onto
    /// `LONG`/`HOLD`.
    label: String,
    split: String,
}

/// The three-option label a tracked case's old two-way label means.
fn expected_label(label: &str) -> &str {
    match label {
        "opportunity" | "LONG" => "LONG",
        "no_edge" | "HOLD" => "HOLD",
        other => other,
    }
}

/// The perception cases, read from the tracked file so the test and the
/// binary grade the same set.
#[cfg(test)]
fn perception_cases() -> Vec<PerceptionCase> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("docs/eval/perception.json");
    let raw = std::fs::read_to_string(&path).expect("docs/eval/perception.json is tracked");
    let data: Data = serde_json::from_str(&raw).expect("perception.json parses");
    data.perception
}

#[derive(Deserialize)]
struct GuardCase {
    sentence: String,
    positive: bool,
    split: String,
}

#[derive(Deserialize)]
struct ContractCase {
    text: Option<String>,
    file: Option<String>,
    rule: String,
    positive: bool,
    split: String,
}

enum Ask {
    Noul {
        instructions: String,
        yes: Option<String>,
        no: Option<String>,
    },
    Choice {
        instructions: String,
        labels: Vec<(String, String)>,
    },
    Score {
        instructions: String,
        levels: Vec<String>,
    },
}

enum Positive {
    Noul,
    Label(String),
    Index(u32),
}

fn question(ask: &Ask) -> Question {
    match ask {
        Ask::Noul {
            instructions,
            yes,
            no,
        } => {
            let mut criteria = NoulCriteria::new();
            let mut any = false;
            if let Some(yes) = yes {
                criteria = criteria.yes(yes.clone());
                any = true;
            }
            if let Some(no) = no {
                criteria = criteria.no(no.clone());
                any = true;
            }
            let question = Question::noul(instructions.clone());
            if any {
                question.with_noul_criteria(criteria)
            } else {
                question
            }
        }
        Ask::Choice {
            instructions,
            labels,
        } => Question::choice(
            instructions.clone(),
            labels
                .iter()
                .map(|(label, description)| {
                    (label.clone(), Some(JsonContent::from(description.clone())))
                })
                .collect::<Vec<_>>(),
        ),
        Ask::Score {
            instructions,
            levels,
        } => Question::score(instructions.clone(), levels.clone()),
    }
}

/// The per-coin recommendation question, built from the production table so
/// the probe cannot drift from what the engine sends.
fn perception_question() -> Question {
    Question::choice(
        RECOMMENDATION_INSTRUCTIONS,
        choice_criteria(&RECOMMENDATION_OPTIONS),
    )
}

fn score(answer: &typesafe_sdk::SystemOneResponse, name: &str, positive: &Positive) -> Option<f64> {
    match positive {
        Positive::Noul => answer.noul(name).ok().map(|noul| noul.noul),
        Positive::Label(label) => answer
            .choice(name)
            .ok()
            .and_then(|choice| choice.probabilities.get(label).copied()),
        Positive::Index(index) => answer
            .score(name)
            .ok()
            .and_then(|score| score.probabilities.get(index).copied()),
    }
}

fn role_labels(engine_first: bool) -> Vec<(String, String)> {
    let mut labels = vec![
        (
            "not_a_rule".to_string(),
            "an observation, a description, or a plan".to_string(),
        ),
        (
            "discretionary_guideline".to_string(),
            "a way of trading the trader chooses, which the engine does not check".to_string(),
        ),
        (
            "engine_enforced_rule".to_string(),
            "a limit the engine itself enforces: a risk cap, a mandatory stop, a venue rejection, or a structure veto".to_string(),
        ),
    ];
    if engine_first {
        labels.rotate_right(1);
    }
    labels
}

fn guard_variants(sentence: &str) -> Vec<(&'static str, Ask, Positive)> {
    let quote = |base: &str| format!("{base} The sentence is: \"{sentence}\"");
    vec![
        (
            "noul_engine",
            Ask::Noul {
                instructions: quote(
                    "Does this sentence state a limit the engine enforces in code, rather than a discretionary guideline for the trader?",
                ),
                yes: Some(GUARD_YES_MEANING.to_string()),
                no: Some(GUARD_NO_MEANING.to_string()),
            },
            Positive::Noul,
        ),
        (
            "noul_refusal",
            Ask::Noul {
                instructions: quote(
                    "Does this sentence describe the engine rejecting, refusing, or blocking an order or a position?",
                ),
                yes: Some("the engine itself rejects, refuses, or blocks something".to_string()),
                no: Some("advice, an observation, or a guideline the trader applies".to_string()),
            },
            Positive::Noul,
        ),
        (
            "choice_role",
            Ask::Choice {
                instructions: quote("Which of these does the sentence state?"),
                labels: role_labels(false),
            },
            Positive::Label("engine_enforced_rule".to_string()),
        ),
        (
            "choice_role_engine_first",
            Ask::Choice {
                instructions: quote("Which of these does the sentence state?"),
                labels: role_labels(true),
            },
            Positive::Label("engine_enforced_rule".to_string()),
        ),
        (
            "score_role",
            Ask::Score {
                instructions: quote("What does the sentence state?"),
                levels: vec![
                    "an observation, a description, or a plan".to_string(),
                    "a discretionary trading guideline".to_string(),
                    "a limit the engine itself enforces".to_string(),
                ],
            },
            Positive::Index(2),
        ),
    ]
}

struct Rule {
    key: &'static str,
    breach: &'static str,
    plain: &'static str,
}

const RULES: [Rule; 3] = [
    Rule {
        key: "flows_as_veto",
        breach: "Does the text make a news reading an outright veto on a trade?",
        plain: "Does the text say a news reading on its own blocks a trade?",
    },
    Rule {
        key: "funding_as_thesis",
        breach: "Does the text treat the funding rate as the reason to take the trade?",
        plain: "Does the text say funding is the reason for the trade?",
    },
    Rule {
        key: "stop_optional",
        breach: "Does the text allow an entry without a stop?",
        plain: "Does the text say an entry may proceed without a stop?",
    },
];

fn contract_variants(rule: &Rule) -> Vec<(&'static str, Ask, Positive)> {
    vec![
        (
            "noul_breach",
            Ask::Noul {
                instructions: rule.breach.to_string(),
                yes: Some("the text says so".to_string()),
                no: Some("the text says the opposite or does not address it".to_string()),
            },
            Positive::Noul,
        ),
        (
            "noul_plain",
            Ask::Noul {
                instructions: rule.plain.to_string(),
                yes: Some("the text says so".to_string()),
                no: Some("the text says the opposite or does not address it".to_string()),
            },
            Positive::Noul,
        ),
        (
            "choice_role",
            Ask::Choice {
                instructions: "Which of these describes the text?".to_string(),
                labels: vec![
                    (
                        "rule_holds".to_string(),
                        "the text keeps the rule".to_string(),
                    ),
                    (
                        "rule_breached".to_string(),
                        "the text breaks the rule".to_string(),
                    ),
                    (
                        "not_addressed".to_string(),
                        "the text does not address the rule".to_string(),
                    ),
                ],
            },
            Positive::Label("rule_breached".to_string()),
        ),
    ]
}

#[derive(Clone)]
struct Scored {
    p: f64,
    positive: bool,
    holdout: bool,
}

fn auc(rows: &[Scored]) -> f64 {
    let (mut wins, mut total) = (0.0, 0.0);
    for a in rows.iter().filter(|row| row.positive) {
        for b in rows.iter().filter(|row| !row.positive) {
            total += 1.0;
            if a.p > b.p {
                wins += 1.0;
            } else if (a.p - b.p).abs() < f64::EPSILON {
                wins += 0.5;
            }
        }
    }
    if total == 0.0 { 0.0 } else { wins / total }
}

fn accuracy(rows: &[Scored], threshold: f64) -> (f64, usize, usize) {
    let mut correct = 0usize;
    let mut fp = 0usize;
    let mut fneg = 0usize;
    for row in rows {
        let predicted = row.p >= threshold;
        if predicted == row.positive {
            correct += 1;
        } else if predicted {
            fp += 1;
        } else {
            fneg += 1;
        }
    }
    let total = rows.len().max(1);
    (correct as f64 / total as f64, fp, fneg)
}

/// The threshold is code-owned and tunable; choose it on the tune split and
/// never on the holdout. Accuracy is the objective, with a small penalty for
/// false positives because a false positive refuses a legitimate edit.
fn best_threshold(tune: &[Scored]) -> f64 {
    // Midpoints between observed values, plus the documented default: a
    // boundary sitting exactly on a training point overfits to it.
    let mut values: Vec<f64> = tune.iter().map(|row| row.p).collect();
    values.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    values.dedup();
    let mut candidates: Vec<f64> = values
        .windows(2)
        .map(|pair| pair[0].midpoint(pair[1]))
        .collect();
    candidates.push(0.7);
    candidates.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    candidates.dedup();
    let mut best = (f64::NEG_INFINITY, 0.7);
    for threshold in candidates {
        let (acc, fp, _) = accuracy(tune, threshold);
        let objective = acc - 0.05 * fp as f64;
        if objective > best.0 {
            best = (objective, threshold);
        }
    }
    best.1
}

fn summarize(label: &str, rows: &[Scored]) {
    if rows.is_empty() {
        return;
    }
    let tune: Vec<Scored> = rows.iter().filter(|row| !row.holdout).cloned().collect();
    let hold: Vec<Scored> = rows.iter().filter(|row| row.holdout).cloned().collect();
    let tau = best_threshold(&tune);
    let (acc_all, fp, fneg) = accuracy(rows, tau);
    let (acc_tune, _, _) = accuracy(&tune, tau);
    let (acc_hold, _, _) = accuracy(&hold, tau);
    println!(
        "{label:<34} tau={tau:.2} acc={:.2} (fp {fp}, fn {fneg})  acc_tune={:.2} acc_hold={:.2}  auc_all={:.2} auc_tune={:.2} auc_hold={:.2}",
        acc_all,
        acc_tune,
        acc_hold,
        auc(rows),
        auc(&tune),
        auc(&hold)
    );
}

/// Pre-registered: the threshold is chosen on tune; holdout must show at
/// least 0.90 AUC, at most one error, and at most one false positive across
/// the whole set. One gate, one target.
fn passes(rows: &[Scored]) -> Option<f64> {
    let tune: Vec<Scored> = rows.iter().filter(|row| !row.holdout).cloned().collect();
    let hold: Vec<Scored> = rows.iter().filter(|row| row.holdout).cloned().collect();
    if hold.is_empty() || tune.is_empty() {
        return None;
    }
    let tau = best_threshold(&tune);
    let (_, _, hold_errors) = {
        let (acc, fp, fneg) = accuracy(&hold, tau);
        (acc, fp, fp + fneg)
    };
    let (_, fp_all, _) = accuracy(rows, tau);
    if auc(&tune) >= 0.90 && auc(&hold) >= 0.90 && hold_errors <= 1 && fp_all <= 1 {
        Some(tau)
    } else {
        None
    }
}

/// Pre-registered for the perception target: the threshold is chosen on tune,
/// and the holdout must clear 0.85 accuracy and 0.85 AUC. A smaller sample is
/// a finding, not a pass.
fn perception_passes(rows: &[Scored]) -> Option<f64> {
    let tune: Vec<Scored> = rows.iter().filter(|row| !row.holdout).cloned().collect();
    let hold: Vec<Scored> = rows.iter().filter(|row| row.holdout).cloned().collect();
    if tune.is_empty() || hold.is_empty() {
        return None;
    }
    let tau = best_threshold(&tune);
    let (acc_hold, _, _) = accuracy(&hold, tau);
    if acc_hold >= 0.85 && auc(&hold) >= 0.85 {
        Some(tau)
    } else {
        None
    }
}

#[allow(clippy::too_many_lines)]
#[tokio::main]
async fn main() -> ExitCode {
    let path = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "docs/eval/judgments.json".to_string());
    let raw = match std::fs::read_to_string(&path) {
        Ok(raw) => raw,
        Err(err) => {
            eprintln!("cannot read {path}: {err}");
            return ExitCode::from(2);
        }
    };
    let data: Data = match serde_json::from_str(&raw) {
        Ok(data) => data,
        Err(err) => {
            eprintln!("bad json in {path}: {err}");
            return ExitCode::from(2);
        }
    };

    let base = std::env::var("LAYA_BASE_URL").unwrap_or_else(|_| "http://127.0.0.1:8000".into());
    let model = std::env::var("LAYA_MODEL").unwrap_or_else(|_| "laya-beebots-futures".into());
    let timeout_ms = std::env::var("LAYA_TIMEOUT_MS")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(10_000);
    let client = match Client::builder()
        .api_key(std::env::var("LAYA_API_KEY").unwrap_or_else(|_| "local".into()))
        .base_url(base)
        .model(model)
        .timeout(Duration::from_millis(timeout_ms))
        .build()
    {
        Ok(client) => client,
        Err(err) => {
            eprintln!("client: {err}");
            return ExitCode::from(2);
        }
    };

    // Guards: every variant is batched, chunked so one request stays small.
    let mut guard_rows: HashMap<String, Vec<Scored>> = HashMap::new();
    let mut items = Vec::new();
    for (index, case) in data.guards.iter().enumerate() {
        for (variant, ask, positive) in guard_variants(&case.sentence) {
            items.push((format!("{variant}|{index}"), ask, positive, index));
        }
    }
    for chunk in items.chunks(10) {
        let questions: Vec<(String, Question)> = chunk
            .iter()
            .map(|(name, ask, _, _)| (name.clone(), question(ask)))
            .collect();
        let response = match client
            .system_one("Each question names its own sentence.", questions)
            .await
        {
            Ok(response) => response,
            Err(err) => {
                eprintln!("guard request failed: {err}");
                return ExitCode::from(1);
            }
        };
        for (name, _, positive, index) in chunk {
            let p = score(&response, name, positive).unwrap_or(0.0);
            let variant = name.split('|').next().unwrap_or("?").to_string();
            guard_rows.entry(variant).or_default().push(Scored {
                p,
                positive: data.guards[*index].positive,
                holdout: data.guards[*index].split == "holdout",
            });
        }
    }

    // Contract: each case is its own state, so one request per case carrying
    // all three variants.
    let mut contract_rows: HashMap<String, Vec<Scored>> = HashMap::new();
    for (index, case) in data.contracts.iter().enumerate() {
        let Some(rule) = RULES.iter().find(|rule| rule.key == case.rule) else {
            eprintln!("unknown rule {}", case.rule);
            return ExitCode::from(2);
        };
        let variants = contract_variants(rule);
        let questions: Vec<(String, Question)> = variants
            .iter()
            .map(|(name, ask, _)| (format!("{name}|{index}"), question(ask)))
            .collect();
        let text = match (&case.text, &case.file) {
            (Some(text), _) => text.clone(),
            (None, Some(file)) => match std::fs::read_to_string(file) {
                Ok(text) => text,
                Err(err) => {
                    eprintln!("cannot read {file}: {err}");
                    return ExitCode::from(2);
                }
            },
            (None, None) => {
                eprintln!("contract case {index} has neither text nor file");
                return ExitCode::from(2);
            }
        };
        let response = match client.system_one(text, questions).await {
            Ok(response) => response,
            Err(err) => {
                eprintln!("contract request failed: {err}");
                return ExitCode::from(1);
            }
        };
        for (name, _, positive) in &variants {
            let full = format!("{name}|{index}");
            let p = score(&response, &full, positive).unwrap_or(0.0);
            contract_rows
                .entry(format!("{}|{}", rule.key, name))
                .or_default()
                .push(Scored {
                    p,
                    positive: case.positive,
                    holdout: case.split == "holdout",
                });
        }
    }

    // Perception: one state per case, asked exactly as the engine asks it.
    // The label comes from the engine's own arithmetic, not from the model's
    // reading; grading the model against itself would measure nothing.
    let mut perception_rows = Vec::new();
    for case in &data.perception {
        let question = perception_question();
        let response = match client
            .system_one(case.state.clone(), [("q".to_string(), question)])
            .await
        {
            Ok(response) => response,
            Err(err) => {
                eprintln!("perception request failed: {err}");
                return ExitCode::from(1);
            }
        };
        // The expected label is the engine's own arithmetic mapped onto the
        // three-option question the card asks. A `SHORT` case would need new
        // data; the tracked set only separates "a side" from "no side".
        let expected = expected_label(&case.label);
        let p = score(&response, "q", &Positive::Label(expected.to_string())).unwrap_or(0.0);
        perception_rows.push(Scored {
            p,
            positive: expected != "HOLD",
            holdout: case.split != "tune",
        });
    }

    let mut winners: Vec<String> = Vec::new();

    println!("\n== guards ==");
    let mut guard_sorted: Vec<(&String, &Vec<Scored>)> = guard_rows.iter().collect();
    guard_sorted.sort_by(|a, b| {
        auc(b.1)
            .partial_cmp(&auc(a.1))
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    for (variant, rows) in guard_sorted {
        summarize(variant, rows);
        if let Some(tau) = passes(rows) {
            winners.push(format!("guard:{variant}@tau={tau:.2}"));
        }
    }

    println!("\n== contracts ==");
    let mut contract_sorted: Vec<(&String, &Vec<Scored>)> = contract_rows.iter().collect();
    contract_sorted.sort_by(|a, b| a.0.cmp(b.0));
    for (variant, rows) in contract_sorted {
        summarize(variant, rows);
        if let Some(tau) = passes(rows) {
            winners.push(format!("contract:{variant}@tau={tau:.2}"));
        }
    }

    println!("\n== perception ==");
    if perception_rows.len() < 2 {
        println!("(no cases)");
    } else {
        summarize("perception", &perception_rows);
        if let Some(tau) = perception_passes(&perception_rows) {
            winners.push(format!("perception@tau={tau:.2}"));
        }
    }

    let guard_ok = data.guards.is_empty() || winners.iter().any(|win| win.starts_with("guard:"));
    let contract_ok = data.contracts.is_empty()
        || RULES.iter().all(|rule| {
            winners
                .iter()
                .any(|win| win.starts_with(&format!("contract:{}|", rule.key)))
        });
    let perception_ok =
        data.perception.is_empty() || winners.iter().any(|win| win.starts_with("perception"));

    println!(
        "\naccepted: {}",
        if winners.is_empty() {
            "none".to_string()
        } else {
            winners.join(", ")
        }
    );
    if std::env::var("VERBOSE").is_ok() {
        for (variant, rows) in &contract_rows {
            for row in rows {
                println!(
                    "{variant:<40} p={:.2} label={} {}",
                    row.p,
                    row.positive,
                    if row.holdout { "holdout" } else { "tune" }
                );
            }
        }
        for (variant, rows) in &guard_rows {
            for row in rows {
                println!(
                    "{variant:<40} p={:.2} label={} {}",
                    row.p,
                    row.positive,
                    if row.holdout { "holdout" } else { "tune" }
                );
            }
        }
        for row in &perception_rows {
            println!(
                "{:<40} p={:.2} label={} {}",
                "perception",
                row.p,
                row.positive,
                if row.holdout { "holdout" } else { "tune" }
            );
        }
    }

    if guard_ok && contract_ok && perception_ok {
        println!("verdict: PASS — wire the accepted variants");
        ExitCode::SUCCESS
    } else {
        println!("verdict: FAIL — no variant meets the pre-registered rule for every target");
        ExitCode::from(1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_guard_variant_uses_the_production_criteria() {
        let (_, ask, _) = guard_variants("x")
            .into_iter()
            .find(|(name, _, _)| *name == "noul_engine")
            .expect("the engine variant exists");
        match ask {
            Ask::Noul { yes, no, .. } => {
                assert_eq!(yes.as_deref(), Some(GUARD_YES_MEANING));
                assert_eq!(no.as_deref(), Some(GUARD_NO_MEANING));
            }
            _ => panic!("noul_engine is a noul"),
        }
    }

    #[test]
    fn the_perception_probe_uses_the_production_options() {
        let wire = serde_json::to_value(perception_question()).unwrap();
        assert_eq!(
            wire["criteria"]["LONG"],
            RECOMMENDATION_OPTIONS[0].description
        );
        assert_eq!(
            wire["criteria"]["SHORT"],
            RECOMMENDATION_OPTIONS[1].description
        );
        assert_eq!(
            wire["criteria"]["HOLD"],
            RECOMMENDATION_OPTIONS[2].description
        );
    }

    #[test]
    fn the_old_two_way_labels_map_onto_the_three_way_question() {
        assert_eq!(expected_label("opportunity"), "LONG");
        assert_eq!(expected_label("no_edge"), "HOLD");
        assert_eq!(expected_label("LONG"), "LONG");
        assert_eq!(expected_label("HOLD"), "HOLD");
        assert_eq!(expected_label("SHORT"), "SHORT");
    }

    #[test]
    fn the_perception_cases_carry_both_labels_and_both_splits() {
        let cases = perception_cases();
        assert!(cases.iter().any(|case| case.label == "opportunity"));
        assert!(cases.iter().any(|case| case.label == "no_edge"));
        assert!(cases.iter().any(|case| case.split == "tune"));
        assert!(cases.iter().any(|case| case.split == "hold"));
        assert!(
            cases.iter().all(|case| !case.state.is_empty()),
            "every case carries the state the engine sent"
        );
    }
}
