//! Export the perception archive as a Laya training set, and refuse to hand a
//! GPU a dataset its label cannot support.
//!
//! One row per gate tick that reached the deep loop (`vetoed` false), carrying
//! the exact state string the judge read and the engine's own answer for that
//! cycle. By default the label is the code's screen — `board_screen`, the
//! quorum verdict over the cycle's memos — which is dense and is what the gate
//! exists to predict. `--label fills` scores the tick against a fill within
//! `--horizon-secs` instead: the sparse outcome the gate used to be measured
//! by (3% of ticks), kept for comparison.
//!
//! The positive rate is the number that decides whether a run is worth a GPU.
//! `--min-positives` writes the dataset, prints the balance, and exits 2 below
//! the threshold; the exit code is the gate, not the prose.
//!
//! The expected label is the recommendation vocabulary: `LONG` when the code's
//! screen allowed a side, `HOLD` when it did not. The judge was re-labelled from
//! the old `opportunity`/`no_edge` pair, so `AGENT_PERCEPTION_GATE` must be
//! re-tuned on states archived after the change (ADR 0008); an old threshold
//! was fitted to a different question.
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

/// A screen record is written a few milliseconds after the gate's own tick, so
/// the join tolerates that much clock skew.
const SCREEN_TOLERANCE_MS: i64 = 10_000;

/// Where a row's label comes from.
#[derive(Clone, Copy, PartialEq, Eq)]
enum LabelSource {
    Screen,
    Fills,
}

struct Args {
    data: PathBuf,
    out: PathBuf,
    label: LabelSource,
    horizon_secs: i64,
    min_positives: usize,
    min_rows: usize,
}

impl Args {
    fn parse() -> Result<Self, String> {
        let mut args = Self {
            data: PathBuf::from("data"),
            out: PathBuf::from("data/perception-train.jsonl"),
            label: LabelSource::Screen,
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
                "--label" => {
                    args.label = match value("--label")?.as_str() {
                        "screen" => LabelSource::Screen,
                        "fills" => LabelSource::Fills,
                        other => return Err(format!("--label: {other} is not screen|fills")),
                    };
                }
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

fn epoch_ms(ts: &str) -> Option<i64> {
    DateTime::parse_from_rfc3339(ts)
        .ok()
        .map(|t| t.timestamp_millis())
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

/// The screen's answer per cycle, keyed by the cycle's start clock.
fn read_screens(data: &Path) -> BTreeMap<i64, bool> {
    let mut screens = BTreeMap::new();
    for mode in ["market-live", "market-paper"] {
        for file in jsonl_files(&data.join(mode), "screen-") {
            let Ok(body) = fs::read_to_string(&file) else {
                continue;
            };
            for line in body.lines() {
                let Ok(value) = serde_json::from_str::<Value>(line) else {
                    continue;
                };
                let (Some(cycle_ms), Some(opportunity)) =
                    (value["cycle_ms"].as_i64(), value["opportunity"].as_bool())
                else {
                    continue;
                };
                screens.insert(cycle_ms, opportunity);
            }
        }
    }
    screens
}

/// The screen answer for a tick, exact or within the clock-skew tolerance.
fn screen_for(screens: &BTreeMap<i64, bool>, cycle_ms: i64) -> Option<bool> {
    if let Some(answer) = screens.get(&cycle_ms) {
        return Some(*answer);
    }
    screens
        .range(cycle_ms - SCREEN_TOLERANCE_MS..=cycle_ms + SCREEN_TOLERANCE_MS)
        .min_by_key(|(key, _)| (*key - cycle_ms).abs())
        .map(|(_, answer)| *answer)
}

type Skipped = BTreeMap<&'static str, usize>;
type PerMode = BTreeMap<String, (usize, usize)>;

fn collect(
    args: &Args,
    fills: &[i64],
    screens: &BTreeMap<i64, bool>,
    question: &Value,
) -> (Vec<Row>, Skipped, PerMode) {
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
                let cycle_ms = record["cycle_ms"]
                    .as_i64()
                    .or_else(|| record["ts"].as_str().and_then(epoch_ms));
                let positive = match args.label {
                    LabelSource::Screen => {
                        let Some(cycle_ms) = cycle_ms else {
                            *skipped
                                .entry("no cycle clock to join the screen")
                                .or_default() += 1;
                            continue;
                        };
                        let Some(answer) = screen_for(screens, cycle_ms) else {
                            *skipped
                                .entry("no screen record for this cycle")
                                .or_default() += 1;
                            continue;
                        };
                        answer
                    }
                    LabelSource::Fills => has_fill_within(fills, t, args.horizon_secs),
                };
                let label = if positive { "LONG" } else { "HOLD" };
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
    let screens = read_screens(&args.data);
    match args.label {
        LabelSource::Fills if fills.is_empty() => {
            eprintln!("export_perception: no fills under {}", args.data.display());
            return ExitCode::from(2);
        }
        LabelSource::Screen if screens.is_empty() => {
            eprintln!(
                "export_perception: no screen records under {}; the engine must run one cycle with this build",
                args.data.display()
            );
            return ExitCode::from(2);
        }
        _ => {}
    }

    let question = autobees::agent::labels::recommendation_question();
    let (rows, skipped, per_mode) = collect(&args, &fills, &screens, &question);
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

    let source = match args.label {
        LabelSource::Screen => "screen (board_screen)",
        LabelSource::Fills => "fills",
    };
    println!("rows: {} (positives {positives})", rows.len());
    if !rows.is_empty() {
        println!(
            "positive rate: {:.1}% from {source}",
            100.0 * positives as f64 / rows.len() as f64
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
    use std::collections::BTreeMap;

    use super::{has_fill_within, screen_for};

    #[test]
    fn the_screen_join_tolerates_clock_skew_but_not_a_cycle() {
        let screens = BTreeMap::from([(1_000, true)]);

        assert_eq!(screen_for(&screens, 1_000), Some(true));
        assert_eq!(
            screen_for(&screens, 1_003),
            Some(true),
            "milliseconds apart"
        );
        assert_eq!(screen_for(&screens, 30_000), None, "a different cycle");
    }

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
