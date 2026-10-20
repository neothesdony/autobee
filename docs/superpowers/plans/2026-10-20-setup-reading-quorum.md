# Setup-Reading Quorum Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Let the quorum judge a mean-reversion trade on the setup it depends on, and count one vote per channel, so a trade the Queen reasons correctly about is not refused by a channel reporting a different fact.

**Architecture:** Two independent defects keep the engine at zero trades. This plan fixes both.

**Defect 1 — the reading.** The price-structure channel reports one key, `trend`, meaning *direction* ("1 up, 0 flat, -1 down, judged from EMA20 slope, close vs EMA20, and recent higher or lower lows"). The Queen reads it as *setup*. For a mean-reversion trade those are opposites: an oversold coin making lower lows is a downtrend (the channel says −1) but a bullish setup (the Queen wants long). The channel will report BOTH readings — `trend` and a new `setup` — and the quorum will score the one that matches the trade.

**Choosing the reading is a judgment, so it goes to the judge — but as a dedicated binary question, not the 7-way edge taxonomy.** A Noul asking *"does this trade win if price reverts?"* returns a calibrated probability; the code thresholds it at 0.5 and picks the reading. The TypeSafe docs' confidence-gated-routing pattern is exactly this: the answer tells you what, the confidence tells you whether to act.

**Defect 2 — the vote.** The score sums four signal keys, but the keys are not four independent facts. `funding_sign` and `oi_delta_sign` come from ONE positioning worker, so that channel can vote twice. And a mean-reversion setup's three agreeing channels — washed out, crowded shorts, no bad news — are usually the *same underlying fact* seen three times. The score will count one vote per channel instead: the price-structure channel votes once (on the chosen reading), the positioning channel votes once, the flow channel votes once.

**Tech Stack:** Rust 2024, `rust_decimal`, `tokio`, `cargo test` (unit + integration under `tests/`).

**Spec:** This document is the spec. The design decisions it encodes were made with the owner on 2026-10-20:
(a) the price-structure channel reports a setup reading alongside its direction reading;
(b) the reading is chosen by a dedicated binary Noul over the trade's thesis, thresholded in code at 0.5;
(c) the quorum counts one vote per channel.

## The bug being fixed

The engine ran live in paper mode on 2026-10-20 and produced **ten decisions and zero trades**. After the quorum fix (commit `2766bca`) the refusal reasons changed to two new strings — `evidence veto: no channel agreement` and `evidence veto: evidence opposes the side` — both of which are correct verdicts. The trades are still refused, for two independent reasons.

Replaying every live decision from the database (`data/autobees.sqlite`, memos joined to the traces that produced them) and asking the judge the Noul:

| Decision | Queen wanted | Signals the quorum saw | Score | P(reversion) | Verdict |
|---|---|---|---|---|---|
| 8 | DASH long $150 | trend −1, funding +1 → −1, news +1 | −1 | 0.9989 | `OpposesSide` |
| 9 | BCH long $100 | funding −1 → +1, trend −1, news +1 | 0 | 0.9939 | `TooWeak` |
| 10 | BCH long $100 | funding −1 → +1, oi 0, news +1, trend −1 | +1 | 0.3849 | `TooWeak` |

**Defect 1 evidence.** Of 19 price-structure memos, 10 reported a downtrend. Three of those ten were on coins with RSI14 < 35 — worker 51 (DASH, RSI 26.07), worker 60 (BCH, RSI 24.64), worker 67 (BCH, RSI 28.69) — which are exactly the three oversold coins the Queen acted on. All three were reported as "indicates downtrend" / "lower lows / downside structure". The channel has the `Indicators` tool, which returns `rsi14` (`src/agent/tools.rs:451`); the worker can see the oversold reading, and the prompt simply never asks for it.

**Defect 2 evidence.** `oi_delta_sign` was 0 in 30 of 41 reported values — the positioning worker said "no prior OI sample available to compute a delta" — so a coin's realistic maximum key-based score is `trend + funding + news` = 3, and the price-structure channel contributes −1 to a two-signal bull case, netting 1, which is below the two-signal threshold. One channel can single-handedly veto a coin. And when `oi_delta_sign` IS non-zero (11 of 41), it comes from the same worker as `funding_sign`, so the positioning channel can vote twice on one read.

**Why the 7-way edge taxonomy is not the answer.** `classify_edges` asks the judge *"Which declared edge does this trade express?"* over seven bare labels, and then **overwrites** the Queen's declaration unconditionally (`src/agent/loop.rs:1696`). Measured against the nine real theses, the judge agrees with the Queen 8/9 — but the Queen declared `trend` for all three refused trades, even though their theses say "oversold … capitulation … short-squeeze". Keying the scoring off `edge_class` would therefore read `trend` for all three and change nothing. A dedicated binary Choice was no better: confidences 0.01–0.22, and it called the same kind of setup both ways. The Noul is calibrated: 0.9989 (d8), 0.9939 (d9), 0.8032 (d5 ZEC), 0.0077 (d1 BAT).

**The honest expectation.** With BOTH fixes, the live cases become: d8 DASH score +1 (still refused), d9 BCH score +3 (**allowed at full size**), d10 BCH score +1 (still refused, P = 0.3849 is below the threshold), d1 BAT score +3 (allowed). With only the reading fix, every refused trade is still refused. The vote counting is not optional — it is the half that lets a correctly-reasoned trade through.

## Global Constraints

