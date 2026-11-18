//! The execution phase of one decision: validate, size, place, apply.
//!
//! Runs under `exec_lock` so a fill cannot land while the guard is closing.
//! The model turn is deliberately outside this lock; the guard must work
//! while the Queen thinks.

use std::collections::HashMap;
use std::sync::atomic::Ordering;

use rust_decimal::Decimal;

use crate::agent::book::{client_order_id, to_order};
use crate::agent::fade::{FADE_RSI, FADE_SLOPE_BARS, FadeVeto, short_fade_veto};
use crate::agent::levels;
use crate::agent::r#loop::QueenLoop;
use crate::agent::memory::Thesis;
use crate::agent::risk::RiskContext;
use crate::agent::sizing;
use crate::agent::types::{Action, QueenDecision, QueenIntent, Side};
use crate::agent::validate::{MarginView, RejectReason, VenueView, physical_validate};
use crate::agent::workers::WorkerMemo;
use crate::alerts;
use crate::exchange::types::ExchangeError;

/// The wallet adjustment an open must book: the venue takes commission at the
/// fill, and no trade row exists yet, so the fee would otherwise surface later
/// as `unbooked_pnl` against the wallet. Returns `None` for a zero fee.
pub(crate) fn entry_fee_adjustment(fee: Decimal) -> Option<Decimal> {
    (!fee.is_zero()).then(|| -fee)
}

pub(crate) struct ExecEnv<'a> {
    pub venue: &'a dyn VenueView,
    pub margin: Decimal,
    pub margin_at_start: Decimal,
    pub memos: &'a [WorkerMemo],
    pub round: u64,
    pub decision_id: Option<i64>,
    /// The gate numbers the active playbook carried at decision time. Read
    /// once by the cycle so every action is judged against one gate.
    pub gate: levels::GateParams,
    /// The cycle's clock, shared with the gate and the structure memos.
    pub now_ms: i64,
}

struct FixedMargin(Decimal);
impl MarginView for FixedMargin {
    fn remaining(&self) -> Decimal {
        self.0
    }
}

/// One refusal, with the prices it was judged against. The reason code alone
/// ("bad_intent") never says which input was wrong; the mark and the stop do,
/// and they are what the owner needs to triage a veto days later.
fn refusal_record(
    intent: &QueenIntent,
    risk: &RiskContext,
    reason: RejectReason,
    cycle: u64,
    index: usize,
) -> serde_json::Value {
    // The mark is the one the refusal was judged against, so a mark refreshed
    // by the MissingMark retry is the one recorded. `ts` is archive-write wall
    // clock; `cycle` is the authoritative ordering.
    let existing = risk.position_notional.unwrap_or_default();
    let size = intent.size_usd.unwrap_or_default();
    serde_json::json!({
        "kind": "physical",
        "ts": chrono::Utc::now().to_rfc3339(),
        "cycle": cycle,
        "index": index,
        "coin": intent.coin,
        "action": intent.action,
        "side": intent.side.map(|side| match side {
            Side::Long => "long",
            Side::Short => "short",
        }),
        "reason": reason.code(),
        "mark": risk.mark.to_string(),
        "stop_px": intent.stop_px.map(|px| px.to_string()),
        "size_usd": intent.size_usd.map(|size| size.to_string()),
        // An add is priced on the enlarged book, so the triage needs both the
        // held notional and the total the stop was asked to protect.
        "position_notional": existing.to_string(),
        "total_notional": (existing + size).to_string(),
    })
}

/// The static venue view plus the live position sizes for reduce-only checks.
struct LedgerVenue<'a> {
    inner: &'a dyn VenueView,
    positions: HashMap<String, Decimal>,
    sides: HashMap<String, Side>,
    qtys: HashMap<String, Decimal>,
    marks: HashMap<String, Decimal>,
}

impl VenueView for LedgerVenue<'_> {
    fn symbol_exists(&self, symbol: &str) -> bool {
        self.inner.symbol_exists(symbol)
    }
    fn min_notional(&self, symbol: &str) -> Decimal {
        self.inner.min_notional(symbol)
    }
    fn bracket_max_leverage(&self, symbol: &str, notional: Decimal) -> f64 {
        self.inner.bracket_max_leverage(symbol, notional)
    }
    fn lot_size(&self, symbol: &str) -> Decimal {
        self.inner.lot_size(symbol)
    }
    fn tick_size(&self, symbol: &str) -> Decimal {
        self.inner.tick_size(symbol)
    }
    fn position_qty(&self, symbol: &str) -> Decimal {
        self.qtys.get(symbol).copied().unwrap_or(Decimal::ZERO)
    }
    fn position_mark(&self, symbol: &str) -> Decimal {
        // A missing mark falls back to the position's entry price. Refusing a
        // close because the price feed is behind would leave the Queen
        // unable to exit, and an exit that cannot happen is the worst failure
        // this system has. The order carries the exact quantity, so the fill
        // price does not change how much leaves the book.
        self.marks.get(symbol).copied().unwrap_or_else(|| {
            self.positions.get(symbol).map_or(Decimal::ZERO, |size| {
                let qty = self.qtys.get(symbol).copied().unwrap_or(Decimal::ZERO);
                if qty.is_zero() {
                    Decimal::ZERO
                } else {
                    *size / qty
                }
            })
        })
    }
    fn position_side(&self, symbol: &str) -> Option<Side> {
        self.sides.get(symbol).copied()
    }
}

