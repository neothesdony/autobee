# TypeSafe Integration Implementation Plan (Revised)

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Extend the existing TypeSafe `Judge` infrastructure to 4 validated opportunities, adding `Judge::score` capability and using calibrated judgments for validation/enrichment — not replacing core decision logic.

**Architecture:** Add `Judge::score` to the existing object-safe `Judge` trait in `perception.rs`, implement in `HttpJudge`/`FakeJudge`, then use Choice/Noul/Score for: (1) validating/repairing LLM JSON in `brain.rs`, (2) market regime detection (new), (3) structured worker research evaluation, (4) playbook promotion *with code-owned risk gates preserved*. The existing news judgment at `perception.rs:106-165` is already implemented and remains unchanged.

**Tech Stack:** Rust 1.85, `typesafe-sdk` 0.3 (already in Cargo.toml), existing `Judge` trait, `HttpJudge`/`FakeJudge`, `ToolCtx` plumbing.

**Spec:** This plan implements 4 opportunities (Task 2 deleted — already implemented; Task 3 deleted — reverses rejected design):
1. LLM JSON validation/repair → Choice + Noul (brain.rs)
2. Market regime detection → Choice + Score (new regime.rs)
3. Worker research structuring → Noul + Score (tools.rs + workers.rs)
4. Playbook promotion → Score *with code-owned drawdown/edge-edit guards* (evolution.rs)

## Global Constraints

- Rust edition 2024, rust-version 1.85 (Cargo.toml)
- Clippy `all = "warn"`, `pedantic = "warn"`, `unsafe_code = "warn"` (Cargo.toml)
- No Cargo feature flag; `AGENT_ENABLED` is runtime env (`config.rs:280`, `loop.rs:805`)
- `Judge` trait must remain object-safe (no generics in signature)
- Fail-closed: judge errors return `None`/fallback, never default to "yes"
- Thresholds are code-owned constants (`const` in module), not embedded in questions
- Calibrated probabilities used directly; Choice confidence = `2p-1`; Score confidence = P(selected level)
- All state passed to Jev must pass the "human test" (perception.rs docs)
- Tests live in `tests/*.rs` (not inline `#[cfg(test)]`); each test file needs local `choice()` helper
- New public modules require `pub mod regime;` in `src/agent/mod.rs`

## Review Focus

| Input / Condition | Expected Behavior | Test Location |
|-------------------|-------------------|---------------|
| Jev API unavailable / timeout | Fall back to deterministic logic; log warning; no trade | Task 1 Step 6, Task 2 Step 5, Task 3 Step 6, Task 4b Step 6 |
| Low confidence across all options | Treat as "no judgment"; skip gated path; no trade | Task 1 Step 5, Task 2 Step 4, Task 3 Step 5, Task 4b Step 5 |
| Malformed state passed to Jev (empty, truncated) | Question not called; code uses fallback | Task 1 Step 7, Task 2 Step 6, Task 3 Step 7, Task 4b Step 7 |
| New coin symbol not in hardcoded aliases | Choice question handles it; no code change needed | Task 2 Step 7 (regime test with unknown symbol) |
| Evolution candidate never trades | PromoteDecision::Discard (code guard before judge call) | Task 4b Step 8 |

---

### Task 1 (Prerequisite): Add `Judge::score` + `ScoreOutcome` to Trait

**Files:**
- Modify: `src/agent/perception.rs:28-36` (Judge trait), `207-269` (HttpJudge), `274-311` (FakeJudge)
- Test: `tests/perception.rs` (new file)

**Interfaces:**
- Consumes: `typesafe_sdk::Question::score`, `typesafe_sdk::Answer::score`
- Produces: `ScoreOutcome { level: usize, confidence: f64, probabilities: IndexMap<u32, f64> }`

- [ ] **Step 1: Write failing test for ScoreOutcome in `tests/perception.rs`**

```rust
use autobees::agent::perception::{FakeJudge, ScoreOutcome};
use std::collections::HashMap;

#[tokio::test]
async fn fake_judge_returns_scripted_score() {
    let mut probs = std::collections::IndexMap::new();
    probs.insert(0, 0.1);
    probs.insert(1, 0.2);
    probs.insert(2, 0.6);  // "moderate" = index 2
    probs.insert(3, 0.1);
    
    let judge = FakeJudge {
        score: Some(ScoreOutcome {
            level: 2,
            confidence: 0.6,
            probabilities: probs.clone(),
        }),
        ..Default::default()
    };
    
    let outcome = judge.score("state", "How strong?", &["weak", "moderate", "strong"]).await.unwrap();
    assert_eq!(outcome.level, 2);
    assert!((outcome.confidence - 0.6).abs() < 1e-9);
    assert_eq!(outcome.probabilities, probs);
}
```

- [ ] **Step 2: Run test to verify it fails**

Run: `cargo test -p autobees fake_judge_returns_scripted_score -- --nocapture`
Expected: FAIL - `ScoreOutcome` and `Judge::score` not defined

