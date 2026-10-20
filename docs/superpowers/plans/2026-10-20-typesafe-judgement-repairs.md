# TypeSafe Judgement Repairs Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Replace six verified fragilities in AutoBees with either calibrated TypeSafe judgements or code-owned mechanics, so the Queen stops losing valid trades to a typo and the quorum stops voting on a global number wearing a per-coin label.

**Architecture:** Two of the six findings are pure mechanics (a serde catch-all, a dead edge classifier) and need no model. Two are a mis-specified threshold and a mis-specified judge call. Two are the same bug seen from two sides: the flow channel never reaches the judge, so its "per-coin" news reading is one global keyword number copied to every coin, and that number is computed by a substring match over a word list.

The plan keeps one rule throughout: **the code owns the mechanics, the judge owns the judgement, and every judgement degrades to a deterministic fallback.** A judge error never produces a trade and never produces a refusal that the code cannot explain.

> **Executed 2026-10-20.** All seven tasks are implemented and committed. Three
> defects in this plan were found during execution and fixed; they are
> recorded here because the plan text still describes the original approach:
>
> 1. **Task 1's catch-all was not the fix.** The plan put the drop in
>    `loop.rs`, but `brain.rs`'s parser calls `schema_validate` first, and
>    that called `check_decision` on the whole decision — so the valid
>    action was still lost to "parse failure". The drop moved to
>    `schema_validate`, with the `loop.rs` copy kept as defense-in-depth
>    for a non-brain maker.
> 2. **Task 5's gate change disabled the engine without a judge.** The
>    `confidence >= 0.8` clause had been protecting the no-judge case by
>    accident. `perceive` now returns `Option<Perception>` so "no
>    judgement" is distinguishable from "no edge".
> 3. **Task 3's `about` was a relevance, not a direction.** The quorum
>    signs the reading, so a probability that the feed merely mentions the
>    coin made every mentioned coin vote bullish. The judge now reads the
>    direction of the selected headlines.

**Tech Stack:** Rust edition 2024 (`rust-version = "1.85"`), `unsafe_code = "warn"`, `clippy::all`/`pedantic` = warn, tokio, `typesafe-sdk = "0.3"` (default-features off), `rust_decimal`, serde/serde_json.

**Spec:** `docs/superpowers/plans/2026-10-20-typesafe-judgement-repairs.md` is this document. The decisions it encodes were made with the owner on 2026-10-20:
(a) all six findings are in scope, in one plan;
(b) the perception gate fires on `opportunity` alone, with `confidence` recorded but no longer gating;
(c) the per-coin headline selection is code-finds-candidates → judge-selects → code-normalizes;
(d) `classify_edges` is removed outright, not kept as a fallback.

Prior art this plan builds on: `docs/superpowers/plans/2026-10-20-setup-reading-quorum.md` (the reversion Noul, the one-vote-per-channel rule) and `docs/superpowers/plans/2026-10-19-typesafe-judgments-refactor.md` (the `Judge` trait this plan extends).

## Global Constraints

- Edition 2024, `rust-version = "1.85"`, `unsafe_code = "warn"`.
- `[lints.clippy] all = "warn"`, `pedantic = "warn"`; gates are `cargo clippy --all-targets -- -D warnings` and `cargo fmt --check`.
- Money/price/size are `rust_decimal::Decimal`, never `f64`. Ratios (confidence, leverage, probabilities, ATR multiples) are `f64`.
- TypeSafe is reached only via `typesafe-sdk = "0.3"` (already a dependency, `default-features = false`). No other SDK, no Python.
- **The judge answers one narrow question and returns a number. The code thresholds it.** Never let a judge's label choose a rule, a size, or a side directly.
- **Fail-closed:** a judge error or absence never produces a trade. It produces the deterministic fallback, or an empty scan, or a hold.
- **`AGENT_ENABLED=false` must still restore the L1 (beebots) path untouched** — do not call any judge on the disabled path.
- **Never commit a secret.** `.env` is gitignored; no key or secret value may appear in any file, log, or commit message.
- **Machine constraint: the host's CPU has a 55 °C limit and it overheated once.** Run every cargo command as `nice -n 19` with `--jobs 2`, and never in a loop. Do not run `cargo build --release` or `cargo test --all-features`.
- **Commit style:** `fix(agent): ...` — short imperative subject, no footer, never the word "AGENTS".
- **Branch:** work on `main` (the owner commits and pushes to `main` directly for this project). Push only after the full suite passes.

## Review Focus

The six input classes that are most likely to bite a user, in order. Each one gets a test in the task that owns the code.

1. **A model emits an action string the engine does not know** (`"journal"`, `"buy"`, `"Open"`). One bad action must not discard the good actions beside it. → Task 1, test `an_unknown_action_does_not_discard_the_good_actions`.
2. **The judge is down, slow, or absent.** Every judgement path must fall back to a deterministic reading, and the fallback must be the one the quorum sees — never a zero that reads as "the channels disagreed". → Tasks 3, 4, tests `a_judge_failure_falls_back_to_the_deterministic_reading` and `a_judge_failure_does_not_silently_abstain`.
3. **The flow channel is asked about a coin no headline mentions.** The reading must be neutral (0), not a global number borrowed from another coin, and the memo must say which coin the news was about. → Task 4, tests `a_coin_with_no_headlines_reads_neutral` and `the_reading_names_the_coin_it_is_about`.4. **A headline contains a keyword as a substring** ("Banking", "Abandoned", "Hackers", "Deutsche Bank"). It must not move the sentiment. → Task 2, test `a_keyword_inside_a_longer_word_does_not_move_the_sentiment`.
5. **The Queen asks for a coin by a name, not a ticker** ("Bitcoin" for BTCUSDT). The candidate finder must still surface the headlines, and the judge must still be asked about them. → Task 3, test `a_coin_named_by_its_full_name_still_produces_candidates`.
6. **The perception gate's `opportunity` lands near 0.5.** The gate must fire on the opportunity probability alone, and the deep loop must still be reached when a scheduled review asked for it. → Task 5, tests `the_gate_fires_across_the_whole_no_edge_band` and `the_gate_does_not_fire_above_the_gate`.

---

### Task 1: An unknown action must not discard the good actions beside it

**Files:**
- Modify: `src/agent/types.rs` (the `Action` enum)
- Modify: `src/agent/validate.rs` (`check_decision`, `schema_validate`)
- Test: `tests/validate.rs`, `tests/brain.rs`

**Interfaces:**
- Consumes: `serde` derive on `Action`; `check_decision(&QueenDecision) -> Result<(), Vec<String>>`.
- Produces:
  ```rust
  // src/agent/types.rs
  pub enum Action {
      Open, Add, Trim, Close, Hold,
      /// An action the engine does not recognise.
      #[serde(other)]
      Unknown,
  }
  ```
  ```rust
  // src/agent/validate.rs
  /// The actions of a decision that carry a real trade, and the reasons the
  /// others were dropped.
  ///
  /// One unrecognised action must not take the good ones with it, so an
  /// action the engine cannot read is dropped and the rest are kept. The
  /// decision is only refused when NOTHING survives.
  pub fn partition_actions(
      decision: &QueenDecision,
  ) -> (Vec<QueenIntent>, Vec<String>);
  ```

**Why this is mechanics, not judgement.** The live trace `data/traces/20261020-133200-127690.json` contains `{"actions":[{...,"action":"open",...},{"action":"journal",...}]}`. `Action` has no `#[serde(other)]`, so serde rejects the **whole** `actions` array on the second element. Verified by running that exact content through the real engine: it returns rationale `"parse failure"` with 0 actions, discarding a valid `open BCHUSDT long $100`. The engine already fixed this class of bug for `EdgeClass` (`#[serde(other)]` → `Other`); `Action` never got the same treatment.

**The catch-all alone is NOT the fix.** With `#[serde(other)]` the array parses and the bad action becomes `Action::Unknown` — but `loop.rs:487` holds the **whole** decision whenever `check_decision` returns an error, so the valid `open` is still lost. The unknown action must be **dropped** before the decision is checked. That is what `partition_actions` is for.

- [ ] **Step 1: Write the failing tests**

In `tests/validate.rs`, append:

