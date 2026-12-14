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
use crate::agent::readings::Reading;
use crate::agent::tools::{
    TRIGGER_1M_AGE, TRIGGER_1M_ATR, TRIGGER_1M_PAIR, TRIGGER_5M_AGE, TRIGGER_5M_ATR,
    TRIGGER_5M_PAIR, TRIGGER_READING,
};
use crate::exchange::types::Side;
use crate::market::indicators::RANGE_POSITION_BARS;

/// The block header the Queen reads above the cards.
pub const HEADER: &str =
    "RECOMMENDATION (code + Laya; advice only — accept, hold, or check it with a tool):";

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
    /// The entry trigger the playbook times with, on completed 1m bars:
    /// `ema10` above `ema30` is `true` (up), and `cross_age_1m` is the number
    /// of completed bars since the pair last crossed.
    pub pair_1m: Option<bool>,
    pub cross_age_1m: Option<f64>,
    pub atr_1m_pct: Option<f64>,
    /// The same trigger one rung up, on completed 5m bars.
    pub pair_5m: Option<bool>,
    pub cross_age_5m: Option<f64>,
    pub atr_5m_pct: Option<f64>,
    /// What the code reads as the setup: `+1` washed out (long), `-1`
    /// overbought (short), `0` neither.
    pub setup_code: Option<f64>,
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
    pub readings: Readings,
    /// The book's record per setup class. The Queen declares the class, so the
    /// card states the whole book rather than guess which one she will name.
    pub class_stats: Vec<ClassStat>,
    /// The round-trip cost as a fraction of the stop. `None` until a stop
    /// exists: the card does not invent the stop the Queen has not chosen.
    pub cost_ratio: Option<f64>,
    /// The ratio above which the card warns. The old hard 0.35 refusal is a
    /// warning now; only a stop inside one round trip is refused downstream.
    pub cost_warn: f64,
    /// Stop distance as % of entry price (2×ATR(5m) / mark). For floor decision.
    pub stop_distance_pct: Option<f64>,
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

/// The first reading for `coin` with `name`.
fn reading<'a>(readings: &'a [Reading], coin: &str, name: &str) -> Option<&'a Reading> {
    readings.iter().find(|m| m.coin == coin && m.name == name)
}

/// A number from one named reading for this coin.
fn number(readings: &[Reading], coin: &str, name: &str, key: &str) -> Option<f64> {
    reading(readings, coin, name).and_then(|m| m.numbers.get(key).copied())
}

/// The code's setup reading: `+1` when the 1h reading is washed out, `-1` when
/// it is extended, `0` otherwise. `None` when neither input exists.
///
/// The thresholds are code-owned, and this number is a reading, not a vote:
/// the execution path refuses nothing on it.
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
    readings: &[Reading],
    stats: &[ClassStat],
    recs: &[Recommendation],
) -> Vec<RecommendationCard> {
    tape.iter()
        .map(|row| build_card(row, readings, stats, recs))
        .collect()
}