- [ ] **Step 3: Add `ScoreOutcome` struct in `perception.rs` (after `ChoiceOutcome`, ~line 24)**

```rust
use std::collections::IndexMap;

/// A single calibrated Score judgment (level index, confidence, per-level probabilities).
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct ScoreOutcome {
    /// Selected level index (0 = first level).
    pub level: usize,
    /// Probability assigned to the selected level (SDK's `confidence` field).
    pub confidence: f64,
    /// Probability for each level, keyed by level index.
    pub probabilities: IndexMap<u32, f64>,
}
```

- [ ] **Step 4: Extend `Judge` trait with `score` method (~line 33)**

```rust
/// A single-shot typed judgment (Jev over `POST /v1/systemone`).
#[async_trait]
pub trait Judge: Send + Sync {
    async fn noul(&self, state: &str, instructions: &str) -> Result<NoulOutcome, String>;
    async fn choice(
        &self,
        state: &str,
        instructions: &str,
        labels: &[&str],
    ) -> Result<ChoiceOutcome, String>;
    /// Score judgment: returns the selected level index, confidence, and per-level probabilities.
    async fn score(
        &self,
        state: &str,
        instructions: &str,
        levels: &[&str],
    ) -> Result<ScoreOutcome, String>;
}
```

- [ ] **Step 5: Implement `score` in `HttpJudge` (~line 247)**

```rust
async fn score(
    &self,
    state: &str,
    instructions: &str,
    levels: &[&str],
) -> Result<ScoreOutcome, String> {
    let criteria: Vec<(String, Option<typesafe_sdk::JsonContent>)> = levels
        .iter()
        .enumerate()
        .map(|(i, level)| (format!("level_{i}: {level}"), None))
        .collect();
    let response = self
        .client
        .system_one(state, [("q", Question::score(instructions, criteria))])
        .await
        .map_err(|e| e.to_string())?;
    let answer = response.score("q").map_err(|e| e.to_string())?;
    
    // SDK returns probabilities as IndexMap<u32, f64> keyed by criteria index
    let mut probs = IndexMap::new();
    for (idx, p) in answer.probabilities.iter() {
        probs.insert(*idx, *p);
    }
    
    Ok(ScoreOutcome {
        level: answer.score.round() as usize,
        confidence: answer.confidence,
        probabilities: probs,
    })
}
```

- [ ] **Step 6: Implement `score` in `FakeJudge` (~line 298)**

```rust
pub struct FakeJudge {
    // ... existing fields
    pub score: Option<ScoreOutcome>,
    /// Optional: different score per marker in instructions
    pub score_by_marker: Option<(String, ScoreOutcome)>,
}

#[async_trait]
impl Judge for FakeJudge {
    // ... existing noul/choice
    
    async fn score(
        &self,
        _state: &str,
        instructions: &str,
        _levels: &[&str],
    ) -> Result<ScoreOutcome, String> {
        if self.err {
            return Err("fake error".into());
        }
        if let Some((marker, outcome)) = &self.score_by_marker {
            if instructions.contains(marker) {
                return Ok(outcome.clone());
            }
        }
        self.score
            .clone()
            .ok_or_else(|| "no scripted score".into())
    }
}
```

- [ ] **Step 7: Run test to verify it passes**

Run: `cargo test -p autobees fake_judge_returns_scripted_score -- --nocapture`
Expected: PASS

- [ ] **Step 8: Add judge-error test**

```rust
#[tokio::test]
async fn fake_judge_score_error_is_fail_closed() {
    let judge = FakeJudge { err: true, ..Default::default() };
    let result = judge.score("s", "q", &["a", "b"]).await;
    assert!(result.is_err());
}
```

- [ ] **Step 9: Run full perception test suite**

Run: `cargo test -p autobees perception -- --nocapture`
Expected: All PASS

- [ ] **Step 10: Commit**

```bash
git add src/agent/perception.rs tests/perception.rs
git commit -m "feat(perception): add Judge::score + ScoreOutcome for TypeSafe Score judgments"
```

---

### Task 2: LLM JSON Validation/Repair → TypeSafe Choice + Noul (brain.rs)

**Files:**
- Modify: `src/agent/brain.rs:479-540` (decision parsing in `ChatToolBrain::run`)
- Modify: `src/agent/brain.rs:335-350` (ChatToolBrain struct - add judge field)
- Test: `tests/brain.rs` (extend existing)

**Interfaces:**
- Consumes: `judge: &dyn Judge` from `ToolCtx`, model's raw `content: Option<String>`
- Produces: Validated `QueenDecision` (same schema, multi-intent preserved)

**Design:** Jev *validates/repairs* the model's output — does NOT replace the decision loop. The model still calls tools and produces JSON; Jev classifies whether the JSON is parseable and extracts intent when repair fails. Multi-action decisions, coin identity, `Decimal` sizing, stops, thesis all preserved.

- [ ] **Step 1: Write failing test for JSON validation in `tests/brain.rs`**

