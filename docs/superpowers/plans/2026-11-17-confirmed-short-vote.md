# Confirmed Short Vote (Win 1) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Stop the price-structure channel from voting short on a bare falling trend, so a short quorum only forms on the fade signal the strategy actually authorizes (an overbought/distributing setup), not on drift.

**Architecture:** The price-structure channel's short vote is a single condition in `evidence_report` (`src/agent/sizing.rs`). Today it fires on `trend < 0 || setup < 0`; the `trend < 0` branch is the drift that loses money (the live -7.43 trend-short class). Drop `trend < 0`, keep `setup < 0`. The long vote (`trend > 0 || setup > 0`) is untouched. No new channel, no new indicator, no change to `MIN_AGREEMENTS`, `verdict`, or the range/location filters.

**Tech Stack:** Rust (cargo), the existing `autobees` crate and `tests/` integration suite.

**Spec:** Inline (this document). Evidence base: `docs/ANALYSIS-2026-11-17-gate-audit.md` and the 2026-11-17 trace investigation (drift-vs-distribution finding). No separate spec file exists.

**Design correction vs. the approved one-liner:** the original recommendation read "`setup<0` OR `breakdown_confirmed`". `breakdown_confirmed` (`src/agent/levels.rs:100`, "1h close below the prior 20-bar low on volume") is the *continuation* exception that `short_location_veto` already uses to admit a short at the range floor — the opposite of "fade the extension". The strategy shorts overbought/distributing (`setup<0`), never a falling tape. This plan implements **`setup<0` only**; a breakdown-as-a-vote is explicitly out of scope (see §Out of scope).

## Global Constraints

- Resource cap: run the suite with `cargo test --jobs 2` (50% CPU/RAM rule from `AGENTS.md`).
- `MIN_AGREEMENTS`, `verdict`, `short_location_veto`, and `structure_1h_lower_lows` are untouched — the only changed line is the short-vote condition.
- The long vote must be byte-for-byte unchanged.

## Review Focus

- **Drift must not vote short.** `trend<0` with `setup>=0` yields zero short votes (and zero long votes). Pinned by the new test in Task 1.
- **Overbought-while-rising still votes short.** `trend>0` with `setup<0` must still push `"price-structure"` onto `short_votes` (the live "rising into distribution" case). Pinned by `the_price_structure_channel_votes_once_per_side` (unchanged) and by `a_coin_that_supports_both_sides_is_not_balanced_with_two_channels` (unchanged).
- **Long side has no regression.** `trend>0` alone still votes long. Pinned by `the_price_structure_channel_votes_once_per_side` and `a_single_agreeing_channel_is_too_weak` (both unchanged).
- **A drift coin is covered-but-neutral, not opposed.** `trend=-1, setup=0` sets `covered=true`, votes nothing, so `verdict(short)` is `TooWeak` (agreements 0, oppositions 0), never `OpposesSide`. Pinned by the new test asserting `covered` and empty votes.
- **The asymmetry is intentional and documented.** Long and short no longer mirror around `trend`; the rewritten symmetry test (Task 1) pins that instead of failing on it.

---

### Task 1: Short vote fires on `setup<0` only

**Files:**
- Modify: `src/agent/sizing.rs:282-284` (the price-structure short-vote condition)
- Test: `tests/sizing.rs` (add one test; migrate six; update three doc comments)

**Interfaces:**
- Consumes: `evidence_report(coin, memos) -> EvidenceReport` and `verdict(report, side) -> Verdict` (already public; unchanged signatures).
- Produces: no signature change — only the short-side vote population of `EvidenceReport.short_votes` changes.

- [ ] **Step 1: Write the failing test for the drift case**

Add to `tests/sizing.rs`, beside the other `evidence_report` tests:

```rust
/// A falling trend alone is drift, not a fadeable extension: it must not
/// vote short. Only an overbought/distributing setup (`setup<0`) votes short.
#[test]
fn a_falling_trend_without_a_short_setup_does_not_vote_short() {
    let memos = [memo("price-structure", &[("trend", -1.0), ("setup", 0.0)])];
    let report = evidence_report("BTCUSDT", &memos);

    assert_eq!(report.short_votes, Vec::<&str>::new());
    assert_eq!(report.long_votes, Vec::<&str>::new());
    assert!(report.covered, "the channel spoke (trend present)");
    assert_eq!(verdict(&report, Side::Short), Verdict::TooWeak);
}
```

- [ ] **Step 2: Run it to confirm it fails**

Run: `cargo test --jobs 2 --test sizing a_falling_trend_without_a_short_setup_does_not_vote_short`
Expected: FAIL — `report.short_votes` is `["price-structure"]`, assertion on empty `short_votes` fails.

- [ ] **Step 3: Change the short-vote condition**

In `src/agent/sizing.rs`, inside `evidence_report`, the price-structure block currently reads:

```rust
        if trend > 0 || setup > 0 {
            long_votes.push("price-structure");
        }
        if trend < 0 || setup < 0 {
            short_votes.push("price-structure");
        }
```

Change only the second `if` to:

```rust
        if setup < 0 {
            short_votes.push("price-structure");
        }
```

Leave the long-side `if` exactly as-is.

