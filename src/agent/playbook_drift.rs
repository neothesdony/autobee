use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::agent::memory::Playbook;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlaybookDrift {
    pub version: i64,
    pub db_sha256: String,
    pub tracked_path: PathBuf,
    pub tracked_sha256: Option<String>,
    pub matches: bool,
}

#[must_use]
pub fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

#[must_use]
pub fn tracked_path(dir: &Path, version: i64) -> PathBuf {
    dir.join(format!("v{version}.md"))
}

#[must_use]
pub fn drift_report(active: &Playbook, export_dir: &Path) -> std::io::Result<PlaybookDrift> {
    let tracked_path = tracked_path(export_dir, active.version);
    let tracked_sha256 = std::fs::read(&tracked_path)
        .ok()
        .map(|body| sha256_hex(&body));
    let db_sha256 = sha256_hex(active.body.as_bytes());
    Ok(PlaybookDrift {
        version: active.version,
        matches: tracked_sha256.as_deref() == Some(db_sha256.as_str()),
        db_sha256,
        tracked_path,
        tracked_sha256,
    })
}
