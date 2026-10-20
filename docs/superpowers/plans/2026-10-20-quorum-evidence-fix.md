# Quorum Evidence Fix Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Make the quorum sizing gate able to allow a trade it currently blocks, by removing the side-independent conflict veto and by scoring the funding channel with a sign that means "favourable to longs" rather than the raw funding-rate sign.

**Architecture:** All arithmetic lives in `src/agent/sizing.rs`; the gate in `src/agent/loop.rs` only reads the report's verdict. The `EvidenceReport` gains a `verdict` field so the gate's three branches (unsensed / opposite-side / too-weak) are decided in one place and are individually testable without a running agent.

**Tech Stack:** Rust 2024, `rust_decimal`, `tokio`, `cargo test` (unit + integration under `tests/`).

**Spec:** `docs/superpowers/plans/2026-10-20-quorum-evidence-fix.md` (this document). The design decisions it encodes were made with the owner on 2026-10-20: (a) drop the hard conflict veto and let the score plus the side decide; (b) invert the funding sign in code, not in the LLM prompt.

## The bug being fixed

The engine ran live in paper mode on 2026-10-20. It produced three decisions and **zero trades**. Every one was refused with `"evidence veto: channels conflict"` — BATUSDT twice, XMRUSDT once — and the Queen had reasoned correctly each time.

The first decision, in full:

> *"No open positions; BAT shows the clearest microstructure edge—deeply negative funding forcing shorts to pay longs amid rising price and high open interest. Risk capped with a tight stop given overbought RSI."*

`open BATUSDT long $100 @ 3x, stop 0.190, target 0.215`.

Two independent defects, plus a third that made the first two worse:

1. **The conflict veto was side-independent.** `conflicts_with` returned `true` whenever any two channels pointed opposite ways, before it looked at the side at all. A coin the channels disagreed on could not be traded long *or* short. That is a paralysis rule, not a risk rule.
2. **The funding sign was inverted relative to the trade it justifies.** The positioning channel reports the sign of the *funding rate*, and the prompt says `1` for positive. But negative funding means shorts pay longs, which is bullish for a long. The Queen reasoned this correctly; the channel scored it backwards, so the very signal that justified the trade counted against it.
3. **The worker deadline was tighter than the model call it bounds.** `AGENT_WORKER_DEADLINE_MS` was 20 000 while `AGENT_DEEP_TIMEOUT_MS` was 45 000, so a worker was killed while its model was still legitimately answering. The result is a `missing` memo, which contributes no signal, which shrinks the score, which can push a coin below the quorum for want of a *reading* rather than for want of *agreement*. Four of the first twenty-four workers were lost this way; the XMRUSDT decision lost two of its three channels to it.

## Global Constraints

- **Never commit a secret.** `.env` is gitignored; no key or secret value may appear in any file, log, or commit message.
- **The Queen owns judgment; code owns mechanics.** Do not move a trading opinion into a tool or a prompt. The quorum is already a code-owned risk layer — this plan changes its arithmetic, not its existence.
- **`src/agent/sizing.rs` is the only place quorum arithmetic lives.** `src/agent/loop.rs` reads a verdict; it does not recompute a score.
- **The worker supplies numbers; the code does the arithmetic.** Do not ask the LLM to invert a sign. `sizing.rs` owns the inversion.
- **Edits are confined to** `src/agent/sizing.rs`, `src/agent/loop.rs`, `tests/sizing.rs`, `tests/loop.rs`, `docs/IMPLEMENTATION-STATUS.md`. Do not touch the channel prompts in `src/agent/channels.rs` — the worker keeps reporting the raw funding-rate sign.
- **Machine constraint: the host's CPU has a 55 °C limit and it overheated once already.** Run every cargo command as `nice -n 19` with `--jobs 2`, and never in a loop. Do not run `cargo build --release` or `cargo test --all-features`.
- **Commit style:** `fix(agent): ...` — short imperative subject, no footer, never the word "AGENTS".
- **Branch:** work on `main` (the owner has been committing and pushing to `main` directly for this project). Push only after the full suite passes.

---

## Review Focus

These are the input classes and failure modes this change touches but that no single task's tests exercise. Each line gets a test in the task that owns the code.

