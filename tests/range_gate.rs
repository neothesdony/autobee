mod common;

use autobees::agent::sizing::{missing_range_veto, range_reading};
use common::memos::{news_memo, structure_memo};

#[test]
fn a_short_without_a_range_reading_is_refused() {
    let memos = vec![
        structure_memo("XRPUSDT", -1.0, 0.0),
        news_memo("XRPUSDT", -1.0),
    ];
    assert_eq!(range_reading("XRPUSDT", &memos), None);
    assert!(missing_range_veto(&memos, "XRPUSDT", true));
    assert!(!missing_range_veto(&memos, "XRPUSDT", false));
}

#[test]
fn a_range_reading_is_found_and_is_not_a_missing_veto() {
    let mut memo = structure_memo("XRPUSDT", -1.0, 0.0);
    memo.name = "structure-1h".into();
    memo.numbers.insert("range_pos_1h".into(), 0.35);
    assert!(!missing_range_veto(&[memo], "XRPUSDT", true));
}

#[test]
fn a_non_finite_range_reading_does_not_count() {
    let mut memo = structure_memo("XRPUSDT", -1.0, 0.0);
    memo.name = "structure-1h".into();
    memo.numbers.insert("range_pos_1h".into(), f64::NAN);
    assert!(missing_range_veto(&[memo], "XRPUSDT", true));
}

#[test]
fn a_worker_range_cannot_satisfy_the_gate() {
    let worker = common::memos::structure_memo_with_range("XRPUSDT", -1.0, 0.0, 0.8);
    assert!(missing_range_veto(&[worker], "XRPUSDT", true));
}
