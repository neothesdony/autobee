# NIS Misfit Gate Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Stop a 1h trend reading whose innovations no longer fit the model from voting in the price-structure channel.

**Architecture:** Gate at the payload boundary. `indicator_payload` nulls the `trend` object and sets `trend_misfit: true` when the reading's mean NIS exceeds 4.0 (or is non-finite). `trend()` and `calibrate_r` are untouched, so calibration still works. The channel prompt already falls back to `ema20_slope_pct` when the trend object is null.

**Tech Stack:** Rust 2024, serde_json, cargo test/clippy.

**Spec:** `docs/superpowers/specs/2026-11-09-nis-misfit-gate-design.md`

## Global Constraints

- No new dependencies; edition 2024, rust 1.85.
- `NIS_MISFIT_MAX = 4.0` is a code constant, not an env knob.
- The boundary is strict `>`; non-finite NIS fails closed.
- Tests live inline in the source files; `/tests/` is gitignored.
- `channels.rs`, `sizing.rs`, and `runtime.rs` production code stays untouched. `channels.rs` gets one test-only assertion.
- `cargo clippy --lib` stays clean; touched files are rustfmt-clean.
- Commit only the files named in the task: `.env.example` is dirty and `par2.json` is untracked. Never use `git add -A`.

## Review Focus

1. **NIS exactly 4.0** — must pass through, not gate. Pinned by `a_reading_at_the_nis_limit_is_not_gated`.
2. **Non-finite NIS** — NaN, +∞, −∞ must gate, never leak a `z` built on a poisoned variance. Pinned by `a_non_finite_nis_is_gated`.
3. **No reading** — a 1h feed failure or missing calibration must report `trend_misfit: false`, so "absent" is not read as "misfit". Pinned in `no_calibration_emits_a_null_trend` and `a_total_feed_failure_is_absent_not_misfit`.
4. **Normal reading** — every existing `trend` field must survive unchanged and carry `trend_misfit: false`. Pinned in `a_reading_is_emitted_with_its_target`.
5. **The slope fallback** — if the channel prompt loses its null-trend clause, a gated reading silently becomes the abstention the design rejects. Pinned by a test-only assertion in `channels.rs`.

---

### Task 1: Null the trend and flag the misfit

**Files:**
- Modify: `src/market/indicators.rs:211-212` (add the constant), `src/market/indicators.rs:109-126` (docstring reference)
- Modify: `src/agent/tools.rs:14` (import), `src/agent/tools.rs:396-408` (payload match), `src/agent/tools.rs:889-912` (tests)
- Modify: `src/agent/channels.rs:228-232` (test module only)

**Interfaces:**
- Consumes: `TrendReading { level, velocity_pct, velocity_z, unc_pct, nis_mean }`, `TREND_TARGET_BARS: f64 = 20.0`, `indicator_payload(candles: &[Candle], candles_1h: Option<&[Candle]>, trend: Option<&TrendReading>) -> Value`.
- Produces: `pub const NIS_MISFIT_MAX: f64 = 4.0` in `market::indicators`; the payload keys `"trend"` (object or null) and `"trend_misfit"` (bool).

- [ ] **Step 1: Write the failing tests**

Add these four tests to `src/agent/tools.rs` next to `a_reading_is_emitted_with_its_target`:

```rust
#[test]
fn a_reading_at_the_nis_limit_is_not_gated() {
    let mut at_limit = reading();
    at_limit.nis_mean = 4.0;
    let payload = indicator_payload(
        &walk(200, 0.006, 3),
        Some(&walk(200, 0.006, 4)),
        Some(&at_limit),
    );
    assert!(!payload["trend"].is_null(), "trend={}", payload["trend"]);
    assert_eq!(payload["trend_misfit"], json!(false));
}

#[test]
fn a_misfit_reading_is_nulled_and_flagged() {
    let mut hot = reading();
    hot.nis_mean = 4.01;
    let payload = indicator_payload(
        &walk(200, 0.006, 3),
        Some(&walk(200, 0.006, 4)),
        Some(&hot),
    );
    assert!(payload["trend"].is_null(), "trend={}", payload["trend"]);
    assert!(payload["ema20_slope_pct"].is_string());
    assert_eq!(payload["trend_misfit"], json!(true));
}

#[test]
fn a_non_finite_nis_is_gated() {
    for nis in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        let mut bad = reading();
        bad.nis_mean = nis;
        let payload = indicator_payload(
            &walk(200, 0.006, 3),
            Some(&walk(200, 0.006, 4)),
            Some(&bad),
        );
        assert!(payload["trend"].is_null(), "nis={nis}");
        assert_eq!(payload["trend_misfit"], json!(true), "nis={nis}");
    }
}

#[test]
fn a_total_feed_failure_is_absent_not_misfit() {
    let payload = indicator_payload(&walk(200, 0.006, 3), None, None);
    assert!(payload["trend"].is_null(), "trend={}", payload["trend"]);
    assert!(payload["ema20_slope_pct"].is_null());
    assert_eq!(payload["trend_misfit"], json!(false));
}
```