- **Never commit a secret.** `.env` is gitignored; no key or secret value may appear in any file, log, or commit message.
- **The Queen owns judgment; code owns mechanics.** The setup reading is a *reading the worker supplies*, like `trend` and `funding_sign`. The code owns the sign convention, the vote counting, and the threshold.
- **The worker supplies numbers; the code does the arithmetic.** Do not ask the LLM to invert a sign, to choose which of two readings to report, or to count its own channels.
- **The judge is a judgment, not a rule.** The judge answers one narrow question and returns a probability. The code thresholds it. Never let a judge's label choose a scoring rule directly.
- **`src/agent/sizing.rs` is the only place quorum arithmetic lives.** `src/agent/loop.rs` reads a verdict; it does not recompute a score.
- **Edits are confined to** `src/agent/channels.rs`, `src/agent/sizing.rs`, `src/agent/loop.rs`, `src/agent/perception.rs`, `tests/sizing.rs`, `tests/loop.rs`, `tests/channels.rs`, `docs/IMPLEMENTATION-STATUS.md`.
- **Machine constraint: the host's CPU has a 55 °C limit and it overheated once.** Run every cargo command as `nice -n 19` with `--jobs 2`, and never in a loop. Do not run `cargo build --release` or `cargo test --all-features`.
- **Commit style:** `fix(agent): ...` — short imperative subject, no footer, never the word "AGENTS".
- **Branch:** work on `main` (the owner has been committing and pushing to `main` directly for this project). Push only after the full suite passes.

---

## Review Focus

These are the input classes and failure modes this change touches but that no single task's tests exercise. Each line gets a test in the task that owns the code.

- **A judge that returns an error.** The reading must fall back to the trend reading — the safe default — and the trade must not be scored on a reading nobody judged.
- **A judge that returns a probability of exactly 0.5.** The threshold is inclusive: 0.5 means the judge sees no clear majority, so the trend reading applies.
- **A trade with no thesis.** The Noul needs text to read. A trade with an empty thesis must fall back to the trend reading, not crash and not silently read as a reversion.
- **A channel that reports a zero sign.** A channel that reports 0 (flat, neutral) contributes nothing — it is not a vote for either side, and it is not a vote counted as a channel that spoke.
- **A channel that reports no signal at all.** A missing key means the channel did not speak. It must not count as a neutral vote that dilutes the score, and it must not count as agreement.
- **The positioning channel's two keys.** `funding_sign` and `oi_delta_sign` come from one worker. When they disagree, the channel's single vote must be resolved by a stated rule, not by summing them. The rule must not depend on which key happened to be present.
- **A coin where only one channel spoke.** One vote is not a quorum. The trade must be refused, exactly as a single signal is refused today.
- **The two sides must behave symmetrically.** A mean-reversion LONG on a washed-out coin and a mean-reversion SHORT on an extended coin must be scored by the same rule, with the same result. The system has already suffered one long/short bias bug; a reading that only works for longs is that bug again.
- **A close and a trim must never be gated.** The quorum applies only to `Open` and `Add`. A position that must be exited is always exitable, whatever the evidence says.
- **The judge must not be able to change the trade's side or size.** The judge answers exactly one question — reversion or not. Nothing else about the trade is in its scope.

---

## Task 1: Ask the price-structure channel for a setup reading

**Files:**
- Modify: `src/agent/channels.rs` (the `Channel::question` price-structure arm, lines 29-35)
- Test: `tests/channels.rs`

**Interfaces:**
- Consumes: `Channel::question(self, coin: &str) -> String` (existing).
- Produces: the price-structure question text asks for a `metrics` object with TWO keys — `trend` and `setup` — instead of one. The exact wording is in the step below.

- [ ] **Step 1: Write the failing test**

Append to `tests/channels.rs`:

```rust
/// The price-structure channel must report BOTH readings: `trend` (which
/// way the price is going) and `setup` (whether the coin is washed out or
/// extended). The Queen reads the second one for a mean-reversion trade,
/// and the two are opposites for exactly that case: an oversold coin making
/// lower lows is a downtrend AND a bullish entry.
#[test]
fn the_price_structure_channel_asks_for_both_trend_and_setup() {
    use autobees::agent::channels::Channel;

    let q = Channel::PriceStructure.question("BATUSDT");

    assert!(
        q.contains("trend"),
        "the channel must still ask for the direction reading: {q}"
    );
    assert!(
        q.contains("setup"),
        "the channel must ask for the setup reading: {q}"
    );
    assert!(
        q.contains("BATUSDT"),
        "the question must name the coin"
    );
}
```

- [ ] **Step 2: Run the test to verify it fails**

Run: `nice -n 19 cargo test --jobs 2 --test channels price_structure_channel_asks`
Expected: FAIL — the current question text does not mention `setup`.

- [ ] **Step 3: Change the question**

In `src/agent/channels.rs`, replace the price-structure arm of `Channel::question` with:

```rust
            Self::PriceStructure => format!(
                "Assess {coin} price structure with market and indicators. \
                 Return {{\"actions\":[],\"rationale\":\"<numbers you used>\",\
                 \"metrics\":{{\"trend\":1,\"setup\":1}}}} where trend is 1 (up), \
                 0 (flat), or -1 (down), judged from EMA20 slope, close vs \
                 EMA20, and recent higher or lower lows; and setup is 1 \
                 (washed out, oversold, capitulating — a good entry for a \
                 long), 0 (neither), or -1 (overbought, distributing, \
                 breaking down — a good entry for a short), judged from RSI14 \
                 and where price sits in its recent range. The two readings \
                 differ: a falling price can still be a bullish setup."
            ),
```

The `{{` and `}}` are the escaped braces of a `format!` string; the metrics object is `{{"trend":1,"setup":1}}` — two keys.

- [ ] **Step 4: Run the test to verify it passes**

Run: `nice -n 19 cargo test --jobs 2 --test channels`
Expected: PASS. The other channel tests are unaffected — only the price-structure question text changed.

