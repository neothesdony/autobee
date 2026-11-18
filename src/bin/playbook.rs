//! Owner-facing playbook management.
//!
//! `playbook list` shows every stored version; `validate` checks a body
//! against the same contract the engine enforces; `activate` is the one
//! journaling command that makes a version live and exports the tracked copy;
//! `drift` reports whether the live active body matches that tracked copy.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use autobees::agent::memory::{Memory, export_playbook};
use autobees::agent::playbook::validate_playbook_body;
use autobees::agent::playbook_drift;

fn db_path() -> PathBuf {
    PathBuf::from(std::env::var("AUTOBEES_DB").unwrap_or_else(|_| "data/autobees.sqlite".into()))
}

fn export_dir() -> PathBuf {
    PathBuf::from(std::env::var("PLAYBOOK_EXPORT_DIR").unwrap_or_else(|_| "docs/playbook".into()))
}

fn open_memory() -> Result<Memory, Box<dyn std::error::Error>> {
    let path = db_path();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    Ok(Memory::open(Path::new(&path))?)
}

fn usage() -> ExitCode {
    eprintln!(
        "usage:\n  playbook list\n  playbook validate <file>\n  playbook store <file> [--reason <text>]\n  playbook activate <version> [--reason <text>]\n  playbook drift"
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

fn main() -> ExitCode {
    match run() {
        Ok(code) => code,
        Err(err) => {
            eprintln!("playbook: {err}");
            ExitCode::FAILURE
        }
    }
}

#[allow(clippy::too_many_lines)]
fn run() -> Result<ExitCode, Box<dyn std::error::Error>> {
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
        _ => Ok(usage()),
    }
}
