//! Owner-facing playbook management.
//!
//! `playbook list` shows every stored version; `validate` checks a body
//! against the same contract the engine enforces; `activate` is the one
//! journaling command that makes a version live and exports the tracked copy;
//! `drift` reports whether the live active body matches that tracked copy;
//! `evolve` runs the full evolution loop: propose → shadow → promote → review → activate.

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;

use autobees::agent::brain::{ChatTransport, HttpChat};
use autobees::agent::evolution_runner::{EvolutionConfig, EvolutionRunner};
use autobees::agent::memory::{Memory, export_playbook};
use autobees::agent::playbook::validate_playbook_body;
use autobees::agent::playbook_drift;
use autobees::config::Config;
use autobees::exchange::binance::BinanceMarket;
use autobees::exchange::rate_limit::RateLimiter;
use autobees::exchange::types::MarketApi;

fn db_path() -> PathBuf {
    PathBuf::from(std::env::var("AUTOBEES_DB").unwrap_or_else(|_| "data/autobees.sqlite".into()))
}

fn export_dir() -> PathBuf {
    PathBuf::from(std::env::var("PLAYBOOK_EXPORT_DIR").unwrap_or_else(|_| "docs/playbook".into()))
}

fn open_memory() -> Result<Memory, Box<dyn std::error::Error>> {
    open_memory_with_mode("paper")
}

fn open_memory_with_mode(mode: &str) -> Result<Memory, Box<dyn std::error::Error>> {
    let path = db_path();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    Ok(Memory::open_with_mode(Path::new(&path), mode)?)
}

/// The real market client the engine uses. Evolution needs live candles and
/// funding to build its tape; a CLI without this can only propose.
fn build_market(cfg: &Config) -> Arc<dyn MarketApi> {
    let base = cfg
        .binance_demo_api_base
        .clone()
        .unwrap_or_else(|| "https://fapi.binance.com".into());
    let limiter = Arc::new(RateLimiter::new(cfg.binance_rps, cfg.binance_rps * 2.0));
    Arc::new(BinanceMarket::with_limiter(base, limiter))
}

/// The deep chat transport, or `None` when the engine is configured without a
/// deep model. A missing model is not an error: the runner falls back to its
/// deterministic adaptation and reports an uncertain review.
fn build_chat(cfg: &Config) -> Option<Arc<dyn ChatTransport>> {
    if cfg.agent_deep_provider == "none" {
        return None;
    }
    let chat = HttpChat::new(
        cfg.deep_api_base.clone(),
        cfg.deep_api_key.clone(),
        cfg.deep_timeout_ms,
    )
    .with_reasoning_effort(cfg.reasoning_effort)
    .with_temperature(cfg.agent_deep_temperature)
    .with_max_output_tokens(cfg.agent_max_output_tokens);
    Some(Arc::new(chat))
}

fn usage() -> ExitCode {
    eprintln!(
        "usage:\n  playbook list\n  playbook validate <file>\n  playbook store <file> [--reason <text>]\n  playbook activate <version> [--reason <text>]\n  playbook drift\n  playbook evolve [--force] [--trigger <T1|T2|T3|T4|T5|T6>] [--dry-run] [--json]"
    );
    ExitCode::from(2)
}

/// The value following a `--flag`.
fn flag(args: &[String], name: &str) -> Option<String> {
    args.iter()
        .position(|arg| arg == name)
        .and_then(|i| args.get(i + 1))
        .cloned()
}

#[tokio::main]
async fn main() -> ExitCode {
    match run().await {
        Ok(code) => code,
        Err(err) => {
            eprintln!("playbook: {err}");
            ExitCode::FAILURE
        }
    }
}

