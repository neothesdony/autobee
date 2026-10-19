# TypeSafe Judgments Refactor Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Replace four hand-rolled, fragile judgment paths with calibrated `typesafe-sdk` (Jev) questions, reusing the `HttpJudge` transport already integrated.

**Architecture:** Introduce a single typed `Judge` trait (replacing the narrow `JudgeTransport`) that returns calibrated `NoulOutcome`/`ChoiceOutcome` over the `typesafe_sdk::Client`. Four independent tasks then consume it: confidence-gated perception, Jev headline sentiment, `edge_class` via Choice, and real worker memo confidence/numbers. All degrade to the existing deterministic behavior when the judge is absent or errors (fail-closed).

**Tech Stack:** Rust edition 2024 (`rust-version = "1.85"`), tokio, `typesafe-sdk = "0.3"` (default-features off), `rust_decimal`, serde/serde_json.

**Spec:** `docs/2026-10-18-autonomous-agent-design.md` (the Queen design; §2.1 edge thesis, §8.2 loop, §8.4 tools, §8.3 workers, §12 success measures).

## Global Constraints

- Edition 2024, `rust-version = "1.85"`, `unsafe_code = "warn"`.
- `[lints.clippy] all = "warn"`, `pedantic = "warn"`; gates are `cargo clippy --all-targets -- -D warnings` and `cargo fmt --check`.
- Money/price/size are `rust_decimal::Decimal`, never `f64`. Ratios (confidence, leverage, probabilities, ATR multiples) are `f64`.
- TypeSafe is reached only via `typesafe-sdk = "0.3"` (already a dependency, `default-features = false`). No other SDK, no Python.
- Fail-closed: a judge error or absence never produces a trade; it produces an empty scan, a hold, or a documented degraded fallback.
- `AGENT_ENABLED=false` must still restore the L1 (beebots) path untouched — do not call any judge on the disabled path.

## Review Focus

The five input conditions most likely to bite a user, in order, with the test that pins each (each test is written into the owning task):

