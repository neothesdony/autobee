# Perception Gate Input Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Make the perception gate read a structured, deterministic snapshot of the market instead of a `Debug`-formatted map of price levels, and make a veto require a confident `no_edge` reading that survives a re-encoding — so the gate can only skip a tick for a reason the engine can state.

**Architecture:** The loop builds a `PerceptionState` (account, marks, tape rows, headlines) through typed structs serialized by `serde_json`, so map key order is sorted by construction. `perceive` reports the label it chose and that label's own probability (`answer_confidence`), and a veto is `label == "no_edge" && answer_confidence >= gate`. Before a veto stands, the same judge answers once more over a permuted encoding; if it does not also veto, the tick reaches the deep loop. The exact state and reading are archived so a threshold can be fitted later, and `eval_judgments` gains a perception target to measure whether the checkpoint separates the two labels at all.

**Tech Stack:** Rust 2024, `serde`, `serde_json`, `rust_decimal`, `typesafe-sdk`, `async_trait`, `tokio`.

**Spec:** this plan's Design section, agreed with the owner on 2026-11-14 after the live investigation recorded in `docs/adr/0007-perception-reads-structured-state.md` (Task 6 writes that ADR).

## Global Constraints

- `edition = "2024"`, `rust-version = "1.85"`, `clippy::all` + `clippy::pedantic` at warn, `unsafe_code = "warn"`.
- No new dependency. `serde_json = "1"` stays feature-free, so `serde_json::Map` is a `BTreeMap` and object keys are sorted.
- A map is never formatted with `{:?}` into a prompt. Prompt state is a typed `Serialize` struct or a `BTreeMap`.
- Fail-open is the rule: no judge, a judge error, a failed confirm call, or an unconfirmed reading all reach the deep loop. Only a confirmed `no_edge` reading may skip a tick.
- An open position and a scheduled review are never gated. Unchanged.
- A veto requires `label == "no_edge"` **and** `answer_confidence >= gate`. `P(no_edge) == 0.5` never vetoes at any gate above 0.5.
- `confidence` (entropy concentration) is recorded, never gated on.
- `judge_news`, the news direction, the scan, the universe and the quorum are out of scope. No behaviour change there.
- `AGENT_PERCEPTION_GATE` default becomes `0.7`; `AGENT_PERCEPTION_COINS` (default `6`) and `AGENT_PERCEPTION_HEADLINES` (default `12`) are new. The gate value is a starting point until Task 5 measures it.

## Review Focus

- **The confirm call fails while the first call vetoed.** Expected: the veto does not stand and the deep loop runs — a failed second opinion is not an agreement. Task 3.
- **The first reading does not veto.** Expected: exactly one judge call, no confirm call — the guard costs nothing on the common path. Task 3.
- **A coin whose candles could not be fetched.** Expected: no row at all, never a row carrying `last: 0.0` as if it were a price. Task 1.
- **A `Decimal` mark with trailing zeros** (`0.303500`). Expected: the exact decimal text, not an f64 round-trip. Task 1.
- **A held position while the marks map is empty.** Expected: the position still renders side, qty, entry, stop; a missing mark is absent, not zero. Task 1.

---

### Task 1: `PerceptionState` — the structured snapshot and its canonical encoding

**Files:**
- Create: `src/agent/perception_state.rs`
- Modify: `src/agent/mod.rs` — add `pub mod perception_state;`
- Test: same file (`#[cfg(test)] mod tests`)

**Interfaces:**
- Consumes: `crate::agent::playbook_review::TapeRow` and `build_tape(&dyn MarketApi, &[String]) -> Vec<TapeRow>`; `crate::exchange::types::MarketApi`; `crate::ledger::{Ledger, Position}`; `crate::market::rss_news::Headline { title: String, ts: i64 }`.
- Produces, for Task 3:

```rust
#[derive(Debug, Clone, serde::Serialize)]
pub struct PerceptionState {
    pub account: AccountState,
    /// Decimal rendered with `Display`, keyed by symbol. `BTreeMap` sorts it.
    pub marks: BTreeMap<String, String>,
    /// One row per sampled coin, sorted by symbol.
    pub tape: Vec<crate::agent::playbook_review::TapeRow>,
    /// Headline titles, newest first, capped by the caller.
    pub news: Vec<String>,
}

pub struct AccountState {
    pub equity: String,
    pub free_margin: String,
    /// Sorted by symbol.
    pub positions: Vec<HeldPosition>,
}

pub struct HeldPosition {
    pub symbol: String,
    /// `"long"` or `"short"`.
    pub side: String,
    pub qty: String,
    pub entry: String,
    pub stop_px: Option<String>,
    pub leverage: String,
}

impl PerceptionState {
    /// `serde_json` over the typed struct. Deterministic: every map is a
    /// `BTreeMap`, every `Option` is `null`, every `Decimal` is its own text.
    #[must_use]
    pub fn to_json(&self) -> String;

    /// The encoding probe: same readings, `tape` and `news` reversed. Used
    /// by the gate's confirm call; never persisted.
    #[must_use]
    pub fn permuted(&self) -> Self;
}

/// Reduce the ledger, marks and tape to the snapshot the judge reads.
#[must_use]
pub fn build_state(
    equity: Decimal,
    free_margin: Decimal,
    positions: &[crate::ledger::Position],
    marks: &HashMap<String, Decimal>,
    tape: Vec<crate::agent::playbook_review::TapeRow>,
    news: &[crate::market::rss_news::Headline],
    max_headlines: usize,
) -> PerceptionState;

/// Build the tape for the first `max_coins` of `coins`. A row with no reading
/// at all is dropped, never emitted with a fabricated price.
pub async fn tape_rows(
    market: &dyn MarketApi,
    coins: &[String],
    max_coins: usize,
) -> Vec<crate::agent::playbook_review::TapeRow>;
```

- [ ] **Step 1: Write the failing tests**

Test scaffolding for this task: `state_with(order: &[&str]) -> PerceptionState` inserts the marks in `order` and always uses the same two tape rows and two headlines, so only the map insertion order differs; `NoCandleMarket` implements `MarketApi` with `candles()` returning `Err(ExchangeError::Other(...))` and every other method `unimplemented!()`.

```rust
#[test]
fn two_states_built_in_opposite_order_serialize_identically() {
    let a = state_with(&["BTCUSDT", "ETHUSDT"]);
    let b = state_with(&["ETHUSDT", "BTCUSDT"]);
    assert_eq!(a.to_json(), b.to_json(), "map key order must not reach the wire");
}

#[test]
fn permuted_reorders_only_the_lists() {
    let state = state_with(&["BTCUSDT", "ETHUSDT"]); // tape: 2 rows, news: 2 titles
    let permuted = state.permuted();
    assert_ne!(state.to_json(), permuted.to_json(), "the probe must actually re-encode");
    let mut left = serde_json::to_value(&state).unwrap();
    let mut right = serde_json::to_value(&permuted).unwrap();
    for value in [&mut left, &mut right] {
        value["tape"].as_array_mut().unwrap().sort_by_key(|row| row["coin"].as_str().unwrap().to_string());
        value["news"].as_array_mut().unwrap().sort_by_key(|title| title.as_str().unwrap().to_string());
    }
    assert_eq!(left, right, "only the order may differ");
}

#[test]
fn a_mark_keeps_its_exact_decimal_text() {
    let state = build_state(Decimal::ONE, Decimal::ONE, &[], &HashMap::from([("FXSUSDT".into(), Decimal::from_str("0.303500").unwrap())]), vec![], &[], 10);
    assert!(state.to_json().contains("\"FXSUSDT\":\"0.303500\""));
}

#[test]
fn a_held_position_renders_without_a_mark() {
    let position = crate::ledger::Position { symbol: "BTCUSDT".into(), side: crate::exchange::types::Side::Short, qty: Decimal::ONE, entry: Decimal::from(100), leverage: 5.0, stop_px: Some(Decimal::from(110)), take_profit_px: None };
    let state = build_state(Decimal::from(2800), Decimal::from(2800), &[position], &HashMap::new(), vec![], &[], 10);
    let position = &state.account.positions[0];
    assert_eq!((position.side.as_str(), position.entry.as_str(), position.stop_px.as_deref()), ("short", "100", Some("110")));
    assert!(state.marks.is_empty(), "a missing mark is absent, not zero");
}

#[tokio::test]
async fn tape_rows_drop_a_readingless_coin_and_cap_the_list() {
    let market = NoCandleMarket; // candles() returns Err for every symbol
    assert!(tape_rows(&market, &["BTCUSDT".into()], 6).await.is_empty());
}
```

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test --lib agent::perception_state`
Expected: FAIL — `perception_state` module does not exist.

- [ ] **Step 3: Implement the module**

`to_json` is `serde_json::to_string(self).expect("PerceptionState is infallible")`. `build_state` sorts `positions` by symbol and inserts marks with `format!("{mark}")`. `tape_rows` takes `&coins[..max_coins.min(coins.len())]`, calls `build_tape`, and keeps a row only when it carries a real reading (`has_reading`: `rsi_1h`, `vs_ema_1h_pct`, `slope_1h_pct` or `vs_ema_15m_pct` is `Some`). `build_tape` sets `last: 0.0` when both fetches fail, so the predicate is on the readings, never on the price.

- [ ] **Step 4: Run tests to verify they pass**

Run: `cargo test --lib agent::perception_state`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add src/agent/perception_state.rs src/agent/mod.rs
git commit -m "feat(perception): a structured, deterministic state for the gate"
```

