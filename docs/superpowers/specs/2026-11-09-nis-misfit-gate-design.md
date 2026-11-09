# NIS Misfit Gate — Design

**Date:** 2026-11-09
**Status:** approved for planning

## Goal

Stop a 1h trend reading whose innovations no longer fit the model from voting in
the price-structure channel, without weakening the channel or changing the
quorum.

## Why this is needed

`TrendReading.nis_mean` is emitted in the `Indicators` payload
(`src/agent/tools.rs:402`) and read by nobody. Kalman-port decision D4 called it
a misfit gate at ≥ 4; the gate was never implemented. Live evidence: 1,937 trend
payloads in traces, 0 null, and 0 model messages ever mentioning NIS.

`nis_mean` is the filter's only health check. `calibrate_r` sets R so the
calibration window normalises to 1; on a live 200-bar window the baseline is
~0.87, and a sustained volatility shift pushes the mean to 4+ (measured 10.0 at
4× vol in `nis_flags_a_volatility_shift`). At that point `velocity_z` divides the
velocity by an uncertainty that no longer describes the tape, so the z can look
far more significant than it is. `sizing::evidence_report` counts the channel's
`trend` as a full quorum vote, so the misfit reading can flip a trade.

## Decisions

- **N1.** Gate at the payload boundary, in `indicator_payload`, not in `trend()`
  or `calibrate_r`. The reading must still exist so calibration can use NIS and
  so the vol-shift test stays valid.
- **N2.** Condition: `!nis_mean.is_finite() || nis_mean > NIS_MISFIT_MAX`, with
  `NIS_MISFIT_MAX = 4.0` in `indicators.rs` beside `TREND_TARGET_BARS`. Strict
  `>`, so 4.0 passes; non-finite fails closed. The Kalman spec's D4 wrote
  "≥ 4"; this design supersedes that wording at the boundary.
- **N3.** On misfit the payload carries `"trend": null` and
  `"trend_misfit": true`. A normal reading carries `"trend_misfit": false`. A
  missing reading (no calibration or 1h feed failure) is `trend: null`,
  `trend_misfit: false` — absent, not misfit.
- **N4.** The price-structure prompt is unchanged. It already says "if the trend
  object is null, use ema20_slope_pct alone", so price structure keeps voting on
  slope. The flag is diagnostic, not an instruction: telling the model "misfit"
  would invite the abstention this design rejects.
- **N5.** No new env knob. The threshold is a code constant; a per-deployment
  value would let the gate drift silently.
- **N6.** Recalibration remains the repair path. The gate contains a stale R; it
  does not refresh it. The 24h TTL is unchanged.

## Approaches considered

- **A. Null the trend, fall back to slope (chosen).** Uses the existing
  fallback, keeps the channel's vote, and costs no measured edge: the Kalman
  spec's IC is 0.276 for velocity vs 0.282 for 20-bar momentum.
- **B. Report `trend: 0` and let only setup vote.** Requires either the model to
  compare a float to 4 (it has never used the field) or new plumbing through
  `WorkerMemo.numbers` and `evidence_report`. It also changes quorum breadth:
  with price-structure abstaining, a trade needs both positioning and flow,
  which is exactly the pair that conflicts in liquidation cascades. That is a
  policy change, not a bug fix.
- **C. Gate inside `sizing` via a new misfit key.** Deterministic, but the
  largest surface and it rewrites vote arithmetic for a diagnostic.

## Constraints

- No new dependencies; edition 2024.
- Tests inline in `src/agent/tools.rs`; `/tests/` is gitignored and cannot be
  the only coverage.
- `cargo clippy --lib` stays clean; touched files rustfmt-clean.

## Non-goals

- No change to `trend()`, `calibrate_r`, `TrendCalCache`, the 24h TTL, the
  quorum, or the cost guard.
- No adaptive threshold from window/N; the docstring's baseline table is the
  reference, not a moving gate.
- No new journal kind or snapshot field. The flag rides in the tool output that
  the model trace records.

**Anti-goals:** a gate that silently becomes abstention; a model-side comparison
to 4.0; treating a feed failure as misfit.

## Acceptance

- `nis_mean = 4.0` → trend present, `trend_misfit: false`.
- `nis_mean > 4.0` or non-finite → `trend: null`, `trend_misfit: true`.
- `trend = None` → `trend: null`, `trend_misfit: false`.
- Existing payload tests unchanged and passing; full lib suite green.

## What this does not fix

Persistent misfit means the cached R is stale. The gate stops the bad vote; only
a recalibration (or a shorter TTL) fixes the cause. If gated readings become
frequent in traces, that is the signal to revisit the TTL, not the threshold.

## Left to the builder

1. Add `NIS_MISFIT_MAX` to `indicators.rs` and point the `nis_mean` docstring at
   it.
2. Split the `trend` match in `indicator_payload` into `(trend_json, misfit)`
   and emit both keys.
3. Add the three gate tests next to `a_reading_is_emitted_with_its_target`.
4. Leave `channels.rs`, `sizing.rs`, and `runtime.rs` untouched.