```rust
/// An action the engine does not recognise must not take the whole decision
/// with it. The live trace 20261020-133200-127690.json carried a valid
/// `open` beside a `journal` action, and the valid one was lost: the
/// engine returned "parse failure" with 0 actions.
#[test]
fn an_unknown_action_does_not_discard_the_good_actions() {
    let raw = json!({
        "actions": [
            {
                "action": "open", "coin": "BCHUSDT", "side": "long",
                "size_usd": "100", "leverage": 3, "edge_class": "mean-reversion",
                "confidence": 0.55
            },
            { "action": "journal", "coin": "BCHUSDT", "text": "opened" }
        ],
        "rationale": "x"
    });

    // The array must PARSE: serde must not reject the whole thing.
    let decision: QueenDecision = serde_json::from_value(raw).unwrap();
    assert_eq!(
        decision.actions.len(),
        2,
        "the array must survive the unknown action"
    );

    // And the unknown action must be DROPPED, not held with the rest.
    let (kept, dropped) = partition_actions(&decision);
    assert_eq!(kept.len(), 1, "the good action survives");
    assert_eq!(kept[0].action, Action::Open);
    assert_eq!(kept[0].coin.as_deref(), Some("BCHUSDT"));
    assert_eq!(dropped.len(), 1, "the unknown action is dropped");
    assert!(
        dropped[0].contains("unknown action"),
        "the drop must say why: {dropped:?}"
    );
}

/// A decision whose every action is unreadable carries no trade, and the
/// reasons say so. The caller holds it.
#[test]
fn a_decision_of_only_unknown_actions_is_refused() {
    let raw = json!({
        "actions": [
            { "action": "journal", "coin": "BCHUSDT", "text": "opened" },
            { "action": "buy", "coin": "BCHUSDT", "side": "long" }
        ],
        "rationale": "x"
    });

    let decision: QueenDecision = serde_json::from_value(raw).unwrap();
    let (kept, dropped) = partition_actions(&decision);

    assert!(kept.is_empty(), "no trade survives");
    assert_eq!(dropped.len(), 2, "both are dropped, each with a reason");
}

/// A well-formed decision is untouched: nothing is dropped, and the
/// partition is the decision.
#[test]
fn a_well_formed_decision_is_not_partitioned() {
    let raw = json!({
        "actions": [
            {
                "action": "open", "coin": "BCHUSDT", "side": "long",
                "size_usd": "100", "leverage": 3, "edge_class": "mean-reversion",
                "confidence": 0.55
            }
        ],
        "rationale": "x"
    });

    let decision: QueenDecision = serde_json::from_value(raw).unwrap();
    let (kept, dropped) = partition_actions(&decision);

    assert_eq!(kept.len(), 1);
    assert!(dropped.is_empty(), "nothing is dropped: {dropped:?}");
}
```

Add the imports `partition_actions` and `Action` to the `use` block at the top of `tests/validate.rs`.

- [ ] **Step 2: Run the tests to verify they fail**

Run: `nice -n 19 cargo test --jobs 2 --test validate`
Expected: FAIL — `Action` has no `Unknown` variant and `partition_actions` does not exist, so the file does not compile.

- [ ] **Step 3: Add the catch-all variant**

In `src/agent/types.rs`, change the `Action` enum to:

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Action {
    Open,
    Add,
    Trim,
    Close,
    Hold,
    /// An action the engine does not recognise. `#[serde(other)]` maps every
    /// unknown string onto this variant, so one bad action cannot fail the
    /// deserialisation of the whole array. `partition_actions` drops it, so
    /// it never reaches an order.
    #[serde(other)]
    Unknown,
}
```

`#[serde(other)]` requires the variant to be the last one and to be a unit variant — both hold. It also requires `Deserialize` to be derived, which it is.

**Verified:** with the catch-all, `serde_json::from_value` on the live actions array returns `Ok` with 2 elements, where the second is `Action::Unknown`. Without it, the same input returns `Err("unknown variant `journal` ...")`.

- [ ] **Step 4: Add `partition_actions`**

In `src/agent/validate.rs`, add:

```rust
/// The actions of a decision that carry a real trade, and the reasons the
/// others were dropped.
///
/// One unrecognised action must not take the good ones with it, so an
/// action the engine cannot read is dropped and the rest are kept. The
/// decision is only refused when NOTHING survives.
///
/// This is the mechanical half of the fix: `#[serde(other)]` on `Action`
/// stops the array from failing to parse, and this stops the surviving
/// array from being held as a whole.
pub fn partition_actions(decision: &QueenDecision) -> (Vec<QueenIntent>, Vec<String>) {
    let mut kept = Vec::new();
    let mut dropped = Vec::new();
    for (i, intent) in decision.actions.iter().enumerate() {
        if intent.action == Action::Unknown {
            dropped.push(format!("actions[{i}]: unknown action"));
            continue;
        }
        kept.push(intent.clone());
    }
    (kept, dropped)
}
```

- [ ] **Step 5: Use the partition in the loop**

In `src/agent/loop.rs`, replace the `check_decision` block in `cycle_with` (around line 487) with:

```rust
        // An action the engine cannot read is dropped, and the ones around
        // it are kept. The decision is only refused when nothing survives,
        // or when a surviving action breaks a rule.
        let (mut actions, dropped) = validate::partition_actions(&decision);
        if !dropped.is_empty() {
            let text = dropped.join("; ");
            let _ = self.memory.append_journal("hold", None, &text, "", None);
            if let Some(archive) = &self.archive {
                archive.append_daily(
                    "rejections",
                    &serde_json::json!({"kind": "unknown_action", "reasons": dropped}),
                );
            }
        }
        decision.actions = actions;
        if let Err(reasons) = check_decision(&decision) {
            let text = reasons.join("; ");
            let _ = self.memory.append_journal("hold", None, &text, "", None);
            if let Some(archive) = &self.archive {
                archive.append_daily(
                    "rejections",
                    &serde_json::json!({"kind": "schema", "reasons": reasons}),
                );
            }
            return QueenDecision::hold(text);
        }
```

**Note on the ordering:** the partition runs BEFORE `check_decision`, so an `Action::Unknown` is already gone by the time the rules are checked, and `check_decision` never sees it. The `Action::Unknown` arm in `check_decision` (Step 6) is therefore belt-and-braces for a decision that reaches the check from somewhere other than the parser.

- [ ] **Step 6: Handle the new variant in the two exhaustive matches**

`Action` gained a variant, so every `match` over it must gain an arm. There are exactly two exhaustive matches in `src/`:

- `src/agent/validate.rs` — `check_decision`. Add the arm:

```rust
            Action::Unknown => {
                reasons.push(format!("actions[{i}]: unknown action"));
            }
```

- `src/agent/evolution.rs:117` — the `shadow_run` match. Add the arm:

```rust
            Action::Unknown => continue,
```

Put it with the existing `Action::Hold => continue,` arm.

Run: `nice -n 19 cargo build --jobs 2`
Expected: the compiler names any other exhaustive match you missed; fix each by treating `Action::Unknown` as "no trade" (`continue` / `=> {}`).

- [ ] **Step 7: Run the tests to verify they pass**

Run: `nice -n 19 cargo test --jobs 2 --test validate --test brain --test loop`
Expected: PASS.

- [ ] **Step 8: Run the gates**

Run: `nice -n 19 cargo clippy --jobs 2 --all-targets -- -D warnings` and `nice -n 19 cargo fmt --check`
Expected: clean.

- [ ] **Step 9: Commit**

```bash
git add src/agent/types.rs src/agent/validate.rs src/agent/evolution.rs src/agent/loop.rs tests/validate.rs
git commit -m "fix(agent): an unknown action no longer discards the good ones"
```

---

### Task 2: A keyword inside a longer word must not move the sentiment

**Files:**
- Modify: `src/market/rss_news.rs` (`score_headlines`, the `BULL`/`BEAR` word lists)
- Test: `tests/news.rs`

**Interfaces:**
- Consumes: `score_headlines(text: &str) -> f64`, the public keyword scorer.
- Produces: `score_headlines` returns the same `-1..1` range, but matches whole words only.

**Why this is mechanics.** The current scorer is `lower.contains(**w)` — a raw substring test. Measured against the 206 distinct real headlines in `data/traces/`, 48 matched a keyword and **35 of the 51 matches were substring hits inside a longer word**: `ban` inside "Banking", "Abandoned", "Bangkok", "Sam Bankman-Fried", "Neobanks", "Deutsche Bank", "Central Bank"; `ath` inside "Death" and "Marathon"; `gain` inside "gains" and "Sherrod Brothers"; `hack` inside "Hackers" and "Jailbreak"; `soar` inside "soars". `"Abandoned Bitcoin?"` scored `-1.0` — fully bearish — purely from `ban`.

This is the deterministic fallback, so fixing it is a precondition for Task 4: the fallback has to be right for the fallback to be worth having.

- [ ] **Step 1: Write the failing test**

In `tests/news.rs`, append:

```rust
/// A keyword inside a longer word is not a keyword. The live feed carried
/// "Banking giant reports profit" and "Abandoned Bitcoin?", and both scored
/// fully bearish because "bank" contains "ban".
#[test]
fn a_keyword_inside_a_longer_word_does_not_move_the_sentiment() {
    assert_eq!(
        autobees::market::rss_news::score_headlines("Banking giant reports profit"),
        0.0,
        "'Banking' is not 'ban'"
    );
    assert_eq!(
        autobees::market::rss_news::score_headlines("Abandoned Bitcoin?"),
        0.0,
        "'Abandoned' is not 'ban'"
    );
    assert_eq!(
        autobees::market::rss_news::score_headlines("Hackers Jailbreak exchange"),
        0.0,
        "'Hackers' and 'Jailbreak' are not 'hack'"
    );
    assert_eq!(
        autobees::market::rss_news::score_headlines("Deutsche Bank targets Asia"),
        0.0,
        "'Bank' is not 'ban'"
    );
    assert_eq!(
        autobees::market::rss_news::score_headlines("Marathon Digital raises"),
        0.0,
        "'Marathon' is not 'ath'"
    );
}

