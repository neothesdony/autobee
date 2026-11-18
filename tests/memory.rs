use autobees::agent::memory::{Memory, Playbook, PlaybookReview, Thesis};
use rust_decimal::Decimal;
use tempfile::tempdir;

fn mem() -> Memory {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("test.db");
    // keep the dir alive for the connection lifetime
    std::mem::forget(dir);
    Memory::open(&path).expect("open memory")
}

fn book(marker: &str) -> String {
    format!(
        "## edge_thesis\n{marker}\n## risk_model\nx\n## selection\nx\n## invalidation\nx\n## tool_preferences\nx\n"
    )
}

#[test]
fn an_old_evidence_veto_is_reclassified_on_open() {
    // A database written before the veto card existed holds the evidence
    // gate's refusals as `hold`, the same kind as the Queen's own decisions.
    // Opening the database must reclassify them, or the veto card starts
    // empty on an engine that has been refusing trades for hours.
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("test.db");
    {
        let conn = rusqlite::Connection::open(&path).unwrap();
        autobees::db::create_schema(&conn).unwrap();
        conn.execute(
            "INSERT INTO queen_journal (ts, kind, coin, text, tags, decision_id)
             VALUES (1, 'hold', 'BATUSDT', 'evidence veto: no channel agreement', '', NULL)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO queen_journal (ts, kind, coin, text, tags, decision_id)
             VALUES (2, 'hold', NULL, 'no stated edge this cycle', '', NULL)",
            [],
        )
        .unwrap();
    }

    let m = Memory::open(&path).unwrap();
    let vetoes = m.recent_journal_kinds(&["code_veto"], 6).unwrap();
    assert_eq!(vetoes.len(), 1, "the evidence veto must be a code veto");
    assert_eq!(vetoes[0].coin.as_deref(), Some("BATUSDT"));

    // The Queen's own hold is untouched: it is not a code refusal.
    let holds = m.recent_journal_kinds(&["hold"], 6).unwrap();
    assert_eq!(holds.len(), 1);
    assert_eq!(holds[0].text, "no stated edge this cycle");
}

#[test]
fn a_thesis_gains_the_confidence_column_on_open() {
    // A database written before the confidence column existed must gain it,
    // and the migration must be safe to run twice.
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("test.db");
    {
        let conn = rusqlite::Connection::open(&path).unwrap();
        conn.execute_batch(
            "CREATE TABLE queen_thesis (
                id          INTEGER PRIMARY KEY AUTOINCREMENT,
                coin        TEXT NOT NULL UNIQUE,
                side        TEXT NOT NULL,
                thesis      TEXT NOT NULL,
                invalidation TEXT NOT NULL,
                edge_class  TEXT NOT NULL,
                created     INTEGER NOT NULL,
                closed      INTEGER NOT NULL DEFAULT 0
             );",
        )
        .unwrap();
    }

    let m = Memory::open(&path).unwrap();
    m.upsert_thesis(&Thesis {
        id: 0,
        coin: "BTCUSDT".into(),
        side: "long".into(),
        thesis: "funding flip".into(),
        invalidation: "funding normalises".into(),
        edge_class: "funding".into(),
        created: 0,
        closed: false,
        confidence: 0.66,
        entry_px: None,
        stop_px: None,
        size_usd: None,
    })
    .unwrap();
    drop(m);

    // Opening again must not fail on the already-migrated table.
    let m = Memory::open(&path).unwrap();
    let thesis = m.thesis_by_coin("BTCUSDT").unwrap().unwrap();
    assert!((thesis.confidence - 0.66).abs() < 1e-9);
}

#[test]
fn an_old_thesis_recovers_its_confidence_from_the_decision() {
    // A thesis written before the confidence column existed has none, so a
    // stop-guard exit on it could not be scored. The confidence the Queen
    // stated is in the decision that opened it.
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("test.db");
    {
        let conn = rusqlite::Connection::open(&path).unwrap();
        autobees::db::create_schema(&conn).unwrap();
        conn.execute(
            "INSERT INTO queen_thesis (coin, side, thesis, invalidation, edge_class, created, closed)
             VALUES ('DASHUSDT', 'long', 'crowded shorts', 'funding flips', 'funding', 100, 0)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO decisions (ts, rationale, actions)
             VALUES (100, 'open', '[{\"action\":\"open\",\"coin\":\"DASHUSDT\",\"confidence\":0.62}]')",
            [],
        )
        .unwrap();
    }

    let m = Memory::open(&path).unwrap();
    let thesis = m.thesis_by_coin("DASHUSDT").unwrap().unwrap();
    assert!(
        (thesis.confidence - 0.62).abs() < 1e-9,
        "the stated confidence must be recovered, got {}",
        thesis.confidence
    );
}

#[test]
fn a_thesis_with_no_opening_decision_stays_unscored() {
    // No decision means no stated confidence. A default would be a fiction.
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("test.db");
    {
        let conn = rusqlite::Connection::open(&path).unwrap();
        autobees::db::create_schema(&conn).unwrap();
        conn.execute(
            "INSERT INTO queen_thesis (coin, side, thesis, invalidation, edge_class, created, closed)
             VALUES ('DASHUSDT', 'long', 'crowded shorts', 'funding flips', 'funding', 100, 0)",
            [],
        )
        .unwrap();
    }

    let m = Memory::open(&path).unwrap();
    let thesis = m.thesis_by_coin("DASHUSDT").unwrap().unwrap();
    assert_eq!(thesis.confidence, 0.0);
}

