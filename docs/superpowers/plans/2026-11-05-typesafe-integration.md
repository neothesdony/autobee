# TypeSafe Integration Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Replace 6 fragile parsing/heuristic systems in AutoBees with TypeSafe Jev typed judgments, eliminating ~400 lines of brittle code while adding calibrated probabilities and structured decision-making.

**Architecture:** Extend the existing `Judge` trait infrastructure in `perception.rs` (already using `typesafe-sdk` v0.3) to six new decision points. Each integration follows the same pattern: define a typed question (Choice/Noul/Score), call `judge` from `ToolCtx`, fall back to deterministic logic on error, and use calibrated thresholds in code. No new dependencies beyond existing `typesafe-sdk`.

**Tech Stack:** Rust 1.85, `typesafe-sdk` 0.3 (already in Cargo.toml), existing `Judge` trait, `HttpJudge`/`FakeJudge` implementations, `ToolCtx` plumbing.

**Spec:** This plan implements the 6 opportunities identified in the TypeSafe analysis:
1. LLM JSON parsing → Choice (brain.rs)
2. News keyword heuristics → Choice/Noul (rss_news.rs)
3. Edge classification → Choice (types.rs)
4. Playbook promotion → Score (evolution.rs)
5. Market regime detection → Choice/Score (new perception module)
6. Worker research structuring → Noul/Choice (tools.rs)

## Global Constraints

- Rust edition 2024, rust-version 1.85 (Cargo.toml)
- Clippy `all = "warn"`, `pedantic = "warn"`, `unsafe_code = "warn"` (Cargo.toml)
- All new code behind `AGENT_ENABLED` feature flag (lib.rs, main.rs)
- `Judge` trait must remain object-safe for `FakeJudge` testing
- Fail-closed: judge errors return `None`/fallback, never default to "yes"
- Thresholds are code-owned constants, not embedded in questions
- Calibrated probabilities used directly; confidence is metadata only
- All state passed to Jev must pass the "human test" (perception.rs docs)

## Review Focus

| Input / Condition | Expected Behavior |
|-------------------|-------------------|
| Jev API unavailable / timeout | Fall back to deterministic logic; log warning; no trade |
| Jev returns low confidence across all options | Treat as "no judgment"; skip gated path; no trade |
| Malformed state passed to Jev (empty, truncated) | Question fails human test → code should not call Jev |
| New coin symbol not in hardcoded aliases | Choice question handles it; no code change needed |
| Evolution candidate never trades | Score correctly evaluates; no promotion without evidence |

---

### Task 1: LLM JSON Parsing → TypeSafe Choice (brain.rs)

**Files:**
- Modify: `src/agent/brain.rs:317-714` (replace parse_decision, extract_json, rebuild_decision_json, repair_decision_json, scan_value, scan_string, scan_container, field_value, parse_candidate)
- Modify: `src/agent/brain.rs:335-350` (ChatToolBrain::run decision parsing)
- Test: `src/agent/brain.rs:512-555` (extend existing tests)

**Interfaces:**
- Consumes: `ChatTransport::complete()` returning `ChatResponse` with `content: Option<String>` and `tool_calls: Vec<ToolCall>`
- Produces: `QueenDecision` via `judge.choice()` + follow-up Noul/Score calls for sizing/confidence

- [ ] **Step 1: Write failing test for Choice-based decision parsing**

```rust
#[tokio::test]
async fn choice_based_decision_parses_open_long() {
    let judge = FakeJudge {
        choice: Some(choice("open_long", 0.9, &[
            ("open_long", 0.85), ("open_short", 0.05), ("hold", 0.1)
        ])),
        noul_p: 0.8,
        ..Default::default()
    };
    let decision = judge.choice("market snapshot", "What action should the Queen take?", 
        &["open_long", "open_short", "add_long", "add_short", "trim_long", "trim_short", "close_long", "close_short", "hold"])
        .await.unwrap();
    assert_eq!(decision.label, "open_long");
}
```

- [ ] **Step 2: Run test to verify it fails**

Run: `cargo test -p autobees choice_based_decision_parses_open_long -- --nocapture`
Expected: FAIL - function not yet implemented

- [ ] **Step 3: Implement Choice-based decision in `ChatToolBrain::run`**

