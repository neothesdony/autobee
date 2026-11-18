use std::collections::HashMap;

use autobees::agent::sizing::{
    MIN_AGREEMENTS, ShortLocationVeto, Verdict, board_screen, evidence_report,
    longs_favourable_funding_sign, short_location_veto, structure_1h_lower_lows,
    structure_1h_needs_refresh, verdict,
};
use autobees::agent::workers::WorkerMemo;
use autobees::exchange::types::Side;

fn memo(name: &str, numbers: &[(&str, f64)]) -> WorkerMemo {
    let mut numbers = numbers
        .iter()
        .map(|(key, value)| ((*key).to_string(), *value))
        .collect::<HashMap<_, _>>();
    // A flow memo carries a mention count. Most fixtures are about something
    // else, so the default here is a count that clears the floor; the tests
    // that are about the floor set their own.
    if name == "flow" {
        numbers.entry("mentions".into()).or_insert(3.0);
    }
    WorkerMemo {
        name: name.into(),
        findings: String::new(),
        numbers,
        confidence: 0.8,
        coin: "BTCUSDT".into(),
        ..Default::default()
    }
}

#[test]
fn missing_memo_is_neutral() {
    let missing = WorkerMemo {
        name: "flow".into(),
        missing: true,
        coin: "BTCUSDT".into(),
        ..Default::default()
    };

    let report = evidence_report("BTCUSDT", &[missing]);

    assert_eq!(report.long_votes, Vec::<&str>::new());
    assert_eq!(report.short_votes, Vec::<&str>::new());
    assert!(!report.covered);
    assert!(report.sensed, "the coin was sensed; the worker failed");
}

/// Evidence about one coin must not gate a different coin's trade.
#[test]
fn evidence_is_scoped_to_its_own_coin() {
    let memos = [memo("price-structure", &[("setup", 1.0)])];

    let btc = evidence_report("BTCUSDT", &memos);
    let sol = evidence_report("SOLUSDT", &memos);

    assert_eq!(btc.agreements(Side::Long), 1);
    assert!(btc.covered);
    assert!(btc.sensed);
    assert_eq!(sol.agreements(Side::Long), 0);
    assert!(!sol.covered);
    assert!(!sol.sensed, "SOL was never analysed this cycle");
}

#[test]
fn opposing_channels_are_both_reported() {
    // The two voting channels disagree: price structure is up, flow is down.
    let memos = [
        memo("price-structure", &[("setup", 1.0)]),
        memo("flow", &[("news_sentiment", -1.0)]),
    ];

    let report = evidence_report("BTCUSDT", &memos);

    assert_eq!(report.agreements(Side::Long), 1);
    assert_eq!(report.agreements(Side::Short), 1);
    assert!(report.covered);
}

/// The price-structure channel's two readings are complementary per side:
/// a rising trend supports a long and a washed-out setup also supports a
/// long, so the channel votes for the side its readings support.
#[test]
fn the_price_structure_channel_votes_once_per_side() {
    let memos = [
        memo("price-structure", &[("trend", 1.0), ("setup", -1.0)]),
        memo("positioning", &[("oi_delta_sign", 0.0)]),
        memo("flow", &[("news_sentiment", 1.0)]),
        memo("structure-15m", &[("reclaim", 1.0)]),
    ];

    let report = evidence_report("BTCUSDT", &memos);

    // open interest is flat, so the positioning channel speaks but casts no
    // vote. price-structure supports a long (trend confirmed by the reclaim)
    // and a short (overbought setup); flow supports a long; structure-15m
    // carries the reclaim as its own vote.
    // The channels are collected in CHANNEL_KEYS order (flow, structure-15m)
    // and price-structure is appended last, because it is handled apart.
    assert_eq!(
        report.long_votes,
        vec!["flow", "structure-15m", "price-structure"]
    );
    assert_eq!(report.short_votes, vec!["price-structure"]);
    assert_eq!(report.agreements(Side::Long), 3);
    assert_eq!(report.agreements(Side::Short), 1);
    assert_eq!(report.oppositions(Side::Long), 1);
    assert_eq!(report.oppositions(Side::Short), 3);
}

#[test]
fn a_trend_alone_does_not_vote_long() {
    let memos = [memo("price-structure", &[("trend", 1.0)])];
    let report = evidence_report("BTCUSDT", &memos);

    assert!(report.long_votes.is_empty(), "{:?}", report.long_votes);
    assert!(report.covered, "the channel still spoke");
}