- [ ] **Step 5: Commit**

```bash
git add src/agent/channels.rs tests/channels.rs
git commit -m "fix(agent): ask the price-structure channel for a setup reading"
```

---

## Task 2: Count one vote per channel

**Files:**
- Modify: `src/agent/sizing.rs` (the `SIGNAL_KEYS` const and the `evidence_report` function)
- Test: `tests/sizing.rs`

**Interfaces:**
- Consumes: `WorkerMemo` (existing), `WorkerMemo.numbers: HashMap<String, f64>` (existing).
- Produces:
  - `pub const CHANNEL_KEYS: [(&str, &[&str]); 3]` — new, in `sizing.rs`. The three channels and the keys each one speaks: price-structure speaks `trend` (and `setup`, added in Task 3), positioning speaks `funding_sign` and `oi_delta_sign`, flow speaks `news_sentiment`.
  - `evidence_report(coin, memos)` — unchanged signature, new behaviour: the score is the sum of one vote per channel.

- [ ] **Step 1: Write the failing tests**

Append to `tests/sizing.rs`:

```rust
/// The positioning channel speaks two keys from ONE read. It gets ONE vote.
/// A coin whose funding and open interest agree gets a single positioning
/// vote, not two.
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

    // funding +1 -> -1, oi +1 -> +1, trend +1: as keys, the score is +1.
    // As channels, price-structure +1 and positioning -1 net to 0.
    assert_eq!(report.score, 0, "the positioning channel votes once");
}

/// A channel whose two keys DISAGREE still casts one vote, resolved by the
/// stated rule: the two keys are added and the SIGN of the sum is the
/// channel's vote. It must not depend on which key happened to be present.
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
    assert_eq!(report.score, 0);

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
    assert_eq!(report.score, 2, "price-structure +1 and positioning +1");
}

/// A channel that reports a ZERO contributes nothing. It is not a vote for
/// either side, and it is not a channel that spoke.
#[test]
fn a_channel_that_reports_zero_contributes_nothing() {
    let memos = [
        memo("price-structure", &[("trend", 0.0)]),
        memo("positioning", &[("funding_sign", 1.0)]),
    ];

    let report = evidence_report("BTCUSDT", &memos);

    // price-structure is flat (no vote), positioning is -1 (one vote).
    assert_eq!(report.score, -1);
}

/// One channel is not a quorum. A coin where only one channel spoke must be
/// refused, exactly as a single signal is refused today.
#[test]
fn a_coin_where_only_one_channel_spoke_is_refused() {
    let memos = [memo("price-structure", &[("trend", 1.0)])];

    let report = evidence_report("BTCUSDT", &memos);

    assert_eq!(report.score, 1, "one channel, one vote");
    assert!(report.covered, "a channel did speak");
    assert_eq!(
        verdict(&report, Side::Long),
        Verdict::TooWeak,
        "one vote is not a quorum"
    );
}

/// A channel that reports NO signal at all is not a neutral vote that
/// dilutes the score. It simply did not speak.
#[test]
fn a_channel_that_reports_nothing_is_not_a_vote() {
    let memos = [
        memo("price-structure", &[("trend", 1.0)]),
        memo("positioning", &[("oi_delta_sign", 1.0)]),
        // flow says nothing at all
        memo("flow", &[("news_sentiment", 0.0)]),
    ];

    let report = evidence_report("BTCUSDT", &memos);

    // price-structure +1, positioning +1, flow silent.
    assert_eq!(report.score, 2);
}
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `nice -n 19 cargo test --jobs 2 --test sizing`
Expected: FAIL — the current score sums every key, so `a_channel_votes_once_however_many_keys_it_speaks` gets +1 where the test expects 0.

- [ ] **Step 3: Implement the channel-based score**

In `src/agent/sizing.rs`, replace the `SIGNAL_KEYS` const and the `evidence_report` function with:

```rust
/// The channels that speak, and the keys each one speaks.
///
/// A channel is one worker on one shift. It may report more than one key,
/// but it casts ONE vote: the keys are added and the SIGN of that sum is
/// the channel's vote. The positioning channel reads funding and open
/// interest in the same shift, so letting it vote twice would let one
/// reading count as two agreements.
const CHANNEL_KEYS: [(&str, &[&str]); 3] = [
    ("price-structure", &["trend"]),
    ("positioning", &["funding_sign", "oi_delta_sign"]),
    ("flow", &["news_sentiment"]),
];

