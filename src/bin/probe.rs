//! Print judgment probabilities for real playbook bodies.
//!
//! The calibration tool for the judgment gates: thresholds are code-owned,
//! so the way to tune them is to read the probabilities on real text, not to
//! reword a question until a particular case passes.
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

    let base =
        std::env::var("TYPESAFE_API_BASE").unwrap_or_else(|_| "https://api.typesafe.ai".into());
    let model = std::env::var("JEV_MODEL").unwrap_or_else(|_| "jev-latest".into());
    let Some(key) = std::env::var("TYPESAFE_API_KEY")
        .ok()
        .filter(|key| !key.trim().is_empty())
    else {
        eprintln!("TYPESAFE_API_KEY is not set; the probe reads the live API");
        return ExitCode::from(2);
    };

    let judge = match HttpJudge::new(base, Some(key), model, 2_000) {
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