#[test]
fn a_trend_with_a_confirmed_reclaim_votes_long() {
    let memos = [
        memo("price-structure", &[("trend", 1.0), ("setup", 0.0)]),
        memo("structure-15m", &[("reclaim", 1.0)]),
    ];
    let report = evidence_report("BTCUSDT", &memos);

    assert!(
        report.long_votes.contains(&"price-structure"),
        "{:?}",
        report.long_votes
    );
}

#[test]
fn a_trend_with_a_failed_reclaim_does_not_vote_long() {
    let memos = [
        memo("price-structure", &[("trend", 1.0), ("setup", 0.0)]),
        memo("structure-15m", &[("reclaim", 0.0)]),
    ];
    let report = evidence_report("BTCUSDT", &memos);

    assert!(
        !report.long_votes.contains(&"price-structure"),
        "{:?}",
        report.long_votes
    );
}

#[test]
fn an_overbought_setup_votes_short_even_when_a_reclaim_votes_long() {
    let memos = [
        memo("price-structure", &[("trend", 1.0), ("setup", -1.0)]),
        memo("structure-15m", &[("reclaim", 1.0)]),
    ];
    let report = evidence_report("BTCUSDT", &memos);

    assert!(
        report.long_votes.contains(&"price-structure"),
        "a confirmed reclaim may vote long: {:?}",
        report.long_votes
    );
    assert!(
        report.short_votes.contains(&"price-structure"),
        "an overbought setup must still vote short: {:?}",
        report.short_votes
    );
}

#[test]
fn a_washed_out_setup_votes_long_in_a_downtrend() {
    let memos = [memo("price-structure", &[("trend", -1.0), ("setup", 1.0)])];
    let report = evidence_report("BTCUSDT", &memos);

    assert!(
        report.long_votes.contains(&"price-structure"),
        "mean reversion is the case the setup reading exists for: {:?}",
        report.long_votes
    );
    assert!(report.short_votes.is_empty(), "{:?}", report.short_votes);
}

#[test]
fn side_opposes_score() {
    // Both voting channels are bearish.
    let memos = [
        memo("price-structure", &[("setup", -1.0)]),
        memo("flow", &[("news_sentiment", -1.0)]),
    ];
    let report = evidence_report("BTCUSDT", &memos);

    assert_eq!(verdict(&report, Side::Long), Verdict::OpposesSide);
    assert_eq!(verdict(&report, Side::Short), Verdict::Allow);
}

#[test]
fn neutral_evidence_is_covered_but_zero() {
    let memos = [memo("price-structure", &[("trend", 0.0)])];

    let report = evidence_report("BTCUSDT", &memos);

    assert_eq!(report.long_votes, Vec::<&str>::new());
    assert_eq!(report.short_votes, Vec::<&str>::new());
    assert!(report.covered);
}

/// A falling trend alone is drift, not a fadeable extension: it must not
/// vote short. Only an overbought/distributing setup (`setup<0`) votes short.
#[test]
fn a_falling_trend_without_a_short_setup_does_not_vote_short() {
    let memos = [memo("price-structure", &[("trend", -1.0), ("setup", 0.0)])];
    let report = evidence_report("BTCUSDT", &memos);

    assert_eq!(report.short_votes, Vec::<&str>::new());
    assert_eq!(report.long_votes, Vec::<&str>::new());
    assert!(report.covered, "the channel spoke (trend present)");
    assert_eq!(verdict(&report, Side::Short), Verdict::TooWeak);
}

/// A bearish quorum on a short must not be vetoed as a conflict.
#[test]
fn bearish_evidence_supports_a_short() {
    // Both voting channels are bearish.
    let memos = [
        memo("price-structure", &[("setup", -1.0)]),
        memo("flow", &[("news_sentiment", -1.0)]),
    ];

    let report = evidence_report("BTCUSDT", &memos);

    // price-structure supports a short (overbought setup); flow supports it too.
    assert_eq!(report.agreements(Side::Short), 2);
    assert_eq!(report.agreements(Side::Long), 0);
    assert_eq!(verdict(&report, Side::Short), Verdict::Allow);
    assert_eq!(verdict(&report, Side::Long), Verdict::OpposesSide);
}