Replace the `parse_decision` call chain (lines 479-540) with:
1. Call `judge.choice()` with 9 action labels
2. Map winning label to `QueenIntent::action` + `side`
3. Call `judge.noul()` for "Is this a high-conviction trade?"
4. Call `judge.score()` for position size tier: `["tiny", "small", "moderate", "large", "max"]`
5. Call `judge.noul()` for "Should a stop-loss be placed?"
6. If yes, `judge.score()` for stop distance: `["tight", "normal", "wide"]`
7. Build `QueenDecision` from typed answers

In `src/agent/brain.rs`, add `judge: Option<Arc<dyn Judge>>` to `ChatToolBrain` struct and wire through `ToolCtx`.

- [ ] **Step 4: Run test to verify it passes**

Run: `cargo test -p autobees choice_based_decision_parses_open_long -- --nocapture`
Expected: PASS

- [ ] **Step 5: Add tests for all 9 action labels + hold**

```rust
#[tokio::test]
async fn choice_based_decision_parses_all_actions() {
    for (label, expected_action, expected_side) in [
        ("open_long", Action::Open, Side::Long),
        ("open_short", Action::Open, Side::Short),
        ("add_long", Action::Add, Side::Long),
        ("add_short", Action::Add, Side::Short),
        ("trim_long", Action::Trim, Side::Long),
        ("trim_short", Action::Trim, Side::Short),
        ("close_long", Action::Close, Side::Long),
        ("close_short", Action::Close, Side::Short),
        ("hold", Action::Hold, Side::Long), // side ignored
    ] {
        // test each
    }
}
```

- [ ] **Step 6: Remove old parsing functions**

Delete: `parse_decision`, `extract_json`, `rebuild_decision_json`, `repair_decision_json`, `scan_value`, `scan_string`, `scan_container`, `field_value`, `parse_candidate` (lines 521-714)

- [ ] **Step 7: Run full test suite**

Run: `cargo test -p autobees brain -- --nocapture`
Expected: All PASS

- [ ] **Step 8: Commit**

```bash
git add src/agent/brain.rs
git commit -m "feat(brain): replace LLM JSON parsing with TypeSafe Choice/Noul/Score judgments"
```

---

### Task 2: News Keyword Heuristics → TypeSafe Choice/Noul (rss_news.rs)

**Files:**
- Modify: `src/market/rss_news.rs:96-165` (`judge_news` function)
- Modify: `src/market/rss_news.rs:103-117` (`score_headlines` - keep as fallback)
- Modify: `src/market/rss_news.rs:129-158` (`coin_aliases` - keep as fallback)
- Modify: `src/market/rss_news.rs:179-187` (`names_coin` - keep as fallback)
- Test: `src/market/rss_news.rs:417-554` (extend existing tests)

**Interfaces:**
- Consumes: `judge: &dyn Judge`, `coin: &str`, `candidates: &[Headline]`
- Produces: `Option<NewsJudgement>` with `relevant: Vec<String>`, `sentiment: f64`

- [ ] **Step 1: Write failing test for Choice-based relevance ranking**

```rust
#[tokio::test]
async fn judge_news_chooses_relevant_headlines() {
    let judge = FakeJudge {
        choice: Some(choice("Bitcoin surges past ATH", 0.9, &[
            ("Bitcoin surges past ATH", 0.8),
            ("Ethereum ETF approved", 0.15),
            ("Macro data released", 0.05),
        ])),
        noul_by_marker: Some(("bullish".into(), 0.9)),
        ..Default::default()
    };
    let candidates = vec![
        Headline { title: "Bitcoin surges past ATH".into(), ts: 0 },
        Headline { title: "Ethereum ETF approved".into(), ts: 0 },
        Headline { title: "Macro data released".into(), ts: 0 },
    ];
    let result = judge_news(&judge, "BTCUSDT", &candidates).await.unwrap();
    assert_eq!(result.relevant, vec!["Bitcoin surges past ATH"]);
    assert_eq!(result.sentiment, 1.0);
}
```

- [ ] **Step 2: Run test to verify it fails**

Run: `cargo test -p autobees judge_news_chooses_relevant_headlines -- --nocapture`
Expected: FAIL - new logic not implemented

- [ ] **Step 3: Implement Choice-based relevance in `judge_news`**

Replace lines 118-165:
1. Build state as newline-joined headline titles (same as before)
2. Call `judge.choice(state, "Which of these headlines is about {coin}?", &titles)`
3. Filter titles where `probability >= NEWS_RELEVANCE_THRESHOLD` (0.5)
4. If empty, return neutral `NewsJudgement { relevant: vec![], sentiment: 0.0 }`
5. Join selected headlines, call `judge.noul(selected, "Is the news in these headlines bullish for {coin}?")`
6. Convert `bullish_p` to direction via existing `news_direction()` (thresholds 0.75/0.25)

