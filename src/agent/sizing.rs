//! Quorum sizing: combine the channel memos into one evidence report. The
//! arithmetic is deterministic; the worker only supplies the numbers.

use crate::agent::types::Action;
use crate::agent::workers::WorkerMemo;
use crate::exchange::types::Side;
use crate::ledger::Position;
use rust_decimal::Decimal;

/// The realised move in units of the risk taken at open: profit divided by
/// the entry-to-stop distance. `None` when the position has no stop, the
/// stop is on the wrong side, or the risk is zero — there is no denominator.
#[must_use]
pub fn profit_r(pos: &Position, mark: Decimal) -> Option<Decimal> {
    let stop = pos.stop_px?;
    let entry = pos.entry;
    if entry.is_zero() {
        return None;
    }
    let (risk, moved) = match pos.side {
        Side::Long => (entry - stop, mark - entry),
        Side::Short => (stop - entry, entry - mark),
    };
    if risk <= Decimal::ZERO {
        return None;
    }
    Some(moved / risk)
}

/// True when a discretionary close would realise less than `min_profit_r`
/// and the position is not yet stale enough to force its way out.
///
/// Losses, trims, positions with no stop, and stale positions always pass.
/// A full-size trim is a close; `book::floor_veto` resolves that before
/// calling here, because the order builder clamps a trim up to the whole
/// position.
///
/// `held_hours` is hours, not bars: the only clock the engine has is wall
/// time, and the thesis records a timestamp.
#[must_use]
pub fn would_veto_close(
    pos: &Position,
    mark: Decimal,
    action: Action,
    min_profit_r: f64,
    held_hours: u64,
    stale_hours: u64,
) -> bool {
    if action != Action::Close {
        return false;
    }
    let Some(r) = profit_r(pos, mark) else {
        return false;
    };
    let min = Decimal::try_from(min_profit_r).unwrap_or(Decimal::ZERO);
    if r <= Decimal::ZERO || r >= min {
        return false;
    }
    // `0` means "no stale escape": the floor stands. Turning the floor off
    // is `AGENT_MIN_PROFIT_R=0`, which is the documented switch, not this one.
    if stale_hours > 0 && held_hours >= stale_hours {
        return false;
    }
    true
}

/// The channels that speak, and the keys each one speaks.
///
/// A channel is one worker on one shift. It may report more than one key,
/// but it casts ONE vote: the keys are added and the SIGN of that sum is
/// the channel's vote.
///
/// Positioning is deliberately not a channel. In 461 of 495 live reports its
/// `oi_delta_sign` was 0, and the 34 non-zero readings came from two
/// `/openInterest` calls seconds apart. Counting that as a vote let a
/// seconds-apart tick supply the second agreement. Funding and open interest
/// stay as sizing and telemetry inputs; they do not vote.
///
/// `structure-15m` is the v9 long confirmation, computed by the code from
/// completed bars: a rising 15m low sequence, a close above the 15m EMA20,
/// and expanding volume. It votes long when the reading is present and
/// positive. The 1h lower-low reading is a veto, not a vote, and is not
/// listed here.
const CHANNEL_KEYS: [(&str, &[&str]); 2] = [
    ("flow", &["news_sentiment"]),
    ("structure-15m", &["reclaim"]),
];

/// The price-structure channel reports two readings, and they are
/// complementary per side rather than competing: a long is supported by a
/// washed-out setup (`setup>0`), or by an up-trend the code's 15m reclaim
/// confirmed (`trend>0` and `reclaim>0`); a short by an overbought/
/// distributing setup only — a falling trend is drift, not a fade. So the
/// channel votes for a side when a reading supports that side, and it can
/// support both sides at once.
const PRICE_STRUCTURE_KEYS: [&str; 2] = ["trend", SETUP_KEY];

/// The key the price-structure channel reports for the SETUP reading: is
/// this coin washed out (a good entry for a long) or extended (a good entry
/// for a short). The channel reports BOTH this and the direction, and the
/// quorum counts each reading on its own side.
pub const SETUP_KEY: &str = "setup";

/// How many channels must support a side before new risk is allowed.
pub const MIN_AGREEMENTS: usize = 2;

