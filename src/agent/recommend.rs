//! Recommendation cards: one per sensed coin.
//!
//! Three layers, one job each. **Code** computes the canonical readings once
//! and turns them into a card. **Laya** answers a side for the coin, which
//! becomes the card's recommendation. **The Queen** reads the cards and
//! chooses what to trade — or whether to trade at all.
//!
//! A card places no order and refuses nothing. It carries the numbers the
//! recommendation was made on, so the Queen can see when the recommendation
//! and the tape disagree, and override it if she thinks the tape is right.
//! The only refusals in the engine are order-integrity checks; this module is
//! not one of them.

use std::fmt::Write as _;

use crate::agent::metrics::ClassStat;
use crate::agent::playbook_review::TapeRow;
use crate::agent::sizing::{self, Verdict};
use crate::agent::workers::WorkerMemo;
use crate::exchange::types::Side;
use crate::market::indicators::RANGE_POSITION_BARS;

/// The block header the Queen reads above the cards.
pub const HEADER: &str =
    "RECOMMENDATION (code + Laya; advice only — accept, hold, or check with a worker):";

/// Laya's side for one coin. `side: None` is `HOLD`.
#[derive(Debug, Clone, PartialEq)]
pub struct Recommendation {
    pub coin: String,
    pub side: Option<Side>,
    /// The probability of the answer given; the number the gate reads.
    pub conviction: f64,
    /// The wire label: `LONG`, `SHORT` or `HOLD`.
    pub label: String,
    pub answer_confidence: f64,
    pub confidence: f64,
    pub flags: Vec<String>,
}

impl Recommendation {
    /// True when this is a confident `HOLD`.
    ///
    /// Both halves are required: the label must be `HOLD`, and its own
    /// probability must clear the gate. A coin flip is not a screening
    /// result, and a `HOLD` below the gate is a lean the Queen still sees.
    ///
    /// A per-coin `HOLD` is advice about the coin, never a per-trade veto: the
    /// cycle fast path is the only reader, and it fires only when every sensed
    /// coin is a confirmed `HOLD`.
    #[must_use]
    pub fn is_hold(&self, gate: f64) -> bool {
        self.side.is_none() && self.label == "HOLD" && self.answer_confidence >= gate
    }
}

/// The channels the code counted for each side, and what it made of them.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Votes {
    pub long: Vec<String>,
    pub short: Vec<String>,
    pub long_verdict: Option<Verdict>,
    pub short_verdict: Option<Verdict>,
}

/// The canonical readings the card carries.
///
/// Every field is `Option` on purpose: a reading that could not be computed is
/// unknown, never a zero and never permission to trade.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Readings {
    pub last: Option<f64>,
    pub rsi_1h: Option<f64>,
    /// The last close in the gate's 50-bar 1h range.
    pub range_pos_1h: Option<f64>,
    pub slope_1h_pct: Option<f64>,
    pub lower_lows_1h: Option<f64>,
    pub breakdown_1h: Option<bool>,
    pub rsi_15m: Option<f64>,
    pub reclaim: Option<bool>,
    pub higher_lows_15m: Option<f64>,
    pub volume_ratio_15m: Option<f64>,
    pub volume_ratio_bars: usize,
    pub atr_15m_pct: Option<f64>,
    pub funding: Option<f64>,
    /// What the code reads as the setup: `+1` washed out (long), `-1`
    /// overbought (short), `0` neither. Display only: `evidence_report` still
    /// counts the worker's own `setup` vote.
    pub setup_code: Option<f64>,
    /// The `setup` number the price-structure worker reported.
    pub setup_worker: Option<f64>,
}

/// The flow channel's reading: direction and how many coin-specific mentions
/// it was based on.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FlowReading {
    pub sentiment: Option<f64>,
    pub mentions: Option<f64>,
}

/// One coin's card.
#[derive(Debug, Clone, PartialEq)]
pub struct RecommendationCard {
    pub coin: String,
    /// `None` is `HOLD`. Use [`Self::label`] to tell a `HOLD` from no reading.
    pub side: Option<Side>,
    /// Laya's wire label (`LONG`/`SHORT`/`HOLD`), or `None` when the coin got
    /// no recommendation — the judge failed, or no judge is configured. A
    /// failed reading must not render as a confident `HOLD`.
    pub label: Option<String>,
    pub conviction: f64,
    pub votes: Votes,
    pub readings: Readings,
    pub flow: FlowReading,
    /// The book's record per setup class. The Queen declares the class, so the
    /// card states the whole book rather than guess which one she will name.
    pub class_stats: Vec<ClassStat>,
    /// The round-trip cost as a fraction of the stop. `None` until a stop
    /// exists: the card does not invent the stop the Queen has not chosen.
    pub cost_ratio: Option<f64>,
    /// The ratio above which the card warns. The old hard 0.35 refusal is a
    /// warning now; only a stop inside one round trip is refused downstream.
    pub cost_warn: f64,
    /// The voting channels the paid fan-out did not run for this coin.
    ///
    /// The code's structure readings cover every coin on the board, but the
    /// `flow` and `price-structure` workers only cover the fan-out. Empty when
    /// both ran. Without this, `0/2` reads as "both channels looked and
    /// abstained" when one of them never ran — the difference between "no
    /// evidence" and "evidence against".
    pub missing_workers: Vec<String>,
    /// One line per reading that does not support the card's side.
    pub reasons: Vec<String>,
}