- **Funding at exactly zero.** A funding rate of `0.0` is neither positive nor negative; it must contribute `0` to the score, not `+1`. A worker that reports `funding_sign: 0` must not accidentally be read as "favourable to longs".
- **A worker reporting a non-integer funding sign.** The channel prompt asks for `-1`, `0`, or `1`, but an LLM may emit `0.5` or `-2`. The sign extraction must use the sign of the number, not its value, so a `0.5` behaves like `+1` and a `-2` like `-1`.
- **The funding inversion must not apply to a channel that did not report funding.** A memo carrying only `trend` and `news_sentiment` must be scored on those keys alone; a missing `funding_sign` key contributes nothing, not a default `+1`.
- **A coin with zero reported signals (all workers missing).** `covered` is false, `sensed` is true. The trade must not be vetoed as "unsensed" and must not be sized as if evidence existed. It must fall through to the Queen's own number under the existing uncovered-is-not-neutral rule.
- **A conflicted quorum whose net score still supports the side.** Two channels against one, net toward the trade's side: the trade is allowed, at the size the net score earns. This is the specific case the owner chose over the hard veto.
- **A conflicted quorum whose net score opposes the side.** The trade is refused, and the journal says so.
- **The two sides must behave symmetrically.** Every rule above must hold identically for long and short, or the system has a hidden long/short bias — the exact class of bug this project already suffered once.
- **A close and a trim must never be gated.** The quorum applies only to `Open` and `Add`. A position that must be exited is always exitable, whatever the evidence says.
- **A worker deadline that is shorter than the deep model timeout.** The bound must outlive the thing it bounds, or a missing memo is a timeout artefact dressed up as an absence of evidence. Task 4 pins this.
- **The compose default, the config default, and the template value must stay equal to each other.** A container that reads one value and a local run that reads another are two different systems wearing the same name. Task 4 Step 3 changes all three together, and the check in Task 5 Step 1 compares them.

---

## Task 1: Score the funding channel with a longs-favourable sign

**Files:**
- Modify: `src/agent/sizing.rs` (the `evidence_report` function, lines 33-61, and the `SIGNAL_KEYS` const at line 9)
- Test: `tests/sizing.rs`

**Interfaces:**
- Consumes: `WorkerMemo` (existing), `WorkerMemo.numbers: HashMap<String, f64>` (existing).
- Produces: `evidence_report(coin: &str, memos: &[WorkerMemo]) -> EvidenceReport` — unchanged signature. The `EvidenceReport.score` it returns now counts the funding signal with a longs-favourable sign. A new public helper `fn longs_favourable_funding_sign(raw: f64) -> i32` is added to `sizing.rs` and exported from the module for direct testing.

- [ ] **Step 1: Write the failing tests**

Append to `tests/sizing.rs`:

```rust
/// Negative funding means shorts pay longs. That is a bullish signal for a
/// long, so the quorum must score it as such: the worker reports the raw
/// sign of the funding rate, and the code does the inversion.
#[test]
fn negative_funding_scores_as_favourable_to_longs() {
    let memos = [memo("positioning", &[("funding_sign", -1.0)])];
    let report = evidence_report("BTCUSDT", &memos);
    assert_eq!(report.score, 1, "negative funding favours longs");
}

/// Positive funding means longs pay shorts: bearish for a long.
#[test]
fn positive_funding_scores_as_favourable_to_shorts() {
    let memos = [memo("positioning", &[("funding_sign", 1.0)])];
    let report = evidence_report("BTCUSDT", &memos);
    assert_eq!(report.score, -1, "positive funding favours shorts");
}

/// Funding at zero is neither. It must not be read as favourable to longs.
#[test]
fn zero_funding_contributes_nothing() {
    let memos = [memo("positioning", &[("funding_sign", 0.0)])];
    let report = evidence_report("BTCUSDT", &memos);
    assert_eq!(report.score, 0);
}

/// The inversion reads the SIGN of the reported number, not its value. An
/// LLM may emit 0.5 or -2; both must behave like +1 and -1.
#[test]
fn funding_sign_uses_the_sign_not_the_value() {
    assert_eq!(longs_favourable_funding_sign(0.5), 1);
    assert_eq!(longs_favourable_funding_sign(-2.0), -1);
    assert_eq!(longs_favourable_funding_sign(0.0), 0);
}

/// A memo with no funding key contributes nothing — it is not a default +1.
#[test]
fn a_memo_without_funding_contributes_nothing() {
    let memos = [memo("price-structure", &[("trend", 1.0)])];
    let report = evidence_report("BTCUSDT", &memos);
    assert_eq!(report.score, 1, "only the trend signal counts");
}
```

Change the import at the top of `tests/sizing.rs` to include the new helper:

```rust
use autobees::agent::sizing::{conflicts_with, evidence_report, longs_favourable_funding_sign};
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `nice -n 19 cargo test --jobs 2 --test sizing`
Expected: FAIL — `longs_favourable_funding_sign` does not exist (unresolved import), and the funding score assertions fail.

- [ ] **Step 3: Implement the inversion**

In `src/agent/sizing.rs`, replace the `SIGNAL_KEYS` const and the body of `evidence_report`:

```rust
/// The numeric keys a channel may report. Each is read as a sign, not a vote.
///
/// `funding_sign` is the one key whose raw sign is not a directional vote:
/// the worker reports the sign of the funding *rate*, and the code inverts
/// it. Negative funding means shorts pay longs, which favours longs.
const SIGNAL_KEYS: [&str; 4] = ["trend", "funding_sign", "oi_delta_sign", "news_sentiment"];

/// The key whose reported sign must be inverted before it joins the score.
const INVERTED_KEY: &str = "funding_sign";
```

and inside `evidence_report`, replace the signal-collection loop with:

```rust
    for memo in memos {
        if memo.coin != coin {
            continue;
        }
        sensed = true;
        for key in SIGNAL_KEYS {
            if let Some(value) = memo.numbers.get(key) {
                covered = true;
                let s = sign(*value);
                signals.push(if *key == INVERTED_KEY { -s } else { s });
            }
        }
    }
```

and add the helper, making it `pub`:

```rust
/// The directional sign of a reported funding rate, from the longs' point of
/// view.
///
/// Negative funding means shorts pay longs to hold, which favours longs.
/// Positive funding means longs pay shorts, which favours shorts. Zero is
/// neither. The worker reports the raw sign of the rate; the code owns the
/// inversion, because an LLM asked to do it will sometimes get it wrong.
pub fn longs_favourable_funding_sign(raw: f64) -> i32 {
    -sign(raw)
}
```

Use `longs_favourable_funding_sign` inside `evidence_report` in place of the inline `-s`, so the helper and the loop cannot drift apart:

```rust
                let s = if *key == INVERTED_KEY {
                    longs_favourable_funding_sign(*value)
                } else {
                    sign(*value)
                };
                signals.push(s);
```

- [ ] **Step 4: Run the tests to verify they pass**

Run: `nice -n 19 cargo test --jobs 2 --test sizing`
Expected: PASS, after updating the three pre-existing tests that assert the old, un-inverted behaviour. Their exact corrected values, with the inversion applied (`funding_sign: 1` → `-1`, `funding_sign: -1` → `+1`):

| Test | Old assertion | Corrected assertion |
|---|---|---|
| `score_sums_directional_keys` | `assert_eq!(report.score, 3)` | `assert_eq!(report.score, 1)` — trend +1, funding 1 → −1, oi +1 |
| `side_opposes_score` | `conflicts_with(&report, Side::Long)` is true | the net score is now +1, so a **short** is the side that conflicts; flip the two assertions |
| `bearish_evidence_supports_a_short` | `assert_eq!(report.score, -3)` | `assert_eq!(report.score, -1)` — trend −1, funding −1 → +1, oi −1 |

`side_opposes_score` and `bearish_evidence_supports_a_short` call `conflicts_with`, which Task 2 removes. In this task, update only their numeric expectations; Task 2 converts their `conflicts_with` calls to `verdict`.

`missing_memo_is_neutral` and `evidence_is_scoped_to_its_own_coin` carry no funding key and are unaffected — they must still pass unchanged. That is the check that the inversion did not leak into keys it must not touch.

- [ ] **Step 5: Commit**

```bash
git add src/agent/sizing.rs tests/sizing.rs
git commit -m "fix(agent): score funding as favourable to longs, not as its raw sign"
```

---

## Task 2: Replace the side-independent conflict veto with a verdict

**Files:**
- Modify: `src/agent/sizing.rs` (the `EvidenceReport` struct, `evidence_report`, and `conflicts_with`)
- Modify: `src/agent/loop.rs` (the gate block, lines 571-611)
- Test: `tests/sizing.rs`, `tests/loop.rs`

**Interfaces:**
- Consumes: `evidence_report` from Task 1 (same signature).
- Produces:
  - `pub enum Verdict { Allow, TooWeak, OpposesSide }` — new, in `sizing.rs`.
  - `pub fn verdict(report: &EvidenceReport, side: Side) -> Verdict` — new, in `sizing.rs`. This is the single place that decides whether a quorum permits new risk.
  - `EvidenceReport.conflicting` — kept, still reported, still tested, but **no longer used to veto**. It becomes informational: the score already encodes how much the channels disagreed.
  - `conflicts_with` — **removed**. It is replaced by `verdict`. `loop.rs` is its only caller; `tests/sizing.rs` asserts on it and those assertions move to `verdict`.
  - `loop.rs` calls `sizing::verdict(&report, side)` and branches on the three variants, journaling `"evidence veto: channels conflict"`, `"evidence veto: no channel agreement"`, and `"evidence veto: evidence opposes the side"` respectively.

- [ ] **Step 1: Write the failing tests**

Append to `tests/sizing.rs`:

```rust
use autobees::agent::sizing::Verdict;