#[test]
fn the_open_thesis_lookup_ignores_a_closed_row() {
    let m = mem();
    m.upsert_thesis(&Thesis {
        id: 0,
        coin: "ATOMUSDT".into(),
        side: "long".into(),
        thesis: "t".into(),
        invalidation: "i".into(),
        edge_class: "funding".into(),
        created: 0,
        closed: false,
        confidence: 0.6,
        entry_px: None,
        stop_px: None,
        size_usd: None,
    })
    .expect("upsert");
    assert!(m.open_thesis_by_coin("ATOMUSDT").unwrap().is_some());

    m.close_thesis("ATOMUSDT").unwrap();
    assert!(
        m.open_thesis_by_coin("ATOMUSDT").unwrap().is_none(),
        "a closed thesis must not score a new exit"
    );
    assert!(
        m.thesis_by_coin("ATOMUSDT").unwrap().is_some(),
        "the row still exists for diagnostics"
    );
}

#[test]
fn shadow_window_survives_a_round_trip() {
    use autobees::agent::evolution::ShadowWindow;

    let m = mem();
    let mut window = ShadowWindow::new(2, "candidate body", 25);
    window.decisions = 1;
    m.save_shadow(Some(&window)).expect("save");

    let back = m.load_shadow().expect("a window comes back");
    assert_eq!(back.version, 2);
    assert_eq!(back.body, "candidate body");
    assert_eq!(back.decisions, 1);
    assert_eq!(back.max, 25);

    m.save_shadow(None).expect("clear");
    assert!(m.load_shadow().is_none(), "a cleared window stays cleared");
}

#[test]
fn journal_append_and_recent() {
    let m = mem();
    m.append_journal("thought", None, "one", "", None).unwrap();
    m.append_journal("thought", Some("BTCUSDT"), "two", "BTCUSDT", None)
        .unwrap();
    m.append_journal("hold", None, "three", "", None).unwrap();

    let recent = m.recent_journal(2, None).unwrap();
    assert_eq!(recent.len(), 2);
    assert_eq!(recent[0].text, "three");

    let tagged = m.recent_journal(2, Some("BTCUSDT")).unwrap();
    assert_eq!(tagged.len(), 1);
    assert_eq!(tagged[0].text, "two");
}

#[test]
fn journal_kind_filter_sees_past_the_noise_window() {
    let m = mem();
    m.append_journal("code_veto", Some("ETHUSDT"), "old reject", "", None)
        .unwrap();
    for i in 0..50 {
        m.append_journal("hold", None, &format!("hold {i}"), "", None)
            .unwrap();
    }
    m.append_journal("thesis", Some("BTCUSDT"), "edge", "", None)
        .unwrap();

    let rejects = m.recent_journal_kinds(&["code_veto"], 6).unwrap();
    assert_eq!(rejects.len(), 1);
    assert_eq!(rejects[0].text, "old reject");

    let decisions = m
        .recent_journal_kinds(&["thesis", "hold", "code_veto"], 3)
        .unwrap();
    assert_eq!(decisions.len(), 3);
    assert_eq!(decisions[0].text, "edge");
}

#[test]
fn playbook_versioning() {
    let m = mem();
    m.save_playbook_version(&Playbook {
        version: 1,
        body: book("v1"),
        reason: "start".into(),
        created: 0,
        active: true,
    })
    .unwrap();
    assert_eq!(m.current_playbook().unwrap().version, 1);

    m.save_playbook_version(&Playbook {
        version: 2,
        body: book("v2"),
        reason: "better".into(),
        created: 1,
        active: true,
    })
    .unwrap();
    assert_eq!(m.current_playbook().unwrap().version, 2);
    assert_eq!(m.playbook_versions().unwrap().len(), 2);
}

#[test]
fn latest_inactive_queen_proposal_is_the_catch_up_candidate() {
    let m = mem();
    m.save_playbook_version(&Playbook {
        version: 1,
        body: book("owner"),
        reason: "owner seed".into(),
        created: 0,
        active: true,
    })
    .unwrap();
    m.save_playbook_version(&Playbook {
        version: 2,
        body: book("draft"),
        reason: "owner draft".into(),
        created: 0,
        active: false,
    })
    .unwrap();
    m.save_playbook_version(&Playbook {
        version: 3,
        body: book("queen"),
        reason: "queen proposal at cadence".into(),
        created: 0,
        active: false,
    })
    .unwrap();

    let candidate = m
        .latest_inactive_queen_playbook()
        .unwrap()
        .expect("the Queen's proposal is the catch-up candidate");
    assert_eq!(candidate.version, 3);
    assert_eq!(candidate.body, book("queen"));

    // A newer active version makes every older candidate stale.
    m.save_playbook_version(&Playbook {
        version: 4,
        body: book("owner again"),
        reason: "owner edit".into(),
        created: 0,
        active: true,
    })
    .unwrap();
    assert!(m.latest_inactive_queen_playbook().unwrap().is_none());
}

