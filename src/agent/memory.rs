use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

use rusqlite::{Connection, OptionalExtension, params};
use rust_decimal::Decimal;
use rust_decimal::prelude::ToPrimitive;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::agent::metrics::{ClassStat, ClosedTrade};
use crate::agent::types::{Action, EdgeClass, FloorDecision, QueenIntent};
use crate::ledger::Ledger;
use crate::snapshot::GateSummary;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JournalEntry {
    pub id: i64,
    pub ts: i64,
    pub kind: String,
    pub coin: Option<String>,
    pub text: String,
    pub tags: String,
    pub decision_id: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Thesis {
    pub id: i64,
    pub coin: String,
    pub side: String,
    pub thesis: String,
    pub invalidation: String,
    pub edge_class: String,
    pub created: i64,
    pub closed: bool,
    /// The confidence the Queen stated when she opened this edge. A stop-guard
    /// exit has no decision of its own, so this is the only number the exit
    /// can be scored against.
    pub confidence: f64,
    /// Entry price, stop and notional as clamped at open. Together they give
    /// the risk in cash, which is what turns a PnL into an R multiple.
    pub entry_px: Option<Decimal>,
    pub stop_px: Option<Decimal>,
    pub size_usd: Option<Decimal>,
    /// Queen's decision on the 0.5% prose floor (admit/reject/override).
    pub floor_decision: FloorDecision,
    /// Free-text reason for the floor decision.
    pub floor_reason: String,
    /// Stop distance as % of entry price (computed at entry).
    pub stop_distance_pct: Option<f64>,
    /// Target multiple in R (e.g., 6.96).
    pub target_multiple: Option<f64>,
    /// Realised round-trip cost as fraction of stop (fees + slippage) / stop_distance.
    pub cost_ratio_realised: Option<f64>,
    /// Realised slippage in basis points (fill - decision_mark) / entry * 10000.
    pub slippage_bps: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Playbook {
    pub version: i64,
    pub body: String,
    pub reason: String,
    pub created: i64,
    pub active: bool,
}

impl Default for Playbook {
    fn default() -> Self {
        Self {
            version: 0,
            body: String::new(),
            reason: "empty".into(),
            created: 0,
            active: true,
        }
    }
}

/// Why a playbook write or activation was refused.
#[derive(Debug)]
pub enum PlaybookError {
    Db(rusqlite::Error),
    /// A version already exists with a different body. Versions are
    /// immutable; a change needs a new version.
    Immutable {
        version: i64,
    },
    /// The body failed the section, length, or contradiction contract.
    Validation(Vec<String>),
}

impl std::fmt::Display for PlaybookError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Db(err) => write!(f, "playbook database error: {err}"),
            Self::Immutable { version } => write!(
                f,
                "playbook version {version} already exists with a different body"
            ),
            Self::Validation(reasons) => {
                write!(f, "playbook validation failed: {}", reasons.join("; "))
            }
        }
    }
}

impl std::error::Error for PlaybookError {}

impl From<rusqlite::Error> for PlaybookError {
    fn from(err: rusqlite::Error) -> Self {
        Self::Db(err)
    }
}

/// One audited activation.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlaybookAudit {
    pub id: i64,
    pub version: i64,
    pub body_sha256: String,
    pub reason: String,
    pub actor: String,
    pub created: i64,
    pub active: bool,
}

/// One analyzer pass over a proposed playbook. The deterministic diff and the
/// model's findings are stored as JSON; the verdict already reflects the
/// combination rule, so a reader never has to re-run it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlaybookReview {
    pub version: i64,
    pub ts: i64,
    pub model: String,
    pub verdict: String,
    pub summary: String,
    pub diff: String,
    pub findings: String,
    pub tape_ts: i64,
    pub status: String,
}

/// A pending review joined to the proposal it reviews. `created` and `reason`
/// belong to `queen_playbook`: the card shows what the Queen wrote and when,
/// beside the analyzer's own timestamp.
#[derive(Debug, Clone)]
pub struct PendingReview {
    pub row: PlaybookReview,
    pub created: i64,
    pub reason: String,
}

#[must_use]
pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

#[must_use]
pub(crate) fn tracked_playbook_path(dir: &Path, version: i64) -> PathBuf {
    dir.join(format!("v{version}.md"))
}

/// Write a playbook body to `dir/vN.md`. The tracked copy lives under
/// `docs/playbook`; the caller decides the directory so a test can use a temp
/// dir and production can honour `PLAYBOOK_EXPORT_DIR`.
pub fn export_playbook(version: i64, body: &str, dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    std::fs::write(tracked_playbook_path(dir, version), body)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolStat {
    pub tool: String,
    pub uses: i64,
    pub hits: i64,
    pub usefulness: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CalibrationRow {
    pub said: f64,
    pub realised: f64,
    pub brier: f64,
}

/// The calibration record a decision is judged on: the calling mode's own
/// samples plus, in live, paper's as a permanent weighted prior.
///
/// `live_*` is the calling mode. `paper_*` is zero for a paper handle or a
/// zero weight. `effective_*` is the blend the consumers read.
#[derive(Debug, Clone, Copy, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct CalibrationPool {
    pub live_samples: i64,
    pub live_hits: i64,
    pub live_brier: f64,
    pub paper_samples: i64,
    pub paper_hits: i64,
    pub paper_brier: f64,
    pub effective_samples: f64,
    pub effective_hits: f64,
    pub effective_brier: f64,
}

/// Persisted paper account: the start cash is part of the key so changing
/// `AUTOBEES_START_CASH` does not silently mix two different accounts.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SavedLedger {
    pub start_cash: Decimal,
    pub ledger: Ledger,
}

/// The wallet and booked total at the last parity check. Keyed by mode and
/// venue, so demo and mainnet balances never share a baseline.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WalletCheckpoint {
    pub wallet: Decimal,
    pub booked: Decimal,
    pub ts: i64,
}

/// SQLite-backed Queen memory. One connection behind a mutex; WAL keeps
/// readers and the writer from blocking each other in the real process.
pub struct Memory {
    conn: Mutex<Connection>,
    /// The run that owns this handle. Reads and writes are scoped to it so a
    /// paper thesis, trade or calibration sample never reaches a live
    /// decision or dashboard. Paper keeps the legacy unscoped meta keys.
    mode: String,
    /// How much of paper's calibration record a live decision keeps hearing.
    /// Zero by default, so every existing number is unchanged until a caller
    /// asks for the blend.
    paper_weight: f64,
}

impl Memory {
    pub fn open(path: &Path) -> rusqlite::Result<Self> {
        Self::open_with_mode(path, "paper")
    }

    pub fn open_with_mode(path: &Path, mode: &str) -> rusqlite::Result<Self> {
        let conn = crate::db::open_db(path)?;
        crate::db::create_schema(&conn)?;
        Ok(Self {
            conn: Mutex::new(conn),
            mode: mode.to_string(),
            paper_weight: 0.0,
        })
    }

    pub fn in_memory() -> rusqlite::Result<Self> {
        Self::in_memory_with_mode("paper")
    }

    pub fn in_memory_with_mode(mode: &str) -> rusqlite::Result<Self> {
        let conn = Connection::open_in_memory()?;
        crate::db::create_schema(&conn)?;
        Ok(Self {
            conn: Mutex::new(conn),
            mode: mode.to_string(),
            paper_weight: 0.0,
        })
    }

    /// Give paper's calibration record a permanent minority vote. Clamped to
    /// `0.0..=1.0`: a weight above one would let the shadow account outweigh
    /// the live record it is supposed to inform.
    #[must_use]
    pub fn with_paper_weight(mut self, weight: f64) -> Self {
        self.paper_weight = if weight.is_finite() {
            weight.clamp(0.0, 1.0)
        } else {
            0.0
        };
        self
    }

    #[must_use]
    pub fn mode(&self) -> &str {
        &self.mode
    }

    /// How much paper's calibration record counts here. Zero on a paper
    /// handle or when the blend is off.
    #[must_use]
    pub fn paper_weight(&self) -> f64 {
        if self.mode == "paper" {
            0.0
        } else {
            self.paper_weight
        }
    }

