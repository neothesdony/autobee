//! The recommendation card: the code's readings, Laya's side, and the reasons
//! they disagree.

use autobees::agent::metrics::ClassStat;
use autobees::agent::playbook_review::TapeRow;
use autobees::agent::readings::Reading;
use autobees::agent::recommend::{Recommendation, RecommendationCard, build_cards, render};
use autobees::exchange::types::Side;
use rust_decimal::Decimal;

fn memo(name: &str, coin: &str, numbers: &[(&str, f64)]) -> Reading {
    Reading {
        name: name.into(),
        coin: coin.into(),
        numbers: numbers
            .iter()
            .map(|(key, value)| ((*key).to_string(), *value))
            .collect(),
        ..Default::default()
    }
}

fn tape(coin: &str, rsi_1h: f64, range: f64) -> TapeRow {
    TapeRow {
        coin: coin.into(),
        last_completed_1h_close: 75.0,
        rsi_1h: Some(rsi_1h),
        vs_ema_1h_pct: Some(0.3),
        slope_1h_pct: Some(0.1),
        range_1h: Some(range),
        vs_ema_15m_pct: Some(0.1),
        higher_lows_15m: 1,
        volume_ratio_15m: 0.99,
        volume_ratio_bars: 10,
        rsi_15m: Some(57.5),
        atr_15m_pct: Some(0.45),
        rsi_5m: Some(58.0),
        vs_ema_5m_pct: Some(0.2),
        volume_ratio_5m: 1.0,
        atr_5m_pct: Some(0.3),
        rsi_1m: Some(56.0),
        vs_ema_1m_pct: Some(0.1),
        volume_ratio_1m: 1.0,
        funding: Some(-0.0001),
    }
}

fn stat(class: &str, n: u32, wins: u32, avg_r: f64) -> ClassStat {
    ClassStat {
        edge_class: class.into(),
        n,
        wins,
        avg_r: Some(avg_r),
        net: Decimal::ZERO,
    }
}

fn rec(coin: &str, side: Option<Side>, conviction: f64) -> Recommendation {
    Recommendation {
        coin: coin.into(),
        side,
        conviction,
        label: match side {
            Some(Side::Long) => "LONG",
            Some(Side::Short) => "SHORT",
            None => "HOLD",
        }
        .into(),
        answer_confidence: conviction,
        confidence: conviction,
        flags: vec![],
    }
}

/// The 2026-11-18 SOLUSDT shape: the worker said setup +1 (lower half of a
/// 200-bar range), the 50-bar range says 0.83, and the 15m reclaim never
/// confirmed.
fn sol_memos() -> Vec<Reading> {
    vec![
        memo(
            "price-structure",
            "SOLUSDT",
            &[("trend", 1.0), ("setup", 1.0), ("range_pos_1h", 0.8296)],
        ),
        memo(
            "structure-15m",
            "SOLUSDT",
            &[
                ("reclaim", 0.0),
                ("higher_lows", 1.0),
                ("volume_ratio", 0.99),
            ],
        ),
        memo(
            "structure-1h",
            "SOLUSDT",
            &[
                ("lower_lows", 0.0),
                ("breakdown_confirmed", 0.0),
                ("range_pos_1h", 0.8296),
            ],
        ),
        memo(
            "flow",
            "SOLUSDT",
            &[("news_sentiment", 1.0), ("mentions", 3.0)],
        ),
    ]
}

/// The 2026-11-18 XRPUSDT shape: overbought on the 1h, expanding volume on a
/// 15m breakout, two channels for a short.
fn xrp_memos() -> Vec<Reading> {
    vec![
        memo(
            "price-structure",
            "XRPUSDT",
            &[("trend", 0.0), ("setup", -1.0), ("range_pos_1h", 0.8831)],
        ),
        memo(
            "structure-15m",
            "XRPUSDT",
            &[
                ("reclaim", 0.0),
                ("higher_lows", 1.0),
                ("volume_ratio", 2.94),
            ],
        ),
        memo(
            "structure-1h",
            "XRPUSDT",
            &[
                ("lower_lows", 0.0),
                ("breakdown_confirmed", 0.0),
                ("range_pos_1h", 0.8831),
            ],
        ),
        memo(
            "flow",
            "XRPUSDT",
            &[("news_sentiment", -1.0), ("mentions", 17.0)],
        ),
    ]
}