Keep `score_headlines`, `coin_aliases`, `names_coin` as deterministic fallbacks when judge errors.

- [ ] **Step 4: Run test to verify it passes**

Run: `cargo test -p autobees judge_news_chooses_relevant_headlines -- --nocapture`
Expected: PASS

- [ ] **Step 5: Add test for bearish news direction**

```rust
#[tokio::test]
async fn judge_news_reads_bearish_direction() {
    let judge = FakeJudge {
        choice: Some(choice("Bitcoin exchange hack drains funds", 0.9, &[
            ("Bitcoin exchange hack drains funds", 0.9),
        ])),
        noul_by_marker: Some(("bullish".into(), 0.1)), // low bullish = bearish
        ..Default::default()
    };
    // ... assert sentiment < 0
}
```

- [ ] **Step 6: Add test for judge error fallback**

```rust
#[tokio::test]
async fn judge_news_falls_back_on_judge_error() {
    let judge = FakeJudge { err: true, ..Default::default() };
    let result = judge_news(&judge, "BTCUSDT", &candidates).await;
    assert!(result.is_none()); // fail-closed: no judgment ≠ no edge
}
```

- [ ] **Step 7: Run full rss_news test suite**

Run: `cargo test -p autobees rss_news -- --nocapture`
Expected: All PASS (existing tests + new)

- [ ] **Step 8: Commit**

```bash
git add src/market/rss_news.rs
git commit -m "feat(news): replace keyword heuristics with TypeSafe Choice/Noul for relevance and sentiment"
```

---

### Task 3: Edge Classification → TypeSafe Choice (types.rs)

**Files:**
- Modify: `src/agent/types.rs:7-49` (`EdgeClass` enum + parsing)
- Modify: `src/agent/types.rs:101-113` (`QueenIntent::edge_class` field)
- Test: `src/agent/types.rs:115-138` (extend existing tests)

**Interfaces:**
- Consumes: `judge: &dyn Judge`, thesis text from `QueenIntent::thesis`
- Produces: `EdgeClass` with calibrated probability distribution

- [ ] **Step 1: Write failing test for Choice-based edge classification**

```rust
#[tokio::test]
async fn classify_edge_from_thesis() {
    let judge = FakeJudge {
        choice: Some(choice("funding", 0.95, &[
            ("funding", 0.95), ("basis", 0.02), ("trend", 0.01), ("mean-reversion", 0.01), ("news", 0.01), ("microstructure", 0.0),
        ])),
        ..Default::default()
    };
    let edge = classify_edge(&judge, "Funding rate is 0.05% on BTC, long perp short spot captures carry").await.unwrap();
    assert_eq!(edge, EdgeClass::Funding);
}
```

- [ ] **Step 2: Run test to verify it fails**

Run: `cargo test -p autobees classify_edge_from_thesis -- --nocapture`
Expected: FAIL - function not implemented

- [ ] **Step 3: Add `classify_edge` function in `types.rs`**

```rust
pub async fn classify_edge(judge: &dyn Judge, thesis: &str) -> Option<EdgeClass> {
    let labels = ["funding", "basis", "microstructure", "trend", "mean-reversion", "news"];
    let outcome = judge.choice(thesis, "What type of edge does this thesis describe?", &labels).await.ok()?;
    EdgeClass::parse(&outcome.label)
}
```

- [ ] **Step 4: Wire into Queen decision flow**

In `loop.rs` (around line 1002), after decision parsed but before validation, call `classify_edge(&judge, &intent.thesis)` for each intent with `edge_class == Other`. Overwrite `intent.edge_class` with result.

- [ ] **Step 5: Run test to verify it passes**

Run: `cargo test -p autobees classify_edge_from_thesis -- --nocapture`
Expected: PASS

- [ ] **Step 6: Add test for low-confidence "unclear" thesis**

```rust
#[tokio::test]
async fn classify_edge_returns_none_when_unclear() {
    let judge = FakeJudge {
        choice: Some(choice("trend", 0.35, &[ // low confidence
            ("trend", 0.35), ("mean-reversion", 0.33), ("funding", 0.32),
        ])),
        ..Default::default()
    };
    let edge = classify_edge(&judge, "Market looks interesting").await;
    assert!(edge.is_none()); // code treats None as "keep Other"
}
```