    fn guard(&self) -> MutexGuard<'_, Connection> {
        self.conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub fn append_journal(
        &self,
        kind: &str,
        coin: Option<&str>,
        text: &str,
        tags: &str,
        decision_id: Option<i64>,
    ) -> rusqlite::Result<i64> {
        let conn = self.guard();
        // Every journal write is model output or model-adjacent, so it is
        // scrubbed before it lands. The design requires redaction on every
        // persisted string, not only on the archive path.
        conn.execute(
            "INSERT INTO queen_journal (mode, ts, kind, coin, text, tags, decision_id)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                self.mode,
                now(),
                kind,
                coin,
                crate::redact::redact(text),
                tags,
                decision_id
            ],
        )?;
        let id = conn.last_insert_rowid();
        tracing::debug!(
            id,
            kind,
            coin = ?coin,
            decision_id = ?decision_id,
            chars = text.chars().count(),
            "journal appended"
        );
        Ok(id)
    }

    /// Save the paper account under a mode-scoped key. Live mode is
    /// deliberately not restored from this snapshot: it must reconcile with
    /// the venue first.
    pub fn set_meta(&self, key: &str, value: &str) -> rusqlite::Result<()> {
        let conn = self.guard();
        conn.execute(
            "INSERT INTO meta (key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )?;
        Ok(())
    }

    pub fn meta(&self, key: &str) -> rusqlite::Result<Option<String>> {
        let conn = self.guard();
        let mut stmt = conn.prepare("SELECT value FROM meta WHERE key = ?1")?;
        let mut rows = stmt.query_map(params![key], |row| row.get(0))?;
        rows.next().transpose()
    }

    /// Persisted regime-dwell state: (regime, entered_at_ms, confirmed_at_ms).
    /// `confirmed_at` is None until the 24-hour dwell has been satisfied.
    pub fn regime_state(&self) -> rusqlite::Result<Option<(String, i64, Option<i64>)>> {
        let conn = self.guard();
        let mut stmt = conn.prepare(
            "SELECT value FROM meta WHERE key = 'regime'
             UNION ALL SELECT value FROM meta WHERE key = 'regime_entered_at'
             UNION ALL SELECT value FROM meta WHERE key = 'regime_confirmed_at'",
        )?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
        let vals: Vec<String> = rows.collect::<rusqlite::Result<Vec<_>>>()?;
        if vals.is_empty() {
            return Ok(None);
        }
        let regime = vals.first().cloned().unwrap_or_default();
        let entered = vals.get(1).and_then(|v| v.parse::<i64>().ok()).unwrap_or(0);
        let confirmed = vals.get(2).and_then(|v| v.parse::<i64>().ok());
        Ok(Some((regime, entered, confirmed)))
    }

    pub fn set_regime_state(
        &self,
        regime: &str,
        entered_at: i64,
        confirmed_at: Option<i64>,
    ) -> rusqlite::Result<()> {
        let conn = self.guard();
        conn.execute(
            "INSERT INTO meta (key, value) VALUES ('regime', ?1)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![regime],
        )?;
        conn.execute(
            "INSERT INTO meta (key, value) VALUES ('regime_entered_at', ?1)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![entered_at.to_string()],
        )?;
        if let Some(v) = confirmed_at {
            conn.execute(
                "INSERT INTO meta (key, value) VALUES ('regime_confirmed_at', ?1)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                params![v.to_string()],
            )?;
        } else {
            conn.execute(
                "DELETE FROM meta WHERE key = 'regime_confirmed_at'",
                params![],
            )?;
        }
        Ok(())
    }

    /// A meta key scoped to this run. Paper keeps the historical unsuffixed
    /// key so its evolution cadence and shadow window survive the upgrade;
    /// every other mode gets its own key.
    fn scoped_key(&self, key: &str) -> String {
        if self.mode == "paper" {
            key.to_string()
        } else {
            format!("{key}:{}", self.mode)
        }
    }

    pub fn meta_mode(&self, key: &str) -> rusqlite::Result<Option<String>> {
        self.meta(&self.scoped_key(key))
    }

    pub fn set_meta_mode(&self, key: &str, value: &str) -> rusqlite::Result<()> {
        self.set_meta(&self.scoped_key(key), value)
    }

    pub fn save_shadow(
        &self,
        window: Option<&crate::agent::evolution::ShadowWindow>,
    ) -> rusqlite::Result<()> {
        let conn = self.guard();
        let key = self.scoped_key("evolution:shadow");
        match window {
            Some(window) => {
                let body = serde_json::to_string(window).unwrap_or_else(|_| "null".into());
                conn.execute(
                    "INSERT INTO meta (key, value) VALUES (?1, ?2)
                     ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                    params![key, body],
                )?;
            }
            None => {
                conn.execute("DELETE FROM meta WHERE key = ?1", params![key])?;
            }
        }
        Ok(())
    }

    /// Abandon an open shadow window because its candidate is the active
    /// playbook. Returns the candidate version when one was stored.
    ///
    /// The journal is the audit trail (`playbook_change`, `shadow_abandoned`);
    /// the persisted row is removed so the next boot does not resume it.
    pub fn abandon_shadow(
        &self,
        active_version: i64,
        reason: &str,
    ) -> rusqlite::Result<Option<i64>> {
        let Some(raw) = self.meta_mode("evolution:shadow")? else {
            return Ok(None);
        };
        let version = serde_json::from_str::<crate::agent::evolution::ShadowWindow>(&raw)
            .map_or(0, |window| window.version);
        if version > active_version {
            return Ok(None);
        }
        let text = if version > 0 {
            format!("shadow_abandoned v{version}: {reason}")
        } else {
            format!("shadow_abandoned: {reason}")
        };
        let _ = self.append_journal("playbook_change", Some("shadow"), &text, "auto", None);
        self.save_shadow(None)?;
        Ok(Some(version))
    }

    pub fn load_shadow(&self) -> Option<crate::agent::evolution::ShadowWindow> {
        let raw = self.meta_mode("evolution:shadow").ok().flatten()?;
        serde_json::from_str(&raw).ok()
    }

    pub fn save_ledger(
        &self,
        mode: &str,
        start_cash: Decimal,
        ledger: &Ledger,
    ) -> rusqlite::Result<()> {
        let saved = SavedLedger {
            start_cash,
            ledger: ledger.clone(),
        };
        let encoded = serde_json::to_string(&saved)
            .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
        self.guard().execute(
            "INSERT INTO meta (key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![format!("ledger:{mode}"), encoded],
        )?;
        Ok(())
    }

    pub fn load_ledger(&self, mode: &str) -> rusqlite::Result<Option<SavedLedger>> {
        let raw: Option<String> = self
            .guard()
            .query_row(
                "SELECT value FROM meta WHERE key = ?1",
                params![format!("ledger:{mode}")],
                |row| row.get(0),
            )
            .optional()?;
        let Some(raw) = raw else {
            return Ok(None);
        };
        let saved = serde_json::from_str(&raw).map_err(|e| {
            rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, Box::new(e))
        })?;
        Ok(Some(saved))
    }

    /// Newest journal entries whose kind is one of `kinds`.
    pub fn recent_journal_kinds(
        &self,
        kinds: &[&str],
        n: usize,
    ) -> rusqlite::Result<Vec<JournalEntry>> {
        if kinds.is_empty() {
            return Ok(Vec::new());
        }
        let conn = self.guard();
        let placeholders = vec!["?"; kinds.len()].join(",");
        let sql = format!(
            "SELECT id, ts, kind, coin, text, tags, decision_id
             FROM queen_journal WHERE mode = ?1 AND kind IN ({placeholders})
             ORDER BY id DESC LIMIT ?{}",
            kinds.len() + 2
        );
        let limit = i64::try_from(n).unwrap_or(i64::MAX);
        let mut binds: Vec<&dyn rusqlite::ToSql> = Vec::with_capacity(kinds.len() + 2);
        binds.push(&self.mode);
        for kind in kinds {
            binds.push(kind);
        }
        binds.push(&limit);
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(binds.as_slice(), row_to_journal)?;
        rows.collect()
    }

    /// The newest flat, market-wide thesis.
    ///
    /// A standing thesis is a journal row, not a position: it carries no coin
    /// and never closes. The Live thesis card reads this instead of scanning
    /// `recent_activity`, which is capped at 40 entries and scrolls the
    /// declaration off within hours.
    pub fn standing_thesis(&self) -> rusqlite::Result<Option<JournalEntry>> {
        let conn = self.guard();
        let mut stmt = conn.prepare(
            "SELECT id, ts, kind, coin, text, tags, decision_id
             FROM queen_journal
             WHERE mode = ?1 AND kind = 'thesis' AND tags LIKE '%flat%'
             ORDER BY id DESC LIMIT 1",
        )?;
        let mut rows = stmt.query_map(params![self.mode], row_to_journal)?;
        rows.next().transpose()
    }

    pub fn recent_journal(
        &self,
        n: usize,
        tag: Option<&str>,
    ) -> rusqlite::Result<Vec<JournalEntry>> {
        let conn = self.guard();
        let mut entries = Vec::new();
        if let Some(tag) = tag {
            let mut stmt = conn.prepare(
                "SELECT id, ts, kind, coin, text, tags, decision_id
                 FROM queen_journal
                 WHERE mode = ?1 AND tags LIKE '%' || ?2 || '%'
                 ORDER BY id DESC LIMIT ?3",
            )?;
            let rows = stmt.query_map(
                params![self.mode, tag, i64::try_from(n).unwrap_or(i64::MAX)],
                row_to_journal,
            )?;
            for row in rows {
                entries.push(row?);
            }
        } else {
            let mut stmt = conn.prepare(
                "SELECT id, ts, kind, coin, text, tags, decision_id
                 FROM queen_journal WHERE mode = ?1 ORDER BY id DESC LIMIT ?2",
            )?;
            let rows = stmt.query_map(
                params![self.mode, i64::try_from(n).unwrap_or(i64::MAX)],
                row_to_journal,
            )?;
            for row in rows {
                entries.push(row?);
            }
        }
        Ok(entries)
    }

    pub fn upsert_thesis(&self, t: &Thesis) -> rusqlite::Result<()> {
        let conn = self.guard();
        conn.execute(
            "INSERT INTO queen_thesis (mode, coin, side, thesis, invalidation, edge_class, created, closed, confidence, entry_px, stop_px, size_usd, floor_decision, floor_reason, stop_distance_pct, target_multiple, cost_ratio_realised, slippage_bps)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18)
             ON CONFLICT(coin, mode) DO UPDATE SET
                -- A closed row is history. Reopening the coin is a new edge,
                -- so its clock starts now; an add on an open row keeps the
                -- original open time.
                created = CASE
                    WHEN queen_thesis.closed != 0 THEN excluded.created
                    ELSE queen_thesis.created
                END,
                side = excluded.side,
                thesis = excluded.thesis,
                invalidation = excluded.invalidation,
                edge_class = excluded.edge_class,
                closed = excluded.closed,
                confidence = excluded.confidence,
                entry_px = excluded.entry_px,
                stop_px = excluded.stop_px,
                size_usd = excluded.size_usd,
                floor_decision = excluded.floor_decision,
                floor_reason = excluded.floor_reason,
                stop_distance_pct = excluded.stop_distance_pct,
                target_multiple = excluded.target_multiple,
                cost_ratio_realised = excluded.cost_ratio_realised,
                slippage_bps = excluded.slippage_bps",
            params![
                self.mode,
                t.coin,
                t.side,
                t.thesis,
                t.invalidation,
                t.edge_class,
                if t.created == 0 { now() } else { t.created },
                i64::from(t.closed),
                t.confidence,
                t.entry_px.map(|d| d.to_string()),
                t.stop_px.map(|d| d.to_string()),
                t.size_usd.map(|d| d.to_string()),
                t.floor_decision.to_string(),
                t.floor_reason,
                t.stop_distance_pct,
                t.target_multiple,
                t.cost_ratio_realised,
                t.slippage_bps
            ],
        )?;
        Ok(())
    }

    pub fn open_theses(&self) -> rusqlite::Result<Vec<Thesis>> {
        let conn = self.guard();
        let mut stmt = conn.prepare(
            "SELECT id, coin, side, thesis, invalidation, edge_class, created, closed, confidence, entry_px, stop_px, size_usd, floor_decision, floor_reason, stop_distance_pct, target_multiple, cost_ratio_realised, slippage_bps
             FROM queen_thesis WHERE closed = 0 AND mode = ?1 ORDER BY id",
        )?;
        let rows = stmt.query_map(params![self.mode], row_to_thesis)?;
        rows.collect()
    }

    pub fn thesis_by_coin(&self, coin: &str) -> rusqlite::Result<Option<Thesis>> {
        let conn = self.guard();
        let mut stmt = conn.prepare(
            "SELECT id, coin, side, thesis, invalidation, edge_class, created, closed, confidence, entry_px, stop_px, size_usd, floor_decision, floor_reason, stop_distance_pct, target_multiple, cost_ratio_realised, slippage_bps
             FROM queen_thesis WHERE coin = ?1 AND mode = ?2",
        )?;
        let mut rows = stmt.query_map(params![coin, self.mode], row_to_thesis)?;
        rows.next().transpose()
    }

    /// The thesis that still governs a position. A closed row is history and
    /// must not label or score the next exit on this coin.
    pub fn open_thesis_by_coin(&self, coin: &str) -> rusqlite::Result<Option<Thesis>> {
        let conn = self.guard();
        let mut stmt = conn.prepare(
            "SELECT id, coin, side, thesis, invalidation, edge_class, created, closed, confidence, entry_px, stop_px, size_usd, floor_decision, floor_reason, stop_distance_pct, target_multiple, cost_ratio_realised, slippage_bps
             FROM queen_thesis WHERE coin = ?1 AND closed = 0 AND mode = ?2
             ORDER BY id DESC LIMIT 1",
        )?;
        let mut rows = stmt.query_map(params![coin, self.mode], row_to_thesis)?;
        rows.next().transpose()
    }

    pub fn close_thesis(&self, coin: &str) -> rusqlite::Result<()> {
        let conn = self.guard();
        conn.execute(
            "UPDATE queen_thesis SET closed = 1 WHERE coin = ?1 AND mode = ?2",
            params![coin, self.mode],
        )?;
        Ok(())
    }

    pub fn current_playbook(&self) -> rusqlite::Result<Playbook> {
        let conn = self.guard();
        let mut stmt = conn.prepare(
            "SELECT version, body, reason, created, active
             FROM queen_playbook WHERE active = 1 ORDER BY version DESC LIMIT 1",
        )?;
        let mut rows = stmt.query_map([], row_to_playbook)?;
        Ok(rows.next().transpose()?.unwrap_or_default())
    }

    pub fn save_playbook_version(&self, p: &Playbook) -> Result<(), PlaybookError> {
        let mut conn = self.guard();
        let tx = conn.transaction()?;
        let existing: Option<String> = tx
            .query_row(
                "SELECT body FROM queen_playbook WHERE version = ?1",
                params![p.version],
                |row| row.get(0),
            )
            .optional()?;
        if existing.as_deref().is_some_and(|body| body != p.body) {
            return Err(PlaybookError::Immutable { version: p.version });
        }
        crate::agent::playbook::validate_playbook_body(&p.body)
            .map_err(PlaybookError::Validation)?;
        if p.active {
            tx.execute("UPDATE queen_playbook SET active = 0", [])?;
        }
        let body_sha256 = sha256_hex(p.body.as_bytes());
        tx.execute(
            "INSERT INTO queen_playbook (version, body, reason, created, active, body_sha256)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(version) DO UPDATE SET
                body = excluded.body,
                reason = excluded.reason,
                active = excluded.active,
                body_sha256 = excluded.body_sha256",
            params![
                p.version,
                p.body,
                p.reason,
                if p.created == 0 { now() } else { p.created },
                i64::from(p.active),
                body_sha256
            ],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Activate one stored version after validating it. Deactivates every
    /// other version and writes exactly one audit row. This does not write
    /// files; callers that want the tracked copy also call
    /// `export_playbook`.
    pub fn activate_playbook(
        &self,
        version: i64,
        actor: &str,
        reason: &str,
    ) -> Result<(), PlaybookError> {
        let body: String = {
            let conn = self.guard();
            conn.query_row(
                "SELECT body FROM queen_playbook WHERE version = ?1",
                params![version],
                |row| row.get(0),
            )
            .optional()?
            .ok_or(rusqlite::Error::QueryReturnedNoRows)?
        };
        crate::agent::playbook::validate_playbook_body(&body).map_err(PlaybookError::Validation)?;
        let body_sha256 = sha256_hex(body.as_bytes());
        let mut conn = self.guard();
        let tx = conn.transaction()?;
        tx.execute("UPDATE queen_playbook SET active = 0", [])?;
        tx.execute(
            "UPDATE queen_playbook SET active = 1, body_sha256 = ?1 WHERE version = ?2",
            params![body_sha256, version],
        )?;
        tx.execute(
            "INSERT INTO queen_playbook_audit
                (version, body_sha256, reason, actor, created, active)
             VALUES (?1, ?2, ?3, ?4, ?5, 1)",
            params![version, body_sha256, reason, actor, now()],
        )?;
        tx.commit()?;
        // Drop the connection guard before re-entering `Memory`; the
        // abandonment re-acquires it and the mutex is not re-entrant.
        drop(conn);
        // An activation is the moment the shadow comparison stops meaning
        // anything. Drop the stored window so a restart does not resume it;
        // in-memory windows are cleared by the process that owns them.
        let _ = self.abandon_shadow(version, "candidate became active");
        Ok(())
    }

    pub fn playbook_audit(&self) -> rusqlite::Result<Vec<PlaybookAudit>> {
        let conn = self.guard();
        let mut stmt = conn.prepare(
            "SELECT id, version, body_sha256, reason, actor, created, active
             FROM queen_playbook_audit ORDER BY id",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok(PlaybookAudit {
                id: row.get(0)?,
                version: row.get(1)?,
                body_sha256: row.get(2)?,
                reason: row.get(3)?,
                actor: row.get(4)?,
                created: row.get(5)?,
                active: row.get::<_, i64>(6)? != 0,
            })
        })?;
        rows.collect()
    }

    pub fn playbook_versions(&self) -> rusqlite::Result<Vec<Playbook>> {
        let conn = self.guard();
        let mut stmt = conn.prepare(
            "SELECT version, body, reason, created, active
             FROM queen_playbook ORDER BY version",
        )?;
        let rows = stmt.query_map([], row_to_playbook)?;
        rows.collect()
    }

    /// The newest Queen-authored candidate that is newer than the active
    /// playbook. Used only when the owner has opted into auto-approval.
    pub fn latest_inactive_queen_playbook(&self) -> rusqlite::Result<Option<Playbook>> {
        let conn = self.guard();
        let mut stmt = conn.prepare(
            "SELECT version, body, reason, created, active
             FROM queen_playbook
             WHERE active = 0
               AND reason LIKE 'queen proposal%'
               AND version > (SELECT COALESCE(MAX(version), 0)
                              FROM queen_playbook WHERE active = 1)
             ORDER BY version DESC LIMIT 1",
        )?;
        let mut rows = stmt.query_map([], row_to_playbook)?;
        rows.next().transpose()
    }

    /// Store one review. A version has exactly one row; a re-run replaces it.
    pub fn save_playbook_review(&self, r: &PlaybookReview) -> rusqlite::Result<()> {
        let conn = self.guard();
        conn.execute(
            "INSERT INTO queen_playbook_review
                (version, ts, model, verdict, summary, diff, findings, tape_ts, status)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
             ON CONFLICT(version) DO UPDATE SET
                ts = excluded.ts,
                model = excluded.model,
                verdict = excluded.verdict,
                summary = excluded.summary,
                diff = excluded.diff,
                findings = excluded.findings,
                tape_ts = excluded.tape_ts,
                status = excluded.status",
            params![
                r.version, r.ts, r.model, r.verdict, r.summary, r.diff, r.findings, r.tape_ts,
                r.status
            ],
        )?;
        Ok(())
    }

    pub fn playbook_review(&self, version: i64) -> rusqlite::Result<Option<PlaybookReview>> {
        let conn = self.guard();
        let mut stmt = conn.prepare(
            "SELECT version, ts, model, verdict, summary, diff, findings, tape_ts, status
             FROM queen_playbook_review WHERE version = ?1",
        )?;
        let mut rows = stmt.query_map(params![version], row_to_playbook_review)?;
        rows.next().transpose()
    }

    /// The review the board shows: the newest pending one that still points at
    /// a proposal newer than the active playbook.
    pub fn pending_playbook_review(&self) -> rusqlite::Result<Option<PendingReview>> {
        let conn = self.guard();
        let mut stmt = conn.prepare(
            "SELECT r.version, r.ts, r.model, r.verdict, r.summary, r.diff,
                    r.findings, r.tape_ts, r.status, p.created, p.reason
             FROM queen_playbook_review r
             JOIN queen_playbook p ON p.version = r.version
             WHERE r.status = 'pending'
               AND r.version > (SELECT COALESCE(MAX(version), 0)
                                FROM queen_playbook WHERE active = 1)
             ORDER BY r.version DESC LIMIT 1",
        )?;
        let mut rows = stmt.query_map([], |row| {
            Ok(PendingReview {
                row: row_to_playbook_review(row)?,
                created: row.get(9)?,
                reason: row.get(10)?,
            })
        })?;
        rows.next().transpose()
    }

    pub fn set_playbook_review_status(&self, version: i64, status: &str) -> rusqlite::Result<()> {
        let conn = self.guard();
        conn.execute(
            "UPDATE queen_playbook_review SET status = ?1 WHERE version = ?2",
            params![status, version],
        )?;
        Ok(())
    }

    /// Every pending review except this version is stale: a newer proposal is
    /// the one the owner is being asked about.
    pub fn supersede_playbook_reviews(&self, except: i64) -> rusqlite::Result<()> {
        let conn = self.guard();
        conn.execute(
            "UPDATE queen_playbook_review SET status = 'superseded'
             WHERE status = 'pending' AND version != ?1",
            params![except],
        )?;
        Ok(())
    }

    /// The newest inactive proposal above the active version that has no
    /// review yet. Deliberately not filtered on `reason`: a Queen proposal can
    /// carry free-text context, and v8 does.
    pub fn unreviewed_playbook(&self) -> rusqlite::Result<Option<Playbook>> {
        let conn = self.guard();
        let mut stmt = conn.prepare(
            "SELECT p.version, p.body, p.reason, p.created, p.active
             FROM queen_playbook p
             LEFT JOIN queen_playbook_review r ON r.version = p.version
             WHERE p.active = 0
               AND r.version IS NULL
               AND p.version > (SELECT COALESCE(MAX(version), 0)
                                FROM queen_playbook WHERE active = 1)
             ORDER BY p.version DESC LIMIT 1",
        )?;
        let mut rows = stmt.query_map([], row_to_playbook)?;
        rows.next().transpose()
    }

    /// Record the owner's refusal. An inactive audit row is the durable
    /// trace; the version itself is left untouched and still immutable.
    pub fn record_playbook_rejection(
        &self,
        version: i64,
        actor: &str,
        reason: &str,
    ) -> rusqlite::Result<()> {
        let conn = self.guard();
        let body: String = conn
            .query_row(
                "SELECT body FROM queen_playbook WHERE version = ?1",
                params![version],
                |row| row.get(0),
            )
            .optional()?
            .ok_or(rusqlite::Error::QueryReturnedNoRows)?;
        let body_sha256 = sha256_hex(body.as_bytes());
        conn.execute(
            "INSERT INTO queen_playbook_audit
                (version, body_sha256, reason, actor, created, active)
             VALUES (?1, ?2, ?3, ?4, ?5, 0)",
            params![version, body_sha256, reason, actor, now()],
        )?;
        Ok(())
    }

    /// Record one scored outcome against the edge that produced it.
    ///
    /// The class is what lets the gate judge trend calibration on trend
    /// trades; a pooled number hid a bad mean-reversion record inside the
    /// trend gate's input.
    pub fn append_calibration_for(
        &self,
        edge_class: &str,
        said: f64,
        realised: f64,
        brier: f64,
    ) -> rusqlite::Result<()> {
        let conn = self.guard();
        conn.execute(
            "INSERT INTO queen_calibration (mode, ts, said, realised, brier, edge_class)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![self.mode, now(), said, realised, brier, edge_class],
        )?;
        Ok(())
    }

    /// A sample with no class attribution. Fixtures and callers that predate
    /// the class-aware writer keep compiling; a real exit uses
    /// [`Self::append_calibration_for`].
    pub fn append_calibration(&self, said: f64, realised: f64, brier: f64) -> rusqlite::Result<()> {
        self.append_calibration_for("other", said, realised, brier)
    }

    /// Persist a decision before any order is sent.
    pub fn record_decision(
        &self,
        decision: &crate::agent::types::QueenDecision,
    ) -> rusqlite::Result<i64> {
        let conn = self.guard();
        let actions = serde_json::to_string(&decision.actions).unwrap_or_else(|_| "[]".into());
        conn.execute(
            "INSERT INTO decisions (mode, ts, rationale, actions) VALUES (?1, ?2, ?3, ?4)",
            params![self.mode, now(), decision.rationale, actions],
        )?;
        let id = conn.last_insert_rowid();
        tracing::debug!(
            id,
            actions = decision.actions.len(),
            rationale_chars = decision.rationale.chars().count(),
            "decision recorded"
        );
        Ok(id)
    }

    pub fn decision_count(&self) -> rusqlite::Result<i64> {
        let conn = self.guard();
        conn.query_row(
            "SELECT COUNT(*) FROM decisions WHERE mode = ?1",
            params![self.mode],
            |row| row.get(0),
        )
    }

    /// Every tool call the Queen has made, successes and misses.
    pub fn tool_call_total(&self) -> rusqlite::Result<i64> {
        let conn = self.guard();
        conn.query_row(
            "SELECT COALESCE(SUM(uses), 0) FROM queen_tool_stats WHERE mode = ?1",
            params![self.mode],
            |row| row.get(0),
        )
    }

    pub fn tool_stats(&self, n: usize) -> rusqlite::Result<Vec<ToolStat>> {
        let conn = self.guard();
        let mut stmt = conn.prepare(
            "SELECT tool, uses, hits, usefulness FROM queen_tool_stats
             WHERE mode = ?1 ORDER BY uses DESC, tool ASC LIMIT ?2",
        )?;
        let rows = stmt.query_map(
            params![self.mode, i64::try_from(n).unwrap_or(i64::MAX)],
            |row| {
                Ok(ToolStat {
                    tool: row.get(0)?,
                    uses: row.get(1)?,
                    hits: row.get(2)?,
                    usefulness: row.get(3)?,
                })
            },
        )?;
        rows.collect()
    }

    pub fn calibration_rows(&self, n: usize) -> rusqlite::Result<Vec<CalibrationRow>> {
        let conn = self.guard();
        let mut stmt = conn.prepare(
            "SELECT said, realised, brier FROM queen_calibration
             WHERE mode = ?1 ORDER BY ts DESC LIMIT ?2",
        )?;
        let rows = stmt.query_map(
            params![self.mode, i64::try_from(n).unwrap_or(i64::MAX)],
            |row| {
                Ok(CalibrationRow {
                    said: row.get(0)?,
                    realised: row.get(1)?,
                    brier: row.get(2)?,
                })
            },
        )?;
        rows.collect()
    }

    /// Stable, ordered rows used by replay/parity checks.
    /// One tool call: `uses` always, `hits` when the call returned data.
    pub fn bump_tool(&self, tool: &str, hit: bool) -> rusqlite::Result<()> {
        let conn = self.guard();
        conn.execute(
            "INSERT INTO queen_tool_stats (mode, tool, regime, uses, hits, usefulness)
             VALUES (?1, ?2, 'all', 1, ?3, 0)
             ON CONFLICT(mode, tool, regime) DO UPDATE SET
                uses = uses + 1,
                hits = hits + ?3,
                usefulness = (hits + ?3) * 1.0 / (uses + 1)",
            params![self.mode, tool, i64::from(hit)],
        )?;
        Ok(())
    }

    /// Fold the WAL back into the main database before exit.
    pub fn checkpoint(&self) -> rusqlite::Result<()> {
        let conn = self.guard();
        let _: (i64, i64, i64) = conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        })?;
        Ok(())
    }

    pub fn decision_rows(&self) -> rusqlite::Result<Vec<(i64, String, String)>> {
        let conn = self.guard();
        let mut stmt = conn
            .prepare("SELECT id, rationale, actions FROM decisions WHERE mode = ?1 ORDER BY id")?;
        let rows = stmt.query_map(params![self.mode], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        })?;
        rows.collect()
    }
}

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

