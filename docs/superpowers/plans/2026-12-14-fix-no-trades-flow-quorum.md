# Fix "No Open Trade" (Flow-Quorum Deadlock) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Restore the engine's ability to open trades by repairing the starved news-flow channel and reconciling the contradictory structure/flow contract in the Queen's prompt.

**Architecture:** Three behavioural fixes plus one observability guard, all in the read/contract layer — no change to execution refusals. (1) Make news relevance a count-relative test so heavily-covered coins (BTC/ETH/XRP) stop reading "flow absent". (2) Give the volume gate one owner: the active playbook's block, not both the card and the playbook. (3) Make neutral/absent flow a non-vote so structure can stand alone instead of requiring a flow direction that does not exist. (4) Warn when a multi-headline coin still selects nothing, and pin the majors' spread distributions with a regression test.

**Tech Stack:** Rust 2024, `async_trait`, `typesafe_sdk` (Jev/Laya judge), `tracing`, standard `cargo test`/`cargo clippy`.

**Spec:** This plan's "Problem & Evidence" section below (there is no separate design doc; it captures the 2026-12-14 investigation of the no-trade deadlock).

## Problem & Evidence (why this plan exists)

The engine cycles normally (64 cycles on 2026-12-14, latest 13:08, `paused=false`, `DRY_RUN=false`, flat book, equity 2769.42 USDT) but has recorded `actions = 0` every cycle since **2026-12-03 21:02 UTC**.

Every decision holds because the Queen's contract requires *price structure + flow to agree*, and the flow input is effectively broken:

- `NEWS_RELEVANCE_THRESHOLD = 0.5` is applied to a `Choice` distribution over up to `NEWS_MAX_OPTIONS = 12` candidates. With many headlines the mass spreads, so nothing clears 0.5. On 2026-12-14: BTCUSDT (134 candidates, max top-prob 0.276) cleared 0.5 **0/65** times; ETHUSDT (24, 0.242) 0/65; XRPUSDT (45, 0.207) 0/65. Only thin coins (BNB 3 candidates, DOGE 2, POWER 1) ever clear it.
- When `relevant` is empty, `judge_news` returns `sentiment: 0.0` **without** falling back to the deterministic keyword scorer (that fallback only fires when the judge returns `None`). The majors therefore read "flow absent".
- Of the coins that do get a direction, the ±0.25 abstain band leaves most neutral. On 2026-12-14 the only directional flow vote in the whole market was DOGE = −1.0 (bearish), which opposes its bullish trigger.
- The active playbook v39 makes `vol_ratio ≥ 1.5×` a hard entry gate ("no exceptions"), while `CORE RULE 4` says the card's reclaim/vol-ratio is "NOT an entry threshold". The Queen resolves this contradiction toward the stricter reading.

Net: longs cannot get a bullish flow vote; shorts cannot get bearish structure (recovery/chop tape). The Queen states it directly: *"DOGE has the only clearly directional coin flow, but it is negative and opposes its bullish trigger. Flow is neutral or absent on the others."*

## Global Constraints

- Rust edition `2024`. No new dependencies.
- `cargo clippy --all-targets --jobs 2 -- -D warnings` must pass; the crate sets `unsafe_code = "warn"`, `clippy::all = "warn"`, `clippy::pedantic = "warn"`.
- Resource limit: run tests/builds with `--jobs 2` (project `AGENTS.md`).
- Touch only the files named per task. Do not change `validate.rs` or any execution-path refusal; these fixes change what the model *sees* and *is told*, not the order-integrity gate.
- Keep diffs reviewable; no drive-by refactors.
- The prompt is the contract. Any prompt wording change must be paired with a `system_prompt(...).contains(...)` test so the contract cannot silently drift.

## Review Focus

- A single-candidate relevance set (`n == 1`) must not be dropped — a one-option "distribution" has nothing to rank against.
- An exactly-uniform distribution must read neutral (empty relevant), not pick an arbitrary headline.
- A judge failure (`Err`/`None`) must still fall back to the deterministic keyword scorer — unchanged.
- `sentiment == 0.0` must mean "no vote", never "opposes".
- The majors' spread distributions (BTC/ETH/XRP, 12 options) must produce a non-empty flow reading — the exact regression this plan exists to fix.