/// The key whose reported sign must be inverted before it joins the score.
const INVERTED_KEY: &str = "funding_sign";
```

```rust
/// Combine every channel's vote for `coin`. A `missing` memo or an absent
/// key contributes nothing (neutral, not bearish).
///
/// Only memos about this coin count. Pooling every memo into every report
/// would let one coin's evidence gate a different coin's trade.
///
/// Each channel votes once. A channel's vote is the sign of the sum of its
/// keys, so a channel that speaks two keys and disagrees with itself
/// cancels out rather than counting for both sides.
pub fn evidence_report(coin: &str, memos: &[WorkerMemo]) -> EvidenceReport {
    let mut signals = Vec::new();
    let mut covered = false;
    let mut sensed = false;

    for memo in memos {
        if memo.coin != coin {
            continue;
        }
        sensed = true;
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
        let vote = total.signum();
        if vote != 0 {
            signals.push(vote);
        }
    }

    let score = signals.iter().sum();
    let conflicting = signals.iter().any(|s| *s > 0) && signals.iter().any(|s| *s < 0);

    EvidenceReport {
        coin: coin.to_string(),
        score,
        conflicting,
        covered,
        sensed,
    }
}
```

Note that the funding inversion is applied to the funding key only; `oi_delta_sign` is already a directional reading and is not inverted.

- [ ] **Step 4: Run the tests to verify they pass**

Run: `nice -n 19 cargo test --jobs 2 --test sizing`
Expected: PASS. The pre-existing tests change their expected scores, because the score is now channel-based. Their ASSERTIONS are the specification — update the expected values, not the assertions' intent:

| Test | Was | Now | Arithmetic |
|---|---|---|---|
| `score_sums_directional_keys` | 1 | **1** | price-structure +1 (one vote). positioning's keys are funding +1 -> -1 and oi +1, which sum to 0, so it casts no vote. Score +1. The value is unchanged, but the `conflicting` assertion becomes false, because only one channel voted. |
| `side_opposes_score` | -2 | **-2** | price-structure -1, positioning (funding +1 -> -1) -1. Two votes, score -2. Unchanged. |
| `bearish_evidence_supports_a_short` | -3 | **-2** | price-structure -1, positioning (funding +1 -> -1, oi -1) sums to -2, so one -1 vote. Score -2. The `score == -3` assertion becomes `== -2`. |
| `opposing_channels_conflict` | conflicting | **conflicting** | price-structure +1, positioning (oi -1) -1. Two votes, one each way. Still conflicting. Unchanged. |
| `a_conflicted_quorum_that_nets_toward_the_side_is_allowed` | 2 | **2** | price-structure +1, positioning (funding +1 -> -1, oi +1) sums to 0, no vote, flow +1. Score +2. Unchanged. |
| `a_quorum_whose_net_score_opposes_the_side_is_refused` | 2 | **2** | Same fixtures. Unchanged. |
| `a_single_signal_is_too_weak` | TooWeak | **TooWeak** | One channel, one vote, abs(score) 1. Unchanged. |
| `a_conflicted_quorum_netting_one_signal_is_refused_both_ways` | 1 | **1** | price-structure +1, positioning (oi -1) -1, flow +1. Two +1 votes against one -1, score +1. The score stays +1, so the TooWeak/OpposesSide split and the mirror symmetry hold unchanged. |
| `an_uncovered_coin_is_refused_for_lack_of_evidence` | - | - | No channel spoke, so `covered` is false. Unaffected. |

Two assertions change value (`bearish_evidence_supports_a_short`'s score) and one changes truth value (`score_sums_directional_keys`'s `conflicting`). For each changed value, write the arithmetic into the test as a comment so the next reader can check it against the rule without re-deriving it.

- [ ] **Step 5: Commit**

```bash
git add src/agent/sizing.rs tests/sizing.rs
git commit -m "fix(agent): count one vote per channel, not per signal key"
```

---

## Task 3: Ask the judge whether the trade is a reversion, and score the reading it picks

**Files:**
- Modify: `src/agent/perception.rs` (add a `reversion_probability` free function)
- Modify: `src/agent/sizing.rs` (add `evidence_report_for` and the `setup` key)
- Modify: `src/agent/loop.rs` (call it for each intent, and choose the reading)
- Test: `tests/loop.rs`, `tests/sizing.rs`

**Interfaces:**
- Consumes: `CHANNEL_KEYS` (Task 2), `WorkerMemo` (existing), `Judge` (existing trait, `src/agent/perception.rs:26`), `NoulOutcome` (existing).
- Produces:
  - `pub const REVERSION_QUESTION: &str` — new, in `src/agent/perception.rs`.
  - `pub async fn reversion_probability(judge: &dyn Judge, thesis: &str) -> Option<f64>` — new, in `src/agent/perception.rs`. Returns `None` when the judge errors or the thesis is empty, meaning "no judgment": the caller must fall back to the trend reading.
  - `pub const REVERSION_THRESHOLD: f64 = 0.5;` — new, in `src/agent/loop.rs`.
  - `pub const SETUP_KEY: &str = "setup";` — new, in `src/agent/sizing.rs`.
  - `pub fn evidence_report_for(coin: &str, memos: &[WorkerMemo], reading: &str) -> EvidenceReport` — new, in `src/agent/sizing.rs`. `reading` is `"trend"` or `"setup"`. `evidence_report(coin, memos)` becomes a wrapper that calls it with `"trend"`, so every existing caller keeps its current behaviour.

**Interfaces:**
- Consumes: `Judge` (existing trait, `src/agent/perception.rs:26`), `NoulOutcome` (existing).
- Produces:
  - `pub const REVERSION_THRESHOLD: f64 = 0.5;` — new, in `src/agent/loop.rs`.
  - `pub async fn reversion_probability(judge: &dyn Judge, thesis: &str) -> Option<f64>` — new, in `src/agent/perception.rs`. Returns `None` when the judge errors or the thesis is empty, meaning "no judgment": the caller must fall back to the trend reading.

- [ ] **Step 1: Write the failing tests**

Add to `tests/loop.rs`:

```rust
/// The judge is asked ONE narrow question — does this trade win if price
/// reverts? — and returns a probability the code thresholds. A judge error
/// means no judgment, and the trade falls back to the trend reading.
#[tokio::test]
async fn a_reversion_judge_error_falls_back_to_the_trend_reading() {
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

    // No judgment -> the trend reading -> the downtrend opposes the long, so
    // the trade is refused. A failed judge must not unlock anything.
    assert!(
        exec.orders.lock().unwrap().is_empty(),
        "a failed judge must not unlock the trade"
    );
}
```

Two helpers are needed. Add them next to the other doubles in `tests/loop.rs`:

```rust
/// A judge that answers the reversion question with a fixed probability.
///
/// `FakeJudge::noul` returns `noul_p` for EVERY noul question, which is what
/// this needs: the loop's only noul call is the reversion question. Its
/// `choice` call errors, so `perceive` falls back to "no opportunity" (which
/// does not skip the cycle, because the perception fast path needs
/// confidence >= 0.8) and `classify_edges` leaves the Queen's declared edge
/// class untouched. Neither affects the gate under test.
fn reversion_judge(p: f64) -> autobees::agent::perception::FakeJudge {
    autobees::agent::perception::FakeJudge {
        noul_p: p,
        ..Default::default()
    }
}