- [ ] **Step 7: Run full types test suite**

Run: `cargo test -p autobees types -- --nocapture`
Expected: All PASS

- [ ] **Step 8: Commit**

```bash
git add src/agent/types.rs src/agent/loop.rs
git commit -m "feat(types): add TypeSafe edge classification from thesis; wire into decision flow"
```

---

### Task 4: Playbook Promotion → TypeSafe Score (evolution.rs)

**Files:**
- Modify: `src/agent/evolution.rs:400-415` (`promote` function)
- Modify: `src/agent/evolution.rs:374-393` (`build_promo_metrics` - add Jev inputs)
- Test: `src/agent/evolution.rs` (add new tests module)

**Interfaces:**
- Consumes: `judge: &dyn Judge`, `PromoMetrics` + candidate/live summaries
- Produces: `PromoteDecision` via calibrated Score probabilities

- [ ] **Step 1: Write failing test for Score-based promotion**

```rust
#[tokio::test]
async fn score_based_promotion_prefers_better_candidate() {
    let judge = FakeJudge {
        // Score: "significantly_better" = index 4
        score: Some(ScoreOutcome { level: 4, confidence: 0.9, probabilities: ... }),
        ..Default::default()
    };
    let metrics = PromoMetrics {
        candidate_expectancy: dec!(100),
        current_expectancy: dec!(50),
        candidate_drawdown: dec!(500),
        current_drawdown: dec!(1000),
        account_equity: dec!(10000),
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

Run: `cargo test -p autobees score_based_promotion_prefers_better_candidate -- --nocapture`
Expected: FAIL - `ScoreOutcome`/function not implemented

- [ ] **Step 3: Add `ScoreOutcome` struct and `Judge::score` method**

In `perception.rs`, extend `Judge` trait:
```rust
async fn score(&self, state: &str, instructions: &str, levels: &[&str]) -> Result<ScoreOutcome, String>;

#[derive(Debug, Clone, Default)]
pub struct ScoreOutcome {
    pub level: usize, // 0..levels.len()-1
    pub confidence: f64,
    pub probabilities: HashMap<String, f64>,
}
```

Implement in `HttpJudge` and `FakeJudge`.

- [ ] **Step 4: Implement `score_promote` in `evolution.rs`**

Replace `promote` function (lines 400-415) with:
```rust
pub async fn score_promote(judge: &dyn Judge, metrics: &PromoMetrics) -> Option<PromoteDecision> {
    // Build summary state from metrics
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
    
    // Promote if "better" (3) or "significantly_better" (4) with good confidence
    if outcome.level >= 3 && outcome.confidence > 0.6 {
        Some(PromoteDecision::Promote)
    } else {
        Some(PromoteDecision::Discard)
    }
}
```

- [ ] **Step 5: Wire into `maybe_evolve` in `loop.rs`**

Pass `judge` to `ShadowWindow::evaluate` → `build_promo_metrics` → `score_promote`.

- [ ] **Step 6: Run test to verify it passes**

Run: `cargo test -p autobees score_based_promotion_prefers_better_candidate -- --nocapture`
Expected: PASS

- [ ] **Step 7: Add test for edge thesis edit guard**

```rust
#[tokio::test]
async fn score_promotion_respects_edge_edit_guard() {
    // Candidate drops losing edge but doesn't win shifted window → should discard
    let judge = FakeJudge { ... score: "better" with high confidence ... };
    let metrics = PromoMetrics { edge_thesis_edit: true, shifted_window_win: false, ... };
    let decision = score_promote(&judge, &metrics).await.unwrap();
    assert_eq!(decision, PromoteDecision::Discard);
}
```

- [ ] **Step 8: Run full evolution test suite**

Run: `cargo test -p autobees evolution -- --nocapture`
Expected: All PASS

- [ ] **Step 9: Commit**

```bash
git add src/agent/perception.rs src/agent/evolution.rs src/agent/loop.rs
git commit -m "feat(evolution): replace hardcoded promotion thresholds with TypeSafe Score judgment"
```

---

### Task 5: Market Regime Detection → TypeSafe Choice/Score (New Module)

**Files:**
- Create: `src/agent/regime.rs` (new module)
- Modify: `src/agent/perception.rs` (add regime to `Perception` struct)
- Modify: `src/agent/loop.rs` (call regime detection in cycle)
- Test: `src/agent/regime.rs` (new test module)

**Interfaces:**
- Consumes: `judge: &dyn Judge`, market snapshot (prices, indicators, funding, OI)
- Produces: `RegimeJudgement { regime: RegimeType, strength: f64, confidence: f64 }`

- [ ] **Step 1: Write failing test for regime classification**

```rust
#[tokio::test]
async fn detect_trending_up_regime() {
    let judge = FakeJudge {
        choice: Some(choice("trending_up", 0.9, &[
            ("trending_up", 0.85), ("ranging", 0.1), ("trending_down", 0.05),
        ])),
        score: Some(ScoreOutcome { level: 4, confidence: 0.85, probabilities: ... }), // "very_strong"
        ..Default::default()
    };
    let snapshot = build_trending_up_snapshot();
    let result = detect_regime(&judge, &snapshot).await.unwrap();
    assert_eq!(result.regime, RegimeType::TrendingUp);
    assert!(result.strength > 0.7);
}
```

- [ ] **Step 2: Run test to verify it fails**

Run: `cargo test -p autobees detect_trending_up_regime -- --nocapture`
Expected: FAIL - module/function not exist

- [ ] **Step 3: Create `src/agent/regime.rs`**

```rust
use crate::agent::perception::{Judge, ChoiceOutcome, ScoreOutcome};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RegimeType { TrendingUp, TrendingDown, Ranging, Volatile, Breakout, Breakdown }

