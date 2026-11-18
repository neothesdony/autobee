//! Compares the active playbook in memory with the tracked export.
//! Drift is reported, never repaired by this module.

use std::path::{Path, PathBuf};

use rusqlite::{Connection, OpenFlags, OptionalExtension};

use crate::agent::memory::{Playbook, sha256_hex, tracked_playbook_path};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlaybookDrift {
    pub version: i64,
    pub db_sha256: String,
    pub tracked_path: PathBuf,
    pub tracked_sha256: Option<String>,
    pub tracked_error: Option<String>,
    pub matches: bool,
}

/// The active row in the playbook table, read without changing the database.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActivePlaybook {
    pub version: i64,
    pub body: String,
}

/// Read the active playbook through a read-only connection.
///
/// This path does not open the main migration handle, which creates
/// the schema when called on a missing file.
pub fn read_active_playbook(path: &Path) -> Result<ActivePlaybook, String> {
    let conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|err| format!("cannot open {} read-only: {err}", path.display()))?;
    conn.query_row(
        "SELECT version, body FROM queen_playbook WHERE active = 1 ORDER BY version DESC LIMIT 1",
        [],
        |row| {
            Ok(ActivePlaybook {
                version: row.get(0)?,
                body: row.get(1)?,
            })
        },
    )
    .optional()
    .map_err(|err| format!("cannot read active playbook: {err}"))?
    .ok_or_else(|| "no active playbook".to_string())
}

/// Compare the active body with the tracked export without writing anything.
/// A missing or unreadable tracked file is a mismatch, never a silent pass.
#[must_use]
pub fn drift_report(active: &Playbook, export_dir: &Path) -> PlaybookDrift {
    drift_report_body(active.version, &active.body, export_dir)
}

/// Compare a body already read from storage with the tracked export.
#[must_use]
pub fn drift_report_body(version: i64, body: &str, export_dir: &Path) -> PlaybookDrift {
    let tracked_path = tracked_playbook_path(export_dir, version);
    let (tracked_sha256, tracked_error) = match std::fs::read(&tracked_path) {
        Ok(bytes) => (Some(sha256_hex(&bytes)), None),
        Err(error) => (None, Some(error.to_string())),
    };
    let db_sha256 = sha256_hex(body.as_bytes());
    PlaybookDrift {
        version,
        matches: tracked_sha256.as_deref() == Some(db_sha256.as_str()),
        db_sha256,
        tracked_path,
        tracked_sha256,
        tracked_error,
    }
}