/// The inversion reads the SIGN of the reported number, not its value. An
/// LLM may emit 0.5 or -2; both must behave like +1 and -1. The helper
/// inverts, so a positive raw rate is -1 (favours shorts) and a negative raw
/// rate is +1 (favours longs).
#[test]
fn funding_sign_uses_the_sign_not_the_value() {
    assert_eq!(longs_favourable_funding_sign(0.5), -1);
    assert_eq!(longs_favourable_funding_sign(-2.0), 1);
    assert_eq!(longs_favourable_funding_sign(0.0), 0);
}

/// An opposing channel is opposition, not a veto. With two voting channels it
/// turns a quorum into no quorum (`TooWeak`) rather than into a refusal.
#[test]
fn an_opposing_channel_does_not_destroy_an_agreeing_one() {
    let agreeing = [
        memo("price-structure", &[("setup", 1.0)]),
        memo("flow", &[("news_sentiment", 1.0)]),
    ];
    let opposed = [
        memo("price-structure", &[("setup", 1.0)]),
        memo("flow", &[("news_sentiment", -1.0)]),
    ];
    let up = evidence_report("BTCUSDT", &agreeing);
    let split = evidence_report("BTCUSDT", &opposed);

    assert_eq!(up.agreements(Side::Long), 2);
    assert_eq!(verdict(&up, Side::Long), Verdict::Allow);
    // One agreement and one opposition is not a quorum, but the opposition is
    // reported rather than silently subtracting the agreement.
    assert_eq!(split.agreements(Side::Long), 1);
    assert_eq!(split.oppositions(Side::Long), 1);
    assert_eq!(verdict(&split, Side::Long), Verdict::TooWeak);
}

/// A memo with no funding key contributes nothing — it is not a default +1.
#[test]
fn a_memo_without_funding_contributes_nothing() {
    let memos = [memo("price-structure", &[("setup", 1.0)])];
    let report = evidence_report("BTCUSDT", &memos);
    assert_eq!(
        report.agreements(Side::Long),
        1,
        "only the trend signal counts"
    );
}

/// Two agreeing channels are the whole quorum: both voting channels.
#[test]
fn two_agreeing_channels_are_allowed() {
    let memos = [
        memo("price-structure", &[("setup", 1.0)]),
        memo("flow", &[("news_sentiment", 1.0)]),
    ];
    let report = evidence_report("BTCUSDT", &memos);

    assert_eq!(report.long_votes, vec!["flow", "price-structure"]);
    assert_eq!(report.agreements(Side::Long), 2);
    assert_eq!(verdict(&report, Side::Long), Verdict::Allow);
}

#[test]
fn a_quorum_whose_channels_oppose_the_side_is_refused() {
    let memos = [
        memo("price-structure", &[("setup", 1.0)]),
        memo("flow", &[("news_sentiment", 1.0)]),
    ];
    let report = evidence_report("BTCUSDT", &memos);
    assert_eq!(report.agreements(Side::Long), 2);
    assert_eq!(verdict(&report, Side::Short), Verdict::OpposesSide);
}

/// One agreeing channel is not a quorum: no new risk.
#[test]
fn a_single_agreeing_channel_is_too_weak() {
    let memos = [memo("price-structure", &[("setup", 1.0)])];
    let report = evidence_report("BTCUSDT", &memos);

    assert_eq!(report.agreements(Side::Long), 1);
    assert_eq!(verdict(&report, Side::Long), Verdict::TooWeak);
    // The one channel that spoke points the OTHER way, so a short is not
    // merely thin — the evidence is against it. The plan's verdict() puts
    // the opposition branch before the too-thin branch, and the sibling
    // fixtures (`a_quorum_whose_channels_oppose_the_side_is_refused`,
    // `side_opposes_score`, `bearish_evidence_supports_a_short`) all
    // require that reading.
    assert_eq!(verdict(&report, Side::Short), Verdict::OpposesSide);
}