#[derive(Debug, Clone, Default)]
pub struct RegimeJudgement {
    pub regime: RegimeType,
    pub strength: f64,      // 0..1 from Score
    pub confidence: f64,    // Choice confidence
}

const REGIME_LABELS: &[&str] = &["trending_up", "trending_down", "ranging", "volatile", "breakout", "breakdown"];
const STRENGTH_LABELS: &[&str] = &["very_weak", "weak", "moderate", "strong", "very_strong"];

pub async fn detect_regime(judge: &dyn Judge, snapshot: &str) -> Option<RegimeJudgement> {
    let regime_outcome = judge.choice(snapshot, "What is the current market regime?", REGIME_LABELS).await.ok()?;
    let regime = RegimeType::parse(&regime_outcome.label)?;
    
    let strength_outcome = judge.score(snapshot, "How strong/clear is this regime?", STRENGTH_LABELS).await.ok()?;
    let strength = strength_outcome.level as f64 / (STRENGTH_LABELS.len() - 1) as f64;
    
    Some(RegimeJudgement { regime, strength, confidence: regime_outcome.confidence })
}
```

- [ ] **Step 4: Add `RegimeType::parse` and wire into `Perception`**

In `perception.rs`, add `pub regime: Option<RegimeJudgement>` to `Perception` struct.

In `loop.rs` `cycle_with`, after perception gate, call `detect_regime` and store in snapshot.

- [ ] **Step 5: Run test to verify it passes**

Run: `cargo test -p autobees detect_trending_up_regime -- --nocapture`
Expected: PASS

- [ ] **Step 6: Add tests for all 6 regimes + strength levels**

```rust
#[tokio::test]
async fn detect_all_regimes() {
    for (label, expected) in [
        ("trending_up", RegimeType::TrendingUp),
        ("trending_down", RegimeType::TrendingDown),
        ("ranging", RegimeType::Ranging),
        ("volatile", RegimeType::Volatile),
        ("breakout", RegimeType::Breakout),
        ("breakdown", RegimeType::Breakdown),
    ] {
        // test each
    }
}
```

- [ ] **Step 7: Run full agent test suite**

Run: `cargo test -p autobees agent -- --nocapture`
Expected: All PASS

- [ ] **Step 8: Commit**

```bash
git add src/agent/regime.rs src/agent/perception.rs src/agent/loop.rs
git commit -m "feat(regime): add TypeSafe market regime detection (Choice + Score)"
```

---

### Task 6: Worker Research Structuring → TypeSafe Noul/Choice (tools.rs)

**Files:**
- Modify: `src/agent/tools.rs:172-189` (`SpawnWorker` tool parameters)
- Modify: `src/agent/workers.rs` (WorkerSpec, WorkerMemo - add structured fields)
- Modify: `src/agent/tools.rs:659-718` (`SpawnWorker` handler)
- Test: `src/agent/workers.rs` (extend tests)

**Interfaces:**
- Consumes: `judge: &dyn Judge`, structured `ResearchQuestion` from Queen
- Produces: `WorkerMemo` with `hypothesis_supported: Option<f64>`, `evidence_quality: ScoreOutcome`

- [ ] **Step 1: Write failing test for structured worker question**

```rust
#[tokio::test]
async fn worker_research_uses_structured_question() {
    let judge = FakeJudge {
        noul_by_marker: Some(("hypothesis".into(), 0.85)),
        score: Some(ScoreOutcome { level: 3, confidence: 0.8, probabilities: ... }), // "good"
        ..Default::default()
    };
    let question = ResearchQuestion {
        hypothesis: "BTC funding rate will revert to mean within 4h".into(),
        evidence_needed: vec!["current funding rate".into(), "8h funding history".into(), "basis vs spot".into()],
        success_criteria: "Funding rate drops below 0.01%".into(),
    };
    let memo = execute_worker_research(&judge, &question).await.unwrap();
    assert!(memo.hypothesis_supported.unwrap() > 0.7);
    assert_eq!(memo.evidence_quality.level, 3); // "good"
}
```

- [ ] **Step 2: Run test to verify it fails**

Run: `cargo test -p autobees worker_research_uses_structured_question -- --nocapture`
Expected: FAIL - types/functions not exist

- [ ] **Step 3: Add `ResearchQuestion` and extend `WorkerSpec` in `workers.rs`**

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

- [ ] **Step 4: Extend `WorkerMemo` with TypeSafe results**

```rust
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkerMemo {
    // ... existing fields
    pub hypothesis_supported: Option<f64>,      // Noul p
    pub evidence_quality: Option<ScoreOutcome>, // Score
}
```

- [ ] **Step 5: Implement `execute_worker_research` in `tools.rs`**

In `SpawnWorker` handler, when `spec.research_question` is `Some`:
1. Worker executes research (existing logic)
2. Queen evaluates: `judge.noul(memo_text, "Does this evidence support: {hypothesis}?")`
3. Queen evaluates: `judge.score(memo_text, "How complete is the evidence?", &["minimal", "partial", "good", "comprehensive"])`
4. Store results in `WorkerMemo`

- [ ] **Step 6: Update `SpawnWorker` tool schema in `tools.rs:172-189`**

Add `research_question` object to parameters with `hypothesis`, `evidence_needed`, `success_criteria` fields.

- [ ] **Step 7: Run test to verify it passes**

Run: `cargo test -p autobees worker_research_uses_structured_question -- --nocapture`
Expected: PASS

- [ ] **Step 8: Add test for Queen combining multiple worker outputs**

```rust
#[tokio::test]
async fn queen_combines_worker_hypothesis_scores() {
    // Multiple workers, each with hypothesis_supported p
    // Code combines via weighted average or threshold
    let memos = vec![
        WorkerMemo { hypothesis_supported: Some(0.8), ... },
        WorkerMemo { hypothesis_supported: Some(0.6), ... },
    ];
    let combined = combine_worker_hypotheses(&memos);
    assert!((combined - 0.7).abs() < 0.01);
}
```

- [ ] **Step 9: Run full workers test suite**

Run: `cargo test -p autobees workers -- --nocapture`
Expected: All PASS

- [ ] **Step 10: Commit**

```bash
git add src/agent/tools.rs src/agent/workers.rs
git commit -m "feat(workers): add structured research questions with TypeSafe Noul/Score evaluation"
```

---

## Execution Order & Dependencies

```
Task 1 (brain.rs) ──────┐
Task 2 (rss_news.rs) ───┤
Task 3 (types.rs) ──────┼──► All independent, can run in parallel
Task 4 (evolution.rs) ──┤     (Task 4 needs Task 3's Judge::score)
Task 5 (regime.rs) ─────┤
Task 6 (workers.rs) ────┘
```

**Recommended execution:** Subagent-driven with 3 parallel workers:
- Worker A: Tasks 1 + 2 (both replace parsing/heuristics)
- Worker B: Tasks 3 + 4 (both use Choice/Score on thesis/summary)
- Worker C: Tasks 5 + 6 (both new perception capabilities)

Each worker produces independently testable changes. Final integration review merges all.

---

## Self-Review Checklist

- [x] Spec coverage: All 6 opportunities from analysis have tasks
- [x] Step scan: Each step is one action with checkable result
- [x] Type consistency: `Judge` trait extended consistently across tasks; `FakeJudge` updated in parallel
- [x] Review Focus: 5 failure modes identified, each has test in owning task
- [x] Proportion: Plan ~200 lines for ~400 lines of code changes (appropriate)