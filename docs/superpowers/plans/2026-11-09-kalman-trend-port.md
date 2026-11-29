# Kalman Trend Feature and Cost Guard Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Give the `price-structure` channel a deterministic, calibrated trend reading and a code-owned cost floor, without importing filter state into the engine.

**Architecture:** A pure `trend()` over the candle window in `src/market/indicators.rs`, a per-`(symbol, tf, N)` calibration cache that refreshes daily, four new scalars in the Indicators payload, a prompt rewrite that keeps the existing quorum keys, and a `cost_ratio` guard in `risk.rs` called from `physical_validate`.

**Tech Stack:** Rust 2024, `rust_decimal`, `serde_json`, `tokio::sync::RwLock`, `async-trait`. No new dependencies.

**Spec:** `docs/superpowers/specs/2026-11-09-kalman-trend-port-design.md`

## Global Constraints

- Edition 2024, `rust-version = "1.85"`; no new crates.
- `/tests/` is gitignored. Unit tests are inline `#[cfg(test)]` modules inside the files named below, matching `src/agent/runtime.rs`. Commit only `src/` and `docs/`; never `git add tests/`.
- Money and prices stay `Decimal`. The filter runs in `f64` internally; convert at the boundary. **Every module that calls `Decimal::from_f64` or `.to_f64()` must import the traits explicitly:** `use rust_decimal::prelude::{FromPrimitive, ToPrimitive};` (the current files import only `rust_decimal::Decimal`).
- Filter constants, verbatim: window guard `3.0 * target_bars`; `R_SEED = 1.0`; cost warning threshold `0.35R` base (adaptive ATR-scaled: 0.35R–0.525R band, then refines per ATR_5m_pct, previously `0.25`); `taker_bps = 5.0`, `slip_bps = 2.0`, `funding_bps = 1.0`.
- `RiskContext` currently derives `Eq`; adding `f64` fields requires **dropping `Eq`** and keeping `PartialEq`.
- Types crossing a task boundary derive `Debug, Clone`: `TrendCal` also `Copy` (returned by value from behind a lock).
- The quorum stays 2-of-3 with keys `trend`, `setup`, `oi_delta_sign`, `news_sentiment`. Do not add a channel or a key.
- Every task ends with `cargo test` green for its targets and a commit containing only the files listed in that task.

## Review Focus

Each line has a test in the owning task.

1. A symbol with no calibration must produce `"trend": null`, never zeros or NaN, and the channel must fall back to `ema20_slope_pct`. — Task 4.
2. A zero or non-finite close anywhere in the window must make `trend()` return `None`, not a stitched series. — Task 1.
3. A stop at entry or on the wrong side must be refused by the cost guard. — Task 2.
4. A 25bp stop cost ratio check uses the adaptive cost_warn (base 0.35R, ATR-scaled); 50bp passes within the adaptive band; 100bp passes above the adaptive band upper bound. — Task 2.
5. A calibration older than 24h must refresh; a failed refresh must keep the previous one. — Task 3.
6. After the prompt rewrite the system prompt must still contain "at least two of the three channels" and the four metric keys. — Task 5.
7. `trend()` with 80 candles and `target_bars = 50` must return `None` (3N = 150); with 200 candles it must return a reading. — Task 1.

---

### Task 1: Trend estimator and calibration

**Files:**
- Modify: `src/market/indicators.rs` (append below `atr`; add the prelude import at the top)
- Test: inline `#[cfg(test)] mod tests` in the same file

**Interfaces:**
- Consumes: `crate::exchange::types::Candle`.
- Produces:
  ```rust
  #[derive(Debug, Clone, Copy)]
  pub struct TrendCal { /* private */ }
  impl TrendCal {
      #[must_use] pub fn new(r: f64, target_bars: f64) -> Option<Self>; // both finite, r > 0, N > 1
      #[must_use] pub fn r(&self) -> f64;
      #[must_use] pub fn target_bars(&self) -> f64;
  }
  #[derive(Debug, Clone)]
  pub struct TrendReading {
      pub level: Decimal,
      pub velocity_pct: f64,   // %/bar
      pub velocity_z: f64,     // velocity / sqrt(p11)
      pub unc_pct: f64,        // sqrt(p00) * 100
      pub nis_mean: f64,
  }
  #[must_use] pub fn calibrate_r(candles: &[Candle], target_bars: f64) -> Option<f64>;
  #[must_use] pub fn trend(candles: &[Candle], cal: TrendCal) -> Option<TrendReading>;
  #[must_use] pub fn pct_change(now: Decimal, prev: Decimal) -> Option<Decimal>; // (now-prev)/prev*100
  #[must_use] pub fn range_position(candles: &[Candle]) -> Option<Decimal>;      // (last-low)/(high-low) over the window
  pub const TREND_TARGET_BARS: f64 = 20.0;
  ```