/// A judge that fails every call.
fn failing_judge() -> autobees::agent::perception::FakeJudge {
    autobees::agent::perception::FakeJudge {
        err: true,
        ..Default::default()
    }
}

/// The price-structure channel reports a downtrend AND a bullish setup for
/// an oversold coin: trend -1, setup +1. This is the live BCH case.
struct OversoldWithDowntrendWorkers;

#[async_trait]
impl autobees::agent::workers::WorkerService for OversoldWithDowntrendWorkers {
    async fn spawn(
        &self,
        spec: autobees::agent::workers::WorkerSpec,
        _ctx: &ToolCtx<'_>,
    ) -> autobees::agent::workers::WorkerMemo {
        let numbers = match spec.name.as_str() {
            "price-structure" => std::collections::HashMap::from([
                ("trend".to_string(), -1.0),
                ("setup".to_string(), 1.0),
            ]),
            "positioning" => std::collections::HashMap::from([
                // Negative funding: shorts pay longs, bullish for a long.
                ("funding_sign".to_string(), -1.0),
                ("oi_delta_sign".to_string(), 0.0),
            ]),
            _ => std::collections::HashMap::from([
                ("news_sentiment".to_string(), 1.0),
            ]),
        };
        autobees::agent::workers::WorkerMemo {
            name: spec.name,
            findings: "oversold with a downtrend".into(),
            numbers,
            confidence: 0.8,
            coin: spec.coin,
            ..Default::default()
        }
    }
}
```

`FakeJudge` is `pub struct FakeJudge { pub noul_p: f64, pub choice: Option<ChoiceOutcome>, pub err: bool }` with `Default` (`src/agent/perception.rs:149`). `Judge::noul` returns `noul_p` and errors when `err` is set; `Judge::choice` errors when `choice` is `None` or `err` is set.

**Note the error test does NOT set an edge class.** The reading no longer comes from the edge class, so the test asserts the fallback through the evidence alone: with the trend reading the downtrend opposes the long and the trade is refused. A `FakeJudge` with `err: true` makes every judge call fail, which is the case being tested.

- [ ] **Step 2: Run the test to verify it fails**

Run: `nice -n 19 cargo test --jobs 2 --test loop reversion`
Expected: FAIL — `reversion_probability` does not exist, and the gate has no judge call for the reading.

- [ ] **Step 3: Add the helper**

In `src/agent/perception.rs`, add:

```rust
/// The question the judge is asked about a trade's reading.
///
/// One narrow question, not a taxonomy: the model is good at this and bad
/// at a seven-way classification over prose written by another model. The
/// answer is a calibrated probability, which the code thresholds.
pub const REVERSION_QUESTION: &str = "Does this trade win if price REVERTS toward a level it has moved away from (stretched, oversold, overbought, washing out), rather than continuing in its current direction?";

/// How likely it is that `thesis` describes a reversion trade.
///
/// `None` means NO JUDGMENT: the judge failed, or there was no thesis to
/// read. The caller must then use the safe default rather than guess.
pub async fn reversion_probability(judge: &dyn Judge, thesis: &str) -> Option<f64> {
    if thesis.trim().is_empty() {
        return None;
    }
    match judge.noul(thesis, REVERSION_QUESTION).await {
        Ok(outcome) => Some(outcome.p),
        Err(_) => None,
    }
}
```

- [ ] **Step 3b: Test the threshold's boundary and the empty thesis**

Two cases the threshold must handle exactly, added to `tests/loop.rs` next to the other reading tests:

```rust
/// The threshold is inclusive: a probability of exactly 0.5 is a clear
/// majority for reversion, so the setup reading applies. Below it, the
/// direction reading applies.
#[tokio::test]
async fn the_reversion_threshold_is_inclusive_at_exactly_one_half() {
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
    .with_judge(Arc::new(reversion_judge(0.5)));

    queen.cycle(&StubVenue, Decimal::from(1_000)).await;

    // 0.5 is at the threshold, so the setup reading applies and the trade
    // stands. 0.49 would read the direction and refuse it.
    assert_eq!(
        exec.orders.lock().unwrap().len(),
        1,
        "P(reversion) == 0.5 must use the setup reading"
    );
}

/// A trade with no thesis cannot be judged. It falls back to the direction
/// reading rather than crashing and rather than being read as a reversion.
#[tokio::test]
async fn a_trade_with_no_thesis_falls_back_to_the_trend_reading() {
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
            actions: vec![QueenIntent {
                thesis: String::new(),
                ..open(100)
            }],
            rationale: "no thesis".into(),
        })),
        exec.clone(),
        true,
    )
    .with_workers(Arc::new(OversoldWithDowntrendWorkers))
    .with_judge(Arc::new(reversion_judge(0.99)));

    queen.cycle(&StubVenue, Decimal::from(1_000)).await;

    assert!(
        exec.orders.lock().unwrap().is_empty(),
        "an unjudgeable trade must not be read as a reversion"
    );
}
```

- [ ] **Step 4: Score the chosen reading**

In `src/agent/sizing.rs`, add the key const next to `CHANNEL_KEYS`:

```rust
/// The key the price-structure channel reports for the SETUP reading: is
/// this coin washed out (a good entry for a long) or extended (a good entry
/// for a short). The channel reports BOTH this and the direction; the
/// quorum counts the one that matches the trade.
pub const SETUP_KEY: &str = "setup";
```

Add `setup` to the price-structure channel's keys:

```rust
const CHANNEL_KEYS: [(&str, &[&str]); 3] = [
    ("price-structure", &["trend", SETUP_KEY]),
    ("positioning", &["funding_sign", "oi_delta_sign"]),
    ("flow", &["news_sentiment"]),
];
```

Replace `evidence_report` with this pair:

```rust
/// Combine every channel's vote for `coin`, scored on the trend reading.
///
/// A trend edge reads the price structure's DIRECTION. A reversion trade
/// reads its SETUP instead: see `evidence_report_for`.
pub fn evidence_report(coin: &str, memos: &[WorkerMemo]) -> EvidenceReport {
    evidence_report_for(coin, memos, "trend")
}