fn sol_card() -> RecommendationCard {
    build_cards(
        &[tape("SOLUSDT", 68.5, 0.8296)],
        &sol_memos(),
        &[stat("trend", 12, 4, -0.40)],
        &[rec("SOLUSDT", None, 0.51)],
        0.35,
    )
    .remove(0)
}

fn xrp_card() -> RecommendationCard {
    build_cards(
        &[tape("XRPUSDT", 77.9, 0.8831)],
        &xrp_memos(),
        &[stat("news", 2, 1, -0.08)],
        &[rec("XRPUSDT", Some(Side::Short), 0.72)],
        0.35,
    )
    .remove(0)
}

fn card_without_15m() -> RecommendationCard {
    let memos: Vec<Reading> = sol_memos()
        .into_iter()
        .filter(|memo| memo.name != "structure-15m")
        .collect();
    build_cards(&[tape("SOLUSDT", 68.5, 0.8296)], &memos, &[], &[], 0.35).remove(0)
}

fn card_with_no_class_stats() -> RecommendationCard {
    build_cards(&[tape("BTCUSDT", 55.0, 0.5)], &[], &[], &[], 0.35).remove(0)
}

fn card_with_side(side: Side) -> RecommendationCard {
    let rec = Recommendation {
        coin: "BTCUSDT".into(),
        side: Some(side),
        conviction: 0.64,
        label: match side {
            Side::Long => "LONG".into(),
            Side::Short => "SHORT".into(),
        },
        answer_confidence: 0.64,
        confidence: 0.64,
        flags: vec![],
    };
    build_cards(&[tape("BTCUSDT", 55.0, 0.5)], &[], &[], &[rec], 0.35).remove(0)
}

#[test]
fn the_sol_card_states_the_code_setup_and_the_rejected_reclaim() {
    let card = sol_card();
    assert_eq!(card.side, None);
    assert_eq!(card.readings.setup_code, Some(0.0));
    assert!(
        card.reasons
            .iter()
            .any(|r| r.contains("reclaim not confirmed")),
        "{:?}",
        card.reasons
    );
    let line = render(std::slice::from_ref(&card));
    assert!(line.contains("Laya HOLD (1h)"), "{line}");
    assert!(line.contains("range 0.83"), "{line}");
    assert!(line.contains("reclaim 0"), "{line}");
    assert!(line.contains("setup 0"), "{line}");
}

#[test]
fn the_xrp_card_names_the_overbought_short_and_the_breakout() {
    let card = xrp_card();
    assert_eq!(card.side, Some(Side::Short));
    assert_eq!(card.readings.setup_code, Some(-1.0));
    assert!(
        card.reasons.iter().any(|r| r.contains("1h RSI 77.9")),
        "{:?}",
        card.reasons
    );
    let line = render(std::slice::from_ref(&card));
    assert!(line.contains("range 0.88"), "{line}");
    assert!(line.contains("vol 2.94"), "{line}");
}