/// Long and short are not symmetric around `trend`: a rising trend votes
/// long only when the 15m reclaim confirms it, while a falling trend is drift
/// and never votes short. Only an overbought/distributing setup votes short.
#[test]
fn a_falling_trend_does_not_mirror_a_reclaimed_rising_trend() {
    let rising = [
        memo("price-structure", &[("trend", 1.0)]),
        memo("structure-15m", &[("reclaim", 1.0)]),
    ];
    let falling = [memo("price-structure", &[("trend", -1.0)])];
    let up = evidence_report("BTCUSDT", &rising);
    let down = evidence_report("BTCUSDT", &falling);
    assert!(
        up.long_votes.contains(&"price-structure"),
        "a confirmed reclaim lets the rising trend vote long: {:?}",
        up.long_votes
    );
    assert_eq!(
        down.agreements(Side::Short),
        0,
        "falling trend does not vote short"
    );
}

/// A coin whose workers all failed carries no evidence, and the quorum
/// refuses it. New risk requires evidence.
///
/// This is the owner's ruling of 2026-10-20. Before it, an uncovered coin
/// was ALLOWED, and because the gate's `if report.covered` block is skipped
/// for an uncovered coin, such a trade went out at the Queen's FULL size —
/// a bigger position than a coin with one weak signal, which is refused.
/// The gate's own comment says "New risk therefore requires evidence".
#[test]
fn an_uncovered_coin_is_refused_for_lack_of_evidence() {
    let memos = [WorkerMemo {
        name: "positioning".into(),
        findings: "deadline".into(),
        numbers: HashMap::default(),
        confidence: 0.0,
        missing: true,
        coin: "BTCUSDT".into(),
        ..Default::default()
    }];
    let report = evidence_report("BTCUSDT", &memos);
    assert!(report.sensed, "the coin was sensed; its workers failed");
    assert!(!report.covered, "but no channel reported a signal");
    assert_eq!(verdict(&report, Side::Long), Verdict::TooWeak);
    assert_eq!(verdict(&report, Side::Short), Verdict::TooWeak);
}

/// The refusal for an uncovered coin must not depend on the side. A long and
/// a short are both refused when no channel reported anything.
#[test]
fn an_uncovered_coin_is_refused_the_same_way_on_both_sides() {
    let memos = [WorkerMemo {
        name: "positioning".into(),
        findings: "deadline".into(),
        numbers: HashMap::default(),
        confidence: 0.0,
        missing: true,
        coin: "BTCUSDT".into(),
        ..Default::default()
    }];
    let report = evidence_report("BTCUSDT", &memos);
    assert_eq!(verdict(&report, Side::Long), verdict(&report, Side::Short));
}

/// A channel that reports a ZERO contributes nothing. It is not a vote for
/// either side, and it is not a channel that spoke.
#[test]
fn a_channel_that_reports_zero_contributes_nothing() {
    let memos = [
        memo("price-structure", &[("trend", 0.0)]),
        memo("positioning", &[("oi_delta_sign", 0.0)]),
    ];

    let report = evidence_report("BTCUSDT", &memos);

    // price-structure is flat and open interest is flat, so neither votes.
    assert_eq!(report.short_votes, Vec::<&str>::new());
    assert_eq!(report.long_votes, Vec::<&str>::new());
    assert!(report.covered, "a channel did speak");
}

/// A channel that reports NO signal at all is not a neutral vote that
/// dilutes the agreement. It simply did not speak.
#[test]
fn a_channel_that_reports_nothing_is_not_a_vote() {
    let memos = [
        memo("price-structure", &[("setup", 1.0)]),
        // flow says nothing at all
        memo("flow", &[("news_sentiment", 0.0)]),
    ];

    let report = evidence_report("BTCUSDT", &memos);

    // price-structure supports a long; flow is silent. The silent channel must
    // not dilute the agreement, and must not count as a vote — which with two
    // channels means there is no quorum.
    assert_eq!(report.long_votes, vec!["price-structure"]);
    assert_eq!(report.short_votes, Vec::<&str>::new());
    assert_eq!(verdict(&report, Side::Long), Verdict::TooWeak);
}

/// One channel is not a quorum. A coin where only one channel spoke must be
/// refused, exactly as a single signal is refused today.
#[test]
fn a_coin_where_only_one_channel_spoke_is_refused() {
    let memos = [memo("price-structure", &[("setup", 1.0)])];

    let report = evidence_report("BTCUSDT", &memos);

    assert_eq!(report.agreements(Side::Long), 1, "one channel, one vote");
    assert!(report.covered, "a channel did speak");
    assert_eq!(
        verdict(&report, Side::Long),
        Verdict::TooWeak,
        "one vote is not a quorum"
    );
}

