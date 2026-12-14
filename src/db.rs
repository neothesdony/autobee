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
            mode        TEXT NOT NULL DEFAULT 'paper',
            ts          INTEGER NOT NULL,
            kind        TEXT NOT NULL,
            coin        TEXT,
            text        TEXT NOT NULL,
            tags        TEXT NOT NULL DEFAULT '',
            decision_id INTEGER
        );

        CREATE TABLE IF NOT EXISTS queen_thesis (
            id          INTEGER PRIMARY KEY AUTOINCREMENT,
            mode        TEXT NOT NULL DEFAULT 'paper',
            coin        TEXT NOT NULL,
            side        TEXT NOT NULL,
            thesis      TEXT NOT NULL,
            invalidation TEXT NOT NULL,
            edge_class  TEXT NOT NULL,
            created     INTEGER NOT NULL,
            closed      INTEGER NOT NULL DEFAULT 0,
            confidence  REAL NOT NULL DEFAULT 0,
            UNIQUE (coin, mode)
        );

        CREATE TABLE IF NOT EXISTS queen_playbook (
            version INTEGER PRIMARY KEY,
            body    TEXT NOT NULL,
            reason  TEXT NOT NULL,
            created INTEGER NOT NULL,
            active  INTEGER NOT NULL DEFAULT 0
        );

        CREATE TABLE IF NOT EXISTS queen_playbook_review (
            version  INTEGER PRIMARY KEY,
            ts       INTEGER NOT NULL,
            model    TEXT    NOT NULL,
            verdict  TEXT    NOT NULL,
            summary  TEXT    NOT NULL,
            diff     TEXT    NOT NULL,
            findings TEXT    NOT NULL,
            tape_ts  INTEGER NOT NULL,
            status   TEXT    NOT NULL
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
            mode     TEXT NOT NULL DEFAULT 'paper',
            name     TEXT NOT NULL,
            question TEXT NOT NULL,
            tokens   INTEGER NOT NULL DEFAULT 0,
            cost     TEXT NOT NULL DEFAULT '0',
            outcome  TEXT NOT NULL DEFAULT '',
            memo_id  INTEGER,
            created  INTEGER NOT NULL,
            coin     TEXT NOT NULL DEFAULT ''
        );

        CREATE TABLE IF NOT EXISTS queen_worker_memos (
            id         INTEGER PRIMARY KEY AUTOINCREMENT,
            mode       TEXT NOT NULL DEFAULT 'paper',
            worker_id  INTEGER,
            text       TEXT NOT NULL,
            findings   TEXT NOT NULL DEFAULT '',
            confidence REAL NOT NULL DEFAULT 0,
            created    INTEGER NOT NULL
        );

        CREATE TABLE IF NOT EXISTS queen_tool_stats (
            mode       TEXT NOT NULL DEFAULT 'paper',
            tool       TEXT NOT NULL,
            regime     TEXT NOT NULL,
            uses       INTEGER NOT NULL DEFAULT 0,
            hits       INTEGER NOT NULL DEFAULT 0,
            usefulness REAL NOT NULL DEFAULT 0,
            PRIMARY KEY (mode, tool, regime)
        );

        CREATE TABLE IF NOT EXISTS queen_calibration (
            mode       TEXT NOT NULL DEFAULT 'paper',
            ts         INTEGER NOT NULL,
            said       REAL NOT NULL,
            realised   REAL NOT NULL,
            brier      REAL NOT NULL,
            edge_class TEXT NOT NULL DEFAULT 'other'
        );

        CREATE TABLE IF NOT EXISTS queen_trades (
            id         INTEGER PRIMARY KEY AUTOINCREMENT,
            mode       TEXT NOT NULL DEFAULT 'paper',
            ts         INTEGER NOT NULL,
            coin       TEXT NOT NULL,
            edge_class TEXT NOT NULL,
            pnl        TEXT NOT NULL,
            partial    INTEGER NOT NULL DEFAULT 0
        );

        CREATE TABLE IF NOT EXISTS decisions (
            id        INTEGER PRIMARY KEY AUTOINCREMENT,
            mode      TEXT NOT NULL DEFAULT 'paper',
            ts        INTEGER NOT NULL,
            rationale TEXT NOT NULL,
            actions   TEXT NOT NULL
        );

        CREATE TABLE IF NOT EXISTS queen_cycles (
            id          INTEGER PRIMARY KEY AUTOINCREMENT,
            mode        TEXT NOT NULL DEFAULT 'paper',
            ts          INTEGER NOT NULL,
            tokens      INTEGER NOT NULL DEFAULT 0,
            cost        TEXT NOT NULL DEFAULT '0',
            duration_ms INTEGER NOT NULL DEFAULT 0,
            actions     INTEGER NOT NULL DEFAULT 0,
            outcome     TEXT NOT NULL DEFAULT '',
            cards       INTEGER NOT NULL DEFAULT 0,
            coins_inspected INTEGER NOT NULL DEFAULT 0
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

    // Memory written by a paper run must never appear in a live dashboard or
    // shape a live decision. Every table below is scoped by the mode that
    // wrote it. Existing rows are tagged `paper`: the engine ran paper before
    // this column existed. The thesis table also needs a composite key so the
    // same coin can carry one paper thesis and one live thesis.
    migrate_queen_thesis(conn)?;
    // The thesis row now carries the numbers the exit is scored against. The
    // rebuild above copies a fixed column list, so these must be added after
    // it or a pre-mode database would silently drop them.
    add_column_if_missing(conn, "queen_thesis", "entry_px", "TEXT")?;
    add_column_if_missing(conn, "queen_thesis", "stop_px", "TEXT")?;
    add_column_if_missing(conn, "queen_thesis", "size_usd", "TEXT")?;
    add_column_if_missing(conn, "queen_trades", "r_multiple", "TEXT")?;
    migrate_queen_tool_stats(conn)?;
    for (table, column, definition) in [
        ("queen_journal", "mode", "TEXT NOT NULL DEFAULT 'paper'"),
        ("queen_trades", "mode", "TEXT NOT NULL DEFAULT 'paper'"),
        ("queen_calibration", "mode", "TEXT NOT NULL DEFAULT 'paper'"),
        (
            "queen_calibration",
            "edge_class",
            "TEXT NOT NULL DEFAULT 'other'",
        ),
        ("decisions", "mode", "TEXT NOT NULL DEFAULT 'paper'"),
        ("queen_cycles", "mode", "TEXT NOT NULL DEFAULT 'paper'"),
        ("queen_workers", "mode", "TEXT NOT NULL DEFAULT 'paper'"),
        (
            "queen_worker_memos",
            "mode",
            "TEXT NOT NULL DEFAULT 'paper'",
        ),
    ] {
        add_column_if_missing(conn, table, column, definition)?;
    }

    // A cycle row says how much of the board its turn read. `cards` is the
    // board it was shown; `coins_inspected` is the distinct coins it asked a
    // tool about. A row written before these columns existed has no coverage
    // to report, so zero is the honest default rather than a later count.
    add_column_if_missing(conn, "queen_cycles", "cards", "INTEGER NOT NULL DEFAULT 0")?;
    add_column_if_missing(
        conn,
        "queen_cycles",
        "coins_inspected",
        "INTEGER NOT NULL DEFAULT 0",
    )?;

    // A prior-cycle memo injected into the prompt must say which coin it is
    // about; without this column the block mixes coins with no attribution.
    add_column_if_missing(conn, "queen_workers", "coin", "TEXT NOT NULL DEFAULT ''")?;

    // v28 observability: per-trade logging fields for thesis.
    add_column_if_missing(
        conn,
        "queen_thesis",
        "floor_decision",
        "TEXT NOT NULL DEFAULT 'admit'",
    )?;
    add_column_if_missing(
        conn,
        "queen_thesis",
        "floor_reason",
        "TEXT NOT NULL DEFAULT ''",
    )?;
    add_column_if_missing(conn, "queen_thesis", "stop_distance_pct", "REAL")?;
    add_column_if_missing(conn, "queen_thesis", "target_multiple", "REAL")?;
    add_column_if_missing(conn, "queen_thesis", "cost_ratio_realised", "REAL")?;
    add_column_if_missing(conn, "queen_thesis", "slippage_bps", "REAL")?;

    // Adaptive override learning columns (Phase 1 foundation)
    add_column_if_missing(conn, "queen_thesis", "outcome_pct", "REAL")?; // Actual P&L % when trade fills (NULL if not filled yet)
    add_column_if_missing(conn, "queen_thesis", "thesis_correct", "BOOLEAN")?; // Whether the thesis played out (win/loss/break-even)
    add_column_if_missing(conn, "queen_thesis", "position_size_pct", "REAL")?; // Position size as % of equity
    add_column_if_missing(conn, "queen_thesis", "time_to_fill", "INTEGER")?; // Bars between entry and fill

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
               AND d.mode = queen_thesis.mode
               AND json_extract(d.actions, '$[0].action') IN ('open', 'add')
             ORDER BY d.id DESC
             LIMIT 1
         ), 0)
         WHERE confidence = 0.0;",
    )?;

    Ok(())
}

