use rust_decimal::Decimal;
use rust_decimal::prelude::{FromPrimitive, ToPrimitive};

use crate::exchange::types::Candle;

pub fn sma(values: &[Decimal], period: usize) -> Option<Decimal> {
    if period == 0 || values.len() < period {
        return None;
    }
    let sum: Decimal = values[values.len() - period..].iter().sum();
    Some(sum / Decimal::from(period as u64))
}

pub fn ema(values: &[Decimal], period: usize) -> Option<Decimal> {
    ema_path(values, period).and_then(|path| path.last().copied())
}

/// The EMA at every bar from the seed onward: index `i` holds the EMA of
/// `values[..=i + period - 1]`, so the path runs oldest-first and ends on the
/// newest value. `None` when there are fewer than `period` values.
///
/// [`ema`] reads the last entry; this exists because an EMA(10/30) cross is a
/// relationship between two *paths*, and the latest pair of values cannot say
/// when the fast one crossed.
pub fn ema_path(values: &[Decimal], period: usize) -> Option<Vec<Decimal>> {
    if period == 0 || values.len() < period {
        return None;
    }
    let seed: Decimal = values[..period].iter().sum::<Decimal>() / Decimal::from(period as u64);
    let k = Decimal::from(2) / Decimal::from(period as u64 + 1);
    let mut path = Vec::with_capacity(values.len() - period + 1);
    let mut value = seed;
    path.push(value);
    for v in &values[period..] {
        value = (*v - value) * k + value;
        path.push(value);
    }
    Some(path)
}

/// Bars since `fast` last crossed `slow`, on paths aligned at their newest
/// entry. `Some(0)` means the newest aligned bar carries the cross; `Some(n)`
/// means the cross printed `n` bars earlier. `None` when the pair is ordered
/// across the whole shared window or never flips inside it.
///
/// Bars where the two are exactly equal are skipped rather than counted as a
/// flip: a touch is not a cross, and the sign that survives is the last one
/// that printed.
pub fn cross_age(fast: &[Decimal], slow: &[Decimal]) -> Option<usize> {
    let len = fast.len().min(slow.len());
    if len < 2 {
        return None;
    }
    let mut newest_above: Option<bool> = None;
    for index in (0..len).rev() {
        let delta = fast[fast.len() - len + index] - slow[slow.len() - len + index];
        if delta.is_zero() {
            continue;
        }
        let above = delta.is_sign_positive();
        match newest_above {
            None => newest_above = Some(above),
            Some(previous) if previous != above => return Some(len - 1 - index),
            Some(_) => {}
        }
    }
    None
}

pub fn rsi(values: &[Decimal], period: usize) -> Option<Decimal> {
    if period == 0 || values.len() <= period {
        return None;
    }
    let window = &values[values.len() - period - 1..];
    let mut gains = Decimal::ZERO;
    let mut losses = Decimal::ZERO;
    for pair in window.windows(2) {
        let delta = pair[1] - pair[0];
        if delta.is_sign_negative() {
            losses += delta.abs();
        } else {
            gains += delta;
        }
    }
    if gains.is_zero() && losses.is_zero() {
        // A flat window has no movement to measure. The no-loss branch below
        // used to return 100 here, which read "no trades" as "maximally
        // overbought" and put frozen books in front of the judge as longs.
        return None;
    }
    if losses.is_zero() {
        return Some(Decimal::from(100));
    }
    let rs = gains / losses;
    Some(Decimal::from(100) - (Decimal::from(100) / (Decimal::ONE + rs)))
}

/// Wilder-style average true range.
pub fn atr(candles: &[Candle], period: usize) -> Decimal {
    if candles.len() < 2 {
        return Decimal::ZERO;
    }
    let start = candles.len().saturating_sub(period.max(1) + 1);
    let mut sum = Decimal::ZERO;
    let mut count = 0_u64;
    for pair in candles[start..].windows(2) {
        let high = pair[1].high;
        let low = pair[1].low;
        let prev_close = pair[0].close;
        let tr = (high - low)
            .max((high - prev_close).abs())
            .max((low - prev_close).abs());
        sum += tr;
        count += 1;
    }
    if count == 0 {
        Decimal::ZERO
    } else {
        sum / Decimal::from(count)
    }
}