/// Combine every channel's vote for `coin`, scored on `reading`.
///
/// A `missing` memo or an absent key contributes nothing (neutral, not
/// bearish).
///
/// Only memos about this coin count. Pooling every memo into every report
/// would let one coin's evidence gate a different coin's trade.
///
/// Each channel votes once, and the price-structure channel votes on the
/// reading named here: `"trend"` (the direction) or `"setup"` (whether the
/// coin is washed out or extended). The other reading is not counted as a
/// second vote.
pub fn evidence_report_for(
    coin: &str,
    memos: &[WorkerMemo],
    reading: &str,
) -> EvidenceReport {
    let mut signals = Vec::new();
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
                // The price-structure channel reports two readings; only the
                // one in force is counted.
                if channel == "price-structure" && *key != reading {
                    continue;
                }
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
        let vote = total.signum();
        if vote != 0 {
            signals.push(vote);
        }
    }

    let score = signals.iter().sum();
    let conflicting = signals.iter().any(|s| *s > 0) && signals.iter().any(|s| *s < 0);

    EvidenceReport {
        coin: coin.to_string(),
        score,
        conflicting,
        covered,
        sensed,
    }
}
```

**Compile note:** `CHANNEL_KEYS` is `[(&str, &[&str]); 3]`, so inside `for (channel, keys) in CHANNEL_KEYS` the binding `channel` is `&str` and `keys` is `&[&str]`. Compare `channel == "price-structure"` — writing `*channel == "price-structure"` compares `str` with `&str` and does not compile (E0277).

Add these tests to `tests/sizing.rs`:

```rust
/// A setup reading is scored on the SETUP key, not the direction key. An
/// oversold coin making lower lows is a downtrend (trend -1) and a bullish
/// setup (setup +1); a reversion long must see the setup.
#[test]
fn a_setup_reading_scores_the_setup_key() {
    let memos = [memo("price-structure", &[("trend", -1.0), ("setup", 1.0)])];

    let trend = evidence_report_for("BTCUSDT", &memos, "trend");
    assert_eq!(trend.score, -1, "the trend reading scores the direction");

    let setup = evidence_report_for("BTCUSDT", &memos, "setup");
    assert_eq!(setup.score, 1, "the setup reading scores the entry quality");
}

/// The setup key is read as a sign, not a value, exactly like funding.
#[test]
fn the_setup_sign_uses_the_sign_not_the_value() {
    let memos = [memo("price-structure", &[("setup", 0.5)])];
    let report = evidence_report_for("BTCUSDT", &memos, "setup");
    assert_eq!(report.score, 1);
}

/// A setup of zero contributes nothing.
#[test]
fn a_neutral_setup_contributes_nothing() {
    let memos = [memo("price-structure", &[("setup", 0.0)])];
    let report = evidence_report_for("BTCUSDT", &memos, "setup");
    assert_eq!(report.score, 0);
}

/// A memo that reports only `setup` still counts for a setup reading, and
/// the missing `trend` contributes nothing rather than defaulting.
#[test]
fn a_memo_with_only_a_setup_contributes_nothing_on_a_trend_reading() {
    let memos = [memo("price-structure", &[("setup", 1.0)])];

    let setup = evidence_report_for("BTCUSDT", &memos, "setup");
    assert_eq!(setup.score, 1);

    let trend = evidence_report_for("BTCUSDT", &memos, "trend");
    assert_eq!(trend.score, 0, "no direction reading, so no direction vote");
}

/// The price-structure channel votes ONCE, on the chosen reading. The other
/// reading is not counted as a second vote.
#[test]
fn the_price_structure_channel_votes_once_on_the_chosen_reading() {
    let memos = [
        memo("price-structure", &[("trend", -1.0), ("setup", 1.0)]),
        memo("positioning", &[("funding_sign", -1.0)]),
        memo("flow", &[("news_sentiment", 1.0)]),
    ];

    // setup: price-structure +1, positioning +1, flow +1 -> three votes.
    let setup = evidence_report_for("BTCUSDT", &memos, "setup");
    assert_eq!(setup.score, 3);

    // trend: price-structure -1, positioning +1, flow +1 -> one vote.
    let trend = evidence_report_for("BTCUSDT", &memos, "trend");
    assert_eq!(trend.score, 1);
}

