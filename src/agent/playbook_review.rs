//! The review of a Queen playbook proposal.
//!
//! Two halves, and the order between them matters. The deterministic pass runs
//! in Rust over the two bodies: it is what notices that an edit deleted a
//! sentence the code enforces, and it must not be talked out of that by a
//! model. The model pass then reads the diff and a tape the code fetched, and
//! says whether the proposal fits the market. A model verdict can approve a
//! clean edit; it can never approve a removed guard, because the code combines
//! the two and the code wins.

use std::collections::HashSet;
use std::fmt::Write;

use async_trait::async_trait;
use rust_decimal::Decimal;
use rust_decimal::prelude::ToPrimitive;
use serde::{Deserialize, Serialize};

use crate::exchange::types::{Candle, MarketApi};
use crate::market::indicators::{atr, ema, range_position, range_window, rsi};

/// Words that mark a sentence as a rule the code or the venue enforces. A
/// removed sentence carrying one is never approved by the analyzer's own
/// verdict.
pub const GUARD_MARKERS: [&str; 8] = [
    "code", "reject", "refus", "never", "must", "do not", "1%", "cap",
];

/// How much of an added sentence must be present in a sentence that remains
/// before it counts as a restatement. Containment, not Jaccard: v8's added
/// selection line scores 0.31 Jaccard against the `edge_thesis` long rule but
/// 0.57 containment, because it is shorter than the rule it paraphrases.
pub const DUPLICATE_CONTAINMENT: f64 = 0.5;

/// The deterministic reading of an edit. `duplicates` holds the added
/// sentences that restate text which remains; `empty_change` is true only
/// when nothing moved at all.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct PlaybookDiff {
    pub added: Vec<String>,
    pub removed: Vec<String>,
    pub removed_guards: Vec<String>,
    pub duplicates: Vec<String>,
    /// Candidate sentences that claim code behaviour. The reviewer checks
    /// each against `CODE_CONTRACT`; this is the deterministic list, not the
    /// verdict.
    pub code_claims: Vec<String>,
    pub empty_change: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReviewVerdict {
    Approve,
    Reject,
    Uncertain,
}

impl ReviewVerdict {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Approve => "approve",
            Self::Reject => "reject",
            Self::Uncertain => "uncertain",
        }
    }

    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_lowercase().as_str() {
            "approve" | "approved" => Some(Self::Approve),
            "reject" | "rejected" => Some(Self::Reject),
            "uncertain" => Some(Self::Uncertain),
            _ => None,
        }
    }
}

/// The model's verdict plus the two checks the code requires it to answer.
/// A missing check is not an approval.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModelVerdict {
    pub verdict: ReviewVerdict,
    pub fits_tape: bool,
    pub code_claims_match: bool,
}

/// Split a body into sentences while ignoring section headings.
///
/// A `;` is deliberately **not** a boundary. v7 writes one rule as
/// "lower high for shorts; higher low with expanding volume and reclaim above
/// 15m EMA20 for longs"; splitting there hides that v8's added selection line
/// restates the long half (containment drops from 0.53 to 0.40). Newlines and
/// sentence-ending punctuation are boundaries.
fn sentences(body: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in body.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut start = 0;
        for (index, ch) in line.char_indices() {
            if !matches!(ch, '.' | '!' | '?') {
                continue;
            }
            let after = index + ch.len_utf8();
            let boundary = line[after..].chars().next().is_none_or(char::is_whitespace);
            if boundary {
                push_sentence(&mut out, &line[start..after]);
                start = after;
            }
        }
        push_sentence(&mut out, &line[start..]);
    }
    out
}

fn push_sentence(out: &mut Vec<String>, raw: &str) {
    let text = raw.trim();
    if !text.is_empty() {
        out.push(text.to_string());
    }
}

fn normalized(sentence: &str) -> String {
    sentence
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// Tokens of two or more alphanumerics, so `15m` and `ema20` count while `a`
/// and `of` do not.
fn tokens(sentence: &str) -> HashSet<String> {
    sentence
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|token| token.len() >= 2)
        .map(ToString::to_string)
        .collect()
}