/// A calibrated 2-state trend filter: level and velocity in log-price space.
///
/// `r` and `target_bars` travel together on purpose. `target_bars` sets the
/// steady-state gain (`alpha = 2 / (N + 1)`) through the Kalata conversion,
/// and `r` sets the measurement-noise scale the gain sits on. Pairing an `r`
/// calibrated for one `N` with another `N` silently changes the filter.
#[derive(Debug, Clone, Copy)]
pub struct TrendCal {
    r: f64,
    target_bars: f64,
}

impl TrendCal {
    /// Both values must be finite, `r > 0`, and `target_bars > 1`.
    #[must_use]
    pub fn new(r: f64, target_bars: f64) -> Option<Self> {
        if !r.is_finite() || r <= 0.0 || !target_bars.is_finite() || target_bars <= 1.0 {
            return None;
        }
        Some(Self { r, target_bars })
    }

    #[must_use]
    pub fn r(&self) -> f64 {
        self.r
    }

    #[must_use]
    pub fn target_bars(&self) -> f64 {
        self.target_bars
    }
}

/// One reading of the trend filter over a candle window.
#[derive(Debug, Clone)]
pub struct TrendReading {
    /// Level in price units.
    pub level: Decimal,
    /// Log-price velocity, in percent per bar.
    pub velocity_pct: f64,
    /// Velocity divided by its standard deviation: a scale-free trend score.
    pub velocity_z: f64,
    /// One standard deviation of the level, in percent of price.
    pub unc_pct: f64,
    /// Mean normalised innovation squared over the window.
    ///
    /// This is a misfit diagnostic, not a tuning target with a tight band.
    /// Its calibrated value is 1.0, but its baseline depends on both
    /// `target_bars` and the window: measured 0.71 at N=20/80 bars, 0.61 at
    /// N=30, 0.41 at N=50, and 0.98 at N=20/400 bars. Gate on absolute
    /// misfit (`> NIS_MISFIT_MAX`), never on a narrow band around 1.0.
    pub nis_mean: f64,
}

struct RawReading {
    level: f64,
    velocity: f64,
    p00: f64,
    p11: f64,
    nis_mean: f64,
    /// The last level gain, exposed so tests can pin the Kalata conversion.
    /// Only the test build reads it; production code never does.
    #[allow(dead_code)]
    gain: f64,
}

/// Calibrate `R` so the filter's innovations normalise to 1 on this history.
///
/// The seed is fixed at 1.0 and the returned value is `R_SEED * mean NIS` at
/// the seed, which is the measurement variance the window implies. The seed
/// choice is irrelevant to four decimal places (verified across x0.25..x16),
/// and `R_SEED = 1.0` keeps the number free of price scale.
///
/// Calibrate on a long history (1500+ bars). Measured p90/p10 of `R` is 3.73x
/// on 60 bars, 2.21x on 200, and 1.34x on 2000: the short windows are regime
/// noise, not calibration.
#[must_use]
pub fn calibrate_r(candles: &[Candle], target_bars: f64) -> Option<f64> {
    const R_SEED: f64 = 1.0;
    if !target_bars.is_finite() || target_bars <= 1.0 {
        return None;
    }
    if candles.len() < (3.0 * target_bars) as usize {
        return None;
    }
    let closes = valid_closes(candles)?;
    let raw = run_filter(&closes, target_bars, R_SEED)?;
    let r = R_SEED * raw.nis_mean;
    (r.is_finite() && r > 0.0).then_some(r)
}

/// Run the 2-state filter over the window and return the last reading.
///
/// Pure over its input: no state survives the call, so replaying the same
/// candles always yields the same numbers.
#[must_use]
pub fn trend(candles: &[Candle], cal: TrendCal) -> Option<TrendReading> {
    let n = cal.target_bars();
    if candles.len() < (3.0 * n) as usize {
        return None;
    }
    let closes = valid_closes(candles)?;
    let raw = run_filter(&closes, n, cal.r())?;
    Some(TrendReading {
        level: Decimal::from_f64(raw.level)?,
        velocity_pct: raw.velocity * 100.0,
        velocity_z: if raw.p11 > 0.0 {
            raw.velocity / raw.p11.sqrt()
        } else {
            0.0
        },
        unc_pct: raw.p00.sqrt() * 100.0,
        nis_mean: raw.nis_mean,
    })
}

/// Percent change from `prev` to `now`. `None` when `prev` is zero.
#[must_use]
pub fn pct_change(now: Decimal, prev: Decimal) -> Option<Decimal> {
    if prev.is_zero() {
        return None;
    }
    Some((now - prev) / prev * Decimal::from(100))
}