---

### Task 1: Count-independent news relevance

**Files:**
- Modify: `src/agent/perception.rs:144-152` (threshold const) and `src/agent/perception.rs:250-260` (inline filter)
- Test: `src/agent/perception.rs` `mod tests` (append near the existing `judge_news` tests)

**Interfaces:**
- Consumes: `ranking: ChoiceOutcome { label, confidence, probabilities: HashMap<String, f64> }`, `titles: Vec<String>`, `labels: Vec<String>`.
- Produces: `fn relevant_titles(titles: &[String], labels: &[String], probabilities: &HashMap<String, f64>) -> Vec<String>` (private to `perception.rs`).

- [ ] **Step 1: Write the failing tests**

Append to `mod tests` in `src/agent/perception.rs`:

```rust
    /// Regression for the 2026-12-14 deadlock: a heavily-covered coin ranks
    /// many headlines, so the Choice mass spreads. The old absolute 0.5 cutoff
    /// rejected every one and forced a false "flow absent" for BTC/ETH/XRP.
    #[tokio::test]
    async fn a_spread_ranking_still_selects_the_top_headline() {
        let judge = FakeJudge {
            choice: Some(choice(
                "h1",
                0.135,
                &[
                    ("h1", 0.135), ("h2", 0.122), ("h3", 0.122), ("h4", 0.112),
                    ("h5", 0.099), ("h6", 0.083), ("h7", 0.077), ("h8", 0.075),
                    ("h9", 0.062), ("h10", 0.050), ("h11", 0.031), ("h12", 0.028),
                ],
            )),
            score_probabilities: Some(vec![0.0, 0.0, 0.0, 0.0, 1.0]),
            ..Default::default()
        };
        let candidates: Vec<crate::market::rss_news::Headline> = (1..=12)
            .map(|i| crate::market::rss_news::Headline {
                title: format!("Bitcoin headline {i}"),
                ts: 0,
            })
            .collect();

        let judgement = judge_news(&judge, "BTCUSDT", &candidates).await.unwrap();

        assert!(
            !judgement.relevant.is_empty(),
            "a spread ranking is not 'no news': {:?}",
            judgement.relevant
        );
        assert_eq!(judgement.relevant[0], "Bitcoin headline 1");
        assert!(
            judgement.sentiment > 0.0,
            "directional news must vote: {}",
            judgement.sentiment
        );
    }

    /// An exactly-uniform ranking carries no discriminating evidence: it is a
    /// neutral reading, not permission to pick the arbitrary first option.
    #[tokio::test]
    async fn a_uniform_ranking_is_no_news() {
        let judge = FakeJudge {
            choice: Some(choice(
                "h1",
                0.34,
                &[("h1", 0.34), ("h2", 0.33), ("h3", 0.33)],
            )),
            ..Default::default()
        };
        let candidates: Vec<crate::market::rss_news::Headline> = (1..=3)
            .map(|i| crate::market::rss_news::Headline {
                title: format!("Bitcoin headline {i}"),
                ts: 0,
            })
            .collect();

        let judgement = judge_news(&judge, "BTCUSDT", &candidates).await.unwrap();

        assert!(judgement.relevant.is_empty(), "{:?}", judgement.relevant);
        assert_eq!(judgement.sentiment, 0.0, "uniform is neutral");
    }

    /// One candidate is not a distribution. There is nothing to rank it
    /// against, and the caller already filtered candidates to the coin.
    #[tokio::test]
    async fn a_single_candidate_is_relevant_by_construction() {
        let judge = FakeJudge {
            choice: Some(choice("h1", 1.0, &[("h1", 1.0)])),
            score_probabilities: Some(vec![0.0, 0.0, 0.0, 1.0, 0.0]),
            ..Default::default()
        };
        let candidates = vec![crate::market::rss_news::Headline {
            title: "Bitcoin surges past ATH".into(),
            ts: 0,
        }];

        let judgement = judge_news(&judge, "BTCUSDT", &candidates).await.unwrap();

        assert_eq!(judgement.relevant.len(), 1);
        assert!((judgement.sentiment - 1.0).abs() < 1e-9, "{}", judgement.sentiment);
    }
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cargo test --lib --jobs 2 agent::perception::tests::a_spread_ranking_still_selects_the_top_headline`
Expected: FAIL — `judgement.relevant` is empty because `0.135 < 0.5`.