#[test]
fn thesis_upsert_open() {
    let m = mem();
    m.upsert_thesis(&Thesis {
        id: 0,
        coin: "BTCUSDT".into(),
        side: "long".into(),
        thesis: "funding flip".into(),
        invalidation: "funding normalises".into(),
        edge_class: "funding".into(),
        created: 0,
        closed: false,
        confidence: 0.6,
        entry_px: None,
        stop_px: None,
        size_usd: None,
    })
    .unwrap();
    assert_eq!(m.open_theses().unwrap().len(), 1);

    m.close_thesis("BTCUSDT").unwrap();
    assert!(m.open_theses().unwrap().is_empty());
}

#[test]
fn context_pack_includes_memory_and_respects_budget() {
    let m = mem();
    m.save_playbook_version(&Playbook {
        version: 1,
        body: book("funding flips"),
        reason: "start".into(),
        created: 0,
        active: true,
    })
    .unwrap();
    m.upsert_thesis(&Thesis {
        id: 0,
        coin: "BTCUSDT".into(),
        side: "long".into(),
        thesis: "funding flip".into(),
        invalidation: "funding normalises".into(),
        edge_class: "funding".into(),
        created: 0,
        closed: false,
        confidence: 0.6,
        entry_px: None,
        stop_px: None,
        size_usd: None,
    })
    .unwrap();
    m.append_journal("thought", Some("BTCUSDT"), "looked at funding", "", None)
        .unwrap();

    let pack = m.context_pack(Some("BTCUSDT"), 1000, 0).unwrap();
    assert!(pack.contains("PLAYBOOK v1"));
    assert!(pack.contains("OPEN THESES"));
    assert!(pack.contains("RECENT JOURNAL"));
    assert!(pack.contains("CALIBRATION"));

    let tiny = m.context_pack(None, 4, 0).unwrap();
    assert!(tiny.chars().count() <= 16);
}

#[test]
fn paper_ledger_round_trips_with_positions_and_stops() {
    use autobees::exchange::types::{Fill, Side};
    use autobees::ledger::Ledger;
    use rust_decimal::Decimal;

    let m = mem();
    let mut ledger = Ledger {
        cash: Decimal::from(500),
        ..Default::default()
    };
    ledger.apply_fill(&Fill {
        symbol: "BTCUSDT".into(),
        side: Side::Long,
        qty: Decimal::new(1, 2),
        price: Decimal::from(80_000),
        fee: Decimal::new(5, 1),
        leverage: 5.0,
    });
    ledger.positions.get_mut("BTCUSDT").unwrap().stop_px = Some(Decimal::from(79_000));

    m.save_ledger("paper", Decimal::from(500), &ledger).unwrap();

    let saved = m.load_ledger("paper").unwrap().expect("saved ledger");
    assert_eq!(saved.start_cash, Decimal::from(500));
    assert_eq!(saved.ledger.cash, Decimal::new(4995, 1));
    assert_eq!(saved.ledger.margin_used, Decimal::from(160));
    let position = saved.ledger.positions.get("BTCUSDT").unwrap();
    assert_eq!(position.qty, Decimal::new(1, 2));
    assert_eq!(position.entry, Decimal::from(80_000));
    assert_eq!(position.stop_px, Some(Decimal::from(79_000)));
    assert!(m.load_ledger("live").unwrap().is_none());
}

#[test]
fn tool_stats_track_usefulness() {
    let m = mem();
    for _ in 0..3 {
        m.bump_tool("market", true).unwrap();
    }
    m.bump_tool("market", false).unwrap();

    let stats = m.tool_stats(10).unwrap();
    let row = stats.iter().find(|s| s.tool == "market").unwrap();
    assert_eq!(row.uses, 4);
    assert_eq!(row.hits, 3);
    assert!((row.usefulness - 0.75).abs() < 1e-9);
}

#[test]
fn closed_count_reflects_recorded_trades() {
    use rust_decimal::Decimal;

    let m = mem();
    assert_eq!(m.closed_count().unwrap(), 0);
    m.record_trade("BTCUSDT", "trend", Decimal::from(5), None)
        .unwrap();
    m.record_trade("ETHUSDT", "funding", Decimal::from(-2), None)
        .unwrap();
    assert_eq!(m.closed_count().unwrap(), 2);
}

/// A trim realises `PnL` but does not close the thesis. It belongs in edge
/// attribution, but it must not advance the evolution cadence, which counts
/// full closes.
#[test]
fn partial_trades_do_not_count_as_closed() {
    use rust_decimal::Decimal;

    let m = mem();
    m.record_trade("BTCUSDT", "trend", Decimal::from(5), None)
        .unwrap();
    m.record_partial_trade("ETHUSDT", "funding", Decimal::from(1))
        .unwrap();

    assert_eq!(
        m.closed_count().unwrap(),
        1,
        "a trim must not count as a closed trade"
    );
    let trades = m.closed_trades(10).unwrap();
    assert_eq!(trades.len(), 2, "a trim still belongs in attribution");
    assert!(
        trades
            .iter()
            .any(|t| t.coin == "ETHUSDT" && t.pnl == Decimal::from(1)),
        "the trim's realised PnL must be visible to edge attribution"
    );
    assert!(
        trades.iter().any(|t| t.coin == "ETHUSDT" && t.partial),
        "the board has to know the row is a trim, not a closed trade"
    );
    assert!(
        trades.iter().any(|t| t.coin == "BTCUSDT" && !t.partial),
        "a full close is not flagged partial"
    );
}