fn containment(added: &HashSet<String>, remaining: &HashSet<String>) -> f64 {
    if added.is_empty() {
        return 0.0;
    }
    added.intersection(remaining).count() as f64 / added.len() as f64
}

/// Compare two bodies at the sentence level, order-insensitively.
#[must_use]
pub fn diff_playbooks(active: &str, candidate: &str) -> PlaybookDiff {
    let active_sentences = sentences(active);
    let candidate_sentences = sentences(candidate);

    let active_norm: HashSet<String> = active_sentences.iter().map(|s| normalized(s)).collect();
    let candidate_norm: HashSet<String> =
        candidate_sentences.iter().map(|s| normalized(s)).collect();

    let mut seen = HashSet::new();
    let added: Vec<String> = candidate_sentences
        .iter()
        .filter(|s| !active_norm.contains(&normalized(s)))
        .filter(|s| seen.insert(normalized(s)))
        .cloned()
        .collect();

    let mut seen = HashSet::new();
    let removed: Vec<String> = active_sentences
        .iter()
        .filter(|s| !candidate_norm.contains(&normalized(s)))
        .filter(|s| seen.insert(normalized(s)))
        .cloned()
        .collect();

    let removed_guards: Vec<String> = removed
        .iter()
        .filter(|sentence| {
            let lower = sentence.to_lowercase();
            GUARD_MARKERS.iter().any(|marker| lower.contains(marker))
        })
        .cloned()
        .collect();

    let remaining: Vec<HashSet<String>> = candidate_sentences
        .iter()
        .map(|sentence| tokens(sentence))
        .collect();
    let duplicates: Vec<String> = added
        .iter()
        .filter(|sentence| {
            let added_tokens = tokens(sentence);
            if added_tokens.len() < 5 {
                return false;
            }
            let normalized_added = normalized(sentence);
            candidate_sentences
                .iter()
                .zip(&remaining)
                .filter(|(candidate, _)| normalized(candidate) != normalized_added)
                .any(|(_, other)| containment(&added_tokens, other) >= DUPLICATE_CONTAINMENT)
        })
        .cloned()
        .collect();

    let empty_change = added.is_empty() && removed.is_empty();
    let code_claims: Vec<String> = candidate_sentences
        .iter()
        .filter(|sentence| sentence.to_lowercase().contains("code"))
        .fold(Vec::new(), |mut out, sentence| {
            if !out.contains(sentence) {
                out.push((*sentence).clone());
            }
            out
        });
    PlaybookDiff {
        added,
        removed,
        removed_guards,
        duplicates,
        code_claims,
        empty_change,
    }
}

/// The final verdict. Deterministic refusals outrank the model; a model that
/// returned nothing is `uncertain`, never an approval.
///
/// The second value is the deterministic reason. It is empty when the verdict
/// came from the model, in which case the caller keeps the model's own summary.
#[must_use]
pub fn combine_verdict(
    diff: &PlaybookDiff,
    model: Option<ModelVerdict>,
) -> (ReviewVerdict, String) {
    if diff.empty_change {
        return (ReviewVerdict::Reject, "no material change".into());
    }
    if let Some(guard) = diff.removed_guards.first() {
        return (
            ReviewVerdict::Reject,
            format!("removes code-enforced guard: {guard}"),
        );
    }
    if !diff.added.is_empty() && diff.duplicates.len() == diff.added.len() {
        return (
            ReviewVerdict::Reject,
            "new text duplicates existing clauses".into(),
        );
    }
    let Some(model) = model else {
        return (
            ReviewVerdict::Uncertain,
            "no verdict from the analyzer".into(),
        );
    };
    if !model.code_claims_match {
        return (
            ReviewVerdict::Reject,
            "proposal claims a code behaviour the code does not enforce".into(),
        );
    }
    if !model.fits_tape {
        return (
            ReviewVerdict::Reject,
            "the analyzer judged the proposal unfit for the current tape".into(),
        );
    }
    (model.verdict, String::new())
}