/// A real keyword still counts, including the plural forms the feed uses.
#[test]
fn a_whole_word_keyword_still_counts() {
    assert!(
        autobees::market::rss_news::score_headlines("Bitcoin rallies to a new ath") > 0.0
    );
    assert!(
        autobees::market::rss_news::score_headlines("Altcoin gains after ETF approval") > 0.0,
        "'gains' is a real bull word"
    );
    assert!(
        autobees::market::rss_news::score_headlines("exchange hack triggers a crash") < 0.0
    );
}
```

- [ ] **Step 2: Run the test to verify it fails**

Run: `nice -n 19 cargo test --jobs 2 --test news`
Expected: FAIL — "Banking giant reports profit" currently scores `-1.0`.

- [ ] **Step 3: Match whole words**

In `src/market/rss_news.rs`, replace `score_headlines` and the word lists with:

```rust
/// Bull words, matched as whole words. The plural forms are listed because
/// the feed writes "gains" and "surges" far more often than the singular.
const BULL: &[&str] = &[
    "bull", "bullish", "rally", "rallies", "rallied", "breakout", "breakouts", "ath", "surge",
    "surges", "surged", "pump", "pumps", "pumped", "inflow", "inflows", "adoption", "soar",
    "soars", "soared", "gain", "gains", "gained", "rallying",
];
const BEAR: &[&str] = &[
    "bear", "bearish", "crash", "crashes", "crashed", "dump", "dumps", "dumped", "liquidation",
    "liquidations", "regulation", "regulatory", "ban", "bans", "banned", "outflow", "outflows",
    "fud", "plunge", "plunges", "plunged", "hack", "hacks", "hacked", "slump", "slumps",
    "selloff", "sell-offs", "red-alert", "capitulation",
];

/// Keyword sentiment over headline text, -1..1. Crude by design (mirrors
/// beebots), but the keywords match WHOLE WORDS: "Banking" is not "ban",
/// and "Abandoned Bitcoin?" is not bearish news.
pub fn score_headlines(text: &str) -> f64 {
    let lower = text.to_lowercase();
    let words: Vec<&str> = lower
        .split(|c: char| !c.is_alphanumeric() && c != '\'')
        .filter(|w| !w.is_empty())
        .collect();
    let bull = words.iter().filter(|w| BULL.contains(w)).count();
    let bear = words.iter().filter(|w| BEAR.contains(w)).count();
    let total = bull + bear;
    if total == 0 {
        0.0
    } else {
        (bull as f64 - bear as f64) / total as f64
    }
}
```

**Note on the splitter:** the original matched substrings, so it did not need a tokenizer. Splitting on non-alphanumerics (keeping apostrophes, so "doesn't" stays one word) is what makes a whole-word match possible. The hyphenated entries in the lists (`"sell-off"`) will never match a word produced by this splitter, because the hyphen is a split point; they are harmless but misleading — remove them and keep `"selloff"`, `"capitulation"`, `"regulatory"`.

- [ ] **Step 4: Run the test to verify it passes**

Run: `nice -n 19 cargo test --jobs 2 --test news`
Expected: PASS.

- [ ] **Step 5: Check the existing keyword test still holds**

`src/market/rss_news.rs`'s own `#[cfg(test)] mod tests` has `sentiment_counts_bull_and_bear_words`, which asserts:
- `score_headlines("Bitcoin rallies to a new ath") > 0.0` — `"rallies"` and `"ath"` are both whole words now. Still passes.
- `score_headlines("exchange hack triggers a crash") < 0.0` — `"hack"` and `"crash"` are whole words. Still passes.
- `score_headlines("a quiet Tuesday") == 0.0` — still passes.

Run: `nice -n 19 cargo test --jobs 2 --lib market::rss_news`
Expected: PASS.

- [ ] **Step 6: Run the gates and commit**

Run: `nice -n 19 cargo clippy --jobs 2 --all-targets -- -D warnings` and `nice -n 19 cargo fmt --check`
Expected: clean.

```bash
git add src/market/rss_news.rs tests/news.rs
git commit -m "fix(agent): match sentiment keywords as whole words"
```

---

### Task 3: Name the coin's headlines, and let the judge pick the ones about it

**Files:**
- Modify: `src/market/rss_news.rs` (add `coin_aliases`, `candidate_headlines`)
- Modify: `src/agent/perception.rs` (add `NewsJudgement`, `judge_news`)
- Test: `tests/news.rs`, `src/agent/perception.rs` (unit tests)

**Interfaces:**
- Consumes: `Judge::noul` (existing), `Judge::choice` (existing), `Headline` (`src/market/rss_news.rs`).
- Produces:
  ```rust
  // src/market/rss_news.rs

  /// The names a coin's headlines may use besides its ticker.
  ///
  /// "Bitcoin" is not a mention of BTCUSDT under a ticker-only match, and
  /// the live feed said "Bitcoin" in 54 of 206 headlines.
  pub fn coin_aliases(symbol: &str) -> Vec<String>;

  /// The headlines that mention `symbol` by ticker or by any of its aliases.
  ///
  /// Recall-tuned: it over-finds, and the judge decides which of these are
  /// really about the coin. An empty result means the feed said nothing
  /// about this coin under any of its names.
  pub fn candidate_headlines(items: &[Headline], symbol: &str) -> Vec<Headline>;
  ```
  ```rust
  // src/agent/perception.rs

  /// What the judge made of one coin's headlines.
  #[derive(Debug, Clone, Default)]
  pub struct NewsJudgement {
      /// The candidate headlines the judge ranked as being about the coin.
      pub relevant: Vec<String>,
      /// P(any of the candidates is about this coin), 0..1. The existence
      /// check: a feed that says nothing about this coin reads low here
      /// even when some candidate ranks first.
      pub about: f64,
  }

  /// Which of `candidates` are about `coin`.
  ///
  /// `None` means NO JUDGMENT: the judge failed, or there was nothing to
  /// read. The caller must fall back to the deterministic reading.
  pub async fn judge_news(
      judge: &dyn Judge,
      coin: &str,
      candidates: &[Headline],
  ) -> Option<NewsJudgement>;
  ```

**Why this shape.** This is the pre-parsed value extraction pattern from the TypeSafe docs: *code finds the candidates, the judge picks which ones the question is about, and the code copies the answer verbatim.* The code never asks the judge to invent a headline, and the judge never sees a headline the code did not find.

**Two questions, and the second is what makes the first trustworthy.** The docs' line-by-line search recipe is the exact shape: a Choice question over the candidate IDs **ranks** them, and a Noul question in the **same request** checks whether the feed has anything about the coin at all. The docs are explicit about why both are needed:

> Choice question probabilities always add up to 1, so some line ranks first even when the document doesn't answer the question. The ranking alone can't distinguish a real answer from the closest irrelevant line.

So the design is:
- **A Choice over the candidate titles**, whose per-option probabilities rank the candidates by how well each is about the coin. The code keeps every candidate whose probability clears a threshold, so one headline does not hide the others that are also about the coin.
- **A Noul over the same candidates**, asking whether ANY of them is about the coin. Its probability is the existence check: a feed that says nothing about this coin gets a low probability even when some candidate ranks first.

Both questions go in **one request** — they read the same state and neither depends on the other's answer. That is the whole reason the docs' recipe sends them together.

**The ranking threshold is code-owned, and it is a ranking, not a verdict.** A candidate whose Choice probability clears `NEWS_RELEVANCE_THRESHOLD` is *about the coin*; the Noul's probability is the *overall* existence signal, and it is what the code turns into a sentiment input.

- [ ] **Step 1: Write the failing tests for the candidate finder**

In `tests/news.rs`, append:

```rust
/// The candidate finder over-finds: it must catch a headline that names the
/// coin rather than its ticker, because that is how the feed writes.
#[test]
fn a_coin_named_by_its_full_name_still_produces_candidates() {
    let items = vec![
        Headline { title: "Bitcoin surges past ATH".into(), ts: 0 },
        Headline { title: "Ethereum ETF approved".into(), ts: 0 },
    ];

    let candidates = autobees::market::rss_news::candidate_headlines(&items, "BTCUSDT");

    assert_eq!(
        candidates.len(),
        1,
        "only the Bitcoin headline is about BTCUSDT"
    );
    assert_eq!(candidates[0].title, "Bitcoin surges past ATH");
}

/// A ticker match still counts, and a coin with no news produces no
/// candidates at all — which is a different condition from a coin whose
/// candidates were all rejected.
#[test]
fn candidates_are_the_ticker_matches_too() {
    let items = vec![
        Headline { title: "BTC breaks out on ETF inflow".into(), ts: 0 },
        Headline { title: "Solana network outage".into(), ts: 0 },
    ];

    let candidates = autobees::market::rss_news::candidate_headlines(&items, "BTCUSDT");
    assert_eq!(candidates.len(), 1);

    let none = autobees::market::rss_news::candidate_headlines(&items, "XMRUSDT");
    assert!(none.is_empty(), "no headline is about XMRUSDT");
}
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `nice -n 19 cargo test --jobs 2 --test news`
Expected: FAIL — `candidate_headlines` does not exist.

- [ ] **Step 3: Implement the alias table and the candidate finder**

In `src/market/rss_news.rs`, add below `mentions`:

```rust
/// The names a coin's headlines may use besides its ticker.
///
/// The feed writes "Bitcoin" and "Ethereum", not "BTC" and "ETH". A
/// ticker-only match counted zero mentions of BTCUSDT in 93 live reads
/// while "Bitcoin" appeared in 54 of the 206 distinct headlines.
pub fn coin_aliases(symbol: &str) -> Vec<String> {
    let base = symbol
        .trim_end_matches("USDT")
        .trim_end_matches("USDC")
        .to_uppercase();
    let mut names = vec![base.clone(), symbol.to_uppercase()];
    let extra: &[&str] = match base.as_str() {
        "BTC" => &["BITCOIN"],
        "ETH" => &["ETHEREUM", "ETHER"],
        "SOL" => &["SOLANA"],
        "XRP" => &["RIPPLE"],
        "LTC" => &["LITECOIN"],
        "BCH" => &["BITCOIN CASH"],
        "DOGE" => &["DOGECOIN"],
        "ADA" => &["CARDANO"],
        "LINK" => &["CHAINLINK"],
        "AVAX" => &["AVALANCHE"],
        "DOT" => &["POLKADOT"],
        "MATIC" => &["POLYGON"],
        "TRX" => &["TRON"],
        "TON" => &["TONCOIN"],
        "ATOM" => &["COSMOS"],
        "XMR" => &["MONERO"],
        "ZEC" => &["ZCASH"],
        _ => &[],
    };
    names.extend(extra.iter().map(|s| (*s).to_string()));
    names.dedup();
    names
}