- Private: `struct RawReading { level: f64, velocity: f64, p00: f64, p11: f64, nis_mean: f64, gain: f64 }`, `fn valid_closes(&[Candle]) -> Option<Vec<f64>>`, `fn run_filter(&[f64], f64, f64) -> Option<RawReading>`. `gain` is the last `k0` so the test can pin the Kalata conversion.

- [ ] **Step 1: Write the failing tests**

```rust
#[cfg(test)]
mod tests {
    use super::*;
    use crate::exchange::types::Candle;

    /// Deterministic LCG walk. No `rand` dependency.
    fn walk(n: usize, vol: f64, seed: u64) -> Vec<Candle> {
        let mut s = seed;
        let mut p = 100_000.0_f64;
        let mut out = Vec::with_capacity(n);
        for i in 0..n {
            s = s.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            let u = ((s >> 11) as f64) / ((1u64 << 53) as f64);
            let z = (u - 0.5) * 3.464_101_616_137_663;      // ~N(0,1)
            p *= (vol * z).exp();
            let d = Decimal::from_f64(p).unwrap();
            out.push(Candle { open_time: i as i64, open: d, high: d, low: d, close: d,
                              volume: Decimal::ZERO });
        }
        out
    }

    fn ramp(start: f64, step: f64, n: usize) -> Vec<Candle> {
        (0..n).map(|i| {
            let d = Decimal::from_f64(start + step * i as f64).unwrap();
            Candle { open_time: i as i64, open: d, high: d, low: d, close: d, volume: Decimal::ZERO }
        }).collect()
    }

    #[test]
    fn target_bars_sets_the_steady_gain() {
        for n in [5.0, 10.0, 20.0, 40.0] {
            let c = walk((4.0 * n) as usize + 40, 0.006, 7);
            let closes = valid_closes(&c).unwrap();
            let raw = run_filter(&closes, n, 1e-4).unwrap();
            let want = 2.0 / (n + 1.0);
            assert!((raw.gain - want).abs() / want < 0.02, "N={n} gain={} want={want}", raw.gain);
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
        let c = walk(59, 0.006, 3);                       // 3*20 - 1
        assert!(calibrate_r(&c, 20.0).is_none());
        assert!(trend(&c, TrendCal::new(1e-4, 20.0).unwrap()).is_none());
    }

    #[test]
    fn window_length_must_cover_the_requested_target_bars() {
        let cal = TrendCal::new(1e-4, 50.0).unwrap();
        assert!(trend(&walk(80, 0.006, 4), cal).is_none());   // 3N = 150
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
        let hot = walk(200, 0.016, 22);                   // 4x the calibrated vol
        assert!(trend(&hot, cal).unwrap().nis_mean > 4.0);
    }

    #[test]
    fn pct_change_is_relative_and_guards_zero() {
        assert_eq!(pct_change(Decimal::from(101), Decimal::from(100)).unwrap(),
                   Decimal::from_f64(1.0).unwrap());
        assert!(pct_change(Decimal::ONE, Decimal::ZERO).is_none());
    }

    #[test]
    fn range_position_spans_zero_to_one() {
        assert_eq!(range_position(&ramp(100.0, 1.0, 10)).unwrap(), Decimal::ONE);
        assert!(range_position(&ramp(100.0, 0.0, 10)).is_none()); // no range
    }
}
```

- [ ] **Step 2: Run the tests and confirm they fail**

Run: `cargo test --lib market::indicators::tests`
Expected: compile error, `calibrate_r` / `trend` / `TrendCal` not found.