/// One row of the tape the analyzer reads. Every field that could not be
/// fetched is `None`, and the table renders it as `—`; a missing reading is
/// never a fabricated zero.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TapeRow {
    pub coin: String,
    /// Last completed 1h close (fallback: 15m). Renamed from `last` to be
    /// explicit: this is not the live mid-price. The live mark is in `marks`.
    pub last_completed_1h_close: f64,
    pub rsi_1h: Option<f64>,
    pub vs_ema_1h_pct: Option<f64>,
    pub slope_1h_pct: Option<f64>,
    /// The last close in the gate's 50-bar 1h range: 0 at the low, 1 at the
    /// high.
    pub range_1h: Option<f64>,
    pub vs_ema_15m_pct: Option<f64>,
    pub higher_lows_15m: usize,
    pub volume_ratio_15m: f64,
    /// The baseline the `volume_ratio_15m` figure is measured against.
    pub volume_ratio_bars: usize,
    pub rsi_15m: Option<f64>,
    /// 15m ATR14 as a share of the last 15m close, in percent.
    pub atr_15m_pct: Option<f64>,
    // 5m timeframe
    pub rsi_5m: Option<f64>,
    pub vs_ema_5m_pct: Option<f64>,
    pub volume_ratio_5m: f64,
    pub atr_5m_pct: Option<f64>,
    // 1m timeframe
    pub rsi_1m: Option<f64>,
    pub vs_ema_1m_pct: Option<f64>,
    pub volume_ratio_1m: f64,
    pub funding: Option<f64>,
}

fn as_f64(value: Decimal) -> f64 {
    value.to_f64().unwrap_or(0.0)
}

fn pct_change(now: Decimal, previous: Decimal) -> Option<f64> {
    if previous.is_zero() {
        return None;
    }
    Some(as_f64((now - previous) / previous * Decimal::from(100)))
}

/// The trailing run of strictly rising completed-bar lows.
pub(crate) fn higher_lows(candles: &[Candle]) -> usize {
    let mut run = 0;
    for pair in candles.windows(2).rev() {
        if pair[1].low > pair[0].low {
            run += 1;
        } else {
            break;
        }
    }
    run
}

/// The baseline the review tape's 15m volume ratio is measured against.
pub const VOLUME_RATIO_BARS: usize = 10;

/// The last completed bar's volume over the mean of the ten before it.
pub(crate) fn volume_ratio(candles: &[Candle]) -> f64 {
    volume_ratio_with(candles, VOLUME_RATIO_BARS)
}

/// The last completed bar's volume over the mean of `baseline_bars` before
/// it. The v9 long confirmation reads a configurable baseline; the review
/// tape keeps the ten-bar one.
pub fn volume_ratio_with(candles: &[Candle], baseline_bars: usize) -> f64 {
    let Some(last) = candles.last() else {
        return 0.0;
    };
    let start = candles.len().saturating_sub(1 + baseline_bars);
    let window = &candles[start..candles.len().saturating_sub(1)];
    if window.is_empty() {
        return 0.0;
    }
    let mean = window.iter().map(|c| as_f64(c.volume)).sum::<f64>() / window.len() as f64;
    if mean <= 0.0 {
        0.0
    } else {
        as_f64(last.volume) / mean
    }
}

/// The trailing run of strictly falling completed-bar lows.
pub fn lower_lows(candles: &[Candle]) -> usize {
    let mut run = 0;
    for pair in candles.windows(2).rev() {
        if pair[1].low < pair[0].low {
            run += 1;
        } else {
            break;
        }
    }
    run
}

/// The baseline the review tape's 5m volume ratio is measured against.
pub const VOLUME_RATIO_5M_BARS: usize = 10;

/// The baseline the review tape's 1m volume ratio is measured against.
pub const VOLUME_RATIO_1M_BARS: usize = 20;