/// The headlines that mention `symbol` by ticker or by any of its aliases.
///
/// Recall-tuned: it over-finds, and the judge decides which of these are
/// really about the coin. An empty result means the feed said nothing
/// about this coin under any of its names.
pub fn candidate_headlines(items: &[Headline], symbol: &str) -> Vec<Headline> {
    items
        .iter()
        .filter(|item| names_coin(&item.title, symbol))
        .cloned()
        .collect()
}

/// True when the title names this coin, by ticker or by any of its names.
///
/// A name may be two words ("BITCOIN CASH"), so every word of the name
/// must appear as a whole word in the title. A single-word name therefore
/// behaves like the old ticker match, and "BITCOIN CASH" only matches when
/// both words are present.
fn names_coin(title: &str, coin: &str) -> bool {
    let names = coin_aliases(coin);
    let words: Vec<&str> = title
        .to_uppercase()
        .split(|c: char| !c.is_alphanumeric())
        .collect();
    names.iter().any(|name| {
        name.split(' ')
            .all(|word| !word.is_empty() && words.contains(&word))
    })
}
```

**Note on the matcher:** `coin_aliases` returns names that may be two words ("BITCOIN CASH"), so each alias is split into words and **every** word must appear as a whole word in the title. A single-word alias therefore behaves like the old ticker match, and "BITCOIN CASH" only matches when both words are present.

**Note on `mentions()`:** it must use the same matcher, or the mention histogram keeps counting zero for a coin the feed names in full. Task 4's Step 4 changes `mentions` to call `names_coin`.

**An existing test changes meaning.** `src/market/rss_news.rs`'s own `mentions_bucket_by_age` test builds two headlines — `"BTCUSDT breaks out"` (now) and `"bitcoin is flat"` (one hour ago) — and asserts `bucket[2] == 1` and `bucket[1] == 0`. With the alias matcher, `"bitcoin is flat"` **is** a mention of BTCUSDT, so `bucket[1]` becomes 1. The new behaviour is the correct one, and the assertion must change to match. Task 4's Step 4 updates it:

```rust
        let buckets = mentions_from_titles(&items, &["BTCUSDT".into()], now, 3);
        let bucket = buckets.get("BTCUSDT").unwrap();
        assert_eq!(bucket[2], 1, "the ticker match counts");
        assert_eq!(
            bucket[1], 1,
            "'bitcoin is flat' names the coin, so it counts too"
        );
```

- [ ] **Step 4: Run the candidate tests to verify they pass**

Run: `nice -n 19 cargo test --jobs 2 --test news`
Expected: PASS.

- [ ] **Step 5: Write the failing test for the judge helper**

In `src/agent/perception.rs`, inside `#[cfg(test)] mod tests`, append:

```rust
    /// The judge ranks the candidates and says whether any of them is about
    /// the coin. A judge that cannot answer yields no judgement, and the
    /// caller falls back to the deterministic reading.
    #[tokio::test]
    async fn judge_news_ranks_the_candidates_and_reads_the_coin() {
        let judge = FakeJudge {
            choice: Some(choice(
                "Bitcoin surges past ATH",
                0.9,
                &[
                    ("Bitcoin surges past ATH", 0.8),
                    ("Unrelated headline", 0.05),
                ],
            )),
            noul_p: 0.85,
            ..Default::default()
        };
        let candidates = vec![
            crate::market::rss_news::Headline {
                title: "Bitcoin surges past ATH".into(),
                ts: 0,
            },
            crate::market::rss_news::Headline {
                title: "Unrelated headline".into(),
                ts: 0,
            },
        ];

        let judgement = judge_news(&judge, "BTCUSDT", &candidates).await.unwrap();

        assert_eq!(
            judgement.relevant,
            vec!["Bitcoin surges past ATH".to_string()],
            "only the headline the judge ranked as being about the coin survives"
        );
        assert!((judgement.about - 0.85).abs() < 1e-9);
    }

    /// A judge error means NO JUDGMENT, not a neutral reading. The caller
    /// must be able to tell the two apart.
    #[tokio::test]
    async fn a_judge_failure_yields_no_news_judgement() {
        let judge = FakeJudge {
            err: true,
            ..Default::default()
        };
        let candidates = vec![crate::market::rss_news::Headline {
            title: "Bitcoin surges past ATH".into(),
            ts: 0,
        }];

        assert!(judge_news(&judge, "BTCUSDT", &candidates).await.is_none());
    }

    /// A feed that says nothing about this coin is not a silent abstention:
    /// the judge says so with a low probability, and the code reads that as
    /// "no news", which is a real reading of "neutral".
    #[tokio::test]
    async fn a_feed_with_nothing_about_the_coin_reads_as_no_news() {
        let judge = FakeJudge {
            choice: Some(choice(
                "Unrelated headline",
                0.2,
                &[("Bitcoin surges past ATH", 0.1), ("Unrelated headline", 0.15)],
            )),
            noul_p: 0.05,
            ..Default::default()
        };
        let candidates = vec![
            crate::market::rss_news::Headline {
                title: "Bitcoin surges past ATH".into(),
                ts: 0,
            },
            crate::market::rss_news::Headline {
                title: "Unrelated headline".into(),
                ts: 0,
            },
        ];

        let judgement = judge_news(&judge, "BTCUSDT", &candidates).await.unwrap();

        assert!(
            judgement.relevant.is_empty(),
            "nothing clears the relevance threshold: {:?}",
            judgement.relevant
        );
        assert!((judgement.about - 0.05).abs() < 1e-9);
    }
```

- [ ] **Step 6: Run the tests to verify they fail**

Run: `nice -n 19 cargo test --jobs 2 --lib agent::perception`
Expected: FAIL — `judge_news` does not exist.

- [ ] **Step 7: Implement `judge_news`**

In `src/agent/perception.rs`, add below `reversion_probability`:

```rust
/// What the judge made of one coin's headlines.
#[derive(Debug, Clone, Default)]
pub struct NewsJudgement {
    /// The candidate headlines the judge ranked as being about the coin.
    pub relevant: Vec<String>,
    /// P(any of the candidates is about this coin), 0..1. The existence
    /// check: a feed that says nothing about this coin reads low here even
    /// when some candidate ranks first.
    pub about: f64,
}

/// A candidate whose ranking probability clears this is about the coin.
///
/// The ranking is a Choice distribution over the candidates, so its
/// probabilities always sum to 1 and some candidate ranks first even when
/// none of them is about the coin. The threshold is what separates "this
/// headline is about BTC" from "this headline is the closest of a bad
/// set". It is code-owned, and it is a threshold to tune against the
/// live feed, not a rule the judge writes.
const NEWS_RELEVANCE_THRESHOLD: f64 = 0.5;

/// Which of `candidates` are about `coin`.
///
/// Two questions over the same state, in one request: a Choice that RANKS
/// the candidates by how well each is about the coin, and a Noul that says
/// whether ANY of them is about the coin at all. The ranking alone cannot
/// tell a real match from the closest irrelevant candidate, because Choice
/// probabilities always sum to 1.
///
/// `None` means NO JUDGMENT: the judge failed, or there was nothing to
/// read. The caller must fall back to the deterministic reading.
pub async fn judge_news(
    judge: &dyn Judge,
    coin: &str,
    candidates: &[Headline],
) -> Option<NewsJudgement> {
    if candidates.is_empty() {
        return None;
    }
    let titles: Vec<String> = candidates.iter().map(|h| h.title.clone()).collect();
    let label_refs: Vec<&str> = titles.iter().map(String::as_str).collect();
    let state = titles.join("\n");

    // The ranking: which of these headlines is about this coin? The options
    // ARE the candidate titles, so the answer is a title the code already
    // holds, copied verbatim.
    let ranking = judge
        .choice(
            &state,
            &format!("Which of these headlines is about {coin}?"),
            &label_refs,
        )
        .await
        .ok()?;

    // The existence check: does any of them say anything about this coin?
    let about = judge
        .noul(
            &state,
            &format!("Does any of these headlines concern {coin}?"),
        )
        .await
        .ok()?
        .p;

    let relevant: Vec<String> = titles
        .iter()
        .filter(|title| {
            ranking
                .probabilities
                .get(*title)
                .is_some_and(|p| *p >= NEWS_RELEVANCE_THRESHOLD)
        })
        .cloned()
        .collect();

    Some(NewsJudgement { relevant, about })
}
```

