# Quorum Agreement Count Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Make the quorum count the channels that AGREE with a trade instead of summing their signed votes, so a trade with two agreeing channels and one opposing channel is allowed rather than refused, and the price-structure channel stops being asked to choose between its two readings.

**Architecture:** All quorum arithmetic stays in `src/agent/sizing.rs`. The `EvidenceReport` grows from one signed `score` into two per-side vote lists — the channels supporting a long and the channels supporting a short — and `verdict` becomes a count of same-side channels. The price-structure channel's two readings (`trend` and `setup`) become complementary per-side signals rather than two readings one of which is discarded, so the judge no longer arbitrates which reading applies and the reversion Noul leaves the gate entirely.

**Tech Stack:** Rust edition 2024 (`rust-version = "1.85"`), `unsafe_code = "warn"`, `clippy::all`/`clippy::pedantic` = warn, tokio, `rust_decimal`, serde/serde_json. `typesafe-sdk = "0.3"` stays a dependency (the judge still reads the news direction and the perception gate).

**Spec:** `docs/superpowers/plans/2026-10-21-quorum-agreement-count.md` (this document). The decisions it encodes were made with the owner on 2026-10-21:
(a) the quorum counts same-side channels, not the signed sum;
(b) `trend` and `setup` are complementary per-side signals and BOTH count, so the price-structure channel no longer needs a reading chosen for it;
(c) the reversion Noul is removed from the gate, not reworded;
(d) the size multiplier keys off the count of agreeing channels;
(e) a coin whose evidence allows a long AND a short is refused, because a same-size opposing open closes the position and clears its protection without the Queen asking.

Prior art this plan builds on: `docs/superpowers/plans/2026-10-20-quorum-evidence-fix.md` (the funding sign inversion, the "uncovered is not neutral" ruling) and `docs/superpowers/plans/2026-10-20-setup-reading-quorum.md` (the `setup` key and the one-vote-per-channel rule).

## The bug being fixed

On 2026-10-21 the engine had made 106 decisions and opened 4 trades, of which 3 lost money. The live funnel over its last 8 hours was: 36 decisions, 9 skipped by the perception gate, 12 Queen holds, 2 open proposals, 0 code vetoes, 2 fills. The code was not the recent blocker — the Queen rarely proposed a trade at all. But when she did, the quorum refused the trades with the most evidence behind them, and the reason is arithmetic.

`src/agent/sizing.rs:119` sums the channels' signed votes:

```rust
let score = signals.iter().sum();   // +1 +1 -1 == 0, not 1
```

One opposing channel DESTROYS one agreeing channel. A trade with two agreeing channels and one opposing channel nets zero and is refused as `TooWeak`.

**Measured, replaying every coin-cycle in `data/autobees.sqlite` over the fixed population of decisions 1..108 (175 coin-cycles, 350 coin-cycle-sides):**

| Rule | long passes | short passes |
|---|---|---|
| current (signed sum, trend reading) | 21.7% | 0.6% |
| current (signed sum, setup reading) | 9.7% | 25.1% |
| current (signed sum, best of the two readings) | 29.1% | 25.7% |
| agreement count, `trend` reading only | 33.1% | 18.0% |
| agreement count, `setup` reading only | 12.8% | 30.8% |
| **agreement count, both readings count** | **33.1%** | **29.1%** |

The short column is the tell. Under the signed sum a short passes 0.6% of the time on the trend reading — a structural ban on every short, exactly the bug the 2026-10-20 quorum plan set out to kill. It survived because the sum, not the count, is what was implemented.

The middle row is the fairest comparison of the current code, because the judge does pick between the two readings and sometimes picks the kinder one. Even granting the current code its best reading on every coin-cycle, it allows a long 29.1% of the time and a short 25.7%. The agreement count allows 33.1% and 29.1%.

**The gain is smaller than a headline would suggest, and the plan says so plainly.** The honest numbers: 7 more coin-cycles for a long and 6 more for a short out of 175, and **no coin-cycle that the old rule allowed is lost** (`old-only` is 0 in the replay). The gap between the two sides narrows from 21 points to 4. The real win is not volume — it is that the rule now means what the Queen says it means, and that it is symmetric.

**The count rule alone is not enough.** Counting with a single reading still refuses a long on the setup reading (12.8%) and a short on the trend reading (18.0%). Only when BOTH readings count does the rule become symmetric: 33.1% long, 29.1% short — within 4 points of each other, where the current rule is 21 points apart.

**The market makes the sum catastrophic.** The 6 days to 2026-10-21 were a broad uptrend: 25 of 28 coins closed above their 1h EMA20 and BTC was +2.8%. In an uptrend `price-structure` reads `trend = +1` while funding is positive (crowded longs), so `positioning` reads `-1`. The two cancel: sum 0, refused. **46% of coin-cycles have a long's price-structure vote cancelled by the positioning vote.** The quorum refuses precisely the trade the market is offering.

**The second defect: the reading arbitration.** The price-structure channel reports two readings. For a LONG, `trend = +1` (rising, continuation) and `setup = +1` (washed out, reversion) are *complementary* — both support the long. For a SHORT, `trend = -1` and `setup = -1` both support the short. The current code forces the judge to pick ONE of them and discards the other, so a coin that is rising AND oversold loses the `setup` support that justified the trade, and a coin that is rising AND overbought loses the `trend` support that justified it.

The judge is asked: *"Does this trade win if price REVERTS toward a level it has moved away from (stretched, oversold, overbought, washing out), rather than continuing in its current direction?"* — a compound question with a contrast, which is the failure mode the TypeSafe docs warn about ("if a question has two conditions, the model has to judge both at once and the value means less"). On the current build the channel reports `trend = +1, setup = -1` for 47% of memos and `setup = +1` for only 11% (n = 138). So the reading the judge picks for a mean-reversion long reads the channel as `-1` and cancels the funding `+1` the Queen wanted.

**Measured against the 18 real open proposals in that population:** the two rules allow the SAME 8 of them. The count rule is not a proposal-rate change on this sample — it is a rule change. The proposals it newly allows are the ones where one channel opposed and two agreed; the proposals it still refuses are the ones where only one channel had anything to say. The difference shows up in the trade's SIZE and in the coin's handling, and in the population of coin-cycles where the Queen did not happen to propose.

**The judge was measured live and it does not earn its place in the gate.** The running judge at `192.168.200.107:8000` was asked, over the 14 real price-structure memos, three narrow questions in one request — *"is the price trending up?"*, *"is it washed out?"*, *"is it extended?"* — mirroring the worker's own `trend` and `setup` keys. It agreed with the worker's numbers on **14 of 19** cases, and **all 5 disagreements were cases where the worker reported no signal at all** (the coin was never analysed, so there was nothing to agree with). A per-side pair was also measured: for the BAT thesis the judge answered `P(long) = 0.9207` and `P(short) = 0.6889`; for WLD (a short, `trend = +1, setup = -1`) it answered `P(long) = 0.9921` and `P(short) = 1.0`. Both readings above 0.5 means the channel supports both sides, which collapses the quorum.

**The worker's two numbers carry the same information without a round trip, a failure mode, or a token cost.** The reading arbitration is not a judgment the engine needs; it is an artifact of forcing one key.

**One hazard the new rule makes reachable.** With per-side votes a coin can have two channels supporting a long and two supporting a short — **6.7% of coin-cycles**. Today a same-size opposing open on a held coin FLIPS the position and clears its stop and take-profit (`src/ledger.rs:110-131`), and the engine has no guard against it. That is a close the Queen never asked for, with the protection gone. Task 4 adds the guard.

## Global Constraints

- **Never commit a secret.** `.env` is gitignored; no key or secret value may appear in any file, log, or commit message.
- **The Queen owns judgment; code owns mechanics.** The quorum is a code-owned risk layer. This plan changes its arithmetic, not its existence.
- **The design in Task 1 is pre-verified.** The prescribed `sizing.rs` API, its per-side vote semantics, and every test fixture in this plan were compiled and run as a standalone prototype before the plan was written. All of them pass, and the prototype is clippy-clean under the repo's lint set. **Three fixture errors were found and fixed this way** — the sign convention on `news_sentiment` (it is signed directly, so −1 is bearish and supports a SHORT), the vote ordering (`long_votes` comes out as positioning, flow, then price-structure, because price-structure is handled apart), and the `balanced` case (it needs positioning long AND flow short, not two longs). If a fixture here does not behave as written, the implementation is wrong, not the fixture.
- **`src/agent/sizing.rs` is the only place quorum arithmetic lives.** `src/agent/loop.rs` reads a verdict; it does not recompute a count.
- **The worker supplies numbers; the code does the arithmetic.** Do not ask the LLM to invert a sign, to choose which of two readings to report, or to count its own channels.
- **Never let a judge's label choose a rule, a size, or a side directly.** The reversion Noul is removed rather than reworded, because the reworded judge was choosing the scoring key — the anti-pattern this constraint names.
- **One vote per channel per side.** The positioning channel reads funding and open interest in the same shift, so it casts one vote. The price-structure channel reads the same candles for both of its keys, so it casts one vote per side, computed from both readings.
- **The two sides must be symmetric.** Every rule must hold identically for long and short. The project has already suffered a long-only bias once; a rule that favours one side is a defect, not a tuning choice.
- **Edits are confined to** `src/agent/sizing.rs`, `src/agent/loop.rs`, `src/agent/perception.rs`, `src/agent/runtime.rs`, `src/agent/validate.rs`, `tests/sizing.rs`, `tests/loop.rs`, `tests/validate_physical.rs`, `docs/IMPLEMENTATION-STATUS.md`. Do not touch the channel prompts in `src/agent/channels.rs` — the worker keeps reporting both readings and the raw funding-rate sign.
- **Machine constraint: the host's CPU has a 55 °C limit and it overheated once.** Run every cargo command as `nice -n 19` with `--jobs 8` (8 of 16 cores = 50% of total CPU), and never in a loop. Do not run `cargo build --release` or `cargo test --all-features`.
- **Commit style:** `fix(agent): ...` — short imperative subject, no footer, never the word "AGENTS".
- **Branch:** work on `main` (the owner commits and pushes to `main` directly for this project). Push only after the full suite passes.