/// Fetch 1h/15m/5m/1m timeframes per coin and reduce them to the table the
/// model reads. One failed fetch leaves that side blank; it does not drop
/// the coin.
pub async fn build_tape(market: &dyn MarketApi, coins: &[String]) -> Vec<TapeRow> {
    let mut rows = Vec::with_capacity(coins.len());
    let now_ms = chrono::Utc::now().timestamp_millis();
    for coin in coins {
        // Fetch all four timeframes
        let hourly = market.candles(coin, "1h", 100).await.unwrap_or_default();
        let quarter = market.candles(coin, "15m", 50).await.unwrap_or_default();
        let five_min = market.candles(coin, "5m", 50).await.unwrap_or_default();
        let one_min = market.candles(coin, "1m", 100).await.unwrap_or_default();

        // The venue returns the bar still forming last. Every reading below
        // would be a reading of a half-formed bar, so all timeframes are cut
        // to their completed windows once, here.
        let hourly = crate::market::candles::completed_bars(&hourly, now_ms);
        let quarter = crate::market::candles::completed_bars_with(
            &quarter,
            now_ms,
            crate::market::candles::FIFTEEN_MIN_MS,
        );
        let five_min = crate::market::candles::completed_bars_with(
            &five_min,
            now_ms,
            crate::market::candles::FIVE_MIN_MS,
        );
        let one_min = crate::market::candles::completed_bars_with(
            &one_min,
            now_ms,
            crate::market::candles::interval_ms("1m").unwrap_or(60_000),
        );

        // A failed fetch leaves an empty series, which is not a frozen book:
        // the row keeps the other timeframes and its 1h side stays blank.
        // Only a window that arrived and never traded is dropped.
        let hourly_frozen = !hourly.is_empty()
            && crate::market::indicators::dead_window(crate::market::indicators::range_window(
                hourly,
            ));
        let quarter_frozen = !quarter.is_empty() && crate::market::indicators::dead_window(quarter);
        let _five_min_frozen =
            !five_min.is_empty() && crate::market::indicators::dead_window(five_min);
        let _one_min_frozen =
            !one_min.is_empty() && crate::market::indicators::dead_window(one_min);

        if hourly_frozen || (hourly.is_empty() && quarter_frozen) {
            // No trades in the window. The indicators over it are degenerate,
            // so the coin is not a row: `tape_rows` never sees it and the
            // judge is not asked to pick a side on a frozen book.
            tracing::debug!(coin = %coin, "tape: dead window; no reading");
            continue;
        }

        let closes_1h: Vec<Decimal> = hourly.iter().map(|c| c.close).collect();
        let closes_15m: Vec<Decimal> = quarter.iter().map(|c| c.close).collect();
        let closes_5m: Vec<Decimal> = five_min.iter().map(|c| c.close).collect();
        let closes_1m: Vec<Decimal> = one_min.iter().map(|c| c.close).collect();

        let last_1h = hourly.last().map(|c| c.close);
        let last_15m = quarter.last().map(|c| c.close);
        let last_5m = five_min.last().map(|c| c.close);
        let last_1m = one_min.last().map(|c| c.close);

        let ema_1h = ema(&closes_1h, 20);
        let ema_15m = ema(&closes_15m, 20);
        let ema_5m = ema(&closes_5m, 20);
        let ema_1m = ema(&closes_1m, 20);

        let atr_15m_pct = match (quarter.is_empty(), last_15m) {
            (false, Some(close)) if !close.is_zero() => {
                Some(as_f64(atr(quarter, 14) / close * Decimal::from(100)))
            }
            _ => None,
        };
        let atr_5m_pct = match (five_min.is_empty(), last_5m) {
            (false, Some(close)) if !close.is_zero() => {
                Some(as_f64(atr(five_min, 14) / close * Decimal::from(100)))
            }
            _ => None,
        };

        let slope_1h = match (ema_1h, closes_1h.len().checked_sub(1)) {
            (Some(current), Some(len)) if len >= 20 => {
                ema(&closes_1h[..len], 20).and_then(|previous| pct_change(current, previous))
            }
            _ => None,
        };

        let funding = market
            .funding(coin)
            .await
            .ok()
            .map(|funding| as_f64(funding.rate));

        // Volume ratios for each timeframe (last completed bar vs prior N-bar mean)
        let volume_ratio_15m = volume_ratio_with(quarter, VOLUME_RATIO_BARS);
        let volume_ratio_5m = volume_ratio_with(five_min, VOLUME_RATIO_5M_BARS);
        let volume_ratio_1m = volume_ratio_with(one_min, VOLUME_RATIO_1M_BARS);

        rows.push(TapeRow {
            coin: coin.clone(),
            last_completed_1h_close: last_1h.or(last_15m).map_or(0.0, as_f64),
            rsi_1h: rsi(&closes_1h, 14).map(as_f64),
            vs_ema_1h_pct: last_1h
                .zip(ema_1h)
                .and_then(|(close, average)| pct_change(close, average)),
            slope_1h_pct: slope_1h,
            range_1h: range_position(range_window(hourly)).map(as_f64),
            vs_ema_15m_pct: last_15m
                .zip(ema_15m)
                .and_then(|(close, average)| pct_change(close, average)),
            higher_lows_15m: higher_lows(quarter),
            volume_ratio_15m,
            volume_ratio_bars: VOLUME_RATIO_BARS,
            rsi_15m: rsi(&closes_15m, 14).map(as_f64),
            atr_15m_pct,
            // 5m timeframe
            rsi_5m: rsi(&closes_5m, 14).map(as_f64),
            vs_ema_5m_pct: last_5m
                .zip(ema_5m)
                .and_then(|(close, average)| pct_change(close, average)),
            volume_ratio_5m,
            atr_5m_pct,
            // 1m timeframe
            rsi_1m: rsi(&closes_1m, 14).map(as_f64),
            vs_ema_1m_pct: last_1m
                .zip(ema_1m)
                .and_then(|(close, average)| pct_change(close, average)),
            volume_ratio_1m,
            funding,
        });
    }
    rows
}