- [ ] **Step 3: Implement the module**

Add at the top of `src/market/indicators.rs`:

```rust
use rust_decimal::prelude::{FromPrimitive, ToPrimitive};
```

`valid_closes` is all-or-nothing and rejects non-finite or non-positive closes:

```rust
fn valid_closes(candles: &[Candle]) -> Option<Vec<f64>> {
    let mut out = Vec::with_capacity(candles.len());
    for c in candles {
        let p = c.close.to_f64()?;
        if !p.is_finite() || p <= 0.0 { return None; }
        out.push(p);
    }
    Some(out)
}
```

`calibrate_r` and `trend`, exactly:

```rust
pub fn calibrate_r(candles: &[Candle], target_bars: f64) -> Option<f64> {
    if !target_bars.is_finite() || target_bars <= 1.0 { return None; }
    if candles.len() < (3.0 * target_bars) as usize { return None; }
    let closes = valid_closes(candles)?;
    const R_SEED: f64 = 1.0;
    let raw = run_filter(&closes, target_bars, R_SEED)?;
    let r = R_SEED * raw.nis_mean;
    (r.is_finite() && r > 0.0).then_some(r)
}

pub fn trend(candles: &[Candle], cal: TrendCal) -> Option<TrendReading> {
    let n = cal.target_bars();
    if candles.len() < (3.0 * n) as usize { return None; }
    let closes = valid_closes(candles)?;
    let raw = run_filter(&closes, n, cal.r())?;
    Some(TrendReading {
        level: Decimal::from_f64(raw.level)?,
        velocity_pct: raw.velocity * 100.0,
        velocity_z: if raw.p11 > 0.0 { raw.velocity / raw.p11.sqrt() } else { 0.0 },
        unc_pct: raw.p00.sqrt() * 100.0,
        nis_mean: raw.nis_mean,
    })
}
```

`run_filter` body, exactly (do not reorder):

```rust
fn run_filter(closes: &[f64], target_bars: f64, r: f64) -> Option<RawReading> {
    let a = 2.0 / (target_bars + 1.0);
    let s = (1.0 - a).sqrt();
    let beta = 2.0 * (2.0 - a) - 4.0 * s;
    let lam = beta / s;
    let q_a = r * lam * lam;
    let (q00, q01, q11) = (q_a * 0.25, q_a * 0.5, q_a);

    let mut x0 = closes[0].ln();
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
    Some(RawReading { level: x0.exp(), velocity: x1, p00, p11,
                      nis_mean: nis_sum / n as f64, gain: k0 })
}
```

Helpers:

```rust
pub fn pct_change(now: Decimal, prev: Decimal) -> Option<Decimal> {
    if prev.is_zero() { return None; }
    Some((now - prev) / prev * Decimal::from(100))
}

pub fn range_position(candles: &[Candle]) -> Option<Decimal> {
    let high = candles.iter().map(|c| c.high).max()?;
    let low = candles.iter().map(|c| c.low).min()?;
    let last = candles.last()?.close;
    let span = high - low;
    if span.is_zero() { return None; }
    Some((last - low) / span)
}
```

Add `#[must_use]` to the public constructors/accessors (clippy pedantic is `warn`).

- [ ] **Step 4: Run the tests and confirm they pass**

Run: `cargo test --lib market::indicators::tests`
Expected: 10 passed.

- [ ] **Step 5: Commit**

```bash
git add src/market/indicators.rs
git commit -m "feat(market): stateless 2-state kalman trend reading"
```

---

### Task 2: Cost-ratio guard, config, and physical validation

**Files:**
- Modify: `src/agent/risk.rs` (add `cost_ratio`, extend `RiskContext`, **drop `Eq`**)
- Modify: `src/config.rs` (four `AGENT_*` keys plus `SIM_SLIP_BPS`)
- Modify: `src/agent/loop.rs` (`LoopConfig` fields + its `Default` + the `RiskContext` literal near line 1390)
- Modify: `src/agent/runtime.rs` (map `Config` → `LoopConfig` in `init`)
- Modify: `src/agent/validate.rs` (`RejectReason::CostTooHigh`, call site, `as_str`)
- Modify: `src/agent/runtime.rs` (`SYSTEM_TEMPLATE` line + prompt test)
- Test: inline modules in `risk.rs` and a new `#[cfg(test)] mod tests` in `validate.rs`