1. **Jev errors or is absent during headline sentiment** — a transient network/API failure must fall back to the deterministic `score_headlines`, never panic or return an empty/zero reading. → Task 3, test `news_tool_falls_back_when_judge_errors`.
2. **Jev returns an unknown `edge_class` label or errors** — the label must be ignored (fall back to the deep model's value / `Other`), never panic or set an invalid variant. → Task 4, test `classify_edges_ignores_unknown_label`.
3. **Perception is uncertain (confidence below threshold, or probabilities lack `opportunity`)** — do NOT skip the deep loop when unsure; never panic on a missing key. → Task 2, tests `perceive_missing_opportunity_probability_is_not_flagged` and `gate_does_not_skip_when_confidence_low`.
4. **A worker has no `judge` configured** — memo confidence degrades to a documented default and the memo is still recorded with a correct `outcome`. → Task 5, test `worker_without_judge_uses_default_confidence`.
5. **`edge_class` becomes optional at the wire boundary (`#[serde(default)]` + `#[serde(other)]`)** — a missing or unknown `edge_class` must deserialize to `Other` (never reject the whole decision), while the other required fields (coin/side/size/confidence) are still enforced by `check_decision`. → Task 4, tests `missing_edge_class_defaults_to_other` and `unknown_edge_class_defaults_to_other`.

---

### Task 1: Typed `Judge` seam (replaces `JudgeTransport`)

Foundation. Everything below consumes this trait. No behavior change to the perception gate yet.

**Files:**
- Modify: `src/agent/perception.rs` (whole file)
- Modify: `src/agent/loop.rs:15,80,163` (type renames only)
- Modify: `src/agent/runtime.rs:226-257` (cast renames only)

**Interfaces:**
- Consumes: `typesafe_sdk::{Client, Question, JsonContent}`.
- Produces (public, used by Tasks 2–5):
  ```rust
  #[derive(Debug, Clone, Copy, Default)]
  pub struct NoulOutcome { pub p: f64 }               // P(yes), 0..1

  #[derive(Debug, Clone, Default)]
  pub struct ChoiceOutcome {
      pub label: String,                              // winning label
      pub confidence: f64,                            // P(label), 0..1
      pub probabilities: std::collections::HashMap<String, f64>,
  }

  #[async_trait]
  pub trait Judge: Send + Sync {
      async fn noul(&self, state: &str, instructions: &str) -> Result<NoulOutcome, String>;
      async fn choice(&self, state: &str, instructions: &str, labels: &[&str]) -> Result<ChoiceOutcome, String>;
  }

  pub struct HttpJudge { /* wraps typesafe_sdk::Client */ }
  impl Judge for HttpJudge { /* noul + choice */ }

  #[derive(Default)]
  pub struct FakeJudge { pub noul_p: f64, pub choice: Option<ChoiceOutcome>, pub err: bool }
  impl Judge for FakeJudge { /* Err when err; Err("no scripted choice") when choice is None */ }
  ```

- [ ] **Step 1: Write the failing test** in `src/agent/perception.rs` `#[cfg(test)] mod tests`

```rust
#[tokio::test]
async fn fake_judge_returns_scripted_choice() {
    let j = FakeJudge {
        noul_p: 0.7,
        choice: Some(ChoiceOutcome {
            label: "trend".into(),
            confidence: 0.9,
            probabilities: [("trend".into(), 0.9), ("news".into(), 0.1)]
                .into_iter().collect(),
        }),
        ..Default::default()
    };
    let c = j.choice("s", "q", &["trend", "news"]).await.unwrap();
    assert_eq!(c.label, "trend");
    assert_eq!(c.confidence, 0.9);
    let n = j.noul("s", "q").await.unwrap();
    assert!((n.p - 0.7).abs() < 1e-9);
}

#[tokio::test]
async fn fake_judge_choice_none_is_err() {
    let j = FakeJudge { err: false, ..Default::default() };
    assert!(j.choice("s", "q", &["a"]).await.is_err());
}
```

Expected: FAIL (trait `Judge`/`NoulOutcome`/`ChoiceOutcome`/`FakeJudge` do not exist yet).

- [ ] **Step 2: Run test to verify it fails** — `cargo test --lib agent::perception` → FAIL (unresolved names).

- [ ] **Step 3: Implement the trait + `HttpJudge` in `src/agent/perception.rs`**

Add `use std::collections::HashMap;` and `use typesafe_sdk::{Client, Question};`. Rename `JudgeTransport` → `Judge`, drop the old single `judge(&self, state, question) -> Result<f64, String>` method, add `noul`/`choice`. `HttpJudge` keeps its existing `Client` field (built in `new`). The two methods map to the SDK:

- `noul`: `client.system_one(state, [("q", Question::noul(instructions))])` → `resp.noul("q")?.noul`.
- `choice`: build `let criteria: Vec<(String, Option<typesafe_sdk::JsonContent>)> = labels.iter().map(|l| (l.to_string(), None)).collect();` then `Question::choice(instructions, criteria)` → `resp.choice("q")` → map `ChoiceAnswer { choice, confidence, probabilities }` (an `IndexMap`) into `ChoiceOutcome { label, confidence, probabilities: probabilities.into_iter().collect() }`.

Implement `FakeJudge` exactly as the `Interfaces` block specifies (both methods return `Err` when `err`; `choice` returns `Err("no scripted choice")` when `choice` is `None` and `err` is false).

Keep `perceive` and `Perception` as-is for now (Task 2 changes them).

- [ ] **Step 4: Update the rename sites** — `src/agent/loop.rs` (`use crate::agent::perception::{Judge, perceive}`, field `Option<Arc<dyn Judge>>`), `src/agent/runtime.rs` (casts `as Arc<dyn crate::agent::perception::Judge>`). No logic change.

- [ ] **Step 5: Add a wire-mapping test** pointing `HttpJudge::new("http://127.0.0.1:PORT", Some("k"), "jev-latest", 1000)` at a tiny local `axum` route mounted at `/v1/systemone` that returns `{"answers":{"q":{"choice":"trend","confidence":0.9,"probabilities":{"trend":0.9,"news":0.1}}}}`, and assert `choice(...)` returns `label=="trend"`, `confidence==0.9`.

- [ ] **Step 6: Run tests + gates**

Run: `cargo test --lib` and `cargo clippy --all-targets -- -D warnings` and `cargo fmt --check`
Expected: PASS / no warnings.

- [ ] **Step 7: Commit** — `git commit -m "refactor(agent): typed Judge seam over typesafe-sdk"`

---

### Task 2: Confidence-gated perception (real confidence + gate the deep loop)

**Files:**
- Modify: `src/agent/perception.rs` (`Perception`, `perceive`)
- Modify: `src/agent/loop.rs` (`cycle`, perception block ~188-209, `LoopConfig` fields)
- Modify: `src/agent/runtime.rs` (`LoopConfig` construction, ~194-209)
- Modify: `src/config.rs` (two new fields + `from_env`)
- Modify: `.env.example`

**Interfaces:**
- Consumes: `Judge::choice` from Task 1.
- Produces:
  ```rust
  #[derive(Debug, Clone, Default)]
  pub struct Perception {
      pub opportunity: f64,   // P("opportunity") 0..1
      pub confidence: f64,    // winner probability, 0..1
      pub flags: Vec<String>, // ["opportunity"] when opportunity >= gate
  }
  pub async fn perceive(judge: &dyn Judge, snapshot: &str, gate: f64) -> Perception
  ```
  `Config` gains `agent_perception_gate: f64` (env `AGENT_PERCEPTION_GATE`, default `0.5`) and `agent_perception_confidence: f64` (env `AGENT_PERCEPTION_CONFIDENCE`, default `0.8`). `LoopConfig` gains the same two, and `LoopConfig::default()` sets them to `0.5`/`0.8`.

- [ ] **Step 1: Write the failing tests** in `perception.rs` tests

```rust
#[tokio::test]
async fn perceive_confident_no_edge_is_not_flagged() {
    let judge = FakeJudge { choice: Some(ChoiceOutcome {
        label: "no_edge".into(), confidence: 0.9,
        probabilities: [("opportunity".into(), 0.1), ("no_edge".into(), 0.9)].into_iter().collect(),
    }), ..Default::default() };
    let p = perceive(&judge, "equity=100", 0.5).await;
    assert!(p.flags.is_empty());
    assert!((p.opportunity - 0.1).abs() < 1e-9);
    assert!((p.confidence - 0.9).abs() < 1e-9);
}

#[tokio::test]
async fn perceive_opportunity_is_flagged() {
    let judge = FakeJudge { choice: Some(ChoiceOutcome {
        label: "opportunity".into(), confidence: 0.85,
        probabilities: [("opportunity".into(), 0.85), ("no_edge".into(), 0.15)].into_iter().collect(),
    }), ..Default::default() };
    let p = perceive(&judge, "equity=100", 0.5).await;
    assert_eq!(p.flags, vec!["opportunity"]);
}

#[tokio::test]
async fn perceive_error_is_fail_closed() {
    let judge = FakeJudge { err: true, ..Default::default() };
    let p = perceive(&judge, "equity=100", 0.5).await;
    assert!(p.flags.is_empty());
    assert_eq!(p.confidence, 0.0);
}

#[tokio::test]
async fn perceive_missing_opportunity_probability_is_not_flagged() {
    // winner "no_edge", probabilities lacks "opportunity": label fallback gives opportunity 0.0
    let judge = FakeJudge { choice: Some(ChoiceOutcome {
        label: "no_edge".into(), confidence: 0.9,
        probabilities: [("no_edge".into(), 0.9)].into_iter().collect(),
    }), ..Default::default() };
    let p = perceive(&judge, "equity=100", 0.5).await;
    assert!((p.opportunity - 0.0).abs() < 1e-9);
    assert!(p.flags.is_empty());
}
```

- [ ] **Step 2: Run tests to verify they fail** — FAIL (old `perceive` has no `gate` param, `Perception` has no `opportunity`).

- [ ] **Step 3: Implement `perceive` and `Perception`**

`perceive` calls `judge.choice(snapshot, "Is there a tradable opportunity right now, or is there no edge?", &["opportunity", "no_edge"])`. On `Ok(c)`, set:
```rust
let opportunity = c.probabilities.get("opportunity").copied()
    .unwrap_or_else(|| if c.label == "opportunity" { c.confidence } else { 0.0 });
```
`confidence = c.confidence`; `flags = ["opportunity"]` iff `opportunity >= gate`. On `Err`, `Perception::default()` (confidence 0.0).

- [ ] **Step 4: Gate the deep loop in `src/agent/loop.rs` `cycle`**

Restructure the perception block so `perception` is always defined:
```rust
let perception = match &self.judge {
    Some(judge) => perceive(judge.as_ref(), &snapshot, self.cfg.agent_perception_gate).await,
    None => Perception::default(),
};
if self.judge.is_some() {
    // journal "perception" + archive, as today, renamed score -> opportunity
}
```
Then, before `self.maker.decide()`:
```rust
let open_positions = !self.ledger.read().await.positions.is_empty();
if !open_positions
    && perception.confidence >= self.cfg.agent_perception_confidence
    && perception.opportunity < self.cfg.agent_perception_gate
{
    // journal hold "perception gate: no edge", publish "thought", refresh snapshot,
    // archive equity/metrics, return QueenDecision::hold("perception gate: no edge")
}
```
The gate is skipped whenever there are open positions (risk review always reaches the deep loop), and the `positions` read is the snapshot taken before `decide()`. The `confidence >= threshold` condition guarantees the gate never fires on uncertainty (Review Focus #3).

- [ ] **Step 5: Add gate tests** in `loop.rs` tests

```rust
#[tokio::test]
async fn gate_skips_deep_loop_on_confident_no_edge() {
    // FakeJudge confident "no_edge"; empty ledger; a DecisionMaker that panics if called.
    // assert cycle() returns a hold and the maker was not called.
}
#[tokio::test]
async fn gate_does_not_skip_when_confidence_low() {
    // FakeJudge choice confidence 0.4 (< threshold); empty ledger; counting maker.
    // assert the maker WAS called.
}
#[tokio::test]
async fn gate_does_not_skip_when_positions_open() {
    // open position in ledger; confident no_edge judge; assert the maker WAS called.
}
```

- [ ] **Step 6: Wire config** — `src/config.rs` (`agent_perception_gate`, `agent_perception_confidence`, defaults `0.5`/`0.8`), `runtime.rs` `LoopConfig` mapping, `LoopConfig::default()`, `.env.example` two lines.

- [ ] **Step 7: Run tests + gates** — `cargo test --lib`, `cargo clippy --all-targets -- -D warnings`, `cargo fmt --check` → PASS.

- [ ] **Step 8: Commit** — `git commit -m "feat(agent): confidence-gated perception skips the deep loop on confident no-edge"`

---

### Task 3: Jev headline sentiment (replace the keyword scalar in the News tool)

**Files:**
- Modify: `src/agent/tools.rs` (`ToolCtx` gains `judge`; `News` macro branch)
- Modify: `src/agent/loop.rs` (`ToolCtx { ... }` literal — add `judge: self.judge.as_deref()`; `as_worker` pass-through in `tools.rs`)
- Modify: `src/market/rss_news.rs` (comment only: mark `score_headlines` as the deterministic fallback)

**Interfaces:**
- Consumes: `Judge::noul` from Task 1; existing `score_headlines` as fallback.
- Produces: `ToolCtx` gains `pub judge: Option<&'a dyn Judge>`.

- [ ] **Step 1: Write the failing tests** in `tools.rs` tests

```rust
#[tokio::test]
async fn news_tool_uses_jev_sentiment_when_judge_present() {
    // FakeJudge noul_p=0.8; News tool (macro topic) returns sentiment 0.8
    // (not the deterministic keyword value), with a "source":"jev" marker.
}
#[tokio::test]
async fn news_tool_falls_back_when_judge_errors() {
    // FakeJudge err=true; News tool returns the deterministic score_headlines value
    // with a "source":"keyword" marker; no panic, non-empty response.
}
```

- [ ] **Step 2: Run tests to verify they fail** — FAIL (`ToolCtx` has no `judge`).

- [ ] **Step 3: Add `judge` to `ToolCtx` and `as_worker`** in `tools.rs`; populate it in `loop.rs` `cycle`'s `ToolCtx { ... }` literal with `judge: self.judge.as_deref()`.

- [ ] **Step 4: Replace the macro sentiment in the `News` tool**

In `tools.rs` `ToolName::News`, the `topic == "macro"` branch currently calls `score_headlines(&text)`. Change it to: when `ctx.judge` is `Some`, call `judge.noul(&text, "Is the overall sentiment of these crypto headlines bullish?")` and use `outcome.p` (a 0..1 probability) as the sentiment, with a `source: "jev"` marker; on `Err` or when `ctx.judge` is `None`, fall back to `score_headlines(&text)` with `source: "keyword"`. Keep the `sentiment` response field otherwise unchanged.

- [ ] **Step 5: Mark the fallback in `rss_news.rs`** — add a one-line doc comment on `score_headlines` noting it is now the deterministic no-judge fallback (no signature change).

- [ ] **Step 6: Run tests + gates** — `cargo test --lib`, `cargo clippy --all-targets -- -D warnings`, `cargo fmt --check` → PASS.

- [ ] **Step 7: Commit** — `git commit -m "feat(agent): Jev headline sentiment with deterministic keyword fallback"`

---

### Task 4: `edge_class` via Choice (drop the fragile free-text enum path)

**Files:**
- Modify: `src/agent/types.rs` (`EdgeClass` derives; `QueenIntent.edge_class`)
- Modify: `src/agent/loop.rs` (`cycle` gains a `classify_edges` step after `maker.decide()`)

**Interfaces:**
- Consumes: `Judge::choice` from Task 1; `EdgeClass::parse` (already exists).
- Produces:
  ```rust
  // loop.rs
  const EDGE_CLASS_LABELS: &[&str] = &["funding","basis","microstructure","trend","mean-reversion","news","other"];
  async fn classify_edges(decision: &mut QueenDecision, judge: &dyn Judge) { /* per-intent Choice over thesis */ }
  ```

**Spec deviation (explicit decision):** This task changes spec §11's "missing/unknown `edge_class` → schema-invalid → hold" to "→ `Other` (unexplained), then Jev re-classifies from the thesis". Rationale: the fragility is that a single bad enum string from the deep model currently rejects the *entire* decision (`parse_decision` → `hold("parse failure")`). `Other` is a first-class `EdgeClass`, and the edge-attribution metric (`src/agent/metrics.rs`) already retires never-paying classes, so an unexplained trade is surfaced rather than silently accepted. If strict spec fidelity is required instead, keep `edge_class` required and drop the `#[serde(default)]`/`#[serde(other)]` changes — but then an unknown string still nukes the decision, which is the fragility this task exists to remove.

- [ ] **Step 1: Write the failing tests**

In `loop.rs` tests:
```rust
#[tokio::test]
async fn classify_edges_sets_edge_from_thesis() {
    // FakeJudge choice label "trend"; intent thesis "price above SMA20 and rising";
    // assert intent.edge_class == EdgeClass::Trend after classify_edges
}
#[tokio::test]
async fn classify_edges_ignores_unknown_label() {
    // FakeJudge choice label "vibes"; assert edge_class unchanged (deep model's value)
}
#[tokio::test]
async fn classify_edges_keeps_deep_value_on_error() {
    // FakeJudge err=true; assert edge_class unchanged
}
```
In `types.rs` tests:
```rust
#[test]
fn missing_edge_class_defaults_to_other() {
    // deserialize {"action":"open","coin":"BTCUSDT","side":"long","size_usd":"100",...}
    // with no edge_class -> EdgeClass::Other
}
#[test]
fn unknown_edge_class_defaults_to_other() {
    // deserialize the same with "edge_class":"momentum" -> EdgeClass::Other (no error)
}
```

- [ ] **Step 2: Run tests to verify they fail** — FAIL (`classify_edges` undefined; `edge_class` still required by serde).

- [ ] **Step 3: Make `edge_class` fall back to `Other` in `types.rs`**

On `EdgeClass`, add `#[derive(Default)]` (already has the other derives) and mark the catch-all:
```rust
#[serde(rename_all = "kebab-case")]
pub enum EdgeClass {
    Funding, Basis, Microstructure, Trend, MeanReversion, News,
    #[default]
    #[serde(other)]
    Other,
}
```
On `QueenIntent`, change the field to `#[serde(default)] pub edge_class: EdgeClass`. `#[serde(other)]` makes unknown variant strings (e.g. `"momentum"`) deserialize to `Other`; `#[serde(default)]` makes a missing field deserialize to `Other` (via the `Default` derive). `check_decision` (already in `validate.rs`) is unchanged and still enforces coin/side/size/confidence.

- [ ] **Step 4: Implement `classify_edges` in `loop.rs`**

```rust
async fn classify_edges(decision: &mut QueenDecision, judge: &dyn Judge) {
    for intent in &mut decision.actions {
        let Ok(c) = judge.choice(&intent.thesis, "Which declared edge does this trade express?", EDGE_CLASS_LABELS).await else { continue; };
        if let Some(class) = EdgeClass::parse(&c.label) {
            intent.edge_class = class;
        }
    }
}
```
Add `use crate::agent::types::EdgeClass;` if not already imported. In `cycle`, after `self.maker.decide(&ctx).await` and before `check_decision`, call it only when a judge is present:
```rust
if let Some(judge) = &self.judge {
    classify_edges(&mut decision, judge.as_ref()).await;
}
```
On judge absence or error, each intent's `edge_class` stays untouched (the deep model's value, defaulting to `Other`).

- [ ] **Step 5: Run tests + gates** — `cargo test --lib`, `cargo clippy --all-targets -- -D warnings`, `cargo fmt --check` → PASS.

- [ ] **Step 6: Commit** — `git commit -m "feat(agent): classify edge_class via Jev Choice instead of free-text enum"`

---

### Task 5: Real worker memo confidence + numbers

**Files:**
- Modify: `src/agent/workers.rs` (`BrainWorkerService` gains `judge`; `spawn` computes confidence + numbers; `record_memo` column fix)
- Modify: `src/agent/runtime.rs` (reorder: compute `judge` before constructing `workers`; pass it in)

**Interfaces:**
- Consumes: `Judge::noul` from Task 1; existing `WorkerMemo`, `Session`.
- Produces: `BrainWorkerService` gains `pub judge: Option<Arc<dyn Judge>>`.

- [ ] **Step 1: Write the failing tests** in `workers.rs` tests

```rust
#[tokio::test]
async fn worker_memo_gets_real_confidence() {
    // FakeJudge noul_p=0.72; scripted ChatTransport returns a final decision;
    // assert memo.confidence == 0.72 (not the old 0.5)
}
#[tokio::test]
async fn worker_without_judge_uses_default_confidence() {
    // judge=None; assert memo.confidence == 0.5 and memo still recorded
}
#[tokio::test]
async fn worker_memo_extracts_numbers_from_tool_outputs() {
    // scripted ChatTransport emits a tool call whose result contains
    // {"sma20":"123.4","rsi14":"45"} (strings, as the real indicators tool emits);
    // assert memo.numbers["sma20"] == 123.4 and memo.numbers["rsi14"] == 45.0
}
#[tokio::test]
async fn record_memo_writes_findings_column() {
    // after record_memo, assert the memo row's findings column equals the memo text
}
```

- [ ] **Step 2: Run tests to verify they fail** — FAIL (`judge` field absent, confidence hardcoded 0.5, `numbers` always empty, column bug).

- [ ] **Step 3: Thread `judge` into `BrainWorkerService`**

Add `pub judge: Option<Arc<dyn Judge>>`; clone it into the `spawn` async block. In `runtime.rs`, **move the `judge` match block (currently ~226-257) above the `workers` construction (currently ~181-188)** so `judge` is in scope there, then pass `judge: judge.clone()` into the `BrainWorkerService { ... }` literal and keep the later `queen.with_judge(judge)`.

- [ ] **Step 4: Compute real confidence in `spawn`**

After `brain.run(&mut session, ...)` returns the decision, before building the `WorkerMemo`: if `self.judge` is `Some`, call `judge.noul(&decision.rationale, "Is this finding well-supported by the data the worker fetched, with concrete numbers?")` and set `confidence = outcome.p`; on `Err` or no judge, `confidence = 0.5`.

- [ ] **Step 5: Extract numbers from tool outputs**

After `brain.run(...)`, scan `session.messages` for entries with `role == "tool"` and `content: Some(json_string)`. For each, parse `serde_json::Value` and collect scalar numeric fields into `numbers: HashMap<String, f64>`: both `Value::Number` (`as_f64`) and `Value::String` that parses via `str::parse::<f64>()` (the real `indicators` tool emits numeric *strings*), keyed by JSON field name (last write wins on collision). Skip arrays/objects/bools.

- [ ] **Step 6: Fix the column bug in `record_memo`**

`record_memo` currently calls `put_memo(worker, &memo.findings, "", memo.confidence)`. Change to `put_memo(worker, &memo.findings, &memo.findings, memo.confidence)` so the `findings` column (not just `text`) is populated, matching `Memory::put_memo(worker_id, text, findings, confidence)`.

- [ ] **Step 7: Run tests + gates** — `cargo test --lib`, `cargo clippy --all-targets -- -D warnings`, `cargo fmt --check` → PASS.

- [ ] **Step 8: Commit** — `git commit -m "feat(agent): real worker memo confidence and cited numbers"`

---

## Execution order

Task 1 must land first (Tasks 2–5 depend on its `Judge` trait). After Task 1, Tasks 2–5 are independent and may be implemented in any order. Each task is independently testable and committable.

## Resolved decision

Task 4 keeps the relaxed fallback: missing/unknown `edge_class` → `Other` (unexplained), then Jev re-classifies from the thesis. This removes the "unknown string nukes the whole decision" fragility. `Other` is a first-class `EdgeClass`, and `edge_attribution` (in `src/agent/metrics.rs`) retires never-paying classes, so an unexplained trade is surfaced rather than silently accepted. (Owner-confirmed 2026-10-19.)