impl RecommendationCard {
    /// True when Laya recommended holding this coin. A card with no reading
    /// at all is not a hold.
    #[must_use]
    pub fn is_hold(&self) -> bool {
        self.label.as_deref() == Some("HOLD")
    }

    /// Attach a measured round-trip cost ratio and its warning.
    ///
    /// The builder cannot know the stop the Queen has not chosen yet, so a
    /// card carries the threshold only. A caller that does have a stop — the
    /// execution journal, a dashboard — can attach the measured ratio, and the
    /// card gains the warning as a reason when the stop is expensive.
    #[must_use]
    pub fn with_cost(mut self, cost_ratio: Option<f64>) -> Self {
        self.cost_ratio = cost_ratio;
        if let Some(cost) = cost_ratio {
            if cost > self.cost_warn {
                self.reasons
                    .push(format!("cost {}R of the stop", hundredths(Some(cost))));
            }
        }
        self
    }
}

/// The first memo for `coin` with `name`.
fn memo<'a>(memos: &'a [WorkerMemo], coin: &str, name: &str) -> Option<&'a WorkerMemo> {
    memos.iter().find(|m| m.coin == coin && m.name == name)
}

/// A number from one named memo for this coin.
fn number(memos: &[WorkerMemo], coin: &str, name: &str, key: &str) -> Option<f64> {
    memo(memos, coin, name).and_then(|m| m.numbers.get(key).copied())
}

/// The flow channel's reading for this coin: its direction and how many
/// coin-specific mentions it was based on.
fn flow_reading(memos: &[WorkerMemo], coin: &str) -> FlowReading {
    let flow = memo(memos, coin, "flow");
    FlowReading {
        sentiment: flow.and_then(|m| m.numbers.get("news_sentiment").copied()),
        mentions: flow.and_then(|m| m.numbers.get("mentions").copied()),
    }
}

/// The code's setup reading: `+1` when the 1h reading is washed out, `-1` when
/// it is extended, `0` otherwise. `None` when neither input exists.
///
/// The thresholds are code-owned, and this number is display only: the quorum
/// keeps counting the worker's `setup`, and the card flags a disagreement
/// instead of silently rewriting the vote.
fn setup_code(rsi_1h: Option<f64>, range_pos_1h: Option<f64>) -> Option<f64> {
    if rsi_1h.is_none() && range_pos_1h.is_none() {
        return None;
    }
    let washed_out =
        rsi_1h.is_some_and(|rsi| rsi <= 30.0) || range_pos_1h.is_some_and(|range| range <= 0.20);
    let extended =
        rsi_1h.is_some_and(|rsi| rsi >= 70.0) || range_pos_1h.is_some_and(|range| range >= 0.90);
    Some(if washed_out {
        1.0
    } else if extended {
        -1.0
    } else {
        0.0
    })
}

/// Build one card per tape row, in the tape's order.
#[must_use]
pub fn build_cards(
    tape: &[TapeRow],
    memos: &[WorkerMemo],
    stats: &[ClassStat],
    recs: &[Recommendation],
    cost_warn: f64,
) -> Vec<RecommendationCard> {
    tape.iter()
        .map(|row| build_card(row, memos, stats, recs, cost_warn))
        .collect()
}

