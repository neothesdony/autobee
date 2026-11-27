use autobees::agent::evolution::{
    PromoMetrics, PromoteDecision, ShadowResult, ShadowWindow, build_promo_metrics, promote,
    propose_playbook_edit, supersede_due,
};
use autobees::agent::memory::{Memory, Playbook};
use autobees::agent::types::{Action, EdgeClass, FloorDecision, QueenDecision, QueenIntent, Side};
use rust_decimal::Decimal;
use std::collections::HashMap;

fn metrics(candidate: i64, current: i64) -> PromoMetrics {
    PromoMetrics {
        candidate_expectancy: Decimal::from(candidate),
        current_expectancy: Decimal::from(current),
        candidate_drawdown: Decimal::from(20),
        current_drawdown: Decimal::from(20),
        account_equity: Decimal::from(1_000),
        calibration_delta: 0.0,
        selectivity_delta: 0.0,
        edge_thesis_edit: false,
        shifted_window_win: false,
    }
}

#[test]
fn promote_on_better_expectancy() {
    assert_eq!(promote(2, 1, &metrics(4, 1)), PromoteDecision::Promote);
}

#[test]
fn discard_on_worse_expectancy() {
    assert_eq!(promote(2, 1, &metrics(1, 10)), PromoteDecision::Discard);
}

#[test]
fn edge_thesis_shift_window_required() {
    let mut m = metrics(4, 1);
    m.edge_thesis_edit = true;
    m.shifted_window_win = false;
    assert_eq!(promote(2, 1, &m), PromoteDecision::Discard);

    m.shifted_window_win = true;
    assert_eq!(promote(2, 1, &m), PromoteDecision::Promote);
}

/// A live book that never traded has a zero drawdown, and any trade at all
/// is then "worse" than nothing. The gate must still be able to promote a
/// candidate that trades.
#[test]
fn a_candidate_can_be_promoted_over_an_inactive_live_book() {
    let mut m = metrics(4, 0);
    m.candidate_drawdown = Decimal::new(5, 2);
    m.current_drawdown = Decimal::ZERO;
    assert_eq!(promote(2, 1, &m), PromoteDecision::Promote);
}

/// A candidate that risks more than a quarter of the account is refused.
#[test]
fn a_much_worse_drawdown_is_still_discarded() {
    let mut m = metrics(4, 0);
    m.candidate_drawdown = Decimal::from(500);
    m.current_drawdown = Decimal::new(5, 2);
    assert_eq!(promote(2, 1, &m), PromoteDecision::Discard);
}

#[test]
fn inactive_version_stored() {
    let memory = Memory::in_memory().unwrap();
    memory
        .save_playbook_version(&Playbook {
            version: 1,
            body: "## edge_thesis\nv1\n## risk_model\nx\n## selection\nx\n## invalidation\nx\n## tool_preferences\nx\n".into(),
            reason: "start".into(),
            created: 0,
            active: true,
        })
        .unwrap();

    let version = propose_playbook_edit(&memory, "## edge_thesis\nv2\n## risk_model\nx\n## selection\nx\n## invalidation\nx\n## tool_preferences\nx\n", "better", &["trade-1".into()]).unwrap();
    assert_eq!(version, 2);

    let current = memory.current_playbook().unwrap();
    assert_eq!(current.version, 1, "proposal must not activate");

    let versions = memory.playbook_versions().unwrap();
    assert_eq!(versions.len(), 2);
    assert!(!versions[1].active);
}