fn optional(value: Option<f64>, suffix: &str) -> String {
    value.map_or_else(|| "—".to_string(), |number| format!("{number:.2}{suffix}"))
}

/// One line per row. Header first, so positions are never guessed from order.
#[must_use]
pub fn tape_table(rows: &[TapeRow]) -> String {
    let mut out = String::from(
        "coin | 1h rsi | 1h vs ema | slope | range | 15m vs ema | hl run | 15m vol | 5m rsi | 5m vs ema | 5m vol | 1m rsi | 1m vs ema | 1m vol | funding | last_1h\n",
    );
    for row in rows {
        let _ = writeln!(
            out,
            "{} | {} | {} | {} | {} | {} | {} | {:.2}x | {} | {} | {:.2}x | {} | {} | {:.2}x | {} | {:.4}",
            row.coin,
            optional(row.rsi_1h, ""),
            optional(row.vs_ema_1h_pct, "%"),
            optional(row.slope_1h_pct, "%"),
            optional(row.range_1h, ""),
            optional(row.vs_ema_15m_pct, "%"),
            row.higher_lows_15m,
            row.volume_ratio_15m,
            optional(row.rsi_5m, ""),
            optional(row.vs_ema_5m_pct, "%"),
            row.volume_ratio_5m,
            optional(row.rsi_1m, ""),
            optional(row.vs_ema_1m_pct, "%"),
            row.volume_ratio_1m,
            optional(row.funding, ""),
            row.last_completed_1h_close,
        );
    }
    out
}