/// A database written before trims were distinguished has no `partial`
/// column. Opening it must add the column and treat the existing rows as full
/// closes.
#[test]
fn an_old_trade_table_gains_the_partial_column() {
    use rust_decimal::Decimal;

    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("old.db");
    {
        let conn = rusqlite::Connection::open(&path).unwrap();
        conn.execute_batch(
            "CREATE TABLE queen_trades (
                id         INTEGER PRIMARY KEY AUTOINCREMENT,
                ts         INTEGER NOT NULL,
                coin       TEXT NOT NULL,
                edge_class TEXT NOT NULL,
                pnl        TEXT NOT NULL
            );
            INSERT INTO queen_trades (ts, coin, edge_class, pnl)
            VALUES (1, 'BTCUSDT', 'trend', '1');",
        )
        .unwrap();
        autobees::db::create_schema(&conn).unwrap();
        conn.prepare("SELECT partial FROM queen_trades")
            .expect("the partial column is added");
    }

    let m = Memory::open(&path).expect("open migrated database");
    assert_eq!(
        m.closed_count().unwrap(),
        1,
        "pre-existing rows are full closes"
    );
    assert_eq!(m.closed_trades(10).unwrap()[0].pnl, Decimal::from(1));
}

#[test]
fn boot_ledger_restores_only_matching_paper_snapshot() {
    use autobees::agent::runtime::load_boot_ledger;
    use autobees::exchange::types::{Fill, Side};
    use autobees::ledger::Ledger;
    use rust_decimal::Decimal;

    let m = mem();
    let mut ledger = Ledger {
        cash: Decimal::from(500),
        ..Default::default()
    };
    ledger.apply_fill(&Fill {
        symbol: "ETHUSDT".into(),
        side: Side::Long,
        qty: Decimal::new(1, 1),
        price: Decimal::from(2_000),
        fee: Decimal::ZERO,
        leverage: 2.0,
    });
    m.save_ledger("paper", Decimal::from(500), &ledger).unwrap();

    let restored = load_boot_ledger(&m, "paper", Decimal::from(500));
    assert_eq!(restored.positions.len(), 1);
    assert_eq!(restored.cash, Decimal::from(500));

    let changed_start = load_boot_ledger(&m, "paper", Decimal::from(1_000));
    assert!(changed_start.positions.is_empty());
    assert_eq!(changed_start.cash, Decimal::from(1_000));

    let live = load_boot_ledger(&m, "live", Decimal::from(500));
    assert!(live.positions.is_empty());
    assert_eq!(live.cash, Decimal::from(500));
}

use autobees::agent::memory::WorkerRecord;

#[test]
fn recent_memos_returns_latest() {
    let m = mem();
    let first = m
        .record_worker(&WorkerRecord {
            name: "price-structure".into(),
            question: "q1".into(),
            tokens: 10,
            cost: "0".into(),
            outcome: "ok".into(),
            memo_id: None,
            coin: "SOLUSDT".into(),
        })
        .unwrap();
    m.put_memo(first, "text1", "trend=1", 0.8).unwrap();

    let second = m
        .record_worker(&WorkerRecord {
            name: "flow".into(),
            question: "q2".into(),
            tokens: 20,
            cost: "0".into(),
            outcome: "ok".into(),
            memo_id: None,
            coin: "ETHUSDT".into(),
        })
        .unwrap();
    m.put_memo(second, "text2", "news neutral", 0.5).unwrap();

    let memos = m.recent_memos(1).unwrap();
    assert_eq!(memos.len(), 1);
    assert_eq!(memos[0].name, "flow");
    assert_eq!(memos[0].coin, "ETHUSDT", "the newest memo keeps its coin");
    assert_eq!(memos[0].findings, "news neutral");
}

#[test]
fn context_pack_includes_memos() {
    let m = mem();
    let id = m
        .record_worker(&WorkerRecord {
            name: "price-structure".into(),
            question: "q".into(),
            tokens: 10,
            cost: "0".into(),
            outcome: "ok".into(),
            memo_id: None,
            coin: String::new(),
        })
        .unwrap();
    m.put_memo(id, "t", "trend=1 ema20=82000", 0.8).unwrap();

    let pack = m.context_pack(None, 4000, 0).unwrap();
    assert!(pack.contains("trend=1 ema20=82000"));
}

#[test]
fn context_pack_keeps_calibration_and_memos_ahead_of_a_long_journal() {
    let m = mem();
    m.save_playbook_version(&Playbook {
        version: 1,
        body: book("funding flips"),
        reason: "start".into(),
        created: 0,
        active: true,
    })
    .unwrap();
    m.append_calibration(0.6, 0.0, 0.36).unwrap();
    let id = m
        .record_worker(&WorkerRecord {
            name: "price-structure".into(),
            question: "q".into(),
            tokens: 10,
            cost: "0".into(),
            outcome: "ok".into(),
            memo_id: None,
            coin: String::new(),
        })
        .unwrap();
    m.put_memo(id, "t", "trend=1 ema20=82000", 0.8).unwrap();
    for i in 0..40 {
        m.append_journal(
            "hold",
            None,
            &format!("old hold {i}: no two-channel agreement anywhere in the universe"),
            "",
            None,
        )
        .unwrap();
    }

    let pack = m.context_pack(None, 1000, 0).unwrap();
    let calibration = pack.find("CALIBRATION").expect("calibration survives");
    let memos = pack.find("RECENT WORKER MEMOS").expect("memos survive");
    let journal = pack.find("RECENT JOURNAL").expect("journal survives");
    assert!(calibration < memos);
    assert!(memos < journal);
    assert!(pack.contains("trend=1 ema20=82000"));
    assert!(pack.contains("older entries omitted"));
    assert!(
        pack.chars().count() <= 4000,
        "the pack respects the 1000-token budget"
    );
}