/// RFC3339 to the second. A model reading a bare time with no date cannot
/// tell a fresh price from yesterday's, which is exactly how a stale level
/// gets copied into a new decision.
fn stamp(ts: i64) -> String {
    chrono::DateTime::<chrono::Utc>::from_timestamp(ts, 0).map_or_else(
        || ts.to_string(),
        |at| at.format("%Y-%m-%dT%H:%M:%SZ").to_string(),
    )
}

/// How long ago a journal line was written, in the coarsest unit that still
/// distinguishes it from "now".
fn age_label(now: i64, ts: i64) -> String {
    let secs = u64::try_from(now.saturating_sub(ts)).unwrap_or(0);
    if secs < 60 {
        format!("{secs}s")
    } else if secs < 3_600 {
        format!("{}m", secs / 60)
    } else if secs < 86_400 {
        format!("{}h{}m", secs / 3_600, (secs % 3_600) / 60)
    } else {
        format!("{}d", secs / 86_400)
    }
}

fn row_to_journal(row: &rusqlite::Row<'_>) -> rusqlite::Result<JournalEntry> {
    Ok(JournalEntry {
        id: row.get(0)?,
        ts: row.get(1)?,
        kind: row.get(2)?,
        coin: row.get(3)?,
        text: row.get(4)?,
        tags: row.get(5)?,
        decision_id: row.get(6)?,
    })
}

