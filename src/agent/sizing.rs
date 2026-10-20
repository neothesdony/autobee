//! Quorum sizing: combine the channel memos into one evidence report. The
//! arithmetic is deterministic; the worker only supplies the numbers.

use crate::agent::workers::WorkerMemo;
use crate::exchange::types::Side;
use rust_decimal::{Decimal, RoundingStrategy};

/// The channels that speak, and the keys each one speaks.
///
/// A channel is one worker on one shift. It may report more than one key,
/// but it casts ONE vote: the keys are added and the SIGN of that sum is
/// the channel's vote. The positioning channel reads funding and open
/// interest in the same shift, so letting it vote twice would let one
/// reading count as two agreements.
const CHANNEL_KEYS: [(&str, &[&str]); 3] = [
    ("price-structure", &["trend", SETUP_KEY]),
    ("positioning", &["funding_sign", "oi_delta_sign"]),
    ("flow", &["news_sentiment"]),
];

/// The key the price-structure channel reports for the SETUP reading: is
/// this coin washed out (a good entry for a long) or extended (a good entry
/// for a short). The channel reports BOTH this and the direction; the
/// quorum counts the one that matches the trade.
pub const SETUP_KEY: &str = "setup";

/// The key whose reported sign must be inverted before it joins the score.
const INVERTED_KEY: &str = "funding_sign";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EvidenceReport {
    pub coin: String,
    /// Sum of the directional signals: +1 bullish, -1 bearish, 0 flat.
    pub score: i32,
    /// True when two channels point in opposite directions. Informational
    /// only: the score already carries the disagreement, so this no longer
    /// vetoes a trade.
    pub conflicting: bool,
    /// True when at least one channel reported a signal for this coin. An
    /// uncovered coin is not the same as a neutral one and must not be
    /// vetoed.
    pub covered: bool,
    /// True when this coin was analysed at all this cycle. A coin that was
    /// never sensed carries no evidence, which is a different condition from
    /// a coin whose workers all failed.
    pub sensed: bool,
}

/// Combine every channel's vote for `coin`, scored on the trend reading.
///
/// A trend edge reads the price structure's DIRECTION. A reversion trade
/// reads its SETUP instead: see `evidence_report_for`.
pub fn evidence_report(coin: &str, memos: &[WorkerMemo]) -> EvidenceReport {
    evidence_report_for(coin, memos, "trend")
}

/// Combine every channel's vote for `coin`, scored on `reading`.
///
/// A `missing` memo or an absent key contributes nothing (neutral, not
/// bearish).
///
/// Only memos about this coin count. Pooling every memo into every report
/// would let one coin's evidence gate a different coin's trade.
///
/// Each channel votes once, and the price-structure channel votes on the
/// reading named here: `"trend"` (the direction) or `"setup"` (whether the
/// coin is washed out or extended). The other reading is not counted as a
/// second vote.
pub fn evidence_report_for(
    coin: &str,
    memos: &[WorkerMemo],
    reading: &str,
) -> EvidenceReport {
    let mut signals = Vec::new();
    let mut covered = false;
    let mut sensed = false;

    for memo in memos {
        if memo.coin == coin {
            sensed = true;
            break;
        }
    }

    for (channel, keys) in CHANNEL_KEYS {
        let mut total = 0i32;
        let mut spoke = false;
        for memo in memos {
            if memo.coin != coin {
                continue;
            }
            for key in keys {
                // The price-structure channel reports two readings; only the
                // one in force is counted.
                if channel == "price-structure" && *key != reading {
                    continue;
                }
                if let Some(value) = memo.numbers.get(*key) {
                    spoke = true;
                    let s = if *key == INVERTED_KEY {
                        longs_favourable_funding_sign(*value)
                    } else {
                        sign(*value)
                    };
                    total += s;
                }
            }
        }
        if !spoke {
            continue;
        }
        covered = true;
        let vote = total.signum();
        if vote != 0 {
            signals.push(vote);
        }
    }

    let score = signals.iter().sum();
    let conflicting = signals.iter().any(|s| *s > 0) && signals.iter().any(|s| *s < 0);

    EvidenceReport {
        coin: coin.to_string(),
        score,
        conflicting,
        covered,
        sensed,
    }
}

/// What the quorum makes of the evidence for a proposed side.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// The evidence supports the trade (or has nothing to say about it).
    Allow,
    /// The evidence is too thin to open new risk: fewer than two agreeing
    /// signals.
    TooWeak,
    /// The evidence points the other way.
    OpposesSide,
}

/// What the quorum makes of the evidence for a proposed side.
///
/// The channels may disagree with each other; that disagreement is already
/// priced into the score, which falls as the channels cancel out. A hard
/// "the channels conflict" veto would refuse a trade in BOTH directions
/// whenever any two channels pointed opposite ways, which is a paralysis
/// rule rather than a risk rule.
///
/// So the score decides the direction and its magnitude decides the size:
///   - no evidence at all refuses the trade;
///   - the net score opposing the side refuses the trade;
///   - fewer than two agreeing signals refuses the trade;
///   - otherwise the trade stands, sized by the score.
pub fn verdict(report: &EvidenceReport, side: Side) -> Verdict {
    if !report.covered {
        // No evidence is not evidence against, but it is not evidence for
        // either. The coin was sensed and every channel failed, so there is
        // nothing to size the trade on. The caller decides what an UNSENSED
        // coin means; this branch is for a coin that WAS sensed and produced
        // no signal.
        return Verdict::TooWeak;
    }
    let direction = match side {
        Side::Long => 1,
        Side::Short => -1,
    };
    let net = report.score.signum();
    if net != 0 && net != direction {
        return Verdict::OpposesSide;
    }
    if size_multiplier(report.score).is_zero() {
        return Verdict::TooWeak;
    }
    Verdict::Allow
}

/// The directional sign of a reported funding rate, from the longs' point of
/// view.
///
/// Negative funding means shorts pay longs to hold, which favours longs.
/// Positive funding means longs pay shorts, which favours shorts. Zero is
/// neither. The worker reports the raw sign of the rate; the code owns the
/// inversion, because an LLM asked to do it will sometimes get it wrong.
pub fn longs_favourable_funding_sign(raw: f64) -> i32 {
    -sign(raw)
}

fn sign(value: f64) -> i32 {
    if value > 0.0 {
        1
    } else if value < 0.0 {
        -1
    } else {
        0
    }
}

/// Scale a proposed notional by the breadth of agreement. Below two agreeing
/// signals there is no new risk; `|score| >= 3` keeps the Queen's size.
///
/// The score is a signed sum of directional signals, so a bearish quorum reads
/// as a negative score. The breadth of agreement is its magnitude, not its
/// sign: sizing on the raw score would size a unanimous short at zero while a
/// unanimous long kept full size, which is a structural ban on every short.
pub fn size_multiplier(score: i32) -> Decimal {
    match score.abs() {
        n if n >= 3 => Decimal::ONE,
        2 => Decimal::new(5, 1),
        _ => Decimal::ZERO,
    }
}

/// The clamped notional: scaled, then rounded down to cents so a clamp never
/// over-allocates.
pub fn clamped_size(size: Decimal, score: i32) -> Decimal {
    (size * size_multiplier(score)).round_dp_with_strategy(2, RoundingStrategy::ToZero)
}