/// Rebuild `queen_thesis` for mode scoping. The old table made `coin` unique,
/// so a live thesis could not coexist with the paper thesis that opened the
/// same coin. Existing rows belong to the paper-era database.
fn migrate_queen_thesis(conn: &Connection) -> rusqlite::Result<()> {
    if column_exists(conn, "queen_thesis", "mode")? {
        return Ok(());
    }
    conn.execute_batch(
        "DROP TABLE IF EXISTS queen_thesis_migrated;
         BEGIN IMMEDIATE;
         CREATE TABLE queen_thesis_migrated (
             id          INTEGER PRIMARY KEY AUTOINCREMENT,
             mode        TEXT NOT NULL DEFAULT 'paper',
             coin        TEXT NOT NULL,
             side        TEXT NOT NULL,
             thesis      TEXT NOT NULL,
             invalidation TEXT NOT NULL,
             edge_class  TEXT NOT NULL,
             created     INTEGER NOT NULL,
             closed      INTEGER NOT NULL DEFAULT 0,
             confidence  REAL NOT NULL DEFAULT 0,
             UNIQUE (coin, mode)
         );
         INSERT INTO queen_thesis_migrated
             (id, mode, coin, side, thesis, invalidation, edge_class, created, closed, confidence)
         SELECT id, 'paper', coin, side, thesis, invalidation, edge_class, created, closed, confidence
         FROM queen_thesis;
         DROP TABLE queen_thesis;
         ALTER TABLE queen_thesis_migrated RENAME TO queen_thesis;
         COMMIT;",
    )?;
    Ok(())
}