/// A coin that is rising AND washed out supports a long on BOTH readings, so
/// neither reading is discarded.
#[test]
fn a_coin_that_is_rising_and_washed_out_supports_the_long() {
    let memos = [memo("price-structure", &[("trend", 1.0), ("setup", 1.0)])];
    let report = evidence_report("BTCUSDT", &memos);

    assert_eq!(report.agreements(Side::Long), 1);
    assert_eq!(report.agreements(Side::Short), 0);
    assert_eq!(
        verdict(&report, Side::Long),
        Verdict::TooWeak,
        "one channel is not a quorum"
    );
}

/// A coin that is falling AND overbought supports a short on the overbought
/// setup.
#[test]
fn a_coin_that_is_falling_and_overbought_supports_the_short() {
    let memos = [memo("price-structure", &[("trend", -1.0), ("setup", -1.0)])];
    let report = evidence_report("BTCUSDT", &memos);

    assert_eq!(report.agreements(Side::Short), 1);
    assert_eq!(report.agreements(Side::Long), 0);
}

/// A coin whose readings support both sides cannot be "balanced" any more:
/// with two voting channels, each side can hold at most two votes and the
/// price-structure wash gives one each. The side with the single vote is too
/// weak, and the check that must hold when a third channel arrives is pinned
/// here by construction.
#[test]
fn a_coin_that_supports_both_sides_is_not_balanced_with_two_channels() {
    let memos = [
        memo("price-structure", &[("trend", 1.0), ("setup", -1.0)]),
        memo("flow", &[("news_sentiment", 1.0)]),
        memo("structure-15m", &[("reclaim", 1.0)]),
    ];
    let report = evidence_report("BTCUSDT", &memos);

    // The price-structure channel supports BOTH sides (the trend confirmed by
    // the reclaim is a long; an overbought setup is a short); flow and the
    // reclaim also support a long.
    assert!(!report.balanced(), "two channels cannot fill both sides");
    assert_eq!(report.agreements(Side::Long), 3);
    assert_eq!(report.agreements(Side::Short), 1);
    assert_eq!(verdict(&report, Side::Long), Verdict::Allow);
    assert_eq!(verdict(&report, Side::Short), Verdict::TooWeak);
}

/// The setup key is read as a sign, not a value, exactly like funding.
#[test]
fn the_setup_sign_uses_the_sign_not_the_value() {
    let memos = [memo("price-structure", &[("setup", 0.5)])];
    let report = evidence_report("BTCUSDT", &memos);
    assert_eq!(report.agreements(Side::Long), 1);
}

/// A setup of zero contributes nothing.
#[test]
fn a_neutral_setup_contributes_nothing() {
    let memos = [memo("price-structure", &[("setup", 0.0)])];
    let report = evidence_report("BTCUSDT", &memos);
    assert_eq!(report.long_votes, Vec::<&str>::new());
    assert_eq!(report.short_votes, Vec::<&str>::new());
}

/// The quorum's bar is two channels, and the constant says so.
#[test]
fn the_quorum_bar_is_two_channels() {
    assert_eq!(MIN_AGREEMENTS, 2);
}

#[test]
fn funding_alone_does_not_complete_a_quorum() {
    let memos = [
        memo("price-structure", &[("setup", -1.0)]),
        memo("positioning", &[("funding_sign", 1.0)]),
    ];
    let report = evidence_report("BTCUSDT", &memos);
    assert_eq!(report.agreements(Side::Short), 1);
    assert_eq!(verdict(&report, Side::Short), Verdict::TooWeak);
}

#[test]
fn price_structure_and_flow_complete_a_quorum() {
    let memos = [
        memo("price-structure", &[("setup", -1.0)]),
        memo("flow", &[("news_sentiment", -1.0)]),
    ];
    let report = evidence_report("BTCUSDT", &memos);
    assert_eq!(report.agreements(Side::Short), 2);
    assert_eq!(verdict(&report, Side::Short), Verdict::Allow);
}