## Review Focus

These are the input classes and failure modes this change touches but that no single task's tests exercise. Each line gets a test in the task that owns the code.

- **An opposing channel must not destroy an agreeing one.** Two channels for the side and one against it is two-channel agreement, and the trade stands. This is the defect being fixed; Task 1 owns it.
- **A coin where the two readings disagree is not a neutral coin.** `trend = +1, setup = -1` supports a long (on the trend) and a short (on the setup). It must not report zero evidence for either side. Task 1 owns it.
- **The two sides must behave symmetrically.** Every rule must hold identically for long and short. Task 1 owns it.
- **A coin that would be allowed on both sides must be refused.** Two channels for the long and two for the short is a coin whose evidence cannot pick a side, and a same-size opposing open would close the position without the Queen asking. Task 4 owns it.
- **A coin with zero reported signals (all workers missing).** `covered` is false, `sensed` is true. The trade must be refused as too weak, on both sides. The owner's 2026-10-20 ruling must survive this change. Task 1 owns it.
- **A coin that was never sensed.** `sensed` is false. The gate refuses it with its own journal line, distinct from the too-weak refusal. Task 2 owns it.
- **A close and a trim must never be gated.** The quorum applies only to `Open` and `Add`. Task 2 owns it.
- **A worker that reports a non-integer sign.** The channel prompt asks for `-1`, `0`, or `1`, but an LLM may emit `0.5` or `-2`. Sign extraction must use the sign of the number, not its value. Task 1 owns it.
- **A funding rate of exactly zero.** It is neither positive nor negative; it must contribute `0`, not a default `+1`. Task 1 owns it.
- **The funding inversion must not apply to a channel that did not report funding.** A memo carrying only `trend` must be scored on that key alone. Task 1 owns it.
- **A channel that reports a zero signal is not a vote and not a dissent.** It must not dilute the agreement and must not be counted as opposing. Task 1 owns it.
- **A judge that is down, slow, or absent.** The gate must not call the judge at all, so no trade can be lost to a judgement that never arrived. Task 3 proves this by removing the call site.
- **The Queen's own stated rule must match the code's rule.** She says "two-channel agreement" in 30 of her 45 holds. If the code counts and she counts, her bar and the gate's bar agree. Task 5 pins the prompt to the rule the code implements.
- **The size multiplier must key off the count, not a signed score.** Two agreeing channels earn half size; three earn full size. A coin with two agreeing and one opposing earns the same as two agreeing and one silent, because an opposing channel is no longer a subtraction. Task 1 owns it.

---

### Task 1: The quorum counts agreeing channels

**Files:**
- Modify: `src/agent/sizing.rs` (the `EvidenceReport` struct at line 31, `evidence_report` at line 53, `evidence_report_for` at line 69, `verdict` at line 156, `size_multiplier` at line 207, `clamped_size` at line 217, the `CHANNEL_KEYS` const at line 15)
- Test: `tests/sizing.rs`

**Interfaces:**
- Consumes: `WorkerMemo` (existing), `WorkerMemo.numbers: HashMap<String, f64>` (existing), `Side` (existing).
- Produces:
  ```rust
  /// How many channels must support a side before new risk is allowed.
  pub const MIN_AGREEMENTS: usize = 2;

  #[derive(Debug, Clone, PartialEq, Eq)]
  pub struct EvidenceReport {
      pub coin: String,
      /// The channels whose evidence supports a long.
      pub long_votes: Vec<&'static str>,
      /// The channels whose evidence supports a short.
      pub short_votes: Vec<&'static str>,
      /// True when at least one channel reported a signal for this coin.
      pub covered: bool,
      /// True when this coin was analysed at all this cycle.
      pub sensed: bool,
  }

  impl EvidenceReport {
      /// The number of channels whose evidence supports `side`.
      pub fn agreements(&self, side: Side) -> usize;
      /// The number of channels whose evidence opposes `side`.
      pub fn oppositions(&self, side: Side) -> usize;
      /// True when the evidence supports a long AND a short, so it cannot
      /// pick a side.
      pub fn balanced(&self) -> bool;
  }

  /// Combine every channel's vote for `coin`.
  pub fn evidence_report(coin: &str, memos: &[WorkerMemo]) -> EvidenceReport;

  pub fn verdict(report: &EvidenceReport, side: Side) -> Verdict;

  /// Scale a proposed notional by the number of agreeing channels.
  pub fn size_multiplier(agreements: usize) -> Decimal;

  /// The clamped notional, scaled by the agreeing-channel count.
  pub fn clamped_size(size: Decimal, agreements: usize) -> Decimal;
  ```

  `evidence_report_for` is REMOVED. `EvidenceReport.score` and `EvidenceReport.conflicting` are REMOVED.

- [ ] **Step 1: Write the failing tests**

In `tests/sizing.rs`, replace the import at lines 3-4 with:

```rust
use autobees::agent::sizing::{
    MIN_AGREEMENTS, Verdict, evidence_report, longs_favourable_funding_sign, verdict,
};
```

Replace the whole body of `score_sums_directional_keys` (line 72) with:

```rust
/// The price-structure channel's two readings are complementary per side:
/// a rising trend supports a long and a washed-out setup also supports a
/// long, so the channel votes for the side its readings support.
#[test]
fn the_price_structure_channel_votes_once_per_side() {
    let memos = [
        memo("price-structure", &[("trend", 1.0), ("setup", -1.0)]),
        memo("positioning", &[("funding_sign", 1.0), ("oi_delta_sign", 1.0)]),
        memo("flow", &[("news_sentiment", 1.0)]),
    ];

    let report = evidence_report("BTCUSDT", &memos);

    // funding +1 (raw) inverts to -1 and oi is +1, so the positioning
    // channel's two keys cancel and it casts no vote. price-structure
    // supports a long (rising trend) and a short (overbought setup);
    // flow supports a long.
    // The channels are collected in CHANNEL_KEYS order (positioning, flow)
    // and price-structure is appended last, because it is handled apart.
    assert_eq!(report.long_votes, vec!["flow", "price-structure"]);
    assert_eq!(report.short_votes, vec!["price-structure"]);
    assert_eq!(report.agreements(Side::Long), 2);
    assert_eq!(report.agreements(Side::Short), 1);
    assert_eq!(report.oppositions(Side::Long), 1);
    assert_eq!(report.oppositions(Side::Short), 2);
}
```

Replace `a_conflicted_quorum_netting_one_signal_is_refused_both_ways` (line 253) with:

```rust
/// Two channels for the side and one against it is two-channel agreement.
/// The opposing channel does not destroy an agreeing one.
///
/// The sign convention matters here: `news_sentiment` is signed directly, so
/// -1 is BEARISH and supports a SHORT. A flow channel of -1 is therefore the
/// one that opposes this long.
#[test]
fn an_opposing_channel_does_not_destroy_an_agreeing_one() {
    let bullish = [
        memo("price-structure", &[("trend", 1.0)]),
        // funding -1 (raw) inverts to +1, which favours longs.
        memo("positioning", &[("funding_sign", -1.0), ("oi_delta_sign", 0.0)]),
        memo("flow", &[("news_sentiment", -1.0)]),
    ];
    let bearish = [
        memo("price-structure", &[("trend", -1.0)]),
        memo("positioning", &[("funding_sign", 1.0), ("oi_delta_sign", 0.0)]),
        memo("flow", &[("news_sentiment", 1.0)]),
    ];
    let up = evidence_report("BTCUSDT", &bullish);
    let down = evidence_report("BTCUSDT", &bearish);

    assert_eq!(up.agreements(Side::Long), 2);
    assert_eq!(up.oppositions(Side::Long), 1);
    assert_eq!(verdict(&up, Side::Long), Verdict::Allow);
    // The short side has one agreement and two oppositions: not a quorum,
    // and not "nothing agrees" either, so it is too weak.
    assert_eq!(verdict(&up, Side::Short), Verdict::TooWeak);

    // The mirror symmetry the plan demands.
    assert_eq!(verdict(&up, Side::Long), verdict(&down, Side::Short));
    assert_eq!(verdict(&up, Side::Short), verdict(&down, Side::Long));
}
```

Replace `a_conflicted_quorum_that_nets_toward_the_side_is_allowed` (line 295) with:

```rust
/// A quorum with two agreeing channels and one opposing channel is allowed,
/// and the opposing channel is reported as an opposition rather than a veto.
#[test]
fn a_quorum_with_two_agreeing_and_one_opposing_is_allowed() {
    let memos = [
        memo("price-structure", &[("trend", 1.0)]),
        memo("positioning", &[("funding_sign", -1.0), ("oi_delta_sign", 0.0)]),
        memo("flow", &[("news_sentiment", -1.0)]),
    ];
    let report = evidence_report("BTCUSDT", &memos);

    assert_eq!(report.agreements(Side::Long), 2);
    assert_eq!(report.oppositions(Side::Long), 1);
    assert_eq!(verdict(&report, Side::Long), Verdict::Allow);
}
```

Replace `a_single_signal_is_too_weak` (line 329) with:

```rust
/// One agreeing channel is not a quorum: no new risk.
#[test]
fn a_single_agreeing_channel_is_too_weak() {
    let memos = [memo("price-structure", &[("trend", 1.0)])];
    let report = evidence_report("BTCUSDT", &memos);

    assert_eq!(report.agreements(Side::Long), 1);
    assert_eq!(verdict(&report, Side::Long), Verdict::TooWeak);
    assert_eq!(verdict(&report, Side::Short), Verdict::TooWeak);
}
```

Replace `bearish_quorum_sizes_the_same_as_a_bullish_one` (line 130) and `sizing_is_symmetric_around_zero` (line 143) with one count-based test:

```rust
/// The size multiplier keys off the number of agreeing channels, so a long
/// and a short of the same breadth earn the same size.
#[test]
fn the_size_multiplier_keys_off_the_agreement_count() {
    use autobees::agent::sizing::size_multiplier;
    use rust_decimal::Decimal;

    assert!(size_multiplier(0).is_zero());
    assert!(size_multiplier(1).is_zero());
    assert_eq!(size_multiplier(2), Decimal::new(5, 1));
    assert_eq!(size_multiplier(3), Decimal::ONE);
    assert_eq!(size_multiplier(4), Decimal::ONE);
}
```

Replace `clamped_size_is_symmetric` (line 190) with:

```rust
/// Two agreeing channels and one opposing earn the same size as two agreeing
/// and one silent: an opposing channel is no longer a subtraction.
#[test]
fn an_opposing_channel_does_not_reduce_the_size() {
    use autobees::agent::sizing::clamped_size;
    use rust_decimal::Decimal;

    let size = Decimal::from(100);
    assert_eq!(clamped_size(size, 2), Decimal::from(50));
    assert_eq!(clamped_size(size, 3), Decimal::from(100));
}
```

Add these three tests at the end of the file:

```rust
/// A coin that is rising AND washed out supports a long on BOTH readings, so
/// neither reading is discarded.
#[test]
fn a_coin_that_is_rising_and_washed_out_supports_the_long() {
    let memos = [memo("price-structure", &[("trend", 1.0), ("setup", 1.0)])];
    let report = evidence_report("BTCUSDT", &memos);

    assert_eq!(report.agreements(Side::Long), 1);
    assert_eq!(report.agreements(Side::Short), 0);
    assert_eq!(verdict(&report, Side::Long), Verdict::TooWeak, "one channel is not a quorum");
}

/// A coin that is falling AND overbought supports a short on both readings.
#[test]
fn a_coin_that_is_falling_and_overbought_supports_the_short() {
    let memos = [memo("price-structure", &[("trend", -1.0), ("setup", -1.0)])];
    let report = evidence_report("BTCUSDT", &memos);

    assert_eq!(report.agreements(Side::Short), 1);
    assert_eq!(report.agreements(Side::Long), 0);
}

/// A coin whose evidence supports a long AND a short cannot pick a side, so
/// it is not balanced and the gate refuses it.
#[test]
fn a_coin_that_supports_both_sides_is_balanced() {
    let memos = [
        memo("price-structure", &[("trend", 1.0), ("setup", -1.0)]),
        memo("positioning", &[("funding_sign", -1.0)]),
        memo("flow", &[("news_sentiment", -1.0)]),
    ];
    let report = evidence_report("BTCUSDT", &memos);

    // The price-structure channel supports BOTH sides (a rising trend
    // supports a long, an overbought setup supports a short), positioning
    // supports a long, and flow supports a short: two channels each way.
    assert!(report.balanced(), "the evidence cannot pick a side");
    assert_eq!(report.agreements(Side::Long), 2);
    assert_eq!(report.agreements(Side::Short), 2);
    assert_eq!(verdict(&report, Side::Long), Verdict::TooWeak);
    assert_eq!(verdict(&report, Side::Short), Verdict::TooWeak);
}
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `nice -n 19 cargo test --jobs 8 --test sizing`

Expected: FAIL to compile. `MIN_AGREEMENTS` is not exported, `EvidenceReport` has no `long_votes` / `agreements` / `balanced`, and `size_multiplier` takes an `i32`.

- [ ] **Step 3: Implement the count in `src/agent/sizing.rs`**

Replace the `CHANNEL_KEYS` const (line 15) with:

```rust
/// The channels that speak, and the keys each one speaks.
///
/// A channel is one worker on one shift. It may report more than one key,
/// but it casts ONE vote: the keys are added and the SIGN of that sum is
/// the channel's vote. The positioning channel reads funding and open
/// interest in the same shift, so letting it vote twice would let one
/// reading count as two agreements.
const CHANNEL_KEYS: [(&str, &[&str]); 2] = [
    ("positioning", &["funding_sign", "oi_delta_sign"]),
    ("flow", &["news_sentiment"]),
];

/// The price-structure channel reports two readings, and they are
/// complementary per side rather than competing: a long is supported by a
/// rising trend OR by a washed-out setup; a short by a falling trend OR by
/// an overbought setup. So the channel votes for a side when EITHER reading
/// supports that side, and it can support both sides at once.
const PRICE_STRUCTURE_KEYS: [&str; 2] = ["trend", SETUP_KEY];
```

Replace the `EvidenceReport` struct (line 31) and add the constant and the methods:

```rust
/// How many channels must support a side before new risk is allowed.
pub const MIN_AGREEMENTS: usize = 2;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EvidenceReport {
    pub coin: String,
    /// The channels whose evidence supports a long.
    pub long_votes: Vec<&'static str>,
    /// The channels whose evidence supports a short.
    pub short_votes: Vec<&'static str>,
    /// True when at least one channel reported a signal for this coin. An
    /// uncovered coin is not the same as a neutral one and must not be
    /// vetoed.
    pub covered: bool,
    /// True when this coin was analysed at all this cycle. A coin that was
    /// never sensed carries no evidence, which is a different condition from
    /// a coin whose workers all failed.
    pub sensed: bool,
}

impl EvidenceReport {
    /// The number of channels whose evidence supports `side`.
    pub fn agreements(&self, side: Side) -> usize {
        match side {
            Side::Long => self.long_votes.len(),
            Side::Short => self.short_votes.len(),
        }
    }

    /// The number of channels whose evidence opposes `side`.
    pub fn oppositions(&self, side: Side) -> usize {
        match side {
            Side::Long => self.short_votes.len(),
            Side::Short => self.long_votes.len(),
        }
    }