fn build_card(
    row: &TapeRow,
    memos: &[WorkerMemo],
    stats: &[ClassStat],
    recs: &[Recommendation],
    cost_warn: f64,
) -> RecommendationCard {
    let coin = row.coin.as_str();
    let report = sizing::evidence_report(coin, memos);
    let recommendation = recs.iter().find(|rec| rec.coin == coin);

    let range_pos_1h = number(memos, coin, "structure-1h", "range_pos_1h").or(row.range_1h);
    let lower_lows_1h = number(memos, coin, "structure-1h", "lower_lows");
    let breakdown_1h = number(memos, coin, "structure-1h", "breakdown_confirmed").map(|v| v > 0.0);
    let reclaim = number(memos, coin, "structure-15m", "reclaim").map(|v| v > 0.0);
    let higher_lows_15m = number(memos, coin, "structure-15m", "higher_lows");
    // The memo's ratio is measured against the gate's baseline, the tape's
    // against its own ten bars; the card prints whichever number it carries,
    // with that number's denominator. With no 15m structure the tape can still
    // supply the reading, but only when it had 15m candles at all.
    let memo_volume = number(memos, coin, "structure-15m", "volume_ratio");
    let (volume_ratio_15m, volume_ratio_bars) = match memo_volume {
        Some(ratio) => (
            Some(ratio),
            number(memos, coin, "structure-15m", "volume_bars")
                .map_or(row.volume_ratio_bars, |bars| bars as usize),
        ),
        None => (
            row.rsi_15m.map(|_| row.volume_ratio_15m),
            row.volume_ratio_bars,
        ),
    };
    let setup_worker = number(memos, coin, "price-structure", "setup");
    let code_setup = setup_code(row.rsi_1h, range_pos_1h);

    let readings = Readings {
        last: Some(row.last),
        rsi_1h: row.rsi_1h,
        range_pos_1h,
        slope_1h_pct: row.slope_1h_pct,
        lower_lows_1h,
        breakdown_1h,
        rsi_15m: row.rsi_15m,
        reclaim,
        higher_lows_15m,
        volume_ratio_15m,
        volume_ratio_bars,
        atr_15m_pct: row.atr_15m_pct,
        funding: row.funding,
        setup_code: code_setup,
        setup_worker,
    };

    let side = recommendation.and_then(|rec| rec.side);
    let mut reasons = Vec::new();

    // A channel that never ran says nothing about the coin. Say so before the
    // readings, because it changes what the empty vote lists mean.
    let missing_workers: Vec<String> = ["flow", "price-structure"]
        .into_iter()
        .filter(|name| memo(memos, coin, name).is_none())
        .map(str::to_string)
        .collect();
    if !missing_workers.is_empty() {
        reasons.push(format!(
            "{} did not run for this coin",
            missing_workers.join(" and ")
        ));
    }

    if reclaim == Some(false) {
        reasons.push(format!(
            "reclaim not confirmed (hl={}, vol={})",
            count(higher_lows_15m),
            hundredths(volume_ratio_15m),
        ));
    }
    if let (Some(worker), Some(code)) = (setup_worker, code_setup) {
        if round_sign(worker) != round_sign(code) {
            reasons.push(format!(
                "worker setup {} not supported by the code (rsi {}, range {})",
                signed_int(worker),
                tenths(row.rsi_1h),
                hundredths(range_pos_1h),
            ));
        }
    }
    if code_setup == Some(-1.0) {
        reasons.push(format!("1h RSI {}", tenths(row.rsi_1h)));
    }
    // The two readings the old execution vetoes refused on now sit on the card
    // with their numbers. A `HOLD` line stays one line, so these are visible in
    // `card.reasons` and in the archive even when the card is a hold.
    if lower_lows_1h.is_some_and(|run| run >= crate::agent::levels::MIN_LOWER_LOWS_1H as f64) {
        reasons.push(format!("1h lower lows ({})", count(lower_lows_1h)));
    }
    if side == Some(Side::Short)
        && range_pos_1h.is_some_and(|range| range < crate::agent::levels::SHORT_RANGE_FLOOR)
        && breakdown_1h != Some(true)
    {
        reasons.push(format!(
            "short at the bottom of the 1h range ({}) without a confirmed breakdown",
            hundredths(range_pos_1h),
        ));
    }
    for stat in stats.iter().filter(|stat| stat.n == 0) {
        reasons.push(format!("no closed {} trades", stat.edge_class));
    }

    RecommendationCard {
        coin: row.coin.clone(),
        side,
        label: recommendation.map(|rec| rec.label.clone()),
        conviction: recommendation.map_or(0.0, |rec| rec.conviction),
        votes: Votes {
            long: report.long_votes.iter().map(|v| (*v).to_string()).collect(),
            short: report
                .short_votes
                .iter()
                .map(|v| (*v).to_string())
                .collect(),
            long_verdict: Some(sizing::verdict(&report, Side::Long)),
            short_verdict: Some(sizing::verdict(&report, Side::Short)),
        },
        readings,
        flow: flow_reading(memos, coin),
        class_stats: stats.to_vec(),
        cost_ratio: None,
        cost_warn,
        missing_workers,
        reasons,
    }
}

fn tenths(value: Option<f64>) -> String {
    value.map_or_else(|| "?".to_string(), |v| format!("{v:.1}"))
}

fn hundredths(value: Option<f64>) -> String {
    value.map_or_else(|| "?".to_string(), |v| format!("{v:.2}"))
}

fn signed_tenths(value: Option<f64>) -> String {
    value.map_or_else(|| "?".to_string(), |v| format!("{v:+.1}"))
}

fn signed_int(value: f64) -> String {
    format!("{:+}", round_sign(value))
}

