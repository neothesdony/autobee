# Kalman Trend Feature and Cost Guard — Design

**Date:** 2026-11-09
**Status:** approved for planning

## Goal

Give the `price-structure` channel a deterministic trend number it can vote on,
and put a code-owned floor under trading costs, without importing a stateful
filter into a codebase that recomputes indicators from a candle window.

## Why this shape

The channel question (`src/agent/channels.rs:35`) asks a worker to judge
"EMA20 slope", but the Indicators tool returns a single scalar `ema20`
(`src/agent/tools.rs:534`). The worker cannot answer with the data it is given.
Everything below fixes that, and only that.

A streaming Kalman filter with hidden state was prototyped and rejected. Every
defect found in review — cadence, duplicate bars, coast accounting, staleness,
reinit — came from the filter owning state between calls. `trend()` is a pure
function over the candle window, so replay determinism is structural.

## Measured evidence

All figures come from running the exact recursion against synthetic series with
a known latent trend, and are reproduced by the plan's tests.

| Property | Result |
|---|---|
| `target_bars` → steady-state gain | exact: `alpha = 2/(N+1)`, verified N = 5…200 |
| Calibration at the triple | `mean NIS = 1.000` |
| Seed invariance of `calibrate_r` | ratio 1.0000 for seeds ×0.25 … ×16, and for `R_SEED = 1.0` |
| Diagnostic across vol shift (N=20, 80 bars) | NIS 0.71 at 0.4%/bar → 10.0 at 1.6%/bar |
| NIS baseline vs window (N=20) | 0.71 at 80 bars, 0.87 at 200, 0.98 at 400 |
| NIS baseline vs N (80 bars) | 0.71 at N=20, 0.61 at N=30, 0.41 at N=50 |
| Calibration stability (p90/p10 of R) | 3.73× on 60 bars, 2.21× on 200, 1.34× on 2000 |
| Trend vs alternatives | velocity IC 0.276 vs 20-bar momentum 0.282 |
| Lag / error vs EMA20 | 14 vs 22 bars to 90% of a step; 55% lower RMSE in-model |
| Turnover at N=20 | 21–24%/yr of notional; the 2.2-bar default was 293%/yr |
| Cost ratio, 15m 1×ATR stop (25bp) | 0.40 — must be refused |
| Cost ratio, 1h 1×ATR stop (50bp) | 0.20–0.32 depending on slippage/funding |

## Decisions

- **D1.** `trend()` is stateless and takes a `TrendCal` (R + `target_bars`
  together). There is no self-calibration path, so R cannot be paired with a
  different N.
- **D2.** Calibration runs offline on a long history (1500 candles, one public
  klines call) and is cached per `(symbol, tf, target_bars)` for 24h.
- **D3.** The trend reading is computed on **1h** candles; 15m remains for
  setup and entry timing. At 15m a 1×ATR stop is ~25bp and the round trip is
  ~40% of the risk unit; at 1h it is ~20%.
- **D4.** `nis_mean` is a **misfit** gate, threshold ≥ 4, never a tight band
  around 1.0. Its baseline is a function of `(N, window)`; the docstring carries
  the table, not a constant.
- **D5.** The cost guard lives in `risk.rs` beside `risk_at_stop`, is called
  from `physical_validate` after the risk-cap check, and **fails closed**.
- **D6.** Cost warning threshold starts at `0.35R` (base, adaptive ATR-scaled: 0.35R–0.525R band) until the 1h stops are live, then
  refines to the adaptive band upper bound (0.525R at 100% ATR_5m_pct).
- **D7.** No fourth quorum channel. The trend reading feeds the existing
  `trend` key; `setup` keeps RSI and range position.
- **D8.** Funding accrual is sign-aware, charged on mark × qty at the 8h marks,
  and catches up missed intervals.

## Non-goals

- No adaptive Q/R from realized volatility. Measured inert (0.003%) as shipped
  and whipsaw-generating when calibrated.
- No Schmitt trigger as position state; the ledger and guard own the position.
- No use of `unc_pct` as a regime gate; it is a constant by construction.
- No change to the 2-of-3 quorum rule or the leverage cap.