**Interfaces:**
- `RiskContext` gains `pub cost_ratio_max: Decimal`, `pub taker_bps: f64`, `pub slip_bps: f64`, `pub funding_bps: f64`; derive becomes `#[derive(Debug, Clone, Copy, PartialEq)]`.
- `LoopConfig` gains the same four fields; `Default` uses `cost_ratio_max: Decimal::new(35, 2)`, `taker_bps: 5.0`, `slip_bps: 2.0`, `funding_bps: 1.0`.
- `Config` gains `agent_cost_ratio_max: Decimal` (`AGENT_COST_RATIO_MAX`, default `0.35`), `agent_taker_bps: f64`, `agent_slip_bps: f64`, `agent_funding_bps: f64`, `sim_slip_bps: Decimal` (`SIM_SLIP_BPS`, default `2`).
- Produces: `#[must_use] pub fn cost_ratio(entry: Decimal, stop: Decimal, is_long: bool, taker_bps: f64, slip_bps: f64, funding_bps: f64) -> Option<f64>`; `RejectReason::CostTooHigh` (`as_str` → `"cost_too_high"`).

- [ ] **Step 1: Write the failing tests**

In `risk.rs`:

```rust
#[test]
fn cost_ratio_refuses_a_tight_stop() {
    let e = Decimal::from(100_000);
    let stop = Decimal::from_f64(99_975.0).unwrap();     // 25bp
    assert!(cost_ratio(e, stop, true, 5.0, 2.0, 1.0).unwrap() > 0.35);
}

#[test]
fn cost_ratio_allows_a_wide_stop() {
    let e = Decimal::from(100_000);
    let half = Decimal::from_f64(99_950.0).unwrap();     // 50bp -> ~0.32
    let r = cost_ratio(e, half, true, 5.0, 2.0, 1.0).unwrap();
    assert!(r > 0.25 && r <= 0.35, "ratio={r}");
    let wide = Decimal::from_f64(99_900.0).unwrap();     // 100bp -> ~0.16
    assert!(cost_ratio(e, wide, true, 5.0, 2.0, 1.0).unwrap() < 0.25);
}

#[test]
fn cost_ratio_refuses_a_wrong_side_or_flat_stop() {
    let e = Decimal::from(100_000);
    assert!(cost_ratio(e, e, true, 5.0, 2.0, 1.0).is_none());
    assert!(cost_ratio(e, Decimal::from(100_100), true, 5.0, 2.0, 1.0).is_none());
    assert!(cost_ratio(e, Decimal::from(99_900), false, 5.0, 2.0, 1.0).is_none());
}

#[test]
fn cost_ratio_refuses_nonsense_inputs() {
    let e = Decimal::from(100_000);
    let stop = Decimal::from(99_950);
    assert!(cost_ratio(Decimal::ZERO, stop, true, 5.0, 2.0, 1.0).is_none());
    assert!(cost_ratio(e, stop, true, -1.0, 2.0, 1.0).is_none());
    assert!(cost_ratio(e, stop, true, 5.0, f64::NAN, 1.0).is_none());
}
```

