use std::fs;

use autobees::archive::{Archive, utc_day};
use serde_json::json;
use tempfile::tempdir;

#[test]
fn writes_market_daily_text_and_json() {
    let dir = tempdir().unwrap();
    let archive = Archive::new(dir.path(), "paper", 365);

    archive.append_market("candles", &json!({"coin": "BTCUSDT", "n": 2}));
    archive.append_daily("decisions", &json!({"rationale": "hold"}));
    archive.write_text("playbook/v1.md", "edge_thesis: funding flips");
    archive.write_json("workers/memo-1.json", &json!({"findings": "ok"}));

    let date = utc_day();
    let candles = dir
        .path()
        .join(format!("market-paper/candles-{date}.jsonl"));
    let decisions = dir.path().join(format!("decisions/{date}.jsonl"));

    assert!(candles.exists());
    assert!(decisions.exists());
    assert!(dir.path().join("playbook/v1.md").exists());
    assert!(dir.path().join("workers/memo-1.json").exists());

    let body = fs::read_to_string(candles).unwrap();
    assert!(body.contains("BTCUSDT"));
    let playbook = fs::read_to_string(dir.path().join("playbook/v1.md")).unwrap();
    assert!(playbook.contains("funding"));
}

#[test]
fn appends_instead_of_overwriting() {
    let dir = tempdir().unwrap();
    let archive = Archive::new(dir.path(), "paper", 365);
    archive.append_daily("equity", &json!({"equity": "1000"}));
    archive.append_daily("equity", &json!({"equity": "1001"}));

    let path = dir.path().join(format!("equity/{}.jsonl", utc_day()));
    let body = fs::read_to_string(path).unwrap();
    assert_eq!(body.lines().count(), 2);
}