/// Rebuild `queen_tool_stats` so its primary key includes the mode. The old
/// key `(tool, regime)` would merge a paper hit count into the live one.
fn migrate_queen_tool_stats(conn: &Connection) -> rusqlite::Result<()> {
    if column_exists(conn, "queen_tool_stats", "mode")? {
        return Ok(());
    }
    conn.execute_batch(
        "DROP TABLE IF EXISTS queen_tool_stats_migrated;
         BEGIN IMMEDIATE;
         CREATE TABLE queen_tool_stats_migrated (
             mode       TEXT NOT NULL DEFAULT 'paper',
             tool       TEXT NOT NULL,
             regime     TEXT NOT NULL,
             uses       INTEGER NOT NULL DEFAULT 0,
             hits       INTEGER NOT NULL DEFAULT 0,
             usefulness REAL NOT NULL DEFAULT 0,
             PRIMARY KEY (mode, tool, regime)
         );
         INSERT INTO queen_tool_stats_migrated (mode, tool, regime, uses, hits, usefulness)
         SELECT 'paper', tool, regime, uses, hits, usefulness FROM queen_tool_stats;
         DROP TABLE queen_tool_stats;
         ALTER TABLE queen_tool_stats_migrated RENAME TO queen_tool_stats;
         COMMIT;",
    )?;
    Ok(())
}

fn column_exists(conn: &Connection, table: &str, column: &str) -> rusqlite::Result<bool> {
    let mut stmt = conn.prepare(&format!("PRAGMA table_info({table})"))?;
    let columns = stmt
        .query_map([], |row| row.get::<_, String>(1))?
        .collect::<rusqlite::Result<Vec<String>>>()?;
    Ok(columns.iter().any(|name| name == column))
}

