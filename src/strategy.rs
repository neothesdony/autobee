//! The owner's written strategy, executed as a backtest.
//!
//! The rules implemented here are the specification verbatim:
//!
//! - universe BTCUSDT + ETHUSDT; 1m is the signal timeframe, 5m the filter;
//! - EMA(10) and EMA(30) seeded with simple averages of their first windows,
//!   Wilder-smoothed ATR(14);
//! - a 1m golden cross is taken long only when the 5m prints the same cross on
//!   the same bar; a death cross only when the 5m prints a death cross;
//! - a signal against an open position closes it first (stop-and-reverse);
//! - 1% of current capital at risk, size = risk / stop distance, floored at
//!   0.001 contracts, 5× leverage, and a trade is rejected when its margin
//!   would exceed 95% of capital;
//! - stop at 2×ATR from entry, target at 6.96R, both checked intrabar against
//!   the bar's high and low: a target is a resting limit filling at the level;
//!   a stop is a taker order filling at the level, or at the open when the bar
//!   gaps through it, worse by `slippage_bps`;
//! - while a position is open, once price is 1×ATR in its favor the stop moves
//!   to entry ± 1.5%, whichever is tighter, and never moves back;
//! - 4bp taker on entry and exit, funding every 8h against open positions,
//!   optional adverse slippage on taker exits (`slippage_bps`, 0 = off), and
//!   any position still open at the end of the data closes at the last price.
//!
//! Two readings of "the same bar" are possible for the 5m confirmation; see
//! [`SameBar`]. The default is the operational one: the 5m bar that is still
//! forming when the 1m bar closes.

use std::collections::HashMap;

use rust_decimal::prelude::ToPrimitive;

use crate::exchange::types::Candle;

/// Fast EMA period.
pub const EMA_FAST: usize = 10;
/// Slow EMA period.
pub const EMA_SLOW: usize = 30;
/// ATR period.
pub const ATR_PERIOD: usize = 14;

const MS_1M: i64 = 60_000;
const MS_5M: i64 = 300_000;
const MS_8H: i64 = 28_800_000;
/// Bars in the volume filter's trailing mean.
const VOLUME_WINDOW: usize = 20;

/// Which 5m bar carries the confirming cross.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SameBar {
    /// The 5m bar still forming at this 1m close. This is what "the 5m chart
    /// is printing the cross at the same moment" means while the bar is live.
    InProgress,
    /// Only the last minute of a 5m bar, so the 5m cross is read from a
    /// completed bar. Far stricter: both crosses must print on the same
    /// closing minute.
    CloseOnly,
}

/// Which timeframe's ATR sets the stop distance.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StopTf {
    OneMinute,
    FiveMinute,
    /// 2×ATR(1m) unless it is inside ~0.25% of price, then 2×ATR(5m).
    Auto,
}

impl StopTf {
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::OneMinute => "1m",
            Self::FiveMinute => "5m",
            Self::Auto => "auto",
        }
    }
}

/// How the breakeven ratchet treats a level on the wrong side of the market.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BeMode {
    /// The specification as written: the stop moves to entry ± 1.5% whenever
    /// the trade is 1×ATR in favor. When the new level sits on the far side of
    /// the mark the position closes at the market (the bar's close), the price
    /// actually on offer. This path used to book the fill at the lock price —
    /// a fill the market never offered, which is what reproduced the claimed
    /// ninety-day numbers; fixed 2026-12-25.
    Literal,
    /// The live guard's rule: a stop may only tighten on the protective side
    /// of the mark. With a 1m ATR stop the 1.5% lock can never arm.
    Protective,
}

/// Every number the specification names, in one place.
#[derive(Clone, Copy, Debug)]
pub struct Params {
    pub start_capital: f64,
    /// Fraction of current capital risked at the stop.
    pub risk_frac: f64,
    pub leverage: f64,
    /// Margin ceiling as a fraction of capital.
    pub margin_frac_max: f64,
    /// Stop distance in ATRs.
    pub stop_atr: f64,
    /// Target distance in R.
    pub rr: f64,
    /// Favorable ATR move that arms the breakeven ratchet.
    pub be_trigger_atr: f64,
    /// Locked profit at the ratchet, as a fraction of entry.
    pub be_lock_pct: f64,
    pub taker_bps: f64,
    /// Adverse slippage in basis points, applied to taker exits (stop,
    /// ratchet-market, reverse, end-of-data). Targets are resting limits
    /// and fill at the level. 0 disables.
    pub slippage_bps: f64,
    pub funding_bps_8h: f64,
    pub min_qty: f64,
    /// Fast EMA period, applied on both the 1m and the 5m timeframe.
    pub ema_fast: usize,
    /// Slow EMA period, applied on both the 1m and the 5m timeframe.
    pub ema_slow: usize,
    /// Wilder ATR period, applied on both the 1m and the 5m timeframe.
    pub atr_period: usize,
    pub stop_tf: StopTf,
    /// Restrict entries to one side (None = both).
    pub side_filter: Option<Side>,
    /// Minimum volume over the trailing 20-bar mean required on the signal
    /// bar. 0 disables the filter.
    pub vol_ratio_min: f64,
    pub same_bar: SameBar,
    pub be_mode: BeMode,
}