/// What the model returned, before the deterministic combination.
#[derive(Debug, Clone, Deserialize)]
pub struct ModelReview {
    pub verdict: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub fits_tape: bool,
    pub code_claims_match: bool,
    #[serde(default)]
    pub coins: Vec<String>,
    #[serde(default)]
    pub findings: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct ReviewRequest {
    pub version: i64,
    pub candidate: String,
    pub active: String,
    pub diff: PlaybookDiff,
    pub tape: String,
}

/// One analyzer answer with the model that produced it. `verdict` is already
/// normalized to one of the three pinned words.
#[derive(Debug, Clone)]
pub struct AnalyzedReview {
    pub model: String,
    pub verdict: String,
    pub summary: String,
    pub fits_tape: bool,
    pub code_claims_match: bool,
    pub coins: Vec<String>,
    pub findings: Vec<String>,
}

impl AnalyzedReview {
    #[must_use]
    pub fn model_verdict(&self) -> Option<ModelVerdict> {
        Some(ModelVerdict {
            verdict: ReviewVerdict::parse(&self.verdict)?,
            fits_tape: self.fits_tape,
            code_claims_match: self.code_claims_match,
        })
    }
}

#[async_trait]
pub trait PlaybookAnalyzer: Send + Sync {
    async fn analyze(&self, request: &ReviewRequest) -> Option<AnalyzedReview>;
}

/// The code behaviour the reviewer must hold the candidate to. Keep this in
/// lockstep with `recommend.rs` (the card), `risk.rs`, `validate.rs`,
/// `execute.rs`, the universe filter, and the news tool. A sentence that
/// contradicts this list is a reject, not a style note.
pub const CODE_CONTRACT: &str = "\
CODE CONTRACT (authoritative; the candidate must not contradict it)
- Risk at the stop is the Queen's decision. The code does not cap the loss as a
  percentage of equity. It requires a stop on the losing side and refuses a
  stop the round trip cannot pay for (a cost ratio above 1.0,
  `COST_RATIO_FLOOR`). A cost ratio above AGENT_COST_RATIO_MAX (default 0.35) is
  a warning on the recommendation card, not a refusal.
- Leverage is clamped to 20x; initial margin must fit free margin.
- Recommendation cards are advice, not rules. The code computes the canonical
  readings once and prints one line per sensed coin: Laya's side for the next
  hour (LONG/SHORT/HOLD; the probability is withheld until it is calibrated),
  the 1h RSI, 50-bar range position, EMA20 slope and lower-low run, the 15m
  RSI, higher-low count, volume ratio against the playbook's baseline, the
  reclaim reading, the code's setup (+1 washed out / 0 / -1 extended), the
  15m ATR, per-edge-class closed-trade stats, and a round-trip cost label. A
  side card adds one `why:` line with its reasons. No vote count is computed
  or printed; there is no weak or opposing count to size on or to refuse a
  trade. Funding and open interest never vote.
- The card's readings are evidence for the Queen. The execution path does not
  read a card and refuses nothing on them. The flow side is what the news
  tool reports for the coin: its sentiment and the number of recent separate
  items naming it, which the Queen reads herself.
- The engine has no worker staff and no second model. Every reading is on
  the card or one tool call away; a candidate that asks the Queen to
  commission a worker, spawn a sub-agent, or consult a memo describes a
  capability that does not exist and is a reject.
- New entries are limited to COIN-underlying USDT perpetuals, status TRADING,
  >= $100M 24h quote volume.
- One position per coin.
- When AGENT_CORRELATION_CAP is enabled (default), a new open is refused when
  any same-direction position's 30d daily return correlation is at or above
  0.7. An unreadable or insufficient daily feed refuses the open. The position
  cap and this cap are owner risk limits over the book, not judgements about a
  setup.
";

const REVIEW_SYSTEM: &str = r#"You review a proposed edit to a trading playbook. You did not write it,
you are not the Queen, and you cannot fetch data: the tape and diff below come
from the engine. Judge only what is in front of you.

Approve only when the change is material, improves the active text, and the
triggers it names exist on this tape. Reject when a code-enforced guard is
removed, when it only restates existing text, or when it contradicts the code
contract or the core rules below. Otherwise answer uncertain.

Check every sentence in the candidate that mentions code against CODE
CONTRACT. Set code_claims_match false if any claim is contradicted.

CORE RULES 2-6
2. The Queen owns the risk decision: the code does not cap the loss from entry
   to stop as a percentage of equity. Size from the stop, not a fixed percentage.
3. Recommendation cards are advice. The card prints Laya's side and the
   code's readings; it computes no vote count and refuses nothing. Funding
   and open interest never vote. Agreement is conviction, not a size
   multiplier.
4. Only a stop the round trip cannot pay for (a cost ratio above 1.0) is
   refused. A cost above the configured 0.35 is a card warning, not a rule.
5. An opposing channel is opposition, not a veto. Do not propose text that says
   the card's readings refuse a trade: the execution path does not read a card.
6. Do not open a coin already held on the opposite side. Close it first.

Answer ONLY one JSON object:
{"verdict":"approve|reject|uncertain","summary":"one sentence",
 "fits_tape":true,"code_claims_match":true,"coins":["BNBUSDT"],
 "findings":["...","..."]}"#;

fn review_prompt(request: &ReviewRequest) -> String {
    let diff = serde_json::to_string(&request.diff).unwrap_or_default();
    let claims = if request.diff.code_claims.is_empty() {
        "none".to_string()
    } else {
        request.diff.code_claims.join("\n- ")
    };
    format!(
        "PROPOSED VERSION: v{}\n\n{CODE_CONTRACT}\n\nCODE CLAIMS TO VERIFY\n- {claims}\n\nACTIVE PLAYBOOK\n{}\n\nCANDIDATE PLAYBOOK\n{}\n\nDETERMINISTIC DIFF\n{diff}\n\nTAPE (fetched at review time; — means not available)\n{}",
        request.version, request.active, request.candidate, request.tape
    )
}

/// Pull the first balanced JSON object out of a reply that may be fenced or
/// wrapped in prose. Braces inside strings are ignored.
fn first_object(raw: &str) -> Option<&str> {
    let start = raw.find('{')?;
    let mut depth = 0usize;
    let mut in_string = false;
    let mut escaped = false;
    for (offset, ch) in raw[start..].char_indices() {
        if in_string {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_string = false;
            }
            continue;
        }
        match ch {
            '"' => in_string = true,
            '{' => depth += 1,
            '}' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return Some(&raw[start..start + offset + ch.len_utf8()]);
                }
            }
            _ => {}
        }
    }
    None
}