Then add these assertions to the two existing tests:

```rust
// in no_calibration_emits_a_null_trend, after the trend assertion
assert_eq!(payload["trend_misfit"], json!(false));

// in a_reading_is_emitted_with_its_target, after the target_bars assertion
assert_eq!(payload["trend_misfit"], json!(false));
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cargo test --lib agent::tools::tests`

Expected: the four new tests fail on `trend_misfit` or on `trend` not being null; the two edited tests fail with `left: Null, right: Bool(false)`.

- [ ] **Step 3: Add the constant and point the docstring at it**

In `src/market/indicators.rs`, immediately after `TREND_TARGET_BARS`:

```rust
/// The mean-NIS tripwire above which the trend reading is out of model.
///
/// Calibrated NIS is 1.0 by construction; the live 200-bar baseline is about
/// 0.87, and a sustained volatility shift pushes the mean to 4+ (10.0 at 4x
/// vol). `indicator_payload` nulls the reading above this value.
pub const NIS_MISFIT_MAX: f64 = 4.0;
```

In the `nis_mean` docstring (`src/market/indicators.rs:118-125`), change the
final sentence from "Gate on absolute misfit (`> 4`)..." to:

```rust
/// Gate on absolute misfit (`> NIS_MISFIT_MAX`), never on a narrow band
/// around 1.0.
```

- [ ] **Step 4: Implement the gate in `indicator_payload`**

Extend the import in `src/agent/tools.rs:14`:

```rust
use crate::market::indicators::{NIS_MISFIT_MAX, TREND_TARGET_BARS, TrendReading};
```

Replace the `"trend": match trend { ... }` block with a two-key binding:

```rust
    let (trend_json, trend_misfit) = match trend {
        Some(t) if !t.nis_mean.is_finite() || t.nis_mean > NIS_MISFIT_MAX => {
            (Value::Null, true)
        }
        Some(t) => (
            json!({
                "level": t.level.to_string(),
                "velocity_pct": t.velocity_pct,
                "velocity_z": t.velocity_z,
                "unc_pct": t.unc_pct,
                "nis_mean": t.nis_mean,
                "target_bars": TREND_TARGET_BARS,
            }),
            false,
        ),
        None => (Value::Null, false),
    };
```

Then, in the `json!` payload, replace `"trend": ...` with:

```rust
        "trend": trend_json,
        "trend_misfit": trend_misfit,
```

- [ ] **Step 5: Run the tests to verify they pass**

Run: `cargo test --lib agent::tools::tests`

Expected: all tests in the module pass.

- [ ] **Step 6: Pin the channel's null-trend fallback**

In `src/agent/channels.rs`, inside `the_price_question_names_the_numbers_it_needs`, after the existing `trend`/`setup` assertion:

```rust
        assert!(
            q.contains("trend object is null"),
            "the null-trend fallback must survive the gate"
        );
```

Run: `cargo test --lib agent::channels::tests`

Expected: PASS. This is a guard for unchanged text, not a red-green step.

- [ ] **Step 7: Run the full checks**

Run: `cargo test --lib`

Expected: all lib tests pass (115 before this change, plus the four new ones).

Run: `cargo clippy --lib`

Expected: no warnings or errors.

Run: `rustfmt --check --edition 2024 src/market/indicators.rs src/agent/tools.rs src/agent/channels.rs`

Expected: exit 0, no diff.

- [ ] **Step 8: Commit**

```bash
git add src/market/indicators.rs src/agent/tools.rs src/agent/channels.rs
git commit -m "feat(tools): gate misfit trend readings by nis_mean"
```

---

## Self-Review

- **Spec coverage:** N1 (payload boundary) → Task 1 Step 4; N2 (constant and condition) → Steps 3–4; N3 (payload keys) → Step 4; N4 (prompt unchanged) → Step 6; N5 (no env knob) → Global Constraints; N6 (no TTL change) → not touched. All four acceptance rows are covered by Steps 1 and 6.
- **Step scan:** every step has one action and a checkable result; no step leaves a name, value, or test assertion open.
- **Type consistency:** `NIS_MISFIT_MAX`, `trend_json`, `trend_misfit`, and `TrendReading.nis_mean` are used with the same names and types throughout.
- **Review Focus:** all five lines have a test in Task 1.
- **Proportion:** one task, one commit; the plan is longer than the code because the tests and the exact JSON contract are the deliverable.