#[test]
fn a_confirmed_reclaim_is_opposition_on_a_short_card() {
    // The 2026-11-19 XRPUSDT shape: a SHORT card whose 15m reclaim confirmed
    // (hl 2, vol 1.86). The card printed the confirmed reclaim and still said
    // "all readings agree", which is the opposite of what the bar said.
    let memos = vec![memo(
        "structure-15m",
        "XRPUSDT",
        &[
            ("reclaim", 1.0),
            ("higher_lows", 2.0),
            ("volume_ratio", 1.86),
        ],
    )];
    let card = build_cards(
        &[tape("XRPUSDT", 61.6, 0.59)],
        &memos,
        &[],
        &[rec("XRPUSDT", Some(Side::Short), 0.88)],
        0.35,
    )
    .remove(0);

    assert_eq!(card.readings.reclaim, Some(true));
    assert!(
        card.reasons
            .iter()
            .any(|reason| reason.contains("reclaim confirmed against a short")),
        "{:?}",
        card.reasons
    );
    let line = render(std::slice::from_ref(&card));
    assert!(!line.contains("all readings agree"), "{line}");
    assert!(line.contains("reclaim confirmed against a short"), "{line}");
}

/// An empty `reasons` list means no counter-reading was computable. It is not
/// the same as both channels agreeing, and the card must not say it is.
#[test]
fn a_side_without_a_counter_reading_does_not_claim_agreement() {
    let card = card_with_side(Side::Short);
    let line = render(std::slice::from_ref(&card));
    assert!(!line.contains("all readings agree"), "{line}");
    assert!(line.contains("why: no counter-reading printed"), "{line}");
}

#[test]
fn a_missing_15m_reading_is_unknown_not_confirmed() {
    let card = card_without_15m();
    assert_eq!(card.readings.reclaim, None);
    assert!(
        !card
            .reasons
            .iter()
            .any(|r| r.contains("reclaim not confirmed")),
        "{:?}",
        card.reasons
    );
    assert!(render(std::slice::from_ref(&card)).contains("reclaim ?"));
}

#[test]
fn an_unseen_class_is_named_not_zeroed() {
    let card = card_with_no_class_stats();
    assert_eq!(card.class_stats.len(), 0);
    let line = render(std::slice::from_ref(&card));
    assert!(line.contains("no closed"), "{line}");
}

#[test]
fn a_hold_card_is_one_line_and_a_side_card_is_two() {
    let hold = card_with_no_class_stats();
    assert_eq!(render(std::slice::from_ref(&hold)).lines().count(), 1);
    let side = card_with_side(Side::Long);
    assert_eq!(render(std::slice::from_ref(&side)).lines().count(), 2);
}

#[test]
fn the_board_renders_one_card_per_sensed_coin() {
    let cards = build_cards(
        &[
            tape("BTCUSDT", 55.0, 0.5),
            tape("SOLUSDT", 68.5, 0.8296),
            tape("XRPUSDT", 77.9, 0.8831),
        ],
        &[],
        &[],
        &[],
        0.35,
    );
    let text = render(&cards);
    for coin in ["BTCUSDT", "SOLUSDT", "XRPUSDT"] {
        assert!(text.contains(coin), "{coin} missing from:\n{text}");
    }
    assert_eq!(cards.len(), 3);
}

#[test]
fn a_measured_cost_becomes_a_warning_above_the_threshold() {
    let card = sol_card().with_cost(Some(0.80));
    assert_eq!(card.cost_ratio, Some(0.80));
    assert!(
        card.reasons
            .iter()
            .any(|r| r.contains("cost 0.80R of the stop")),
        "{:?}",
        card.reasons
    );
    let line = render(std::slice::from_ref(&card));
    assert!(line.contains("cost 0.80R"), "{line}");

    let cheap = sol_card().with_cost(Some(0.20));
    assert!(
        !cheap.reasons.iter().any(|r| r.contains("of the stop")),
        "{:?}",
        cheap.reasons
    );
}