impl QueenLoop {
    /// The mark for `coin`, fetched on demand when the watchlist sweep has
    /// not covered it. A coin the Queen can name can be priced; a coin the
    /// venue cannot mark is refused, never guessed.
    pub(crate) async fn ensure_mark(
        &self,
        coin: &str,
        marks: &mut HashMap<String, Decimal>,
    ) -> Result<Decimal, String> {
        if let Some(mark) = marks.get(coin).copied() {
            return Ok(mark);
        }
        let Some(market) = self.market.as_deref() else {
            return Err("no market feed".into());
        };
        let ticker = market.ticker(coin).await.map_err(|e| e.to_string())?;
        let mark = ticker.mark.ok_or_else(|| format!("no mark for {coin}"))?;
        if mark <= Decimal::ZERO {
            return Err(format!("non-positive mark for {coin}"));
        }
        self.marks.write().await.insert(coin.to_string(), mark);
        marks.insert(coin.to_string(), mark);
        Ok(mark)
    }

    pub(crate) async fn execute_actions(&self, decision: &QueenDecision, env: ExecEnv<'_>) {
        let venue = env.venue;
        let margin = env.margin;
        let margin_at_start = env.margin_at_start;
        let memos = env.memos;
        let round = env.round;
        let decision_id = env.decision_id;
        // Nothing fills while the guard is closing: the guard runs on its
        // own task, and a fill applied to a book another task is mutating
        // could double-close or invent a position. The model turn is not
        // under this lock, which is the point — the guard must work while
        // the model thinks.
        let _exec = self.exec_lock.lock().await;
        // The book and the marks moved while this block waited for the
        // lock. `margin` is the caller's reading from the start of the
        // turn, so apply the guard's delta instead of trusting either
        // number alone: a stale figure that is too high spends money a
        // drawdown already took (the paper venue does not check funds) and
        // one that is too low refuses a trade the guard's close just
        // funded. Reading the ledger here keeps the caller's figure only
        // as the baseline it is.
        let mut marks = self.marks.read().await.clone();
        let margin_now = self.ledger.read().await.free_margin(&marks);
        let mut remaining = margin + (margin_now - margin_at_start);
        tracing::debug!(
            cycle = round,
            actions = decision.actions.len(),
            margin = %margin,
            margin_now = %margin_now,
            remaining = %remaining,
            "execution phase start"
        );
        // Gate numbers ride the active playbook. The cycle read them once at
        // decision time so every action here is judged against the same gate
        // the Queen was shown.
        let gate = env.gate;
        for (index, planned) in decision.actions.iter().enumerate() {
            tracing::debug!(
                cycle = round,
                index,
                action = ?planned.action,
                coin = ?planned.coin,
                side = ?planned.side,
                size_usd = ?planned.size_usd,
                leverage = ?planned.leverage,
                stop_px = ?planned.stop_px,
                take_profit_px = ?planned.take_profit_px,
                "executing planned action"
            );
            // The book changes as this loop executes. Rebuild the venue view
            // from the live ledger for every action, or the second close of a
            // coin validates against the position the first close removed.
            let (open_count, sizes, sides, qtys, notionals) = {
                let ledger = self.ledger.read().await;
                (
                    ledger.positions.len(),
                    ledger
                        .positions
                        .iter()
                        .map(|(symbol, pos)| (symbol.clone(), pos.qty.abs() * pos.entry))
                        .collect::<HashMap<_, _>>(),
                    ledger
                        .positions
                        .iter()
                        .map(|(symbol, pos)| (symbol.clone(), pos.side))
                        .collect::<HashMap<_, _>>(),
                    ledger
                        .positions
                        .iter()
                        .map(|(symbol, pos)| (symbol.clone(), pos.qty.abs()))
                        .collect::<HashMap<_, _>>(),
                    // The existing position's notional at the mark. A held
                    // coin with no stop is `None`: new risk on it is refused,
                    // not priced as zero.
                    ledger
                        .positions
                        .iter()
                        .map(|(symbol, pos)| {
                            let mark = marks.get(symbol).copied().unwrap_or(pos.entry);
                            (symbol.clone(), pos.stop_px.map(|_| pos.qty.abs() * mark))
                        })
                        .collect::<HashMap<_, _>>(),
                )
            };
            let venue_view = LedgerVenue {
                inner: venue,
                positions: sizes,
                sides,
                qtys,
                marks: marks.clone(),
            };

            let intent = planned.clone();
            // Quorum sizing: new risk follows channel agreement. Closes and
            // trims are never clamped.
            //
            // The fan-out senses one coin per cycle, so a coin that was not
            // sensed this cycle has no memos at all. "Uncovered" is not the
            // same as "neutral": opening new risk on a coin with no evidence
            // at all would size it at the Queen's full number, while the same
            // coin on a sensed cycle is sized down. That makes the size of a
            // trade depend on which coin happened to be rotated this cycle.
            // New risk therefore requires evidence, and an unsensed coin is
            // held rather than sized up.
            //
            // A coin that WAS sensed but whose every channel failed is also
            // held: there is no evidence to size it on, and the Queen's full
            // number is the largest size there is.
            //
            // With no worker service at all there is no sensing to speak of,
            // so the quorum does not apply.
            if matches!(intent.action, Action::Open | Action::Add) {
                if let Some(coin) = intent.coin.clone() {
                    // The structure memos are per coin and computed by the
                    // code. A coin the Queen named that the pre-decision
                    // watchlist sweep did not cover gets its reading now, so
                    // the v9 long confirmation can count wherever it applies.
                    let mut memos = memos.to_vec();
                    if self.market.is_some()
                        && sizing::structure_1h_needs_refresh(&memos, &coin)
                        && (self.workers.is_some() || intent.side == Some(Side::Short))
                    {
                        memos.extend(
                            self.structure_memos(std::slice::from_ref(&coin), &gate, env.now_ms)
                                .await,
                        );
                    }
                    let memos = memos.as_slice();
                    // A live engine whose book has not been reconciled
                    // does not know what it holds, so it cannot know what
                    // new risk it can carry.
                    if !self.venue_ok() {
                        self.record_code_veto(&coin, "venue book not reconciled", decision_id);
                        continue;
                    }
                    // A 1h lower-low run is a veto on a new long, not another
                    // channel. The v9 confirmation is a 15m reading, and it
                    // does not overrule falling 1h structure.
                    if intent.side == Some(Side::Long)
                        && sizing::structure_1h_lower_lows(memos, &coin)
                    {
                        let text = if sizing::structure_1h_unknown(memos, &coin) {
                            "evidence veto: 1h structure could not be read; refusing new longs"
                        } else {
                            "evidence veto: 1h structure is still making lower lows"
                        };
                        self.record_code_veto(&coin, text, decision_id);
                        continue;
                    }
                    // A short into an oversold range is only
                    // allowed when the completed bar actually broke down. A
                    // missing reading is never permission to sell.
                    if intent.side == Some(Side::Short) {
                        match sizing::short_location_veto(memos, &coin) {
                            sizing::ShortLocationVeto::AllowedAboveFloor
                            | sizing::ShortLocationVeto::ConfirmedBreakdown => {}
                            sizing::ShortLocationVeto::MissingRange => {
                                self.record_code_veto(
                                    &coin,
                                    "evidence veto: short requires a 1h range reading",
                                    decision_id,
                                );
                                continue;
                            }
                            sizing::ShortLocationVeto::ShortAtRangeExtreme => {
                                let range = sizing::structure_1h_range_reading(memos, &coin)
                                    .unwrap_or_default();
                                self.record_code_veto(
                                    &coin,
                                    &format!(
                                        "evidence veto: short at the range extreme ({range:.2})"
                                    ),
                                    decision_id,
                                );
                                continue;
                            }
                        }
                    }
                    // A4: a short that fades strength is not an entry. The
                    // measured geometry — 15m RSI14 at or above 70 while the
                    // 15m EMA20 is still rising — returned −0.27% at 24h
                    // before costs over ~25,000 events. Code owns the veto;
                    // the Queen keeps the thesis. The reading is the code's
                    // own, on completed 15m bars, so a memo whose timeframe is
                    // not written down cannot supply the number.
                    if intent.side == Some(Side::Short) && self.cfg.short_fade_veto {
                        match self.market.as_deref() {
                            None => {
                                self.record_code_veto(
                                    &coin,
                                    "evidence veto: no 15m feed for the structure; \
                                     refusing new shorts",
                                    decision_id,
                                );
                                continue;
                            }
                            Some(market) => match short_fade_veto(market, &coin).await {
                                FadeVeto::Clear => {}
                                FadeVeto::Fading(reading) => {
                                    self.record_code_veto(
                                            &coin,
                                            &format!(
                                                "evidence veto: short fades a rising 15m trend \
                                                 (RSI14 {:.1} >= {:.0}, EMA20 {:+.2}% over {} bars)",
                                                reading.rsi14,
                                                FADE_RSI,
                                                reading.ema_slope_pct,
                                                FADE_SLOPE_BARS
                                            ),
                                            decision_id,
                                        );
                                    continue;
                                }
                                FadeVeto::Unreadable(reason) => {
                                    self.record_code_veto(
                                        &coin,
                                        &format!(
                                            "evidence veto: 15m structure unreadable ({reason}); \
                                                 refusing new shorts"
                                        ),
                                        decision_id,
                                    );
                                    continue;
                                }
                            },
                        }
                    }
                    // With no worker service at all there is no sensing to
                    // speak of, so the quorum does not apply and the
                    // Queen's own number stands.
                    if self.workers.is_some() {
                        // The price-structure channel reports two readings:
                        // the direction and the setup. They are complementary
                        // per side, not competing readings: a long is
                        // supported by a rising trend OR by a washed-out
                        // setup, a short by a falling trend OR by an
                        // overbought setup. So the channel votes for a side
                        // when either reading supports it, and the quorum
                        // counts the channels that agree with the side. No
                        // judge call is needed here, and none is made: a
                        // judgement that chose the scoring key was choosing
                        // the rule, and it was measured unreliable.
                        let report = sizing::evidence_report(&coin, memos);
                        tracing::debug!(
                            coin = %coin,
                            sensed = report.sensed,
                            covered = report.covered,
                            long_votes = ?report.long_votes,
                            short_votes = ?report.short_votes,
                            side = ?intent.side,
                            "evidence report"
                        );
                        if !report.sensed {
                            // The code refused this trade, so it is a code
                            // veto: the dashboard's veto card reads this
                            // kind, and a Queen-level hold is not one.
                            self.record_code_veto(
                                &coin,
                                "evidence veto: coin not sensed this cycle",
                                decision_id,
                            );
                            continue;
                        }
                        if !report.covered {
                            // The coin was sensed and every channel for it
                            // failed, so there is no evidence to size the
                            // trade on. New risk requires evidence: without
                            // this the trade went out at the Queen's FULL
                            // size, which is more than a coin with one weak
                            // signal earns.
                            self.record_code_veto(
                                &coin,
                                "evidence veto: no channel reported a signal",
                                decision_id,
                            );
                            continue;
                        }
                        let side = intent.side.unwrap_or(Side::Long);
                        match sizing::verdict(&report, side) {
                            sizing::Verdict::Allow => {}
                            sizing::Verdict::OpposesSide => {
                                self.record_code_veto(
                                    &coin,
                                    &format!(
                                        "evidence veto: the channels oppose the side ({})",
                                        report.side_tally(side)
                                    ),
                                    decision_id,
                                );
                                continue;
                            }
                            sizing::Verdict::TooWeak => {
                                self.record_code_veto(
                                    &coin,
                                    &format!(
                                        "evidence veto: fewer than two channels agree ({})",
                                        report.side_tally(side)
                                    ),
                                    decision_id,
                                );
                                continue;
                            }
                        }
                        // A coin with no 1h position is missing the
                        // reading the selection rules price entries
                        // against. When the approved playbook requires
                        // one, the gate refuses new risk rather than
                        // waving the blind entry through.
                        if gate.require_range_reading
                            && sizing::missing_range_veto(memos, &coin, true)
                        {
                            self.record_code_veto(
                                &coin,
                                "evidence veto: range reading missing",
                                decision_id,
                            );
                            continue;
                        }
                    }
                }
            }

            // A second same-direction position in the same factor is not new
            // edge. Only a full open is capped: an add is the same position,
            // and one position per coin is already enforced above.
            if intent.action == Action::Open && self.cfg.correlation_cap {
                if let (Some(coin), Some(market), Some(side)) =
                    (intent.coin.as_deref(), self.market.as_deref(), intent.side)
                {
                    let positions = self.ledger.read().await.positions.clone();
                    match crate::agent::correlation::correlation_veto(
                        market, coin, side, &positions,
                    )
                    .await
                    {
                        crate::agent::correlation::CorrelationVeto::Clear => {}
                        crate::agent::correlation::CorrelationVeto::Correlated(peer) => {
                            self.record_code_veto(
                                coin,
                                &format!("evidence veto: correlated with open {peer}"),
                                decision_id,
                            );
                            continue;
                        }
                        crate::agent::correlation::CorrelationVeto::Unreadable(reason) => {
                            self.record_code_veto(
                                coin,
                                &format!(
                                    "evidence veto: correlation reading unreadable ({reason})"
                                ),
                                decision_id,
                            );
                            continue;
                        }
                    }
                }
            }

            let view = FixedMargin(remaining);
            let mark = intent
                .coin
                .as_ref()
                .and_then(|c| marks.get(c))
                .copied()
                .unwrap_or_default();
            let mut risk = RiskContext {
                mark,
                position_notional: match intent.coin.as_ref().and_then(|coin| notionals.get(coin)) {
                    Some(notional) => *notional,
                    None => Some(Decimal::ZERO),
                },
                cost_ratio_max: self.cfg.cost_ratio_max,
                taker_bps: self.cfg.taker_bps,
                slip_bps: self.cfg.slip_bps,
                funding_bps: self.cfg.funding_bps,
            };
            let mut validated = physical_validate(
                intent.clone(),
                &venue_view,
                open_count,
                self.cfg.max_positions,
                &view,
                &risk,
            );
            // New risk needs a price. The watchlist sweep covers the coins it
            // watches, but the Queen may name any coin in the universe. The
            // physical layer reports the missing mark only after every cheaper
            // refusal has had its turn, so the retry here never masks a
            // position cap or a malformed intent behind a price fetch.
            if matches!(validated, Err(RejectReason::MissingMark)) {
                if let Some(coin) = intent.coin.as_deref() {
                    match self.ensure_mark(coin, &mut marks).await {
                        Ok(mark) => {
                            risk.mark = mark;
                            validated = physical_validate(
                                intent.clone(),
                                &venue_view,
                                open_count,
                                self.cfg.max_positions,
                                &view,
                                &risk,
                            );
                        }
                        Err(err) => {
                            self.record_code_veto(
                                coin,
                                &format!("missing_mark: {err}"),
                                decision_id,
                            );
                            continue;
                        }
                    }
                }
            }
            match validated {
                Ok(mut clamped) => {
                    tracing::debug!(
                        cycle = round,
                        index,
                        action = ?clamped.action,
                        coin = ?clamped.coin,
                        side = ?clamped.side,
                        size_usd = ?clamped.size_usd,
                        leverage = ?clamped.leverage,
                        stop_px = ?clamped.stop_px,
                        take_profit_px = ?clamped.take_profit_px,
                        "physical validation passed"
                    );
                    // The exit floor is book mechanics: it refuses a close
                    // that cannot pay for the losses, whether or not a thesis
                    // row exists. A position without a thesis has an unknown
                    // age, so it gets no stale escape.
                    if let Some(coin) = clamped.coin.as_deref() {
                        let position = self.ledger.read().await.positions.get(coin).cloned();
                        if let Some(pos) = position {
                            let mark = marks.get(coin).copied().unwrap_or(pos.entry);
                            let held_hours = self
                                .memory
                                .open_thesis_by_coin(coin)
                                .ok()
                                .flatten()
                                .map_or(0, |t| {
                                    u64::try_from(
                                        (chrono::Utc::now().timestamp() - t.created).max(0) / 3_600,
                                    )
                                    .unwrap_or(u64::MAX)
                                });
                            let floor = crate::agent::book::FloorRules {
                                min_profit_r: self.cfg.min_profit_r,
                                stale_hours: self.cfg.stale_bars,
                            };
                            if let Some(r) = crate::agent::book::floor_veto(
                                &pos,
                                mark,
                                clamped.action,
                                clamped.size_usd,
                                held_hours,
                                floor,
                            ) {
                                self.record_code_veto(
                                    coin,
                                    &format!(
                                        "exit veto: profit below min R ({:.2} < {:.2})",
                                        r, self.cfg.min_profit_r
                                    ),
                                    decision_id,
                                );
                                continue;
                            }
                        }
                    }
                    // A close is always the full position, sized at the
                    // current mark. The model may omit size_usd or repeat the
                    // position side, and entry notional drifts from market
                    // notional as price moves.
                    if clamped.action == Action::Close {
                        let ledger = self.ledger.read().await;
                        if let Some(coin) = clamped.coin.as_deref() {
                            if let Some(pos) = ledger.positions.get(coin) {
                                let mark = marks.get(coin).copied().unwrap_or(pos.entry);
                                clamped.size_usd = Some(pos.qty.abs() * mark);
                            }
                        }
                    }
                    // A hold never orders. On an open position it updates the
                    // protective levels the paper guard enforces.
                    if clamped.action == Action::Hold {
                        if clamped.stop_px.is_some() || clamped.take_profit_px.is_some() {
                            let symbol = clamped.coin.clone().unwrap_or_default();
                            let position = self.ledger.read().await.positions.get(&symbol).cloned();
                            let Some(position) = position else {
                                tracing::debug!(
                                    symbol = %symbol,
                                    "protection hold skipped: no position"
                                );
                                continue;
                            };
                            let mark = marks.get(&symbol).copied();
                            let updated_at = self.market_updated_at.load(Ordering::Relaxed);
                            let age = if updated_at > 0 {
                                u64::try_from(
                                    chrono::Utc::now().timestamp().saturating_sub(updated_at),
                                )
                                .unwrap_or(u64::MAX)
                            } else {
                                u64::MAX
                            };
                            tracing::debug!(
                                symbol = %symbol,
                                mark = ?mark,
                                mark_age_secs = age,
                                requested_stop = ?clamped.stop_px,
                                requested_take_profit = ?clamped.take_profit_px,
                                "checking protection change"
                            );
                            match crate::agent::protection::check(
                                &position,
                                mark,
                                age,
                                self.cfg.protection_max_mark_age_secs,
                                clamped.stop_px,
                                clamped.take_profit_px,
                                self.cfg.allow_protection_widen,
                            ) {
                                crate::agent::protection::ProtectionDecision::NoChange => {
                                    continue;
                                }
                                crate::agent::protection::ProtectionDecision::Reject(reject) => {
                                    self.record_code_veto(&symbol, reject.code(), decision_id);
                                    continue;
                                }
                                crate::agent::protection::ProtectionDecision::Allow => {}
                            }
                            let Some(change) = self.ledger.write().await.set_protection(
                                &symbol,
                                clamped.stop_px,
                                clamped.take_profit_px,
                            ) else {
                                continue;
                            };
                            if !change.changed {
                                tracing::debug!(
                                    symbol = %symbol,
                                    "protection unchanged"
                                );
                                continue;
                            }
                            tracing::debug!(
                                symbol = %symbol,
                                old_stop = ?change.old_stop,
                                new_stop = ?clamped.stop_px,
                                old_take_profit = ?change.old_take_profit,
                                new_take_profit = ?clamped.take_profit_px,
                                "protection updated"
                            );
                            {
                                if self.cfg.mode == "paper" {
                                    let ledger = self.ledger.read().await.clone();
                                    if let Err(err) = self.memory.save_ledger(
                                        "paper",
                                        self.cfg.start_cash,
                                        &ledger,
                                    ) {
                                        tracing::warn!("paper ledger snapshot not saved: {err}");
                                    }
                                }
                                let _ = self.memory.append_journal(
                                    "protect",
                                    Some(&symbol),
                                    &format!(
                                        "stop={:?}->{:?} take_profit={:?}->{:?}",
                                        change.old_stop,
                                        clamped.stop_px,
                                        change.old_take_profit,
                                        clamped.take_profit_px
                                    ),
                                    "",
                                    decision_id,
                                );
                                // The venue's resting orders are the ones
                                // that protect the position while this
                                // process is down; a stop that only moved
                                // in the local ledger is not a stop.
                                self.book.sync_protection(&symbol).await;
                            }
                        }
                        continue;
                    }

                    let req = {
                        let ledger = self.ledger.read().await;
                        to_order(
                            &clamped,
                            &ledger,
                            &marks,
                            &venue_view,
                            Some(client_order_id(decision_id, index)),
                        )
                    };
                    let req = match req {
                        Ok(req) => req,
                        Err(reason) => {
                            tracing::debug!(
                                cycle = round,
                                index,
                                coin = ?clamped.coin,
                                reason = %reason,
                                "order build refused"
                            );
                            if let Some(coin) = clamped.coin.as_deref() {
                                self.record_code_veto(coin, &reason, decision_id);
                            }
                            continue;
                        }
                    };
                    tracing::debug!(
                        cycle = round,
                        index,
                        symbol = %req.symbol,
                        side = ?req.side,
                        qty = %req.qty,
                        notional = %req.notional,
                        leverage = req.leverage,
                        reduce_only = req.reduce_only,
                        client_order_id = ?req.client_order_id,
                        stop_px = ?req.stop_px,
                        take_profit_px = ?req.take_profit_px,
                        "placing order"
                    );
                    // The window a `last_fill` read must fall inside to
                    // belong to this order rather than an older exit.
                    let order_started_ms = chrono::Utc::now().timestamp_millis();
                    match self.exec.place(req).await {
                        Ok(fill) => {
                            tracing::debug!(
                                cycle = round,
                                index,
                                symbol = %fill.symbol,
                                side = ?fill.side,
                                qty = %fill.qty,
                                price = %fill.price,
                                fee = %fill.fee,
                                leverage = fill.leverage,
                                "order filled"
                            );
                            if fill.qty.is_zero() {
                                tracing::debug!(
                                    cycle = round,
                                    index,
                                    symbol = %fill.symbol,
                                    "zero fill; order skipped"
                                );
                                let _ = self.memory.append_journal(
                                    "hold",
                                    clamped.coin.as_deref(),
                                    "zero fill; order skipped",
                                    "",
                                    decision_id,
                                );
                                continue;
                            }
                            if fill.price > Decimal::ZERO {
                                self.marks
                                    .write()
                                    .await
                                    .insert(fill.symbol.clone(), fill.price);
                            }
                            // A reduction releases the initial margin the
                            // position tied up. Credit it before the next
                            // action, or a close-then-open decision at the
                            // position cap reads as unfunded.
                            let released = if matches!(clamped.action, Action::Close | Action::Trim)
                            {
                                let ledger = self.ledger.read().await;
                                ledger
                                    .positions
                                    .get(&fill.symbol)
                                    .map_or(Decimal::ZERO, |pos| {
                                        let lev = Decimal::try_from(pos.leverage)
                                            .unwrap_or(Decimal::ONE)
                                            .max(Decimal::ONE);
                                        pos.entry * fill.qty.min(pos.qty.abs()) / lev
                                    })
                            } else {
                                Decimal::ZERO
                            };
                            let cash_before = self.ledger.read().await.cash;
                            {
                                let mut ledger = self.ledger.write().await;
                                ledger.apply_fill(&fill);
                                if matches!(clamped.action, Action::Open | Action::Add) {
                                    let _ = ledger.set_protection(
                                        &fill.symbol,
                                        clamped.stop_px,
                                        clamped.take_profit_px,
                                    );
                                }
                            }
                            // The venue takes the entry commission from the
                            // wallet at the fill. An open writes no trade row,
                            // so book it now; otherwise the next parity check
                            // reports it as unbooked. Paper has no wallet to
                            // reconcile and its ledger already carries the fee,
                            // so this is live only.
                            if self.cfg.mode != "paper"
                                && matches!(clamped.action, Action::Open | Action::Add)
                            {
                                if let Some(delta) = entry_fee_adjustment(fill.fee) {
                                    let _ = self.memory.record_adjustment(delta);
                                }
                            }
                            let cash_after = self.ledger.read().await.cash;
                            tracing::debug!(
                                cycle = round,
                                index,
                                symbol = %fill.symbol,
                                cash_before = %cash_before,
                                cash_after = %cash_after,
                                released = %released,
                                "fill applied to the ledger"
                            );
                            remaining += released;
                            if self.cfg.mode == "paper" {
                                let ledger = self.ledger.read().await.clone();
                                if let Err(err) =
                                    self.memory
                                        .save_ledger("paper", self.cfg.start_cash, &ledger)
                                {
                                    tracing::warn!("paper ledger snapshot not saved: {err}");
                                }
                            }
                            // Open, add, trim and close all change the
                            // position the venue should be protecting.
                            // One call converges the venue's orders on
                            // the book that now exists.
                            self.book.sync_protection(&fill.symbol).await;
                            if matches!(clamped.action, Action::Close | Action::Trim) {
                                self.book
                                    .record_exit(
                                        &fill,
                                        cash_before,
                                        "queen",
                                        clamped.action == Action::Close,
                                    )
                                    .await;
                            }
                            if matches!(clamped.action, Action::Open | Action::Add) {
                                if let Some(coin) = clamped.coin.as_deref() {
                                    let side = match clamped.side.unwrap_or(Side::Long) {
                                        Side::Long => "long",
                                        Side::Short => "short",
                                    };
                                    // An add must not shrink the denominator:
                                    // the risk that backs the whole position is
                                    // the ledger's weighted entry times the
                                    // total size, not this order's notional.
                                    let position =
                                        self.ledger.read().await.positions.get(coin).cloned();
                                    let prior_stop = self
                                        .memory
                                        .open_thesis_by_coin(coin)
                                        .ok()
                                        .flatten()
                                        .and_then(|t| t.stop_px);
                                    let entry_px =
                                        position.as_ref().map_or(fill.price, |p| p.entry);
                                    let size_usd = position
                                        .as_ref()
                                        .map(|p| p.qty.abs() * p.entry)
                                        .or(clamped.size_usd);
                                    let _ = self.memory.upsert_thesis(&Thesis {
                                        id: 0,
                                        coin: coin.to_string(),
                                        side: side.to_string(),
                                        thesis: clamped.thesis.clone(),
                                        invalidation: clamped.invalidation.clone(),
                                        edge_class: clamped.edge_class.as_str().to_string(),
                                        created: 0,
                                        closed: false,
                                        // The stated confidence rides with the
                                        // thesis: a later stop-guard exit has
                                        // no decision of its own, and this is
                                        // the only number it can be scored
                                        // against.
                                        confidence: clamped.confidence,
                                        // The entry, stop and notional are the
                                        // risk the close is scored against. The
                                        // fill price is the truth; the clamped
                                        // stop is the one protection actually
                                        // got.
                                        entry_px: Some(if entry_px > Decimal::ZERO {
                                            entry_px
                                        } else {
                                            self.marks
                                                .read()
                                                .await
                                                .get(coin)
                                                .copied()
                                                .unwrap_or(Decimal::ZERO)
                                        }),
                                        stop_px: clamped.stop_px.or(prior_stop),
                                        size_usd,
                                    });
                                }
                            }
                            if let Some(archive) = &self.archive {
                                // An exit's fill row is written by
                                // `book_applied` with its origin; only an
                                // entry is archived here.
                                if matches!(clamped.action, Action::Open | Action::Add) {
                                    archive.append_daily(
                                        "fills",
                                        &serde_json::json!({
                                            "symbol": fill.symbol,
                                            "side": fill.side,
                                            "qty": fill.qty.to_string(),
                                            "price": fill.price.to_string(),
                                            "leverage": fill.leverage,
                                            "ts": chrono::Utc::now().to_rfc3339(),
                                        }),
                                    );
                                }
                                archive.append_daily(
                                    "theses",
                                    &serde_json::json!({
                                        "event": format!("{:?}", clamped.action).to_lowercase(),
                                        "coin": clamped.coin,
                                        "thesis": clamped.thesis,
                                        "invalidation": clamped.invalidation,
                                        "edge_class": clamped.edge_class,
                                        "confidence": clamped.confidence,
                                    }),
                                );
                            }
                            if matches!(clamped.action, Action::Open | Action::Add) {
                                let lev = Decimal::try_from(clamped.leverage.unwrap_or(1.0))
                                    .unwrap_or(Decimal::ONE)
                                    .max(Decimal::ONE);
                                remaining -= clamped.size_usd.unwrap_or(Decimal::ZERO) / lev;
                            }
                            let _ = self.memory.append_journal(
                                "thesis",
                                clamped.coin.as_deref(),
                                &clamped.thesis,
                                "",
                                decision_id,
                            );
                            self.bus.publish(
                                "thesis",
                                serde_json::json!({
                                    "coin": clamped.coin,
                                    "thesis": clamped.thesis,
                                    "edge_class": clamped.edge_class,
                                }),
                            );
                        }
                        // The venue filled but no source could price it. The
                        // local book is not the truth yet, so this is neither a
                        // failed order nor a bookable fill: force a reconcile,
                        // say so under its own kind, and write no thesis.
                        Err(err @ ExchangeError::FilledWithoutPrice { .. }) => {
                            self.reconcile_due.store(true, Ordering::Relaxed);
                            let text = err.to_string();
                            tracing::warn!(
                                cycle = round,
                                index,
                                coin = ?clamped.coin,
                                %text,
                                "order filled without a price"
                            );
                            if let Some(coin) = clamped.coin.as_deref() {
                                let _ = self.memory.append_journal(
                                    "unbooked_fill",
                                    Some(coin),
                                    &text,
                                    "",
                                    decision_id,
                                );
                            }
                            self.bus.publish(
                                "unbooked_fill",
                                serde_json::json!({
                                    "coin": &clamped.coin,
                                    "reason": &text,
                                }),
                            );
                            alerts::send(format!("autobees: {text}"));
                            if let Some(archive) = &self.archive {
                                archive.append_daily(
                                    "rejections",
                                    &serde_json::json!({
                                        "kind": "unbooked_fill",
                                        "coin": &clamped.coin,
                                        "reason": &text,
                                    }),
                                );
                            }
                        }
                        Err(err) => {
                            tracing::debug!(
                                cycle = round,
                                index,
                                coin = ?clamped.coin,
                                symbol = ?clamped.coin,
                                error = %err,
                                "order placement failed"
                            );
                            // A reduce-only close the venue rejected may
                            // already have filled: the common shape is a
                            // retried close that finds nothing left. The
                            // venue's fill is the truth, not the error.
                            //
                            // Only that refusal is evidence of a filled
                            // close. A timeout or a 5xx says the order may
                            // have failed for its own reasons, and booking
                            // an older fill on it would double-count an exit
                            // the book already has.
                            if matches!(clamped.action, Action::Close | Action::Trim)
                                && err.to_string().contains("-2022")
                                && self.recover_close(&clamped, order_started_ms).await
                            {
                                continue;
                            }
                            // The venue may have moved without the engine
                            // (a rejected order is not a no-op). Ask it
                            // what is true before the next decision.
                            self.reconcile_due.store(true, Ordering::Relaxed);
                            if let Some(coin) = clamped.coin.as_deref() {
                                self.record_code_veto(
                                    coin,
                                    &format!("exec_error: {err}"),
                                    decision_id,
                                );
                            }
                            if let Some(archive) = &self.archive {
                                archive.append_daily(
                                    "rejections",
                                    &serde_json::json!({
                                        "kind": "exec",
                                        "coin": clamped.coin,
                                        "reason": err.to_string(),
                                    }),
                                );
                            }
                        }
                    }
                }
                Err(reason) => {
                    tracing::debug!(
                        cycle = round,
                        index,
                        coin = ?intent.coin,
                        action = ?intent.action,
                        reason = reason.code(),
                        mark = %risk.mark,
                        stop_px = ?intent.stop_px,
                        side = ?intent.side,
                        "physical validation refused"
                    );
                    if let Some(coin) = intent.coin.as_deref() {
                        if reason == RejectReason::NoPosition {
                            // The guard may have closed the coin while the
                            // model was thinking. An exit with nothing left
                            // to exit never became an order, so it is not a
                            // code refusal: the veto card would blame the
                            // code for a race the guard legitimately won.
                            //
                            // It is also what a venue-side stop looks like
                            // from here, so the next tick re-reads the
                            // account instead of trusting the local book.
                            self.reconcile_due.store(true, Ordering::Relaxed);
                            let _ = self.memory.append_journal(
                                "hold",
                                Some(coin),
                                "exit skipped: position already closed",
                                "",
                                decision_id,
                            );
                        } else {
                            self.record_code_veto(coin, reason.code(), decision_id);
                        }
                    }
                    if let Some(archive) = &self.archive {
                        archive.append_daily(
                            "rejections",
                            &refusal_record(&intent, &risk, reason, round, index),
                        );
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::memory::Memory;

    #[test]
    fn an_entry_fee_books_as_a_negative_adjustment() {
        assert_eq!(
            entry_fee_adjustment(Decimal::new(25, 2)),
            Some(-Decimal::new(25, 2))
        );
    }

    #[test]
    fn a_zero_entry_fee_books_nothing() {
        assert_eq!(entry_fee_adjustment(Decimal::ZERO), None);
    }

    #[test]
    fn a_round_trip_reconciles_both_fees() {
        let memory = Memory::in_memory_with_mode("live").unwrap();
        let entry_fee = Decimal::new(4, 2); // 0.04
        let exit_fee = Decimal::new(4, 2); // 0.04
        let realised = Decimal::from(10);

        // What the open now books.
        if let Some(delta) = entry_fee_adjustment(entry_fee) {
            memory.record_adjustment(delta).unwrap();
        }
        // What the exit already books: realised minus the exit fee.
        memory
            .record_trade("BTCUSDT", "trend", realised - exit_fee, None)
            .unwrap();

        // The wallet moved by realised - entry_fee - exit_fee.
        assert_eq!(
            memory.booked_total().unwrap(),
            realised - entry_fee - exit_fee
        );
    }
}