#[test]
fn shadow_replay_realises_pnl_without_executing() {
    use autobees::agent::evolution::shadow_run;
    use autobees::agent::types::{Action, EdgeClass, FloorDecision, QueenIntent, Side};
    use std::collections::HashMap;

    let open = QueenIntent {
        action: Action::Open,
        coin: Some("BTCUSDT".into()),
        side: Some(Side::Long),
        size_usd: Some(Decimal::from(100)),
        leverage: Some(1.0),
        stop_px: None,
        take_profit_px: None,
        edge_class: EdgeClass::Funding,
        thesis: "t".into(),
        invalidation: "i".into(),
        confidence: 0.5,
        evidence: Vec::new(),
        floor_decision: FloorDecision::Admit,
        floor_reason: String::new(),
        stop_distance_pct: None,
        target_multiple: None,
    };
    let close = QueenIntent {
        action: Action::Close,
        size_usd: Some(Decimal::from(110)),
        side: Some(Side::Long),
        ..open.clone()
    };
    let marks = vec![
        HashMap::from([("BTCUSDT".to_string(), Decimal::from(100))]),
        HashMap::from([("BTCUSDT".to_string(), Decimal::from(110))]),
    ];

    let result = shadow_run(2, 2, &[open, close], &marks, Decimal::from(1_000));
    assert_eq!(result.trades, 2);
    assert_eq!(result.pnl, Decimal::from(10));
    assert_eq!(result.ending_equity, Decimal::from(1_010));
}

#[test]
fn build_promo_metrics_prefers_higher_pnl() {
    let live = ShadowResult {
        version: 1,
        trades: 1,
        starting_equity: Decimal::from(1_000),
        ending_equity: Decimal::from(1_010),
        pnl: Decimal::from(10),
        max_drawdown: Decimal::from(5),
        intended: Vec::new(),
        edge_pnl: HashMap::new(),
        edge_exits: HashMap::new(),
    };
    let cand = ShadowResult {
        version: 2,
        trades: 1,
        starting_equity: Decimal::from(1_000),
        ending_equity: Decimal::from(1_030),
        pnl: Decimal::from(30),
        max_drawdown: Decimal::from(5),
        intended: Vec::new(),
        edge_pnl: HashMap::new(),
        edge_exits: HashMap::new(),
    };

    let m = build_promo_metrics(&live, &cand);
    assert!(m.shifted_window_win);
    assert!(m.candidate_expectancy > m.current_expectancy);
    assert_eq!(m.candidate_expectancy, Decimal::from(30));
}

#[test]
fn shadow_window_is_full_and_evaluates() {
    let open = QueenIntent {
        action: Action::Open,
        coin: Some("BTCUSDT".into()),
        side: Some(Side::Long),
        size_usd: Some(Decimal::from(100)),
        leverage: Some(1.0),
        stop_px: None,
        take_profit_px: None,
        edge_class: EdgeClass::Funding,
        thesis: "t".into(),
        invalidation: "i".into(),
        confidence: 0.5,
        evidence: Vec::new(),
        floor_decision: FloorDecision::Admit,
        floor_reason: String::new(),
        stop_distance_pct: None,
        target_multiple: None,
    };
    let close = QueenIntent {
        action: Action::Close,
        size_usd: Some(Decimal::from(110)),
        ..open.clone()
    };
    let mut window = ShadowWindow::new(2, "candidate body", 2);
    assert!(!window.is_full());

    window.record(
        &QueenDecision {
            reviewed: Vec::new(),
            actions: vec![open.clone()],
            rationale: "open".into(),
        },
        &QueenDecision {
            reviewed: Vec::new(),
            actions: vec![open.clone()],
            rationale: "open".into(),
        },
        &HashMap::from([("BTCUSDT".to_string(), Decimal::from(100))]),
    );
    window.record(
        &QueenDecision {
            reviewed: Vec::new(),
            actions: vec![close.clone()],
            rationale: "close".into(),
        },
        &QueenDecision {
            reviewed: Vec::new(),
            actions: vec![close],
            rationale: "close".into(),
        },
        &HashMap::from([("BTCUSDT".to_string(), Decimal::from(110))]),
    );

    assert!(window.is_full());
    let (live, cand) = window.evaluate(Decimal::from(1_000));
    assert_eq!(live.pnl, Decimal::from(10));
    assert_eq!(cand.pnl, Decimal::from(10));
    assert_eq!(live.trades, 2);
}

#[test]
fn cadence_fires_every_n_closed_trades() {
    use autobees::agent::evolution::cadence_due;
    assert!(!cadence_due(0, 50, 0));
    assert!(!cadence_due(49, 50, 0));
    assert!(cadence_due(50, 50, 0));
    assert!(cadence_due(100, 50, 0));
    assert!(!cadence_due(10, 0, 0));
}