/// How many coin-specific mentions a flow memo needs before it votes. A macro
/// headline that merely names the sector is not evidence about this coin, and
/// in the live record `news_sentiment` was -1 in 335 of 487 reports: a regime
/// proxy, not a coin signal. Two independent mentions is the floor.
pub const NEWS_MIN_MENTIONS: usize = 2;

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

    /// One line naming what the code counted for and against `side`:
    /// `short: votes=[flow] 1/2, opposing=[]`.
    ///
    /// The veto text is how the Queen and the dashboard learn why a trade
    /// was refused, so it names the actual count instead of leaving the
    /// reader to reconstruct it from the debug log.
    #[must_use]
    pub fn side_tally(&self, side: Side) -> String {
        let (name, votes, against) = match side {
            Side::Long => ("long", &self.long_votes, &self.short_votes),
            Side::Short => ("short", &self.short_votes, &self.long_votes),
        };
        let list = |items: &[&str]| {
            if items.is_empty() {
                "none".to_string()
            } else {
                items.join(",")
            }
        };
        format!(
            "{name}: votes=[{}] {}/{MIN_AGREEMENTS}, opposing=[{}]",
            list(votes),
            votes.len(),
            list(against),
        )
    }

    /// True when the evidence supports a long AND a short with enough
    /// breadth on each side that it cannot pick one.
    ///
    /// A coin like this is not two coins: a same-size opposing open on a
    /// held position FLIPS it and clears its stop and take-profit, so the
    /// position would close without the Queen asking and without any
    /// protection. The quorum refuses the coin rather than let it be traded
    /// on both sides.
    ///
    /// With only two voting channels this is unreachable, but it is kept: it
    /// is the guard that must hold the day a third channel is added, and the
    /// cost of keeping it is one comparison.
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
/// Each channel votes once per side. Funding and open interest are sizing and
/// telemetry inputs, not quorum channels.
/// The price-structure channel is handled apart from the others because its
/// two readings are complementary per side, not two numbers to add: a long is
/// supported by a rising trend OR by a washed-out setup, and a short by an
/// overbought setup only (a falling trend is drift, not a fade). So it votes
/// for a side when EITHER reading supports that side, and a coin that is
/// rising AND overbought supports a long (on the trend) and a short (on the
/// setup) at the same time.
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
        // A flow vote must be about this coin, not the regime. Absent count
        // abstains: the fail-closed direction.
        if channel == "flow" {
            let mentions = memos
                .iter()
                .filter(|m| m.coin == coin)
                .filter_map(|m| m.numbers.get("mentions").copied())
                .fold(0.0_f64, f64::max);
            if mentions < NEWS_MIN_MENTIONS as f64 {
                continue;
            }
        }
        let mut total = 0i32;
        let mut spoke = false;
        for memo in memos {
            if memo.coin != coin {
                continue;
            }
            for key in keys {
                if let Some(value) = memo.numbers.get(*key) {
                    spoke = true;
                    total += sign(*value);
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
    let mut reclaim = 0i32;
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
        if let Some(value) = memo.numbers.get("reclaim") {
            reclaim = sign(*value);
        }
    }
    if spoke_structure {
        covered = true;
        // A long is supported by a washed-out setup, or by an up-trend the
        // code's 15m reclaim confirmed. A rising trend alone is context, not
        // an entry. A short is supported only by an overbought setup.
        if setup > 0 || (trend > 0 && reclaim > 0) {
            long_votes.push("price-structure");
        }
        if setup < 0 {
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

/// The board-level screen: what the quorum says about every coin this cycle
/// sensed, and whether any of them could take a side.
///
/// This is the label the perception gate is trying to predict. It is computed
/// from the memos the cycle already collected, so it costs one pass of
/// arithmetic and can be archived every cycle the deep loop reached — a dense
/// target, unlike "did a fill happen within two hours", which is 3% of ticks.
#[must_use]
pub fn board_screen(memos: &[WorkerMemo], cycle_ms: i64) -> serde_json::Value {
    let mut coins: Vec<&str> = Vec::new();
    for memo in memos {
        if !memo.coin.is_empty() && !coins.contains(&memo.coin.as_str()) {
            coins.push(memo.coin.as_str());
        }
    }
    let mut opportunity = false;
    let rows: Vec<serde_json::Value> = coins
        .iter()
        .map(|coin| {
            let report = evidence_report(coin, memos);
            if verdict(&report, Side::Long) == Verdict::Allow
                || verdict(&report, Side::Short) == Verdict::Allow
            {
                opportunity = true;
            }
            serde_json::json!({
                "coin": coin,
                "long": report.long_votes,
                "short": report.short_votes,
                "covered": report.covered,
                "sensed": report.sensed,
            })
        })
        .collect();
    serde_json::json!({
        "cycle_ms": cycle_ms,
        "opportunity": opportunity,
        "coins": rows,
    })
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

/// The code's location check for a short. The short is either allowed by
/// location, allowed by a confirmed breakdown, or refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShortLocationVeto {
    AllowedAboveFloor,
    ConfirmedBreakdown,
    MissingRange,
    ShortAtRangeExtreme,
}

/// Refuse a short at an oversold location unless it is a confirmed breakdown.
/// A missing reading is never permission to short.
#[must_use]
pub fn short_location_veto(memos: &[WorkerMemo], coin: &str) -> ShortLocationVeto {
    match structure_1h_range_reading(memos, coin) {
        Some(position) if position >= crate::agent::levels::SHORT_RANGE_FLOOR => {
            ShortLocationVeto::AllowedAboveFloor
        }
        Some(_) => {
            if memos.iter().any(|memo| {
                memo.coin == coin
                    && memo.name == "structure-1h"
                    && memo
                        .numbers
                        .get("breakdown_confirmed")
                        .is_some_and(|value| *value > 0.0)
            }) {
                ShortLocationVeto::ConfirmedBreakdown
            } else {
                ShortLocationVeto::ShortAtRangeExtreme
            }
        }
        None => ShortLocationVeto::MissingRange,
    }
}

/// True when the code's 1h structure read says this coin is still making
/// lower lows. That reading is a veto on a new long, not a quorum vote: the
/// playbook refuses a long into falling structure even when the 15m tape
/// confirms an entry.
#[must_use]
pub fn structure_1h_lower_lows(memos: &[WorkerMemo], coin: &str) -> bool {
    memos.iter().any(|m| {
        m.coin == coin
            && m.name == "structure-1h"
            && m.numbers.get("lower_lows").is_some_and(|v| *v > 0.0)
    })
}

/// True when the 1h structure memo says the reading could not be taken at
/// all. The veto text differs: a feed that is down is not falling structure.
#[must_use]
pub fn structure_1h_unknown(memos: &[WorkerMemo], coin: &str) -> bool {
    memos.iter().any(|m| {
        m.coin == coin
            && m.name == "structure-1h"
            && m.numbers.get("unknown").is_some_and(|v| *v > 0.0)
    })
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

/// The `structure-1h` memo's range position for `coin`, when present.
#[must_use]
pub(crate) fn structure_1h_range_reading(memos: &[WorkerMemo], coin: &str) -> Option<f64> {
    range_reading_from(memos, coin, Some("structure-1h"))
}

/// True when the memo set has no usable 1h reading for `coin`: no
/// `structure-1h` memo, or one without `range_pos_1h` and without the
/// unreadable flag. An unreadable memo is already a long veto; re-fetching it
/// every cycle would only repeat the failure.
#[must_use]
pub fn structure_1h_needs_refresh(memos: &[WorkerMemo], coin: &str) -> bool {
    !memos.iter().any(|memo| {
        memo.coin == coin
            && memo.name == "structure-1h"
            && (memo.numbers.contains_key("range_pos_1h")
                || memo
                    .numbers
                    .get("unknown")
                    .is_some_and(|value| *value > 0.0))
    })
}

/// The reported 1h range position for `coin`, when one exists.
/// 0 is the range low, 1 the high. This reads any memo and is telemetry;
/// the gate uses `structure_1h_range_reading` so a worker memo cannot supply
/// the gate's reading.
#[must_use]
pub fn range_reading(coin: &str, memos: &[WorkerMemo]) -> Option<f64> {
    range_reading_from(memos, coin, None)
}

fn range_reading_from(memos: &[WorkerMemo], coin: &str, name: Option<&str>) -> Option<f64> {
    let mut reading: Option<f64> = None;
    for memo in memos {
        if memo.coin != coin || name.is_some_and(|name| memo.name != name) {
            continue;
        }
        if let Some(value) = memo.numbers.get("range_pos_1h").copied() {
            if value.is_finite() {
                reading = Some(value);
            }
        }
    }
    reading
}

/// True when the gate is configured to require a range reading and this coin
/// has none. A missing reading used to mean "not a chase" and let the entry
/// through; fail-closed is the opposite: no reading, no new risk.
#[must_use]
pub fn missing_range_veto(memos: &[WorkerMemo], coin: &str, required: bool) -> bool {
    required && structure_1h_range_reading(memos, coin).is_none()
}