#[allow(clippy::too_many_lines)]
async fn run() -> Result<ExitCode, Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(command) = args.first().map(String::as_str) else {
        return Ok(usage());
    };
    match command {
        "list" => {
            let memory = open_memory()?;
            for book in memory.playbook_versions()? {
                println!(
                    "v{} active={} chars={} reason={}",
                    book.version,
                    book.active,
                    book.body.chars().count(),
                    book.reason
                );
            }
            Ok(ExitCode::SUCCESS)
        }
        "validate" => {
            let Some(file) = args.get(1) else {
                return Ok(usage());
            };
            let body = std::fs::read_to_string(file)?;
            match validate_playbook_body(&body) {
                Ok(()) => {
                    println!("{file}: valid");
                    Ok(ExitCode::SUCCESS)
                }
                Err(reasons) => {
                    for reason in reasons {
                        eprintln!("{file}: {reason}");
                    }
                    Ok(ExitCode::FAILURE)
                }
            }
        }
        "store" => {
            let Some(file) = args.get(1) else {
                return Ok(usage());
            };
            let reason = flag(&args, "--reason").unwrap_or_else(|| "owner store".into());
            let body = std::fs::read_to_string(file)?;
            let memory = open_memory()?;
            let next = memory
                .playbook_versions()?
                .iter()
                .map(|book| book.version)
                .max()
                .unwrap_or(0)
                + 1;
            memory.save_playbook_version(&autobees::agent::memory::Playbook {
                version: next,
                body,
                reason,
                created: 0,
                active: false,
            })?;
            println!("stored v{next}");
            Ok(ExitCode::SUCCESS)
        }
        "drift" => {
            let active =
                playbook_drift::read_active_playbook(&db_path()).map_err(std::io::Error::other)?;
            let report =
                playbook_drift::drift_report_body(active.version, &active.body, &export_dir());

            let tracked = report
                .tracked_sha256
                .as_deref()
                .unwrap_or("missing")
                .to_string();
            let tracked_error = report.tracked_error.as_deref().unwrap_or("-");
            println!(
                "active=v{} match={} db_sha256={} tracked={} tracked_sha256={} tracked_error={}",
                report.version,
                report.matches,
                report.db_sha256,
                report.tracked_path.display(),
                tracked,
                tracked_error,
            );
            Ok(if report.matches {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            })
        }
        "activate" => {
            let Some(version) = args.get(1).and_then(|v| v.parse::<i64>().ok()) else {
                return Ok(usage());
            };
            let reason = flag(&args, "--reason").unwrap_or_else(|| "owner activation".into());
            let memory = open_memory()?;
            memory.activate_playbook(version, "owner", &reason)?;
            let body = memory
                .playbook_versions()?
                .into_iter()
                .find(|book| book.version == version)
                .map(|book| book.body)
                .unwrap_or_default();
            export_playbook(version, &body, &export_dir())?;
            println!("activated v{version}: {reason}");
            Ok(ExitCode::SUCCESS)
        }
        "evolve" => {
            let force = args.iter().any(|a| a == "--force");
            let dry_run = args.iter().any(|a| a == "--dry-run");
            let json_output = args.iter().any(|a| a == "--json");
            let trigger = flag(&args, "--trigger");

            let cfg = Config::from_env()?;
            let memory = Arc::new(open_memory_with_mode(&cfg.mode)?);
            let runner = EvolutionRunner::new(
                memory,
                build_market(&cfg),
                EvolutionConfig::from_config(&cfg),
                build_chat(&cfg),
                None,
                Some(cfg.agent_deep_model.clone()),
            );

            // `--trigger` is a manual trigger even without `--force`; `--force`
            // without a named trigger runs the generic evolution path.
            let force_trigger = trigger
                .clone()
                .or_else(|| force.then(|| "manual".to_string()));

            let result = if dry_run {
                runner.dry_run(force_trigger.as_deref()).await?
            } else {
                runner.run(force_trigger.as_deref()).await?
            };

            if json_output {
                println!("{}", serde_json::to_string_pretty(&result)?);
            } else {
                println!("{}: {}", result.step, result.decision);
                println!(
                    "active=v{} candidate={:?}",
                    result.version, result.candidate_version
                );
                println!("{}", result.rationale);
                if let Some(path) = &result.new_playbook_path {
                    println!("exported: {path}");
                }
            }
            Ok(ExitCode::SUCCESS)
        }
        _ => Ok(usage()),
    }
}