/// A quorum whose channels disagree but whose net score supports the side is
/// allowed. The owner chose this over a hard veto: disagreement is already
/// priced into the score.
#[test]
fn a_conflicted_quorum_that_nets_toward_the_side_is_allowed() {
    let memos = [
        memo("price-structure", &[("trend", 1.0)]),
        memo("positioning", &[("funding_sign", -1.0)]), // inverted -> +1
        memo("flow", &[("news_sentiment", 0.0)]),
    ];
    let report = evidence_report("BTCUSDT", &memos);
    assert_eq!(report.score, 2);
    assert_eq!(verdict(&report, Side::Long), Verdict::Allow);
}

/// The same evidence against the trade's side is refused.
#[test]
fn a_quorum_whose_net_score_opposes_the_side_is_refused() {
    let memos = [
        memo("price-structure", &[("trend", 1.0)]),
        memo("positioning", &[("funding_sign", 1.0)]), // inverted -> -1
    ];
    let report = evidence_report("BTCUSDT", &memos);
    assert_eq!(report.score, 0);
    assert_eq!(verdict(&report, Side::Short), Verdict::OpposesSide);
}

/// One signal is not a quorum: no new risk.
#[test]
fn a_single_signal_is_too_weak() {
    let memos = [memo("price-structure", &[("trend", 1.0)])];
    let report = evidence_report("BTCUSDT", &memos);
    assert_eq!(verdict(&report, Side::Long), Verdict::TooWeak);
}

/// The rules are symmetric: what blocks a long blocks a short.
#[test]
fn the_verdict_is_symmetric_around_zero() {
    let bullish = [memo("price-structure", &[("trend", 1.0)])];
    let bearish = [memo("price-structure", &[("trend", -1.0)])];
    let up = evidence_report("BTCUSDT", &bullish);
    let down = evidence_report("BTCUSDT", &bearish);
    assert_eq!(verdict(&up, Side::Long), verdict(&down, Side::Short));
    assert_eq!(verdict(&up, Side::Short), verdict(&down, Side::Long));
}

/// A coin whose workers all failed has no evidence. It is not "unsensed"
/// and it is not a quorum: it must not be refused for having no evidence,
/// and it must not be sized as if it had some.
#[test]
fn an_uncovered_but_sensed_coin_is_neither_allow_nor_refuse() {
    let memos = [WorkerMemo {
        name: "positioning".into(),
        findings: "deadline".into(),
        numbers: Default::default(),
        confidence: 0.0,
        missing: true,
        coin: "BTCUSDT".into(),
        ..Default::default()
    }];
    let report = evidence_report("BTCUSDT", &memos);
    assert!(report.sensed);
    assert!(!report.covered);
    assert_eq!(verdict(&report, Side::Long), Verdict::Allow);
}
```

The last test pins the rule that the gate already implements: an uncovered coin is not vetoed, and the size is left alone. It is expressed as `Verdict::Allow` because the *quorum* has nothing to say about an uncovered coin; the unsensed check is a separate gate branch in `loop.rs` and stays there.

- [ ] **Step 2: Run the tests to verify they fail**

Run: `nice -n 19 cargo test --jobs 2 --test sizing`
Expected: FAIL — `Verdict` and `verdict` do not exist (unresolved import).

- [ ] **Step 3: Implement the verdict**

In `src/agent/sizing.rs`, add:

```rust
/// What the quorum makes of the evidence for a proposed side.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// The evidence supports the trade (or has nothing to say about it).
    Allow,
    /// The evidence is too thin to open new risk: fewer than two agreeing
    /// signals.
    TooWeak,
    /// The evidence points the other way.
    OpposesSide,
}
```

and the function, replacing `conflicts_with`:

```rust
/// What the quorum makes of the evidence for a proposed side.
///
/// The channels may disagree with each other; that disagreement is already
/// priced into the score, which falls as the channels cancel out. A hard
/// "the channels conflict" veto would refuse a trade in BOTH directions
/// whenever any two channels pointed opposite ways, which is a paralysis
/// rule rather than a risk rule.
///
/// So the score decides the direction and its magnitude decides the size:
///   - the net score opposing the side refuses the trade;
///   - fewer than two agreeing signals refuses the trade;
///   - otherwise the trade stands, sized by the score.
pub fn verdict(report: &EvidenceReport, side: Side) -> Verdict {
    if !report.covered {
        // No evidence is not evidence against. The caller decides what an
        // unsensed or uncovered coin means; the quorum has no opinion.
        return Verdict::Allow;
    }
    let direction = match side {
        Side::Long => 1,
        Side::Short => -1,
    };
    let net = report.score.signum();
    if net != 0 && net != direction {
        return Verdict::OpposesSide;
    }
    if size_multiplier(report.score).is_zero() {
        return Verdict::TooWeak;
    }
    Verdict::Allow
}
```

Update the `EvidenceReport` doc comment for `conflicting` to state that it is informational and no longer vetoes:

```rust
    /// True when two channels point in opposite directions. Informational
    /// only: the score already carries the disagreement, so this no longer
    /// vetoes a trade.
    pub conflicting: bool,