/// A Queen that trades rarely must still reach the evolution path. Gating it
/// behind a large multiple of the cadence left the playbook unwritten for the
/// whole life of the account.
#[test]
fn cadence_opens_once_the_minimum_is_met() {
    use autobees::agent::evolution::cadence_due;
    // 10 closed trades, cadence every 50: the multiple never arrives.
    assert!(!cadence_due(10, 50, 0));
    // With a minimum in place the path opens.
    assert!(cadence_due(10, 50, 10));
    assert!(!cadence_due(9, 50, 10));
}

#[test]
fn cadence_opens_at_the_minimum_then_every_period() {
    use autobees::agent::evolution::cadence_due;
    assert!(cadence_due(5, 50, 5), "the path opens at the minimum");
    assert!(!cadence_due(8, 50, 5), "eight trades is not a cadence");
    assert!(!cadence_due(54, 50, 5));
    assert!(cadence_due(55, 50, 5), "then once every 50 trades after it");
    assert!(cadence_due(105, 50, 5));
}

#[test]
fn supersede_due_when_degraded() {
    assert!(supersede_due(0.4, 0.35, 10, 5));
}

/// A Brier score over a handful of samples is noise, so the degradation must
/// rest on enough samples to mean something.
#[test]
fn supersede_needs_enough_samples() {
    assert!(!supersede_due(0.4, 0.35, 2, 5));
    assert!(supersede_due(0.4, 0.35, 5, 5));
}

#[test]
fn supersede_not_due_when_calibrated() {
    assert!(!supersede_due(0.1, 0.35, 10, 5));
}

#[test]
fn evolution_opens_on_cadence_even_when_calibrated() {
    use autobees::agent::evolution::evolution_due;
    assert!(evolution_due(5, 0.10, 50, 5, 0.35, 7, 5));
}

#[test]
fn evolution_opens_on_degradation_before_the_cadence_minimum() {
    use autobees::agent::evolution::evolution_due;
    assert!(evolution_due(4, 0.40, 50, 5, 0.35, 5, 5));
}

#[test]
fn evolution_stays_shut_when_neither_trigger_fires() {
    use autobees::agent::evolution::evolution_due;
    assert!(!evolution_due(4, 0.10, 50, 5, 0.35, 7, 5));
}

/// The live path refuses an `add` on a coin that is not held. The replay must
/// refuse it too, or a candidate is scored on trades live would never place.
#[test]
fn shadow_replay_refuses_an_add_with_no_position() {
    use autobees::agent::evolution::shadow_run;
    use autobees::agent::types::{Action, EdgeClass, FloorDecision, QueenIntent, Side};
    use std::collections::HashMap;

    let add = QueenIntent {
        action: Action::Add,
        coin: Some("ETHUSDT".into()),
        side: Some(Side::Long),
        size_usd: Some(Decimal::from(100)),
        leverage: Some(1.0),
        stop_px: None,
        take_profit_px: None,
        edge_class: EdgeClass::Funding,
        thesis: "t".into(),
        invalidation: "i".into(),
        confidence: 0.5,
        evidence: Vec::new(),
        floor_decision: FloorDecision::Admit,
        floor_reason: String::new(),
        stop_distance_pct: None,
        target_multiple: None,
    };
    let marks = vec![HashMap::from([("ETHUSDT".to_string(), Decimal::from(100))])];

    let result = shadow_run(2, 1, &[add], &marks, Decimal::from(1_000));
    assert_eq!(
        result.trades, 0,
        "an add with nothing to add to is not a trade"
    );
    assert_eq!(result.ending_equity, Decimal::from(1_000));
}