/// A standing thesis is a journal row, not a position: it has no coin and
/// never closes. The snapshot reads the newest one for the Live thesis card.
#[test]
fn standing_thesis_is_the_newest_flat_tagged_thesis() {
    let m = mem();
    m.append_journal("thesis", None, "a position thesis", "open", None)
        .unwrap();
    m.append_journal("thesis", None, "older flat", "flat", None)
        .unwrap();
    m.append_journal("thesis", None, "newest flat", "flat", None)
        .unwrap();
    m.append_journal("hold", None, "not a thesis", "flat", None)
        .unwrap();

    let thesis = m
        .standing_thesis()
        .unwrap()
        .expect("a standing thesis should be found");
    assert_eq!(thesis.text, "newest flat");
    assert_eq!(thesis.kind, "thesis");
}

fn record(memory: &Memory, name: &str) {
    let worker = memory
        .record_worker(&autobees::agent::memory::WorkerRecord {
            name: name.into(),
            question: "q".into(),
            tokens: 0,
            cost: "0".into(),
            outcome: "ok".into(),
            memo_id: None,
            coin: String::new(),
        })
        .unwrap();
    memory.put_memo(worker, name, name, 0.5).unwrap();
}

/// The current cycle's memos are already in the `MEMOS:` block. Rendering
/// them a second time in `RECENT WORKER MEMOS` doubles their weight in the
/// prompt and pays for the same tokens twice.
#[test]
fn context_pack_can_skip_the_current_cycles_memos() {
    let memory = Memory::in_memory().unwrap();
    for name in [
        "old-0", "old-1", "old-2", "old-3", "new-0", "new-1", "new-2", "new-3",
    ] {
        record(&memory, name);
    }

    let pack = memory.context_pack(None, 4000, 4).unwrap();

    assert!(
        pack.contains("old-0"),
        "the older memos must survive: {pack}"
    );
    assert!(
        !pack.contains("new-0"),
        "the newest four must be skipped: {pack}"
    );
}

/// A fan-out that produced no memos, or timed out entirely, must not hide
/// the previous cycle's evidence: skip count larger than the stored set is
/// an empty section, not a panic and not a dropped line.
#[test]
fn skipping_more_memos_than_exist_is_not_a_panic() {
    let memory = Memory::in_memory().unwrap();
    record(&memory, "one");

    let pack = memory.context_pack(None, 4000, 10).unwrap();

    assert!(!pack.contains("RECENT WORKER MEMOS"));
}

/// Every cycle has a price. Without a per-cycle row, a spend curve can only
/// be reconstructed from worker rows, which do not include the Queen's own
/// turn or the time the cycle took.
#[test]
fn a_cycle_cost_row_round_trips() {
    let memory = Memory::in_memory().unwrap();
    memory
        .record_cycle(1234, Decimal::new(42, 2), 900, 2, "act")
        .unwrap();

    let rows = memory.recent_cycles(1).unwrap();

    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].tokens, 1234);
    assert_eq!(rows[0].cost, Decimal::new(42, 2));
    assert_eq!(rows[0].duration_ms, 900);
    assert_eq!(rows[0].actions, 2);
    assert_eq!(rows[0].outcome, "act");
}

#[test]
fn context_pack_includes_edge_attribution() {
    let m = mem();
    m.record_trade("BTCUSDT", "trend", rust_decimal::Decimal::from(25), None)
        .unwrap();
    m.record_trade("BTCUSDT", "funding", rust_decimal::Decimal::from(-10), None)
        .unwrap();

    let pack = m.context_pack(None, 2000, 0).unwrap();
    assert!(pack.contains("EDGE ATTRIBUTION"), "{pack}");
    assert!(
        pack.contains("trend: 1 trades, net +25.00, 100% win"),
        "{pack}"
    );
    assert!(
        pack.contains("funding: 1 trades, net -10.00, 0% win"),
        "{pack}"
    );

    // A pack with no realised trades must not grow a dangling header.
    let empty = mem();
    let pack = empty.context_pack(None, 2000, 0).unwrap();
    assert!(!pack.contains("EDGE ATTRIBUTION"), "{pack}");
}