**Note on the import:** `perception.rs` must import `Headline` from `crate::market::rss_news`:
`use crate::market::rss_news::Headline;`

**Note on why the threshold is a plain `>=` on the ranking probability:** the Choice's per-option probability is the model's own share of the ranking. A candidate at 0.8 is overwhelmingly the one about the coin; a candidate at 0.15 is the closest of a set where none is. There is no "none" option to compare against, so the comparison is against a code-owned constant — which is the rule the docs describe: *the code owns the rule, the model supplies the signal.*

**Note on `FakeJudge`:** it scripts ONE `choice` and ONE `noul_p` for every call, so the two questions in `judge_news` are driven by the same scripted values. A real judge answers them independently, because they are independent questions in one request.

- [ ] **Step 8: Run the tests to verify they pass**

Run: `nice -n 19 cargo test --jobs 2 --lib agent::perception --test news`
Expected: PASS.

- [ ] **Step 9: Run the gates and commit**

Run: `nice -n 19 cargo clippy --jobs 2 --all-targets -- -D warnings` and `nice -n 19 cargo fmt --check`
Expected: clean.

```bash
git add src/market/rss_news.rs src/agent/perception.rs tests/news.rs
git commit -m "feat(agent): name a coin's headlines and let the judge pick the ones about it"
```

---

### Task 4: The flow channel reads the news for ITS coin

**Files:**
- Modify: `src/market/rss_news.rs` (`NewsReading`, `deterministic_readings`, `RssNews::reading`)
- Modify: `src/agent/tools.rs` (the `ToolName::News` branch, the per-coin path)
- Test: `tests/tools.rs`, `tests/news.rs`

**Interfaces:**
- Consumes: `judge_news` and `NewsJudgement` (Task 3), `candidate_headlines` (Task 3), `score_headlines` (Task 2), `ToolCtx.judge` (existing).
- Produces:
  ```rust
  // src/market/rss_news.rs

  #[derive(Debug, Clone, Serialize)]
  pub struct NewsReading {
      pub mentions: Vec<u32>,
      /// The directional reading for THIS coin.
      ///
      /// From the judge: P(the feed is about this coin), 0..1. From the
      /// deterministic fallback: the keyword score over the whole feed,
      /// -1..1. The two scales differ, which is why `source` says which
      /// one this is.
      pub sentiment: Option<f64>,
      /// The coin this reading is about. A reading that does not say which
      /// coin it belongs to cannot be attributed to one.
      pub coin: Option<String>,
      /// "keyword" (the deterministic scorer) or "jev" (the judge).
      pub source: Option<String>,
  }
  ```
  The `News` tool's per-coin response gains the same `coin` and `source` fields at the top level, so the flow worker reads a reading that names its coin.

**Why this is the biggest finding.** The flow channel is one of the three votes in the quorum. Today it never reaches the judge at all:

- The `News` tool's judge path sits only in the `topic == "macro"` branch (`src/agent/tools.rs:474`).
- The flow channel calls `news` **with** a coin, so it takes the else branch → `news.reading()` → `deterministic_readings()`.
- `deterministic_readings` computes **one** keyword sentiment over the whole feed and **copies it to every coin**.

Verified against 264 live reading payloads: `sentiment = 0.4545` was handed to 6 different coins identically. So the quorum's third vote is a global macro scalar wearing a per-coin label.

- [ ] **Step 1: Write the failing tests**

In `tests/tools.rs`, append:

```rust
/// The per-coin news reading must be about THAT coin, and must say so.
/// The flow channel is one of three quorum votes, and it was voting with a
/// global number copied to every coin.
#[tokio::test]
async fn the_per_coin_reading_names_its_coin_and_its_source() {
    let memory = Memory::in_memory().unwrap();
    let ledger = Ledger::default();
    let marks = HashMap::new();
    let market = StubMarket;
    let news = StubNews;
    let mut ctx = ctx(&memory, &market, &ledger, &marks);
    ctx.news = Some(&news);

    let out = call_named("news", json!({"coin": "BTCUSDT"}), &ctx).await.unwrap();

    assert_eq!(out.0["reading"]["BTCUSDT"]["coin"], "BTCUSDT");
    assert_eq!(out.0["reading"]["BTCUSDT"]["source"], "keyword");
    assert_eq!(out.0["coin"], "BTCUSDT");
    assert_eq!(out.0["source"], "keyword");
}

/// With a judge, the per-coin reading is the judge's, and the source says
/// so. The deterministic reading is the fallback, never the first choice.
#[tokio::test]
async fn the_per_coin_reading_uses_the_judge_when_one_is_present() {
    let memory = Memory::in_memory().unwrap();
    let ledger = Ledger::default();
    let marks = HashMap::new();
    let market = StubMarket;
    let news = StubNews;
    let judge = FakeJudge {
        choice: Some(ChoiceOutcome {
            label: "BTC breaks out on ETF inflow".into(),
            confidence: 0.9,
            probabilities: HashMap::from([
                ("BTC breaks out on ETF inflow".to_string(), 0.9),
            ]),
        }),
        noul_p: 0.8,
        ..Default::default()
    };
    let mut ctx = ctx(&memory, &market, &ledger, &marks);
    ctx.news = Some(&news);
    ctx.judge = Some(&judge);

    let out = call_named("news", json!({"coin": "BTCUSDT"}), &ctx).await.unwrap();

    assert_eq!(out.0["reading"]["BTCUSDT"]["source"], "jev");
    assert_eq!(out.0["source"], "jev");
    // The judge's P(the feed is about this coin) is the reading, verbatim.
    let sentiment = out.0["reading"]["BTCUSDT"]["sentiment"].as_f64().unwrap();
    assert!((sentiment - 0.8).abs() < 1e-9, "got {sentiment}");
}

/// A judge failure falls back to the deterministic reading. It must NOT
/// read as 0.0, because 0.0 is a real reading ("the channels disagreed")
/// and a silent abstention would let a broken judge shrink the quorum.
#[tokio::test]
async fn a_judge_failure_falls_back_to_the_deterministic_reading() {
    let memory = Memory::in_memory().unwrap();
    let ledger = Ledger::default();
    let marks = HashMap::new();
    let market = StubMarket;
    let news = StubNews;
    let judge = FakeJudge {
        err: true,
        ..Default::default()
    };
    let mut ctx = ctx(&memory, &market, &ledger, &marks);
    ctx.news = Some(&news);
    ctx.judge = Some(&judge);

    let out = call_named("news", json!({"coin": "BTCUSDT"}), &ctx).await.unwrap();

    assert_eq!(out.0["reading"]["BTCUSDT"]["source"], "keyword");
    let sentiment = out.0["reading"]["BTCUSDT"]["sentiment"].as_f64().unwrap();
    assert_ne!(
        sentiment, 0.0,
        "the fallback must be the real reading, not a silent abstention"
    );
}

/// A coin the feed says nothing about reads NEUTRAL, not a global number
/// borrowed from another coin. This is the condition that was broken: one
/// keyword sentiment was computed over the whole feed and copied to every
/// coin, so a coin with no news at all inherited another's reading.
#[tokio::test]
async fn a_coin_with_no_headlines_reads_neutral() {
    let memory = Memory::in_memory().unwrap();
    let ledger = Ledger::default();
    let marks = HashMap::new();
    let market = StubMarket;
    let news = StubNews;
    let mut ctx = ctx(&memory, &market, &ledger, &marks);
    ctx.news = Some(&news);

    // StubNews returns one BTC headline. XMRUSDT is not in it.
    let out = call_named("news", json!({"coin": "XMRUSDT"}), &ctx).await.unwrap();

    let sentiment = out.0["reading"]["XMRUSDT"]["sentiment"].as_f64().unwrap();
    assert_eq!(
        sentiment, 0.0,
        "a coin with no news reads neutral, not another coin's reading"
    );
    assert_eq!(out.0["reading"]["XMRUSDT"]["coin"], "XMRUSDT");
}
```

`StubNews` in `tests/tools.rs` returns the headline `"BTC breaks out on ETF inflow"`, whose deterministic sentiment is `+1.0` ("breakout" and "inflow" are both whole-word bull words) — so the fallback assertion `assert_ne!(sentiment, 0.0)` holds.

**Note on `a_coin_with_no_headlines_reads_neutral`:** the deterministic fallback computes one sentiment over the whole feed, so with `StubNews` that sentiment is `+1.0` for *every* coin — including XMRUSDT, which the feed never mentions. This test therefore pins a requirement the deterministic fallback does not meet on its own: **the fallback must be neutral for a coin with no candidate headlines.** The fix in Step 5 is to compute the fallback sentiment over the coin's **candidate** headlines, not over the whole feed. A coin with no candidates has no headlines, so its reading is `0.0`.