/// An add to a position the replay already holds is still a trade.
#[test]
fn shadow_replay_counts_an_add_to_a_held_position() {
    use autobees::agent::evolution::shadow_run;
    use autobees::agent::types::{Action, EdgeClass, FloorDecision, QueenIntent, Side};
    use std::collections::HashMap;

    let open = QueenIntent {
        action: Action::Open,
        coin: Some("BTCUSDT".into()),
        side: Some(Side::Long),
        size_usd: Some(Decimal::from(100)),
        leverage: Some(1.0),
        stop_px: None,
        take_profit_px: None,
        edge_class: EdgeClass::Funding,
        thesis: "t".into(),
        invalidation: "i".into(),
        confidence: 0.5,
        evidence: Vec::new(),
        floor_decision: FloorDecision::Admit,
        floor_reason: String::new(),
        stop_distance_pct: None,
        target_multiple: None,
    };
    let add = QueenIntent {
        action: Action::Add,
        ..open.clone()
    };
    let marks = vec![
        HashMap::from([("BTCUSDT".to_string(), Decimal::from(100))]),
        HashMap::from([("BTCUSDT".to_string(), Decimal::from(100))]),
    ];

    let result = shadow_run(2, 2, &[open, add], &marks, Decimal::from(1_000));
    assert_eq!(result.trades, 2);
    assert_eq!(result.ending_equity, Decimal::from(1_000));
}

fn book(pnl: i64, trades: usize, edges: &[(EdgeClass, i64)]) -> ShadowResult {
    let mut result = ShadowResult {
        pnl: Decimal::from(pnl),
        trades,
        ..Default::default()
    };
    for (edge, pnl) in edges {
        result.edge_pnl.insert(*edge, Decimal::from(*pnl));
        result.edge_exits.insert(*edge, 1);
    }
    result
}

#[test]
fn shadow_replay_attributes_pnl_to_the_edge_that_earned_it() {
    let open = QueenIntent {
        action: Action::Open,
        coin: Some("BTCUSDT".into()),
        side: Some(Side::Long),
        size_usd: Some(Decimal::from(100)),
        leverage: Some(1.0),
        stop_px: None,
        take_profit_px: None,
        edge_class: EdgeClass::Trend,
        thesis: "t".into(),
        invalidation: "i".into(),
        confidence: 0.5,
        evidence: Vec::new(),
        floor_decision: FloorDecision::Admit,
        floor_reason: String::new(),
        stop_distance_pct: None,
        target_multiple: None,
    };
    let close = QueenIntent {
        action: Action::Close,
        size_usd: Some(Decimal::from(110)),
        ..open.clone()
    };
    let mut window = ShadowWindow::new(9, "candidate body", 2);
    window.record(
        &QueenDecision {
            reviewed: Vec::new(),
            actions: vec![open.clone()],
            rationale: "open".into(),
        },
        &QueenDecision {
            reviewed: Vec::new(),
            actions: vec![open.clone()],
            rationale: "open".into(),
        },
        &HashMap::from([("BTCUSDT".to_string(), Decimal::from(100))]),
    );
    window.record(
        &QueenDecision {
            reviewed: Vec::new(),
            actions: vec![close.clone()],
            rationale: "close".into(),
        },
        &QueenDecision {
            reviewed: Vec::new(),
            actions: vec![close],
            rationale: "close".into(),
        },
        &HashMap::from([("BTCUSDT".to_string(), Decimal::from(110))]),
    );

    let (live, _cand) = window.evaluate(Decimal::from(1_000));
    // One edge class in the book, so its attributed PnL is the whole book's.
    assert_eq!(
        live.edge_pnl.get(&EdgeClass::Trend).copied(),
        Some(live.pnl)
    );
    assert!(live.pnl > Decimal::ZERO);
    let total: Decimal = live.edge_pnl.values().sum();
    assert_eq!(
        total, live.pnl,
        "attribution must account for the whole book"
    );
}

#[test]
fn dropping_a_losing_edge_is_an_edge_thesis_edit() {
    let live = book(-10, 2, &[(EdgeClass::Trend, -10)]);
    let cand = book(-1, 1, &[(EdgeClass::Funding, -1)]);
    let metrics = build_promo_metrics(&live, &cand);
    assert!(metrics.edge_thesis_edit);
    assert!(metrics.shifted_window_win);
    assert_eq!(promote(2, 1, &metrics), PromoteDecision::Promote);
}

#[test]
fn an_edge_thesis_edit_alone_does_not_promote() {
    // The candidate has the better expectancy per trade, but it won less
    // money over the shifted window. Dropping the losing edge is a claim, and
    // the gate refuses a claim the window did not pay for.
    let live = book(10, 10, &[(EdgeClass::Trend, -30), (EdgeClass::Funding, 40)]);
    let cand = book(5, 1, &[(EdgeClass::Funding, 5)]);
    let metrics = build_promo_metrics(&live, &cand);
    assert!(metrics.edge_thesis_edit);
    assert!(!metrics.shifted_window_win);
    assert_eq!(promote(2, 1, &metrics), PromoteDecision::Discard);
}