#[test]
fn a_noisy_oi_vote_does_not_change_the_verdict() {
    let base = vec![
        memo("price-structure", &[("setup", -1.0)]),
        memo("flow", &[("news_sentiment", -1.0)]),
    ];
    let with_oi = {
        let mut m = base.clone();
        m.push(memo("positioning", &[("oi_delta_sign", 1.0)]));
        m
    };
    assert_eq!(
        verdict(&evidence_report("BTCUSDT", &base), Side::Short),
        Verdict::Allow
    );
    assert_eq!(
        verdict(&evidence_report("BTCUSDT", &with_oi), Side::Short),
        Verdict::Allow
    );
    let report = evidence_report("BTCUSDT", &with_oi);
    assert!(report.long_votes.is_empty(), "no long vote");
    assert_eq!(report.short_votes, vec!["flow", "price-structure"]);
}

#[test]
fn one_headline_does_not_make_a_flow_vote() {
    let thin = vec![
        memo("price-structure", &[("trend", -1.0), ("setup", 1.0)]),
        memo("flow", &[("news_sentiment", 1.0), ("mentions", 1.0)]),
    ];
    let thick = vec![
        memo("price-structure", &[("trend", -1.0), ("setup", 1.0)]),
        memo("flow", &[("news_sentiment", 1.0), ("mentions", 3.0)]),
    ];
    assert_eq!(
        evidence_report("BTCUSDT", &thin).long_votes,
        vec!["price-structure"]
    );
    assert!(
        evidence_report("BTCUSDT", &thick)
            .long_votes
            .contains(&"flow")
    );
}

#[test]
fn a_flow_memo_without_a_mention_count_abstains() {
    let memos = vec![
        memo("price-structure", &[("trend", -1.0), ("setup", 1.0)]),
        WorkerMemo {
            name: "flow".into(),
            numbers: HashMap::from([("news_sentiment".to_string(), 1.0)]),
            confidence: 0.8,
            coin: "BTCUSDT".into(),
            ..Default::default()
        },
    ];
    assert_eq!(
        evidence_report("BTCUSDT", &memos).long_votes,
        vec!["price-structure"]
    );
}

#[test]
fn a_15m_reclaim_is_the_second_long_vote() {
    let memos = [
        memo("flow", &[("news_sentiment", 1.0)]),
        memo("structure-15m", &[("reclaim", 1.0)]),
    ];
    let report = evidence_report("BTCUSDT", &memos);
    assert_eq!(report.long_votes, vec!["flow", "structure-15m"]);
    assert_eq!(verdict(&report, Side::Long), Verdict::Allow);
}

#[test]
fn a_structure_1h_memo_does_not_vote() {
    let memos = [
        memo("flow", &[("news_sentiment", 1.0)]),
        memo("structure-1h", &[("lower_lows", 1.0)]),
    ];
    let report = evidence_report("BTCUSDT", &memos);
    assert_eq!(report.long_votes, vec!["flow"]);
    assert_eq!(verdict(&report, Side::Long), Verdict::TooWeak);
}

#[test]
fn the_evidence_block_shows_the_15m_vote() {
    let memos = [
        memo("flow", &[("news_sentiment", 1.0)]),
        memo("structure-15m", &[("reclaim", 1.0)]),
    ];
    let block = autobees::agent::channels::evidence_block(&memos);
    assert!(block.contains("long=[flow, structure-15m]"), "{block}");
    assert!(block.contains("long=Allow"), "{block}");
}

#[test]
fn the_structure_1h_memo_is_a_veto_helper_not_a_vote() {
    let memos = [memo("structure-1h", &[("lower_lows", 1.0)])];
    assert!(structure_1h_lower_lows(&memos, "BTCUSDT"));
    assert!(!structure_1h_lower_lows(&memos, "SOLUSDT"));
}

#[test]
fn a_15m_only_memo_set_needs_a_1h_refresh() {
    let memos = [memo("structure-15m", &[("reclaim", 1.0)])];
    assert!(structure_1h_needs_refresh(&memos, "BTCUSDT"));
}

#[test]
fn a_1h_memo_with_a_range_does_not_need_a_refresh() {
    let memos = [memo(
        "structure-1h",
        &[("range_pos_1h", 0.6), ("lower_lows", 0.0)],
    )];
    assert!(!structure_1h_needs_refresh(&memos, "BTCUSDT"));
}

#[test]
fn a_1h_memo_without_a_range_needs_a_refresh() {
    let memos = [memo("structure-1h", &[("lower_lows", 0.0)])];
    assert!(structure_1h_needs_refresh(&memos, "BTCUSDT"));
}