impl Default for Params {
    fn default() -> Self {
        Self {
            start_capital: 10_000.0,
            risk_frac: 0.01,
            leverage: 5.0,
            margin_frac_max: 0.95,
            stop_atr: 2.0,
            rr: 6.96,
            be_trigger_atr: 1.0,
            be_lock_pct: 0.015,
            taker_bps: 4.0,
            slippage_bps: 0.0,
            funding_bps_8h: 1.0,
            min_qty: 0.001,
            ema_fast: EMA_FAST,
            ema_slow: EMA_SLOW,
            atr_period: ATR_PERIOD,
            stop_tf: StopTf::OneMinute,
            side_filter: None,
            vol_ratio_min: 0.0,
            same_bar: SameBar::InProgress,
            be_mode: BeMode::Literal,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Long,
    Short,
}

impl Side {
    #[must_use]
    pub fn sign(self) -> f64 {
        match self {
            Self::Long => 1.0,
            Self::Short => -1.0,
        }
    }

    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Long => "long",
            Self::Short => "short",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExitReason {
    Stop,
    TakeProfit,
    Reverse,
    EndOfData,
}

impl ExitReason {
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Stop => "stop",
            Self::TakeProfit => "target",
            Self::Reverse => "reverse",
            Self::EndOfData => "end",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Trade {
    pub symbol: String,
    pub side: Side,
    pub entry_ts: i64,
    pub exit_ts: i64,
    pub entry: f64,
    pub exit: f64,
    pub qty: f64,
    pub stop: f64,
    pub take_profit: f64,
    pub reason: ExitReason,
    /// Net of both taker fees and of funding while open.
    pub pnl: f64,
    /// Net PnL in units of the risked amount.
    pub r: f64,
    /// True once the breakeven ratchet armed during the trade.
    pub breakeven_armed: bool,
}

#[derive(Clone, Debug)]
pub struct Report {
    pub trades: Vec<Trade>,
    /// Equity at the close of each UTC day, oldest first.
    pub daily_equity: Vec<(i64, f64)>,
    pub signals: usize,
    pub rejected_margin: usize,
    pub final_equity: f64,
    pub net_pnl: f64,
    pub sharpe: f64,
    pub max_drawdown_pct: f64,
    pub profit_factor: f64,
    pub win_rate: f64,
    pub avg_trade: f64,
}

#[derive(Clone, Copy, Debug)]
struct Pos {
    side: Side,
    entry: f64,
    stop: f64,
    take_profit: f64,
    qty: f64,
    entry_ts: i64,
    atr: f64,
    /// Cash at risk at the initial stop; the denominator of `R`.
    risk_cash: f64,
    breakeven_armed: bool,
    funding_paid: f64,
}

struct Series {
    symbol: String,
    bars: Vec<Candle>,
    close: Vec<f64>,
    atr: Vec<Option<f64>>,
    /// ATR14 of the last completed 5m bar at each 1m bar.
    atr5: Vec<Option<f64>>,
    cross_long: Vec<bool>,
    cross_short: Vec<bool>,
    confirm_long: Vec<bool>,
    confirm_short: Vec<bool>,
    /// Signal bar volume over the trailing 20-bar mean clears the filter.
    volume_ok: Vec<bool>,
}

fn dec(value: rust_decimal::Decimal) -> f64 {
    value.to_f64().unwrap_or(0.0)
}

/// EMA at every bar, seeded with the simple average of the first `period`
/// closes. `None` before the seed.
#[must_use]
pub fn ema_path(closes: &[f64], period: usize) -> Vec<Option<f64>> {
    let mut out = vec![None; closes.len()];
    if period == 0 || closes.len() < period {
        return out;
    }
    let mut value = closes[..period].iter().sum::<f64>() / period as f64;
    out[period - 1] = Some(value);
    let k = 2.0 / (period as f64 + 1.0);
    for (i, close) in closes.iter().enumerate().skip(period) {
        value += (close - value) * k;
        out[i] = Some(value);
    }
    out
}

/// Wilder-smoothed ATR: the first value is the mean of the first `period` true
/// ranges, then `atr = (atr * (period - 1) + tr) / period`.
#[must_use]
pub fn wilder_atr(bars: &[Candle], period: usize) -> Vec<Option<f64>> {
    let mut out = vec![None; bars.len()];
    if bars.len() <= period || period == 0 {
        return out;
    }
    let mut tr = vec![0.0; bars.len()];
    for i in 1..bars.len() {
        let high = dec(bars[i].high);
        let low = dec(bars[i].low);
        let prev_close = dec(bars[i - 1].close);
        tr[i] = (high - low)
            .max((high - prev_close).abs())
            .max((low - prev_close).abs());
    }
    let mut value = tr[1..=period].iter().sum::<f64>() / period as f64;
    out[period] = Some(value);
    for i in period + 1..bars.len() {
        value = (value * (period as f64 - 1.0) + tr[i]) / period as f64;
        out[i] = Some(value);
    }
    out
}

/// Bucket 1m candles into 5m candles by open time.
#[must_use]
pub fn resample_5m(bars: &[Candle]) -> Vec<Candle> {
    let mut out: Vec<Candle> = Vec::with_capacity(bars.len() / 5 + 1);
    for bar in bars {
        let bucket = bar.open_time - bar.open_time.rem_euclid(MS_5M);
        match out.last_mut() {
            Some(last) if last.open_time == bucket => {
                last.high = last.high.max(bar.high);
                last.low = last.low.min(bar.low);
                last.close = bar.close;
                last.volume += bar.volume;
                last.quote_volume += bar.quote_volume;
                last.taker_buy_quote_volume += bar.taker_buy_quote_volume;
            }
            _ => out.push(Candle {
                open_time: bucket,
                open: bar.open,
                high: bar.high,
                low: bar.low,
                close: bar.close,
                volume: bar.volume,
                quote_volume: bar.quote_volume,
                taker_buy_quote_volume: bar.taker_buy_quote_volume,
            }),
        }
    }
    out
}

/// Whether a single new 5m close flips the 5m pair against the previous
/// completed bar. Returns `(golden, death)`.
fn partial_cross(
    prev_fast: f64,
    prev_slow: f64,
    close: f64,
    k_fast: f64,
    k_slow: f64,
) -> (bool, bool) {
    let fast = prev_fast + (close - prev_fast) * k_fast;
    let slow = prev_slow + (close - prev_slow) * k_slow;
    (
        prev_fast <= prev_slow && fast > slow,
        prev_fast >= prev_slow && fast < slow,
    )
}

/// The ATR that sets the stop distance for this bar.
fn pick_atr(atr1: Option<f64>, atr5: Option<f64>, price: f64, tf: StopTf) -> Option<f64> {
    match tf {
        StopTf::OneMinute => atr1,
        StopTf::FiveMinute => atr5,
        StopTf::Auto => {
            if let Some(a1) = atr1 {
                // A 2xATR(1m) stop that is already 0.25% wide is worth keeping;
                // below that the round trip eats it, so the 5m bar sets it.
                if a1 * 2.0 >= 0.0025 * price {
                    return Some(a1);
                }
            }
            atr5.or(atr1)
        }
    }
}

fn build_series(symbol: &str, bars: Vec<Candle>, params: &Params) -> Series {
    let same_bar = params.same_bar;
    let close: Vec<f64> = bars.iter().map(|b| dec(b.close)).collect();
    let atr = wilder_atr(&bars, params.atr_period);

    let fast1 = ema_path(&close, params.ema_fast);
    let slow1 = ema_path(&close, params.ema_slow);
    let mut cross_long = vec![false; bars.len()];
    let mut cross_short = vec![false; bars.len()];
    for i in 1..bars.len() {
        let (Some(f0), Some(s0), Some(f1), Some(s1)) =
            (fast1[i - 1], slow1[i - 1], fast1[i], slow1[i])
        else {
            continue;
        };
        if f0 <= s0 && f1 > s1 {
            cross_long[i] = true;
        }
        if f0 >= s0 && f1 < s1 {
            cross_short[i] = true;
        }
    }

    let bars5 = resample_5m(&bars);
    let close5: Vec<f64> = bars5.iter().map(|b| dec(b.close)).collect();
    let fast5 = ema_path(&close5, params.ema_fast);
    let slow5 = ema_path(&close5, params.ema_slow);
    let index5: HashMap<i64, usize> = bars5
        .iter()
        .enumerate()
        .map(|(i, b)| (b.open_time, i))
        .collect();

    let atr5_bars = wilder_atr(&bars5, params.atr_period);
    let mut atr5 = vec![None; bars.len()];
    for (i, bar) in bars.iter().enumerate() {
        let bucket = bar.open_time - bar.open_time.rem_euclid(MS_5M);
        if let Some(&b) = index5.get(&bucket) {
            if b > 0 {
                atr5[i] = atr5_bars[b - 1];
            }
        }
    }

    let mut confirm_long = vec![false; bars.len()];
    let mut confirm_short = vec![false; bars.len()];
    let k_fast = 2.0 / (params.ema_fast as f64 + 1.0);
    let k_slow = 2.0 / (params.ema_slow as f64 + 1.0);
    for (i, bar) in bars.iter().enumerate() {
        let bucket = bar.open_time - bar.open_time.rem_euclid(MS_5M);
        let Some(&b) = index5.get(&bucket) else {
            continue;
        };
        if b < params.ema_slow || b == 0 {
            continue;
        }
        if same_bar == SameBar::CloseOnly && bar.open_time.rem_euclid(MS_5M) != MS_5M - MS_1M {
            continue;
        }
        let (Some(prev_fast), Some(prev_slow)) = (fast5[b - 1], slow5[b - 1]) else {
            continue;
        };
        // The partial 5m bar is the next value in the 5m series: its close is
        // this 1m close.
        (confirm_long[i], confirm_short[i]) =
            partial_cross(prev_fast, prev_slow, close[i], k_fast, k_slow);
    }

    let mut volume_ok = vec![true; bars.len()];
    if params.vol_ratio_min > 0.0 {
        let volumes: Vec<f64> = bars.iter().map(|b| dec(b.volume)).collect();
        for i in VOLUME_WINDOW..bars.len() {
            let mean = volumes[i - VOLUME_WINDOW..i].iter().sum::<f64>() / VOLUME_WINDOW as f64;
            volume_ok[i] = mean > 0.0 && volumes[i] >= params.vol_ratio_min * mean;
        }
    }

    Series {
        symbol: symbol.to_string(),
        bars,
        close,
        atr,
        atr5,
        cross_long,
        cross_short,
        confirm_long,
        confirm_short,
        volume_ok,
    }
}

fn fee(bps: f64, notional: f64) -> f64 {
    notional * bps / 10_000.0
}

#[allow(clippy::too_many_arguments)]
fn book_exit(
    trades: &mut Vec<Trade>,
    cash: &mut f64,
    pos: Pos,
    price: f64,
    ts: i64,
    symbol: &str,
    params: &Params,
    reason: ExitReason,
) {
    // Taker exits fill worse by slippage; a target is a resting limit and
    // fills at the level.
    let slip = params.slippage_bps / 10_000.0;
    let fill = match reason {
        ExitReason::TakeProfit => price,
        _ => price * (1.0 - pos.side.sign() * slip),
    };
    let gross = (fill - pos.entry) * pos.side.sign() * pos.qty;
    let exit_fee = fee(params.taker_bps, pos.qty * fill);
    let entry_fee = fee(params.taker_bps, pos.qty * pos.entry);
    *cash += gross - exit_fee;
    let pnl = gross - exit_fee - entry_fee - pos.funding_paid;
    trades.push(Trade {
        symbol: symbol.to_string(),
        side: pos.side,
        entry_ts: pos.entry_ts,
        exit_ts: ts,
        entry: pos.entry,
        exit: fill,
        qty: pos.qty,
        stop: pos.stop,
        take_profit: pos.take_profit,
        reason,
        pnl,
        r: if pos.risk_cash > 0.0 {
            pnl / pos.risk_cash
        } else {
            0.0
        },
        breakeven_armed: pos.breakeven_armed,
    });
}

/// Run the strategy over a portfolio of symbols sharing one book.
#[must_use]
pub fn run(symbols: &[(String, Vec<Candle>)], params: &Params) -> Report {
    let series: Vec<Series> = symbols
        .iter()
        .map(|(symbol, bars)| build_series(symbol, bars.clone(), params))
        .collect();
    simulate(&series, params)
}

/// Execute the rules over already-prepared series. Split out so the execution
/// rules can be tested without having to engineer an indicator cross.
fn simulate(series: &[Series], params: &Params) -> Report {
    let mut cash = params.start_capital;
    let mut positions: Vec<Option<Pos>> = vec![None; series.len()];
    let mut last_close: Vec<f64> = series
        .iter()
        .map(|s| s.close.first().copied().unwrap_or(0.0))
        .collect();
    let mut trades: Vec<Trade> = Vec::new();
    let mut signals = 0_usize;
    let mut rejected_margin = 0_usize;
    let mut daily: HashMap<i64, f64> = HashMap::new();
    let mut last_funding_ts = i64::MIN;

    let equity_now = |cash: f64, positions: &[Option<Pos>], marks: &[f64]| -> f64 {
        let unrealised: f64 = positions
            .iter()
            .enumerate()
            .filter_map(|(i, p)| {
                p.as_ref()
                    .map(|p| (marks[i] - p.entry) * p.side.sign() * p.qty)
            })
            .sum();
        cash + unrealised
    };

    // Merge the symbol timelines by open time.
    let mut cursor = vec![0_usize; series.len()];
    loop {
        let mut next: Option<(i64, usize)> = None;
        for (s, series) in series.iter().enumerate() {
            let Some(bar) = series.bars.get(cursor[s]) else {
                continue;
            };
            if next.is_none_or(|(ts, _)| bar.open_time < ts) {
                next = Some((bar.open_time, s));
            }
        }
        let Some((ts, s)) = next else {
            break;
        };
        let i = cursor[s];
        cursor[s] += 1;
        let bar = &series[s].bars[i];
        let high = dec(bar.high);
        let low = dec(bar.low);
        let mark = series[s].close[i];
        last_close[s] = mark;

        // Funding is charged once per boundary, against each open position.
        if ts % MS_8H == 0 && ts != last_funding_ts {
            last_funding_ts = ts;
            for (k, pos) in positions.iter_mut().enumerate() {
                if let Some(p) = pos.as_mut() {
                    let cost =
                        p.qty * last_close[k] * params.funding_bps_8h / 10_000.0 * p.side.sign();
                    cash -= cost;
                    p.funding_paid += cost;
                }
            }
        }

        // Intrabar stop, then target. A bar that touches both is booked as a
        // loss: the bar's path is unknown, so the pessimistic order is used.
        if let Some(p) = positions[s] {
            let hit_stop = if p.side == Side::Long {
                low <= p.stop
            } else {
                high >= p.stop
            };
            let hit_target = if p.side == Side::Long {
                high >= p.take_profit
            } else {
                low <= p.take_profit
            };
            let exit = if hit_stop {
                // The bar can gap through the stop: the taker order then
                // fills at the open (already beyond the level), not the level.
                let open = dec(bar.open);
                let fill = if p.side == Side::Long {
                    p.stop.min(open)
                } else {
                    p.stop.max(open)
                };
                Some((fill, ExitReason::Stop))
            } else if hit_target {
                Some((p.take_profit, ExitReason::TakeProfit))
            } else {
                None
            };
            if let Some((price, reason)) = exit {
                book_exit(
                    &mut trades,
                    &mut cash,
                    p,
                    price,
                    ts,
                    &series[s].symbol,
                    params,
                    reason,
                );
                positions[s] = None;
            }
        }

        // Breakeven ratchet: armed once price is the trigger ATR in favor, it
        // moves the stop to entry ± lock and never back.
        let mut ratchet_to_market = false;
        if let Some(p) = positions[s].as_mut() {
            if params.be_trigger_atr > 0.0 {
                let armed = match p.side {
                    Side::Long => high >= p.entry + params.be_trigger_atr * p.atr,
                    Side::Short => low <= p.entry - params.be_trigger_atr * p.atr,
                };
                if armed {
                    let target = p.entry * (1.0 + p.side.sign() * params.be_lock_pct);
                    let tighter = match p.side {
                        Side::Long => target > p.stop,
                        Side::Short => target < p.stop,
                    };
                    // A stop on the far side of the mark protects nothing:
                    // the price is already past it, so a stop order placed
                    // there fires into the market. The live guard refuses the
                    // level; the literal reading takes it to market — closing
                    // at this bar's close, the price actually on offer, not
                    // booking a fill at a level that never traded.
                    let protective = match p.side {
                        Side::Long => target < mark,
                        Side::Short => target > mark,
                    };
                    if tighter && (params.be_mode == BeMode::Literal || protective) {
                        if protective {
                            p.stop = target;
                            p.breakeven_armed = true;
                        } else {
                            ratchet_to_market = true;
                        }
                    }
                }
            }
        }
        if ratchet_to_market {
            if let Some(mut p) = positions[s].take() {
                p.breakeven_armed = true;
                book_exit(
                    &mut trades,
                    &mut cash,
                    p,
                    mark,
                    ts,
                    &series[s].symbol,
                    params,
                    ExitReason::Stop,
                );
            }
        }

        // Signals.
        let want = if !series[s].volume_ok[i] {
            None
        } else if series[s].cross_long[i] && series[s].confirm_long[i] {
            Some(Side::Long)
        } else if series[s].cross_short[i] && series[s].confirm_short[i] {
            Some(Side::Short)
        } else {
            None
        };
        let want = want.filter(|w| params.side_filter.is_none_or(|f| f == *w));
        if let Some(want) = want {
            signals += 1;
            if let Some(p) = positions[s] {
                if p.side != want {
                    book_exit(
                        &mut trades,
                        &mut cash,
                        p,
                        mark,
                        ts,
                        &series[s].symbol,
                        params,
                        ExitReason::Reverse,
                    );
                    positions[s] = None;
                }
            }
            if positions[s].is_none() {
                if let Some(atr) =
                    pick_atr(series[s].atr[i], series[s].atr5[i], mark, params.stop_tf)
                {
                    let stop_dist = params.stop_atr * atr;
                    if stop_dist > 0.0 {
                        let equity = equity_now(cash, &positions, &last_close);
                        let qty = (params.risk_frac * equity / stop_dist).max(params.min_qty);
                        let notional = qty * mark;
                        let margin = notional / params.leverage;
                        if margin > params.margin_frac_max * equity {
                            rejected_margin += 1;
                        } else {
                            cash -= fee(params.taker_bps, notional);
                            let dir = want.sign();
                            positions[s] = Some(Pos {
                                side: want,
                                entry: mark,
                                stop: mark - dir * stop_dist,
                                take_profit: mark + dir * stop_dist * params.rr,
                                qty,
                                entry_ts: ts,
                                atr,
                                risk_cash: qty * stop_dist,
                                breakeven_armed: false,
                                funding_paid: 0.0,
                            });
                        }
                    }
                }
            }
        }

        let equity = equity_now(cash, &positions, &last_close);
        daily.insert(ts.div_euclid(86_400_000), equity);
    }

    // Close whatever is still open at the final price.
    for (s, pos) in positions.iter_mut().enumerate() {
        if let Some(p) = pos.take() {
            let ts = series[s].bars.last().map_or(p.entry_ts, |b| b.open_time);
            book_exit(
                &mut trades,
                &mut cash,
                p,
                last_close[s],
                ts,
                &series[s].symbol,
                params,
                ExitReason::EndOfData,
            );
        }
    }

    let mut daily_equity: Vec<(i64, f64)> = daily.into_iter().collect();
    daily_equity.sort_by_key(|(day, _)| *day);

    let net_pnl = cash - params.start_capital;
    let wins: f64 = trades.iter().filter(|t| t.pnl > 0.0).map(|t| t.pnl).sum();
    let losses: f64 = trades.iter().filter(|t| t.pnl < 0.0).map(|t| -t.pnl).sum();
    let win_rate = if trades.is_empty() {
        0.0
    } else {
        trades.iter().filter(|t| t.pnl > 0.0).count() as f64 / trades.len() as f64
    };
    let avg_trade = if trades.is_empty() {
        0.0
    } else {
        net_pnl / trades.len() as f64
    };
    let profit_factor = if losses > 0.0 {
        wins / losses
    } else if wins > 0.0 {
        f64::INFINITY
    } else {
        0.0
    };

    Report {
        sharpe: sharpe(&daily_equity),
        max_drawdown_pct: max_drawdown_pct(&daily_equity),
        profit_factor,
        win_rate,
        avg_trade,
        net_pnl,
        final_equity: cash,
        signals,
        rejected_margin,
        trades,
        daily_equity,
    }
}

fn sharpe(daily: &[(i64, f64)]) -> f64 {
    if daily.len() < 3 {
        return 0.0;
    }
    let returns: Vec<f64> = daily
        .windows(2)
        .filter_map(|w| {
            let prev = w[0].1;
            let next = w[1].1;
            (prev > 0.0).then(|| next / prev - 1.0)
        })
        .collect();
    if returns.len() < 2 {
        return 0.0;
    }
    let mean = returns.iter().sum::<f64>() / returns.len() as f64;
    let var = returns.iter().map(|r| (r - mean).powi(2)).sum::<f64>() / (returns.len() - 1) as f64;
    let sd = var.sqrt();
    if sd == 0.0 {
        return 0.0;
    }
    mean / sd * 365.0_f64.sqrt()
}

fn max_drawdown_pct(daily: &[(i64, f64)]) -> f64 {
    let mut peak = f64::NEG_INFINITY;
    let mut worst = 0.0_f64;
    for (_, equity) in daily {
        peak = peak.max(*equity);
        if peak > 0.0 {
            worst = worst.max((peak - equity) / peak);
        }
    }
    worst * 100.0
}

#[cfg(test)]
mod tests {
    use rust_decimal::Decimal;
    use rust_decimal::prelude::FromPrimitive;

    use super::*;

    fn d(value: f64) -> Decimal {
        Decimal::from_f64(value).unwrap()
    }

    /// Bar i of a synthetic series; timestamps are minute-aligned and start on
    /// an 8h funding boundary so funding never fires mid-test.
    fn candle(i: i64, open: f64, high: f64, low: f64, close: f64) -> Candle {
        Candle {
            open_time: 1_700_006_400_000 + i * MS_1M,
            open: d(open),
            high: d(high),
            low: d(low),
            close: d(close),
            volume: Decimal::ONE,
            quote_volume: Decimal::ONE,
            taker_buy_quote_volume: Decimal::ZERO,
        }
    }

    /// A series with a flat ATR and no signals; tests raise the flags they need.
    fn flat(bars: Vec<Candle>, atr: f64) -> Series {
        let close = bars.iter().map(|b| dec(b.close)).collect();
        let n = bars.len();
        Series {
            symbol: "TESTUSDT".into(),
            bars,
            close,
            atr: vec![Some(atr); n],
            atr5: vec![Some(atr); n],
            cross_long: vec![false; n],
            cross_short: vec![false; n],
            confirm_long: vec![false; n],
            confirm_short: vec![false; n],
            volume_ok: vec![true; n],
        }
    }

    fn near(a: f64, b: f64, eps: f64) -> bool {
        (a - b).abs() <= eps
    }

    #[test]
    fn ema_seeds_with_the_simple_average_then_smooths() {
        let closes: Vec<f64> = (1..=12).map(f64::from).collect();
        let path = ema_path(&closes, 10);
        assert!(path[..9].iter().all(Option::is_none));
        // Seed: mean of 1..=10 = 5.5, then k = 2/11 per bar.
        assert!(near(path[9].unwrap(), 5.5, 1e-9));
        let expected_10 = 5.5 + (11.0 - 5.5) * (2.0 / 11.0);
        assert!(near(path[10].unwrap(), expected_10, 1e-9));
        let expected_11 = expected_10 + (12.0 - expected_10) * (2.0 / 11.0);
        assert!(near(path[11].unwrap(), expected_11, 1e-9));
    }

    #[test]
    fn wilder_atr_seeds_with_the_mean_then_smooths() {
        // 15 flat bars of range 2, plus one bar of range 4 at the end.
        let mut bars: Vec<Candle> = (0..15)
            .map(|i| candle(i, 100.0, 101.0, 99.0, 100.0))
            .collect();
        bars.push(candle(15, 100.0, 103.0, 99.0, 100.0));
        let atr = wilder_atr(&bars, 14);
        assert!(near(atr[14].unwrap(), 2.0, 1e-9));
        // TR at bar 15 = max(4, |103-100|, |99-100|) = 4.
        let expected = (2.0 * 13.0 + 4.0) / 14.0;
        assert!(near(atr[15].unwrap(), expected, 1e-9));
    }

    #[test]
    fn resample_buckets_five_minutes() {
        let bars: Vec<Candle> = vec![
            candle(0, 100.0, 101.0, 99.0, 100.5),
            candle(1, 100.5, 102.0, 100.0, 101.0),
            candle(5, 101.0, 101.5, 100.5, 101.2),
        ];
        let five = resample_5m(&bars);
        assert_eq!(five.len(), 2);
        assert!(near(dec(five[0].high), 102.0, 1e-9));
        assert!(near(dec(five[0].low), 99.0, 1e-9));
        assert!(near(dec(five[0].close), 101.0, 1e-9));
        assert!(near(dec(five[0].open), 100.0, 1e-9));
    }

    #[test]
    fn stop_distance_and_size_follow_the_specification() {
        let bars = vec![
            candle(0, 100.0, 100.0, 100.0, 100.0),
            candle(1, 100.0, 100.5, 99.5, 100.0),
            candle(2, 100.0, 100.2, 97.9, 99.0),
        ];
        let mut series = flat(bars, 1.0);
        series.cross_long[1] = true;
        series.confirm_long[1] = true;

        let report = simulate(&[series], &Params::default());
        assert_eq!(report.signals, 1);
        assert_eq!(report.trades.len(), 1);
        let trade = &report.trades[0];
        // 1% of 10,000 over a 2.0 stop distance = 50 contracts.
        assert!(near(trade.qty, 50.0, 1e-9));
        assert!(near(trade.stop, 98.0, 1e-9));
        assert!(near(trade.take_profit, 113.92, 1e-9));
        assert_eq!(trade.reason, ExitReason::Stop);
        // -2.0 per contract, less the two 4bp taker fees.
        assert!(near(trade.pnl, -103.96, 0.01), "pnl {}", trade.pnl);
        assert!(near(trade.r, -1.04, 0.001));
    }

    #[test]
    fn target_hit_books_six_point_96_r() {
        let bars = vec![
            candle(0, 100.0, 100.0, 100.0, 100.0),
            candle(1, 100.0, 100.5, 99.5, 100.0),
            candle(2, 100.0, 115.0, 100.0, 114.0),
        ];
        let mut series = flat(bars, 1.0);
        series.cross_long[1] = true;
        series.confirm_long[1] = true;

        let report = simulate(&[series], &Params::default());
        let trade = &report.trades[0];
        assert_eq!(trade.reason, ExitReason::TakeProfit);
        assert!(near(trade.exit, 113.92, 1e-9));
        assert!(near(trade.r, 6.92, 0.02), "r {}", trade.r);
    }

    #[test]
    fn breakeven_ratchet_locks_one_and_a_half_percent() {
        let bars = vec![
            candle(0, 100.0, 100.0, 100.0, 100.0),
            candle(1, 100.0, 100.5, 99.5, 100.0),
            // Reaches 1xATR in favor: stop moves to 101.5, below the mark.
            candle(2, 100.0, 102.0, 100.4, 101.8),
            // Normal pullback takes the locked stop out.
            candle(3, 101.8, 101.9, 101.4, 101.5),
        ];
        let mut series = flat(bars, 1.0);
        series.cross_long[1] = true;
        series.confirm_long[1] = true;

        let report = simulate(&[series], &Params::default());
        let trade = &report.trades[0];
        assert!(trade.breakeven_armed);
        assert!(near(trade.stop, 101.5, 1e-9));
        assert_eq!(trade.reason, ExitReason::Stop);
        assert!(near(trade.exit, 101.5, 1e-9));
        assert!(trade.pnl > 0.0, "pnl {}", trade.pnl);
    }

    #[test]
    fn a_ratchet_on_the_wrong_side_of_the_mark_closes_at_the_market() {
        // Entry 100, ATR 1, trigger 1xATR arms on bar 2 (high 101.2). The
        // 1.5% lock would sit at 101.5 — above the mark (101.0), a level the
        // market never traded. A sell-stop placed beyond the market fires
        // into it: the position must close at the bar's close, not book 101.5.
        let bars = vec![
            candle(0, 100.0, 100.0, 100.0, 100.0),
            candle(1, 100.0, 100.5, 99.5, 100.0),
            candle(2, 100.0, 101.2, 100.4, 101.0),
            candle(3, 101.0, 101.3, 101.0, 101.1),
        ];
        let mut series = flat(bars, 1.0);
        series.cross_long[1] = true;
        series.confirm_long[1] = true;

        let report = simulate(&[series], &Params::default());
        let trade = &report.trades[0];
        assert!(trade.breakeven_armed);
        assert_eq!(trade.reason, ExitReason::Stop);
        assert!(near(trade.exit, 101.0, 1e-9), "exit {}", trade.exit);
        assert_eq!(trade.exit_ts, 1_700_006_400_000 + 2 * MS_1M);
    }

    #[test]
    fn a_long_stop_that_gaps_through_fills_at_the_open() {
        // Entry 100, ATR 1 -> stop 98. Bar 2 opens at 97.0, already past the
        // stop: the taker stop-market fills at the open (97.0), not 98.0.
        let bars = vec![
            candle(0, 100.0, 100.0, 100.0, 100.0),
            candle(1, 100.0, 100.5, 99.5, 100.0),
            candle(2, 97.0, 97.5, 96.0, 96.5),
        ];
        let mut series = flat(bars, 1.0);
        series.cross_long[1] = true;
        series.confirm_long[1] = true;

        let report = simulate(&[series], &Params::default());
        let trade = &report.trades[0];
        assert_eq!(trade.reason, ExitReason::Stop);
        assert!(near(trade.exit, 97.0, 1e-9), "exit {}", trade.exit);
        assert!(trade.pnl < 0.0, "pnl {}", trade.pnl);
    }

    #[test]
    fn slippage_worsens_taker_exits_but_not_targets() {
        let params = Params {
            slippage_bps: 10.0,
            ..Params::default()
        };
        // A plain stop hit: level 98.0, 10bp against the long -> 97.902.
        let bars = vec![
            candle(0, 100.0, 100.0, 100.0, 100.0),
            candle(1, 100.0, 100.5, 99.5, 100.0),
            candle(2, 100.0, 100.2, 97.9, 98.5),
        ];
        let mut series = flat(bars, 1.0);
        series.cross_long[1] = true;
        series.confirm_long[1] = true;
        let report = simulate(&[series], &params);
        let trade = &report.trades[0];
        assert!(near(trade.exit, 97.902, 1e-9), "exit {}", trade.exit);

        // A target is a resting limit: it fills at the level, no slippage.
        let bars = vec![
            candle(0, 100.0, 100.0, 100.0, 100.0),
            candle(1, 100.0, 100.5, 99.5, 100.0),
            candle(2, 100.0, 115.0, 100.0, 114.0),
        ];
        let mut series = flat(bars, 1.0);
        series.cross_long[1] = true;
        series.confirm_long[1] = true;
        let report = simulate(&[series], &params);
        let trade = &report.trades[0];
        assert_eq!(trade.reason, ExitReason::TakeProfit);
        assert!(near(trade.exit, 113.92, 1e-9), "exit {}", trade.exit);
    }

    #[test]
    fn a_short_stop_that_gaps_through_fills_at_the_open() {
        // Short entry 100, ATR 1 -> stop 102. Bar 2 opens at 103.0, already
        // past the stop: the buy-stop fills at the open (103.0), not 102.0.
        let bars = vec![
            candle(0, 100.0, 100.0, 100.0, 100.0),
            candle(1, 100.0, 100.5, 99.5, 100.0),
            candle(2, 103.0, 104.0, 102.5, 103.5),
        ];
        let mut series = flat(bars, 1.0);
        series.cross_short[1] = true;
        series.confirm_short[1] = true;

        let report = simulate(&[series], &Params::default());
        let trade = &report.trades[0];
        assert_eq!(trade.side, Side::Short);
        assert_eq!(trade.reason, ExitReason::Stop);
        assert!(near(trade.exit, 103.0, 1e-9), "exit {}", trade.exit);
    }

    #[test]
    fn guard_mode_refuses_a_stop_beyond_the_mark() {
        // Same bars as the literal ratchet test: the 1.5% level is above the
        // mark, so the protected reading never arms it.
        let bars = vec![
            candle(0, 100.0, 100.0, 100.0, 100.0),
            candle(1, 100.0, 100.5, 99.5, 100.0),
            candle(2, 100.0, 101.2, 100.4, 101.0),
            candle(3, 101.0, 101.3, 101.0, 101.1),
        ];
        let mut series = flat(bars, 1.0);
        series.cross_long[1] = true;
        series.confirm_long[1] = true;

        let report = simulate(
            &[series],
            &Params {
                be_mode: BeMode::Protective,
                ..Params::default()
            },
        );
        let trade = &report.trades[0];
        assert!(!trade.breakeven_armed);
        assert!(near(trade.stop, 98.0, 1e-9));
        assert_eq!(trade.reason, ExitReason::EndOfData);
    }

    #[test]
    fn auto_stop_switches_to_five_minutes_inside_the_cost_band() {
        // 0.05% ATR on a 60,000 price: 2xATR is 0.10%, inside the band.
        assert_eq!(
            pick_atr(Some(30.0), Some(120.0), 60_000.0, StopTf::Auto),
            Some(120.0)
        );
        // 0.5% ATR: the 1m stop is already wide, keep it.
        assert_eq!(
            pick_atr(Some(150.0), Some(600.0), 60_000.0, StopTf::Auto),
            Some(150.0)
        );
        assert_eq!(
            pick_atr(None, Some(120.0), 60_000.0, StopTf::Auto),
            Some(120.0)
        );
        assert_eq!(
            pick_atr(Some(30.0), None, 60_000.0, StopTf::Auto),
            Some(30.0)
        );
    }

    #[test]
    fn daily_equity_has_one_row_per_utc_day() {
        // Three days of minute bars; the map must key on days, not minutes.
        let bars: Vec<Candle> = (0..(3 * 1440))
            .map(|i| candle(i, 100.0, 100.1, 99.9, 100.0))
            .collect();
        let report = simulate(&[flat(bars, 1.0)], &Params::default());
        assert_eq!(
            report.daily_equity.len(),
            3,
            "rows: {}",
            report.daily_equity.len()
        );
    }

    #[test]
    fn margin_above_ninety_five_percent_of_capital_is_rejected() {
        let bars = vec![
            candle(0, 100.0, 100.0, 100.0, 100.0),
            candle(1, 100.0, 100.5, 99.5, 100.0),
        ];
        let mut series = flat(bars, 0.05);
        series.cross_long[1] = true;
        series.confirm_long[1] = true;

        let report = simulate(&[series], &Params::default());
        assert_eq!(report.signals, 1);
        assert_eq!(report.rejected_margin, 1);
        assert!(report.trades.is_empty());
    }

    #[test]
    fn size_is_floored_at_one_thousandth_of_a_contract() {
        let bars = vec![
            candle(0, 60_000.0, 60_000.0, 60_000.0, 60_000.0),
            candle(1, 60_000.0, 60_000.0, 60_000.0, 60_000.0),
        ];
        let mut series = flat(bars, 60_000.0);
        series.cross_long[1] = true;
        series.confirm_long[1] = true;

        let report = simulate(&[series], &Params::default());
        assert_eq!(report.trades.len(), 1);
        assert!(near(report.trades[0].qty, 0.001, 1e-12));
    }

    #[test]
    fn opposite_signal_reverses_the_position() {
        let bars = vec![
            candle(0, 100.0, 100.0, 100.0, 100.0),
            candle(1, 100.0, 100.5, 99.5, 100.0),
            candle(2, 100.0, 100.5, 99.5, 100.0),
            candle(3, 100.0, 100.5, 99.5, 100.0),
            candle(4, 100.0, 100.5, 99.5, 100.0),
        ];
        let mut series = flat(bars, 1.0);
        series.cross_long[1] = true;
        series.confirm_long[1] = true;
        series.cross_short[3] = true;
        series.confirm_short[3] = true;

        let report = simulate(&[series], &Params::default());
        assert_eq!(report.signals, 2);
        assert_eq!(report.trades.len(), 2);
        assert_eq!(report.trades[0].side, Side::Long);
        assert_eq!(report.trades[0].reason, ExitReason::Reverse);
        assert_eq!(report.trades[1].side, Side::Short);
        assert_eq!(report.trades[1].reason, ExitReason::EndOfData);
    }

    #[test]
    fn a_cross_without_the_higher_timeframe_is_not_a_signal() {
        let bars = vec![
            candle(0, 100.0, 100.0, 100.0, 100.0),
            candle(1, 100.0, 100.5, 99.5, 100.0),
            candle(2, 100.0, 100.5, 99.5, 100.0),
        ];
        let mut series = flat(bars, 1.0);
        series.cross_long[1] = true;
        // confirm_long stays false.

        let report = simulate(&[series], &Params::default());
        assert_eq!(report.signals, 0);
        assert!(report.trades.is_empty());
    }

    #[test]
    fn partial_bar_cross_requires_a_flip_against_the_last_completed_bar() {
        let k_fast = 2.0 / (EMA_FAST as f64 + 1.0);
        let k_slow = 2.0 / (EMA_SLOW as f64 + 1.0);
        // Fast level with slow and a close above both: no flip yet, because
        // the previous bar was not below.
        assert_eq!(
            partial_cross(10.0, 10.0, 11.0, k_fast, k_slow),
            (true, false)
        );
        // Fast below slow, close not enough to cross.
        assert_eq!(
            partial_cross(9.0, 10.0, 9.5, k_fast, k_slow),
            (false, false)
        );
        // Fast above slow, close not enough to cross back.
        assert_eq!(
            partial_cross(11.0, 10.0, 9.0, k_fast, k_slow),
            (false, false)
        );
        // Fast well below slow and a close that clears it.
        assert_eq!(
            partial_cross(9.0, 10.0, 40.0, k_fast, k_slow),
            (true, false)
        );
    }

    #[test]
    fn indicator_paths_produce_crosses_and_confirmations_on_real_shaped_data() {
        // 300 bars down, then 100 up. The turn lands at 5m bar 60, far enough
        // in for a 30-period 5m EMA to exist on both sides of it.
        let mut bars = Vec::new();
        for i in 0..300 {
            let price = 100.0 - i as f64 * 0.1;
            bars.push(candle(i, price, price + 0.02, price - 0.02, price));
        }
        for i in 300..400 {
            let price = 70.0 + (i - 300) as f64 * 0.5;
            bars.push(candle(i, price, price + 0.02, price - 0.02, price));
        }
        let series = build_series("TESTUSDT", bars, &Params::default());
        let crosses = series.cross_long.iter().filter(|x| **x).count();
        let confirms = series.confirm_long.iter().filter(|x| **x).count();
        assert!(crosses > 0, "1m path never crossed");
        assert!(confirms > 0, "5m path never confirmed");
        // The filter can only remove signals, never invent them.
        let both = (0..series.bars.len())
            .filter(|i| series.cross_long[*i] && series.confirm_long[*i])
            .count();
        assert!(both <= crosses.min(confirms));
    }
}