/// The window every 1h range reading uses.
///
/// The gate, the `market` tool, the review tape and the scan all read the
/// same 50 completed bars. A 200-bar reading of the same series is a
/// different number (SOLUSDT on 2026-11-18 read 0.8296 over 50 bars and 0.3992
/// over 200), and two layers disagreeing about the tape is how a
/// recommendation came to contradict the gate. One window, one number.
pub const RANGE_POSITION_BARS: usize = 50;

/// The trailing `RANGE_POSITION_BARS` bars of `candles`.
#[must_use]
pub fn range_window(candles: &[Candle]) -> &[Candle] {
    let start = candles.len().saturating_sub(RANGE_POSITION_BARS);
    &candles[start..]
}

/// True when no trade happened in the window: one price and no volume.
///
/// Every indicator over such a window is degenerate — RSI's no-loss branch
/// reports 100, ATR is zero, the range has no span — so a frozen book is not a
/// reading. On 2026-11-18 RDNTUSDT and PTBUSDT had no prints for days and
/// still reached the judge as `LONG 0.63` and `HOLD 0.62`.
#[must_use]
pub fn dead_window(candles: &[Candle]) -> bool {
    let Some(first) = candles.first() else {
        return true;
    };
    // One bar is not a window: nothing can be computed from it either.
    if candles.len() < 2 {
        return true;
    }
    candles
        .iter()
        .all(|candle| candle.close == first.close && candle.volume.is_zero())
}

/// Where the last close sits in the window's high-low range: 0 at the low,
/// 1 at the high. `None` when the window has no range.
#[must_use]
pub fn range_position(candles: &[Candle]) -> Option<Decimal> {
    let high = candles.iter().map(|c| c.high).max()?;
    let low = candles.iter().map(|c| c.low).min()?;
    let last = candles.last()?.close;
    let span = high - low;
    if span.is_zero() {
        return None;
    }
    Some((last - low) / span)
}

/// The trend horizon in bars: 20 bars on 1h candles is about one day.
pub const TREND_TARGET_BARS: f64 = 20.0;

/// The mean-NIS tripwire above which the trend reading is out of model.
///
/// Calibrated NIS is 1.0 by construction; the live 200-bar baseline is about
/// 0.87, and a sustained volatility shift pushes the mean to 4+ (10.0 at 4x
/// vol). `indicator_payload` nulls the reading above this value.
pub const NIS_MISFIT_MAX: f64 = 4.0;

/// All-or-nothing: one non-positive or non-finite close rejects the window
/// rather than producing a stitched series or a poisoned level.
fn valid_closes(candles: &[Candle]) -> Option<Vec<f64>> {
    let mut out = Vec::with_capacity(candles.len());
    for c in candles {
        let p = c.close.to_f64()?;
        if !p.is_finite() || p <= 0.0 {
            return None;
        }
        out.push(p);
    }
    Some(out)
}

