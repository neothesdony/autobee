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
            closed      INTEGER NOT NULL DEFAULT 0
        );

        CREATE TABLE IF NOT EXISTS queen_playbook (
            version INTEGER PRIMARY KEY,
            body    TEXT NOT NULL,
            reason  TEXT NOT NULL,
            created INTEGER NOT NULL,
            active  INTEGER NOT NULL DEFAULT 0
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
            pnl        TEXT NOT NULL
        );

        CREATE TABLE IF NOT EXISTS decisions (
            id        INTEGER PRIMARY KEY AUTOINCREMENT,
            ts        INTEGER NOT NULL,
            rationale TEXT NOT NULL,
            actions   TEXT NOT NULL
        );",
    )
}