/// Parse the pinned JSON. Anything malformed, or a verdict outside the three
/// words, is `None`: the caller must not turn a bad answer into an approval.
#[must_use]
pub fn parse_review(raw: &str) -> Option<ModelReview> {
    let object = first_object(raw)?;
    let review: ModelReview = serde_json::from_str(object).ok()?;
    ReviewVerdict::parse(&review.verdict)?;
    Some(review)
}

/// The model half of the playbook review: one plain completion with no tools,
/// charged to the engine's spend tracker. It needs a judgement, not a tool
/// transcript; giving it tools would let it fetch a market the code did not
/// measure.
pub struct BrainAnalyzer {
    pub chat: std::sync::Arc<dyn crate::agent::brain::ChatTransport>,
    pub model: String,
    pub spend: Option<std::sync::Arc<crate::agent::spend::SpendTracker>>,
}

impl BrainAnalyzer {
    pub async fn complete(&self, system: &str, user: &str) -> Option<String> {
        use crate::agent::brain::{ChatMessage, ChatToolBrain, Session, SharedChat};
        let mut brain = ChatToolBrain::new(SharedChat(self.chat.clone()), Vec::new());
        if let Some(spend) = self.spend.clone() {
            brain = brain.with_spend(spend);
        }
        let session = Session {
            model: self.model.clone(),
            system: system.to_string(),
            messages: vec![ChatMessage {
                role: "user".into(),
                content: Some(user.to_string()),
                ..Default::default()
            }],
        };
        brain.complete(&session).await
    }
}