fn row_to_thesis(row: &rusqlite::Row<'_>) -> rusqlite::Result<Thesis> {
    Ok(Thesis {
        id: row.get(0)?,
        coin: row.get(1)?,
        side: row.get(2)?,
        thesis: row.get(3)?,
        invalidation: row.get(4)?,
        edge_class: row.get(5)?,
        created: row.get(6)?,
        closed: row.get::<_, i64>(7)? != 0,
        confidence: row.get(8)?,
        entry_px: row
            .get::<_, Option<String>>(9)?
            .and_then(|s| s.parse().ok()),
        stop_px: row
            .get::<_, Option<String>>(10)?
            .and_then(|s| s.parse().ok()),
        size_usd: row
            .get::<_, Option<String>>(11)?
            .and_then(|s| s.parse().ok()),
        floor_decision: row
            .get::<_, Option<String>>(12)?
            .and_then(|s| s.parse().ok())
            .unwrap_or_default(),
        floor_reason: row.get(13)?,
        stop_distance_pct: row.get(14)?,
        target_multiple: row.get(15)?,
        cost_ratio_realised: row.get(16)?,
        slippage_bps: row.get(17)?,
    })
}

fn row_to_playbook(row: &rusqlite::Row<'_>) -> rusqlite::Result<Playbook> {
    Ok(Playbook {
        version: row.get(0)?,
        body: row.get(1)?,
        reason: row.get(2)?,
        created: row.get(3)?,
        active: row.get::<_, i64>(4)? != 0,
    })
}

fn row_to_playbook_review(row: &rusqlite::Row<'_>) -> rusqlite::Result<PlaybookReview> {
    Ok(PlaybookReview {
        version: row.get(0)?,
        ts: row.get(1)?,
        model: row.get(2)?,
        verdict: row.get(3)?,
        summary: row.get(4)?,
        diff: row.get(5)?,
        findings: row.get(6)?,
        tape_ts: row.get(7)?,
        status: row.get(8)?,
    })
}

impl Memory {
    /// Entries about one coin, by column or tag.
    pub fn recent_journal_for(&self, coin: &str, n: usize) -> rusqlite::Result<Vec<JournalEntry>> {
        let conn = self.guard();
        let mut stmt = conn.prepare(
            "SELECT id, ts, kind, coin, text, tags, decision_id
             FROM queen_journal
             WHERE mode = ?1 AND (coin = ?2 OR tags LIKE '%' || ?2 || '%')
             ORDER BY id DESC LIMIT ?3",
        )?;
        let rows = stmt.query_map(
            params![self.mode, coin, i64::try_from(n).unwrap_or(i64::MAX)],
            row_to_journal,
        )?;
        rows.collect()
    }