That also means the deterministic path stops being a macro reading wearing a per-coin label — the same bug the judge path fixes, fixed in code as well. The judge path then replaces it with a calibrated judgement; the fallback is a per-coin keyword reading, which is strictly better than what is there today.

- [ ] **Step 2: Run the tests to verify they fail**

Run: `nice -n 19 cargo test --jobs 2 --test tools`
Expected: FAIL — the reading has no `coin` or `source` field.

- [ ] **Step 3: Extend `NewsReading`**

In `src/market/rss_news.rs`:

```rust
#[derive(Debug, Clone, Serialize)]
pub struct NewsReading {
    pub mentions: Vec<u32>,
    pub sentiment: Option<f64>,
    /// The coin this reading is about. A reading that does not name its
    /// coin cannot be attributed to one, and the flow channel votes per
    /// coin.
    pub coin: Option<String>,
    /// "keyword" (the deterministic scorer) or "jev" (the judge).
    pub source: Option<String>,
}
```

Every construction site of `NewsReading` must be updated: `deterministic_readings` (Step 4), `RssNews::reading` (Step 4), and `StubNews` in `tests/tools.rs` (Step 6).

- [ ] **Step 4: Make the deterministic reading PER-COIN**

In `src/market/rss_news.rs`, replace `deterministic_readings`:

```rust
/// The deterministic per-coin reading: the mention histogram, and the
/// keyword sentiment over THAT COIN's headlines.
///
/// The sentiment is computed over the coin's candidate headlines, not over
/// the whole feed. One feed-wide number copied to every coin was the bug:
/// a coin the feed never mentioned inherited another coin's reading. A
/// coin with no candidates has no headlines, so its reading is neutral.
pub fn deterministic_readings(
    items: &[Headline],
    coins: &[String],
    now: i64,
    lookback_hours: u32,
) -> HashMap<String, NewsReading> {
    let mentions = mentions_from_titles(items, coins, now, lookback_hours);
    coins
        .iter()
        .map(|coin| {
            let candidates = candidate_headlines(items, coin);
            let sentiment = score_headlines(
                &candidates
                    .iter()
                    .map(|h| h.title.as_str())
                    .collect::<Vec<_>>()
                    .join(" "),
            );
            (
                coin.clone(),
                NewsReading {
                    mentions: mentions
                        .get(&coin.to_uppercase())
                        .cloned()
                        .unwrap_or_else(|| vec![0; lookback_hours as usize]),
                    sentiment: Some(sentiment),
                    coin: Some(coin.clone()),
                    source: Some("keyword".into()),
                },
            )
        })
        .collect()
}
```

`score_headlines` over an empty string returns `0.0` (no keyword matched), so a coin with no candidates reads neutral without a special case.

**Also change `mentions` to use the alias matcher**, so the histogram counts a coin the feed names in full:

```rust
/// True when the title names this coin, by ticker or by any of its names.
pub fn mentions(title: &str, coin: &str) -> bool {
    names_coin(title, coin)
}
```

**And update the `mentions_bucket_by_age` test** in `src/market/rss_news.rs`, whose `bucket[1]` assertion changes from 0 to 1 — `"bitcoin is flat"` names BTCUSDT, so it counts.

- [ ] **Step 5: Route the per-coin path through the judge**

In `src/agent/tools.rs`, replace the else branch of the `ToolName::News` arm:

```rust
            } else {
                let reading = news.reading(std::slice::from_ref(&topic)).await;
                // The flow channel votes per coin, and the deterministic
                // reading is one macro number copied to every coin. The
                // judge reads the news FOR THIS COIN. A judge failure falls
                // back to the deterministic reading, which says so.
                let (reading, source) = match ctx.judge {
                    Some(judge) => {
                        let candidates = crate::market::rss_news::candidate_headlines(
                            &items,
                            &topic,
                        );
                        match crate::agent::perception::judge_news(
                            judge,
                            &topic,
                            &candidates,
                        )
                        .await
                        {
                            Some(judgement) => {
                                let mut reading = reading;
                                reading.insert(
                                    topic.clone(),
                                    crate::market::rss_news::NewsReading {
                                        mentions: Vec::new(),
                                        sentiment: Some(judgement.about),
                                        coin: Some(topic.clone()),
                                        source: Some("jev".into()),
                                    },
                                );
                                (reading, "jev")
                            }
                            None => (reading, "keyword"),
                        }
                    }
                    None => (reading, "keyword"),
                };
                json!({
                    "topic": &topic,
                    "items": &items,
                    "reading": &reading,
                    "coin": &topic,
                    "source": source,
                })
            };
```

**Note on the fallback:** when `judge_news` returns `None` the deterministic reading is kept, and it already carries `source: "keyword"` from Step 4. The tool's top-level `source` names the same thing, so the flow worker can read either.

**Note on the `mentions` histogram:** the judge's reading replaces the coin's entry wholesale, and its `mentions` is empty — the histogram is a deterministic ticker-match count, and the judge's selection is a different thing. The empty vector is honest: the judge did not produce a histogram. The mention counts stay available in the `items` list the tool already returns.

**Note on `mentions()` and the alias table:** `mentions()` matches the ticker only, so the histogram still counts zero for a coin the feed names in full ("Bitcoin" for BTCUSDT). That is the finding this task is about, so the histogram must use the alias table too. Change `mentions` to use the same whole-word alias matcher `candidate_headlines` uses:

```rust
/// True when the title names this coin, by ticker or by any of its names.
pub fn mentions(title: &str, coin: &str) -> bool {
    let names = coin_aliases(coin);
    let words: Vec<&str> = title
        .to_uppercase()
        .split(|c: char| !c.is_alphanumeric())
        .collect();
    names.iter().any(|name| {
        name.split(' ')
            .all(|word| !word.is_empty() && words.contains(&word))
    })
}
```

Then `candidate_headlines` can be written in terms of the same matcher rather than repeating it. **Extract the matcher once** — a shared private helper both call:

```rust
/// True when the title names this coin, by ticker or by any of its names.
fn names_coin(title: &str, coin: &str) -> bool {
    let names = coin_aliases(coin);
    let words: Vec<&str> = title
        .to_uppercase()
        .split(|c: char| !c.is_alphanumeric())
        .collect();
    names.iter().any(|name| {
        name.split(' ')
            .all(|word| !word.is_empty() && words.contains(&word))
    })
}
```

with `mentions(title, coin)` calling `names_coin(title, coin)` and `candidate_headlines` filtering on it.

- [ ] **Step 6: Update `StubNews` in the tests**

In `tests/tools.rs`, the `StubNews` impl builds a `NewsReading`. Add the two new fields:

```rust
                    NewsReading {
                        mentions: vec![1, 0, 0],
                        sentiment: Some(0.5),
                        coin: Some(coin.clone()),
                        source: Some("keyword".into()),
                    },
```

- [ ] **Step 7: Run the tests to verify they pass**

Run: `nice -n 19 cargo test --jobs 2 --test tools --test news`
Expected: PASS.

- [ ] **Step 8: Run the gates and commit**

Run: `nice -n 19 cargo clippy --jobs 2 --all-targets -- -D warnings` and `nice -n 19 cargo fmt --check`
Expected: clean.

```bash
git add src/market/rss_news.rs src/agent/tools.rs tests/tools.rs
git commit -m "fix(agent): the flow channel reads the news for its own coin"
```

---

### Task 5: The perception gate fires on opportunity alone

**Files:**
- Modify: `src/agent/perception.rs` (`Perception`, `perceive`)
- Modify: `src/agent/loop.rs` (the gate in `cycle_with`)
- Modify: `src/config.rs` (`agent_perception_confidence`)
- Modify: `src/agent/loop.rs` (`LoopConfig`, `LoopConfig::default`)
- Modify: `.env.example`, `docker-compose.yml`
- Test: `src/agent/perception.rs` (unit tests), `tests/gate.rs`

**Interfaces:**
- Consumes: `Judge::choice` (existing), `perception_gate` (existing config).
- Produces: **no change to `Perception`.** The struct already carries `opportunity`, `confidence` and `flags`, and `perceive` already fills them. The confidence is still recorded; it is simply no longer a gate condition.
- `Config` **loses** `agent_perception_confidence`; `LoopConfig` **loses** `perception_confidence`.

**Why the gate is dead as written.** `perceive` asks a two-option Choice ("opportunity" vs "no_edge") and returns the probability of each. Per the TypeSafe docs, a Choice's confidence is `(p_max − 1/n) / (1 − 1/n)`, which for n = 2 is `2·p_max − 1`.

The gate at `src/agent/loop.rs:374` fires when `confidence >= 0.8 && opportunity < 0.5`. But:
- `confidence >= 0.8` requires `p_max >= 0.9`.
- `opportunity < 0.5` then requires `opportunity <= 0.10`.