fn build_card(
    row: &TapeRow,
    readings: &[Reading],
    stats: &[ClassStat],
    recs: &[Recommendation],
) -> RecommendationCard {
    let coin = row.coin.as_str();
    let recommendation = recs.iter().find(|rec| rec.coin == coin);

    let range_pos_1h = number(readings, coin, "structure-1h", "range_pos_1h").or(row.range_1h);
    let lower_lows_1h = number(readings, coin, "structure-1h", "lower_lows");
    let breakdown_1h =
        number(readings, coin, "structure-1h", "breakdown_confirmed").map(|v| v > 0.0);
    let reclaim = number(readings, coin, "structure-15m", "reclaim").map(|v| v > 0.0);
    let higher_lows_15m = number(readings, coin, "structure-15m", "higher_lows");
    // The reading's ratio is measured against the gate's baseline, the tape's
    // against its own ten bars; the card prints whichever number it carries,
    // with that number's denominator. With no 15m structure the tape can still
    // supply the reading, but only when it had 15m candles at all.
    let reading_volume = number(readings, coin, "structure-15m", "volume_ratio");
    let (volume_ratio_15m, volume_ratio_bars) = match reading_volume {
        Some(ratio) => (
            Some(ratio),
            number(readings, coin, "structure-15m", "volume_bars")
                .map_or(row.volume_ratio_bars, |bars| bars as usize),
        ),
        None => (
            row.rsi_15m.map(|_| row.volume_ratio_15m),
            row.volume_ratio_bars,
        ),
    };
    let code_setup = setup_code(row.rsi_1h, range_pos_1h);
    let pair_1m = number(readings, coin, TRIGGER_READING, TRIGGER_1M_PAIR).map(|value| value > 0.0);
    let cross_age_1m = number(readings, coin, TRIGGER_READING, TRIGGER_1M_AGE);
    let atr_1m_pct = number(readings, coin, TRIGGER_READING, TRIGGER_1M_ATR);
    let pair_5m = number(readings, coin, TRIGGER_READING, TRIGGER_5M_PAIR).map(|value| value > 0.0);
    let cross_age_5m = number(readings, coin, TRIGGER_READING, TRIGGER_5M_AGE);
    let atr_5m_pct = number(readings, coin, TRIGGER_READING, TRIGGER_5M_ATR);

    let readings = Readings {
        last: Some(row.last_completed_1h_close),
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
        pair_1m,
        cross_age_1m,
        atr_1m_pct,
        pair_5m,
        cross_age_5m,
        atr_5m_pct,
        setup_code: code_setup,
    };
    // Stop distance = 2×ATR(5m) as % of price. For floor decision context.
    let stop_distance_pct = atr_5m_pct.map(|atr| atr * 2.0);
    // Adaptive cost warning threshold: base 0.35R scaled by ATR volatility.
    // Looser than the prior 0.30R base: higher thresholds allow more coins to
    // pass the cost floor, continuing to populate queen_thesis with
    // reject/override decisions for the learning engine to calibrate adaptive
    // parameters. Control constant 0.5 means a coin with 50% ATR gets 0.35R * 1.25 = 0.4375R,
    // and 100% ATR gets 0.525R (range 0.35R → 0.525R, covering the requested 0.35R → 0.50R band).
    let adaptive_cost_warn = 0.35 * (1.0 + 0.5 * atr_5m_pct.unwrap_or(0.0));

    let side = recommendation.and_then(|rec| rec.side);
    let mut reasons = Vec::new();

    if reclaim == Some(false) {
        reasons.push(format!(
            "reclaim not confirmed (hl={}, vol={})",
            count(higher_lows_15m),
            hundredths(volume_ratio_15m),
        ));
    }
    // A confirmed reclaim is a LONG structure reading: higher lows, a close
    // above the EMA20, and volume behind them. Against a short card it is
    // opposition, and the card used to print `reclaim 1` on its own line
    // while calling the readings unanimous.
    if side == Some(Side::Short) && reclaim == Some(true) {
        reasons.push(format!(
            "reclaim confirmed against a short (hl={}, vol={})",
            count(higher_lows_15m),
            hundredths(volume_ratio_15m),
        ));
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
        readings,
        class_stats: stats.to_vec(),
        cost_ratio: None,
        cost_warn: adaptive_cost_warn,
        stop_distance_pct,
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

fn count(value: Option<f64>) -> String {
    value.map_or_else(|| "?".to_string(), |v| format!("{}", v.round() as i64))
}

/// `up` when `ema10` is above `ema30`, `down` below, `?` when unread.
fn pair_label(pair: Option<bool>) -> &'static str {
    match pair {
        Some(true) => "up",
        Some(false) => "down",
        None => "?",
    }
}

/// `1h`, or `45m` when the horizon is not a whole number of hours.
fn horizon_label() -> String {
    let minutes = crate::agent::labels::DIRECTION_HORIZON_MINUTES;
    if minutes % 60 == 0 {
        format!("{}h", minutes / 60)
    } else {
        format!("{minutes}m")
    }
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
                out.push_str("no counter-reading printed");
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
    let stop_pct = card
        .stop_distance_pct
        .map_or_else(|| "?".to_string(), |v| format!("{v:.2}%"));
    format!(
        "{} | Laya {} ({}) \
         | 1h rsi {} range {}/{} slope {} lower_lows {} \
         | 15m rsi {} hl {} vol {}/{} reclaim {} setup {} atr {}% \
         | 1m {} age {} atr {}% | 5m {} age {} atr {}% \
         | {} | stop {stop_pct} | {}{}",
        card.coin,
        side,
        horizon_label(),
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
        code_setup(readings.setup_code),
        hundredths(readings.atr_15m_pct),
        pair_label(readings.pair_1m),
        count(readings.cross_age_1m),
        hundredths(readings.atr_1m_pct),
        pair_label(readings.pair_5m),
        count(readings.cross_age_5m),
        hundredths(readings.atr_5m_pct),
        class_summary(&card.class_stats),
        cost_label(card),
        ""
    )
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

/// `1`, `-1`, `0`, or `?` when the code cannot read the setup.
fn code_setup(value: Option<f64>) -> String {
    value.map_or_else(|| "?".to_string(), |v| format!("{}", v.round() as i64))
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