#[test]
fn keeping_a_losing_edge_is_not_an_edit() {
    let live = book(-10, 2, &[(EdgeClass::Trend, -10)]);
    let cand = book(5, 1, &[(EdgeClass::Trend, 5)]);
    assert!(!build_promo_metrics(&live, &cand).edge_thesis_edit);
}

#[test]
fn fee_only_edge_opens_are_not_a_losing_edge_to_drop() {
    // The class opened, paid its fee, and never closed. Its net is negative,
    // but that is a cost of doing business, not evidence the thesis failed.
    let mut live = book(0, 0, &[]);
    live.edge_pnl.insert(EdgeClass::Trend, Decimal::new(-4, 2));
    live.edge_exits.insert(EdgeClass::Trend, 0);
    let cand = book(1, 1, &[(EdgeClass::Funding, 1)]);
    assert!(!build_promo_metrics(&live, &cand).edge_thesis_edit);
}

#[test]
fn open_positions_leave_attribution_realised_only() {
    use autobees::agent::evolution::shadow_run_with_fees;
    let open = QueenIntent {
        action: Action::Open,
        coin: Some("BTCUSDT".into()),
        side: Some(Side::Long),
        size_usd: Some(Decimal::from(100)),
        leverage: Some(1.0),
        stop_px: None,
        take_profit_px: None,
        edge_class: EdgeClass::Trend,
        thesis: "t".into(),
        invalidation: "i".into(),
        confidence: 0.5,
        evidence: Vec::new(),
        floor_decision: FloorDecision::Admit,
        floor_reason: String::new(),
        stop_distance_pct: None,
        target_multiple: None,
    };
    let marks = vec![
        HashMap::from([("BTCUSDT".to_string(), Decimal::from(100))]),
        HashMap::from([("BTCUSDT".to_string(), Decimal::from(110))]),
    ];
    let result = shadow_run_with_fees(
        1,
        1,
        &[open],
        &marks,
        Decimal::from(1_000),
        Decimal::from(4),
    );
    // The book gains the mark move; nothing was realised, so attribution
    // records the entry fee alone. This is the documented contract.
    assert_eq!(
        result.edge_pnl.get(&EdgeClass::Trend).copied(),
        Some(Decimal::new(-4, 2))
    );
    assert_eq!(result.pnl, Decimal::from(10) - Decimal::new(4, 2));
}

// ---------------------------------------------------------------------------
// The replay obeys the book rules the live path obeys: a stop closes the
// position, a trim is sized at the mark, and every booked fill counts.
// ---------------------------------------------------------------------------

fn intent_at(action: Action, coin: &str, size: Option<i64>) -> QueenIntent {
    QueenIntent {
        action,
        coin: Some(coin.into()),
        side: Some(Side::Long),
        size_usd: size.map(Decimal::from),
        leverage: Some(1.0),
        stop_px: None,
        take_profit_px: None,
        edge_class: EdgeClass::Trend,
        thesis: "t".into(),
        invalidation: "i".into(),
        confidence: 0.5,
        evidence: Vec::new(),
        floor_decision: FloorDecision::Admit,
        floor_reason: String::new(),
        stop_distance_pct: None,
        target_multiple: None,
    }
}

fn step(mark: i64) -> HashMap<String, Decimal> {
    HashMap::from([("BTCUSDT".to_string(), Decimal::from(mark))])
}

#[test]
fn the_replay_closes_a_position_at_its_stop() {
    use autobees::agent::evolution::shadow_run;

    let mut open = intent_at(Action::Open, "BTCUSDT", Some(1_000));
    open.stop_px = Some(Decimal::from(90));
    let hold = intent_at(Action::Hold, "BTCUSDT", None);
    let marks = vec![step(100), step(89)];

    let result = shadow_run(1, 2, &[open, hold], &marks, Decimal::from(1_000));

    // 10 units opened at 100 and stopped at 89: -110 realised, no fee.
    assert_eq!(result.pnl, Decimal::from(-110), "the stop caps the loss");
    assert_eq!(result.ending_equity, Decimal::from(890));
    assert_eq!(result.max_drawdown, Decimal::from(110));
    // The open and the stop close are two fills; the hold is not one.
    assert_eq!(result.trades, 2);
}