#[test]
fn an_unreadable_1h_memo_does_not_need_a_second_fetch() {
    let memos = [memo(
        "structure-1h",
        &[("unknown", 1.0), ("lower_lows", 1.0)],
    )];
    assert!(!structure_1h_needs_refresh(&memos, "BTCUSDT"));
}

#[test]
fn side_tally_names_the_votes_and_the_needed_count() {
    let memos = [
        memo("price-structure", &[("trend", 0.0), ("setup", 0.0)]),
        memo("flow", &[("news_sentiment", -1.0), ("mentions", 51.0)]),
    ];
    let report = evidence_report("BTCUSDT", &memos);
    let summary = report.side_tally(Side::Short);
    assert_eq!(summary, "short: votes=[flow] 1/2, opposing=[none]");
    let summary_long = report.side_tally(Side::Long);
    assert_eq!(summary_long, "long: votes=[none] 0/2, opposing=[flow]");
}

#[test]
fn a_short_above_the_range_floor_is_not_location_blocked() {
    let memos = [memo("structure-1h", &[("range_pos_1h", 0.3)])];
    assert_eq!(
        short_location_veto(&memos, "BTCUSDT"),
        ShortLocationVeto::AllowedAboveFloor,
    );
}

#[test]
fn a_short_without_a_range_reading_is_blocked() {
    let memos = [memo("structure-1h", &[("lower_lows", 0.0)])];
    assert_eq!(
        short_location_veto(&memos, "BTCUSDT"),
        ShortLocationVeto::MissingRange,
    );
}

#[test]
fn a_short_at_the_range_extreme_needs_a_confirmed_breakdown() {
    let memos = [memo(
        "structure-1h",
        &[("range_pos_1h", 0.1), ("breakdown_confirmed", 0.0)],
    )];
    assert_eq!(
        short_location_veto(&memos, "BTCUSDT"),
        ShortLocationVeto::ShortAtRangeExtreme,
    );
}

#[test]
fn a_short_at_the_range_extreme_with_a_confirmed_breakdown_is_location_allowed() {
    let memos = [memo(
        "structure-1h",
        &[("range_pos_1h", 0.1), ("breakdown_confirmed", 1.0)],
    )];
    assert_eq!(
        short_location_veto(&memos, "BTCUSDT"),
        ShortLocationVeto::ConfirmedBreakdown,
    );
}

#[test]
fn a_price_structure_memo_cannot_spoof_the_short_gate_range() {
    let memos = [memo("price-structure", &[("range_pos_1h", 0.8)])];
    assert_eq!(
        short_location_veto(&memos, "BTCUSDT"),
        ShortLocationVeto::MissingRange,
    );
}

#[test]
fn a_price_structure_memo_cannot_launder_an_oversold_range() {
    let memos = [
        memo("price-structure", &[("range_pos_1h", 0.8)]),
        memo(
            "structure-1h",
            &[("range_pos_1h", 0.1), ("breakdown_confirmed", 0.0)],
        ),
    ];
    assert_eq!(
        short_location_veto(&memos, "BTCUSDT"),
        ShortLocationVeto::ShortAtRangeExtreme,
    );
}

/// The gate's dense label: two agreeing channels on any side is an
/// opportunity, one is `TooWeak`. This is the row the archive writes every
/// cycle, and the number `export_perception` trains on.
#[test]
fn two_agreeing_channels_make_the_board_an_opportunity() {
    let memos = [
        memo("price-structure", &[("setup", 1.0)]),
        memo("flow", &[("news_sentiment", 1.0)]),
    ];

    let screen = board_screen(&memos, 42);

    assert_eq!(screen["opportunity"], true);
    assert_eq!(screen["cycle_ms"], 42);
    assert_eq!(screen["coins"][0]["coin"], "BTCUSDT");
}

#[test]
fn one_channel_is_too_weak_for_the_board() {
    let memos = [memo("flow", &[("news_sentiment", 1.0)])];

    assert_eq!(board_screen(&memos, 1)["opportunity"], false);
}

#[test]
fn a_sensed_coin_whose_workers_all_failed_is_not_an_opportunity() {
    let memos = [WorkerMemo {
        name: "flow".into(),
        missing: true,
        coin: "BTCUSDT".into(),
        ..Default::default()
    }];

    let screen = board_screen(&memos, 1);
    assert_eq!(screen["opportunity"], false);
    assert_eq!(screen["coins"][0]["covered"], false);
}