    /// True when the evidence supports a long AND a short with enough
    /// breadth on each side that it cannot pick one.
    ///
    /// A coin like this is not two coins: a same-size opposing open on a
    /// held position FLIPS it and clears its stop and take-profit, so the
    /// position would close without the Queen asking and without any
    /// protection. The quorum refuses the coin rather than let it be traded
    /// on both sides.
    pub fn balanced(&self) -> bool {
        self.long_votes.len() >= MIN_AGREEMENTS && self.short_votes.len() >= MIN_AGREEMENTS
    }
}
```

Replace `evidence_report` (line 53) and `evidence_report_for` (line 69) with a single function:

```rust
/// Combine every channel's vote for `coin`.
///
/// A `missing` memo or an absent key contributes nothing (neutral, not
/// bearish).
///
/// Only memos about this coin count. Pooling every memo into every report
/// would let one coin's evidence gate a different coin's trade.
///
/// Each channel votes once per side. The positioning channel's keys are
/// added and the SIGN of that sum is its vote. The price-structure channel
/// is handled apart from the others because its two readings are
/// complementary per side, not two numbers to add: a long is supported by a
/// rising trend OR by a washed-out setup, and a short by a falling trend OR
/// by an overbought setup. So it votes for a side when EITHER reading
/// supports that side, and a coin that is rising AND overbought supports a
/// long (on the trend) and a short (on the setup) at the same time.
pub fn evidence_report(coin: &str, memos: &[WorkerMemo]) -> EvidenceReport {
    let mut long_votes: Vec<&'static str> = Vec::new();
    let mut short_votes: Vec<&'static str> = Vec::new();
    let mut covered = false;
    let mut sensed = false;

    for memo in memos {
        if memo.coin == coin {
            sensed = true;
            break;
        }
    }

    for (channel, keys) in CHANNEL_KEYS {
        let mut total = 0i32;
        let mut spoke = false;
        for memo in memos {
            if memo.coin != coin {
                continue;
            }
            for key in keys {
                if let Some(value) = memo.numbers.get(*key) {
                    spoke = true;
                    let s = if *key == INVERTED_KEY {
                        longs_favourable_funding_sign(*value)
                    } else {
                        sign(*value)
                    };
                    total += s;
                }
            }
        }
        if !spoke {
            continue;
        }
        covered = true;
        match total.signum() {
            1 => long_votes.push(channel),
            -1 => short_votes.push(channel),
            _ => {}
        }
    }

    // The price-structure channel: both readings, one vote per side.
    let mut trend = 0i32;
    let mut setup = 0i32;
    let mut spoke_structure = false;
    for memo in memos {
        if memo.coin != coin {
            continue;
        }
        for key in PRICE_STRUCTURE_KEYS {
            if let Some(value) = memo.numbers.get(key) {
                spoke_structure = true;
                let s = sign(*value);
                if key == "trend" {
                    trend = s;
                } else {
                    setup = s;
                }
            }
        }
    }
    if spoke_structure {
        covered = true;
        // A long is supported by a rising trend or a washed-out setup; a
        // short by a falling trend or an overbought setup.
        if trend > 0 || setup > 0 {
            long_votes.push("price-structure");
        }
        if trend < 0 || setup < 0 {
            short_votes.push("price-structure");
        }
    }

    EvidenceReport {
        coin: coin.to_string(),
        long_votes,
        short_votes,
        covered,
        sensed,
    }
}
```

Replace `verdict` (line 156) with:

```rust
/// What the quorum makes of the evidence for a proposed side.
///
/// The quorum COUNTS the channels that agree with the side. It does not sum
/// their signed votes: under a sum, one opposing channel destroyed one
/// agreeing channel, which in a broad uptrend refused exactly the trades the
/// market was offering — a long's rising price structure cancelled its
/// positive-funding positioning read. A disagreement is now reported as a
/// disagreement, not subtracted from the agreement.
///
///   - no evidence at all refuses the trade;
///   - evidence that cannot pick a side refuses the trade;
///   - fewer than two agreeing channels refuses the trade;
///   - otherwise the trade stands, sized by the number of agreeing channels.
pub fn verdict(report: &EvidenceReport, side: Side) -> Verdict {
    if !report.covered {
        // No evidence is not evidence against, but it is not evidence for
        // either. The coin was sensed and every channel failed, so there is
        // nothing to size the trade on.
        return Verdict::TooWeak;
    }
    if report.balanced() {
        // The evidence supports both sides with enough breadth on each that
        // it cannot pick one. Trading it either way risks an accidental
        // flip, so the coin is refused.
        return Verdict::TooWeak;
    }
    if report.agreements(side) == 0 && report.oppositions(side) > 0 {
        // Nothing supports the side and something opposes it outright.
        return Verdict::OpposesSide;
    }
    if report.agreements(side) < MIN_AGREEMENTS {
        return Verdict::TooWeak;
    }
    Verdict::Allow
}
```

Replace `size_multiplier` (line 207) and `clamped_size` (line 217) with:

```rust
/// Scale a proposed notional by the breadth of agreement. Below two agreeing
/// channels there is no new risk; three or more keep the Queen's size.
///
/// The count is the number of channels supporting the side, so a long and a
/// short of the same breadth earn the same size.
pub fn size_multiplier(agreements: usize) -> Decimal {
    match agreements {
        0 | 1 => Decimal::ZERO,
        2 => Decimal::new(5, 1),
        _ => Decimal::ONE,
    }
}

/// The clamped notional: scaled, then rounded down to cents so a clamp never
/// over-allocates.
pub fn clamped_size(size: Decimal, agreements: usize) -> Decimal {
    (size * size_multiplier(agreements)).round_dp_with_strategy(2, RoundingStrategy::ToZero)
}
```

- [ ] **Step 4: Rewrite the remaining tests in `tests/sizing.rs`**

Run: `grep -n "\.score\|\.conflicting\|evidence_report_for" tests/sizing.rs`

Every hit must be rewritten. The remaining tests to rewrite, with their replacements:

`missing_memo_is_neutral` (line 24):

```rust
#[test]
fn missing_memo_is_neutral() {
    let missing = WorkerMemo {
        name: "flow".into(),
        missing: true,
        coin: "BTCUSDT".into(),
        ..Default::default()
    };

    let report = evidence_report("BTCUSDT", &[missing]);

    assert_eq!(report.long_votes, Vec::<&str>::new());
    assert_eq!(report.short_votes, Vec::<&str>::new());
    assert!(!report.covered);
    assert!(report.sensed, "the coin was sensed; the worker failed");
}
```

`evidence_is_scoped_to_its_own_coin` (line 42):

```rust
#[test]
fn evidence_is_scoped_to_its_own_coin() {
    let memos = [memo("price-structure", &[("trend", 1.0)])];

    let btc = evidence_report("BTCUSDT", &memos);
    let sol = evidence_report("SOLUSDT", &memos);

    assert_eq!(btc.agreements(Side::Long), 1);
    assert!(btc.covered);
    assert!(btc.sensed);
    assert_eq!(sol.agreements(Side::Long), 0);
    assert!(!sol.covered);
    assert!(!sol.sensed, "SOL was never analysed this cycle");
}
```

`opposing_channels_conflict` (line 57):

```rust
#[test]
fn opposing_channels_are_both_reported() {
    // The channels disagree: price structure is up, open interest is falling.
    // No funding key here, so the funding inversion cannot affect this pair.
    let memos = [
        memo("price-structure", &[("trend", 1.0)]),
        memo("positioning", &[("oi_delta_sign", -1.0)]),
    ];

    let report = evidence_report("BTCUSDT", &memos);

    assert_eq!(report.agreements(Side::Long), 1);
    assert_eq!(report.agreements(Side::Short), 1);
    assert!(report.covered);
}
```

`side_opposes_score` (line 92):

```rust
#[test]
fn side_opposes_score() {
    // Two bearish signals under the corrected convention: trend down, and
    // positive funding (longs pay shorts).
    let memos = [
        memo("price-structure", &[("trend", -1.0)]),
        memo("positioning", &[("funding_sign", 1.0)]),
    ];
    let report = evidence_report("BTCUSDT", &memos);

    assert_eq!(verdict(&report, Side::Long), Verdict::OpposesSide);
    assert_eq!(verdict(&report, Side::Short), Verdict::Allow);
}
```

`neutral_evidence_is_covered_but_zero` (line 106):

```rust
#[test]
fn neutral_evidence_is_covered_but_zero() {
    let memos = [memo("price-structure", &[("trend", 0.0)])];

    let report = evidence_report("BTCUSDT", &memos);

    assert_eq!(report.long_votes, Vec::<&str>::new());
    assert_eq!(report.short_votes, Vec::<&str>::new());
    assert!(report.covered);
}
```

`neutral_evidence_zeroes_new_size` (line 117): delete it — `the_size_multiplier_keys_off_the_agreement_count` covers the same ground.

`bearish_evidence_supports_a_short` (line 158):

```rust
#[test]
fn bearish_evidence_supports_a_short() {
    // Three bearish signals under the corrected convention: trend down,
    // positive funding (longs pay shorts), and open interest falling.
    let memos = [
        memo("price-structure", &[("trend", -1.0)]),
        memo("positioning", &[("funding_sign", 1.0), ("oi_delta_sign", -1.0)]),
    ];

    let report = evidence_report("BTCUSDT", &memos);

    // price-structure supports a short (falling trend). positioning's keys
    // are funding +1 -> -1 and oi -1, so that channel also supports a short.
    assert_eq!(report.agreements(Side::Short), 2);
    assert_eq!(report.agreements(Side::Long), 0);
    assert_eq!(verdict(&report, Side::Short), Verdict::Allow);
    assert_eq!(verdict(&report, Side::Long), Verdict::OpposesSide);
}
```

`clamped_size_rounds_down` (line 178) keeps its body but the `clamped_size` call already passes `2` and `3`, which are now counts — no change needed.

`negative_funding_scores_as_favourable_to_longs` (line 208):

```rust
#[test]
fn negative_funding_scores_as_favourable_to_longs() {
    let memos = [memo("positioning", &[("funding_sign", -1.0)])];
    let report = evidence_report("BTCUSDT", &memos);
    assert_eq!(report.agreements(Side::Long), 1, "negative funding favours longs");
    assert_eq!(report.agreements(Side::Short), 0);
}
```

`positive_funding_scores_as_favourable_to_shorts` (line 216):

```rust
#[test]
fn positive_funding_scores_as_favourable_to_shorts() {
    let memos = [memo("positioning", &[("funding_sign", 1.0)])];
    let report = evidence_report("BTCUSDT", &memos);
    assert_eq!(report.agreements(Side::Short), 1, "positive funding favours shorts");
    assert_eq!(report.agreements(Side::Long), 0);
}
```

`zero_funding_contributes_nothing` (line 224):

```rust
#[test]
fn zero_funding_contributes_nothing() {
    let memos = [memo("positioning", &[("funding_sign", 0.0)])];
    let report = evidence_report("BTCUSDT", &memos);
    assert_eq!(report.long_votes, Vec::<&str>::new());
    assert_eq!(report.short_votes, Vec::<&str>::new());
}
```

`a_memo_without_funding_contributes_nothing` (line 285):

```rust
#[test]
fn a_memo_without_funding_contributes_nothing() {
    let memos = [memo("price-structure", &[("trend", 1.0)])];
    let report = evidence_report("BTCUSDT", &memos);
    assert_eq!(report.agreements(Side::Long), 1, "only the trend signal counts");
}
```

`a_quorum_whose_net_score_opposes_the_side_is_refused` (line 316):

```rust
#[test]
fn a_quorum_whose_channels_oppose_the_side_is_refused() {
    let memos = [
        memo("price-structure", &[("trend", 1.0)]),
        memo("positioning", &[("funding_sign", 1.0), ("oi_delta_sign", 1.0)]),
        memo("flow", &[("news_sentiment", 1.0)]),
    ];
    let report = evidence_report("BTCUSDT", &memos);
    assert_eq!(report.agreements(Side::Long), 2);
    assert_eq!(verdict(&report, Side::Short), Verdict::OpposesSide);
}
```

`the_verdict_is_symmetric_around_zero` (line 337) keeps its body — it compares verdicts, not scores.

`an_uncovered_coin_is_refused_for_lack_of_evidence` (line 355) keeps its body — it asserts `!report.covered` and the verdict, both of which survive.

`an_uncovered_coin_is_refused_the_same_way_on_both_sides` (line 375) keeps its body.

`a_channel_votes_once_however_many_keys_it_speaks` (line 393):

```rust
#[test]
fn a_channel_votes_once_however_many_keys_it_speaks() {
    let memos = [
        memo("price-structure", &[("trend", 1.0)]),
        memo(
            "positioning",
            &[("funding_sign", 1.0), ("oi_delta_sign", 1.0)],
        ),
    ];

    let report = evidence_report("BTCUSDT", &memos);

    // funding +1 -> -1, oi +1 -> +1: as KEYS the two cancel, so the
    // positioning channel casts no vote. Only price-structure voted, and
    // it voted for a long.
    assert_eq!(report.long_votes, vec!["price-structure"]);
    assert_eq!(report.short_votes, Vec::<&str>::new());
    assert_eq!(report.agreements(Side::Long), 1);
}
```

`a_channel_with_conflicting_keys_still_casts_one_vote` (line 421):

```rust
#[test]
fn a_channel_with_conflicting_keys_still_casts_one_vote() {
    let memos = [
        memo("price-structure", &[("trend", 1.0)]),
        // funding +1 -> -1, oi +1 -> +1: the keys disagree, so they cancel.
        memo(
            "positioning",
            &[("funding_sign", 1.0), ("oi_delta_sign", 1.0)],
        ),
    ];
    let report = evidence_report("BTCUSDT", &memos);
    assert_eq!(report.long_votes, vec!["price-structure"], "the cancelling channel casts no vote");

    // The same channel, both keys agreeing: one vote for it.
    let agreeing = [
        memo("price-structure", &[("trend", 1.0)]),
        memo(
            "positioning",
            &[("funding_sign", -1.0), ("oi_delta_sign", 1.0)],
        ),
    ];
    let report = evidence_report("BTCUSDT", &agreeing);
    // funding -1 -> +1, oi +1 -> +1: both positive, so one +1 vote.
    assert_eq!(report.long_votes, vec!["positioning", "price-structure"]);
}
```

`a_channel_that_reports_zero_contributes_nothing` (line 449):

```rust
#[test]
fn a_channel_that_reports_zero_contributes_nothing() {
    let memos = [
        memo("price-structure", &[("trend", 0.0)]),
        memo("positioning", &[("funding_sign", 1.0)]),
    ];

    let report = evidence_report("BTCUSDT", &memos);

    // price-structure is flat (no vote), positioning supports a short.
    assert_eq!(report.short_votes, vec!["positioning"]);
    assert_eq!(report.long_votes, Vec::<&str>::new());
    assert!(report.covered, "a channel did speak");
}
```

`a_channel_that_reports_nothing_is_not_a_vote` (line 471):

```rust
#[test]
fn a_channel_that_reports_nothing_is_not_a_vote() {
    let memos = [
        memo("price-structure", &[("trend", 1.0)]),
        memo("positioning", &[("oi_delta_sign", 1.0)]),
        // flow says nothing at all
        memo("flow", &[("news_sentiment", 0.0)]),
    ];

    let report = evidence_report("BTCUSDT", &memos);

    // price-structure and positioning support a long; flow is silent. The
    // silent channel must not dilute the agreement, and must not count as
    // a vote.
    assert_eq!(report.long_votes, vec!["positioning", "price-structure"]);
    assert_eq!(report.short_votes, Vec::<&str>::new());
}
```

`a_coin_where_only_one_channel_spoke_is_refused` (line 495):

```rust
#[test]
fn a_coin_where_only_one_channel_spoke_is_refused() {
    let memos = [memo("price-structure", &[("trend", 1.0)])];

    let report = evidence_report("BTCUSDT", &memos);

    assert_eq!(report.agreements(Side::Long), 1, "one channel, one vote");
    assert!(report.covered, "a channel did speak");
    assert_eq!(
        verdict(&report, Side::Long),
        Verdict::TooWeak,
        "one vote is not a quorum"
    );
}
```

The five setup-reading tests (lines 513, 525, 533, 542, 555, 573) are REPLACED by the three new tests in Step 1, because the setup reading no longer exists. Delete:
`a_setup_reading_scores_the_setup_key`, `the_setup_sign_uses_the_sign_not_the_value`, `a_neutral_setup_contributes_nothing`, `a_memo_with_only_a_setup_contributes_nothing_on_a_trend_reading`, `the_price_structure_channel_votes_once_on_the_chosen_reading`, `the_setup_reading_is_symmetric_between_the_sides`.

Add one test to cover the setup key's sign handling, which they used to cover:

```rust
/// The setup key is read as a sign, not a value, exactly like funding.
#[test]
fn the_setup_sign_uses_the_sign_not_the_value() {
    let memos = [memo("price-structure", &[("setup", 0.5)])];
    let report = evidence_report("BTCUSDT", &memos);
    assert_eq!(report.agreements(Side::Long), 1);
}