    /// Mean Brier score over the calibration history, and the sample count.
    /// Samples, hits and mean Brier for one mode in a single read.
    ///
    /// `class` narrows the rows to one edge class; `rows` keeps only the
    /// newest N, ordered by timestamp and then rowid so same-second writes
    /// resolve deterministically.
    fn calibration_stats_of(
        &self,
        mode: &str,
        class: Option<&str>,
        rows: Option<usize>,
    ) -> rusqlite::Result<(i64, i64, f64)> {
        let conn = self.guard();
        let limit = rows.map_or(i64::MAX, |r| i64::try_from(r).unwrap_or(i64::MAX));
        conn.query_row(
            "SELECT COUNT(*),
                    COALESCE(SUM(CASE WHEN realised > 0 THEN 1 ELSE 0 END), 0),
                    COALESCE(AVG(brier), 0)
             FROM (SELECT realised, brier FROM queen_calibration
                   WHERE mode = ?1 AND (?2 IS NULL OR edge_class = ?2)
                   ORDER BY ts DESC, rowid DESC LIMIT ?3)",
            params![mode, class, limit],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
    }

    fn pool(&self, class: Option<&str>, rows: Option<usize>) -> rusqlite::Result<CalibrationPool> {
        let (live_samples, live_hits, live_brier) =
            self.calibration_stats_of(&self.mode, class, rows)?;
        let (paper_samples, paper_hits, paper_brier) =
            if self.mode == "paper" || self.paper_weight == 0.0 {
                (0, 0, 0.0)
            } else {
                self.calibration_stats_of("paper", class, rows)?
            };
        let w = if self.mode == "paper" {
            0.0
        } else {
            self.paper_weight
        };
        let n_live = live_samples as f64;
        let n_paper = paper_samples as f64;
        let effective_samples = n_live + w * n_paper;
        let effective_hits = live_hits as f64 + w * paper_hits as f64;
        let effective_brier = if effective_samples == 0.0 {
            0.0
        } else {
            (n_live * live_brier + w * n_paper * paper_brier) / effective_samples
        };
        Ok(CalibrationPool {
            live_samples,
            live_hits,
            live_brier,
            paper_samples,
            paper_hits,
            paper_brier,
            effective_samples,
            effective_hits,
            effective_brier,
        })
    }

    /// The live record with paper as a permanent weighted prior.
    ///
    /// A paper handle, or a weight of zero, returns its own mode alone. A
    /// paper handle never reads the live rows and never blends itself: the
    /// weight only means something in the mode that is missing history.
    ///
    /// This is the cumulative, all-class read the board shows.
    pub fn pooled_calibration(&self) -> rusqlite::Result<CalibrationPool> {
        self.pool(None, None)
    }

    /// The newest `rows` samples of one edge class, with paper's prior
    /// applied exactly as [`Self::pooled_calibration`] does.
    pub fn pooled_calibration_for(
        &self,
        edge_class: &str,
        rows: usize,
    ) -> rusqlite::Result<CalibrationPool> {
        self.pool(Some(edge_class), Some(rows))
    }

    pub fn calibration_summary(&self) -> rusqlite::Result<(i64, f64)> {
        let conn = self.guard();
        conn.query_row(
            "SELECT COUNT(*), COALESCE(AVG(brier), 0) FROM queen_calibration
             WHERE mode = ?1",
            params![self.mode],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
    }

    pub fn calibration_buckets(
        &self,
        mode: &str,
        n: usize,
    ) -> rusqlite::Result<Vec<(f64, f64, f64)>> {
        let conn = self.guard();
        let mut stmt = conn.prepare(
            "SELECT said, realised, brier FROM queen_calibration
             WHERE mode = ?1 ORDER BY ts DESC LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![mode, i64::try_from(n).unwrap_or(i64::MAX)], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        })?;
        rows.collect()
    }

    /// Lessons written by this mode and by paper, newest first.
    ///
    /// A lesson is a rule, not a position, so it may cross the mode boundary;
    /// a thesis, trade, ledger row or journal prose may not.
    pub fn recent_lessons_any_mode(&self, n: usize) -> rusqlite::Result<Vec<JournalEntry>> {
        let conn = self.guard();
        let mut stmt = conn.prepare(
            "SELECT id, ts, kind, coin, text, tags, decision_id
             FROM queen_journal
             WHERE kind = 'lesson' AND mode IN (?1, ?2)
             ORDER BY id DESC LIMIT ?3",
        )?;
        let rows = stmt.query_map(
            params![self.mode, "paper", i64::try_from(n).unwrap_or(i64::MAX)],
            row_to_journal,
        )?;
        rows.collect()
    }

    /// One journal line is a pointer to the record, not the record itself. The
    /// full text stays queryable; the prompt gets the opening claim, so one long
    /// entry cannot push every following entry out of the pack.
    const MAX_JOURNAL_PROMPT_CHARS: usize = 320;

    /// The journal block never grows past this, however large the pack budget
    /// is. The playbook, theses and calibration are what the decision is judged
    /// against; the journal is the record behind them.
    const MAX_JOURNAL_BLOCK_CHARS: usize = 4_000;

    fn prompt_text(text: &str) -> String {
        if text.chars().count() <= Self::MAX_JOURNAL_PROMPT_CHARS {
            return text.to_string();
        }
        let mut truncated: String = text.chars().take(Self::MAX_JOURNAL_PROMPT_CHARS).collect();
        truncated.push('…');
        truncated
    }

    /// Everything the Queen should see at wake, bounded by a token budget.
    ///
    /// The pack is ordered by how much each part can change a decision:
    /// playbook, open theses, calibration, and only then the journal. The
    /// journal is capped at a third of the pack, so a long run of repeated
    /// holds cannot crowd out the calibration it is judged against.
    #[allow(clippy::format_push_string)]
    pub fn context_pack(
        &self,
        coin: Option<&str>,
        budget_tokens: usize,
    ) -> rusqlite::Result<String> {
        let mut out = String::new();
        let now = now();
        out.push_str(&format!("CONTEXT AS OF {}\n\n", stamp(now)));

        let playbook = self.current_playbook()?;
        if !playbook.body.is_empty() {
            // The `---` block is code configuration: it sets `volume_bars` and
            // `volume_ratio`, which the card already reports as a reading
            // (`vol 0.81/20 reclaim 0`). Rendered as prose it reads like an
            // entry requirement, and the Queen has cited "the required 1.5"
            // as a rule that does not exist. The prose is the playbook.
            out.push_str(&format!(
                "PLAYBOOK v{} (subordinate to CORE RULES):\n{}\n\n",
                playbook.version,
                crate::agent::levels::strip_gate_block(&playbook.body)
            ));
        }

        // Paper's lessons are rules, not positions: they are the one kind of
        // paper journal row a live decision may read. The block sits ahead of
        // the theses so a tight budget keeps it; the truncation at the end of
        // the function still applies.
        if self.mode != "paper" {
            let lessons = self.recent_lessons_any_mode(3).unwrap_or_default();
            if !lessons.is_empty() {
                out.push_str("PAPER LESSONS (rules written in paper mode; not positions):\n");
                for lesson in &lessons {
                    out.push_str(&format!("- {}\n", lesson.text));
                }
                out.push('\n');
            }
        }

        let theses = self.open_theses()?;
        if !theses.is_empty() {
            out.push_str("OPEN THESES:\n");
            for t in theses {
                out.push_str(&format!(
                    "- {} {}: {} | invalidation: {}\n",
                    t.coin, t.side, t.thesis, t.invalidation
                ));
            }
            out.push('\n');
        }

        let pool = self.pooled_calibration()?;
        if pool.paper_samples > 0 {
            // The Queen is told both numbers: the pooled record she is judged
            // on, and the live record it came from. A prompt that showed only
            // the blend would hide how little of it is her own.
            out.push_str(&format!(
                "CALIBRATION: {:.1} effective samples (live {} + paper {} at weight {:.2}), \
                 mean brier {:.3} | live-only {:.3}\n\n",
                pool.effective_samples,
                pool.live_samples,
                pool.paper_samples,
                self.paper_weight,
                pool.effective_brier,
                pool.live_brier
            ));
        } else {
            out.push_str(&format!(
                "CALIBRATION: {} samples, mean brier {:.3}\n\n",
                pool.live_samples, pool.live_brier
            ));
        }

        // Which declared edge actually made money. Calibration says how
        // honest the Queen's confidence is; this says which of her stories
        // the market paid for. It sits after the journal because a tight budget
        // should drop the historical summary before the record behind it.
        let trades = self.closed_trades(500).unwrap_or_default();
        let attribution = crate::agent::attribution::render(
            &crate::agent::attribution::summarize(&trades),
            crate::agent::attribution::MAX_RENDERED,
        );
        if !attribution.is_empty() {
            out.push_str(&attribution);
            out.push_str("\n\n");
        }

        let max_chars = budget_tokens.saturating_mul(4);
        if out.chars().count() >= max_chars {
            return Ok(out.chars().take(max_chars).collect());
        }

        let n = (budget_tokens / 40).max(4);
        let entries = match coin {
            Some(coin) => self.recent_journal_for(coin, n)?,
            None => self.recent_journal(n, None)?,
        };

        let remaining = max_chars.saturating_sub(out.chars().count());
        // A third, not a half: the journal is a pointer to what happened, and
        // the playbook, theses and calibration are what it is judged against. A
        // long run of holds must not crowd those out.
        let journal_budget = remaining
            .min(max_chars / 3)
            .min(Self::MAX_JOURNAL_BLOCK_CHARS);
        let header = "RECENT JOURNAL:\n";
        // Reserve room for the "older entries omitted" line, which is at most
        // a few dozen characters for the number of entries fetched here.
        let body_budget = journal_budget.saturating_sub(header.len() + 40);
        let mut journal = String::new();
        let mut kept = 0usize;
        for e in &entries {
            let line = format!(
                "- [{}] {} ({} ago) {}: {}\n",
                e.kind,
                stamp(e.ts),
                age_label(now, e.ts),
                e.coin.as_deref().unwrap_or("macro"),
                Self::prompt_text(&e.text)
            );
            if journal.chars().count() + line.chars().count() > body_budget {
                break;
            }
            journal.push_str(&line);
            kept += 1;
        }

        if kept > 0 {
            out.push_str(header);
            out.push_str(&journal);
            let skipped = entries.len().saturating_sub(kept);
            if skipped > 0 {
                out.push_str(&format!("- ... {skipped} older entries omitted\n"));
            }
            out.push('\n');
        }

        if out.chars().count() > max_chars {
            return Ok(out.chars().take(max_chars).collect());
        }
        Ok(out)
    }
}

impl Memory {
    /// Record one realised closed trade, for edge attribution.
    pub fn record_trade(
        &self,
        coin: &str,
        edge_class: &str,
        pnl: Decimal,
        r_multiple: Option<Decimal>,
    ) -> rusqlite::Result<()> {
        let conn = self.guard();
        conn.execute(
            "INSERT INTO queen_trades (mode, ts, coin, edge_class, pnl, r_multiple)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                self.mode,
                now(),
                coin,
                edge_class,
                pnl.to_string(),
                r_multiple.map(|d| d.to_string())
            ],
        )?;
        tracing::debug!(coin, edge_class, pnl = %pnl, "closed trade recorded");
        Ok(())
    }