- [ ] **Step 4: Run the new test to confirm it passes**

Run: `cargo test --jobs 2 --test sizing a_falling_trend_without_a_short_setup_does_not_vote_short`
Expected: PASS.

- [ ] **Step 5: Migrate the six tests that relied on `trend<0` voting short**

In `tests/sizing.rs`, change the `"trend", -1.0` fixture to `"setup", -1.0` in exactly these tests (the point of each is unchanged — only the channel's short trigger moved from trend to setup):

1. `side_opposes_score` (line 109): `memo("price-structure", &[("setup", -1.0)])`.
2. `bearish_evidence_supports_a_short` (line 134): same substitution; update its inline comment "price-structure supports a short (falling trend)" to "(overbought setup)".
3. `funding_alone_does_not_complete_a_quorum` (line 419): `memo("price-structure", &[("setup", -1.0)])`; the "funding does not vote" assertion is unchanged.
4. `price_structure_and_flow_complete_a_quorum` (line 430): `memo("price-structure", &[("setup", -1.0)])`.
5. `a_noisy_oi_vote_does_not_change_the_verdict` (line 441): change the `base` fixture to `memo("price-structure", &[("setup", -1.0)])` (drop `("trend", -1.0)`); the `short_votes == ["flow", "price-structure"]` assertion is unchanged.

6. Rewrite `the_verdict_is_symmetric_around_zero` (line 238) — long and short are no longer symmetric around `trend`, so replace the body with a test that pins the intended asymmetry:

```rust
/// Long and short are not symmetric around `trend`: a rising trend votes
/// long, but a falling trend is drift and does not vote short. Only an
/// overbought/distributing setup votes short.
#[test]
fn a_falling_trend_does_not_mirror_a_rising_trend() {
    let rising = [memo("price-structure", &[("trend", 1.0)])];
    let falling = [memo("price-structure", &[("trend", -1.0)])];
    let up = evidence_report("BTCUSDT", &rising);
    let down = evidence_report("BTCUSDT", &falling);
    assert_eq!(up.agreements(Side::Long), 1, "rising trend votes long");
    assert_eq!(down.agreements(Side::Short), 0, "falling trend does not vote short");
}
```

(Delete the old `the_verdict_is_symmetric_around_zero` fn and its doc comment.)

- [ ] **Step 6: Update the three doc comments that claim "falling trend" votes short**

In `src/agent/sizing.rs`:
- The `PRICE_STRUCTURE_KEYS` block comment (lines 89-94): change "a short by a falling trend OR by an overbought setup" to "a short by an overbought/distributing setup only — a falling trend is drift, not a fade".
- The `evidence_report` doc comment (lines 199-204): same substitution in the sentence "a short by a falling trend OR an overbought setup".
- The inline comment just above the short-vote `if` (line ~277): "a long is supported by a rising trend or a washed-out setup; a short by an overbought setup."

In `tests/sizing.rs`:
- `a_coin_that_is_falling_and_overbought_supports_the_short` (line 362): change "supports a short on both readings" to "supports a short on the overbought setup" (the assertion `agreements(Side::Short) == 1` is unchanged).

- [ ] **Step 7: Run the full suite**

Run: `cargo test --jobs 2`
Expected: PASS — every test green, including `the_price_structure_channel_votes_once_per_side`, `a_coin_that_supports_both_sides_is_not_balanced_with_two_channels`, and `a_coin_that_is_rising_and_washed_out_supports_the_long` (the long-side and "both sides" tests that must survive untouched).

- [ ] **Step 8: Commit**

```bash
git add src/agent/sizing.rs tests/sizing.rs
git commit -m "fix(sizing): short vote requires an overbought setup, not a falling trend"
```

---

## Out of scope (deliberately not in this plan)

- **Long-side symmetric fix** (`trend>0` still votes long): the losses are on the short side; leaving the long vote is intentional, not an oversight. A follow-up plan should make long symmetric (`setup>0` or a higher-low confirmation) if the drift pattern recurs on longs.
- **A code-computed short structure confirmation** (a `lower_highs` ladder mirroring `reclaim_confirmed`): the strategy's "printed lower high" is not currently computed anywhere (`playbook_review` has `higher_lows` and `lower_lows` only). That is a separate feature, not this plan.
- **`breakdown_confirmed` as a vote**: it stays a `short_location_veto` reading, not a quorum vote.
- **Trade-more 1 (sense the board)**: already planned in `docs/superpowers/plans/2026-11-17-sense-the-board-first.md`. Sequence note: land this plan **first** — sense-the-board will surface more drift-short candidates, and this change is what keeps those from becoming losing trades.

## Self-review

- **Spec coverage:** the single requirement (short vote = `setup<0`) is Task 1 Step 3; the drift, overbought-while-rising, long-regression, covered-but-neutral, and asymmetry cases each have a pinned test.
- **Step scan:** each step names one test/line with exact assertions; no "handle edge cases" steps.
- **Type consistency:** no signature changes; only `short_votes` population changes.
- **Review Focus:** all five failure modes map to a test in Task 1.
- **Proportion:** plan is shorter than the touched code; the one algorithm change is shown as an exact code block, everything else is a named test or comment substitution.