/// A setup of zero contributes nothing.
#[test]
fn a_neutral_setup_contributes_nothing() {
    let memos = [memo("price-structure", &[("setup", 0.0)])];
    let report = evidence_report("BTCUSDT", &memos);
    assert_eq!(report.long_votes, Vec::<&str>::new());
    assert_eq!(report.short_votes, Vec::<&str>::new());
}
```

- [ ] **Step 5: Run the tests to verify they pass**

Run: `nice -n 19 cargo test --jobs 8 --test sizing`

Expected: PASS.

- [ ] **Step 6: Run the full test suite to see what else breaks**

Run: `nice -n 19 cargo test --jobs 8 2>&1 | grep -E "^error(\[|:)|--> |test result" | head -40`

Expected: FAIL to compile in `tests/loop.rs` only, because it is the only test file that used the removed API. `tests/gate.rs` has no worker service and never touched the quorum, so it is unaffected. Task 2 fixes `tests/loop.rs`.

- [ ] **Step 7: Commit**

```bash
git add src/agent/sizing.rs tests/sizing.rs
git commit -m "fix(agent): the quorum counts agreeing channels, not their sum"
```

---

### Task 2: The gate reads the count

**Files:**
- Modify: `src/agent/loop.rs` (the gate at lines 643-718, the import at line 18, the `REVERSION_THRESHOLD` const at line 1754)
- Test: `tests/loop.rs`

**Interfaces:**
- Consumes: `sizing::evidence_report(coin, memos) -> EvidenceReport` (Task 1), `sizing::verdict(report, side) -> Verdict` (Task 1), `sizing::clamped_size(size, agreements) -> Decimal` (Task 1), `EvidenceReport::agreements(side) -> usize` (Task 1).
- Produces: the gate's journal line for a too-weak refusal becomes `"evidence veto: fewer than two channels agree"`; the opposing-side refusal becomes `"evidence veto: the channels oppose the side"`.

- [ ] **Step 1: Write the failing test**

In `tests/loop.rs`, add. The file's helpers are: `build(memory, maker, exec, enabled) -> QueenLoop`, `open(size) -> QueenIntent` (a BTCUSDT **long** open with a stop at 90), `RecordingExec` (records `orders`), `StubVenue`, and `StubVenue`'s `position_qty`/`position_side`. A worker service is attached with `.with_workers(Arc::new(...))`.

Add a worker service that returns the two agreeing channels and one opposing one:

```rust
/// price-structure supports a long (a rising trend), positioning supports a
/// long (negative funding favours longs), and the flow channel is bearish —
/// news_sentiment is signed directly, so -1 is bearish and supports a SHORT,
/// which is what opposes this long. Two channels agree, one opposes.
struct TwoAgreeOneOpposes;