    /// Record the realised PnL of a partial exit. The row participates in
    /// edge attribution but not in `closed_count`, which drives evolution.
    /// It carries no R multiple: a trim has no single entry-to-stop risk
    /// denominator, and inventing one would corrupt the exit statistics.
    pub fn record_partial_trade(
        &self,
        coin: &str,
        edge_class: &str,
        pnl: Decimal,
    ) -> rusqlite::Result<()> {
        let conn = self.guard();
        conn.execute(
            "INSERT INTO queen_trades (mode, ts, coin, edge_class, pnl, partial)
             VALUES (?1, ?2, ?3, ?4, ?5, 1)",
            params![self.mode, now(), coin, edge_class, pnl.to_string()],
        )?;
        Ok(())
    }

    /// Record cash the wallet moved that no trade row explains: a close whose
    /// fill the venue could not report, a fee booked outside the exit, a
    /// funding payment, or a move that happened while the process was down.
    ///
    /// The row is deliberately an `adjustment`, not an edge: it makes the
    /// booked total reconcile with the wallet without teaching the Queen that
    /// she traded something she did not.
    pub fn record_adjustment(&self, pnl: Decimal) -> rusqlite::Result<()> {
        let conn = self.guard();
        conn.execute(
            "INSERT INTO queen_trades (mode, ts, coin, edge_class, pnl, partial)
             VALUES (?1, ?2, 'wallet', 'adjustment', ?3, 0)",
            params![self.mode, now(), pnl.to_string()],
        )?;
        tracing::debug!(pnl = %pnl, "wallet adjustment recorded");
        Ok(())
    }

    /// Every booked row for this mode, adjustments and partials included. This
    /// is the accounting total the wallet is checked against, not an edge
    /// statistic.
    pub fn booked_total(&self) -> rusqlite::Result<Decimal> {
        let conn = self.guard();
        let mut stmt = conn.prepare("SELECT pnl FROM queen_trades WHERE mode = ?1")?;
        let rows = stmt.query_map(params![self.mode], |row| row.get::<_, String>(0))?;
        let mut total = Decimal::ZERO;
        for row in rows {
            total += row?.parse().unwrap_or(Decimal::ZERO);
        }
        Ok(total)
    }

    /// The part of the booked total that exists only to explain cash.
    pub fn adjustment_total(&self) -> rusqlite::Result<Decimal> {
        let conn = self.guard();
        let mut stmt = conn.prepare(
            "SELECT pnl FROM queen_trades WHERE mode = ?1 AND edge_class = 'adjustment'",
        )?;
        let rows = stmt.query_map(params![self.mode], |row| row.get::<_, String>(0))?;
        let mut total = Decimal::ZERO;
        for row in rows {
            total += row?.parse().unwrap_or(Decimal::ZERO);
        }
        Ok(total)
    }

    /// Sum of the `adjustment` rows booked at or after `since` (unix
    /// seconds). The parity audit books venue-side cash moves it cannot
    /// attribute as adjustments; the reconciler uses this to recognise one it
    /// can attribute after all.
    pub fn adjustment_since(&self, since: i64) -> rusqlite::Result<Decimal> {
        let conn = self.guard();
        let mut stmt = conn.prepare(
            "SELECT pnl FROM queen_trades WHERE mode = ?1 AND edge_class = 'adjustment' AND ts >= ?2",
        )?;
        let rows = stmt.query_map(params![self.mode, since], |row| row.get::<_, String>(0))?;
        let mut total = Decimal::ZERO;
        for row in rows {
            total += row?.parse().unwrap_or(Decimal::ZERO);
        }
        Ok(total)
    }

    /// Re-base the venue checkpoint's booked component by `delta` without
    /// touching the wallet side. Used when a trade is booked for a close
    /// whose wallet delta the parity audit already absorbed as adjustments,
    /// so the audit does not book the same money a second time. A no-op when
    /// no checkpoint exists yet; the audit baselines itself on its next run.
    pub fn bump_wallet_checkpoint_booked(
        &self,
        venue: &str,
        delta: Decimal,
    ) -> rusqlite::Result<()> {
        let Some(checkpoint) = self.wallet_checkpoint(venue)? else {
            return Ok(());
        };
        self.set_wallet_checkpoint(
            venue,
            WalletCheckpoint {
                wallet: checkpoint.wallet,
                booked: checkpoint.booked + delta,
                ts: now(),
            },
        )
    }

    /// The wallet and booked total at the last parity check for one venue.
    pub fn wallet_checkpoint(&self, venue: &str) -> rusqlite::Result<Option<WalletCheckpoint>> {
        let key = format!("wallet:{}:{venue}", self.mode);
        let Some(raw) = self.meta(&key)? else {
            return Ok(None);
        };
        let value: serde_json::Value = serde_json::from_str(&raw).unwrap_or_default();
        let Some(wallet) = value["wallet"].as_str().and_then(|s| s.parse().ok()) else {
            return Ok(None);
        };
        let Some(booked) = value["booked"].as_str().and_then(|s| s.parse().ok()) else {
            return Ok(None);
        };
        Ok(Some(WalletCheckpoint {
            wallet,
            booked,
            ts: value["ts"].as_i64().unwrap_or(0),
        }))
    }

    pub fn set_wallet_checkpoint(
        &self,
        venue: &str,
        checkpoint: WalletCheckpoint,
    ) -> rusqlite::Result<()> {
        self.set_meta(
            &format!("wallet:{}:{venue}", self.mode),
            &serde_json::json!({
                "wallet": checkpoint.wallet.to_string(),
                "booked": checkpoint.booked.to_string(),
                "ts": checkpoint.ts,
            })
            .to_string(),
        )
    }

    /// The venue the last parity check ran against. A change means the
    /// operator switched wallets, so the next check rebaselines instead of
    /// comparing one venue's balance to the other venue's trades.
    pub fn active_venue(&self) -> rusqlite::Result<Option<String>> {
        self.meta(&format!("wallet:{}:active", self.mode))
    }

    pub fn set_active_venue(&self, venue: &str) -> rusqlite::Result<()> {
        self.set_meta(&format!("wallet:{}:active", self.mode), venue)
    }

    pub fn closed_count(&self) -> rusqlite::Result<i64> {
        let conn = self.guard();
        conn.query_row(
            "SELECT COUNT(*) FROM queen_trades
             WHERE partial = 0 AND mode = ?1 AND edge_class <> 'adjustment'",
            params![self.mode],
            |row| row.get(0),
        )
    }

