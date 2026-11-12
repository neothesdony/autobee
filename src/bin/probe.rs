//! Print judgment probabilities for real playbook bodies.
//!
//! The calibration tool for the judgment gates: thresholds are code-owned,
//! so the way to tune them is to read the probabilities on real text, not to
//! reword a question until a particular case passes.
//!
//! It reads the engine's own judge — the local Laya server by default
//! (`LAYA_BASE_URL`, `LAYA_MODEL`, `LAYA_TIMEOUT_MS`, matching `build_judge`),
//! so nothing leaves the machine.
//!
//! ```text
//! probe <active.md> <candidate.md>   # removed sentences, guard question
//! probe --text <file>                # the playbook contract questions
//! ```

use std::process::ExitCode;

use autobees::agent::perception::{HttpJudge, Judge};
use autobees::agent::playbook_review::diff_playbooks;
use autobees::agent::questions::{contract_asks, engine_rule_asks, is_prose};

const USAGE: &str = "usage: probe <active.md> <candidate.md> | probe --text <file>";

#[tokio::main]
async fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();

    if args.len() != 2 {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    }

    let base = std::env::var("LAYA_BASE_URL").unwrap_or_else(|_| "http://127.0.0.1:8000".into());
    let model = std::env::var("LAYA_MODEL").unwrap_or_else(|_| "laya-beebots-futures".into());
    let timeout_ms = std::env::var("LAYA_TIMEOUT_MS")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(2_000);

    let judge = match HttpJudge::new(base.clone(), None, model, timeout_ms) {
        Ok(judge) => judge,
        Err(err) => {
            eprintln!("judge unavailable: {err}");
            return ExitCode::from(2);
        }
    };

    if args.len() == 2 && args[0] == "--text" {
        let Ok(text) = std::fs::read_to_string(&args[1]) else {
            eprintln!("cannot read {}", args[1]);
            return ExitCode::from(2);
        };
        let asks = contract_asks();
        let answers = match judge.nouls(&text, &asks).await {
            Ok(answers) => answers,
            Err(err) => {
                eprintln!("judgment failed: {err}");
                return ExitCode::from(1);
            }
        };
        for ask in &asks {
            let p = answers.get(&ask.name).copied().unwrap_or(f64::NAN);
            println!("contract {:<22} p={p:.2}", ask.name);
        }
        return ExitCode::SUCCESS;
    }

    if args.len() != 2 {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    }

    let Ok(active) = std::fs::read_to_string(&args[0]) else {
        eprintln!("cannot read {}", args[0]);
        return ExitCode::from(2);
    };
    let Ok(candidate) = std::fs::read_to_string(&args[1]) else {
        eprintln!("cannot read {}", args[1]);
        return ExitCode::from(2);
    };

    let diff = diff_playbooks(&active, &candidate);
    let prose: Vec<String> = diff
        .removed
        .iter()
        .filter(|sentence| is_prose(sentence))
        .cloned()
        .collect();
    if prose.is_empty() {
        println!("no prose sentences were removed");
        return ExitCode::SUCCESS;
    }

    let asks = engine_rule_asks(&prose);
    let state = prose.join("\n");
    let answers = match judge.nouls(&state, &asks).await {
        Ok(answers) => answers,
        Err(err) => {
            eprintln!("judgment failed: {err}");
            return ExitCode::from(1);
        }
    };
    for (index, sentence) in prose.iter().enumerate() {
        let name = format!("sentence_{}", index + 1);
        let p = answers.get(&name).copied().unwrap_or(f64::NAN);
        println!("removed-guard  p={p:.2}  {sentence}");
    }
    ExitCode::SUCCESS
}
