use autobees::agent::scan::{ScanRow, shortlist};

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