```

- [ ] **Step 4: Update the gate in `loop.rs`**

In `src/agent/loop.rs`, replace the `if report.covered { ... }` block (lines 584-609) with:

```rust
                    if report.covered {
                        match sizing::verdict(&report, intent.side.unwrap_or(Side::Long)) {
                            sizing::Verdict::Allow => {}
                            sizing::Verdict::OpposesSide => {
                                let _ = self.memory.append_journal(
                                    "hold",
                                    Some(&coin),
                                    "evidence veto: evidence opposes the side",
                                    "",
                                    decision_id,
                                );
                                continue;
                            }
                            sizing::Verdict::TooWeak => {
                                let _ = self.memory.append_journal(
                                    "hold",
                                    Some(&coin),
                                    "evidence veto: no channel agreement",
                                    "",
                                    decision_id,
                                );
                                continue;
                            }
                        }
                        let multiplier = sizing::size_multiplier(report.score);
                        if let Some(size) = intent.size_usd {
                            intent.size_usd = Some(sizing::clamped_size(size, report.score));
                        }
                    }
```

Delete the now-unused `let multiplier = ...` line's old form (the one that gated on `multiplier.is_zero()`), since `verdict` now reports `TooWeak` for that case.

- [ ] **Step 5: Update the tests that used `conflicts_with`**

In `tests/sizing.rs`, rewrite `side_opposes_score` and the `conflicts_with` assertions in `bearish_evidence_supports_a_short` to use `verdict`. Keep the tests' original intent — that a side opposing the score is refused — and express it as `assert_eq!(verdict(&report, Side::Long), Verdict::OpposesSide)`.

In `tests/sizing.rs`, rewrite `opposing_channels_conflict` to assert on `report.conflicting` only (it already does) and keep it as the record that the channels disagreed.

- [ ] **Step 6: Run the tests to verify they pass**

Run: `nice -n 19 cargo test --jobs 2 --test sizing`
Expected: PASS.

- [ ] **Step 7: Run the loop tests**

Run: `nice -n 19 cargo test --jobs 2 --test loop`
Expected: PASS. One pre-existing test asserts the old behaviour — `tests/loop.rs:823` checks that a hold was journalled with text containing `"evidence veto"`. That assertion still holds, since both refusal paths still journal an `"evidence veto: ..."` line. If a loop test fails because it expected a *conflict* veto specifically, update it to the new reason string.

- [ ] **Step 8: Commit**

```bash
git add src/agent/sizing.rs src/agent/loop.rs tests/sizing.rs tests/loop.rs
git commit -m "fix(agent): let the score and the side decide, instead of a conflict veto"
```

---

## Task 3: Prove the gate on a real conflicted quorum, end to end

**Files:**
- Test: `tests/loop.rs`

**Interfaces:**
- Consumes: `sizing::verdict` (Task 2), the gate in `loop.rs` (Task 2), the existing `build(...)` / `FakeMaker` / worker-service test doubles in `tests/loop.rs`.
- Produces: no new production code. This task locks the behaviour that the live run showed was broken.

- [ ] **Step 1: Write the failing test**

The live run on 2026-10-20 produced exactly this situation: the Queen wanted to open BATUSDT long, and the channels reported `trend: 1`, `funding_sign: -1` (raw), `oi_delta_sign: 0`, `news_sentiment: 0`. The engine refused it with `"evidence veto: channels conflict"`. After Task 1 and Task 2 this must be an allowed trade at half size.

Add to `tests/loop.rs`. The file already has every piece of the harness: `Memory::in_memory()`, `RecordingExec`, `build(...)`, `FakeMaker`, and the `open(size)` helper (which opens BTCUSDT long with `size_usd` and `stop_px: 90`).

The one detail that matters: **the worker double must set `coin: spec.coin` on the memo it returns.** `channels::collect` does not fill the coin in — only `BrainWorkerService` and `spawn_worker` do — so a double that omits it produces a memo that no coin's `evidence_report` will ever match, and the gate sees an unsensed coin. The existing `MissingWorkers` double already does this correctly (`coin: spec.coin`); `NeutralWorkers` does not, and does not need to, because it is only used to assert a veto.

Add a third double, alongside `NeutralWorkers` and `MissingWorkers`:

```rust
/// The channels disagree: one bullish, one bearish, one neutral. This is the
/// live BATUSDT case — the Queen was right about negative funding and the
/// engine refused the trade in both directions.
struct ConflictedWorkers;