/// The 2-state Kalman recursion with the Kalata `target_bars` conversion.
///
/// The conversion maps a desired steady-state gain `a = 2/(N+1)` onto the
/// acceleration noise `q_a` that produces it:
/// `s = sqrt(1-a)`, `beta = 2(2-a) - 4s`, `lambda = beta/s`, `q_a = R*lambda^2`.
#[allow(clippy::many_single_char_names)] // Kalata's own notation
fn run_filter(closes: &[f64], target_bars: f64, r: f64) -> Option<RawReading> {
    let a = 2.0 / (target_bars + 1.0);
    let s = (1.0 - a).sqrt();
    let beta = 2.0 * (2.0 - a) - 4.0 * s;
    let lam = beta / s;
    let q_a = r * lam * lam;
    let (q00, q01, q11) = (q_a * 0.25, q_a * 0.5, q_a);

    let mut x0 = (*closes.first()?).ln();
    let mut x1 = 0.0_f64;
    let (mut p00, mut p01, mut p11) = (1.0_f64, 0.0_f64, 1.0_f64);
    let (mut nis_sum, mut k0) = (0.0_f64, 0.0_f64);
    let mut n = 0usize;

    for &price in closes.iter().skip(1) {
        let log_p = price.ln();
        let x0_pred = x0 + x1;
        let p00_pred = p00 + 2.0 * p01 + p11 + q00;
        let p01_pred = p01 + p11 + q01;
        let p11_pred = p11 + q11;

        let y = log_p - x0_pred;
        let s_innov = p00_pred + r;
        k0 = p00_pred / s_innov;
        let k1 = p01_pred / s_innov;

        x0 = x0_pred + k0 * y;
        x1 += k1 * y;
        p00 = (1.0 - k0) * p00_pred;
        p01 = (1.0 - k0) * p01_pred;
        p11 = p11_pred - k1 * p01_pred;

        nis_sum += y * y / s_innov;
        n += 1;
    }
    Some(RawReading {
        level: x0.exp(),
        velocity: x1,
        p00,
        p11,
        nis_mean: nis_sum / n as f64,
        gain: k0,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::exchange::types::Candle;

    /// Deterministic LCG walk. No `rand` dependency.
    fn walk(n: usize, vol: f64, seed: u64) -> Vec<Candle> {
        let mut state = seed;
        let mut price = 100_000.0_f64;
        let mut out = Vec::with_capacity(n);
        for index in 0..n {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            let uniform = ((state >> 11) as f64) / ((1u64 << 53) as f64);
            let normal = (uniform - 0.5) * 3.464_101_616_137_663; // ~N(0,1)
            price *= (vol * normal).exp();
            let decimal = Decimal::from_f64(price).unwrap();
            out.push(Candle {
                open_time: i64::try_from(index).unwrap_or(i64::MAX),
                open: decimal,
                high: decimal,
                low: decimal,
                close: decimal,
                volume: Decimal::ZERO,
                quote_volume: Decimal::ZERO,
                taker_buy_quote_volume: Decimal::ZERO,
            });
        }
        out
    }

    fn ramp(start: f64, step: f64, n: usize) -> Vec<Candle> {
        (0..n)
            .map(|i| {
                let d = Decimal::from_f64(start + step * i as f64).unwrap();
                Candle {
                    open_time: i64::try_from(i).unwrap_or(i64::MAX),
                    open: d,
                    high: d,
                    low: d,
                    close: d,
                    volume: Decimal::ZERO,
                    quote_volume: Decimal::ZERO,
                    taker_buy_quote_volume: Decimal::ZERO,
                }
            })
            .collect()
    }

    #[test]
    fn target_bars_sets_the_steady_gain() {
        for n in [5.0, 10.0, 20.0, 40.0] {
            let c = walk((4.0 * n) as usize + 40, 0.006, 7);
            let closes = valid_closes(&c).unwrap();
            let raw = run_filter(&closes, n, 1e-4).unwrap();
            let want = 2.0 / (n + 1.0);
            assert!(
                (raw.gain - want).abs() / want < 0.02,
                "N={n} gain={} want={want}",
                raw.gain
            );
        }
    }

    #[test]
    fn calibration_lands_nis_at_one() {
        let c = walk(1500, 0.006, 11);
        let r = calibrate_r(&c, 20.0).unwrap();
        let out = trend(&c, TrendCal::new(r, 20.0).unwrap()).unwrap();
        assert!((out.nis_mean - 1.0).abs() < 1e-3, "nis={}", out.nis_mean);
    }

    #[test]
    fn short_window_is_refused() {
        let c = walk(59, 0.006, 3); // 3*20 - 1
        assert!(calibrate_r(&c, 20.0).is_none());
        assert!(trend(&c, TrendCal::new(1e-4, 20.0).unwrap()).is_none());
    }

    #[test]
    fn window_length_must_cover_the_requested_target_bars() {
        let cal = TrendCal::new(1e-4, 50.0).unwrap();
        assert!(trend(&walk(80, 0.006, 4), cal).is_none()); // 3N = 150
        assert!(trend(&walk(200, 0.006, 4), cal).is_some());
    }

    #[test]
    fn trend_cal_rejects_non_finite_or_degenerate() {
        assert!(TrendCal::new(f64::NAN, 20.0).is_none());
        assert!(TrendCal::new(1e-4, f64::NAN).is_none());
        assert!(TrendCal::new(0.0, 20.0).is_none());
        assert!(TrendCal::new(1e-4, 1.0).is_none());
        assert!(calibrate_r(&walk(200, 0.006, 1), f64::NAN).is_none());
    }

    #[test]
    fn a_bad_close_is_refused() {
        let mut c = walk(200, 0.006, 5);
        c[10].close = Decimal::ZERO;
        assert!(trend(&c, TrendCal::new(1e-4, 20.0).unwrap()).is_none());
        c[10].close = Decimal::from_f64(f64::NAN).unwrap_or(Decimal::ZERO);
        assert!(trend(&c, TrendCal::new(1e-4, 20.0).unwrap()).is_none());
    }

    #[test]
    fn velocity_follows_the_trend() {
        let cal = TrendCal::new(1e-4, 20.0).unwrap();
        assert!(trend(&ramp(100_000.0, 100.0, 200), cal).unwrap().velocity_z > 0.0);
        assert!(trend(&ramp(100_000.0, -50.0, 200), cal).unwrap().velocity_z < 0.0);
    }

    #[test]
    fn nis_flags_a_volatility_shift() {
        let calm = walk(1500, 0.004, 21);
        let cal = TrendCal::new(calibrate_r(&calm, 20.0).unwrap(), 20.0).unwrap();
        let hot = walk(200, 0.016, 22); // 4x the calibrated vol
        assert!(trend(&hot, cal).unwrap().nis_mean > 4.0);
    }

    #[test]
    fn pct_change_is_relative_and_guards_zero() {
        assert_eq!(
            pct_change(Decimal::from(101), Decimal::from(100)).unwrap(),
            Decimal::from_f64(1.0).unwrap()
        );
        assert!(pct_change(Decimal::ONE, Decimal::ZERO).is_none());
    }

    #[test]
    fn range_position_spans_zero_to_one() {
        assert_eq!(range_position(&ramp(100.0, 1.0, 10)).unwrap(), Decimal::ONE);
        assert!(range_position(&ramp(100.0, 0.0, 10)).is_none()); // no range
    }

    #[test]
    fn the_ema_path_ends_on_the_ema() {
        let closes: Vec<Decimal> = walk(120, 0.006, 7).iter().map(|c| c.close).collect();
        for period in [10, 30] {
            let path = ema_path(&closes, period).expect("a path");
            assert_eq!(path.len(), closes.len() - period + 1, "one entry per bar");
            assert_eq!(
                path.last().copied(),
                ema(&closes, period),
                "same newest value"
            );
        }
        assert!(
            ema_path(&closes, 2_000).is_none(),
            "too few bars for the period"
        );
    }

    /// A falling series crosses up on the bars that reverse it: the fast EMA
    /// overtakes the slow one, and the age counts bars back from the newest.
    #[test]
    fn a_cross_is_dated_from_the_newest_bar() {
        let mut closes = Vec::new();
        let mut price = 200.0_f64;
        for _ in 0..80 {
            price -= 1.0;
            closes.push(Decimal::from_f64(price).expect("finite"));
        }
        for _ in 0..12 {
            price += 5.0;
            closes.push(Decimal::from_f64(price).expect("finite"));
        }
        let fast = ema_path(&closes, 10).expect("fast path");
        let slow = ema_path(&closes, 30).expect("slow path");
        assert!(
            fast.last() > slow.last(),
            "the reversal must leave the fast EMA above"
        );
        let age = cross_age(&fast, &slow).expect("the reversal crosses");
        assert!(
            age < 12,
            "the cross printed inside the reversal, not {age} bars back"
        );

        // Two quiet bars after the reversal: the cross is exactly two bars older.
        let flat = Decimal::from_f64(price).expect("finite");
        closes.extend([flat, flat]);
        let fast = ema_path(&closes, 10).expect("fast path");
        let slow = ema_path(&closes, 30).expect("slow path");
        assert_eq!(cross_age(&fast, &slow), Some(age + 2));
    }

    #[test]
    fn an_ordered_pair_has_no_cross() {
        let closes: Vec<Decimal> = ramp(100.0, 1.0, 120).iter().map(|c| c.close).collect();
        let fast = ema_path(&closes, 10).expect("fast path");
        let slow = ema_path(&closes, 30).expect("slow path");
        assert!(
            cross_age(&fast, &slow).is_none(),
            "a rising series keeps the fast EMA above the slow one"
        );
    }

    #[test]
    fn a_touch_is_not_a_cross() {
        // Equal values all the way: the fast and slow EMAs sit on the same
        // number and neither has crossed anything.
        let closes = vec![Decimal::from(100); 60];
        let fast = ema_path(&closes, 10).expect("fast path");
        let slow = ema_path(&closes, 30).expect("slow path");
        assert_eq!(cross_age(&fast, &slow), None);
    }
}