#[async_trait]
impl autobees::agent::workers::WorkerService for TwoAgreeOneOpposes {
    async fn spawn(
        &self,
        spec: autobees::agent::workers::WorkerSpec,
        _ctx: &ToolCtx<'_>,
    ) -> autobees::agent::workers::WorkerMemo {
        let numbers = match spec.name.as_str() {
            "price-structure" => std::collections::HashMap::from([("trend".to_string(), 1.0)]),
            // funding -1 (raw) inverts to +1, which favours longs.
            "positioning" => std::collections::HashMap::from([
                ("funding_sign".to_string(), -1.0),
                ("oi_delta_sign".to_string(), 0.0),
            ]),
            _ => std::collections::HashMap::from([("news_sentiment".to_string(), -1.0)]),
        };
        autobees::agent::workers::WorkerMemo {
            name: spec.name,
            findings: "stub".into(),
            numbers,
            confidence: 0.8,
            coin: spec.coin,
            ..Default::default()
        }
    }
}
```

and the test:

```rust
/// Two channels agreeing and one opposing must NOT be refused. This is the
/// defect being fixed: under the signed sum the opposing channel destroyed
/// one agreeing channel and the trade was refused as too weak.
#[tokio::test]
async fn two_agreeing_channels_and_one_opposing_still_open() {
    let memory = Arc::new(Memory::in_memory().unwrap());
    let exec = Arc::new(RecordingExec {
        orders: Mutex::new(Vec::new()),
        decisions_at_call: Mutex::new(Vec::new()),
        memory: memory.clone(),
        price: Decimal::from(100),
    });
    let queen = build(
        memory.clone(),
        Box::new(FakeMaker(QueenDecision {
            actions: vec![open(50)],
            rationale: "open".into(),
        })),
        exec.clone(),
        true,
    )
    .with_workers(Arc::new(TwoAgreeOneOpposes));

    queen.cycle(&StubVenue, Decimal::from(1_000)).await;

    assert_eq!(
        exec.orders.lock().unwrap().len(),
        1,
        "the trade must be placed"
    );
    let log = memory.recent_journal(20, None).unwrap();
    assert!(
        !log.iter().any(|e| e.text.contains("evidence veto")),
        "the quorum must not veto a coin with two agreeing channels"
    );
}
```

- [ ] **Step 2: Run the test to verify it fails**

Run: `nice -n 19 cargo test --jobs 8 --test loop two_agreeing_channels_and_one_opposing_still_open`

Expected: FAIL — the trade is refused with "no channel agreement" because the signed sum is 0.

- [ ] **Step 3: Change the gate in `src/agent/loop.rs`**

Replace the reading block at lines 649-664 with a call to the side-aware report. The judge no longer arbitrates the reading:

```rust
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
                        let report = sizing::evidence_report(&coin, &memos);
```

Replace the `verdict` match at lines 690-712 with the new refusal texts:

```rust
                        match sizing::verdict(&report, intent.side.unwrap_or(Side::Long)) {
                            sizing::Verdict::Allow => {}
                            sizing::Verdict::OpposesSide => {
                                self.record_code_veto(
                                    &coin,
                                    "evidence veto: the channels oppose the side",
                                    decision_id,
                                );
                                continue;
                            }
                            sizing::Verdict::TooWeak => {
                                self.record_code_veto(
                                    &coin,
                                    "evidence veto: fewer than two channels agree",
                                    decision_id,
                                );
                                continue;
                            }
                        }
                        if let Some(size) = intent.size_usd {
                            intent.size_usd = Some(sizing::clamped_size(
                                size,
                                report.agreements(intent.side.unwrap_or(Side::Long)),
                            ));
                        }