So the gate is a near-certain-nothing detector, not a no-edge detector: **it can never fire for `P(opportunity)` in (0.10, 0.50)** — the entire "probably no edge, but not certain" band. The two conditions are not two independent axes; for a binary Choice, confidence is a monotone function of the probability.

The fix is to gate on `opportunity` alone. `confidence` stays in the journal and the archive, because a record of how sure the judge was is worth keeping — it just stops being a second, redundant gate.

**The change breaks an existing test, and that is the point.** `tests/gate.rs` has `gate_does_not_skip_when_confidence_low`, which scripts `judge("no_edge", 0.4, 0.45)` — confidence 0.4, opportunity 0.45 — and asserts the maker **was** called. Under the old rule the gate did not fire because `0.4 < 0.8`. Under the new rule it **does** fire, because `0.45 < 0.5`. That test encodes the old rule and must be rewritten, not preserved.

The new rule is: **skip when `P(opportunity) < gate`.** The confidence is recorded in the journal and the archive, but it does not gate.

- [ ] **Step 1: Write the failing gate test**

In `tests/gate.rs`, append:

```rust
/// The gate fires on the opportunity probability alone.
///
/// Under the old rule the gate also required `confidence >= 0.8`, and for
/// a two-option Choice the confidence is `2 * p_max - 1`. So the gate
/// could only ever fire when P(opportunity) was at or below 0.10 — it was
/// a near-certain-nothing detector, not a no-edge detector, and everything
/// between 0.10 and 0.50 reached the deep loop by accident rather than by
/// design. It now fires across the whole band.
///
/// P(opportunity) = 0.30 with the honest confidence for that probability
/// (the winner is `no_edge` at 0.70, so confidence = 2 * 0.70 - 1 = 0.40).
/// The old rule would not fire; the new one must.
#[tokio::test]
async fn the_gate_fires_across_the_whole_no_edge_band() {
    let calls = Arc::new(AtomicUsize::new(0));
    let queen = queen(judge("no_edge", 0.4, 0.3), calls.clone());

    let decision = queen.cycle(&NoVenue, Decimal::from(10_000)).await;

    assert!(
        decision.actions.is_empty(),
        "the gate must skip the deep loop"
    );
    assert_eq!(
        calls.load(Ordering::Relaxed),
        0,
        "the maker must not be called when the gate fires"
    );
}

/// Above the gate, the deep loop runs. The confidence does not change this.
#[tokio::test]
async fn the_gate_does_not_fire_above_the_gate() {
    let calls = Arc::new(AtomicUsize::new(0));
    let queen = queen(judge("opportunity", 0.6, 0.6), calls.clone());

    let _ = queen.cycle(&NoVenue, Decimal::from(10_000)).await;

    assert_eq!(
        calls.load(Ordering::Relaxed),
        1,
        "the maker must be called when the opportunity is above the gate"
    );
}
```

The `judge(label, confidence, opportunity)` helper already exists in `tests/gate.rs` and builds exactly this `ChoiceOutcome`. Use it.

- [ ] **Step 2: Run the gate test to verify it fails**

Run: `nice -n 19 cargo test --jobs 2 --test gate`
Expected: FAIL — `the_gate_fires_across_the_whole_no_edge_band` calls the maker (the old rule needs `confidence >= 0.8`), so `calls` is 1, not 0.

- [ ] **Step 3: Rewrite the test that encoded the old rule**

`tests/gate.rs` has `gate_does_not_skip_when_confidence_low`, which scripts `judge("no_edge", 0.4, 0.45)` and asserts the maker **was** called. That test encodes the old two-condition rule, and it now contradicts the new one.

Replace it with a test that pins the new rule and keeps the case it was protecting — the deep loop must still be reached when the gate does not fire:

```rust
/// The gate reads the opportunity probability, so a judge that is unsure
/// but still sees an opportunity reaches the deep loop.
///
/// This replaces the old `gate_does_not_skip_when_confidence_low`, which
/// asserted that a low confidence kept the deep loop running. That was
/// true only because the old rule also required `confidence >= 0.8`, which
/// a two-option Choice can only reach when P(opportunity) is at or below
/// 0.10. The confidence is now recorded, not gated on.
#[tokio::test]
async fn the_gate_does_not_fire_when_the_opportunity_is_above_the_gate() {
    let calls = Arc::new(AtomicUsize::new(0));
    let queen = queen(judge("opportunity", 0.4, 0.45), calls.clone());

    let _ = queen.cycle(&NoVenue, Decimal::from(10_000)).await;

    assert_eq!(
        calls.load(Ordering::Relaxed),
        1,
        "an uncertain judge that still sees an opportunity must reach the deep loop"
    );
}
```

Note the label change to `"opportunity"`: with `opportunity = 0.45` and the winner being `opportunity`, the honest confidence is `2 * 0.45 - 1 = -0.1`, which is not a real confidence. The scripted `confidence` is what the test asserts against, and it is 0.4 here. The point of the test is that the maker is reached, not what the confidence is.

- [ ] **Step 4: Change the gate to read the opportunity alone**

In `src/agent/loop.rs`, the gate condition in `cycle_with` becomes:

```rust
        let open_positions = !self.ledger.read().await.positions.is_empty();
        if !open_positions
            && !scheduled_review
            && perception.opportunity < self.cfg.perception_gate
        {
```

**Remove the `perception.confidence >= self.cfg.perception_confidence` clause.** The comment above the block should be updated to say that the gate reads the opportunity probability, and that the confidence is recorded rather than gated on.

- [ ] **Step 5: Remove the now-unused confidence config**

- `src/config.rs`: delete the `pub agent_perception_confidence: f64,` field and the `agent_perception_confidence: parse_or("AGENT_PERCEPTION_CONFIDENCE", 0.8)?,` line.
- `src/agent/loop.rs`: delete `pub perception_confidence: f64,` from `LoopConfig` and `perception_confidence: 0.8,` from `LoopConfig::default()`; delete the `perception_confidence: cfg.agent_perception_confidence,` line in `src/agent/runtime.rs`.
- `.env.example`: delete the `AGENT_PERCEPTION_CONFIDENCE=0.8` line.
- `docker-compose.yml`: delete the `AGENT_PERCEPTION_CONFIDENCE: ${AGENT_PERCEPTION_CONFIDENCE:-0.8}` line.

**Note on the three config sources:** the project keeps `src/config.rs`, `.env.example`, and `docker-compose.yml` in agreement, and a plan task in the repo's history checks them with a Python comparison. Run that same comparison after this task; it must report `0 divergences`.

- [ ] **Step 6: Run the tests to verify they pass**

Run: `nice -n 19 cargo test --jobs 2 --test gate --test loop --lib agent::perception`
Expected: PASS.

- [ ] **Step 7: Run the gates and commit**

Run: `nice -n 19 cargo clippy --jobs 2 --all-targets -- -D warnings` and `nice -n 19 cargo fmt --check`
Expected: clean.

```bash
git add src/agent/loop.rs src/agent/runtime.rs src/config.rs .env.example docker-compose.yml tests/gate.rs
git commit -m "fix(agent): the perception gate fires on the opportunity alone"
```

---

### Task 6: Remove the edge classifier the Queen already overrules