/// The integer a −1/0/+1 reading stands for. Comparing the rounded integers
/// keeps the equality out of `f64`.
fn round_sign(value: f64) -> i64 {
    value.round() as i64
}

fn count(value: Option<f64>) -> String {
    value.map_or_else(|| "?".to_string(), |v| format!("{}", v.round() as i64))
}

fn reclaim_label(reclaim: Option<bool>) -> &'static str {
    match reclaim {
        Some(true) => "1",
        Some(false) => "0",
        None => "?",
    }
}

/// One compact line per card, plus a `why:` line for a `LONG`/`SHORT` card.
///
/// The whole board has to stay visible, so a `HOLD` is one line and a side
/// recommendation gets its reasons on a second. Nothing is truncated
/// mid-line: a card that does not fit the budget is a card the caller must
/// cap by sensing fewer coins, not one to cut in half.
#[must_use]
pub fn render(cards: &[RecommendationCard]) -> String {
    let mut out = String::new();
    for (index, card) in cards.iter().enumerate() {
        if index > 0 {
            out.push('\n');
        }
        let _ = write!(out, "- {}", compact_line(card));
        if card.side.is_some() {
            out.push_str("\n  why: ");
            if card.reasons.is_empty() {
                out.push_str("all readings agree on this side");
            } else {
                out.push_str(&card.reasons.join("; "));
            }
        }
    }
    out
}

fn compact_line(card: &RecommendationCard) -> String {
    let readings = &card.readings;
    let side = card.label.as_deref().unwrap_or("—");
    format!(
        "{} | Laya {} {:.2} | votes long=[{}] {}/{} short=[{}] {}/{} \
         | 1h rsi {} range {}/{} slope {} lower_lows {} \
         | 15m rsi {} hl {} vol {}/{} reclaim {} setup w{}/c{} atr {}% \
         | flow {}/{} | {} | {}{}",
        card.coin,
        side,
        card.conviction,
        card.votes.long.join(", "),
        card.votes.long.len(),
        sizing::MIN_AGREEMENTS,
        card.votes.short.join(", "),
        card.votes.short.len(),
        sizing::MIN_AGREEMENTS,
        tenths(readings.rsi_1h),
        hundredths(readings.range_pos_1h),
        RANGE_POSITION_BARS,
        signed_tenths(readings.slope_1h_pct),
        count(readings.lower_lows_1h),
        tenths(readings.rsi_15m),
        count(readings.higher_lows_15m),
        hundredths(readings.volume_ratio_15m),
        readings.volume_ratio_bars,
        reclaim_label(readings.reclaim),
        worker_setup(readings.setup_worker),
        code_setup(readings.setup_code),
        hundredths(readings.atr_15m_pct),
        signed_int_or_question(card.flow.sentiment),
        count(card.flow.mentions),
        class_summary(&card.class_stats),
        cost_label(card),
        missing_note(card),
    )
}

/// ` | not run: flow` when the fan-out did not cover this coin, else empty.
///
/// The card's `0/2` counts the channels that answered. Naming the ones that
/// were never asked keeps the count from reading as evidence against a coin.
fn missing_note(card: &RecommendationCard) -> String {
    if card.missing_workers.is_empty() {
        String::new()
    } else {
        format!(" | not run: {}", card.missing_workers.join(", "))
    }
}

/// `cost 0.21R` once a stop has been priced, `cost warn 0.35R` before.
fn cost_label(card: &RecommendationCard) -> String {
    card.cost_ratio.map_or_else(
        || format!("cost warn {}R", hundredths(Some(card.cost_warn))),
        |cost| {
            format!(
                "cost {}R (warn {}R)",
                hundredths(Some(cost)),
                hundredths(Some(card.cost_warn))
            )
        },
    )
}

/// `w1`, `w-1`, `w0`, or `w?` when the worker reported no setup.
fn worker_setup(value: Option<f64>) -> String {
    value.map_or_else(|| "?".to_string(), |v| format!("{}", v.round() as i64))
}

/// `c1`, `c-1`, `c0`, or `c?` when the code cannot read the setup.
fn code_setup(value: Option<f64>) -> String {
    value.map_or_else(|| "?".to_string(), |v| format!("{}", v.round() as i64))
}

fn signed_int_or_question(value: Option<f64>) -> String {
    value.map_or_else(|| "?".to_string(), signed_int)
}

/// The book's record, one `class n= w= avgR net` clause per class.
fn class_summary(stats: &[ClassStat]) -> String {
    if stats.is_empty() {
        return "no closed trades".to_string();
    }
    stats
        .iter()
        .map(|stat| {
            format!(
                "{} n={} w={} avgR {} net {:.2}",
                stat.edge_class,
                stat.n,
                stat.wins,
                hundredths(stat.avg_r),
                stat.net,
            )
        })
        .collect::<Vec<_>>()
        .join("; ")
}