/// The setup reading must be symmetric between the sides.
#[test]
fn the_setup_reading_is_symmetric_between_the_sides() {
    let washed_out = [memo("price-structure", &[("setup", 1.0)])];
    let extended = [memo("price-structure", &[("setup", -1.0)])];

    let up = evidence_report_for("BTCUSDT", &washed_out, "setup");
    let down = evidence_report_for("BTCUSDT", &extended, "setup");

    assert_eq!(verdict(&up, Side::Long), verdict(&down, Side::Short));
    assert_eq!(verdict(&up, Side::Short), verdict(&down, Side::Long));
}
```

Change the import at the top of `tests/sizing.rs`:

```rust
use autobees::agent::sizing::{
    Verdict, evidence_report, evidence_report_for, longs_favourable_funding_sign, verdict,
};
```

- [ ] **Step 5: Run the sizing tests to verify they pass**

Run: `nice -n 19 cargo test --jobs 2 --test sizing`
Expected: PASS.

- [ ] **Step 6: Choose the reading at the gate**

In `src/agent/loop.rs`:

Add the constant near `EDGE_CLASS_LABELS`:

```rust
/// The probability at or above which the judge sees a clear majority for
/// reversion, and the trade is scored on the price structure's SETUP
/// reading. Below it, the trade is scored on the direction reading.
const REVERSION_THRESHOLD: f64 = 0.5;
```

In the gate block, inside `if self.workers.is_some()`, before the report is built, compute the reading:

```rust
                        // The price-structure channel reports two readings:
                        // the direction and the setup. Which one applies
                        // depends on the trade: a reversion trade wins on the
                        // setup, a continuation trade on the direction. The
                        // judge answers that one question and the code
                        // thresholds it; a failed judgment keeps the
                        // direction reading, the safe default.
                        let reversion = match &self.judge {
                            Some(judge) => {
                                reversion_probability(judge, &intent.thesis)
                                    .await
                            }
                            None => None,
                        };
                        let reading = match reversion {
                            Some(p) if p >= REVERSION_THRESHOLD => "setup",
                            _ => "trend",
                        };
```

Then build the report with the reading:

```rust
                        let report = sizing::evidence_report_for(
                            &coin,
                            &memos,
                            reading,
                        );
```

Add the import for `perception` at the top of `loop.rs` if it is not already there — `loop.rs` already has `use crate::agent::perception::{Judge, Perception, perceive};` (line 18), so call the helper as `crate::agent::perception::reversion_probability(...)` with the full path, or add `reversion_probability` to that existing import list. The second is cleaner:

```rust
use crate::agent::perception::{Judge, Perception, perceive, reversion_probability};
```

- [ ] **Step 7: Run the tests to verify they pass**

Run: `nice -n 19 cargo test --jobs 2 --test sizing --test loop`
Expected: PASS.

- [ ] **Step 8: Commit**

```bash
git add src/agent/perception.rs src/agent/sizing.rs src/agent/loop.rs tests/sizing.rs tests/loop.rs
git commit -m "fix(agent): ask the judge whether the trade is a reversion"
```

---

## Task 4: Prove it end to end, and record which reading was scored

**Files:**
- Modify: `src/agent/loop.rs` (the journal lines)
- Test: `tests/loop.rs`

**Interfaces:**
- Consumes: `evidence_report_for` (Task 3), `reversion_probability` (Task 3), `REVERSION_THRESHOLD` (Task 3).
- Produces: the hold journal lines name the reading that was used.

**Why this is in the same plan:** the reading is chosen by a probabilistic judge and can change between runs. If the same evidence is scored under two different rules on two different days, nobody can tell afterwards which rule applied. The journal line is where that fact is already recorded.

- [ ] **Step 1: Write the failing tests**

Add to `tests/loop.rs`:

```rust
/// The live BCH case: an oversold coin making lower lows. The channel says
/// the price is falling (trend -1) and that it is washed out (setup +1).
/// A reversion long must be scored on the setup, and must trade.
#[tokio::test]
async fn a_reversion_long_is_scored_on_the_setup_reading() {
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
    .with_workers(Arc::new(OversoldWithDowntrendWorkers))
    .with_judge(Arc::new(reversion_judge(0.99)));

    queen.cycle(&StubVenue, Decimal::from(1_000)).await;

    let orders = exec.orders.lock().unwrap();
    assert_eq!(
        orders.len(),
        1,
        "a reversion long on a washed-out coin must trade"
    );
    assert!(!orders[0].reduce_only, "this is an open, not a reduction");
    // setup +1, funding -1 (inverted) +1, news +1 -> three channels agree.
    assert_eq!(orders[0].notional, Decimal::from(100));
}

/// A trend long on the same evidence is refused: the price is falling, and
/// a trend long wants it rising. The two readings are not interchangeable.
#[tokio::test]
async fn a_trend_long_on_the_same_evidence_is_refused() {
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
            rationale: "riding the trend".into(),
        })),
        exec.clone(),
        true,
    )
    .with_workers(Arc::new(OversoldWithDowntrendWorkers))
    .with_judge(Arc::new(reversion_judge(0.10)));

    queen.cycle(&StubVenue, Decimal::from(1_000)).await;

    assert!(
        exec.orders.lock().unwrap().is_empty(),
        "a trend long on a falling price must be refused"
    );
}

