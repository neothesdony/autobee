//! Wallet-vs-book parity report.
//!
//! The venue's wallet is the truth; `queen_trades` is the engine's record. A
//! close whose fill the venue never reported, a funding payment, or a move
//! that happened while the process was down all move the wallet without a
//! trade row. The engine books those as `adjustment` rows at every reconcile;
//! this tool shows whether the two totals agree, and with `--repair` closes a
//! gap that predates the checkpoint with one explicit row.
//!
//! ```text
//! parity                          # latest live snapshot, venue inferred
//! parity --venue demo --mode live
//! parity --wallet 444.63 --repair # book the gap, once, by hand
//! ```
//!
//! It never places an order and never touches a position.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use autobees::agent::memory::{Memory, WalletCheckpoint};
use rust_decimal::Decimal;

const USAGE: &str = "usage: parity [--db PATH] [--data PATH] [--mode MODE] \
                     [--venue demo|mainnet] [--wallet AMOUNT] [--repair]";

#[derive(Debug)]
struct Args {
    db: PathBuf,
    data: PathBuf,
    mode: String,
    venue: Option<String>,
    wallet: Option<Decimal>,
    repair: bool,
}

fn parse_args(args: &[String]) -> Result<Args, String> {
    let mut parsed = Args {
        db: PathBuf::from(
            std::env::var("AUTOBEES_DB").unwrap_or_else(|_| "data/autobees.sqlite".into()),
        ),
        data: PathBuf::from(std::env::var("AUTOBEES_DATA_DIR").unwrap_or_else(|_| "data".into())),
        mode: std::env::var("MODE").unwrap_or_else(|_| "live".into()),
        venue: None,
        wallet: None,
        repair: false,
    };
    let mut index = 0;
    while index < args.len() {
        let flag = args[index].as_str();
        let mut value = || {
            index += 1;
            args.get(index)
                .cloned()
                .ok_or_else(|| format!("{flag} needs a value"))
        };
        match flag {
            "--db" => parsed.db = PathBuf::from(value()?),
            "--data" => parsed.data = PathBuf::from(value()?),
            "--mode" => parsed.mode = value()?,
            "--venue" => {
                let venue = value()?;
                if venue != "demo" && venue != "mainnet" {
                    return Err(format!("unknown venue {venue:?}"));
                }
                parsed.venue = Some(venue);
            }
            "--wallet" => {
                parsed.wallet = Some(
                    value()?
                        .parse()
                        .map_err(|_| format!("{flag} needs a decimal amount"))?,
                );
            }
            "--repair" => parsed.repair = true,
            "-h" | "--help" => return Err(USAGE.into()),
            other => return Err(format!("unknown argument {other:?}")),
        }
        index += 1;
    }
    Ok(parsed)
}

/// One equity snapshot line, reduced to the fields parity needs.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Snapshot {
    wallet: Decimal,
    demo: bool,
}

/// The newest snapshot for `mode` (and, when given, one venue), scanning the
/// daily files in name order and keeping the last matching line. Later files
/// are later days, so the last match across the directory is the newest
/// sample.
fn latest_snapshot(data: &Path, mode: &str, want_demo: Option<bool>) -> Option<Snapshot> {
    let equity = data.join("equity");
    let mut files: Vec<PathBuf> = std::fs::read_dir(&equity)
        .ok()?
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "jsonl"))
        .collect();
    files.sort();
    let mut newest = None;
    for path in files {
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        for line in text.lines() {
            let Ok(value) = serde_json::from_str::<serde_json::Value>(line) else {
                continue;
            };
            if value["mode"].as_str() != Some(mode) {
                continue;
            }
            let Some(wallet) = value["equity"]
                .as_str()
                .and_then(|s| s.parse::<Decimal>().ok())
            else {
                continue;
            };
            let demo = value["demo"].as_bool().unwrap_or(false);
            if want_demo.is_some_and(|want| want != demo) {
                continue;
            }
            newest = Some(Snapshot { wallet, demo });
        }
    }
    newest
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Report {
    wallet: Decimal,
    previous_wallet: Option<Decimal>,
    previous_booked: Option<Decimal>,
    booked: Decimal,
    adjustments: Decimal,
}

