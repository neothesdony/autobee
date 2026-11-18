//! Export the perception archive as a Laya training set, and refuse to hand a
//! GPU a dataset its label cannot support.
//!
//! One row per gate tick that reached the deep loop (`vetoed` false), carrying
//! the exact state string the judge read and the engine's own outcome for the
//! horizon: a fill within `--horizon-secs` is `opportunity`, otherwise
//! `no_edge`. A row whose state was never archived, or whose tick was skipped,
//! is not a row: the first has nothing to read and the second was never asked.
//!
//! The positive rate is the number that decides whether a run is worth a GPU.
//! `--min-positives` writes the dataset, prints the balance, and exits 2 below
//! the threshold; the exit code is the gate, not the prose.
//!
//! Run: `cargo run --jobs 2 --bin export_perception -- --out data/perception-train.jsonl`

#![allow(clippy::cast_precision_loss)]

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use chrono::DateTime;
use serde_json::{Value, json};

/// The horizon the gate is scored over: the deep loop's own cadence is tens of
/// minutes, so an entry inside two hours is the tick's outcome.
const DEFAULT_HORIZON_SECS: i64 = 2 * 60 * 60;

/// Below this many positive rows a fine-tune cannot be validated on a holdout.
const DEFAULT_MIN_POSITIVES: usize = 100;

struct Args {
    data: PathBuf,
    out: PathBuf,
    horizon_secs: i64,
    min_positives: usize,
    min_rows: usize,
}

impl Args {
    fn parse() -> Result<Self, String> {
        let mut args = Self {
            data: PathBuf::from("data"),
            out: PathBuf::from("data/perception-train.jsonl"),
            horizon_secs: DEFAULT_HORIZON_SECS,
            min_positives: DEFAULT_MIN_POSITIVES,
            min_rows: 2 * DEFAULT_MIN_POSITIVES,
        };
        let mut it = std::env::args().skip(1);
        while let Some(flag) = it.next() {
            let mut value = |name: &str| it.next().ok_or_else(|| format!("{name} needs a value"));
            match flag.as_str() {
                "--data" => args.data = PathBuf::from(value("--data")?),
                "--out" => args.out = PathBuf::from(value("--out")?),
                "--horizon-secs" => {
                    args.horizon_secs = value("--horizon-secs")?
                        .parse()
                        .map_err(|e| format!("--horizon-secs: {e}"))?;
                }
                "--min-positives" => {
                    args.min_positives = value("--min-positives")?
                        .parse()
                        .map_err(|e| format!("--min-positives: {e}"))?;
                }
                "--min-rows" => {
                    args.min_rows = value("--min-rows")?
                        .parse()
                        .map_err(|e| format!("--min-rows: {e}"))?;
                }
                other => return Err(format!("unknown flag {other}")),
            }
        }
        Ok(args)
    }
}

struct Row {
    t: i64,
    positive: bool,
    line: String,
}

fn epoch(ts: &str) -> Option<i64> {
    DateTime::parse_from_rfc3339(ts).ok().map(|t| t.timestamp())
}

fn jsonl_files(dir: &Path, prefix: &str) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| {
            path.extension().is_some_and(|ext| ext == "jsonl")
                && path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.starts_with(prefix))
        })
        .collect();
    files.sort();
    files
}

/// True when a fill lands at or before `t + horizon`.
fn has_fill_within(fills: &[i64], t: i64, horizon: i64) -> bool {
    match fills.partition_point(|fill| *fill < t) {
        index if index < fills.len() => fills[index] <= t + horizon,
        _ => false,
    }
}

fn read_fills(data: &Path) -> Vec<i64> {
    let mut fills = Vec::new();
    for file in jsonl_files(&data.join("fills"), "") {
        let Ok(body) = fs::read_to_string(&file) else {
            continue;
        };
        for line in body.lines() {
            let Ok(value) = serde_json::from_str::<Value>(line) else {
                continue;
            };
            if let Some(t) = value["ts"].as_str().and_then(epoch) {
                fills.push(t);
            }
        }
    }
    fills.sort_unstable();
    fills
}

type Skipped = BTreeMap<&'static str, usize>;
type PerMode = BTreeMap<String, (usize, usize)>;