```

- [ ] **Step 4: Remove the judge import and the reversion threshold**

In `src/agent/loop.rs` line 18, change:

```rust
use crate::agent::perception::{Judge, perceive};
```

Delete the `REVERSION_THRESHOLD` const (line 1754) and its doc comment.

Run: `grep -rn "REVERSION_THRESHOLD\|reversion_probability" src/ tests/`

Expected: only `src/agent/perception.rs` still defines them. Task 3 removes those.

- [ ] **Step 5: Fix the `tests/loop.rs` tests that used the old API or assert the old behaviour**

Run: `nice -n 19 cargo test --jobs 8 --test loop 2>&1 | grep -E "^error(\[|:)|--> |FAILED|panicked" | head -40`

Two kinds of failure appear. The first is a compile error from the removed API. The second is a **behaviour change that is the point of the plan** — three tests assert the OLD rule and must be rewritten to assert the NEW one. Every one of them is listed here with its replacement, so the implementer does not have to guess which assertion was wrong.

**Compile errors** — rewrite to the count API (the same mapping as Task 1 Step 4). The `missing_worker_refuses_open_for_lack_of_evidence` test's intent survives; only the journal text it asserts changes from `"no channel agreement"` to `"fewer than two channels agree"`.

**Behaviour changes.** These three tests use `OversoldWithDowntrendWorkers`, whose price-structure memo reports `trend = -1, setup = +1` — an oversold coin in a downtrend, with negative funding (inverted to +1) and positive news. Under the OLD rule the price-structure channel was read on the TREND key only, so it voted `-1` and the trade was refused. Under the NEW rule the same channel supports the long on its SETUP reading, so the long has three agreeing channels and is ALLOWED at full size. That is precisely the defect this plan fixes, and it is the case the 2026-10-20 setup-reading plan was written to unlock.

`a_reversion_judge_error_falls_back_to_the_trend_reading` (line 1281) asserts the trade is refused. **DELETE it** and replace it with the test that now matters — that the gate does not consult the judge at all, so a judge error cannot change the outcome:

```rust
/// The gate does not consult the judge, so a judge error cannot change the
/// outcome. The price structure supports the long on its setup reading, so
/// the trade stands whatever the judge says.
#[tokio::test]
async fn a_failing_judge_does_not_change_the_verdict() {
    let memory = Arc::new(Memory::in_memory().unwrap());
    let exec = Arc::new(RecordingExec {
        orders: Mutex::new(Vec::new()),
        decisions_at_call: Mutex::new(Vec::new()),
        memory: memory.clone(),
        price: Decimal::from(100),
    });
    let queen = build(
        memory.clone(),
        Box::new(FakeMaker(QueenDecision {
            actions: vec![open(100)],
            rationale: "oversold".into(),
        })),
        exec.clone(),
        true,
    )
    .with_workers(Arc::new(OversoldWithDowntrendWorkers))
    .with_judge(Arc::new(failing_judge()));

    queen.cycle(&StubVenue, Decimal::from(1_000)).await;

    let orders = exec.orders.lock().unwrap();
    assert_eq!(orders.len(), 1, "a failed judge must not cost the trade");
    assert_eq!(orders[0].notional, Decimal::from(100));
}
```

`a_trend_long_on_the_same_evidence_is_refused` (line 1448) asserts a long is refused on the same evidence. **DELETE it**: under the new rule the two readings are complementary, so "the same evidence" no longer has one reading. It is replaced by the two-sided test below, which pins what the new rule actually says.

`the_reversion_threshold_is_inclusive_at_exactly_one_half` (line 1315) and `a_trade_with_no_thesis_falls_back_to_the_trend_reading` (line 1377) test the reading threshold. **DELETE both** — the threshold is gone with the reading.

`a_reversion_long_is_scored_on_the_setup_reading` (line 1412) asserts the trade happens at notional 100. It **still passes** unchanged, and it should be kept: it is the case the plan is for.

`a_refusal_records_the_reading_that_was_scored` (line 1480) asserts the refusal text names the reading. The reading no longer exists, so **DELETE it** and replace it with a test that the refusal names the count:

```rust
/// A refusal must say how many channels agreed, so it can be audited later.
#[tokio::test]
async fn a_refusal_names_the_channel_agreement() {
    let memory = Arc::new(Memory::in_memory().unwrap());
    let exec = Arc::new(RecordingExec {
        orders: Mutex::new(Vec::new()),
        decisions_at_call: Mutex::new(Vec::new()),
        memory: memory.clone(),
        price: Decimal::from(100),
    });
    let queen = build(
        memory.clone(),
        Box::new(FakeMaker(QueenDecision {
            actions: vec![open(50)],
            rationale: "open".into(),
        })),
        exec.clone(),
        true,
    )
    .with_workers(Arc::new(NeutralWorkers));

    queen.cycle(&StubVenue, Decimal::from(1_000)).await;

    let log = memory.recent_journal(20, None).unwrap();
    let refusal = log
        .iter()
        .find(|e| e.text.contains("evidence veto"))
        .expect("the refusal must be journalled");
    assert!(
        refusal.text.contains("two channels"),
        "the refusal must name what it wanted: {}",
        refusal.text
    );
}
```

Add the test that pins the new rule's central property, that the two readings are complementary:

```rust
/// A coin that is falling AND washed out supports a long on its setup
/// reading. Under the old rule the price structure was read on the trend
/// key alone, so this trade was refused; under the new rule it is allowed.
#[tokio::test]
async fn an_oversold_coin_in_a_downtrend_supports_the_long() {
    let memory = Arc::new(Memory::in_memory().unwrap());
    let exec = Arc::new(RecordingExec {
        orders: Mutex::new(Vec::new()),
        decisions_at_call: Mutex::new(Vec::new()),
        memory: memory.clone(),
        price: Decimal::from(100),
    });
    let queen = build(
        memory.clone(),
        Box::new(FakeMaker(QueenDecision {
            actions: vec![open(100)],
            rationale: "oversold, shorts crowded".into(),
        })),
        exec.clone(),
        true,
    )
    .with_workers(Arc::new(OversoldWithDowntrendWorkers));

    queen.cycle(&StubVenue, Decimal::from(1_000)).await;

    let orders = exec.orders.lock().unwrap();
    assert_eq!(
        orders.len(),
        1,
        "an oversold coin in a downtrend must support the long"
    );
    // price-structure (setup +1), positioning (funding -1 -> +1) and flow
    // (+1) all support the long: three channels, so the Queen's full size.
    assert_eq!(orders[0].notional, Decimal::from(100));
}
```

**Note on `a_conflicted_quorum_still_trades` and `a_genuinely_conflicted_quorum_that_nets_toward_the_side_trades`:** both keep passing unchanged, with the same notional of 50. The first has `ps +1` and `pos +1` (two agreeing, so half size); the second has `ps +1` and `flow +1` with the positioning channel's keys cancelling (two agreeing, so half size). The old rule gave them a score of 2; the new rule gives them a count of 2. Same size, same outcome.

**Note on the tests that need no change at all:** `a_conflicted_quorum_that_nets_against_the_side_is_refused` (a short on the same evidence: one channel supports the short, so it is refused), `neutral_evidence_vetoes_open` (no channel voted), `missing_worker_refuses_open_for_lack_of_evidence` (no channel spoke), `close_executes_under_neutral_evidence` (a close is never gated), and `the_judge_does_not_rewrite_the_queens_edge_class` (no worker service, so the quorum does not apply) all keep passing as written.

**Delete the now-unused `reversion_judge` helper** (line 1226). After the deletions above, no test calls it, and Rust's `dead_code` warning is an error under `clippy -- -D warnings`. The `failing_judge` helper (line 1234) IS still used — by the replacement test in this step and by Task 3's test — so keep it. Run `grep -n "reversion_judge" tests/loop.rs` after the edits and confirm no call sites remain before deleting the function.

**Note on `tests/memory.rs`:** it inserts the old text `'evidence veto: no channel agreement'` as a LEGACY fixture to prove the `LIKE 'evidence veto:%'` migration reclassifies it. That migration still matches the new texts, so this file needs no change and is not in the plan's edit list.

- [ ] **Step 6: Run the full test suite**

Run: `nice -n 19 cargo test --jobs 8`

Expected: PASS.

- [ ] **Step 7: Run clippy and fmt**

Run: `nice -n 19 cargo clippy --jobs 8 --all-targets -- -D warnings && nice -n 19 cargo fmt --check`

Expected: no output, exit 0.

- [ ] **Step 8: Commit**

```bash
git add src/agent/loop.rs tests/loop.rs
git commit -m "fix(agent): the gate counts the channels that agree with the side"
```

---

### Task 3: The reversion Noul leaves the gate

**Files:**
- Modify: `src/agent/perception.rs` (delete `REVERSION_QUESTION` at line 53 and `reversion_probability` at line 59)
- Test: `tests/loop.rs` (the gate test lives here, not in `tests/gate.rs` — that file has no worker service and only exercises the perception gate)

**Interfaces:**
- Consumes: the `Judge` trait (existing) — unchanged by this task.
- Produces: `perception.rs` no longer exports `REVERSION_QUESTION` or `reversion_probability`. The `Judge` trait, `perceive`, `judge_news`, `HttpJudge` and `FakeJudge` are unchanged — the judge still reads the news direction and the perception gate.

- [ ] **Step 1: Write the test**

The proof that the gate no longer consults the judge is that the trade's outcome does not change when the judge fails. `tests/loop.rs` already has a `failing_judge()` helper (line 1234) that errors on every call, and `OversoldWithDowntrendWorkers` (line 1243) whose price-structure memo is `trend = -1, setup = +1` — an oversold coin in a downtrend, with negative funding (inverted to +1) and positive news.

In `tests/loop.rs`, add:

```rust
/// The gate does not consult the judge, so a judge error cannot change the
/// outcome. The price structure supports the long on its setup reading, so
/// the trade stands whatever the judge says.
#[tokio::test]
async fn a_failing_judge_does_not_change_the_verdict() {
    let memory = Arc::new(Memory::in_memory().unwrap());
    let exec = Arc::new(RecordingExec {
        orders: Mutex::new(Vec::new()),
        decisions_at_call: Mutex::new(Vec::new()),
        memory: memory.clone(),
        price: Decimal::from(100),
    });
    let queen = build(
        memory.clone(),
        Box::new(FakeMaker(QueenDecision {
            actions: vec![open(100)],
            rationale: "oversold".into(),
        })),
        exec.clone(),
        true,
    )
    .with_workers(Arc::new(OversoldWithDowntrendWorkers))
    .with_judge(Arc::new(failing_judge()));

    queen.cycle(&StubVenue, Decimal::from(1_000)).await;

    let orders = exec.orders.lock().unwrap();
    assert_eq!(orders.len(), 1, "a failed judge must not cost the trade");
    assert_eq!(orders[0].notional, Decimal::from(100));
}
```

**This test is added in Task 2 Step 5, not here** — Task 2 removes the judge's call from the gate, and this test proves it. Task 3 only deletes the now-dead `reversion_probability` helper. Do not add a second copy of this test.

- [ ] **Step 2: Run the test that Task 2 added**

Run: `nice -n 19 cargo test --jobs 8 --test loop a_failing_judge_does_not_change_the_verdict`

Expected: PASS, because Task 2 already removed the judge call from the gate. **If it FAILS, the gate still consults the judge** — find the call site and fix it before continuing. A FAIL here means Task 2 is incomplete.

- [ ] **Step 3: Delete the dead code**

In `src/agent/perception.rs`, delete the `REVERSION_QUESTION` const and the `reversion_probability` function, with their doc comments.

Run: `grep -rn "reversion_probability\|REVERSION_QUESTION" src/ tests/`

Expected: no output. If `tests/loop.rs` still references them, delete those references — the reversion Noul has no remaining caller.

- [ ] **Step 4: Run the full test suite**

Run: `nice -n 19 cargo test --jobs 8`

Expected: PASS.

- [ ] **Step 5: Run clippy and fmt**

Run: `nice -n 19 cargo clippy --jobs 8 --all-targets -- -D warnings && nice -n 19 cargo fmt --check`

Expected: no output, exit 0.

- [ ] **Step 6: Commit**

```bash
git add src/agent/perception.rs tests/loop.rs
git commit -m "refactor(agent): the reversion judgement leaves the gate"
```

---

### Task 4: An opposing open on a held coin is refused

**Files:**
- Modify: `src/agent/validate.rs` (the `physical_validate` function at line 141)
- Test: `tests/validate_physical.rs`

**Interfaces:**
- Consumes: `VenueView` (existing) — `position_qty` and `position_side` are already on the trait and already implemented by `BinanceVenue`, `LedgerVenue` and the test stubs.
- Produces: `physical_validate` returns `Err(RejectReason::OpposingSide)` for an `Open` or `Add` on a coin that is already held on the other side. `RejectReason` gains one variant.

- [ ] **Step 1: Write the failing test**

In `tests/validate_physical.rs`, add. The file's `StubVenue` has fields `exists`, `bracket_max`, `position`, `side` and `mark`, and its `position_side` returns `Some(self.side)` only when `position > 0`; its margin stub is `StubMargin(Decimal)`. The existing `intent(...)` helper always builds a `Side::Long`, so this test builds the intent by hand:

```rust
/// Opening the opposite side of a coin already held is refused. A same-size
/// opposing open FLIPS the position and clears its stop and take-profit, so
/// the position would close without the Queen asking and without any
/// protection.
#[test]
fn an_opposing_open_on_a_held_coin_is_refused() {
    let mut opposing = intent(Action::Open, Decimal::from(100), 5.0);
    opposing.side = Some(Side::Short);

    let err = physical_validate(
        opposing,
        &venue(),
        0,
        10,
        &StubMargin(Decimal::from(1000)),
    )
    .expect_err("an opposing open must be refused");
    assert_eq!(err, RejectReason::OpposingSide);
}

/// The same coin on the SAME side is still allowed: an ADD to a long is a
/// legitimate increase in risk, not a flip.
#[test]
fn an_add_on_the_same_side_of_a_held_coin_is_allowed() {
    let err = physical_validate(
        intent(Action::Add, Decimal::from(100), 5.0),
        &venue(),
        0,
        10,
        &StubMargin(Decimal::from(1000)),
    );
    assert!(err.is_ok(), "adding to a long must stay allowed");
}
```

Read `tests/validate_physical.rs` first and copy the exact `physical_validate` argument order from the nearest test — the file's existing calls are `physical_validate(intent, &venue(), open_count, max_positions, &StubMargin(...))`.

- [ ] **Step 2: Run the test to verify it fails**

Run: `nice -n 19 cargo test --jobs 8 --test validate_physical an_opposing_open_on_a_held_coin_is_refused`

Expected: FAIL — either `RejectReason::OpposingSide` does not exist, or the open is accepted.

- [ ] **Step 3: Add the rejection**

In `src/agent/validate.rs`, add a variant to the `RejectReason` enum (line 115) and a code for it in the `code()` method (line 126):

```rust
    /// The coin is already held on the other side. Opening it the other way
    /// would flip the position and clear its protection.
    OpposingSide,
```

```rust
            Self::OpposingSide => "opposing_side",
```

`RejectReason` has no message renderer — only `code()` — so the new variant needs no other arm. Check whether any other file matches on `RejectReason` exhaustively and needs the new arm:

Run: `grep -rn "RejectReason::" src/ tests/ | grep -v "src/agent/validate.rs"`

Expected: any exhaustive `match` over `RejectReason` outside `validate.rs` must gain the new arm, or the build fails with a non-exhaustive-match error.

In `physical_validate`, inside the `Action::Open | Action::Add` branch, after the symbol check, add:

```rust
        // A coin already held on the other side cannot be opened the other
        // way. A same-size opposing open FLIPS the position and clears its
        // stop and take-profit: the position closes without the Queen
        // asking and without any protection. To turn a long into a short the
        // Queen must close and then open, in two actions.
        //
        // The venue is the only place that knows which way the book is held.
        // `position_side` is None for a coin that is not held, so the guard
        // fires only for a coin that is genuinely held on the other side.
        if venue.position_qty(&coin) > Decimal::ZERO {
            if let Some(side) = venue.position_side(&coin) {
                if intent.side.is_some_and(|wanted| wanted != side) {
                    return Err(RejectReason::OpposingSide);
                }
            }
        }