- [ ] **Step 3: Add the count-relative selector**

In `src/agent/perception.rs`, replace the `NEWS_RELEVANCE_THRESHOLD` const block (currently lines ~144-152) with:

```rust
/// A headline is relevant when its ranking probability beats the uniform
/// share of the option set.
///
/// A `Choice` distribution spreads its mass over every option, so an absolute
/// cutoff (the old `0.5`) rejects every headline once a coin has more than a
/// couple of stories — exactly the most-covered coins, whose flow the quorum
/// needs most. The uniform share scales with the option count, so the test
/// means the same thing for two candidates and for twelve: "the judge put more
/// mass on this headline than an even split would".
fn relevant_titles(
    titles: &[String],
    labels: &[String],
    probabilities: &HashMap<String, f64>,
) -> Vec<String> {
    if titles.len() <= 1 {
        // One candidate is not a distribution: there is nothing to rank it
        // against, and the caller already filtered candidates to the coin.
        return titles.to_vec();
    }
    let uniform = 1.0 / titles.len() as f64;
    titles
        .iter()
        .zip(labels)
        .filter(|(_, label)| {
            probabilities
                .get(*label)
                .is_some_and(|p| *p > uniform)
        })
        .map(|(title, _)| title.clone())
        .collect()
}
```

Then in `judge_news`, replace the inline `let relevant: Vec<String> = ...` filter (currently lines ~250-260) with:

```rust
    let relevant = relevant_titles(&titles, &labels, &ranking.probabilities);
```

Leave the existing early return (`if relevant.is_empty() { ... sentiment: 0.0 }`) unchanged.

- [ ] **Step 4: Run the Task 1 tests and the existing `judge_news` tests**

Run: `cargo test --lib --jobs 2 agent::perception`
Expected: PASS — including the pre-existing `judge_news_ranks_the_candidates_and_reads_the_coin`, `a_feed_with_nothing_about_the_coin_reads_as_no_news`, `a_judge_failure_yields_no_news_judgement`, and `the_sentiment_is_the_direction_not_the_relevance`.

- [ ] **Step 5: Commit**

```bash
git add src/agent/perception.rs
git commit -m "fix(perception): make news relevance count-relative so covered coins keep a flow reading"
```

---

### Task 2: One owner for the volume gate

**Files:**
- Modify: `src/agent/runtime.rs:404-407` (`CORE RULE 4` text)
- Test: `src/agent/runtime.rs` `mod tests` (append near the other prompt tests)

**Interfaces:**
- Consumes: `system_prompt(live: bool) -> String` (already public).
- Produces: no new symbols; a prompt contract whose wording matches the code's `GateParams` (the playbook block is the threshold).

- [ ] **Step 1: Write the failing test**

Append to `mod tests` in `src/agent/runtime.rs`:

```rust
    /// The volume gate has one owner. The card is a reading; the active
    /// playbook's parameter block is the threshold. Telling the model both that
    /// the ratio is "NOT an entry threshold" and that it is "mandatory — no
    /// exceptions" is a contract it resolved toward the stricter reading.
    #[test]
    fn the_volume_gate_has_one_owner() {
        let system = system_prompt(true);
        assert!(
            system.contains("the active playbook's gate block is the entry threshold"),
            "{system}"
        );
        assert!(
            !system.contains("NOT entry threshold"),
            "the contradicting phrase must be gone"
        );
    }
```

- [ ] **Step 2: Run the test to verify it fails**

Run: `cargo test --lib --jobs 2 agent::runtime::tests::the_volume_gate_has_one_owner`
Expected: FAIL — the prompt still says "Card reclaim/vol-ratio = code reading, NOT entry threshold."

- [ ] **Step 3: Update the contract sentence**

In `src/agent/runtime.rs`, change the final sentence of `CORE RULE 4`:

Old:
```
   Name both readings in thesis. Card reclaim/vol-ratio = code reading, NOT entry threshold.
```
New:
```
   Name both readings in thesis. Card reclaim/vol-ratio = code reading; the active playbook's gate block is the entry threshold it feeds — one owner, not two.
```

Keep it on one line so the `.contains()` assertion matches.

- [ ] **Step 4: Run the test to verify it passes**

Run: `cargo test --lib --jobs 2 agent::runtime::tests::the_volume_gate_has_one_owner`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add src/agent/runtime.rs
git commit -m "fix(prompt): give the volume gate one owner (playbook block, not the card)"
```

---

### Task 3: Neutral flow is a non-vote

**Files:**
- Modify: `src/agent/runtime.rs:403` (`CORE RULE 3`) and `:404` (first sentence of `CORE RULE 4`)
- Test: `src/agent/runtime.rs` `mod tests`

**Interfaces:**
- Consumes: `system_prompt(live: bool) -> String`.
- Produces: no new symbols; the quorum wording no longer requires a flow direction that may not exist.

- [ ] **Step 1: Write the failing test**

Append to `mod tests` in `src/agent/runtime.rs`:

```rust
    /// Neutral flow is an abstention, not a veto. The engine must be allowed to
    /// trade on structure alone when the feed says nothing directional —
    /// otherwise a market with only neutral news can never open at all.
    #[test]
    fn neutral_flow_does_not_veto_structure() {
        let system = system_prompt(true);
        assert!(
            system.contains("neutral or absent flow (sentiment 0) does not vote"),
            "{system}"
        );
        assert!(
            system.contains("flow does not oppose it"),
            "{system}"
        );
        assert!(
            !system.contains("must AGREE on side"),
            "flow must not be an unconditional AND"
        );
        assert!(
            !system.contains("Open ONLY when structure+flow agree"),
            "structure alone must be admissible when flow abstains"
        );
    }
```

- [ ] **Step 2: Run the test to verify it fails**

Run: `cargo test --lib --jobs 2 agent::runtime::tests::neutral_flow_does_not_veto_structure`
Expected: FAIL — the prompt still says "must AGREE on side" and "Open ONLY when structure+flow agree."

- [ ] **Step 3: Rewrite the quorum rules**

In `src/agent/runtime.rs`, replace the `CORE RULE 3` line:

Old:
```
3. Quorum: price structure (card) + flow (news sentiment+count) must AGREE on side. Funding/OI = telemetry only.
```
New (one line):
```
3. Quorum: price structure (card) + flow (news sentiment+count). Directional flow that AGREES strengthens the thesis; directional flow that OPPOSES the side is a reason to pass; neutral or absent flow (sentiment 0) does not vote, and structure may stand alone. Funding/OI = telemetry only.
```

Then change the first sentence of `CORE RULE 4`:

Old:
```
4. Open ONLY when structure+flow agree. Stop < 1 round-trip refused; cost-warn trades, you judge.
```
New:
```
4. Open when structure is valid and flow does not oppose it. Stop < 1 round-trip refused; cost-warn trades, you judge.
```

- [ ] **Step 4: Run the test to verify it passes**

Run: `cargo test --lib --jobs 2 agent::runtime::tests::neutral_flow_does_not_veto_structure`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add src/agent/runtime.rs
git commit -m "fix(prompt): treat neutral flow as an abstention, not a required vote"
```

---

### Task 4: Warn on starved flow and pin the majors' spread distributions

**Files:**
- Modify: `src/agent/perception.rs` (add a `tracing::warn!` in `judge_news` after relevance selection)
- Test: `src/agent/perception.rs` `mod tests`

**Interfaces:**
- Consumes: `relevant_titles(...)` from Task 1; `candidates: &[Headline]`.
- Produces: no new symbols; a warning line when a multi-headline coin selects nothing.

- [ ] **Step 1: Write the failing test**

Append to `mod tests` in `src/agent/perception.rs`:

```rust
    /// The configured watchlist is the three most-covered coins. Their ranking
    /// mass spreads across twelve options, so the count-relative test must keep
    /// a flow reading for each. The vectors are the top-12 probabilities
    /// observed on the 2026-12-14 tape (rounded).
    #[tokio::test]
    async fn the_covered_majors_keep_a_flow_reading() {
        use std::collections::HashMap;

        let cases: [(&str, [f64; 12]); 3] = [
            ("BTCUSDT", [0.135, 0.122, 0.122, 0.112, 0.099, 0.083, 0.077, 0.075, 0.062, 0.050, 0.031, 0.028]),
            ("ETHUSDT", [0.242, 0.150, 0.130, 0.110, 0.095, 0.080, 0.060, 0.050, 0.040, 0.025, 0.010, 0.008]),
            ("XRPUSDT", [0.207, 0.160, 0.140, 0.120, 0.100, 0.080, 0.060, 0.050, 0.040, 0.025, 0.010, 0.008]),
        ];

        for (coin, probs) in cases {
            let labels: Vec<String> = (1..=12).map(|i| format!("h{i}")).collect();
            let probabilities: HashMap<String, f64> = labels
                .iter()
                .cloned()
                .zip(probs)
                .collect();
            let judge = FakeJudge {
                choice: Some(ChoiceOutcome {
                    label: "h1".into(),
                    confidence: probs[0],
                    probabilities,
                }),
                score_probabilities: Some(vec![0.0, 0.0, 0.0, 0.0, 1.0]),
                ..Default::default()
            };
            let candidates: Vec<crate::market::rss_news::Headline> = (1..=12)
                .map(|i| crate::market::rss_news::Headline {
                    title: format!("{coin} headline {i}"),
                    ts: 0,
                })
                .collect();

            let judgement = judge_news(&judge, coin, &candidates).await.unwrap();

            assert!(
                !judgement.relevant.is_empty(),
                "{coin} lost its flow reading: {:?}",
                judgement.relevant
            );
            assert!(
                judgement.sentiment > 0.0,
                "{coin} must read the directional score: {}",
                judgement.sentiment
            );
        }
    }
```

- [ ] **Step 2: Run the test to verify it fails**

Run: `cargo test --lib --jobs 2 agent::perception::tests::the_covered_majors_keep_a_flow_reading`
Expected: FAIL only if Task 1 is not yet applied (it should already PASS after Task 1). If it passes, treat this step as the confirmation that Task 1 covers the majors, and continue to Step 3 for the warning.

- [ ] **Step 3: Add the starvation warning**

In `judge_news`, immediately after the Task 1 `let relevant = relevant_titles(...);` line, add:

```rust
    if relevant.is_empty() && candidates.len() > 1 {
        // A coin with headlines but no discriminating option means the flow
        // channel has abstained. Log it: a silent abstention on every cycle is
        // how the 2026-12-14 deadlock stayed invisible.
        tracing::warn!(
            coin,
            candidates = candidates.len(),
            "news relevance selected nothing; flow reads neutral"
        );
    }
```

- [ ] **Step 4: Run the perception tests and clippy**

Run: `cargo test --lib --jobs 2 agent::perception`
Expected: PASS.

Run: `cargo clippy --all-targets --jobs 2 -- -D warnings`
Expected: PASS (no unused `NEWS_RELEVANCE_THRESHOLD`, no dead code).

- [ ] **Step 5: Commit**

```bash
git add src/agent/perception.rs
git commit -m "feat(perception): warn on starved flow and pin the majors' spread ranking"
```

---

## Verification (after all tasks)

- [ ] `cargo test --lib --jobs 2` — full library suite passes.
- [ ] `cargo clippy --all-targets --jobs 2 -- -D warnings` — clean.
- [ ] Manual check on a fresh cycle: `grep "news relevance selected nothing" data/logs/autobees.log.<today>` should be rare, and BTC/ETH/XRP should now produce a direction judgement (`news direction coin="BTCUSDT" ...`) instead of ending at an empty relevance set.
- [ ] Watch one decision: the `reviewed` gate text must no longer say "flow absent" purely because the coin is heavily covered.

## Notes / out of scope

- This plan does **not** loosen the playbook's `vol_ratio ≥ 1.5×` threshold; it only removes the contradiction about who owns it. If trade frequency is still too low after these fixes, raising the threshold question is a separate, owner-approved decision.
- No changes to execution refusals, risk limits, or order integrity.