---

### Task 2: The reading reports the label it chose and that label's probability

**Files:**
- Modify: `src/agent/perception.rs` (`Perception`, `perceive`, tests)

**Interfaces:**
- Produces, for Task 3:

```rust
pub struct Perception {
    /// The label the judge chose: `"opportunity"` or `"no_edge"`.
    pub label: String,
    /// `P("opportunity")`, recorded in the journal.
    pub opportunity: f64,
    /// `P(label)` — the probability of the answer actually given.
    pub answer_confidence: f64,
    /// `1 - H(p) / log(k)`; recorded, never gated on.
    pub confidence: f64,
    /// `["opportunity"]` unless the reading vetoes.
    pub flags: Vec<String>,
}

impl Perception {
    /// A veto needs the `no_edge` label AND its own probability at or above
    /// the gate. A 0.5/0.5 reading never vetoes.
    #[must_use]
    pub fn vetoes(&self, gate: f64) -> bool;
}
```

- [ ] **Step 1: Write the failing tests** (append to the module's tests)

```rust
#[tokio::test]
async fn a_coin_flip_does_not_veto() {
    let judge = FakeJudge { choice: Some(choice("no_edge", 0.0, &[("opportunity", 0.5), ("no_edge", 0.5)])), ..Default::default() };
    let perception = perceive(&judge, "s", 0.7).await.unwrap();
    assert!(!perception.vetoes(0.7), "P(no_edge) = 0.5 is not a screening result");
}

#[tokio::test]
async fn a_confident_no_edge_vetoes() {
    let judge = FakeJudge { choice: Some(choice("no_edge", 0.8, &[("opportunity", 0.1), ("no_edge", 0.9)])), ..Default::default() };
    let perception = perceive(&judge, "s", 0.7).await.unwrap();
    assert!(perception.vetoes(0.7));
    assert!((perception.answer_confidence - 0.9).abs() < 1e-9);
}

#[tokio::test]
async fn an_opportunity_winner_never_vetoes() {
    let judge = FakeJudge { choice: Some(choice("opportunity", 0.99, &[("opportunity", 1.0), ("no_edge", 0.0)])), ..Default::default() };
    assert!(!perceive(&judge, "s", 0.7).await.unwrap().vetoes(0.7));
}

#[tokio::test]
async fn a_reader_that_omits_the_winner_probability_does_not_veto() {
    let judge = FakeJudge { choice: Some(choice("no_edge", 0.9, &[("opportunity", 0.1)])), ..Default::default() };
    assert!(!perceive(&judge, "s", 0.7).await.unwrap().vetoes(0.7), "a missing probability is not a confident one");
}
```

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test --lib agent::perception`
Expected: FAIL — no `vetoes` method.

- [ ] **Step 3: Implement `label`, `answer_confidence`, `vetoes`**

`answer_confidence = probabilities.get(&label).copied().unwrap_or(0.0)`. `vetoes` returns `label == "no_edge" && answer_confidence >= gate`. Keep the existing `opportunity` fallback (winner's `confidence` when the opportunity key is absent) untouched, and set `flags` to `vec![]` when `vetoes(gate)`, `vec!["opportunity"]` otherwise. Update `perceive`'s debug log to include `label` and `answer_confidence`.

- [ ] **Step 4: Run tests to verify they pass**

Run: `cargo test --lib agent::perception`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add src/agent/perception.rs
git commit -m "feat(perception): gate on the chosen label's own probability"
```

---

### Task 3: The cycle samples the tape first, then vetoes only a confirmed reading

**Files:**
- Modify: `src/agent/loop.rs` — delete `perception_snapshot` (lines 2463-2472), rewrite the gate block (lines 1282-1357)
- Modify: `src/config.rs` — `agent_perception_gate` default and new `agent_perception_coins`, `agent_perception_headlines`
- Modify: `src/agent/runtime.rs` — map both onto `LoopConfig`
- Modify: `.env.example`
- Test: `tests/gate.rs`

**Interfaces:**
- Consumes: `perception_state::{build_state, tape_rows, PerceptionState}`, `perception::{perceive, perceive_with, Perception::vetoes, PERCEPTION_LABELS}`.
- Produces: `LoopConfig { perception_gate: f64, perception_coins: usize, perception_headlines: usize }`; `Config { agent_perception_gate: f64, agent_perception_coins: usize, agent_perception_headlines: usize }`, read from `AGENT_PERCEPTION_GATE` (default `0.7`), `AGENT_PERCEPTION_COINS` (default `6`) and `AGENT_PERCEPTION_HEADLINES` (default `12`).

- [ ] **Step 1: Write the failing tests** (replace the `judge()` helper's semantics and add these to `tests/gate.rs`)

```rust
/// A judge that answers from a script, one `choice` call at a time. The gate
/// asks twice only when the first reading vetoes.
struct SeqJudge { answers: std::sync::Mutex<std::collections::VecDeque<Result<ChoiceOutcome, String>>>, asked: AtomicUsize }

impl SeqJudge {
    fn new(answers: Vec<Result<ChoiceOutcome, String>>) -> Self { /* build the Mutex and a zero counter */ }
    fn asked(&self) -> usize { /* load the counter */ }
}

/// `choice("no_edge", &[("opportunity", 0.05), ("no_edge", 0.95)])` builds a
/// `ChoiceOutcome` with `confidence` = the winner's probability; the gate no
/// longer reads `confidence`, so the value only needs to be plausible.
fn choice(label: &str, probabilities: &[(&str, f64)]) -> ChoiceOutcome { /* ... */ }

/// A `QueenLoop` whose judge is the scripted one. `queen_seq` gives it the
/// answers and returns the loop; `queen_seq_shared` takes the `Arc` first so a
/// test can assert the call count afterwards.
fn queen_seq(judge: SeqJudge, calls: Arc<AtomicUsize>) -> QueenLoop;
fn queen_seq_shared(judge: Arc<SeqJudge>, calls: Arc<AtomicUsize>) -> QueenLoop;

#[tokio::test]
async fn a_veto_needs_both_encodings_to_agree() {
    let calls = Arc::new(AtomicUsize::new(0));
    let queen = queen_seq(SeqJudge::new(vec![
        Ok(choice("no_edge", &[("opportunity", 0.05), ("no_edge", 0.95)])),
        Ok(choice("opportunity", &[("opportunity", 0.75), ("no_edge", 0.25)])),
    ]), calls.clone());
    let _ = queen.cycle(&NoVenue, Decimal::from(10_000)).await;
    assert_eq!(calls.load(Ordering::Relaxed), 1, "an unconfirmed veto must reach the deep loop");
}

#[tokio::test]
async fn a_failed_confirm_call_does_not_veto() {
    let calls = Arc::new(AtomicUsize::new(0));
    let queen = queen_seq(SeqJudge::new(vec![
        Ok(choice("no_edge", &[("opportunity", 0.05), ("no_edge", 0.95)])),
        Err("timeout".into()),
    ]), calls.clone());
    let _ = queen.cycle(&NoVenue, Decimal::from(10_000)).await;
    assert_eq!(calls.load(Ordering::Relaxed), 1);
}

#[tokio::test]
async fn a_reading_that_does_not_veto_asks_the_judge_once() {
    let judge = Arc::new(SeqJudge::new(vec![Ok(choice("opportunity", &[("opportunity", 0.8), ("no_edge", 0.2)]))]));
    let queen = queen_seq_shared(judge.clone(), Arc::new(AtomicUsize::new(0)));
    let _ = queen.cycle(&NoVenue, Decimal::from(10_000)).await;
    assert_eq!(judge.asked(), 1, "a pass must not pay for a confirm call");
}
```

Update the existing gate tests to the new rule: `gate_skips_deep_loop_on_confident_no_edge` must script the **same** confident `no_edge` answer twice; `the_gate_fires_across_the_whole_no_edge_band` becomes `a_moderate_no_edge_reading_reaches_the_deep_loop` (P(no_edge) 0.70 at gate 0.7 is the boundary — use 0.69 and assert the deep loop runs). Add `a_coin_flip_reaches_the_deep_loop` with 0.5/0.5.

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test --test gate`
Expected: FAIL — the loop still gates on `opportunity < gate` and asks once.

- [ ] **Step 3: Rewrite the gate block**

Replace the block at `src/agent/loop.rs:1282-1357` with:

```rust
let coins = self.cfg.watchlist.clone();
let tape = match &self.market {
    Some(market) => perception_state::tape_rows(market.as_ref(), &coins, self.cfg.perception_coins).await,
    None => Vec::new(),
};
let (equity, free_margin, positions) = {
    let ledger = self.ledger.read().await;
    (ledger.equity(&marks), ledger.free_margin(&marks), ledger.positions.values().cloned().collect::<Vec<_>>())
};
let headlines = match &self.news { Some(news) => news.headlines().await, None => Vec::new() };
let state = perception_state::build_state(equity, free_margin, &positions, &marks, tape, &headlines, self.cfg.perception_headlines);
let state_json = state.to_json();
let perception = match &self.judge { Some(judge) => perceive(judge.as_ref(), &state_json, self.cfg.perception_gate).await, None => None };
let veto = match (&self.judge, &state, &perception) {
    (Some(judge), Some(state), Some(first)) if first.vetoes(self.cfg.perception_gate) => {
        // Both encodings move: the lists reverse, and the options are offered
        // in the other order (the perturbation that always exists).
        perceive_with(
            judge.as_ref(),
            &state.permuted().to_json(),
            self.cfg.perception_gate,
            [PERCEPTION_LABELS[1], PERCEPTION_LABELS[0]],
        )
        .await
        .is_some_and(|second| second.vetoes(self.cfg.perception_gate))
    }
    _ => false,
};
```

Keep the journal/archive write, then replace the skip condition with `if !open_positions && !scheduled_review && veto`. Log `label`, `answer_confidence`, `opportunity` and `veto` in the skip line and the pass line. The journal's `flags` describe the raw first reading; the archive's `vetoed` is the confirmed verdict, and the two can differ. Add `perception_headlines: usize` to `LoopConfig` (default 12, `AGENT_PERCEPTION_HEADLINES`) — the builder needs a bound and the prompt budget owns it. In `LoopConfig::default()` set `perception_gate: 0.7`, `perception_coins: 6`, `perception_headlines: 12`; the 0.5 default would let a coin flip veto in every test that builds the default config.

- [ ] **Step 4: Run tests to verify they pass**

Run: `cargo test --test gate`
Expected: PASS.

- [ ] **Step 5: Run the wider suite**

Run: `cargo test`
Expected: PASS. The two judge tests in `tests/loop.rs` are unaffected by construction: `reversion_judge`'s `choice` errors, so there is no reading, and `the_judge_does_not_rewrite_the_queens_edge_class` scripts the label `"trend"`, which is not `no_edge` — neither can veto.

- [ ] **Step 6: Commit**

```bash
git add src/agent/loop.rs src/config.rs src/agent/runtime.rs .env.example tests/gate.rs
git commit -m "fix(perception): a veto needs a structured state and a confirmed reading"
```

---

### Task 4: Archive the exact state and the reading

**Files:**
- Modify: `src/agent/loop.rs` — extract the archive record into `fn perception_record(state_json: &str, perception: &Perception, veto: bool) -> serde_json::Value`, and call it from the gate block
- Test: `src/agent/loop.rs` (`#[cfg(test)] mod tests`)

**Interfaces:**
- Consumes: the `state_json`, `Perception` and `veto` from Task 3.
- Produces: a `perception` archive record with `state`, `label`, `answer_confidence`, `opportunity`, `confidence`, `flags`, `vetoed`, `ts`.

- [ ] **Step 1: Write the failing test** (in `src/agent/loop.rs`'s test module, so it can call the private helper)

```rust
#[test]
fn a_perception_record_carries_the_exact_state() {
    let state = r#"{"account":{"equity":"2800","free_margin":"2800","positions":[]},"marks":{},"tape":[],"news":[]}"#;
    let perception = Perception { label: "no_edge".into(), opportunity: 0.05, answer_confidence: 0.95, confidence: 0.9, flags: vec![] };
    let record = perception_record(state, &perception, true);
    assert_eq!(record["state"], state, "the state must round-trip byte for byte");
    assert_eq!(record["label"], "no_edge");
    assert_eq!(record["vetoed"], true);
    assert!(record["state"].as_str().unwrap().contains("\"tape\""));
}
```

- [ ] **Step 2: Run it to verify it fails**

Run: `cargo test --lib agent::r#loop::tests::a_perception_record_carries_the_exact_state`
Expected: FAIL — no `perception_record`.

- [ ] **Step 3: Implement**

Move the `json!` currently passed to `append_market("perception", ...)` into `perception_record`, add `"state": state_json` and `"vetoed": veto` to it, and call it from the gate block. The journal row stays one line (`label=no_edge answer_confidence=0.95 opportunity=0.05 flags=[]`); the state goes only to the archive.

- [ ] **Step 4: Run it to verify it passes**

Run: `cargo test --lib agent::r#loop::tests` and `cargo test --test archive`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add src/agent/loop.rs
git commit -m "feat(perception): archive the exact state the gate read"
```

---

### Task 5: Measure whether the checkpoint separates the labels at all

**Files:**
- Modify: `src/bin/eval_judgments.rs` — add a `perception` target
- Create: `docs/eval/perception.json`
- Test: `#[cfg(test)]` in the binary

**Interfaces:**
- Consumes: the judge build in the binary (`LAYA_*` env), the existing `Scored`, `auc`, `accuracy`, `best_threshold`.
- Produces: `perception_cases() -> Vec<PerceptionCase>` where `struct PerceptionCase { state: String, label: String, split: String }`, and a target that asks `"Is there a tradable opportunity right now, or is there no edge?"` with `["opportunity", "no_edge"]` over `state` verbatim.

- [ ] **Step 1: Write the failing test**

```rust
#[test]
fn the_perception_cases_carry_both_labels_and_both_splits() {
    let cases = perception_cases();
    assert!(cases.iter().any(|case| case.label == "opportunity"));
    assert!(cases.iter().any(|case| case.label == "no_edge"));
    assert!(cases.iter().any(|case| case.split == "tune"));
    assert!(cases.iter().any(|case| case.split == "hold"));
}
```

- [ ] **Step 2: Run it to verify it fails**

Run: `cargo test --bin eval_judgments`
Expected: FAIL — no `perception_cases`.

- [ ] **Step 3: Seed the dataset from the investigation**

`docs/eval/perception.json` holds the ten states captured from `data/logs` on 2026-11-14 whose deep loop returned a verdict within 120 s. The label is the engine's own EVIDENCE arithmetic, not the model's reading: `opportunity` when any coin carried two agreeing voting channels (`Allow`), `no_edge` when every name read `TooWeak`. Four `no_edge`, six `opportunity`; split 6 tune / 4 hold. Grading the model against its own reading would measure nothing. The state is stored as the raw string the engine sent, and the eval sends it verbatim: this task measures the **checkpoint on the question**, not the new encoding.

- [ ] **Step 4: Implement the target**

Reuse `best_threshold` on the tune split and report accuracy and AUC on the holdout. Make the `Data` fields `#[serde(default)]` so a file carrying only `perception` cases is valid, and run only the targets that have cases. Pre-register the accept rule in the doc comment: `acc_hold >= 0.85 && auc_hold >= 0.85`. A failure is a valid result and is recorded in Task 6, not tuned away.

- [ ] **Step 5: Run it to verify it passes**

Run: `cargo test --bin eval_judgments`
Expected: PASS.

- [ ] **Step 6: Record the measurement**

Run: `cargo run --bin eval_judgments docs/eval/perception.json` against the live Laya server. Copy the printed accuracy/AUC and the chosen threshold into the Task 6 ADR under "Measurement". Do not change the engine default from this run alone.

- [ ] **Step 7: Commit**

```bash
git add src/bin/eval_judgments.rs docs/eval/perception.json
git commit -m "feat(eval): measure the perception question against the local judge"
```

---

### Task 6: Document the decision

**Files:**
- Create: `docs/adr/0007-perception-reads-structured-state.md`
- Modify: `GLOSSARY.md` — `Perception`, `Perception gate`, `Perception-gate skip`
- Modify: `.env.example` — the three new keys and the changed default

- [ ] **Step 1: Write ADR-0007**

Record: the evidence (the ordering experiment, the 0.92 → 0.00 flip across a 0.3% move, the checkpoint's home-task coherence, the 50/50 pass); the decision (structured state, label's own probability, confirmed veto); the alternatives rejected (code-owned screen, in-distribution menu, removing the gate); and the measurement from Task 5 including a failure.

- [ ] **Step 2: Update the glossary**

`Perception`: "One single-shot judgement of whether there is an opportunity at all, read from a structured snapshot of the account, marks, structure and headlines — never from a formatted map."

`Perception gate`: "The `no_edge` label's own probability threshold. A veto stands only when the same judge answers `no_edge` above the gate twice, over two encodings of the same state."

`Perception-gate skip`: unchanged in meaning; add "a skip needs a confirmed reading".

- [ ] **Step 3: Update `.env.example`**

`AGENT_PERCEPTION_GATE=0.7` with a comment saying it is the probability the `no_edge` label must carry, that 0.5/0.5 never vetoes, and that Task 5's measurement is what should set it. Add `AGENT_PERCEPTION_COINS=6` and `AGENT_PERCEPTION_HEADLINES=12`.

- [ ] **Step 4: Verify the docs build and the tree is clean**

Run: `cargo test && cargo clippy --all-targets`
Expected: PASS, and no new warning from the files this plan touched.

- [ ] **Step 5: Commit**

```bash
git add docs/adr/0007-perception-reads-structured-state.md GLOSSARY.md .env.example
git commit -m "docs(perception): record the structured-state decision and its measurement"
```