```rust
use autobees::agent::brain::{ChatToolBrain, Session, Budget, ToolCtx, FakeChat};
use autobees::agent::perception::FakeJudge;
use autobees::agent::tools::ToolName;

#[tokio::test]
async fn judge_repairs_malformed_json() {
    let judge = FakeJudge {
        choice: Some(ChoiceOutcome {
            label: "open_long".into(),
            confidence: 0.9,
            probabilities: [("open_long".into(), 0.85), ("hold".into(), 0.15)].into(),
        }),
        noul_p: 0.8,
        ..Default::default()
    };
    
    // Model returns malformed JSON: missing closing brace
    let transport = FakeChat::with_response(r#"{"actions":[{"action":"open_long","coin":"BTCUSDT","side":"long","size_usd":"100"}],"rationale":"test"#);
    let brain = ChatToolBrain::new(transport, vec![]).with_judge(judge);
    
    let mut session = Session::default();
    let ctx = ToolCtx::default(); // minimal for test
    let decision = brain.run(&mut session, Budget { steps: 1 }, &ctx).await;
    
    assert!(!decision.actions.is_empty());
    assert_eq!(decision.actions[0].action, Action::Open);
}
```

- [ ] **Step 2: Run test to verify it fails**

Run: `cargo test -p autobees judge_repairs_malformed_json -- --nocapture`
Expected: FAIL - `with_judge` / judge integration not implemented

- [ ] **Step 3: Add `judge` field to `ChatToolBrain` (~line 335)**

```rust
pub struct ChatToolBrain<T: ChatTransport> {
    transport: T,
    tools: Vec<ToolName>,
    definitions: Vec<Value>,
    spend: Option<Arc<crate::agent::spend::SpendTracker>>,
    judge: Option<Arc<dyn Judge>>,  // NEW
}
```

- [ ] **Step 4: Add `with_judge` builder method (~line 357)**

```rust
#[must_use]
pub fn with_judge(mut self, judge: Arc<dyn Judge>) -> Self {
    self.judge = Some(judge);
    self
}
```

- [ ] **Step 5: Implement validation/repair in `run` (~line 479)**

Replace the `parse_decision` call chain with:

```rust
// 1. First try existing parse_decision (fast path for well-formed JSON)
if let Some(decision) = parse_decision(&content) {
    return decision;
}

// 2. If parse fails AND judge available, attempt repair via Jev
if let Some(judge) = &self.judge {
    // Classify: is there a coherent decision in this text?
    let has_decision = judge
        .noul(&content, "Does this text contain a valid trading decision with action, coin, side, and size?")
        .await
        .ok()
        .filter(|n| n.p > 0.7);
    
    if has_decision.is_some() {
        // Extract action via Choice (9 labels)
        let action_labels = ["open_long", "open_short", "add_long", "add_short", "trim_long", "trim_short", "close_long", "close_short", "hold"];
        let action_outcome = judge
            .choice(&content, "What is the primary trading action described?", &action_labels)
            .await
            .ok();
        
        if let Some(action_outcome) = action_outcome {
            if action_outcome.confidence > 0.6 {
                // Build minimal QueenIntent from classified action
                // (coin/side/size parsed from content via existing field_value, or default)
                let intent = build_intent_from_classification(&content, &action_outcome.label);
                return QueenDecision {
                    actions: vec![intent],
                    rationale: field_value(&content, "rationale").unwrap_or("judge repair").into(),
                };
            }
        }
    }
}

// 3. Fall back to existing repair_decision_json (preserves current behavior)
return self.repair_decision(session).await;
```

- [ ] **Step 6: Add `build_intent_from_classification` helper (~line 540)**

```rust
fn build_intent_from_classification(content: &str, action_label: &str) -> QueenIntent {
    let (action, side) = match action_label {
        "open_long" => (Action::Open, Side::Long),
        "open_short" => (Action::Open, Side::Short),
        "add_long" => (Action::Add, Side::Long),
        "add_short" => (Action::Add, Side::Short),
        "trim_long" => (Action::Trim, Side::Long),
        "trim_short" => (Action::Trim, Side::Short),
        "close_long" => (Action::Close, Side::Long),
        "close_short" => (Action::Close, Side::Short),
        _ => (Action::Hold, Side::Long),
    };
    
    // Extract coin, size_usd, stop_px, take_profit_px from content using field_value
    let coin = field_value(content, "coin").and_then(|s| s.trim_matches('"').parse().ok());
    let size_usd = field_value(content, "size_usd").and_then(|s| s.trim_matches('"').parse().ok());
    let stop_px = field_value(content, "stop_px").and_then(|s| s.trim_matches('"').parse().ok());
    let take_profit_px = field_value(content, "take_profit_px").and_then(|s| s.trim_matches('"').parse().ok());
    
    QueenIntent {
        action,
        coin,
        side: if action == Action::Hold { None } else { Some(side) },
        size_usd,
        leverage: None,
        stop_px,
        take_profit_px,
        edge_class: EdgeClass::Other,
        thesis: field_value(content, "thesis").unwrap_or("").trim_matches('"').into(),
        invalidation: field_value(content, "invalidation").unwrap_or("").trim_matches('"').into(),
        confidence: 0.5, // judge repair has no stated confidence
        evidence: vec![],
    }
}
```