    /// The book's record per setup class, for the mode this handle trades.
    ///
    /// One query, aggregated in Rust so the money stays exact: `pnl` is stored
    /// as text, and `SUM(CAST(pnl AS REAL))` would round a multi-trade total
    /// through a float. Partial exits are excluded — a trim is not a closed
    /// trade and has no R denominator — and the wallet's adjustment rows are
    /// not a setup class.
    ///
    /// Paper and live are separate handles, so this can never pool the two.
    pub fn class_stats(&self) -> rusqlite::Result<Vec<ClassStat>> {
        let conn = self.guard();
        let mut stmt = conn.prepare(
            "SELECT edge_class, pnl, r_multiple FROM queen_trades
             WHERE mode = ?1 AND coin <> 'wallet' AND edge_class <> 'adjustment'
               AND partial = 0",
        )?;
        let rows = stmt.query_map(params![self.mode], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, Option<String>>(2)?,
            ))
        })?;
        let mut by_class: std::collections::BTreeMap<String, (u32, u32, Decimal, f64, u32)> =
            std::collections::BTreeMap::new();
        for row in rows {
            let (edge_class, pnl, r_multiple) = row?;
            let entry = by_class.entry(edge_class).or_default();
            entry.0 += 1;
            let pnl: Decimal = pnl.parse().unwrap_or(Decimal::ZERO);
            if pnl > Decimal::ZERO {
                entry.1 += 1;
            }
            entry.2 += pnl;
            if let Some(r) = r_multiple
                .and_then(|r| r.parse::<Decimal>().ok())
                .and_then(|r| r.to_f64())
                .filter(|r| r.is_finite())
            {
                entry.3 += r;
                entry.4 += 1;
            }
        }
        Ok(by_class
            .into_iter()
            .map(|(edge_class, (n, wins, net, r_sum, r_n))| ClassStat {
                edge_class,
                n,
                wins,
                avg_r: (r_n > 0).then(|| r_sum / f64::from(r_n)),
                net,
            })
            .collect())
    }

    /// The newest booked exit for `coin` in this mode, in epoch seconds.
    ///
    /// A healed close must not re-book fills that a visible exit already
    /// booked — a trim the cycle saw at the time is still a fill in the
    /// venue's history. The heal window therefore starts after this row.
    /// Adjustments are excluded: they name the wallet, not the coin.
    pub fn last_trade_ts(&self, coin: &str) -> rusqlite::Result<Option<i64>> {
        let conn = self.guard();
        conn.query_row(
            "SELECT MAX(ts) FROM queen_trades
             WHERE mode = ?1 AND coin = ?2 AND edge_class <> 'adjustment'",
            params![self.mode, coin],
            |row| row.get::<_, Option<i64>>(0),
        )
    }

    pub fn closed_trades(&self, limit: usize) -> rusqlite::Result<Vec<ClosedTrade>> {
        let conn = self.guard();
        let mut stmt = conn.prepare(
            "SELECT coin, edge_class, pnl, ts, partial, r_multiple
             FROM queen_trades WHERE mode = ?1 AND edge_class <> 'adjustment'
             ORDER BY id DESC LIMIT ?2",
        )?;
        let rows = stmt.query_map(
            params![self.mode, i64::try_from(limit).unwrap_or(i64::MAX)],
            |row| {
                let coin: String = row.get(0)?;
                let edge: String = row.get(1)?;
                let pnl: String = row.get(2)?;
                Ok(ClosedTrade {
                    coin,
                    edge_class: EdgeClass::parse(&edge).unwrap_or(EdgeClass::Other),
                    pnl: pnl.parse().unwrap_or(Decimal::ZERO),
                    ts: row.get(3)?,
                    partial: row.get::<_, i64>(4)? != 0,
                    r_multiple: row
                        .get::<_, Option<String>>(5)?
                        .and_then(|s| s.parse().ok()),
                })
            },
        )?;
        rows.collect()
    }

    /// Count what the gate did in the last `window_secs`: how many opens the
    /// Queen proposed and which refusal was binding. This is the only way to
    /// tell "no edge" from "the code is refusing everything".
    pub fn gate_summary(&self, window_secs: i64) -> rusqlite::Result<GateSummary> {
        let conn = self.guard();
        let since = now() - window_secs;
        let mut summary = GateSummary {
            window_secs,
            ..GateSummary::default()
        };

        let mut stmt =
            conn.prepare("SELECT actions FROM decisions WHERE mode = ?1 AND ts >= ?2")?;
        let mut rows = stmt.query(params![self.mode, since])?;
        while let Some(row) = rows.next()? {
            let actions: String = row.get(0)?;
            if let Ok(intents) = serde_json::from_str::<Vec<QueenIntent>>(&actions) {
                summary.proposed += i64::try_from(
                    intents
                        .iter()
                        .filter(|i| matches!(i.action, Action::Open))
                        .count(),
                )
                .unwrap_or(i64::MAX);
            }
        }

        let mut stmt = conn.prepare(
            "SELECT text FROM queen_journal WHERE mode = ?1 AND kind = 'code_veto' AND ts >= ?2",
        )?;
        let mut rows = stmt.query(params![self.mode, since])?;
        while let Some(row) = rows.next()? {
            let text: String = row.get(0)?;
            if text.contains("range extreme") {
                summary.range_veto += 1;
            } else if text.contains("fewer than two") || text.contains("channels") {
                summary.quorum_veto += 1;
            } else if text.contains("profit below min R") {
                summary.exit_veto += 1;
            } else if text.contains("range reading missing") {
                summary.missing_range += 1;
            } else {
                summary.other_veto += 1;
            }
        }
        Ok(summary)
    }
}

/// One cycle's cost and duration: the Queen's own turn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CycleRow {
    pub ts: i64,
    pub tokens: u64,
    pub cost: Decimal,
    pub duration_ms: u64,
    pub actions: usize,
    pub outcome: String,
    /// Recommendation cards the turn was shown.
    pub cards: usize,
    /// Distinct coins the turn asked a tool about.
    pub coins_inspected: usize,
}