#[test]
fn the_card_carries_the_readings_the_old_vetoes_refused_on() {
    // A short at the bottom of the 1h range with no confirmed breakdown.
    let short_memos = vec![
        memo(
            "price-structure",
            "XRPUSDT",
            &[("trend", 0.0), ("setup", 0.0), ("range_pos_1h", 0.10)],
        ),
        memo(
            "structure-1h",
            "XRPUSDT",
            &[
                ("lower_lows", 3.0),
                ("breakdown_confirmed", 0.0),
                ("range_pos_1h", 0.10),
            ],
        ),
    ];
    let card = build_cards(
        &[tape("XRPUSDT", 45.0, 0.10)],
        &short_memos,
        &[],
        &[rec("XRPUSDT", Some(Side::Short), 0.72)],
        0.35,
    )
    .remove(0);
    assert!(
        card.reasons
            .iter()
            .any(|r| r.contains("short at the bottom of the 1h range (0.10)")),
        "{:?}",
        card.reasons
    );
    assert!(
        card.reasons.iter().any(|r| r.contains("1h lower lows (3)")),
        "{:?}",
        card.reasons
    );
    let line = render(std::slice::from_ref(&card));
    assert!(
        line.contains("short at the bottom of the 1h range"),
        "{line}"
    );
}

#[test]
fn a_number_from_another_coins_memo_does_not_reach_the_card() {
    // The structure memo names ETHUSDT; the SOLUSDT card must not read it.
    let mut memos = sol_memos();
    memos.push(memo(
        "structure-1h",
        "ETHUSDT",
        &[("lower_lows", 9.0), ("range_pos_1h", 0.10)],
    ));
    let cards = build_cards(&[tape("SOLUSDT", 68.5, 0.8296)], &memos, &[], &[], 0.35);
    let card = &cards[0];
    assert_eq!(card.readings.lower_lows_1h, Some(0.0));
    assert_eq!(card.readings.range_pos_1h, Some(0.8296));
}

#[test]
fn the_card_prints_the_signed_numbers_the_queen_decides_on() {
    let card = sol_card();
    let line = render(std::slice::from_ref(&card));
    assert!(line.contains("trend n=12 w=4 avgR -0.40"), "{line}");
    assert!(line.contains("atr 0.45%"), "{line}");
}

#[test]
fn a_coin_with_no_reading_is_not_rendered_as_a_hold() {
    let line = render(std::slice::from_ref(&card_with_no_class_stats()));
    assert!(line.contains("Laya — (1h)"), "{line}");
    assert!(!line.contains("Laya HOLD"), "{line}");
}

#[test]
fn the_hold_card_is_the_whole_board_line() {
    let card = build_cards(
        &[tape("BTCUSDT", 55.0, 0.5)],
        &[],
        &[],
        &[rec("BTCUSDT", None, 0.62)],
        0.35,
    )
    .remove(0);
    let line = render(std::slice::from_ref(&card));
    assert_eq!(line.lines().count(), 1);
    assert!(line.contains("Laya HOLD (1h)"), "{line}");
    assert!(line.contains("no closed"), "{line}");
    assert!(!line.contains("why:"), "{line}");
}

#[test]
fn the_card_prints_the_trigger_it_was_given() {
    let readings = vec![memo(
        "trigger",
        "BTCUSDT",
        &[
            ("pair_1m", 1.0),
            ("cross_age_1m", 2.0),
            ("atr_1m_pct", 0.11),
            ("pair_5m", 1.0),
            ("cross_age_5m", 7.0),
            ("atr_5m_pct", 0.31),
        ],
    )];
    let card = build_cards(&[tape("BTCUSDT", 55.0, 0.5)], &readings, &[], &[], 0.35).remove(0);
    let line = render(std::slice::from_ref(&card));
    assert!(line.contains("1m up age 2 atr 0.11%"), "{line}");
    assert!(line.contains("5m up age 7 atr 0.31%"), "{line}");
}

#[test]
fn an_unread_trigger_renders_unknown() {
    let readings = vec![memo("trigger", "BTCUSDT", &[("pair_5m", 0.0)])];
    let card = build_cards(&[tape("BTCUSDT", 55.0, 0.5)], &readings, &[], &[], 0.35).remove(0);
    let line = render(std::slice::from_ref(&card));
    assert!(line.contains("1m ? age ? atr ?%"), "{line}");
    assert!(line.contains("5m down age ? atr ?%"), "{line}");
}