#[test]
fn the_replay_books_nothing_when_the_stop_is_not_breached() {
    use autobees::agent::evolution::shadow_run;

    let mut open = intent_at(Action::Open, "BTCUSDT", Some(1_000));
    open.stop_px = Some(Decimal::from(90));
    let hold = intent_at(Action::Hold, "BTCUSDT", None);
    let marks = vec![step(100), step(95)];

    let result = shadow_run(1, 2, &[open, hold], &marks, Decimal::from(1_000));

    assert_eq!(result.trades, 1, "only the open filled");
    assert_eq!(
        result.ending_equity,
        Decimal::from(950),
        "the position is open"
    );
}

#[test]
fn the_replay_sizes_a_trim_at_the_mark() {
    use autobees::agent::evolution::shadow_run;

    let open = intent_at(Action::Open, "BTCUSDT", Some(1_000));
    // 500 of quote at a mark of 50 is the whole 10-unit position, not half.
    let trim = intent_at(Action::Trim, "BTCUSDT", Some(500));
    let hold = intent_at(Action::Hold, "BTCUSDT", None);
    let marks = vec![step(100), step(50), step(40)];

    let result = shadow_run(1, 3, &[open, trim, hold], &marks, Decimal::from(1_000));

    // Trimmed at the mark the book is flat, so the move to 40 costs nothing.
    // Sizing at the entry would leave five units and end at 450.
    assert_eq!(result.ending_equity, Decimal::from(500));
    assert_eq!(result.trades, 2);
}

#[test]
fn a_stop_close_is_attributed_to_the_edge_that_opened_it() {
    use autobees::agent::evolution::shadow_run;

    let mut open = intent_at(Action::Open, "BTCUSDT", Some(1_000));
    open.stop_px = Some(Decimal::from(90));
    let hold = intent_at(Action::Hold, "BTCUSDT", None);
    let marks = vec![step(100), step(89)];

    let result = shadow_run(1, 2, &[open, hold], &marks, Decimal::from(1_000));

    assert_eq!(
        result.edge_pnl.get(&EdgeClass::Trend).copied(),
        Some(Decimal::from(-110)),
        "a stop close realises against the entry's declared edge"
    );
    assert_eq!(result.edge_exits.get(&EdgeClass::Trend).copied(), Some(1));
}

#[test]
fn a_seeded_window_books_the_close_of_a_position_it_started_with() {
    use autobees::agent::evolution::ShadowWindow;
    use autobees::ledger::{Ledger, Position};

    let mut start = Ledger {
        cash: Decimal::from(1_000),
        ..Ledger::default()
    };
    start.positions.insert(
        "BTCUSDT".into(),
        Position {
            symbol: "BTCUSDT".into(),
            side: Side::Long,
            qty: Decimal::from(10),
            entry: Decimal::from(100),
            leverage: 1.0,
            stop_px: Some(Decimal::from(90)),
            take_profit_px: None,
        },
    );
    start.reindex_margin();

    let close = intent_at(Action::Close, "BTCUSDT", None);
    let hold = intent_at(Action::Hold, "BTCUSDT", None);
    let mut window = ShadowWindow::new(1, "body", 2).seeded_with(&start, 0);
    window.record(
        &QueenDecision {
            reviewed: Vec::new(),
            actions: vec![close],
            rationale: "close".into(),
        },
        &QueenDecision {
            reviewed: Vec::new(),
            actions: vec![hold.clone()],
            rationale: "hold".into(),
        },
        &step(110),
    );
    window.record(
        &QueenDecision {
            reviewed: Vec::new(),
            actions: vec![hold.clone()],
            rationale: "hold".into(),
        },
        &QueenDecision {
            reviewed: Vec::new(),
            actions: vec![hold],
            rationale: "hold".into(),
        },
        &step(100),
    );

    let (live, cand) = window.evaluate(Decimal::from(1_000));
    // The position started the window, so the close realises +100 in both
    // books. A replay that starts flat skips it and reports zero.
    assert_eq!(live.pnl, Decimal::from(100), "the seeded close books");
    assert_eq!(cand.pnl, Decimal::from(0), "the candidate held");
}