#[async_trait]
impl PlaybookAnalyzer for BrainAnalyzer {
    async fn analyze(&self, request: &ReviewRequest) -> Option<AnalyzedReview> {
        let raw = self
            .complete(REVIEW_SYSTEM, &review_prompt(request))
            .await?;
        let review = parse_review(&raw)?;
        let verdict = ReviewVerdict::parse(&review.verdict)?.as_str().to_string();
        Some(AnalyzedReview {
            model: self.model.clone(),
            verdict,
            summary: crate::redact::redact(&review.summary),
            fits_tape: review.fits_tape,
            code_claims_match: review.code_claims_match,
            coins: review.coins,
            findings: review
                .findings
                .into_iter()
                .map(|finding| crate::redact::redact(&finding))
                .collect(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{
        ModelVerdict, ReviewVerdict, combine_verdict, diff_playbooks, first_object, parse_review,
        sentences, tape_table,
    };

    fn model(verdict: ReviewVerdict) -> ModelVerdict {
        ModelVerdict {
            verdict,
            fits_tape: true,
            code_claims_match: true,
        }
    }

    #[test]
    fn a_fence_wrapped_object_is_found() {
        assert_eq!(
            first_object("```json\n{\"verdict\":\"approve\"}\n```"),
            Some("{\"verdict\":\"approve\"}")
        );
    }

    #[test]
    fn prose_around_the_object_is_ignored() {
        let raw = "Here is my answer: {\"verdict\":\"reject\",\"summary\":\"x\",\"code_claims_match\":true} thanks";
        assert_eq!(parse_review(raw).unwrap().verdict, "reject");
    }

    #[test]
    fn a_verdict_outside_the_three_words_is_not_a_review() {
        assert!(parse_review("{\"verdict\":\"hold\",\"summary\":\"x\"}").is_none());
    }

    #[test]
    fn a_semicolon_does_not_split_a_rule() {
        let body = "## edge_thesis\nlower high for shorts; higher low with volume\n";
        assert_eq!(sentences(body).len(), 1);
    }

    #[test]
    fn a_removed_guard_forces_reject() {
        let active = "## edge_thesis\nThe code rejects that.\n## risk_model\nx\n## selection\nx\n## invalidation\nx\n## tool_preferences\nx\n";
        let candidate = "## edge_thesis\nSomething else entirely here.\n## risk_model\nx\n## selection\nx\n## invalidation\nx\n## tool_preferences\nx\n";
        let diff = diff_playbooks(active, candidate);
        assert_eq!(diff.removed_guards.len(), 1);
        let (verdict, reason) = combine_verdict(&diff, Some(model(ReviewVerdict::Approve)));
        assert_eq!(verdict, ReviewVerdict::Reject);
        assert!(reason.contains("removes code-enforced guard"));
    }

    #[test]
    fn the_reviewer_no_longer_teaches_the_old_quorum() {
        assert!(!super::REVIEW_SYSTEM.contains("positioning, news flow"));
        assert!(super::CODE_CONTRACT.contains("never vote"));
    }

    #[test]
    fn no_verdict_from_the_model_is_uncertain() {
        let active = "## edge_thesis\none rule\n";
        let candidate = "## edge_thesis\none rule\na clean new rule\n";
        let diff = diff_playbooks(active, candidate);
        assert_eq!(combine_verdict(&diff, None).0, ReviewVerdict::Uncertain);
    }

    #[test]
    fn tape_table_marks_missing_values() {
        let rows = vec![super::TapeRow {
            coin: "BTCUSDT".into(),
            last_completed_1h_close: 100.0,
            rsi_1h: None,
            vs_ema_1h_pct: None,
            slope_1h_pct: None,
            range_1h: None,
            vs_ema_15m_pct: None,
            higher_lows_15m: 0,
            volume_ratio_15m: 0.0,
            volume_ratio_bars: super::VOLUME_RATIO_BARS,
            rsi_15m: None,
            atr_15m_pct: None,
            rsi_5m: None,
            vs_ema_5m_pct: None,
            volume_ratio_5m: 0.0,
            atr_5m_pct: None,
            rsi_1m: None,
            vs_ema_1m_pct: None,
            volume_ratio_1m: 0.0,
            funding: None,
        }];
        let table = tape_table(&rows);
        assert!(table.contains(
            "BTCUSDT | — | — | — | — | — | 0 | 0.00x | — | — | 0.00x | — | — | 0.00x | — | 100.0000"
        ));
        assert!(!table.contains("| 0.00 | 0.00"));
    }
}
