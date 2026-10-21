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
const CHANNEL_KEYS: [(&str, &[&str]); 2] = [
    ("positioning", &["funding_sign", "oi_delta_sign"]),
    ("flow", &["news_sentiment"]),
];

/// The price-structure channel reports two readings, and they are
/// complementary per side rather than competing: a long is supported by a
/// rising trend OR by a washed-out setup; a short by a falling trend OR by
/// an overbought setup. So the channel votes for a side when EITHER reading
/// supports that side, and it can support both sides at once.
const PRICE_STRUCTURE_KEYS: [&str; 2] = ["trend", SETUP_KEY];

/// The key the price-structure channel reports for the SETUP reading: is
/// this coin washed out (a good entry for a long) or extended (a good entry
/// for a short). The channel reports BOTH this and the direction, and the
/// quorum counts each reading on its own side.
pub const SETUP_KEY: &str = "setup";

/// The key whose reported sign must be inverted before it joins the score.
const INVERTED_KEY: &str = "funding_sign";

/// How many channels must support a side before new risk is allowed.
pub const MIN_AGREEMENTS: usize = 2;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EvidenceReport {
    pub coin: String,
    /// The channels whose evidence supports a long.
    pub long_votes: Vec<&'static str>,
    /// The channels whose evidence supports a short.
    pub short_votes: Vec<&'static str>,
    /// True when at least one channel reported a signal for this coin. An
    /// uncovered coin is not the same as a neutral one and must not be
    /// vetoed.
    pub covered: bool,
    /// True when this coin was analysed at all this cycle. A coin that was
    /// never sensed carries no evidence, which is a different condition from
    /// a coin whose workers all failed.
    pub sensed: bool,
}

impl EvidenceReport {
    /// The number of channels whose evidence supports `side`.
    pub fn agreements(&self, side: Side) -> usize {
        match side {
            Side::Long => self.long_votes.len(),
            Side::Short => self.short_votes.len(),
        }
    }

    /// The number of channels whose evidence opposes `side`.
    pub fn oppositions(&self, side: Side) -> usize {
        match side {
            Side::Long => self.short_votes.len(),
            Side::Short => self.long_votes.len(),
        }
    }

    /// True when the evidence supports a long AND a short with enough
    /// breadth on each side that it cannot pick one.
    ///
    /// A coin like this is not two coins: a same-size opposing open on a
    /// held position FLIPS it and clears its stop and take-profit, so the
    /// position would close without the Queen asking and without any
    /// protection. The quorum refuses the coin rather than let it be traded
    /// on both sides.
    pub fn balanced(&self) -> bool {
        self.long_votes.len() >= MIN_AGREEMENTS && self.short_votes.len() >= MIN_AGREEMENTS
    }
}

/// Combine every channel's vote for `coin`.
///
/// A `missing` memo or an absent key contributes nothing (neutral, not
/// bearish).
///
/// Only memos about this coin count. Pooling every memo into every report
/// would let one coin's evidence gate a different coin's trade.
///
/// Each channel votes once per side. The positioning channel's keys are
/// added and the SIGN of that sum is its vote. The price-structure channel
/// is handled apart from the others because its two readings are
/// complementary per side, not two numbers to add: a long is supported by a
/// rising trend OR by a washed-out setup, and a short by a falling trend OR
/// by an overbought setup. So it votes for a side when EITHER reading
/// supports that side, and a coin that is rising AND overbought supports a
/// long (on the trend) and a short (on the setup) at the same time.
pub fn evidence_report(coin: &str, memos: &[WorkerMemo]) -> EvidenceReport {
    let mut long_votes: Vec<&'static str> = Vec::new();
    let mut short_votes: Vec<&'static str> = Vec::new();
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
        match total.signum() {
            1 => long_votes.push(channel),
            -1 => short_votes.push(channel),
            _ => {}
        }
    }

    // The price-structure channel: both readings, one vote per side.
    let mut trend = 0i32;
    let mut setup = 0i32;
    let mut spoke_structure = false;
    for memo in memos {
        if memo.coin != coin {
            continue;
        }
        for key in PRICE_STRUCTURE_KEYS {
            if let Some(value) = memo.numbers.get(key) {
                spoke_structure = true;
                let s = sign(*value);
                if key == "trend" {
                    trend = s;
                } else {
                    setup = s;
                }
            }
        }
    }
    if spoke_structure {
        covered = true;
        // A long is supported by a rising trend or a washed-out setup; a
        // short by a falling trend or an overbought setup.
        if trend > 0 || setup > 0 {
            long_votes.push("price-structure");
        }
        if trend < 0 || setup < 0 {
            short_votes.push("price-structure");
        }
    }

    EvidenceReport {
        coin: coin.to_string(),
        long_votes,
        short_votes,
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
/// The quorum COUNTS the channels that agree with the side. It does not sum
/// their signed votes: under a sum, one opposing channel destroyed one
/// agreeing channel, which in a broad uptrend refused exactly the trades the
/// market was offering — a long's rising price structure cancelled its
/// positive-funding positioning read. A disagreement is now reported as a
/// disagreement, not subtracted from the agreement.
///
///   - no evidence at all refuses the trade;
///   - evidence that cannot pick a side refuses the trade;
///   - fewer than two agreeing channels refuses the trade;
///   - otherwise the trade stands, sized by the number of agreeing channels.
pub fn verdict(report: &EvidenceReport, side: Side) -> Verdict {
    if !report.covered {
        // No evidence is not evidence against, but it is not evidence for
        // either. The coin was sensed and every channel failed, so there is
        // nothing to size the trade on.
        return Verdict::TooWeak;
    }
    if report.balanced() {
        // The evidence supports both sides with enough breadth on each that
        // it cannot pick one. Trading it either way risks an accidental
        // flip, so the coin is refused.
        return Verdict::TooWeak;
    }
    if report.agreements(side) == 0 && report.oppositions(side) > 0 {
        // Nothing supports the side and something opposes it outright.
        return Verdict::OpposesSide;
    }
    if report.agreements(side) < MIN_AGREEMENTS {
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
/// channels there is no new risk; three or more keep the Queen's size.
///
/// The count is the number of channels supporting the side, so a long and a
/// short of the same breadth earn the same size.
pub fn size_multiplier(agreements: usize) -> Decimal {
    match agreements {
        0 | 1 => Decimal::ZERO,
        2 => Decimal::new(5, 1),
        _ => Decimal::ONE,
    }
}

/// The clamped notional: scaled, then rounded down to cents so a clamp never
/// over-allocates.
pub fn clamped_size(size: Decimal, agreements: usize) -> Decimal {
    (size * size_multiplier(agreements)).round_dp_with_strategy(2, RoundingStrategy::ToZero)
}