#[async_trait]
impl autobees::agent::workers::WorkerService for ConflictedWorkers {
    async fn spawn(
        &self,
        spec: autobees::agent::workers::WorkerSpec,
        _ctx: &ToolCtx<'_>,
    ) -> autobees::agent::workers::WorkerMemo {
        let numbers = match spec.name.as_str() {
            "price-structure" => std::collections::HashMap::from([
                ("trend".to_string(), 1.0),
            ]),
            "positioning" => std::collections::HashMap::from([
                // The raw sign of a negative funding rate.
                ("funding_sign".to_string(), -1.0),
                ("oi_delta_sign".to_string(), 0.0),
            ]),
            _ => std::collections::HashMap::from([
                ("news_sentiment".to_string(), 0.0),
            ]),
        };
        autobees::agent::workers::WorkerMemo {
            name: spec.name,
            findings: "conflicted".into(),
            numbers,
            confidence: 0.8,
            coin: spec.coin,
            ..Default::default()
        }
    }
}
```

Then the test:

```rust
/// The live failure: the Queen opened BATUSDT long on negative funding
/// (shorts pay longs) with a rising price. The channels disagreed — one
/// bullish, one bearish — and the engine refused the trade in BOTH
/// directions. The disagreement is priced into the score, so the trade
/// stands at the size the net score earns.
#[tokio::test]
async fn a_conflicted_quorum_still_trades() {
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
            rationale: "open".into(),
        })),
        exec.clone(),
        true,
    )
    .with_workers(Arc::new(ConflictedWorkers));

    queen.cycle(&StubVenue, Decimal::from(1_000)).await;

    let orders = exec.orders.lock().unwrap();
    assert_eq!(orders.len(), 1, "a conflicted quorum must still trade");
    assert!(!orders[0].reduce_only, "this is an open, not a reduction");
    // trend +1, negative funding (inverted) +1, oi 0, news 0 -> score 2,
    // which earns half of the Queen's 100.
    assert_eq!(orders[0].notional, Decimal::from(50));
}
```

Check the `RecordingExec` field name for the order's notional before writing the last assertion — if the recorded order exposes the size under a different name, use that name. The value asserted must be `50`: the score is 2, and `clamped_size(100, 2)` is `50`.

Note that `open(100)` sets `stop_px: 90` and `leverage: 1.0`, so the order goes out as an ordinary open. The `StubVenue` must accept BTCUSDT — the existing tests already use it with `open(50)`, so it does.

- [ ] **Step 2: Run the test to verify it fails**

Run: `nice -n 19 cargo test --jobs 2 --test loop conflicted_quorum`
Expected: FAIL — the order count is 0 under the old rule (this test is written against the corrected behaviour, so it must fail before Task 1 and Task 2 land, and pass after). If you are implementing the tasks in order, run it after Task 2 and confirm it passes; if you are running it first, confirm it fails with "close is never clamped"-style assertion, i.e. no order was placed.

- [ ] **Step 3: Implement the minimal change**

No production change is expected. If the test cannot express the scenario with the existing doubles, the smallest acceptable addition is a new test-only worker-service double in `tests/loop.rs` that returns the three metrics above for a named coin. Do not change production code to make this test pass.

- [ ] **Step 4: Run the test to verify it passes**

Run: `nice -n 19 cargo test --jobs 2 --test loop`
Expected: PASS, and the whole `tests/loop.rs` file passes.

- [ ] **Step 5: Commit**

```bash
git add tests/loop.rs
git commit -m "test(agent): a conflicted quorum still trades, at the size the score earns"
```

---

## Task 4: Give a worker deadline that outlives the model call it waits on

**Files:**
- Modify: `src/config.rs` (the `agent_worker_deadline_ms` default, line 174)
- Modify: `docker-compose.yml` (the `AGENT_WORKER_DEADLINE_MS` default)
- Modify: `.env.example` (`AGENT_WORKER_DEADLINE_MS`)
- Test: `tests/workers.rs` (or `tests/channels.rs` if that is where the worker pool is covered — check which file already tests `spawn_worker`)

**Interfaces:**
- Consumes: `Config.agent_worker_deadline_ms` (existing), `Config.agent_deep_timeout_ms` (existing, currently 45 000).
- Produces: a worker deadline that is strictly longer than the deep model's own timeout, so a worker is never cut off while the model is still legitimately answering.

**Why this is in the same plan:** the live run had a third, independent cause of blocked trades. Of 24 workers, 4 returned `missing` — 2 price-structure, 1 positioning, 1 self-review. The cause is a timeout, not a rule: `AGENT_WORKER_DEADLINE_MS` is 20 000, while `AGENT_DEEP_TIMEOUT_MS` is 45 000. A worker whose model call is still within its own allowed window is killed by the worker's deadline first. The result is a `missing` memo, which contributes no signal, which shrinks the score, which can push a coin below the quorum. The XMRUSDT decision lost 2 of its 3 channels this way.

The deadline is not the bug — bounding a worker is correct. The bug is that the bound is *tighter than the thing it bounds*.

- [ ] **Step 1: Write the failing test**

`Config::from_env()` succeeds with the shipped defaults when the environment is clean (the existing tests `tests/parity.rs` and `tests/live_switch.rs` already rely on that), and `Config` exposes both fields publicly. Add to `tests/workers.rs` (the file that already covers `spawn_worker`; `tests/tools.rs` also references it):

```rust
/// The worker deadline must outlive the deep model's own timeout. A worker
/// that is cut off while its model call is still within its allowed window
/// returns a missing memo, and a missing memo is a silent hole in the
/// evidence: the channel contributes no signal, the score shrinks, and a
/// coin can fall below the quorum for want of a reading rather than for
/// want of agreement.
#[test]
fn the_worker_deadline_outlives_the_deep_model_timeout() {
    let cfg = autobees::config::Config::from_env().expect("config from the environment");
    assert!(
        cfg.agent_worker_deadline_ms > cfg.deep_timeout_ms,
        "worker deadline {}ms must exceed the deep model timeout {}ms, \
         or a worker is killed while its model is still answering",
        cfg.agent_worker_deadline_ms,
        cfg.deep_timeout_ms
    );
}
```

This test reads the ambient environment, so it is only meaningful when `AGENT_WORKER_DEADLINE_MS` and `AGENT_DEEP_TIMEOUT_MS` are not exported in the shell running it. `cargo test` does not load `.env`, so a plain `cargo test` run sees the shipped defaults.

- [ ] **Step 2: Run the test to verify it fails**

Run: `nice -n 19 cargo test --jobs 2 worker_deadline`
Expected: FAIL — the shipped worker deadline (20 000) is not greater than the deep model timeout (45 000).

- [ ] **Step 3: Raise the worker deadline default**

In `src/config.rs`, change the default so the worker deadline outlives the model timeout with room to spare — the model timeout is 45 000, so a worker deadline of 60 000 leaves room for the call plus the judge's scoring pass that follows it:

```rust
            agent_worker_deadline_ms: parse_or("AGENT_WORKER_DEADLINE_MS", 60_000)?,
