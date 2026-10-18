//! Append-only evidence under `./data`. Every write is best-effort: an archive
//! failure logs and moves on, it never breaks a think cycle.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use serde_json::Value;

use crate::redact::redact;

pub struct Archive {
    root: PathBuf,
    mode: String,
    retention_days: u64,
}

impl Archive {
    pub fn new(root: impl Into<PathBuf>, mode: impl Into<String>, retention_days: u64) -> Self {
        Self {
            root: root.into(),
            mode: mode.into(),
            retention_days,
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    fn market_dir(&self) -> PathBuf {
        self.root.join(format!("market-{}", self.mode))
    }

    /// Raw market/news data: `market-{mode}/{kind}-YYYYMMDD.jsonl`.
    pub fn append_market(&self, kind: &str, value: &Value) {
        if let Err(err) = append_in(&self.market_dir(), &format!("{kind}-{}", utc_day()), value) {
            tracing::warn!("archive write failed ({kind}): {err}");
        }
    }

    /// Agent evidence: `{subdir}/YYYYMMDD.jsonl`.
    pub fn append_daily(&self, subdir: &str, value: &Value) {
        if let Err(err) = append_in(&self.root.join(subdir), &utc_day(), value) {
            tracing::warn!("archive write failed ({subdir}): {err}");
        }
    }

    pub fn write_text(&self, relative: &str, text: &str) {
        if let Err(err) = self.write_file(relative, text) {
            tracing::warn!("archive write failed ({relative}): {err}");
        }
    }

    pub fn write_json(&self, relative: &str, value: &Value) {
        let text = serde_json::to_string_pretty(value).unwrap_or_default();
        self.write_text(relative, &redact(&text));
    }

    fn write_file(&self, relative: &str, text: &str) -> std::io::Result<()> {
        let path = self.root.join(relative);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(path, text)
    }

    /// Remove old daily evidence. Playbooks, worker memos, run manifests and
    /// backups are kept.
    pub fn prune(&self) {
        if self.retention_days == 0 {
            return;
        }
        let Some(cutoff) = SystemTime::now().checked_sub(Duration::from_secs(
            self.retention_days.saturating_mul(86_400),
        )) else {
            return;
        };
        let dirs = [
            self.market_dir(),
            self.root.join("decisions"),
            self.root.join("equity"),
            self.root.join("theses"),
            self.root.join("calibration"),
            self.root.join("rejections"),
        ];
        for dir in dirs {
            prune_dir(&dir, cutoff);
        }
    }
}

fn append_in(dir: &Path, stem: &str, value: &Value) -> std::io::Result<()> {
    fs::create_dir_all(dir)?;
    let path = dir.join(format!("{stem}.jsonl"));
    let line = serde_json::to_string(value).unwrap_or_default();
    let mut file = OpenOptions::new().create(true).append(true).open(path)?;
    writeln!(file, "{}", redact(&line))
}

fn prune_dir(dir: &Path, cutoff: SystemTime) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(metadata) = entry.metadata() else {
            continue;
        };
        if !metadata.is_file() {
            continue;
        }
        if metadata.modified().is_ok_and(|modified| modified < cutoff) {
            let _ = fs::remove_file(entry.path());
        }
    }
}

pub fn utc_day() -> String {
    chrono::Utc::now().format("%Y%m%d").to_string()
}

pub fn utc_stamp() -> String {
    chrono::Utc::now().format("%Y%m%d-%H%M%S").to_string()
}