#[test]
fn a_window_from_before_the_rules_changed_is_not_current() {
    use autobees::agent::evolution::ShadowWindow;

    assert!(
        !ShadowWindow::default().is_current_fidelity(),
        "a window written before the stamp has no fidelity"
    );
    assert!(
        ShadowWindow::new(1, "body", 5).is_current_fidelity(),
        "a new window is current"
    );
}

#[test]
fn the_replay_vetoes_the_close_the_live_floor_vetoes() {
    use autobees::agent::evolution::ShadowWindow;

    let mut open = intent_at(Action::Open, "BTCUSDT", Some(1_000));
    open.stop_px = Some(Decimal::from(90));
    let close = intent_at(Action::Close, "BTCUSDT", None);
    let hold = intent_at(Action::Hold, "BTCUSDT", None);

    let small_profit = HashMap::from([("BTCUSDT".to_string(), Decimal::new(1002, 1))]);
    let mut window = ShadowWindow::new(1, "body", 2).with_floor(1.0, 8);
    window.record(
        &QueenDecision {
            reviewed: Vec::new(),
            actions: vec![open],
            rationale: "open".into(),
        },
        &QueenDecision {
            reviewed: Vec::new(),
            actions: vec![hold.clone()],
            rationale: "hold".into(),
        },
        &step(100),
    );
    window.record(
        &QueenDecision {
            reviewed: Vec::new(),
            actions: vec![close],
            rationale: "exit".into(),
        },
        &QueenDecision {
            reviewed: Vec::new(),
            actions: vec![hold],
            rationale: "hold".into(),
        },
        &small_profit.clone(),
    );

    let (live, _cand) = window.evaluate(Decimal::from(1_000));
    // The close would realise +0.02R, below the 1R floor, so it is not
    // booked: the position is still open and the book holds one fill.
    assert_eq!(live.trades, 1, "the floor refused the close");
    assert_eq!(live.pnl, Decimal::from(2), "the position is still open");
}

#[test]
fn a_seeded_book_with_no_cash_is_not_repriced_to_the_start_cash() {
    use autobees::agent::evolution::ShadowWindow;
    use autobees::ledger::{Ledger, Position};

    // A live book can genuinely hold no realised cash while it holds a
    // position. Repricing it to the configured start cash would compute the
    // window on a book that does not exist.
    let mut start = Ledger::default();
    start.positions.insert(
        "BTCUSDT".into(),
        Position {
            symbol: "BTCUSDT".into(),
            side: Side::Long,
            qty: Decimal::from(10),
            entry: Decimal::from(100),
            leverage: 1.0,
            stop_px: None,
            take_profit_px: None,
        },
    );
    let window = ShadowWindow::new(1, "body", 1).seeded_with(&start, 1);

    let (live, _cand) = window.evaluate(Decimal::from(1_000));
    assert_eq!(live.starting_equity, Decimal::ZERO, "the seed is the book");
}

#[test]
fn a_stop_on_a_position_that_is_not_a_lot_multiple_still_clears_it() {
    use autobees::agent::evolution::ShadowWindow;
    use autobees::ledger::{Ledger, Position};

    let mut start = Ledger {
        cash: Decimal::from(1_000),
        ..Ledger::default()
    };
    start.positions.insert(
        "BTCUSDT".into(),
        Position {
            symbol: "BTCUSDT".into(),
            side: Side::Long,
            qty: Decimal::from(10),
            entry: Decimal::from(100),
            leverage: 1.0,
            stop_px: Some(Decimal::from(95)),
            take_profit_px: None,
        },
    );
    start.reindex_margin();

    let hold = intent_at(Action::Hold, "BTCUSDT", None);
    let mut window = ShadowWindow::new(1, "body", 1)
        .with_lot_sizes(HashMap::from([("BTCUSDT".to_string(), Decimal::new(3, 1))]))
        .seeded_with(&start, 1);
    window.record(
        &QueenDecision {
            reviewed: Vec::new(),
            actions: vec![hold.clone()],
            rationale: "hold".into(),
        },
        &QueenDecision {
            reviewed: Vec::new(),
            actions: vec![hold],
            rationale: "hold".into(),
        },
        &step(94),
    );

    let (live, _cand) = window.evaluate(Decimal::from(1_000));
    // The close is the whole position: flooring it to the lot would leave
    // dust that the next decision stops again.
    assert_eq!(live.trades, 1, "one stop close, not two");
    assert_eq!(live.pnl, Decimal::from(-60), "the whole position is out");
}

