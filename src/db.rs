use std::path::Path;

use rusqlite::Connection;

/// Open the SQLite database with WAL and foreign keys on.
pub fn open_db(path: &Path) -> rusqlite::Result<Connection> {
    let conn = Connection::open(path)?;
    conn.pragma_update(None, "journal_mode", "WAL")?;
    conn.pragma_update(None, "foreign_keys", "ON")?;
    Ok(conn)
}

/// Schema shared by the base engine and the Queen's memory layer.
pub fn create_schema(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS meta (
            key   TEXT PRIMARY KEY,
            value TEXT NOT NULL
        );

        CREATE TABLE IF NOT EXISTS queen_journal (
            id          INTEGER PRIMARY KEY AUTOINCREMENT,
            ts          INTEGER NOT NULL,
            kind        TEXT NOT NULL,
            coin        TEXT,
            text        TEXT NOT NULL,
            tags        TEXT NOT NULL DEFAULT '',
            decision_id INTEGER
        );

        CREATE TABLE IF NOT EXISTS queen_thesis (
            id          INTEGER PRIMARY KEY AUTOINCREMENT,
            coin        TEXT NOT NULL UNIQUE,
            side        TEXT NOT NULL,
            thesis      TEXT NOT NULL,
            invalidation TEXT NOT NULL,
            edge_class  TEXT NOT NULL,
            created     INTEGER NOT NULL,
            closed      INTEGER NOT NULL DEFAULT 0,
            confidence  REAL NOT NULL DEFAULT 0
        );

        CREATE TABLE IF NOT EXISTS queen_playbook (
            version INTEGER PRIMARY KEY,
            body    TEXT NOT NULL,
            reason  TEXT NOT NULL,
            created INTEGER NOT NULL,
            active  INTEGER NOT NULL DEFAULT 0
        );

        CREATE TABLE IF NOT EXISTS queen_playbook_audit (
            id          INTEGER PRIMARY KEY AUTOINCREMENT,
            version     INTEGER NOT NULL,
            body_sha256 TEXT NOT NULL DEFAULT '',
            reason      TEXT NOT NULL DEFAULT '',
            actor       TEXT NOT NULL DEFAULT '',
            created     INTEGER NOT NULL,
            active      INTEGER NOT NULL DEFAULT 0
        );

        CREATE TABLE IF NOT EXISTS queen_workers (
            id       INTEGER PRIMARY KEY AUTOINCREMENT,
            name     TEXT NOT NULL,
            question TEXT NOT NULL,
            tokens   INTEGER NOT NULL DEFAULT 0,
            cost     TEXT NOT NULL DEFAULT '0',
            outcome  TEXT NOT NULL DEFAULT '',
            memo_id  INTEGER,
            created  INTEGER NOT NULL
        );

        CREATE TABLE IF NOT EXISTS queen_worker_memos (
            id         INTEGER PRIMARY KEY AUTOINCREMENT,
            worker_id  INTEGER,
            text       TEXT NOT NULL,
            findings   TEXT NOT NULL DEFAULT '',
            confidence REAL NOT NULL DEFAULT 0,
            created    INTEGER NOT NULL
        );

        CREATE TABLE IF NOT EXISTS queen_tool_stats (
            tool       TEXT NOT NULL,
            regime     TEXT NOT NULL,
            uses       INTEGER NOT NULL DEFAULT 0,
            hits       INTEGER NOT NULL DEFAULT 0,
            usefulness REAL NOT NULL DEFAULT 0,
            PRIMARY KEY (tool, regime)
        );

        CREATE TABLE IF NOT EXISTS queen_calibration (
            ts       INTEGER NOT NULL,
            said     REAL NOT NULL,
            realised REAL NOT NULL,
            brier    REAL NOT NULL
        );

        CREATE TABLE IF NOT EXISTS queen_trades (
            id         INTEGER PRIMARY KEY AUTOINCREMENT,
            ts         INTEGER NOT NULL,
            coin       TEXT NOT NULL,
            edge_class TEXT NOT NULL,
            pnl        TEXT NOT NULL,
            partial    INTEGER NOT NULL DEFAULT 0
        );

        CREATE TABLE IF NOT EXISTS decisions (
            id        INTEGER PRIMARY KEY AUTOINCREMENT,
            ts        INTEGER NOT NULL,
            rationale TEXT NOT NULL,
            actions   TEXT NOT NULL
        );

        CREATE TABLE IF NOT EXISTS queen_cycles (
            id          INTEGER PRIMARY KEY AUTOINCREMENT,
            ts          INTEGER NOT NULL,
            tokens      INTEGER NOT NULL DEFAULT 0,
            cost        TEXT NOT NULL DEFAULT '0',
            duration_ms INTEGER NOT NULL DEFAULT 0,
            actions     INTEGER NOT NULL DEFAULT 0,
            outcome     TEXT NOT NULL DEFAULT ''
        );",
    )?;

    // `CREATE TABLE IF NOT EXISTS` leaves an existing table on its old shape,
    // so a column added to the schema above needs an explicit migration. The
    // stated confidence rides on the thesis so a stop-guard exit can be
    // scored against what the Queen actually said.
    add_column_if_missing(
        conn,
        "queen_thesis",
        "confidence",
        "REAL NOT NULL DEFAULT 0",
    )?;

    // A trim realises PnL but is not a full close. `closed_count` drives the
    // evolution cadence and must keep counting full closes only, while edge
    // attribution needs the trim's realised PnL. The old table has no way to
    // tell them apart, so an existing database grows the column here.
    add_column_if_missing(
        conn,
        "queen_trades",
        "partial",
        "INTEGER NOT NULL DEFAULT 0",
    )?;

    // A playbook version is immutable: the hash lets an activation audit say
    // exactly which body was live without trusting the mutable row.
    add_column_if_missing(
        conn,
        "queen_playbook",
        "body_sha256",
        "TEXT NOT NULL DEFAULT ''",
    )?;

    // The evidence gate used to journal its refusals as `hold`, the same kind
    // as the Queen's own decisions, so the dashboard's veto card could not
    // tell them apart. Reclassify the ones that are unambiguously code
    // refusals — the text is the only reliable marker, and a Queen-level
    // hold never carries the "evidence veto:" prefix.
    conn.execute_batch(
        "UPDATE queen_journal
         SET kind = 'code_veto'
         WHERE kind = 'hold' AND text LIKE 'evidence veto:%';",
    )?;

    // A thesis written before the confidence column existed carries none, so
    // a stop-guard exit on it could not be scored. The confidence the Queen
    // stated is in the decision that opened it, so recover it from there.
    // The newest decision for a coin wins: it is the one that opened the
    // current position.
    conn.execute_batch(
        r"UPDATE queen_thesis
         SET confidence = COALESCE((
             SELECT json_extract(d.actions, '$[0].confidence')
             FROM decisions d
             WHERE json_extract(d.actions, '$[0].coin') = queen_thesis.coin
               AND json_extract(d.actions, '$[0].action') IN ('open', 'add')
             ORDER BY d.id DESC
             LIMIT 1
         ), 0)
         WHERE confidence = 0.0;",
    )?;

    Ok(())
}

/// Add a column to an existing table when it is not there yet. Idempotent:
/// an already-migrated database is left alone.
fn add_column_if_missing(
    conn: &Connection,
    table: &str,
    column: &str,
    definition: &str,
) -> rusqlite::Result<()> {
    let mut stmt = conn.prepare(&format!("PRAGMA table_info({table})"))?;
    let columns = stmt
        .query_map([], |row| row.get::<_, String>(1))?
        .collect::<rusqlite::Result<Vec<String>>>()?;
    if columns.iter().any(|name| name == column) {
        return Ok(());
    }
    conn.execute_batch(&format!(
        "ALTER TABLE {table} ADD COLUMN {column} {definition};"
    ))?;
    Ok(())
}