#[test]
fn attribution_does_not_evict_the_current_memos() {
    use autobees::agent::memory::WorkerRecord;
    let m = mem();
    let worker = m
        .record_worker(&WorkerRecord {
            name: "funding".into(),
            question: "is funding flipping?".into(),
            tokens: 10,
            cost: "0.01".into(),
            outcome: "ok".into(),
            memo_id: None,
            coin: String::new(),
        })
        .unwrap();
    m.put_memo(
        worker,
        "funding is flipping",
        "funding flipped negative",
        0.8,
    )
    .unwrap();
    // Realised history is what makes the attribution block render.
    m.record_trade("BTCUSDT", "trend", rust_decimal::Decimal::from(25), None)
        .unwrap();
    m.record_trade("BTCUSDT", "funding", rust_decimal::Decimal::from(-10), None)
        .unwrap();

    // A budget this tight fits calibration and the memos, but not the
    // attribution block as well. This cycle's evidence outranks history.
    let pack = m.context_pack(None, 40, 0).unwrap();
    assert!(pack.contains("RECENT WORKER MEMOS"), "{pack}");
    assert!(pack.contains("funding flipped negative"), "{pack}");
}

#[test]
fn context_pack_labels_the_playbook_as_subordinate() {
    let m = Memory::in_memory().unwrap();
    m.save_playbook_version(&Playbook {
        version: 1,
        body: book("x"),
        reason: "test".into(),
        created: 0,
        active: true,
    })
    .unwrap();
    let pack = m.context_pack(None, 4000, 0).unwrap();
    assert!(pack.contains("PLAYBOOK v1 (subordinate to CORE RULES):"));
}

#[test]
fn a_version_body_is_immutable() {
    let m = Memory::in_memory().unwrap();
    m.save_playbook_version(&Playbook {
        version: 1,
        body: book("a"),
        reason: "t".into(),
        created: 0,
        active: true,
    })
    .unwrap();
    let err = m
        .save_playbook_version(&Playbook {
            version: 1,
            body: book("b"),
            reason: "t".into(),
            created: 0,
            active: true,
        })
        .unwrap_err();
    assert!(matches!(
        err,
        autobees::agent::memory::PlaybookError::Immutable { version: 1 }
    ));
    assert_eq!(m.current_playbook().unwrap().body, book("a"));
}

fn valid_body() -> String {
    "## edge_thesis\nx\n## risk_model\nx\n## selection\nx\n## invalidation\nx\n## tool_preferences\nx\n".into()
}