#[test]
fn a_coin_first_traded_inside_the_window_is_stepped_like_paper() {
    use autobees::agent::evolution::ShadowWindow;
    use autobees::agent::validate::VenueView;

    struct LotVenue;
    impl VenueView for LotVenue {
        fn symbol_exists(&self, _symbol: &str) -> bool {
            true
        }
        fn min_notional(&self, _symbol: &str) -> Decimal {
            Decimal::ZERO
        }
        fn bracket_max_leverage(&self, _symbol: &str, _notional: Decimal) -> f64 {
            20.0
        }
        fn lot_size(&self, _symbol: &str) -> Decimal {
            Decimal::new(1, 3)
        }
        fn tick_size(&self, _symbol: &str) -> Decimal {
            Decimal::ZERO
        }
        fn position_qty(&self, _symbol: &str) -> Decimal {
            Decimal::ZERO
        }
        fn position_mark(&self, _symbol: &str) -> Decimal {
            Decimal::ZERO
        }
        fn position_side(&self, _symbol: &str) -> Option<Side> {
            None
        }
    }

    let open = intent_at(Action::Open, "BTCUSDT", Some(6));
    let mut window = ShadowWindow::new(1, "body", 1);
    // The symbol is not in the watchlist and was not held when the window
    // opened, so its step has to be learned when the Queen names it.
    window.learn_lots(&LotVenue, &["BTCUSDT".to_string()]);
    window.record(
        &QueenDecision {
            reviewed: Vec::new(),
            actions: vec![open],
            rationale: "open".into(),
        },
        &QueenDecision {
            reviewed: Vec::new(),
            actions: vec![],
            rationale: "hold".into(),
        },
        &step(100_000),
    );

    let (live, _cand) = window.evaluate(Decimal::from(1_000));
    // 6 quote at 100k is 0.00006 BTC: below the venue's 0.001 step, so paper
    // refuses it and the replay must too.
    assert_eq!(live.trades, 0, "the stepped fill is refused");
}

#[test]
fn a_stop_on_a_seeded_position_keeps_the_edge_that_opened_it() {
    use autobees::agent::evolution::ShadowWindow;
    use autobees::ledger::{Ledger, Position};

    let mut start = Ledger {
        cash: Decimal::from(1_000),
        ..Ledger::default()
    };
    start.positions.insert(
        "BTCUSDT".into(),
        Position {
            symbol: "BTCUSDT".into(),
            side: Side::Long,
            qty: Decimal::from(10),
            entry: Decimal::from(100),
            leverage: 1.0,
            stop_px: Some(Decimal::from(95)),
            take_profit_px: None,
        },
    );
    start.reindex_margin();

    let hold = intent_at(Action::Hold, "BTCUSDT", None);
    let mut window = ShadowWindow::new(1, "body", 1)
        .with_start_edges(HashMap::from([("BTCUSDT".to_string(), EdgeClass::Funding)]))
        .seeded_with(&start, 1);
    window.record(
        &QueenDecision {
            reviewed: Vec::new(),
            actions: vec![hold.clone()],
            rationale: "hold".into(),
        },
        &QueenDecision {
            reviewed: Vec::new(),
            actions: vec![hold],
            rationale: "hold".into(),
        },
        &step(94),
    );

    let (live, _cand) = window.evaluate(Decimal::from(1_000));
    // The position was opened before the window under `funding`, so its stop
    // is a funding loss, not an unexplained one.
    assert_eq!(
        live.edge_pnl.get(&EdgeClass::Funding).copied(),
        Some(Decimal::from(-60))
    );
    assert!(!live.edge_pnl.contains_key(&EdgeClass::Other));
}