```

**Why the `position_qty` check matters:** `tests/loop.rs`'s `StubVenue` reports `position_qty` 10 and `position_side` `Some(Side::Long)` for EVERY coin, including coins that are not held. Without the quantity check, that stub would make every short open look like an opposing open. The check is also correct in production: `LedgerVenue` (in `src/agent/loop.rs`) returns `None` from `position_side` and `ZERO` from `position_qty` for a coin that is not held, and `BinanceVenue` reports the venue's real position.

**Note:** `tests/validate_physical.rs`'s `StubVenue` returns `Some(self.side)` only when `position > 0`, so its `venue()` helper reports a held long — which is exactly the case the new test needs.

- [ ] **Step 4: Run the tests to verify they pass**

Run: `nice -n 19 cargo test --jobs 8 --test validate_physical`

Expected: PASS. If an existing test opened the opposite side of a held coin and expected it to succeed, that test was asserting the hazard — update it to expect `RejectReason::OpposingSide`.

- [ ] **Step 5: Run the full test suite**

Run: `nice -n 19 cargo test --jobs 8`

Expected: PASS.

- [ ] **Step 6: Run clippy and fmt**

Run: `nice -n 19 cargo clippy --jobs 8 --all-targets -- -D warnings && nice -n 19 cargo fmt --check`

Expected: no output, exit 0.

- [ ] **Step 7: Commit**

```bash
git add src/agent/validate.rs tests/validate_physical.rs
git commit -m "fix(agent): an opposing open on a held coin is refused"
```

---

### Task 5: The Queen's prompt states the rule the code implements

**Files:**
- Modify: `src/agent/runtime.rs` (the `SYSTEM` const at line 157)
- Test: `src/agent/runtime.rs`'s own `mod tests` (the `system_prompt_mentions_workers` test is at line 433)

**Interfaces:**
- Consumes: nothing new.
- Produces: the `SYSTEM` prompt gains a paragraph stating the quorum rule. The prompt is a `const &str`; no signature changes.

- [ ] **Step 1: Write the failing test**

In `src/agent/runtime.rs`'s `mod tests`, beside `system_prompt_mentions_workers` (line 433), add:

```rust
    #[test]
    fn the_system_prompt_states_the_quorum_rule() {
        assert!(SYSTEM.contains("two of the three evidence channels"));
        assert!(SYSTEM.contains("price structure"), "the prompt must name the price structure's two readings");
    }
```

- [ ] **Step 2: Run the test to verify it fails**

Run: `nice -n 19 cargo test --jobs 8 --lib runtime`

Expected: FAIL — the prompt does not mention the quorum rule.

- [ ] **Step 3: Add the rule to the prompt**

In `src/agent/runtime.rs`, insert this paragraph into the `SYSTEM` const after the paragraph that ends `Never invent a declared edge. Size from account equity.`:

```
Open a new position only when at least two of the three evidence channels
support the same side. The channels are price structure, positioning and
news flow. The price structure supports a long when price is rising with
intact higher lows OR when price is washed out, oversold or capitulating; it
supports a short when price is falling with intact lower highs OR when price
is overbought or distributing. State which two channels agree, in your
thesis, and name the price structure's reading you are trading on. You may
not open a coin you already hold on the other side: close it first.
```

**Why this paragraph matters:** the Queen's holds say "two-channel agreement" in 30 of 45 cases, and the code refuses trades for want of it. The prompt must state the rule the code implements, or the Queen and the gate keep disagreeing about what "agreement" means.

- [ ] **Step 4: Run the test to verify it passes**

Run: `nice -n 19 cargo test --jobs 8 --lib runtime`

Expected: PASS.

- [ ] **Step 5: Run the full test suite**

Run: `nice -n 19 cargo test --jobs 8`

Expected: PASS.

- [ ] **Step 6: Commit**

```bash
git add src/agent/runtime.rs
git commit -m "feat(agent): the prompt states the quorum rule the code implements"
```

---

### Task 6: Restart the engine and watch a live cycle

**Files:**
- Modify: `docs/IMPLEMENTATION-STATUS.md` (the change log)
- Test: none — this task is verified against the running engine.

**Interfaces:**
- Consumes: the built image and the compose file.
- Produces: a running engine on the new build, and a change-log entry.

- [ ] **Step 1: Record the pre-change baseline**

The engine is currently DOWN: it received a shutdown signal at 2026-10-21T15:57:30Z and no container is up. Before rebuilding, record the baseline:

```bash
sqlite3 data/autobees.sqlite "SELECT COUNT(*) FROM decisions; SELECT COUNT(*) FROM queen_trades;"
```

Expected: 108 decisions, 4 trades. Write these numbers into `docs/IMPLEMENTATION-STATUS.md` under a new heading.

- [ ] **Step 2: Rebuild the image**

Run: `nice -n 19 docker compose build engine`

Expected: the image builds. Do not run `cargo build --release` by hand — the Dockerfile owns that.

- [ ] **Step 3: Start the engine**

Run: `docker compose up -d engine && docker compose ps`

Expected: the engine container is `Up` and healthy.

- [ ] **Step 4: Watch for the first decisions and the first trade**

Run, after the engine has run at least two cycles:

```bash
sqlite3 data/autobees.sqlite "SELECT id, ts, kind, coin, substr(text,1,140) FROM queen_journal WHERE id > 290 ORDER BY id;"
```

Expected: the new journal rows show the new refusal texts (`"fewer than two channels agree"`, `"the channels oppose the side"`) and, within a few cycles, at least one `thesis` row — a trade the quorum allowed.

**If no trade appears within 20 cycles, that is a finding, not a failure.** The funnel has five stages and the Queen proposes a trade in only 6% of cycles. Record where the cycle stopped: perception gate, Queen hold, or code veto. The live check for this plan is that the code vetoes say the new thing and that a trade appears when two channels genuinely agree.

- [ ] **Step 5: Confirm the size follows the count**

Run:

```bash
sqlite3 data/autobees.sqlite "SELECT id, ts, coin, edge_class, pnl FROM queen_trades ORDER BY id DESC LIMIT 5;"
cat data/fills/$(date -u +%Y%m%d).jsonl 2>/dev/null | tail -5
```

Expected: a new fill whose notional is the Queen's ask (three agreeing channels) or half of it (two agreeing channels) — the multiplier now follows the count. Under the old rule every fill was exactly half the ask.

- [ ] **Step 6: Update the change log**

In `docs/IMPLEMENTATION-STATUS.md`, add a section recording:

- the rule that changed (sum → count) and why (one opposing channel destroyed one agreeing channel; 46% of coin-cycles had a long's price-structure vote cancelled by the positioning vote);
- the reading that was removed (the reversion Noul) and the measured reason (the narrow per-side Noul pair agreed with the worker's own numbers on 14 of 19 cases, and answered `P(long) = 0.92` alongside `P(short) = 0.69` for the same BAT thesis, so a judge that arbitrates the reading adds noise, not signal);
- the pass rates before and after, on the fixed population of decisions 1..108 (175 coin-cycles, 350 coin-cycle-sides): long 29.1% → 33.1%, short 25.7% → 29.1%, the gap between the two sides narrowing from 21 points to 4, and no coin-cycle lost that the old rule allowed;
- the real proposals allowed (8 of 18 before, 8 of 18 after — the change is in the rule, not the proposal rate on this sample);
- the balanced-coin refusal and the opposing-open guard;
- the live result observed in Step 4 and Step 5, including the number of cycles it took.

- [ ] **Step 7: Commit**

```bash
git add docs/IMPLEMENTATION-STATUS.md
git commit -m "docs(agent): record the quorum agreement count"
```

---

## What this plan does not do

- **It does not fix the correlated-signal problem.** The count rule treats three channels that are really one fact as three agreements. "Oversold + negative funding + no bad news" is usually the same underlying fact seen three times. Fixing that needs a calibrated confluence judgement, not a count, and it is a separate plan with its own owner ruling on sizing.
- **It does not make the Queen propose more trades.** Her own bar is "two-channel agreement", and 12 of her 45 holds were hers, not the code's. The prompt in Task 5 aligns her wording with the code's rule; how often she finds an edge is a different question.
- **It does not make the engine much more active.** The measured gain is 13 more coin-cycles out of 175 (7 long, 6 short) and 8 of 18 real proposals allowed both before and after. The fix makes the rule correct and symmetric; it does not manufacture edges. If the goal is more trading, the lever is the Queen's own edge-finding and the perception gate, not the quorum's arithmetic.
- **It does not touch the perception gate.** It fired 38 times (31% of cycles) and skipped the cycle outright. That is a separate lever.
- **It does not change the funding sign convention, the `oi_delta_sign` behaviour, or the news channel's 64% abstention rate.** All three are real and all three are separate plans.
- **It does not add a judge to the gate.** The measurement says a judge there adds cost, a failure mode and noise. The judge stays where it earns its place: the perception gate and the news direction.