#[test]
fn activation_writes_an_audit_row_and_exports() {
    let dir = std::env::temp_dir().join(format!("autobees-playbook-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let m = Memory::in_memory().unwrap();
    let body = valid_body();
    m.save_playbook_version(&Playbook {
        version: 1,
        body: body.clone(),
        reason: "t".into(),
        created: 0,
        active: false,
    })
    .unwrap();
    m.activate_playbook(1, "owner", "test").unwrap();
    assert_eq!(m.playbook_audit().unwrap().len(), 1);
    autobees::agent::memory::export_playbook(1, &body, &dir).unwrap();
    assert!(dir.join("v1.md").exists());
}

#[test]
fn activation_abandons_the_open_shadow_window() {
    use autobees::agent::evolution::ShadowWindow;

    let m = Memory::in_memory().unwrap();
    let body = valid_body();
    m.save_playbook_version(&Playbook {
        version: 1,
        body: body.clone(),
        reason: "seed".into(),
        created: 0,
        active: true,
    })
    .unwrap();
    m.save_playbook_version(&Playbook {
        version: 2,
        body: "## edge_thesis
candidate
## risk_model
x
## selection
x
## invalidation
x
## tool_preferences
x
"
        .into(),
        reason: "queen proposal".into(),
        created: 0,
        active: false,
    })
    .unwrap();
    let window = ShadowWindow::new(2, "candidate body", 25);
    m.save_shadow(Some(&window)).unwrap();

    m.activate_playbook(2, "owner", "owner approved after review")
        .unwrap();

    assert!(
        m.load_shadow().is_none(),
        "activation abandons the open shadow window"
    );
    let journal = m.recent_journal(10, None).unwrap();
    assert!(
        journal.iter().any(|entry| entry.kind == "playbook_change"
            && entry.text.contains("shadow_abandoned")
            && entry.text.contains("candidate became active")),
        "the abandonment is journalled: {journal:?}"
    );
}

#[test]
fn an_invalid_body_is_refused_at_storage() {
    let m = Memory::in_memory().unwrap();
    let err = m
        .save_playbook_version(&Playbook {
            version: 1,
            body: "not a playbook".into(),
            reason: "t".into(),
            created: 0,
            active: true,
        })
        .unwrap_err();
    assert!(matches!(
        err,
        autobees::agent::memory::PlaybookError::Validation(_)
    ));
    assert!(m.playbook_versions().unwrap().is_empty());
}

fn review(version: i64, verdict: &str, status: &str) -> PlaybookReview {
    PlaybookReview {
        version,
        ts: 100 + version,
        model: "stub".into(),
        verdict: verdict.into(),
        summary: format!("review of v{version}"),
        diff: r#"{"added":["a"],"removed":[],"removed_guards":[],"duplicates":[],"empty_change":false}"#.into(),
        findings: r#"["looked at the tape"]"#.into(),
        tape_ts: 99,
        status: status.into(),
    }
}

#[test]
fn a_review_lands_and_reads_back() {
    let m = mem();
    m.save_playbook_review(&review(8, "reject", "pending"))
        .unwrap();

    let row = m.playbook_review(8).unwrap().expect("the row is stored");
    assert_eq!(row.version, 8);
    assert_eq!(row.verdict, "reject");
    assert_eq!(row.summary, "review of v8");
    assert_eq!(row.tape_ts, 99);
    assert_eq!(row.status, "pending");
    assert!(row.diff.contains("\"added\""));
}

#[test]
fn pending_review_is_only_newer_than_active() {
    let m = mem();
    m.save_playbook_version(&Playbook {
        version: 7,
        body: book("v7"),
        reason: "owner seed".into(),
        created: 0,
        active: true,
    })
    .unwrap();
    m.save_playbook_version(&Playbook {
        version: 6,
        body: book("v6"),
        reason: "older".into(),
        created: 0,
        active: false,
    })
    .unwrap();
    m.save_playbook_version(&Playbook {
        version: 8,
        body: book("v8"),
        reason: "queen wrote this mid-decision".into(),
        created: 0,
        active: false,
    })
    .unwrap();

    m.save_playbook_review(&review(6, "approve", "pending"))
        .unwrap();
    m.save_playbook_review(&review(8, "reject", "pending"))
        .unwrap();

    let pending = m.pending_playbook_review().unwrap().expect("v8 is pending");
    assert_eq!(
        pending.row.version, 8,
        "a review older than active is not actionable"
    );
}

#[test]
fn pending_review_carries_the_proposal_reason() {
    let m = mem();
    m.save_playbook_version(&Playbook {
        version: 7,
        body: book("v7"),
        reason: "owner seed".into(),
        created: 0,
        active: true,
    })
    .unwrap();
    m.save_playbook_version(&Playbook {
        version: 8,
        body: book("v8").replace("v8", "queen"),
        reason: "queen proposal at cadence".into(),
        created: 1234,
        active: false,
    })
    .unwrap();
    m.save_playbook_review(&review(8, "reject", "pending"))
        .unwrap();

    let pending = m.pending_playbook_review().unwrap().expect("v8 is pending");
    assert_eq!(pending.created, 1234);
    assert_eq!(pending.reason, "queen proposal at cadence");
    assert_eq!(pending.row.verdict, "reject");
}

#[test]
fn unreviewed_playbook_ignores_reviewed_and_active_versions() {
    let m = mem();
    m.save_playbook_version(&Playbook {
        version: 7,
        body: book("v7"),
        reason: "owner seed".into(),
        created: 0,
        active: true,
    })
    .unwrap();
    m.save_playbook_version(&Playbook {
        version: 8,
        body: book("v8"),
        reason: "free text, not a queen proposal prefix".into(),
        created: 0,
        active: false,
    })
    .unwrap();
    m.save_playbook_version(&Playbook {
        version: 9,
        body: book("v9"),
        reason: "queen proposal at cadence".into(),
        created: 0,
        active: false,
    })
    .unwrap();
    m.save_playbook_review(&review(8, "reject", "rejected"))
        .unwrap();

    let candidate = m.unreviewed_playbook().unwrap().expect("v9 has no review");
    assert_eq!(candidate.version, 9);
    assert_eq!(candidate.reason, "queen proposal at cadence");
}

#[test]
fn supersede_leaves_only_newest_pending() {
    let m = mem();
    m.save_playbook_version(&Playbook {
        version: 7,
        body: book("v7"),
        reason: "owner seed".into(),
        created: 0,
        active: true,
    })
    .unwrap();
    m.save_playbook_version(&Playbook {
        version: 8,
        body: book("v8"),
        reason: "queen".into(),
        created: 0,
        active: false,
    })
    .unwrap();
    m.save_playbook_version(&Playbook {
        version: 9,
        body: book("v9"),
        reason: "queen".into(),
        created: 0,
        active: false,
    })
    .unwrap();
    m.save_playbook_review(&review(8, "reject", "pending"))
        .unwrap();
    m.save_playbook_review(&review(9, "uncertain", "pending"))
        .unwrap();

    m.supersede_playbook_reviews(9).unwrap();

    assert_eq!(m.playbook_review(8).unwrap().unwrap().status, "superseded");
    assert_eq!(m.playbook_review(9).unwrap().unwrap().status, "pending");
    assert_eq!(m.pending_playbook_review().unwrap().unwrap().row.version, 9);
}

#[test]
fn a_rejection_writes_an_inactive_audit_row() {
    let m = mem();
    m.save_playbook_version(&Playbook {
        version: 8,
        body: book("v8"),
        reason: "queen".into(),
        created: 0,
        active: false,
    })
    .unwrap();

    m.record_playbook_rejection(8, "owner", "the edit cuts a guard")
        .unwrap();

    let audit = m.playbook_audit().unwrap();
    assert_eq!(audit.len(), 1);
    assert_eq!(audit[0].version, 8);
    assert_eq!(audit[0].actor, "owner");
    assert_eq!(audit[0].reason, "the edit cuts a guard");
    assert!(!audit[0].active);
    assert_ne!(audit[0].body_sha256, "");
}

#[test]
fn a_superseded_review_is_not_pending() {
    let m = mem();
    m.save_playbook_version(&Playbook {
        version: 7,
        body: book("v7"),
        reason: "owner seed".into(),
        created: 0,
        active: true,
    })
    .unwrap();
    m.save_playbook_version(&Playbook {
        version: 8,
        body: book("v8"),
        reason: "queen".into(),
        created: 0,
        active: false,
    })
    .unwrap();
    m.save_playbook_review(&review(8, "reject", "pending"))
        .unwrap();
    assert!(m.pending_playbook_review().unwrap().is_some());

    m.supersede_playbook_reviews(0).unwrap();
    assert!(m.pending_playbook_review().unwrap().is_none());
}

fn local_thesis(coin: &str, side: &str) -> Thesis {
    Thesis {
        id: 0,
        coin: coin.into(),
        side: side.into(),
        thesis: "x".into(),
        invalidation: "x".into(),
        edge_class: "trend".into(),
        created: 0,
        closed: false,
        confidence: 0.5,
        entry_px: None,
        stop_px: None,
        size_usd: None,
    }
}

#[test]
fn a_thesis_round_trips_its_entry_stop_and_size() {
    let memory = Memory::in_memory().unwrap();
    memory
        .upsert_thesis(&Thesis {
            entry_px: Some(Decimal::from(74886)),
            stop_px: Some(Decimal::from(75130)),
            size_usd: Some(Decimal::from(2700)),
            ..local_thesis("BTCUSDT", "short")
        })
        .unwrap();
    let got = memory.open_thesis_by_coin("BTCUSDT").unwrap().unwrap();
    assert_eq!(got.entry_px, Some(Decimal::from(74886)));
    assert_eq!(got.stop_px, Some(Decimal::from(75130)));
    assert_eq!(got.size_usd, Some(Decimal::from(2700)));
}

#[test]
fn a_closed_trade_keeps_its_r_multiple() {
    let memory = Memory::in_memory().unwrap();
    memory
        .record_trade(
            "BTCUSDT",
            "trend",
            Decimal::from(40),
            Some(Decimal::from(2)),
        )
        .unwrap();
    assert_eq!(
        memory.closed_trades(1).unwrap()[0].r_multiple,
        Some(Decimal::from(2))
    );
}

#[test]
fn the_gate_summary_counts_veto_kinds_and_filters_mode() {
    let memory = Memory::in_memory().unwrap();
    memory
        .append_journal(
            "code_veto",
            Some("BTCUSDT"),
            "evidence veto: short at the range extreme (0.10)",
            "auto",
            None,
        )
        .unwrap();
    memory
        .append_journal(
            "code_veto",
            Some("BCHUSDT"),
            "evidence veto: fewer than two channels agree",
            "auto",
            None,
        )
        .unwrap();
    let gate = memory.gate_summary(86_400).unwrap();
    assert_eq!(gate.range_veto, 1);
    assert_eq!(gate.quorum_veto, 1);
}

#[test]
fn a_shadow_window_written_before_the_book_fields_still_loads() {
    use autobees::agent::evolution::ShadowWindow;

    let m = mem();
    // The shape an older build wrote: no start book, no fidelity, no
    // timestamps, no fill costs. It must load so the loop can refuse it
    // deliberately rather than losing it to a parse error.
    let legacy = r#"{"version":7,"body":"old body","max":25,"decisions":3,
        "live":[],"live_marks":[],"cand":[],"cand_marks":[],"fee_bps":4}"#;
    m.set_meta_mode("evolution:shadow", legacy).expect("seed");

    let back: ShadowWindow = m.load_shadow().expect("a legacy window loads");
    assert_eq!(back.version, 7);
    assert_eq!(back.decisions, 3);
    assert!(!back.is_current_fidelity(), "it is refused, not evaluated");
}

#[test]
fn class_stats_summarise_the_books_own_mode() {
    let memory = Memory::in_memory().unwrap();
    memory
        .record_trade(
            "SOLUSDT",
            "trend",
            Decimal::from(-4),
            Some(Decimal::from(-1)),
        )
        .unwrap();
    memory
        .record_trade("BTCUSDT", "trend", Decimal::from(9), Some(Decimal::from(2)))
        .unwrap();
    memory
        .record_trade(
            "XRPUSDT",
            "news",
            Decimal::from(-5),
            Some(Decimal::from(-1)),
        )
        .unwrap();
    let stats = memory.class_stats().unwrap();
    let trend = stats
        .iter()
        .find(|s| s.edge_class == "trend")
        .expect("trend row");
    assert_eq!((trend.n, trend.wins), (2, 1));
    assert!((trend.avg_r.unwrap() - 0.5).abs() < 1e-9);
    assert_eq!(trend.net, Decimal::from(5));
    let news = stats
        .iter()
        .find(|s| s.edge_class == "news")
        .expect("news row");
    assert_eq!((news.n, news.wins), (1, 0));
}

#[test]
fn class_stats_do_not_pool_paper_and_live() {
    let paper = Memory::in_memory_with_mode("paper").unwrap();
    let live = Memory::in_memory_with_mode("live").unwrap();
    paper
        .record_trade(
            "SOLUSDT",
            "trend",
            Decimal::from(-4),
            Some(Decimal::from(-1)),
        )
        .unwrap();
    live.record_trade("BTCUSDT", "trend", Decimal::from(9), Some(Decimal::from(2)))
        .unwrap();
    assert_eq!(paper.class_stats().unwrap()[0].net, Decimal::from(-4));
    assert_eq!(live.class_stats().unwrap()[0].net, Decimal::from(9));
}