fn collect(args: &Args, fills: &[i64], question: &Value) -> (Vec<Row>, Skipped, PerMode) {
    let mut rows = Vec::new();
    let mut skipped = Skipped::new();
    let mut per_mode = PerMode::new();

    for mode in ["market-live", "market-paper"] {
        for file in jsonl_files(&args.data.join(mode), "perception-") {
            let Ok(body) = fs::read_to_string(&file) else {
                continue;
            };
            for line in body.lines() {
                let Ok(record) = serde_json::from_str::<Value>(line) else {
                    continue;
                };
                let Some(state) = record["state"].as_str() else {
                    *skipped
                        .entry("no state (pre-ADR-0007 encoding)")
                        .or_default() += 1;
                    continue;
                };
                if record["vetoed"].as_bool() == Some(true) {
                    *skipped
                        .entry("vetoed (never reached the deep loop)")
                        .or_default() += 1;
                    continue;
                }
                let Some(t) = record["ts"].as_str().and_then(epoch) else {
                    *skipped.entry("unreadable timestamp").or_default() += 1;
                    continue;
                };
                let positive = has_fill_within(fills, t, args.horizon_secs);
                let label = if positive { "opportunity" } else { "no_edge" };
                rows.push(Row {
                    t,
                    positive,
                    line: json!({
                        "state": state,
                        "questions": { "gate": question },
                        "expected": { "gate": label },
                    })
                    .to_string(),
                });
                let entry = per_mode.entry(mode.to_string()).or_default();
                entry.0 += 1;
                if positive {
                    entry.1 += 1;
                }
            }
        }
    }

    rows.sort_by_key(|row| row.t);
    (rows, skipped, per_mode)
}

fn main() -> ExitCode {
    let args = match Args::parse() {
        Ok(args) => args,
        Err(err) => {
            eprintln!("export_perception: {err}");
            return ExitCode::from(2);
        }
    };

    let fills = read_fills(&args.data);
    if fills.is_empty() {
        eprintln!("export_perception: no fills under {}", args.data.display());
        return ExitCode::from(2);
    }

    let question = autobees::agent::labels::perception_question();
    let (rows, skipped, per_mode) = collect(&args, &fills, &question);
    let positives = rows.iter().filter(|row| row.positive).count();

    let mut body = String::with_capacity(rows.iter().map(|row| row.line.len() + 1).sum());
    for row in &rows {
        let _ = writeln!(body, "{}", row.line);
    }
    if let Some(parent) = args.out.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if let Err(err) = fs::write(&args.out, &body) {
        eprintln!("export_perception: write {}: {err}", args.out.display());
        return ExitCode::from(2);
    }

    println!("rows: {} (positives {positives})", rows.len());
    if !rows.is_empty() {
        println!(
            "positive rate: {:.1}% at a {}-second horizon",
            100.0 * positives as f64 / rows.len() as f64,
            args.horizon_secs
        );
    }
    for (mode, (count, pos)) in &per_mode {
        println!("  {mode}: {count} rows, {pos} positive");
    }
    for (reason, count) in &skipped {
        println!("  skipped {count} x {reason}");
    }
    println!("wrote {}", args.out.display());

    if positives < args.min_positives {
        eprintln!(
            "export_perception: {positives} positives is below --min-positives {}; a fine-tune cannot be held out on this label",
            args.min_positives
        );
        return ExitCode::from(2);
    }
    if rows.len() < args.min_rows {
        eprintln!(
            "export_perception: {} rows is below --min-rows {}",
            rows.len(),
            args.min_rows
        );
        return ExitCode::from(2);
    }
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::has_fill_within;

    #[test]
    fn a_fill_at_the_horizon_counts_and_one_past_it_does_not() {
        assert!(has_fill_within(&[1_000, 2_000], 1_000, 1_000));
        assert!(!has_fill_within(&[2_001], 1_000, 1_000));
        assert!(has_fill_within(&[2_001], 1_000, 1_001));
    }

    #[test]
    fn a_fill_before_the_tick_is_not_its_outcome() {
        assert!(!has_fill_within(&[900], 1_000, 3_600));
        assert!(!has_fill_within(&[], 1_000, 3_600));
    }
}