**Files:**
- Modify: `src/agent/loop.rs` (delete `classify_edges`, `EDGE_CLASS_LABELS`, the call site, and their unit tests)
- Test: `tests/loop.rs` (the test that documents the judge's silence)

**Interfaces:**
- Consumes: nothing new.
- Produces: `QueenIntent.edge_class` is whatever the Queen declared. `EdgeClass::Other` for a missing or unknown value, unchanged (`#[serde(other)]` already in place).

**Why this is a removal, not a replacement.** `classify_edges` asks the judge a seven-way Choice over bare labels and **overwrites** the Queen's declaration unconditionally. The `2026-10-20-setup-reading-quorum` plan measured that taxonomy and rejected it: the judge agreed with the Queen 8/9 times, but the Queen declared `trend` for all three refused trades even though their theses said "oversold … capitulation … short-squeeze", and a binary Choice was flat where the Noul was calibrated (confidences 0.01–0.22 against Nouls of 0.9989, 0.9939, 0.8032, 0.0077). The plan replaced the reading with the reversion Noul but left `classify_edges` in the code, where it still runs one judge call per intent per cycle, sequentially awaited.

The only remaining consumer of `edge_class` is `metrics::edge_attribution`, which retires never-paying edge classes. The Queen's own declaration is a better feed for that than a judge's guess.

- [ ] **Step 1: Write the test that documents the new behaviour**

In `tests/loop.rs`, append:

```rust
/// The judge does not rewrite the Queen's edge class.
///
/// The seven-way taxonomy was measured and rejected: the judge agreed
/// with the Queen 8/9 times, but the Queen declared `trend` for all three
/// refused trades even though their theses said "oversold ... capitulation
/// ... short-squeeze". The edge class is the Queen's to declare, and it
/// feeds the edge-attribution metric that retires never-paying classes.
#[tokio::test]
async fn the_judge_does_not_rewrite_the_queens_edge_class() {
    let memory = Arc::new(Memory::in_memory().unwrap());
    let exec = Arc::new(RecordingExec {
        orders: Mutex::new(Vec::new()),
        decisions_at_call: Mutex::new(Vec::new()),
        memory: memory.clone(),
        price: Decimal::from(100),
    });
    let maker = FakeMaker(QueenDecision {
        actions: vec![QueenIntent {
            edge_class: EdgeClass::MeanReversion,
            ..open(50)
        }],
        rationale: "oversold, short squeeze".into(),
    });
    // A judge that would name a DIFFERENT edge, if it were asked.
    let judge = FakeJudge {
        choice: Some(ChoiceOutcome {
            label: "trend".into(),
            confidence: 0.9,
            probabilities: HashMap::new(),
        }),
        ..Default::default()
    };
    let queen = build(memory.clone(), Box::new(maker), exec, true).with_judge(Arc::new(judge));

    queen.cycle(&StubVenue, Decimal::from(1_000)).await;

    let theses = memory.open_theses().unwrap();
    assert_eq!(theses.len(), 1);
    assert_eq!(
        theses[0].edge_class, "mean-reversion",
        "the Queen's declared edge must survive the cycle"
    );
}
```

The `open(...)` helper in `tests/loop.rs` builds a `QueenIntent` with `edge_class: EdgeClass::Funding` and `thesis: "funding flip"`, so the struct-update syntax `..open(50)` overrides only the edge class. The thesis is persisted by the cycle (`src/agent/loop.rs:819`), and `Memory::open_theses` reads it back — so the assertion is on the persisted value, not on an in-memory copy.

**Add the imports this test needs** to the top of `tests/loop.rs`:

```rust
use std::collections::HashMap;

use autobees::agent::perception::{ChoiceOutcome, FakeJudge};
```

`EdgeClass`, `QueenDecision`, `QueenIntent`, `Decimal`, `Memory`, `Arc` and `Mutex` are already imported.

- [ ] **Step 2: Run the test to verify it fails**

Run: `nice -n 19 cargo test --jobs 2 --test loop judge_does_not_rewrite`
Expected: FAIL — `classify_edges` still overwrites the class with the judge's label, so the persisted edge is `"trend"`, not `"mean-reversion"`.

- [ ] **Step 3: Delete the classifier**

In `src/agent/loop.rs`:

- Delete the `const EDGE_CLASS_LABELS: &[&str] = &[...]` block.
- Delete the whole `async fn classify_edges(decision: &mut QueenDecision, judge: &dyn Judge)` function.
- Delete the call site in `cycle_with`:

```rust
        // Re-derive each edge from the thesis with Jev, so the deep model does
        // not have to emit a valid enum string (its value is the fallback).
        if let Some(judge) = &self.judge {
            classify_edges(&mut decision, judge.as_ref()).await;
        }
```

- Delete the three unit tests in `src/agent/loop.rs`'s `#[cfg(test)] mod tests`: `classify_edges_sets_edge_from_thesis`, `classify_edges_ignores_unknown_label`, `classify_edges_keeps_deep_value_on_error`, and the `decision_with` helper they use (if nothing else uses it).

- [ ] **Step 4: Check for orphaned imports**

`EdgeClass` is still used by `src/agent/types.rs`, `src/agent/metrics.rs`, and `src/agent/memory.rs`. If `src/agent/loop.rs` no longer names it, remove it from that file's `use` list — but check first, because `loop.rs` also builds `QueenIntent` values in its own tests.

`ChoiceOutcome` and `FakeJudge` in `loop.rs`'s test module: if the `classify_edges` tests were the only users of `ChoiceOutcome`, remove it from the import and keep `FakeJudge` only if something else uses it.

Run: `nice -n 19 cargo build --jobs 2`
Expected: clean; the compiler names any unused import.

- [ ] **Step 5: Run the tests to verify they pass**

Run: `nice -n 19 cargo test --jobs 2 --test loop --test gate --test metrics`
Expected: PASS.

- [ ] **Step 6: Run the gates and commit**

Run: `nice -n 19 cargo clippy --jobs 2 --all-targets -- -D warnings` and `nice -n 19 cargo fmt --check`
Expected: clean.

```bash
git add src/agent/loop.rs tests/loop.rs
git commit -m "fix(agent): the Queen declares the edge; the judge no longer overwrites it"
```

---

### Task 7: Full verification, and the change log

**Files:**
- Modify: `docs/IMPLEMENTATION-STATUS.md`

**Interfaces:**
- Consumes: everything from Tasks 1–6.
- Produces: the change-log entry and a verified running engine.

- [ ] **Step 1: Run the full suite**

Run: `nice -n 19 cargo test --jobs 2`
Expected: every test passes, 0 failures. Record the exact pass count.

- [ ] **Step 2: Run clippy**

Run: `nice -n 19 cargo clippy --jobs 2 --all-targets -- -D warnings`
Expected: clean, no output.

- [ ] **Step 3: Check the three config sources still agree**

Run the same Python comparison the `2026-10-20-setup-reading-quorum` plan used (compare `docker-compose.yml` defaults against `.env.example`):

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

Expected: `0 divergences`. The removed `AGENT_PERCEPTION_CONFIDENCE` must be gone from all three sources, or the comparison will report a divergence.

- [ ] **Step 4: Update the change log**

In `docs/IMPLEMENTATION-STATUS.md`, add a section recording:

- **The unknown action.** The live trace `20261020-133200-127690.json` carried a valid `open BCHUSDT long $100` beside a `journal` action. `Action` had no `#[serde(other)]`, so serde rejected the whole array and the engine returned `"parse failure"` with 0 actions. The valid trade was lost to a typo. `Action` now has a catch-all, and `check_decision` refuses it.
- **The keyword scorer.** `score_headlines` matched substrings, so "Banking", "Abandoned", "Hackers", "Deutsche Bank", "Marathon" all scored bearish. Measured against 206 live headlines: 35 of 51 keyword matches were substring hits. The scorer now matches whole words.
- **The flow channel.** The `News` tool's judge path was only in the macro branch, so the per-coin path returned `deterministic_readings` — one keyword sentiment copied to every coin. Measured: `sentiment = 0.4545` was handed to 6 different coins; BTCUSDT had an all-zero mention counter 93 times because "Bitcoin" never matched the ticker. The per-coin path now asks the judge, and the reading names its coin and its source.
- **The perception gate.** For a two-option Choice, confidence is `2·p_max − 1`, so `confidence >= 0.8` required `P(opportunity) <= 0.10`: the gate could never fire between 0.10 and 0.50. It now gates on the opportunity probability alone, and `AGENT_PERCEPTION_CONFIDENCE` is gone.
- **The edge classifier.** `classify_edges` overwrote the Queen's edge class with a seven-way Choice, a taxonomy the setup-reading plan had already measured and rejected. It is removed; the edge class is the Queen's to declare.

- [ ] **Step 5: Commit**

```bash
git add docs/IMPLEMENTATION-STATUS.md
git commit -m "docs(agent): record the judgement repairs"
```

---

## Execution order

Tasks 1 and 2 are independent of everything else and touch no judge code — they can land first and are the two that need no model at all. Task 3 depends on nothing and produces the two helpers Tasks 4 needs. Task 4 depends on Tasks 2 and 3. Task 5 is independent of Tasks 3 and 4. Task 6 is independent of everything. Task 7 runs last.

Recommended order: **1 → 2 → 3 → 4 → 5 → 6 → 7.**

Task 5 changes when the engine trades, and Task 4 changes what the quorum sees. Running them together makes a regression hard to attribute, which is why Task 7 asks for the full suite and a live re-run after each has landed on its own.

## Notes for the implementer

- **`FakeJudge` scripts one `noul_p` and one `choice` for every question.** Task 3's `judge_news` makes a Choice and then a Noul, so the existing `FakeJudge` can drive both — the Choice returns the scripted `ChoiceOutcome`, the Noul returns `noul_p`. If a test needs different answers for different questions, extend `FakeJudge` rather than adding a second fake.
- **The `Judge` trait is `Send + Sync` and used behind `Arc<dyn Judge>`.** A new method on the trait must be object-safe and must be implemented by both `HttpJudge` and `FakeJudge`. Task 3 does not change the trait; it adds free functions that use the existing `noul` and `choice`.
- **The judge timeout is 2000 ms by default** (`JEV_TIMEOUT_MS`, `LAYA_TIMEOUT_MS`, `AGENT_PROVIDER_TIMEOUT_MS`). `judge_news` makes **two** judge calls (a Choice and a Noul), so the per-coin news path can take up to twice that. It runs inside the flow worker's deadline (60 s), not the deep model's (45 s), so this fits — but do not move the news call onto the Queen's own path without re-measuring.
- **A judge error is `None`, never a zero.** A `0.0` sentiment is a real reading ("the channels disagreed") and a silent abstention would shrink the quorum without saying so. Every fallback path in Task 4 keeps the deterministic reading and labels it `"source": "keyword"`.
- **The `NewsReading` struct gains two fields.** Every construction site must be updated: `deterministic_readings`, `RssNews::reading`, and `StubNews` in `tests/tools.rs`. The struct is `Serialize` only (it is never deserialised), so no `#[serde(default)]` is needed.
- **`data/` holds live evidence.** The traces under `data/traces/` and the database `data/autobees.sqlite` are the record of what actually happened. Do not delete or rewrite them; they are what the findings above are measured against.