```

In `docker-compose.yml`, change the matching default:

```yaml
      AGENT_WORKER_DEADLINE_MS: ${AGENT_WORKER_DEADLINE_MS:-60000}
```

In `.env.example`, change the matching value:

```
AGENT_WORKER_DEADLINE_MS=60000
```

Keep the three values identical to each other, the way the compose file and the template are already aligned.

- [ ] **Step 4: Run the test to verify it passes**

Run: `nice -n 19 cargo test --jobs 2 worker_deadline`
Expected: PASS.

- [ ] **Step 5: Note the local `.env`**

The repository `.env` on this machine still carries `AGENT_WORKER_DEADLINE_MS=20000`, and `.env` overrides the compose default. It is gitignored, so it is not committed, but the running container will keep the old value until the local `.env` is updated or the container is started without it. Edit the local `.env` to `60000` before the live re-run in Task 5. Do not read or print any key or secret value from that file while doing so.

- [ ] **Step 6: Commit**

```bash
git add src/config.rs docker-compose.yml .env.example
git commit -m "fix(agent): give a worker deadline that outlives the model call it waits on"
```

---

## Task 5: Full verification, live re-run, and the change log

**Files:**
- Modify: `docs/IMPLEMENTATION-STATUS.md`

**Interfaces:**
- Consumes: everything from Tasks 1-3.
- Produces: the change-log entry and a verified running engine.

- [ ] **Step 1: Run the full suite**

Run: `nice -n 19 cargo test --jobs 2`
Expected: every test passes, 0 failures. Record the exact pass count.

- [ ] **Step 2: Run clippy**

Run: `nice -n 19 cargo clippy --jobs 2 --all-targets -- -D warnings`
Expected: clean, no output.

- [ ] **Step 3: Check the three config sources still agree**

Run the same comparison used when the compose file was wired:

```bash
python3 - <<'PYEOF'
import re
code = open('src/config.rs').read()
code_defaults = dict(re.findall(r'parse_or\("([A-Z_]+)",\s*([^)]+?)\)\?', code))
tpl = {}
for line in open('.env.example'):
    m = re.match(r'^([A-Z_]+)=(.*)$', line.strip())
    if m: tpl[m.group(1)] = m.group(2)
