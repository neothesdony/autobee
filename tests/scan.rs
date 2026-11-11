use autobees::agent::scan::{ScanRow, shortlist, universe};
use rust_decimal::Decimal;

fn row(coin: &str, score: f64) -> ScanRow {
    ScanRow {
        coin: coin.into(),
        score,
        range_pos_1h: None,
        hl_run: 0,
        volume_ratio: 0.0,
        rsi_1h: None,
    }
}

#[test]
fn the_shortlist_ranks_by_the_documented_score() {
    let rows = vec![row("A", 2.0), row("B", 1.0)];
    assert_eq!(shortlist(&rows, 1), vec!["A"]);
    assert_eq!(shortlist(&rows, 10).len(), 2);
}

#[test]
fn ties_break_on_symbol() {
    let rows = vec![row("B", 1.0), row("A", 1.0)];
    assert_eq!(shortlist(&rows, 2), vec!["A", "B"]);
}

#[test]
fn an_empty_shortlist_is_empty() {
    assert!(shortlist(&[], 3).is_empty(), "an empty universe scores nothing");
}

#[test]
fn the_universe_is_the_watchlist_and_the_book_plus_a_capped_ranked_list() {
    let watchlist = vec!["BTCUSDT".to_string()];
    let held = vec!["SOLUSDT".to_string()];
    let ranked = vec![
        ("BTCUSDT".to_string(), Decimal::from(900)),
        ("XRPUSDT".to_string(), Decimal::from(800)),
        ("DOGEUSDT".to_string(), Decimal::from(700)),
    ];

    let closed = universe(&watchlist, &held, &ranked, 0);
    assert_eq!(closed, vec!["BTCUSDT", "SOLUSDT"]);

    // The cap counts the most-traded names considered; duplicates with the
    // watchlist are not added twice.
    let opened = universe(&watchlist, &held, &ranked, 2);
    assert_eq!(opened, vec!["BTCUSDT", "SOLUSDT", "XRPUSDT"]);

    let wider = universe(&watchlist, &held, &ranked, 3);
    assert_eq!(
        wider,
        vec!["BTCUSDT", "SOLUSDT", "XRPUSDT", "DOGEUSDT"]
    );
}