impl Memory {
    /// Record what one decision cycle cost. A failed write is the caller's to
    /// log; the cycle itself must never fail because telemetry did.
    pub fn record_cycle(
        &self,
        tokens: u64,
        cost: Decimal,
        duration_ms: u64,
        actions: usize,
        outcome: &str,
        coverage: &crate::agent::types::Coverage,
    ) -> rusqlite::Result<i64> {
        let conn = self.guard();
        conn.execute(
            "INSERT INTO queen_cycles
                (mode, ts, tokens, cost, duration_ms, actions, outcome, cards, coins_inspected)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                self.mode,
                now(),
                i64::try_from(tokens).unwrap_or(i64::MAX),
                cost.to_string(),
                i64::try_from(duration_ms).unwrap_or(i64::MAX),
                i64::try_from(actions).unwrap_or(i64::MAX),
                outcome,
                i64::try_from(coverage.cards).unwrap_or(i64::MAX),
                i64::try_from(coverage.inspected()).unwrap_or(i64::MAX),
            ],
        )?;
        let id = conn.last_insert_rowid();
        tracing::debug!(
            id,
            tokens,
            cost = %cost,
            duration_ms,
            actions,
            outcome,
            cards = coverage.cards,
            coins_inspected = coverage.inspected(),
            "cycle recorded"
        );
        Ok(id)
    }

    pub fn recent_cycles(&self, n: usize) -> rusqlite::Result<Vec<CycleRow>> {
        let conn = self.guard();
        let mut stmt = conn.prepare(
            "SELECT ts, tokens, cost, duration_ms, actions, outcome, cards, coins_inspected
             FROM queen_cycles WHERE mode = ?1 ORDER BY id DESC LIMIT ?2",
        )?;
        let rows = stmt.query_map(
            params![self.mode, i64::try_from(n).unwrap_or(i64::MAX)],
            |row| {
                let tokens: i64 = row.get(1)?;
                let cost: String = row.get(2)?;
                let duration_ms: i64 = row.get(3)?;
                let actions: i64 = row.get(4)?;
                let cards: i64 = row.get(6)?;
                let coins: i64 = row.get(7)?;
                Ok(CycleRow {
                    ts: row.get(0)?,
                    tokens: u64::try_from(tokens).unwrap_or(0),
                    cost: cost.parse().unwrap_or(Decimal::ZERO),
                    duration_ms: u64::try_from(duration_ms).unwrap_or(0),
                    actions: usize::try_from(actions).unwrap_or(0),
                    outcome: row.get(5)?,
                    cards: usize::try_from(cards).unwrap_or(0),
                    coins_inspected: usize::try_from(coins).unwrap_or(0),
                })
            },
        )?;
        rows.collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paper_and_live(dir: &std::path::Path) -> (Memory, Memory) {
        let path = dir.join("memory.sqlite");
        (
            Memory::open_with_mode(&path, "live")
                .unwrap()
                .with_paper_weight(0.3),
            Memory::open_with_mode(&path, "paper").unwrap(),
        )
    }

    #[test]
    fn a_live_pack_reads_paper_lessons_but_not_paper_theses() {
        let dir = tempfile::tempdir().unwrap();
        let (live, paper) = paper_and_live(dir.path());
        paper
            .append_journal("lesson", None, "never short into support", "auto", None)
            .unwrap();
        paper
            .upsert_thesis(&Thesis {
                id: 0,
                coin: "ETHUSDT".into(),
                side: "short".into(),
                thesis: "paper thesis".into(),
                invalidation: "i".into(),
                edge_class: "trend".into(),
                created: 0,
                closed: false,
                confidence: 0.6,
                entry_px: None,
                stop_px: None,
                size_usd: None,
                floor_decision: FloorDecision::Admit,
                floor_reason: String::new(),
                stop_distance_pct: None,
                target_multiple: None,
                cost_ratio_realised: None,
                slippage_bps: None,
            })
            .unwrap();

        let pack = live.context_pack(None, 8_000).unwrap();
        assert!(pack.contains("PAPER LESSONS"), "{pack}");
        assert!(pack.contains("never short into support"), "{pack}");
        assert!(
            !pack.contains("paper thesis"),
            "no paper thesis may cross: {pack}"
        );
    }

    #[test]
    fn a_paper_pack_does_not_get_a_paper_lessons_block() {
        let dir = tempfile::tempdir().unwrap();
        let (_live, paper) = paper_and_live(dir.path());
        paper
            .append_journal("lesson", None, "never short into support", "auto", None)
            .unwrap();

        let pack = paper.context_pack(None, 8_000).unwrap();
        assert!(
            pack.contains("never short into support"),
            "its own lesson is in the journal: {pack}"
        );
        assert!(
            !pack.contains("PAPER LESSONS"),
            "a paper handle has no paper block: {pack}"
        );
    }

    #[test]
    fn the_pack_shows_the_paper_prior_beside_the_live_record() {
        let dir = tempfile::tempdir().unwrap();
        let (live, paper) = paper_and_live(dir.path());
        for _ in 0..3 {
            live.append_calibration(0.6, 0.0, 0.36).unwrap();
        }
        for _ in 0..27 {
            paper.append_calibration(0.5, 1.0, 0.25).unwrap();
        }
        let pack = live.context_pack(None, 4_000).unwrap();
        assert!(pack.contains("paper"), "{pack}");
        assert!(
            pack.contains("11.1"),
            "the effective sample count must be shown: {pack}"
        );
        assert!(
            pack.contains("0.280"),
            "the pooled brier must be shown: {pack}"
        );
    }

    #[test]
    fn a_paper_handle_prints_the_old_calibration_line() {
        let dir = tempfile::tempdir().unwrap();
        let (live, paper) = paper_and_live(dir.path());
        for _ in 0..3 {
            live.append_calibration(0.6, 0.0, 0.36).unwrap();
        }
        for _ in 0..27 {
            paper.append_calibration(0.5, 1.0, 0.25).unwrap();
        }
        let pack = paper.context_pack(None, 4_000).unwrap();
        assert!(
            pack.contains("CALIBRATION: 27 samples, mean brier 0.250"),
            "{pack}"
        );
        assert!(
            !pack.contains("paper"),
            "no blend on a paper handle: {pack}"
        );
    }

    #[test]
    fn a_live_handle_blends_paper_at_the_configured_weight() {
        let dir = tempfile::tempdir().unwrap();
        let (live, paper) = paper_and_live(dir.path());
        for _ in 0..3 {
            live.append_calibration(0.6, 0.0, 0.36).unwrap();
        }
        for _ in 0..27 {
            paper.append_calibration(0.5, 1.0, 0.25).unwrap();
        }
        let pool = live.pooled_calibration().unwrap();
        assert_eq!(pool.live_samples, 3);
        assert_eq!(pool.paper_samples, 27);
        assert!(
            (pool.effective_samples - 11.1).abs() < 1e-9,
            "{}",
            pool.effective_samples
        );
        assert!(
            (pool.effective_brier - 0.279_729_729_7).abs() < 1e-6,
            "{}",
            pool.effective_brier
        );
        assert!(
            (pool.effective_hits - 8.1).abs() < 1e-9,
            "{}",
            pool.effective_hits
        );
    }

    #[test]
    fn weight_zero_is_the_old_number() {
        let dir = tempfile::tempdir().unwrap();
        let (live, paper) = paper_and_live(dir.path());
        for _ in 0..3 {
            live.append_calibration(0.6, 0.0, 0.36).unwrap();
        }
        for _ in 0..27 {
            paper.append_calibration(0.5, 1.0, 0.25).unwrap();
        }
        // The same handle without the weight call is today's behaviour.
        let plain = Memory::open_with_mode(&dir.path().join("memory.sqlite"), "live").unwrap();
        let pool = plain.pooled_calibration().unwrap();
        assert_eq!(pool.live_samples, 3);
        assert_eq!(pool.paper_samples, 0);
        assert!((pool.effective_samples - 3.0).abs() < 1e-9);
        assert!((pool.effective_brier - 0.36).abs() < 1e-9);
        assert!(pool.effective_hits.abs() < 1e-9);
    }

    #[test]
    fn a_paper_handle_does_not_blend_itself() {
        let dir = tempfile::tempdir().unwrap();
        let (live, paper) = paper_and_live(dir.path());
        for _ in 0..3 {
            live.append_calibration(0.6, 0.0, 0.36).unwrap();
        }
        for _ in 0..27 {
            paper.append_calibration(0.5, 1.0, 0.25).unwrap();
        }
        let pool = paper.pooled_calibration().unwrap();
        assert_eq!(pool.live_samples, 27, "the paper handle's own rows");
        assert_eq!(pool.paper_samples, 0, "it must not blend itself twice");
        assert!((pool.effective_samples - 27.0).abs() < 1e-9);
        assert!((pool.effective_brier - 0.25).abs() < 1e-9);
    }

    #[test]
    fn a_weight_above_one_is_clamped() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("memory.sqlite");
        let live = Memory::open_with_mode(&path, "live")
            .unwrap()
            .with_paper_weight(5.0);
        let paper = Memory::open_with_mode(&path, "paper").unwrap();
        for _ in 0..3 {
            live.append_calibration(0.6, 0.0, 0.36).unwrap();
        }
        for _ in 0..27 {
            paper.append_calibration(0.5, 1.0, 0.25).unwrap();
        }
        let pool = live.pooled_calibration().unwrap();
        assert!(
            (pool.effective_samples - 30.0).abs() < 1e-9,
            "a weight above one is one, not five: {}",
            pool.effective_samples
        );
    }

    #[test]
    fn a_calibration_sample_carries_its_edge_class() {
        let memory = Memory::in_memory().unwrap();
        memory
            .append_calibration_for("trend", 0.6, 1.0, 0.16)
            .unwrap();
        memory
            .append_calibration_for("mean-reversion", 0.5, 0.0, 0.25)
            .unwrap();
        assert_eq!(
            memory
                .pooled_calibration_for("trend", 30)
                .unwrap()
                .live_samples,
            1
        );
        assert_eq!(
            memory
                .pooled_calibration_for("mean-reversion", 30)
                .unwrap()
                .live_samples,
            1
        );
        assert_eq!(
            memory
                .pooled_calibration_for("other", 30)
                .unwrap()
                .live_samples,
            0
        );
    }

    #[test]
    fn a_class_read_ignores_other_classes() {
        let memory = Memory::in_memory().unwrap();
        for _ in 0..5 {
            memory
                .append_calibration_for("trend", 0.6, 0.0, 0.36)
                .unwrap();
        }
        for _ in 0..7 {
            memory
                .append_calibration_for("mean-reversion", 0.5, 1.0, 0.25)
                .unwrap();
        }
        let trend = memory.pooled_calibration_for("trend", 30).unwrap();
        assert_eq!(trend.live_samples, 5);
        assert!((trend.effective_brier - 0.36).abs() < 1e-9);
        let mr = memory.pooled_calibration_for("mean-reversion", 30).unwrap();
        assert_eq!(mr.live_samples, 7);
    }

    #[test]
    fn the_window_keeps_only_the_newest_rows() {
        let memory = Memory::in_memory().unwrap();
        for _ in 0..10 {
            memory
                .append_calibration_for("trend", 0.6, 0.0, 0.9)
                .unwrap();
        }
        for _ in 0..5 {
            memory
                .append_calibration_for("trend", 0.6, 1.0, 0.1)
                .unwrap();
        }
        let window = memory.pooled_calibration_for("trend", 5).unwrap();
        assert_eq!(window.live_samples, 5, "the newest five only");
        assert_eq!(window.live_hits, 5);
        assert!((window.effective_brier - 0.1).abs() < 1e-9);
    }

    #[test]
    fn the_window_is_deterministic_when_timestamps_tie() {
        let memory = Memory::in_memory().unwrap();
        // All rows land in the same second; rowid breaks the tie.
        for _ in 0..8 {
            memory
                .append_calibration_for("trend", 0.6, 0.0, 0.36)
                .unwrap();
        }
        for _ in 0..4 {
            memory
                .append_calibration_for("trend", 0.6, 1.0, 0.16)
                .unwrap();
        }
        let first = memory.pooled_calibration_for("trend", 6).unwrap();
        let second = memory.pooled_calibration_for("trend", 6).unwrap();
        assert_eq!(first, second);
        assert_eq!(
            first.live_hits, 4,
            "the newest four wins are inside the window"
        );
    }

    #[test]
    fn a_journal_line_carries_a_timestamp_and_an_age() {
        let memory = Memory::in_memory().unwrap();
        memory
            .guard()
            .execute(
                "INSERT INTO queen_journal (ts, kind, coin, text, tags, decision_id)
                 VALUES (?1, 'thought', 'HYPEUSDT', 'price 87.487', '', NULL)",
                rusqlite::params![now() - 3600],
            )
            .unwrap();

        let pack = memory.context_pack(None, 4000).unwrap();

        assert!(pack.contains("CONTEXT AS OF"), "pack: {pack}");
        assert!(pack.contains("(1h0m ago)"), "pack: {pack}");
        assert!(pack.contains("price 87.487"), "pack: {pack}");
    }

    #[test]
    fn the_pack_shows_the_playbook_prose_without_the_parameter_block() {
        let memory = Memory::in_memory().unwrap();
        memory
            .save_playbook_version(&Playbook {
                version: 7,
                body: "---\nselection.volume_bars: 20\nselection.volume_ratio: 1.5\n---\n\n\
                       ## edge_thesis\nt\n\n## risk_model\nr\n\n\
                       ## selection\nThe card leads; the Queen chooses.\n\n\
                       ## invalidation\ni\n\n## tool_preferences\np\n"
                    .into(),
                reason: "test".into(),
                created: 0,
                active: true,
            })
            .unwrap();

        let pack = memory.context_pack(None, 4_000).unwrap();

        assert!(pack.contains("PLAYBOOK v7"), "pack: {pack}");
        assert!(
            pack.contains("The card leads; the Queen chooses."),
            "the prose must survive: {pack}"
        );
        assert!(
            !pack.contains("selection.volume_ratio"),
            "the code's parameter block must not read as a rule: {pack}"
        );
    }

    fn thesis(coin: &str, side: &str, text: &str) -> Thesis {
        Thesis {
            id: 0,
            coin: coin.to_string(),
            side: side.to_string(),
            thesis: text.to_string(),
            invalidation: "invalidation".to_string(),
            edge_class: "trend".to_string(),
            created: 0,
            closed: false,
            confidence: 0.6,
            entry_px: None,
            stop_px: None,
            size_usd: None,
            floor_decision: FloorDecision::Admit,
            floor_reason: String::new(),
            stop_distance_pct: None,
            target_multiple: None,
            cost_ratio_realised: None,
            slippage_bps: None,
        }
    }

    #[test]
    fn paper_and_live_memory_are_isolated() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("memory.sqlite");
        let paper = Memory::open_with_mode(&path, "paper").unwrap();
        let live = Memory::open_with_mode(&path, "live").unwrap();

        paper
            .append_journal("thesis", Some("BTCUSDT"), "paper thesis", "flat", None)
            .unwrap();
        paper
            .upsert_thesis(&thesis("BTCUSDT", "long", "paper"))
            .unwrap();
        paper
            .record_trade("BTCUSDT", "trend", Decimal::from(3), None)
            .unwrap();
        paper.append_calibration(0.6, 1.0, 0.16).unwrap();
        paper
            .record_decision(&crate::agent::types::QueenDecision::hold("paper"))
            .unwrap();
        paper.bump_tool("klines", true).unwrap();
        paper
            .record_cycle(
                10,
                Decimal::ZERO,
                5,
                1,
                "ok",
                &crate::agent::types::Coverage::default(),
            )
            .unwrap();
        paper.set_meta_mode("shadow-test", "paper").unwrap();

        assert_eq!(live.open_theses().unwrap().len(), 0);
        assert_eq!(live.recent_journal(10, None).unwrap().len(), 0);
        assert_eq!(live.closed_count().unwrap(), 0);
        assert_eq!(live.calibration_summary().unwrap().0, 0);
        assert_eq!(live.decision_count().unwrap(), 0);
        assert_eq!(live.tool_call_total().unwrap(), 0);
        assert_eq!(live.recent_cycles(10).unwrap().len(), 0);
        assert_eq!(live.tool_stats(10).unwrap().len(), 0);
        assert_eq!(live.meta_mode("shadow-test").unwrap(), None);

        live.upsert_thesis(&thesis("BTCUSDT", "short", "live"))
            .unwrap();
        live.set_meta_mode("shadow-test", "live").unwrap();

        let paper_theses = paper.open_theses().unwrap();
        let live_theses = live.open_theses().unwrap();
        assert_eq!(paper_theses.len(), 1);
        assert_eq!(live_theses.len(), 1);
        assert_eq!(paper_theses[0].thesis, "paper");
        assert_eq!(live_theses[0].thesis, "live");
        assert_eq!(
            paper.meta_mode("shadow-test").unwrap().as_deref(),
            Some("paper")
        );
        assert_eq!(
            live.meta_mode("shadow-test").unwrap().as_deref(),
            Some("live")
        );
    }
}
