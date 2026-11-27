//! The per-coin recommendation: one side per sensed coin, and no judgement for
//! an answer the question never offered.

use std::collections::HashMap;

use autobees::agent::labels;
use autobees::agent::perception::{ChoiceOutcome, FakeJudge, perceive_coin};
use autobees::agent::perception_state::{PerceptionState, build_state};
use autobees::agent::playbook_review::TapeRow;
use autobees::exchange::types::Side;
use rust_decimal::Decimal;

fn tape_row(coin: &str) -> TapeRow {
    TapeRow {
        coin: coin.into(),
        last_completed_1h_close: 100.5,
        rsi_1h: Some(55.0),
        vs_ema_1h_pct: Some(0.4),
        slope_1h_pct: Some(0.1),
        range_1h: Some(0.6),
        vs_ema_15m_pct: Some(0.1),
        higher_lows_15m: 1,
        volume_ratio_15m: 1.2,
        volume_ratio_bars: 10,
        rsi_15m: Some(58.0),
        atr_15m_pct: Some(0.4),
        rsi_5m: Some(57.0),
        vs_ema_5m_pct: Some(0.2),
        volume_ratio_5m: 1.1,
        atr_5m_pct: Some(0.3),
        rsi_1m: Some(56.0),
        vs_ema_1m_pct: Some(0.1),
        volume_ratio_1m: 1.0,
        funding: Some(0.0001),
    }
}

fn state() -> PerceptionState {
    let marks = HashMap::from([
        ("BTCUSDT".to_string(), Decimal::from(100)),
        ("XRPUSDT".to_string(), Decimal::from(1)),
    ]);
    build_state(
        Decimal::from(2_800),
        Decimal::from(2_700),
        &[],
        &marks,
        vec![tape_row("BTCUSDT"), tape_row("XRPUSDT")],
        &[],
        0,
    )
}

fn judge_saying(label: &str) -> FakeJudge {
    FakeJudge {
        choice: Some(ChoiceOutcome {
            label: label.into(),
            confidence: 0.8,
            probabilities: HashMap::from([(label.into(), 0.8)]),
        }),
        ..Default::default()
    }
}

#[test]
fn the_judge_is_asked_for_a_side_not_an_opportunity() {
    let question = labels::recommendation_question();
    let criteria = question["criteria"].as_object().expect("criteria");
    assert_eq!(criteria.len(), 3);
    for label in ["LONG", "SHORT", "HOLD"] {
        assert!(criteria.contains_key(label), "{label} missing");
        assert!(
            criteria[label].as_str().is_some_and(|d| !d.is_empty()),
            "labels must be described"
        );
    }
}

#[tokio::test]
async fn a_side_per_coin_reaches_the_card() {
    let state = state().for_coin("XRPUSDT");
    let rec = perceive_coin(&judge_saying("SHORT"), &state, 0.6)
        .await
        .expect("a reading");
    assert_eq!(rec.coin, "XRPUSDT");
    assert_eq!(rec.side, Some(Side::Short));
    assert!(!rec.is_hold(0.6));
}

#[tokio::test]
async fn a_hold_is_a_side_of_none() {
    let state = state().for_coin("BTCUSDT");
    let rec = perceive_coin(&judge_saying("HOLD"), &state, 0.6)
        .await
        .expect("a reading");
    assert_eq!(rec.side, None);
    assert!(rec.is_hold(0.6));
}

#[tokio::test]
async fn an_unknown_label_is_no_judgement() {
    let state = state().for_coin("XRPUSDT");
    assert!(
        perceive_coin(&judge_saying("KEEP"), &state, 0.6)
            .await
            .is_none()
    );
}

#[test]
fn for_coin_keeps_only_this_coins_row_and_mark() {
    let one = state().for_coin("XRPUSDT");
    assert_eq!(one.tape.len(), 1);
    assert_eq!(one.tape[0].coin, "XRPUSDT");
    assert_eq!(one.marks.len(), 1);
    assert!(one.marks.contains_key("XRPUSDT"));
    assert!(
        !one.to_json().contains("BTCUSDT"),
        "the other coin must not leak into the state: {}",
        one.to_json()
    );
    // The account is the same book, whichever coin is being judged.
    assert_eq!(
        one.account.as_ref().map(|a| &a.equity),
        state().account.as_ref().map(|a| &a.equity)
    );
}