impl Report {
    fn wallet_delta(&self) -> Option<Decimal> {
        self.previous_wallet.map(|w| self.wallet - w)
    }

    fn booked_delta(&self) -> Option<Decimal> {
        self.previous_booked.map(|b| self.booked - b)
    }

    /// Money the wallet moved that no row explains. `None` before the first
    /// checkpoint, when there is no baseline to compare against.
    fn drift(&self) -> Option<Decimal> {
        Some(self.wallet_delta()? - self.booked_delta()?)
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args = match parse_args(&args) {
        Ok(args) => args,
        Err(message) => {
            eprintln!("{message}");
            return ExitCode::from(2);
        }
    };

    let requested_demo = args.venue.as_deref().map(|venue| venue == "demo");
    let snapshot = latest_snapshot(&args.data, &args.mode, requested_demo);
    let venue = args
        .venue
        .clone()
        .unwrap_or_else(|| match snapshot.map(|s| s.demo) {
            Some(true) => "demo".into(),
            Some(false) | None => "mainnet".into(),
        });
    let Some(wallet) = args.wallet.or_else(|| snapshot.map(|s| s.wallet)) else {
        eprintln!(
            "no wallet: pass --wallet, or let {} hold a {} snapshot",
            args.data.display(),
            args.mode
        );
        return ExitCode::from(1);
    };

    let memory = match Memory::open_with_mode(&args.db, &args.mode) {
        Ok(memory) => memory,
        Err(err) => {
            eprintln!("cannot open {}: {err}", args.db.display());
            return ExitCode::from(1);
        }
    };
    let booked = memory.booked_total().unwrap_or_default();
    let adjustments = memory.adjustment_total().unwrap_or_default();
    let checkpoint = memory.wallet_checkpoint(&venue).unwrap_or(None);
    let report = Report {
        wallet,
        previous_wallet: checkpoint.map(|c| c.wallet),
        previous_booked: checkpoint.map(|c| c.booked),
        booked,
        adjustments,
    };

    println!("mode       {}", args.mode);
    println!("venue      {venue}");
    println!("wallet     {wallet}");
    println!("booked     {booked}");
    println!("  of which adjustments {adjustments}");
    println!("note       the book is mode-global; demo and mainnet rows share it");
    match checkpoint {
        Some(c) => {
            println!(
                "checkpoint {} at {}",
                c.wallet,
                chrono::DateTime::from_timestamp_millis(c.ts)
                    .map_or_else(|| c.ts.to_string(), |t| t.to_rfc3339())
            );
            println!("  booked then {}", c.booked);
        }
        None => println!("checkpoint none (the next live reconcile writes one)"),
    }

    if let (Some(wallet_delta), Some(booked_delta), Some(drift)) =
        (report.wallet_delta(), report.booked_delta(), report.drift())
    {
        println!("wallet moved {wallet_delta}");
        println!("book explains {booked_delta}");
        println!("drift        {drift}");
    }

    let Some(drift) = report.drift() else {
        println!("verdict    baseline only; nothing to compare yet");
        return ExitCode::SUCCESS;
    };
    let tolerance = Decimal::new(5, 2);
    if drift.abs() < tolerance {
        println!("verdict    reconciled");
        return ExitCode::SUCCESS;
    }
    if !args.repair {
        println!("verdict    DRIFT {drift}; rerun with --repair to book it");
        return ExitCode::from(3);
    }

    repair(&memory, &venue, wallet, booked, drift)
}

/// Book the drift once and move the baseline to the wallet that was just read.
/// The caller has already decided the drift is real and asked for it.
fn repair(
    memory: &Memory,
    venue: &str,
    wallet: Decimal,
    booked: Decimal,
    drift: Decimal,
) -> ExitCode {
    if let Err(err) = memory.record_adjustment(drift) {
        eprintln!("adjustment not recorded: {err}");
        return ExitCode::from(1);
    }
    let checkpoint = WalletCheckpoint {
        wallet,
        booked: booked + drift,
        ts: chrono::Utc::now().timestamp_millis(),
    };
    if let Err(err) = memory.set_wallet_checkpoint(venue, checkpoint) {
        eprintln!("checkpoint not written: {err}");
        return ExitCode::from(1);
    }
    // Otherwise the next live cycle sees a venue switch and rebaselines,
    // orphaning the checkpoint this repair just wrote.
    if let Err(err) = memory.set_active_venue(venue) {
        eprintln!("active venue not written: {err}");
        return ExitCode::from(1);
    }
    let text =
        format!("unbooked_pnl: repair booked {drift} by hand; wallet {wallet}, book {booked}");
    let _ = memory.append_journal("unbooked_pnl", None, &text, "repair", None);
    println!("repaired   booked {drift} as an adjustment; the totals now agree");
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::{Report, parse_args};
    use rust_decimal::Decimal;

    fn decimal(value: i64) -> Decimal {
        Decimal::from(value)
    }

    #[test]
    fn a_wallet_move_the_book_explains_has_no_drift() {
        let report = Report {
            wallet: decimal(1_010),
            previous_wallet: Some(decimal(1_000)),
            previous_booked: Some(decimal(0)),
            booked: decimal(10),
            adjustments: Decimal::ZERO,
        };
        assert_eq!(report.drift(), Some(Decimal::ZERO));
    }

    #[test]
    fn a_wallet_move_without_a_row_is_drift() {
        let report = Report {
            wallet: decimal(975),
            previous_wallet: Some(decimal(1_000)),
            previous_booked: Some(decimal(0)),
            booked: Decimal::ZERO,
            adjustments: Decimal::ZERO,
        };
        assert_eq!(report.drift(), Some(decimal(-25)));
    }

    #[test]
    fn no_checkpoint_has_no_drift() {
        let report = Report {
            wallet: decimal(975),
            previous_wallet: None,
            previous_booked: None,
            booked: decimal(-5),
            adjustments: Decimal::ZERO,
        };
        assert_eq!(report.drift(), None);
    }

    #[test]
    fn the_venue_flag_is_validated() {
        assert!(parse_args(&["--venue".into(), "testnet".into()]).is_err());
        assert_eq!(
            parse_args(&["--venue".into(), "demo".into()])
                .unwrap()
                .venue
                .as_deref(),
            Some("demo")
        );
    }

    #[test]
    fn the_snapshot_is_filtered_by_venue() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("equity")).unwrap();
        std::fs::write(
            dir.path().join("equity/20261113.jsonl"),
            concat!(
                "{\"mode\":\"live\",\"demo\":true,\"equity\":\"2808.94\"}\n",
                "{\"mode\":\"live\",\"demo\":false,\"equity\":\"444.63\"}\n",
                "{\"mode\":\"paper\",\"equity\":\"508.46\"}\n",
            ),
        )
        .unwrap();

        let latest = super::latest_snapshot(dir.path(), "live", None).unwrap();
        assert!(!latest.demo);
        assert_eq!(latest.wallet.to_string(), "444.63");

        let demo = super::latest_snapshot(dir.path(), "live", Some(true)).unwrap();
        assert!(demo.demo);
        assert_eq!(demo.wallet.to_string(), "2808.94");

        assert!(super::latest_snapshot(dir.path(), "live", Some(false)).is_some());
        assert!(
            !super::latest_snapshot(dir.path(), "paper", None)
                .unwrap()
                .demo
        );
    }
}