comp = {}
for line in open('docker-compose.yml'):
    m = re.match(r'\s+([A-Z_]+):\s*\$\{([A-Z_]+):-(.*)\}\s*$', line)
    if m: comp[m.group(1)] = m.group(3)
def norm(v):
    v = (v or '').strip().strip('"')
    try: return str(float(v))
    except: return v
bad = 0
for k, cv in sorted(comp.items()):
    tv = tpl.get(k)
    if tv is not None and norm(cv) != norm(tv):
        print(f"  DIVERGES {k}: compose={cv!r} template={tv!r}"); bad += 1
print(f"  {bad} divergences between compose and the template")
PYEOF
```

Expected: `0 divergences`. `AGENT_WORKER_DEADLINE_MS` must be `60000` in all three places — the config default, the compose default, and the template.

- [ ] **Step 4: Update the change log**

In `docs/IMPLEMENTATION-STATUS.md`, add a section under the existing "Re-audit on 2026-10-20, before the first run" heading, recording:

- The live symptom: three consecutive decisions, zero trades, all refused with `"evidence veto: channels conflict"` (BATUSDT twice, XMRUSDT once).
- The cause: the conflict veto was side-independent, so any two channels pointing opposite ways refused a trade in both directions; and the funding channel's raw sign scored negative funding as bearish, which is the opposite of what it means for a long.
- The third cause: the worker deadline (20 s) was shorter than the deep model timeout (45 s), so a worker was killed while its model was still answering; the resulting missing memo is a hole in the evidence, not an absence of disagreement.
- The fix: the funding sign is inverted in code, the quorum now returns a verdict (allow / too weak / opposes the side) instead of a hard conflict veto, and the worker deadline now outlives the model call it bounds.
- The new behaviour: a conflicted quorum whose net score supports the side trades at the size the score earns — a BATUSDT long on negative funding now runs at half size.

- [ ] **Step 5: Rebuild and restart the engine**

First update the local `.env` (gitignored, not committed) so the container picks up the new worker deadline: set `AGENT_WORKER_DEADLINE_MS=60000`. Do not read or print any key or secret value from that file.

Then run: `docker compose build engine && docker compose up -d`
Expected: the engine image rebuilds and all three containers come up healthy. The build is CPU-bound; run it alone, not in parallel with anything else, and confirm the host is not in thermal alarm first (`sensors | grep ALARM`).

- [ ] **Step 6: Watch one full cycle**

Run: `docker compose logs -f engine` and wait for a 15-minute candle close to fire a cycle. Then check the journal:

```bash
sqlite3 -column data/autobees.sqlite "SELECT id,kind,coin,substr(text,1,70) FROM queen_journal ORDER BY id DESC LIMIT 10;"
```

Expected: a `hold` line with `"evidence veto: channels conflict"` must no longer appear — that string no longer exists in the codebase. A hold with `"evidence veto: no channel agreement"` or `"evidence veto: evidence opposes the side"` is a legitimate refusal and is fine.

Also check the worker outcomes, which should show far fewer missing memos:

```bash
sqlite3 -column data/autobees.sqlite "SELECT outcome, COUNT(*) FROM queen_workers GROUP BY outcome;"
```

- [ ] **Step 7: Confirm a position exists**

Run: `curl -s http://localhost:8888/snapshot | python3 -c "import json,sys; d=json.load(sys.stdin); print(d['positions'], d['closed_trades'], d['last_thought'])"`

Expected: the engine opens at least one position on the next decision that passes the gate. A run with no positions after several decisions means the gate is still too strict — return to Task 2 and re-read `verdict`.

- [ ] **Step 8: Commit and push**

```bash
git add docs/IMPLEMENTATION-STATUS.md
git commit -m "docs(agent): record the quorum evidence fix"
git push origin main
```

Expected: push succeeds, `git status -sb` shows `main...origin/main` with no ahead/behind counts.