/// Add a column to an existing table when it is not there yet. Idempotent:
/// an already-migrated database is left alone.
fn add_column_if_missing(
    conn: &Connection,
    table: &str,
    column: &str,
    definition: &str,
) -> rusqlite::Result<()> {
    if column_exists(conn, table, column)? {
        return Ok(());
    }
    conn.execute_batch(&format!(
        "ALTER TABLE {table} ADD COLUMN {column} {definition};"
    ))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{column_exists, create_schema};
    use rusqlite::Connection;

    #[test]
    fn an_old_database_is_rebuilt_for_mode_scoping() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE queen_thesis (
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
            CREATE TABLE queen_tool_stats (
                tool       TEXT NOT NULL,
                regime     TEXT NOT NULL,
                uses       INTEGER NOT NULL DEFAULT 0,
                hits       INTEGER NOT NULL DEFAULT 0,
                usefulness REAL NOT NULL DEFAULT 0,
                PRIMARY KEY (tool, regime)
            );
            INSERT INTO queen_thesis
                (coin, side, thesis, invalidation, edge_class, created, confidence)
            VALUES ('BTCUSDT', 'long', 'paper', 'x', 'trend', 1, 0.6);
            INSERT INTO queen_tool_stats (tool, regime, uses, hits)
            VALUES ('klines', 'all', 3, 2);",
        )
        .unwrap();

        create_schema(&conn).unwrap();

        assert!(column_exists(&conn, "queen_thesis", "mode").unwrap());
        assert!(column_exists(&conn, "queen_tool_stats", "mode").unwrap());
        assert!(column_exists(&conn, "queen_journal", "mode").unwrap());

        let thesis_mode: String = conn
            .query_row(
                "SELECT mode FROM queen_thesis WHERE coin = 'BTCUSDT'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(thesis_mode, "paper");

        // The old table made `coin` unique. A live thesis for the same coin
        // must now be allowed beside the paper one.
        conn.execute(
            "INSERT INTO queen_thesis
                (mode, coin, side, thesis, invalidation, edge_class, created, confidence)
             VALUES ('live', 'BTCUSDT', 'short', 'live', 'x', 'trend', 2, 0.5)",
            [],
        )
        .unwrap();
        let count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM queen_thesis WHERE coin = 'BTCUSDT'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(count, 2);

        let tool_mode: String = conn
            .query_row(
                "SELECT mode FROM queen_tool_stats WHERE tool = 'klines'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(tool_mode, "paper");
        conn.execute(
            "INSERT INTO queen_tool_stats (mode, tool, regime, uses, hits)
             VALUES ('live', 'klines', 'all', 1, 1)",
            [],
        )
        .unwrap();
    }

    #[test]
    fn an_old_calibration_table_gains_the_edge_class_column() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE queen_calibration (
                mode TEXT NOT NULL DEFAULT 'paper',
                ts INTEGER NOT NULL,
                said REAL NOT NULL,
                realised REAL NOT NULL,
                brier REAL NOT NULL
            );",
        )
        .unwrap();
        create_schema(&conn).unwrap();
        assert!(column_exists(&conn, "queen_calibration", "edge_class").unwrap());
        conn.execute(
            "INSERT INTO queen_calibration (ts, said, realised, brier) VALUES (1, 0.5, 0.0, 0.25)",
            [],
        )
        .unwrap();
        let class: String = conn
            .query_row("SELECT edge_class FROM queen_calibration", [], |r| r.get(0))
            .unwrap();
        assert_eq!(
            class, "other",
            "an unclassifiable old row is other, not trend"
        );
    }

    #[test]
    fn an_old_workers_table_gains_a_coin_column() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE queen_workers (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                mode TEXT NOT NULL DEFAULT 'paper',
                name TEXT NOT NULL,
                question TEXT NOT NULL,
                tokens INTEGER NOT NULL DEFAULT 0,
                cost TEXT NOT NULL DEFAULT '0',
                outcome TEXT NOT NULL DEFAULT '',
                memo_id INTEGER,
                created INTEGER NOT NULL
            );
            INSERT INTO queen_workers (name, question, created)
            VALUES ('flow', 'q', 1);",
        )
        .unwrap();

        create_schema(&conn).unwrap();

        assert!(column_exists(&conn, "queen_workers", "coin").unwrap());
        let coin: String = conn
            .query_row(
                "SELECT coin FROM queen_workers WHERE name = 'flow'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(coin, "");
    }

    #[test]
    fn an_old_cycles_table_gains_the_coverage_columns() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE queen_cycles (
                id          INTEGER PRIMARY KEY AUTOINCREMENT,
                mode        TEXT NOT NULL DEFAULT 'paper',
                ts          INTEGER NOT NULL,
                tokens      INTEGER NOT NULL DEFAULT 0,
                cost        TEXT NOT NULL DEFAULT '0',
                duration_ms INTEGER NOT NULL DEFAULT 0,
                actions     INTEGER NOT NULL DEFAULT 0,
                outcome     TEXT NOT NULL DEFAULT ''
            );
            INSERT INTO queen_cycles (mode, ts, outcome) VALUES ('paper', 1, 'hold');",
        )
        .unwrap();

        create_schema(&conn).unwrap();

        assert!(column_exists(&conn, "queen_cycles", "cards").unwrap());
        assert!(column_exists(&conn, "queen_cycles", "coins_inspected").unwrap());
        // A row written before the columns existed has no coverage to report.
        // Zero is the honest value, not the card count of a later cycle.
        let (cards, coins): (i64, i64) = conn
            .query_row(
                "SELECT cards, coins_inspected FROM queen_cycles WHERE ts = 1",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(cards, 0);
        assert_eq!(coins, 0);
    }
}