/// The refusal must say which reading was scored. The judge is
/// probabilistic and can change between runs, so a refusal that does not
/// name the reading cannot be audited later.
#[tokio::test]
async fn a_refusal_records_the_reading_that_was_scored() {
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
    .with_workers(Arc::new(NeutralWorkers))
    .with_judge(Arc::new(reversion_judge(0.10)));

    queen.cycle(&StubVenue, Decimal::from(1_000)).await;

    let log = memory.recent_journal(20, None).unwrap();
    let refusal = log
        .iter()
        .find(|e| e.text.contains("evidence veto"))
        .expect("the refusal must be journalled");
    assert!(
        refusal.text.contains("trend"),
        "the refusal must name the reading it scored: {}",
        refusal.text
    );
}
```

`OversoldWithDowntrendWorkers` and `reversion_judge` are defined in **Task 3** — the tests here use them, so Task 3 must land first.

**The `NeutralWorkers` double does not set `coin` on its memos.** The `a_refusal_records_the_reading_that_was_scored` test uses it, and a memo with no coin never matches any report — so the coin is UNSENSED and the gate takes the "coin not sensed this cycle" branch, whose text does NOT name the reading. Fix the double as part of this task by adding `coin: spec.coin` to the memo it returns, or use a double that already sets it. The `MissingWorkers` double does it correctly (`coin: spec.coin`).

- [ ] **Step 2: Run the tests to verify they fail**

Run: `nice -n 19 cargo test --jobs 2 --test loop reversion`
Expected: FAIL — the gate does not yet consult the judge for the reading, so the reversion long is still refused on the trend reading.

- [ ] **Step 3: Name the reading in the journal lines**

In `src/agent/loop.rs`, the gate writes three refusal lines. Add the reading to each:

```rust
                            sizing::Verdict::OpposesSide => {
                                let _ = self.memory.append_journal(
                                    "hold",
                                    Some(&coin),
                                    &format!("evidence veto: evidence opposes the side ({reading} reading)"),
                                    "",
                                    decision_id,
                                );
                                continue;
                            }
                            sizing::Verdict::TooWeak => {
                                let _ = self.memory.append_journal(
                                    "hold",
                                    Some(&coin),
                                    &format!("evidence veto: no channel agreement ({reading} reading)"),
                                    "",
                                    decision_id,
                                );
                                continue;
                            }
```

`append_journal` takes `&str`, and `format!` produces a `String`; borrow it with `&format!(...)` and it lives to the end of the statement, which is long enough.

- [ ] **Step 4: Run the tests to verify they pass**

Run: `nice -n 19 cargo test --jobs 2 --test loop`
Expected: PASS. The pre-existing `neutral_evidence_vetoes_open` test asserts only that some entry contains `"evidence veto"`, which still holds — the text still starts with `"evidence veto: "`.

- [ ] **Step 5: Commit**

```bash
git add src/agent/loop.rs tests/loop.rs
git commit -m "fix(agent): record which reading scored a refused trade"
```

---

## Task 5: Full verification, live re-run, and the change log

**Files:**
- Modify: `docs/IMPLEMENTATION-STATUS.md`

**Interfaces:**
- Consumes: everything from Tasks 1-4.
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

Expected: `0 divergences`.

- [ ] **Step 4: Update the change log**

In `docs/IMPLEMENTATION-STATUS.md`, add a section recording:

- The live symptom: ten decisions, zero trades; after the quorum fix the refusals changed to `evidence veto: no channel agreement` and `evidence veto: evidence opposes the side` — correct verdicts, still no trades.
- **Defect 1, the reading.** The price-structure channel's `trend` means direction; the Queen read it as setup; for a reversion trade those are opposites. Ten of nineteen price-structure memos reported a downtrend, three of them on coins with RSI14 < 35 — exactly the oversold coins the Queen acted on. The channel now reports a `setup` reading too, and the quorum scores the one the judge selects.
- **Defect 2, the vote.** The score summed four signal keys, but `funding_sign` and `oi_delta_sign` come from one worker, so the positioning channel could vote twice, and three agreeing channels are usually one fact seen three times. The score is now one vote per channel.
- **How the reading is chosen.** A dedicated binary question over the thesis — *does this trade win if price reverts?* — returns a calibrated probability, and the code thresholds it at 0.5. The seven-way edge taxonomy was rejected: the judge overwrites the Queen's class unconditionally, the Queen declared `trend` for all three refused trades, and a binary Choice was flat (confidences 0.01–0.22) where the Noul was calibrated (0.9989, 0.9939, 0.8032, 0.0077).
- **The honest expectation.** Both fixes are needed: with only the reading fixed, every refused trade is still refused. With both, the live cases become d9 BCH allowed at full size, d8 DASH and d10 BCH still refused.
- The refusal journal line now names the reading that was scored, because the judge is probabilistic and can change between runs.

- [ ] **Step 5: Rebuild and restart the engine**

Run: `docker compose build engine && docker compose up -d`

**On this host**: another project (`/home/thesdony/beebots`) holds port 443, so the `web` container may fail to bind. That does not block the trading verification — the engine, the database, and the journal are what matter. Use `docker compose -p autobees up -d` if the project name is ambiguous, and do not stop the other project's containers.

The build is CPU-bound; run it alone, not in parallel with anything else.

- [ ] **Step 6: Watch one full cycle**

Wait for a 15-minute candle close, then check the journal:

```bash
sqlite3 -column data/autobees.sqlite "SELECT id,kind,coin,substr(text,1,70) FROM queen_journal ORDER BY id DESC LIMIT 10;"
```

Expected: a refusal now names its reading — `"evidence veto: no channel agreement (trend reading)"` or `"...(setup reading)"`. A trade is the better outcome. What must be true either way is that the reading named matches what the judge decided.

Also check the worker outcomes:

```bash
sqlite3 -column data/autobees.sqlite "SELECT outcome, COUNT(*) FROM queen_workers GROUP BY outcome;"
```

The missing-worker count must stay at zero. If it rises, the new prompt made the workers slower — a setup reading takes more reasoning than a direction reading, and the deadline is 60 s.

- [ ] **Step 7: Confirm the reading reached the score**

```bash
sqlite3 -column data/autobees.sqlite "SELECT id,substr(rationale,1,80) FROM decisions ORDER BY id DESC LIMIT 2;"
```

A trade whose rationale mentions oversold or a short squeeze must be scored on the setup reading, and the journal line must say so.

- [ ] **Step 8: Commit and push**

```bash
git add docs/IMPLEMENTATION-STATUS.md
git commit -m "docs(agent): record the setup-reading quorum fix"
git push origin main
```

Expected: push succeeds, `git status -sb` shows `main...origin/main` with no ahead/behind counts.