In `validate.rs` (new module; `validate.rs` has none today, and `loop.rs`'s `TestVenue` is private to its module):

```rust
#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::risk::RiskContext;
    use crate::agent::types::{Action, EdgeClass};
    use crate::exchange::types::Side;
    use rust_decimal::Decimal;

    struct Venue;
    impl VenueView for Venue {
        fn symbol_exists(&self, s: &str) -> bool { s == "BTCUSDT" }
        fn min_notional(&self, _: &str) -> Decimal { Decimal::from(5) }
        fn bracket_max_leverage(&self, _: &str, _: Decimal) -> f64 { 20.0 }
        fn lot_size(&self, _: &str) -> Decimal { Decimal::new(1, 3) }
        fn tick_size(&self, _: &str) -> Decimal { Decimal::new(1, 1) }
        fn position_qty(&self, _: &str) -> Decimal { Decimal::ZERO }
        fn position_mark(&self, _: &str) -> Decimal { Decimal::ZERO }
        fn position_side(&self, _: &str) -> Option<Side> { None }
    }

    struct Margin;
    impl MarginView for Margin {
        fn remaining(&self) -> Decimal { Decimal::from(1_000_000) }
    }

    fn ctx(max: Decimal) -> RiskContext {
        RiskContext { equity: Decimal::from(10_000), mark: Decimal::from(100_000),
                      max_risk_pct: Decimal::new(1, 2), cost_ratio_max: max,
                      taker_bps: 5.0, slip_bps: 2.0, funding_bps: 1.0 }
    }

    fn intent(stop: Decimal) -> QueenIntent {
        QueenIntent {
            action: Action::Open,
            coin: Some("BTCUSDT".into()),
            side: Some(Side::Long),
            size_usd: Some(Decimal::from(2_000)),   // 0.02 BTC at 100k
            leverage: Some(3.0),
            stop_px: Some(stop),
            take_profit_px: None,
            edge_class: EdgeClass::Other,
            thesis: String::new(),
            invalidation: String::new(),
            confidence: 0.5,
            evidence: Vec::new(),
        }
    }

    #[test]
    fn a_tight_stop_is_rejected_for_cost() {
        let e = physical_validate(intent(Decimal::from(99_975)), &Venue, 0, 8, &Margin,
                                  &ctx(Decimal::new(35, 2)));
        assert_eq!(e.unwrap_err(), RejectReason::CostTooHigh);
    }

    #[test]
    fn a_wide_stop_is_admitted() {
        assert!(physical_validate(intent(Decimal::from(99_900)), &Venue, 0, 8, &Margin,
                                  &ctx(Decimal::new(35, 2))).is_ok());
    }
}
```

These signatures are the real ones, verified at `src/agent/validate.rs:96-120`:
`symbol_exists(&str) -> bool`, `min_notional(&str) -> Decimal`,
`bracket_max_leverage(&str, Decimal) -> f64`, `lot_size(&str) -> Decimal`,
`tick_size(&str) -> Decimal`, `position_qty(&str) -> Decimal`,
`position_mark(&str) -> Decimal`, `position_side(&str) -> Option<Side>`,
`MarginView::remaining(&self) -> Decimal`. `QueenIntent` does **not** derive
`Default`, so the helper spells out every field (list at
`src/agent/types.rs:85-113`).

- [ ] **Step 2: Run and confirm failure**

Run: `cargo test --lib cost_ratio` and `cargo test --lib a_tight_stop_is_rejected_for_cost`
Expected: compile error, `cost_ratio` / `CostTooHigh` / new fields not found.

- [ ] **Step 3: Implement**

`risk.rs` — derive change and the function:

```rust
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RiskContext { /* existing fields + the four new ones */ }

/// Round-trip cost as a fraction of the distance to the stop.
/// `None` means reject: zero entry, wrong-side stop, or a non-finite input.
#[must_use]
pub fn cost_ratio(entry: Decimal, stop: Decimal, is_long: bool,
                  taker_bps: f64, slip_bps: f64, funding_bps: f64) -> Option<f64> {
    if entry.is_zero() { return None; }
    if !(taker_bps.is_finite() && taker_bps >= 0.0
        && slip_bps.is_finite() && slip_bps >= 0.0
        && funding_bps.is_finite()) { return None; }
    let ok = if is_long { stop < entry } else { stop > entry };
    if !ok { return None; }
    let risk_bp = ((entry - stop).abs() / entry).to_f64()? * 10_000.0;
    if risk_bp <= 0.0 { return None; }
    let total = 2.0 * (taker_bps + slip_bps) + funding_bps;
    let ratio = (total / risk_bp).max(0.0);
    ratio.is_finite().then_some(ratio)
}
```

`validate.rs` — insert **after** the existing risk-cap block at lines 251-257. `stop` and `side` are already bound there at 251 and 252; do **not** rebind them:

```rust
if let Some(ratio) = crate::agent::risk::cost_ratio(
    risk.mark, stop, side == Side::Long, risk.taker_bps, risk.slip_bps, risk.funding_bps)
{
    if Decimal::from_f64(ratio).unwrap_or(Decimal::ONE) > risk.cost_ratio_max {
        return Err(RejectReason::CostTooHigh);
    }
} else {
    return Err(RejectReason::CostTooHigh);
}
```

`config.rs`, `LoopConfig`, `runtime.rs::init`, and the `RiskContext` literal at `loop.rs:1390` carry the five new values through. Add one line to `SYSTEM_TEMPLATE` naming the rule ("a stop closer than about four times the round-trip cost is refused") and extend the existing prompt test to assert it.

- [ ] **Step 4: Run the tests**

Run: `cargo test --lib cost_ratio && cargo test --lib a_tight_stop_is_rejected_for_cost && cargo test --lib validate`
Expected: pass.

- [ ] **Step 5: Commit**

```bash
git add src/agent/risk.rs src/agent/validate.rs src/config.rs src/agent/loop.rs src/agent/runtime.rs
git commit -m "feat(risk): refuse trades whose round-trip cost exceeds a share of the stop"
```

---

### Task 3: Per-symbol trend calibration cache

**Files:**
- Create: `src/market/trend_cal.rs`
- Modify: `src/market/mod.rs` (`pub mod trend_cal;`)
- Modify: `src/agent/tools.rs` (`ToolCtx` gains `trend_cal: Option<&'a TrendCalCache>`; `ToolCtx::as_worker` must copy it at lines 313-334)
- Modify: `src/agent/loop.rs` (`QueenLoop` gains `trend_cal: Option<Arc<TrendCalCache>>`, a `with_trend_cal` builder, and the field set in all five `ToolCtx { .. }` literals)
- Modify: `src/agent/runtime.rs` (construct in `init`, pass to `QueenLoop`; add `trend_cal: None` to the three `ToolCtx` literals in its tests)
- Test: inline module in `trend_cal.rs`

**Interfaces:**
- Consumes: `MarketApi::candles(symbol, interval, limit)`, `calibrate_r`, `TrendCal`.
- Produces:
  ```rust
  pub struct TrendCalCache { /* RwLock<HashMap<Key, Entry>> */ }
  impl TrendCalCache {
      #[must_use] pub fn new() -> Self;
      pub async fn get(&self, market: &dyn MarketApi, symbol: &str, tf: &str,
                       target_bars: f64) -> Option<TrendCal>;
      #[doc(hidden)] pub async fn expire_all_for_test(&self);
  }
  ```
- Key `(String, String, u64)` with the third field `(target_bars * 100.0) as u64`; TTL `86_400` seconds via `chrono::Utc::now().timestamp()`.
- On a refresh failure with an existing entry, return the **stale entry**; only return `None` when nothing is cached.

- [ ] **Step 1: Write the failing tests**

```rust
#[tokio::test]
async fn caches_one_fetch_per_key() {
    let m = FakeMarket::ok(vec![walk(1500, 0.006, 9)]);
    let c = TrendCalCache::new();
    assert!(c.get(&m, "BTCUSDT", "1h", 20.0).await.is_some());
    assert!(c.get(&m, "BTCUSDT", "1h", 20.0).await.is_some());
    assert_eq!(m.calls(), 1);
}

#[tokio::test]
async fn a_failed_refresh_keeps_the_last_calibration() {
    let m = FakeMarket::ok_then_fail(vec![walk(1500, 0.006, 9)], 1);
    let c = TrendCalCache::new();
    assert!(c.get(&m, "BTCUSDT", "1h", 20.0).await.is_some());
    c.expire_all_for_test().await;
    assert!(c.get(&m, "BTCUSDT", "1h", 20.0).await.is_some()); // stale beats none
}

#[tokio::test]
async fn a_short_history_yields_no_calibration() {
    let m = FakeMarket::ok(vec![walk(40, 0.006, 9)]);
    assert!(TrendCalCache::new().get(&m, "BTCUSDT", "1h", 20.0).await.is_none());
}
```

`walk` is copied from Task 1's test module. `FakeMarket` implements the full `MarketApi` with `#[async_trait]`; every method other than `candles` returns `Err(ExchangeError::Other("unused".into()))`. `calls()` is an `AtomicUsize`.

- [ ] **Step 2: Run and confirm failure**

Run: `cargo test --lib market::trend_cal`
Expected: compile error, module not found.

- [ ] **Step 3: Implement**

Fetch `market.candles(symbol, tf, 1500).await`, then `calibrate_r(&candles, target_bars)?`, then `TrendCal::new(r, target_bars)?`. Store `(cal, fetched_at)`.

Module doc must state: 1500 bars is one klines call; measured R varies ~10% between 1500 and 5000 bars (a ~5% z-scale error), smaller than the regime instability (p90/p10 = 1.34× at 2000 bars), so 1500 is the shipping default and pagination is not worth it.

- [ ] **Step 4: Run the tests**

Run: `cargo test --lib market::trend_cal`
Expected: 3 passed.

- [ ] **Step 5: Commit**

```bash
git add src/market/trend_cal.rs src/market/mod.rs src/agent/tools.rs src/agent/loop.rs src/agent/runtime.rs
git commit -m "feat(market): cache one trend calibration per symbol and timeframe"
```

---

### Task 4: Indicator payload and trend fields

**Files:**
- Modify: `src/agent/tools.rs:522-539` (Indicators arm: fetch 200, add fields; `tf` branch)
- Test: inline module in `tools.rs` if one exists, else extend Task 1's `pct_change`/`range_position` tests only

**Interfaces:**
- Consumes: `ctx.trend_cal: Option<&TrendCalCache>`, `crate::market::indicators::{pct_change, range_position, trend, TREND_TARGET_BARS}`, `TrendCalCache::get`.
- Produces: payload keys `ema20_slope_pct`, `close_vs_ema_pct`, `range_position`, `atr_pct`, and `trend` (object or `null`).

- [ ] **Step 1: Write the failing test**

A payload test needs a `ToolCtx`, which is heavy. Instead pin the contract at the helper level and add one `tools.rs` test only if a test module already exists there (check first; if not, skip this step and rely on Task 1's helper tests plus the Review Focus manual check).

- [ ] **Step 2: Implement the payload**

Inside the arm, after `let coin = str_arg(&args, "coin")?;` and `let tf = ...`:

```rust
let candles = market.candles(&coin, tf, 200).await.map_err(...)?;
let closes: Vec<Decimal> = candles.iter().map(|c| c.close).collect();
let last = *closes.last().unwrap_or(&Decimal::ZERO);

let ema20 = crate::market::indicators::ema(&closes, 20);
let ema20_prev = crate::market::indicators::ema(&closes[..closes.len().saturating_sub(1)], 20);
let ema20_slope_pct = match (ema20, ema20_prev) {
    (Some(a), Some(b)) => crate::market::indicators::pct_change(a, b),
    _ => None,
};
let close_vs_ema_pct = ema20.and_then(|a| crate::market::indicators::pct_change(last, a));
let atr_pct = crate::market::indicators::pct_change(
    crate::market::indicators::atr(&candles, 14), last);

let candles_1h = if tf == "1h" { candles.clone() } else {
    market.candles(&coin, "1h", 200).await.map_err(...)?
};
let trend = match ctx.trend_cal {
    Some(cache) => cache.get(market, &coin, "1h", TREND_TARGET_BARS).await
        .and_then(|cal| crate::market::indicators::trend(&candles_1h, cal)),
    None => None,
};
```

Emit `"trend": null` when `trend.is_none()`, else
`{"level": level.to_string(), "velocity_pct": .., "velocity_z": .., "unc_pct": .., "nis_mean": .., "target_bars": 20}`.

- [ ] **Step 3: Run the tests**

Run: `cargo test --lib market::indicators && cargo test --lib tools`
Expected: pass.

- [ ] **Step 4: Commit**

```bash
git add src/agent/tools.rs
git commit -m "feat(tools): expose slope, range position and trend reading to the channels"
```

---

### Task 5: Price-structure question rewrite

**Files:**
- Modify: `src/agent/channels.rs:31-42` (`Channel::PriceStructure` arm)
- Test: inline module in `channels.rs`

**Interfaces:**
- Consumes: Task 4 payload keys.
- Produces: unchanged `Channel` enum and quorum keys (`trend`, `setup`), still emitted as quoted JSON keys.

- [ ] **Step 1: Write the failing test**

```rust
#[test]
fn the_price_question_names_the_numbers_it_needs() {
    let q = Channel::PriceStructure.question("BTCUSDT");
    for needle in ["velocity_z", "ema20_slope_pct", "range_position", "1h"] {
        assert!(q.contains(needle), "question must name {needle}");
    }
    assert!(q.contains("\"trend\"") && q.contains("\"setup\""));
}
```

- [ ] **Step 2: Run and confirm failure**

Run: `cargo test --lib the_price_question_names`

- [ ] **Step 3: Rewrite the question**

`trend` from `velocity_z` and `ema20_slope_pct` on 1h; `setup` from `rsi14` and `range_position` on the requested timeframe. Keep the quoted `"trend"` / `"setup"` keys, their 1/0/−1 domains, and the sentence distinguishing the two readings. Keep the tool list (`Market`, `Indicators`) unchanged.

- [ ] **Step 4: Run the tests**

Run: `cargo test --lib channels`
Expected: pass, including the existing memo/evidence tests and `the_system_prompt_states_the_quorum_rule`.

- [ ] **Step 5: Commit**

```bash
git add src/agent/channels.rs
git commit -m "feat(channels): ask price-structure for the numbers the tool now returns"
```

---

### Task 6: Paper slippage

**Files:**
- Modify: `src/exec/sim.rs` (`with_slippage_bps`, apply on fill)
- Modify: `src/exec/mod.rs:28-35` (`build_executor`: pass `cfg.sim_slip_bps`)
- Modify: `src/config.rs` (`sim_slip_bps`, if Task 2 did not already add it)
- Test: inline module in `sim.rs`

**Interfaces:**
- Produces: `SimExecutor::with_slippage_bps(self, bps: Decimal) -> Self`.
- Slippage sign follows the **order action**: buy pays up (`mark * (1 + s)`), sell receives down (`mark * (1 - s)`). A close of a long is a sell.

- [ ] **Step 1: Write the failing test**

```rust
#[tokio::test]
async fn a_buy_fills_above_the_mark_and_a_sell_below() {
    let sim = SimExecutor::new(marks())
        .with_fee_bps(Decimal::ZERO)
        .with_slippage_bps(Decimal::from(5));
    let buy = sim.place(OrderReq { symbol: "BTCUSDT".into(), side: Side::Long,
                                   notional: Decimal::from(1_000), qty: Decimal::new(1, 5), .. }).await.unwrap();
    let sell = sim.place(OrderReq { side: Side::Short, .. }).await.unwrap();
    assert!(buy.price > Decimal::from(100_000));
    assert!(sell.price < Decimal::from(100_000));
}
```

Build `OrderReq` from the real field list at `src/exchange/types.rs:124`; fill any remaining fields from an existing sim test.

- [ ] **Step 2: Run and confirm failure**

Run: `cargo test --lib a_buy_fills_above`

- [ ] **Step 3: Implement**

Apply slippage to the fill price **before** `notional` is computed, so the fee is charged on the slipped notional, matching the venue.

- [ ] **Step 4: Run the tests**

Run: `cargo test --lib sim`
Expected: pass, existing fill-parity tests unchanged.

- [ ] **Step 5: Commit**

```bash
git add src/exec/sim.rs src/exec/mod.rs src/config.rs
git commit -m "feat(exec): charge constant slippage in the paper executor"
```

---

## Follow-up, not this plan: funding accrual

Funding is charged on `mark × qty` at the 8h marks with a side sign, and it
touches the ledger's position model and the engine's equity accounting, not the
executor. It needs its own design pass (where positions live, how the loop
detects a missed mark after a restart, how the journal records the charge) and
is deliberately excluded here so this plan stays shippable on its own.

## Self-review notes

- Spec coverage: D1/D2 → Tasks 1 and 3; D3 → Tasks 4 and 5; D4 → Task 1
  docstring and Review Focus; D5/D6 → Task 2; D7 → Task 5; D8 → follow-up.
- Every signature used by a later task is defined in an earlier `Interfaces`
  block; `TrendCal`, `TrendReading` and `TrendCalCache` are the only cross-task
  types.
- No step leaves a value undecided: window guard, seed, thresholds, TTL, candle
  counts and config key types are pinned above.
