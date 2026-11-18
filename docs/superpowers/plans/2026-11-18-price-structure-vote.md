# Price-Structure Vote Rule Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A rising 1h trend alone stops counting as a long vote; a long vote now needs a washed-out setup (`setup > 0`) or a trend the code's 15m reclaim confirmed (`reclaim > 0`).

**Architecture:** `evidence_report` already reads `trend` and `setup` from the price-structure memo and votes once per side. Add `reclaim` from the `structure-15m` memo to that decision. The `structure-15m` channel keeps its own vote; this plan only changes when `price-structure` votes long. No threshold, no new tool, no schema change.

**Tech Stack:** Rust 2024, `rust_decimal`, existing integration tests.

**Spec:** `docs/ANALYSIS-2026-11-18-evidence-integrity.md` (decision D5)

## Global Constraints

- This is a **policy change**: it reduces the set of coins that can be opened long. The owner must approve it before landing.
- Do not change `MIN_AGREEMENTS`, `VOLUME_RATIO`, `VOLUME_BASELINE_BARS`, or any gate threshold.
- Do not edit the live playbook row in the database. The next playbook proposal records the rule in prose; this code change enforces it.
- `structure-15m` remains a voting channel. Only the `price-structure` long condition changes.
- Run tests as `cargo test --jobs 2` (the workspace's 50% CPU/RAM limit).
- Land this plan after `2026-11-18-market-evidence-integrity.md`; that plan makes the `reclaim` memo available on every candidate.

## Review Focus

1. **A trend-only long** (`trend > 0`, `setup = 0`, no reclaim). It must produce no long vote.
2. **A trend with a confirmed reclaim** (`trend > 0`, `setup = 0`, `reclaim > 0`). It must vote long.
3. **A trend with a failed or missing reclaim** (`reclaim = 0` or no memo). It must not vote long.
4. **A washed-out setup in a downtrend** (`trend < 0`, `setup > 0`). It must still vote long: mean reversion is the case that reading exists for.
5. **An overbought setup alongside a reclaim** (`trend > 0`, `setup < 0`, `reclaim > 0`). The short vote must survive, even though the long vote also fires. The coin is conflicted, and the rationale must say so.

---

### Task 1: Require a setup or a confirmed reclaim for a long vote

**Files:**
- Modify: `src/agent/sizing.rs:83-101` (comment), `:257-287` (vote rule)
- Test: `tests/sizing.rs`
- Test: `tests/channels.rs:267-290` (evidence rendering fixture)

**Interfaces:**
- `evidence_report(coin: &str, memos: &[WorkerMemo]) -> EvidenceReport` is unchanged.
- `EvidenceReport::long_votes` and `short_votes` keep their types and ordering:
  `flow`, `structure-15m` in `CHANNEL_KEYS` order, then `price-structure`.

- [ ] **Step 1: Write the failing tests**

Add to `tests/sizing.rs`:

```rust
#[test]
fn a_trend_alone_does_not_vote_long() {
    let memos = [memo("price-structure", &[("trend", 1.0)])];
    let report = evidence_report("BTCUSDT", &memos);

    assert!(report.long_votes.is_empty(), "{:?}", report.long_votes);
    assert!(report.covered, "the channel still spoke");
}

#[test]
fn a_trend_with_a_confirmed_reclaim_votes_long() {
    let memos = [
        memo("price-structure", &[("trend", 1.0), ("setup", 0.0)]),
        memo("structure-15m", &[("reclaim", 1.0)]),
    ];
    let report = evidence_report("BTCUSDT", &memos);

    assert!(
        report.long_votes.contains(&"price-structure"),
        "{:?}",
        report.long_votes
    );
}

#[test]
fn a_trend_with_a_failed_reclaim_does_not_vote_long() {
    let memos = [
        memo("price-structure", &[("trend", 1.0), ("setup", 0.0)]),
        memo("structure-15m", &[("reclaim", 0.0)]),
    ];
    let report = evidence_report("BTCUSDT", &memos);

    assert!(
        !report.long_votes.contains(&"price-structure"),
        "{:?}",
        report.long_votes
    );
}

#[test]
fn an_overbought_setup_votes_short_even_when_a_reclaim_votes_long() {
    let memos = [
        memo("price-structure", &[("trend", 1.0), ("setup", -1.0)]),
        memo("structure-15m", &[("reclaim", 1.0)]),
    ];
    let report = evidence_report("BTCUSDT", &memos);

    assert!(
        report.long_votes.contains(&"price-structure"),
        "a confirmed reclaim may vote long: {:?}",
        report.long_votes
    );
    assert!(
        report.short_votes.contains(&"price-structure"),
        "an overbought setup must still vote short: {:?}",
        report.short_votes
    );
}

#[test]
fn a_washed_out_setup_votes_long_in_a_downtrend() {
    let memos = [memo("price-structure", &[("trend", -1.0), ("setup", 1.0)])];
    let report = evidence_report("BTCUSDT", &memos);

    assert!(
        report.long_votes.contains(&"price-structure"),
        "mean reversion is the case the setup reading exists for: {:?}",
        report.long_votes
    );
    assert!(report.short_votes.is_empty(), "{:?}", report.short_votes);
}
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cargo test --jobs 2 --test sizing a_trend_alone_does_not_vote_long a_trend_with_a_confirmed_reclaim_votes_long a_trend_with_a_failed_reclaim_does_not_vote_long an_overbought_setup_votes_short_even_when_a_reclaim_votes_long a_washed_out_setup_votes_long_in_a_downtrend`
Expected: `a_trend_alone_does_not_vote_long` and `a_trend_with_a_failed_reclaim_does_not_vote_long` FAIL (the trend votes long today). The other three pass against the old rule; they are regression guards for this task.

- [ ] **Step 3: Implement in `evidence_report`**

Read the reclaim next to `trend` and `setup`:

```rust
let mut reclaim = 0i32;
for memo in memos {
    if memo.coin != coin {
        continue;
    }
    if let Some(value) = memo.numbers.get("reclaim") {
        reclaim = sign(*value);
    }
}
```

Change the long condition:

```rust
if setup > 0 || (trend > 0 && reclaim > 0) {
    long_votes.push("price-structure");
}
if setup < 0 {
    short_votes.push("price-structure");
}
```

Update the comment above `PRICE_STRUCTURE_KEYS` to say: a long is supported by
a washed-out setup, or by an up-trend the code's 15m reclaim confirmed; a
rising trend alone is context, not an entry. A short is still supported only
by an overbought/distributing setup.

- [ ] **Step 4: Update the existing fixtures that encoded a trend-only long**

The rule change is invisible to the compiler; the assertions name each one.

| Test in `tests/sizing.rs` | Change |
|---|---|
| `evidence_is_scoped_to_its_own_coin` | `trend: 1.0` → `setup: 1.0` |
| `opposing_channels_are_both_reported` | `trend: 1.0` → `setup: 1.0` |
| `the_price_structure_channel_votes_once_per_side` | add `memo("structure-15m", &[("reclaim", 1.0)])`; expected long becomes `["flow", "structure-15m", "price-structure"]`, long agreements `3`, short oppositions `3` |
| `two_agreeing_channels_are_allowed` | `trend: 1.0` → `setup: 1.0` |
| `a_quorum_whose_channels_oppose_the_side_is_refused` | `trend: 1.0` → `setup: 1.0` |
| `a_channel_that_reports_nothing_is_not_a_vote` | `trend: 1.0` → `setup: 1.0` |
| `a_coin_where_only_one_channel_spoke_is_refused` | `trend: 1.0` → `setup: 1.0` |

In `tests/channels.rs`, `evidence_block_shows_the_eth_two_channel_long` uses
`("trend", 1.0), ("setup", 0.0)`; change `setup` to `1.0` so the fixture still
renders `long=[flow, price-structure] | long=Allow`.

Do not change fixtures that already vote through `setup`, and do not touch
the short-side fixtures.

- [ ] **Step 5: Run the sizing and channel tests**

Run: `cargo test --jobs 2 --test sizing`
Run: `cargo test --jobs 2 --test channels`
Expected: PASS, including the four new tests and the updated fixtures.

- [ ] **Step 6: Run the full suite**

Run: `cargo test --jobs 2`
Expected: PASS.

- [ ] **Step 7: Record the observed board change**

Run a paper cycle against the same watchlist and confirm the EVIDENCE block
now reads, at minimum:

- `SOLUSDT`: `long=[flow] | long=TooWeak` (trend alone, no reclaim);
- `ZECUSDT`: `long=[flow] | long=TooWeak`;
- `BREVUSDT`: `long=[structure-15m, price-structure] short=[price-structure] | long=Allow short=TooWeak` (a confirmed reclaim still votes long; the overbought setup still votes short).

Write the observed rows and the model's rationale into
`docs/ANALYSIS-2026-11-18-evidence-integrity.md` under a new
"Rollout observation" heading. If the model opens BREVUSDT long without
naming `rsi14=97` / `setup=-1`, that is a rationale-fidelity failure, not a
vote-rule failure; report it and do not widen this plan to cover it.

- [ ] **Step 8: Commit**

```bash
git add src/agent/sizing.rs tests/sizing.rs tests/channels.rs docs/ANALYSIS-2026-11-18-evidence-integrity.md
git commit -m "fix(sizing): require a setup or reclaim for a long vote"
```

---

## Out of scope

- **Double-counting a reclaim.** `structure-15m` still votes long on its own
  and `price-structure` also votes on the same reclaim. A confirmed reclaim
  can therefore form a two-channel long quorum without flow. Changing that
  is a separate channel-design decision; this plan only removes unconfirmed
  trend votes.
- **Vetoing a long when `setup < 0`.** BREVUSDT still reads `long=Allow` with
  `rsi14=97`; the Queen must refuse it in the rationale. Encoding an
  overbought long veto is a separate rule.
- **The volume threshold.** Unchanged at 1.5×.

## Self-review notes

- Spec coverage: D5 only. D1–D4 are in the integrity plan.
- Every new rule has a test; every existing fixture that encoded the old
  rule is listed by name.
- The new ordering (`flow`, `structure-15m`, `price-structure`) matches
  `CHANNEL_KEYS` plus the appended price-structure block.