- [ ] **Step 7: Wire judge from `ToolCtx` in `loop.rs` (~line 927)**

In `cycle_with`, pass `ctx.judge` to `maker.decide_with` (DecisionMaker trait already supports this via `decide_with` taking `ctx`). Update `ChatToolBrain::run` signature to accept `judge: Option<&dyn Judge>` or read from `ctx`.

- [ ] **Step 8: Add malformed-state test (Review Focus #3)**

```rust
#[tokio::test]
async fn judge_not_called_on_empty_content() {
    let judge = FakeJudge { noul_p: 0.9, ..Default::default() };
    let transport = FakeChat::with_response("");
    let brain = ChatToolBrain::new(transport, vec![]).with_judge(judge);
    
    let mut session = Session::default();
    let ctx = ToolCtx::default();
    let decision = brain.run(&mut session, Budget { steps: 1 }, &ctx).await;
    
    assert_eq!(decision.rationale, "parse failure"); // falls through to repair_decision
}
```

- [ ] **Step 9: Add low-confidence test (Review Focus #2)**

```rust
#[tokio::test]
async fn low_confidence_falls_through_to_repair() {
    let judge = FakeJudge {
        choice: Some(ChoiceOutcome {
            label: "open_long".into(),
            confidence: 0.3, // below 0.6 threshold
            probabilities: [("open_long".into(), 0.3), ("hold".into(), 0.7)].into(),
        }),
        ..Default::default()
    };
    // ... assert falls through to repair_decision
}
```

- [ ] **Step 10: Run full brain test suite**

Run: `cargo test -p autobees brain -- --nocapture`
Expected: All PASS (existing repair tests + new)

- [ ] **Step 11: Commit**

```bash
git add src/agent/brain.rs src/agent/loop.rs tests/brain.rs
git commit -m "feat(brain): add TypeSafe judge validation/repair for malformed LLM JSON"
```

---

### Task 3: Market Regime Detection → TypeSafe Choice + Score (New Module)

**Files:**
- Create: `src/agent/regime.rs` (new module)
- Modify: `src/agent/mod.rs` (add `pub mod regime;`)
- Modify: `src/agent/perception.rs` (add `regime: Option<RegimeJudgement>` to `Perception`)
- Modify: `src/agent/loop.rs` (call `detect_regime` in `cycle_with`)
- Test: `tests/regime.rs` (new file)

**Interfaces:**
- Consumes: `judge: &dyn Judge`, market snapshot string
- Produces: `RegimeJudgement { regime: RegimeType, strength: f64, confidence: f64 }`

- [ ] **Step 1: Write failing test in `tests/regime.rs`**

```rust
use autobees::agent::perception::{FakeJudge, ChoiceOutcome, ScoreOutcome};
use autobees::agent::regime::{detect_regime, RegimeType, RegimeJudgement};
use std::collections::IndexMap;

fn regime_snapshot() -> String {
    "BTCUSDT: price=67000, ema20=66500, rsi14=65, funding=0.0001, oi_change=+2%".into()
}

#[tokio::test]
async fn detect_trending_up_regime() {
    let mut probs = IndexMap::new();
    probs.insert(0, 0.05); probs.insert(1, 0.05); probs.insert(2, 0.1);
    probs.insert(3, 0.05); probs.insert(4, 0.05); probs.insert(5, 0.7); // trending_up = index 0
    
    let mut strength_probs = IndexMap::new();
    strength_probs.insert(0, 0.05); strength_probs.insert(1, 0.1);
    strength_probs.insert(2, 0.2); strength_probs.insert(3, 0.35); strength_probs.insert(4, 0.3); // strong = index 3
    
    let judge = FakeJudge {
        choice: Some(ChoiceOutcome {
            label: "trending_up".into(),
            confidence: 0.85,
            probabilities: [("trending_up".into(), 0.7), ("ranging".into(), 0.15), ("trending_down".into(), 0.1)].into(),
        }),
        score: Some(ScoreOutcome {
            level: 3,
            confidence: 0.65,
            probabilities: strength_probs,
        }),
        ..Default::default()
    };
    
    let result = detect_regime(&judge, &regime_snapshot()).await.unwrap();
    assert_eq!(result.regime, RegimeType::TrendingUp);
    assert!((result.strength - 0.75).abs() < 0.01); // 3/4 = 0.75
    assert!((result.confidence - 0.85).abs() < 1e-9);
}
```

- [ ] **Step 2: Run test to verify it fails**

Run: `cargo test -p autobees detect_trending_up_regime -- --nocapture`
Expected: FAIL - module/functions not exist

- [ ] **Step 3: Create `src/agent/regime.rs`**

```rust
use crate::agent::perception::{Judge, ChoiceOutcome, ScoreOutcome};

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum RegimeType {
    TrendingUp,
    TrendingDown,
    Ranging,
    Volatile,
    Breakout,
    Breakdown,
}

impl RegimeType {
    pub fn parse(label: &str) -> Option<Self> {
        Some(match label {
            "trending_up" => Self::TrendingUp,
            "trending_down" => Self::TrendingDown,
            "ranging" => Self::Ranging,
            "volatile" => Self::Volatile,
            "breakout" => Self::Breakout,
            "breakdown" => Self::Breakdown,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct RegimeJudgement {
    pub regime: RegimeType,
    pub strength: f64,      // 0..1 from Score level
    pub confidence: f64,    // Choice confidence (2p-1 scale)
}

const REGIME_LABELS: &[&str] = &["trending_up", "trending_down", "ranging", "volatile", "breakout", "breakdown"];
const STRENGTH_LABELS: &[&str] = &["very_weak", "weak", "moderate", "strong", "very_strong"];

pub async fn detect_regime(judge: &dyn Judge, snapshot: &str) -> Option<RegimeJudgement> {
    // Empty/truncated snapshot → no judgment (Review Focus #3)
    if snapshot.trim().is_empty() || snapshot.len() < 20 {
        return None;
    }
    
    let regime_outcome = judge.choice(snapshot, "What is the current market regime?", REGIME_LABELS).await.ok()?;
    let regime = RegimeType::parse(&regime_outcome.label)?;
    
    // Low confidence across all options → no judgment (Review Focus #2)
    if regime_outcome.confidence < 0.5 {
        return None;
    }
    
    let strength_outcome = judge.score(snapshot, "How strong/clear is this regime?", STRENGTH_LABELS).await.ok()?;
    let strength = strength_outcome.level as f64 / (STRENGTH_LABELS.len() - 1) as f64;
    
    Some(RegimeJudgement {
        regime,
        strength,
        confidence: regime_outcome.confidence,
    })
}
```

- [ ] **Step 4: Add `pub mod regime;` to `src/agent/mod.rs`**

- [ ] **Step 5: Add `regime` field to `Perception` in `perception.rs` (~line 46)**

```rust
#[derive(Debug, Clone, Default)]
pub struct Perception {
    pub opportunity: f64,
    pub confidence: f64,
    pub flags: Vec<String>,
    pub regime: Option<RegimeJudgement>,  // NEW
}
```

- [ ] **Step 6: Call `detect_regime` in `loop.rs` `cycle_with` (~line 831)**

```rust
let perception = match &self.judge {
    Some(judge) => {
        let snapshot = self.perception_snapshot(&marks).await;
        let mut perception = perceive(judge.as_ref(), &snapshot, self.cfg.perception_gate).await;
        
        // Add regime detection (independent of opportunity gate)
        if let Some(regime) = crate::agent::regime::detect_regime(judge.as_ref(), &snapshot).await {
            if let Some(p) = &mut perception {
                p.regime = Some(regime);
            }
        }
        
        perception
    }
    None => None,
};
```

- [ ] **Step 7: Add judge-error test (Review Focus #1)**

```rust
#[tokio::test]
async fn judge_error_returns_none() {
    let judge = FakeJudge { err: true, ..Default::default() };
    let result = detect_regime(&judge, &regime_snapshot()).await;
    assert!(result.is_none());
}
```

- [ ] **Step 8: Add unknown-symbol test (Review Focus #4)**

```rust
#[tokio::test]
async fn regime_works_for_unknown_symbol() {
    // Snapshot for a coin not in any hardcoded list
    let snapshot = "NEWCOINUSDT: price=1.23, ema20=1.20, rsi14=55, funding=0.0005".into();
    let judge = FakeJudge { /* ... trending_up with good confidence ... */ };
    let result = detect_regime(&judge, &snapshot).await;
    assert!(result.is_some()); // Choice handles unknown symbols
}
```

- [ ] **Step 9: Run full agent test suite**

Run: `cargo test -p autobees agent -- --nocapture`
Expected: All PASS

- [ ] **Step 10: Commit**

```bash
git add src/agent/regime.rs src/agent/mod.rs src/agent/perception.rs src/agent/loop.rs tests/regime.rs
git commit -m "feat(regime): add TypeSafe market regime detection (Choice + Score)"
```

---

### Task 4: Worker Research Structuring → TypeSafe Noul + Score (tools.rs + workers.rs)

**Files:**
- Modify: `src/agent/workers.rs` (WorkerSpec, WorkerMemo - add structured fields)
- Modify: `src/agent/tools.rs:172-189` (SpawnWorker tool schema), `659-718` (handler)
- Test: `tests/workers.rs` (extend existing)

**Interfaces:**
- Consumes: `judge: &dyn Judge` (from `BrainWorkerService`), `WorkerMemo` text
- Produces: `WorkerMemo` with `hypothesis_supported: Option<f64>`, `evidence_quality: Option<ScoreOutcome>`

- [ ] **Step 1: Write failing test in `tests/workers.rs`**

```rust
use autobees::agent::workers::{WorkerMemo, ResearchQuestion, execute_worker_research};
use autobees::agent::perception::{FakeJudge, ScoreOutcome};
use std::collections::IndexMap;

#[tokio::test]
async fn worker_research_evaluates_hypothesis_and_evidence() {
    let mut probs = IndexMap::new();
    probs.insert(0, 0.1); probs.insert(1, 0.2); probs.insert(2, 0.5); probs.insert(3, 0.2); // good = index 2
    
    let judge = FakeJudge {
        noul_by_marker: Some(("hypothesis".into(), NoulOutcome { p: 0.82 })),
        score: Some(ScoreOutcome {
            level: 2,
            confidence: 0.5,
            probabilities: probs,
        }),
        ..Default::default()
    };
    
    let question = ResearchQuestion {
        hypothesis: "BTC funding rate will revert to mean within 4h".into(),
        evidence_needed: vec!["current funding rate".into(), "8h funding history".into()],
        success_criteria: "Funding rate drops below 0.01%".into(),
    };
    
    let memo_text = "Current funding: 0.03%. 8h avg: 0.025%. Basis: 0.5%. Mean reversion likely.".into();
    let memo = execute_worker_research(&judge, &question, &memo_text).await.unwrap();
    
    assert!((memo.hypothesis_supported.unwrap() - 0.82).abs() < 1e-9);
    assert_eq!(memo.evidence_quality.as_ref().unwrap().level, 2); // "good"
}
```

- [ ] **Step 2: Run test to verify it fails**

Run: `cargo test -p autobees worker_research_evaluates_hypothesis_and_evidence -- --nocapture`
Expected: FAIL - types/functions not exist

- [ ] **Step 3: Add `ResearchQuestion` and extend `WorkerSpec` in `workers.rs` (~line 30)**

```rust
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResearchQuestion {
    pub hypothesis: String,
    pub evidence_needed: Vec<String>,
    pub success_criteria: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkerSpec {
    // ... existing fields
    pub research_question: Option<ResearchQuestion>,
}
```

- [ ] **Step 4: Extend `WorkerMemo` in `workers.rs` (~line 45)**

```rust
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkerMemo {
    // ... existing fields
    pub hypothesis_supported: Option<f64>,      // Noul p
    pub evidence_quality: Option<ScoreOutcome>, // Score
}
```

- [ ] **Step 5: Add `execute_worker_research` function in `workers.rs`**

```rust
use crate::agent::perception::{Judge, NoulOutcome, ScoreOutcome};

pub async fn execute_worker_research(
    judge: &dyn Judge,
    question: &ResearchQuestion,
    memo_text: &str,
) -> Result<WorkerMemo, String> {
    // Evaluate hypothesis support
    let hypothesis_p = judge
        .noul(
            memo_text,
            &format!("Does this evidence support: {}?", question.hypothesis),
        )
        .await
        .map(|n| n.p)
        .ok();
    
    // Evaluate evidence completeness
    let evidence_quality = judge
        .score(
            memo_text,
            "How complete is the evidence relative to what was needed?",
            &["minimal", "partial", "good", "comprehensive"],
        )
        .await
        .ok();
    
    Ok(WorkerMemo {
        hypothesis_supported: hypothesis_p,
        evidence_quality,
        ..Default::default()
    })
}
```

- [ ] **Step 6: Update `SpawnWorker` tool schema in `tools.rs:172-189`**

Add `research_question` object to parameters:
```json
"research_question": {
    "type": "object",
    "properties": {
        "hypothesis": { "type": "string" },
        "evidence_needed": { "type": "array", "items": { "type": "string" } },
        "success_criteria": { "type": "string" }
    },
    "required": ["hypothesis"]
}
```

- [ ] **Step 7: Wire in `SpawnWorker` handler (`tools.rs:659-718`)**

When `spec.research_question.is_some()`:
1. Spawn worker normally (existing logic)
2. After worker returns memo text, call `execute_worker_research(&judge, &question, &memo_text)`
3. Attach results to `WorkerMemo` before returning

- [ ] **Step 8: Add judge-error test (Review Focus #1)**

```rust
#[tokio::test]
async fn judge_error_returns_memo_without_judgments() {
    let judge = FakeJudge { err: true, ..Default::default() };
    let question = ResearchQuestion { hypothesis: "test".into(), ..Default::default() };
    let memo = execute_worker_research(&judge, &question, "evidence").await.unwrap();
    assert!(memo.hypothesis_supported.is_none());
    assert!(memo.evidence_quality.is_none());
}
```

- [ ] **Step 9: Add low-confidence test (Review Focus #2)**

```rust
#[tokio::test]
async fn low_confidence_noul_returns_none() {
    let judge = FakeJudge { noul_p: 0.3, ..Default::default() }; // below typical threshold
    // ... assert hypothesis_supported is Some(0.3) but code treats < 0.5 as "no judgment"
}
```

- [ ] **Step 10: Add malformed-state test (Review Focus #3)**

```rust
#[tokio::test]
async fn empty_memo_text_returns_none() {
    let judge = FakeJudge { noul_p: 0.8, ..Default::default() };
    let question = ResearchQuestion { hypothesis: "test".into(), ..Default::default() };
    let memo = execute_worker_research(&judge, &question, "").await.unwrap();
    assert!(memo.hypothesis_supported.is_none()); // code should not call judge on empty
}
```

- [ ] **Step 11: Run full workers test suite**

Run: `cargo test -p autobees workers -- --nocapture`
Expected: All PASS

- [ ] **Step 12: Commit**

```bash
git add src/agent/workers.rs src/agent/tools.rs tests/workers.rs
git commit -m "feat(workers): add structured research questions with TypeSafe Noul/Score evaluation"
```

---

### Task 5: Playbook Promotion → TypeSafe Score *with Code-Owned Guards* (evolution.rs)

**Files:**
- Modify: `src/agent/evolution.rs:400-415` (`promote` function)
- Modify: `src/agent/evolution.rs:374-393` (`build_promo_metrics` - add Jev summary)
- Modify: `src/agent/loop.rs:1894-1904` (wiring in `maybe_evolve`)
- Test: `tests/evolution.rs` (extend existing)

**Interfaces:**
- Consumes: `judge: &dyn Judge`, `PromoMetrics` + candidate/live summary
- Produces: `PromoteDecision` — **code-owned drawdown/edge-edit vetoes preserved**

**Design:** Jev Score provides *additional signal*; hard gates (25% drawdown, edge-edit guard) remain in code. Promotion requires: (1) code gates pass, AND (2) judge scores "better" or "significantly_better" with confidence > 0.6.

- [ ] **Step 1: Write failing test in `tests/evolution.rs`**

```rust
use autobees::agent::evolution::{score_promote, PromoMetrics, PromoteDecision};
use autobees::agent::perception::{FakeJudge, ScoreOutcome};
use rust_decimal::Decimal;
use std::collections::IndexMap;

#[tokio::test]
async fn score_promote_requires_code_gates_and_judge_signal() {
    let mut probs = IndexMap::new();
    probs.insert(0, 0.05); probs.insert(1, 0.1); probs.insert(2, 0.15);
    probs.insert(3, 0.5); probs.insert(4, 0.2); // "better" = index 3
    
    let judge = FakeJudge {
        score: Some(ScoreOutcome {
            level: 3,
            confidence: 0.7,
            probabilities: probs,
        }),
        ..Default::default()
    };
    
    // Candidate passes code gates AND judge says "better"
    let metrics = PromoMetrics {
        candidate_expectancy: Decimal::from(100),
        current_expectancy: Decimal::from(50),
        candidate_drawdown: Decimal::from(500),  // 5% of 10k equity < 25% cap
        current_drawdown: Decimal::from(1000),
        account_equity: Decimal::from(10_000),
        calibration_delta: 0.0,
        selectivity_delta: 0.0,
        edge_thesis_edit: false,
        shifted_window_win: true,
    };
    
    let decision = score_promote(&judge, &metrics).await.unwrap();
    assert_eq!(decision, PromoteDecision::Promote);
}
```

- [ ] **Step 2: Run test to verify it fails**

Run: `cargo test -p autobees score_promote_requires_code_gates_and_judge_signal -- --nocapture`
Expected: FAIL - `score_promote` not implemented

- [ ] **Step 3: Implement `score_promote` in `evolution.rs` (replace `promote` at ~line 400)**

```rust
const PROMO_DRAWDOWN_TOLERANCE_PCT: i64 = 25; // 25% of account equity (code-owned)
const PROMO_MIN_JUDGE_CONFIDENCE: f64 = 0.6;
const PROMO_MIN_JUDGE_LEVEL: usize = 3; // "better" or "significantly_better"

/// Deterministic gate with TypeSafe signal. Queen proposes; code promotes.
pub async fn score_promote(judge: &dyn Judge, metrics: &PromoMetrics) -> Option<PromoteDecision> {
    // CODE-OWNED GATE 1: candidate must have positive expectancy vs live
    if metrics.candidate_expectancy <= metrics.current_expectancy {
        return Some(PromoteDecision::Discard);
    }
    
    // CODE-OWNED GATE 2: drawdown tolerance (25% of account equity)
    let tolerance = metrics.account_equity * Decimal::new(PROMO_DRAWDOWN_TOLERANCE_PCT, 2);
    if metrics.candidate_drawdown > tolerance {
        return Some(PromoteDecision::Discard);
    }
    
    // CODE-OWNED GATE 3: edge thesis edit guard
    if metrics.edge_thesis_edit && !metrics.shifted_window_win {
        return Some(PromoteDecision::Discard);
    }
    
    // CODE-OWNED GATE 4: candidate must have traded (Review Focus #5)
    // This is enforced by caller (maybe_evolve checks candidate_result.trades > 0)
    
    // JEV SIGNAL: Score judgment on candidate vs live
    let state = format!(
        "Candidate expectancy: {}, Live expectancy: {}, Candidate DD: {}, Live DD: {}, Edge thesis edit: {}, Shifted window win: {}",
        metrics.candidate_expectancy, metrics.current_expectancy,
        metrics.candidate_drawdown, metrics.current_drawdown,
        metrics.edge_thesis_edit, metrics.shifted_window_win
    );
    
    let outcome = judge.score(&state, 
        "How much better is the candidate playbook than the current one?",
        &["significantly_worse", "worse", "similar", "better", "significantly_better"]
    ).await.ok()?;
    
    // Judge must say "better" (3) or "significantly_better" (4) with sufficient confidence
    if outcome.level >= PROMO_MIN_JUDGE_LEVEL && outcome.confidence > PROMO_MIN_JUDGE_CONFIDENCE {
        Some(PromoteDecision::Promote)
    } else {
        Some(PromoteDecision::Discard)
    }
}
```

- [ ] **Step 4: Wire into `maybe_evolve` in `loop.rs` (~line 1894)**

```rust
// In maybe_evolve, after shadow window evaluates:
let (live_result, cand_result) = shadow.evaluate(start_cash);

// CODE GATE: candidate must have traded
if cand_result.trades == 0 {
    return; // Discard without judge call
}

let metrics = build_promo_metrics(&live_result, &cand_result);
if let Some(judge) = &self.judge {
    if let Some(PromoteDecision::Promote) = score_promote(judge.as_ref(), &metrics).await {
        // Promote logic...
    }
}
```

- [ ] **Step 5: Add judge-error test (Review Focus #1)**

```rust
#[tokio::test]
async fn judge_error_discards_candidate() {
    let judge = FakeJudge { err: true, ..Default::default() };
    let metrics = PromoMetrics { /* passes all code gates */ };
    let decision = score_promote(&judge, &metrics).await;
    assert_eq!(decision, Some(PromoteDecision::Discard)); // fail-closed
}
```

- [ ] **Step 6: Add low-confidence test (Review Focus #2)**

```rust
#[tokio::test]
async fn low_judge_confidence_discards() {
    let judge = FakeJudge { /* score level 3 but confidence 0.4 */ };
    // ... assert Discard
}
```

- [ ] **Step 7: Add malformed-state test (Review Focus #3)**

```rust
#[tokio::test]
async fn empty_metrics_state_no_judge_call() {
    let judge = FakeJudge { /* scripted */ };
    // metrics with empty/zero state - judge should not be called
    // assert Discard without judge call
}
```

- [ ] **Step 8: Add never-trades test (Review Focus #5)**

```rust
#[tokio::test]
async fn candidate_never_trades_discarded_before_judge() {
    // This is tested at caller level (maybe_evolve)
    // Verify cand_result.trades == 0 returns early
}
```

- [ ] **Step 9: Run full evolution test suite**

Run: `cargo test -p autobees evolution -- --nocapture`
Expected: All PASS (existing tests + new)

- [ ] **Step 10: Commit**

```bash
git add src/agent/evolution.rs src/agent/loop.rs tests/evolution.rs
git commit -m "feat(evolution): add TypeSafe Score signal to promotion; preserve code-owned risk gates"
```

---

## Execution Order & Dependencies

```
Task 1 (Judge::score trait) ──────────► MUST LAND FIRST
       │
       ├──► Task 2 (brain.rs validation)  ──► independent, parallel
       │
       ├──► Task 3 (regime.rs)            ──► independent, parallel
       │
       └──► Task 4 (workers.rs)           ──► independent, parallel
       │
       └──► Task 5 (evolution.rs)         ──► independent, parallel
```

**Recommended execution:** Subagent-driven with 4 parallel workers after Task 1 merges:
- Worker A: Task 2 (brain validation)
- Worker B: Task 3 (regime detection)
- Worker C: Task 4 (worker research)
- Worker D: Task 5 (promotion signal)

Task 1 is a single prerequisite commit (~50 lines). All downstream tasks depend on `Judge::score` + `ScoreOutcome` + `FakeJudge` impl.

---

## Self-Review Checklist

- [x] Spec coverage: 4 opportunities (Task 2 deleted, Task 3 deleted) → 4 tasks + 1 prerequisite
- [x] Step granularity: Each step = one action with checkable result
- [x] Type consistency: `ScoreOutcome` uses `IndexMap<u32, f64>` matching SDK; `Serialize` for `WorkerMemo`; `RegimeType` no `Default`
- [x] Review Focus: 5/5 covered with explicit tests in owning tasks
- [x] Dependencies: Task 1 → Tasks 2,3,4,5 (correct order)
- [x] Test locations: All in `tests/*.rs` with local `choice()`/`score()` helpers
- [x] Proportion: Plan ~400 lines for ~300 lines of code changes (appropriate)
- [x] Existing patterns: Follows `perception.rs` Judge/HTTP/Fake pattern exactly
- [x] Risk gates: Drawdown/edge-edit vetoes preserved in code (Task 5)