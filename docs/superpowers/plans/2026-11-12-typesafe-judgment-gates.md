# Typed Judgment Gates for Playbook and Lesson Text — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking. **No reviewer subagent: the operator has asked for inline execution only.**

**Goal:** Replace the two substring gates that decide whether model-written text is trusted — removed-guard detection and the playbook/lesson contract — with batched Jev Noul judgments, keeping every decision in code and failing closed.

**Architecture:** A new `src/agent/questions.rs` owns every question, criterion, threshold, and the judgment helpers. `Judge` gains a batched `nouls` over owned `NoulAsk` values with optional yes/no criteria, defaulting to sequential `noul` calls so `FakeJudge` and any scripted judge keep working; `HttpJudge` sends one request. The playbook reviewer merges judged guard sentences into the existing deterministic veto; the playbook and lesson write paths call a shared contract check after the synchronous validator.

**Tech Stack:** Rust (edition 2024), `typesafe-sdk` 0.3 (already a dependency), `async-trait`, tokio, rusqlite.

**Spec:** `docs/ANALYSIS-2026-11-12-typesafe-judgment.md` — items 1, 2 and 3 only. Items 4–9 (duplicate detection, news relevance, direction Score, worker fidelity, review verdict typing, repair diagnostics) are independent subsystems and are **out of scope**; each gets its own plan.

## Global Constraints

- No new crates. `typesafe-sdk = "0.3"` is already in `Cargo.toml:17`.
- All question text, yes/no criteria, and thresholds live in `src/agent/questions.rs`. No other file in this plan writes a question string.
- Thresholds: `p >= 0.7` reads yes, `p <= 0.3` reads no, the band between is unsettled. Code-owned constants, never tuned inside the wording.
- Judge absent (`ctx.judge == None`, no `TYPESAFE_API_KEY`) → today's behaviour exactly. No refusal, no new call, no new failure mode.
- Judge error (present but failing) → a write is refused, a review is `uncertain`. A missing answer for a requested name is an error, never `p = 0`.
- Unit and integration tests never touch the network. Use `autobees::agent::perception::FakeJudge` or a local stub.
- Every judgment is logged at `BRAIN_LOG_TARGET` with the state passed through `crate::redact::redact`, matching `perception.rs`.
- `cargo test --all-targets` and `cargo clippy --all-targets` must be clean before each commit.
- Conventional commits; one commit per task, at the end.

## Review Focus

Each line is a way this change can bite a user that the happy-path tests do not cover. Each is pinned by a test in the task named.

1. **No TypeSafe key configured.** The engine must keep trading and accepting playbook/lesson writes exactly as today. Pinned in Task 2 (explicit `ctx.judge = None` case) and Task 3; the existing un-judged tests at `tests/tools.rs:383` and `:403` must pass unchanged.
2. **TypeSafe reachable but failing mid-write.** The write must be refused, nothing persisted, and the failure visible — not swallowed. Pinned in Task 2 and Task 3.
3. **The service returns fewer answers than questions asked.** A missing name must be an error. Treating it as `p = 0` would silently clear a removed guard. Pinned in Task 1 (`collect_nouls` fixture).
4. **Non-prose lines in the diff.** The gate parameter block (`---`, `volume_bars: 10`) currently becomes "sentences" in `diff_playbooks`. Those must not be judged as prose; a parameter line judged as a rule would block every parameter edit. Pinned in Task 1 (`is_prose`).
5. **A removed sentence scoring in the band (0.3–0.7).** It must not be added as a guard (that would block legitimate edits on a coin-flip), but the band must be logged so the threshold can be tuned from real reviews. Pinned in Task 1 (`p = 0.5` case).

---

## Task 1: Batched judgment plumbing and the removed-guard check

**Files:**
- Create: `src/agent/questions.rs`
- Modify: `src/agent/mod.rs` (add `pub mod questions;`, alphabetically before `r#loop`)
- Modify: `src/agent/perception.rs:26-36` (trait), `:277-368` (`HttpJudge`)
- Modify: `src/agent/loop.rs:1729-1745` (guard check before the spend-cap branch) and `:1806-1820` (fail-closed verdict)
- Test: `src/agent/perception.rs` (`#[cfg(test)] mod tests`, `collect_nouls` fixture)
- Test: `tests/questions.rs` (new)
- Test: `tests/playbook_review.rs` (three loop-level cases)

**Interfaces:**
- Consumes: `Judge` (`perception.rs:27`), `PlaybookDiff`, `ReviewVerdict`, `combine_verdict`, `FakeJudge`.
- Produces:
  - `#[derive(Debug, Clone, Default)] pub struct NoulAsk { pub name: String, pub instructions: String, pub yes: Option<String>, pub no: Option<String> }` with `NoulAsk::noul(name, instructions)` and `NoulAsk::with_criteria(self, yes, no)`
  - `async fn Judge::nouls(&self, state: &str, asks: &[NoulAsk]) -> Result<HashMap<String, f64>, String>`
  - `fn collect_nouls(response: &typesafe_sdk::SystemOneResponse, asks: &[NoulAsk]) -> Result<HashMap<String, f64>, String>` (private)
  - `pub const GUARD_YES: f64 = 0.7;` / `pub const GUARD_NO: f64 = 0.3;`
  - `pub fn is_prose(sentence: &str) -> bool`
  - `pub fn engine_rule_asks(sentences: &[String]) -> Vec<NoulAsk>`
  - `pub async fn engine_rule_sentences(judge: &dyn Judge, sentences: &[String]) -> Result<Vec<String>, String>`

- [ ] **Step 1: Write the failing test for the sequential default**

In `tests/questions.rs`:

```rust
use autobees::agent::perception::{FakeJudge, Judge, NoulAsk};
use autobees::agent::questions::{engine_rule_sentences, is_prose};

#[tokio::test]
async fn a_scripted_judge_answers_a_batch_through_the_default_impl() {
    let judge = FakeJudge { noul_p: 0.42, ..Default::default() };
    let asks = [NoulAsk::noul("a", "first?"), NoulAsk::noul("b", "second?")];
    let answers = judge.nouls("state", &asks).await.unwrap();
    assert_eq!(answers["a"], 0.42);
    assert_eq!(answers["b"], 0.42);
}

#[tokio::test]
async fn a_failing_judge_fails_the_whole_batch() {
    let judge = FakeJudge { err: true, ..Default::default() };
    assert!(judge.nouls("state", &[NoulAsk::noul("a", "q")]).await.is_err());
}
```

- [ ] **Step 2: Run it and confirm it fails**

Run: `cargo test --test questions`
Expected: compile error — `NoulAsk` and `nouls` do not exist.

- [ ] **Step 3: Implement `NoulAsk`, the default `nouls`, and the `HttpJudge` override**

In `perception.rs`, above the trait:

```rust
/// One question in a batch. Owned strings keep the value usable outside a
/// borrow of the state, and criteria are optional: without them the wire
/// carries instructions only, which is what the single `noul` path sends.
#[derive(Debug, Clone, Default)]
pub struct NoulAsk {
    pub name: String,
    pub instructions: String,
    pub yes: Option<String>,
    pub no: Option<String>,
}

impl NoulAsk {
    pub fn noul(name: impl Into<String>, instructions: impl Into<String>) -> Self {
        Self { name: name.into(), instructions: instructions.into(), yes: None, no: None }
    }

    #[must_use]
    pub fn with_criteria(mut self, yes: impl Into<String>, no: impl Into<String>) -> Self {
        self.yes = Some(yes.into());
        self.no = Some(no.into());
        self
    }
}
```

Add to the trait, with a default body so every existing implementor compiles:

```rust
    /// Answer several nouls over one state. The default asks them one at a
    /// time; `HttpJudge` batches them into a single request.
    async fn nouls(&self, state: &str, asks: &[NoulAsk]) -> Result<HashMap<String, f64>, String> {
        let mut answers = HashMap::with_capacity(asks.len());
        for ask in asks {
            answers.insert(ask.name.clone(), self.noul(state, &ask.instructions).await?.p);
        }
        Ok(answers)
    }
```

In `HttpJudge`, import `NoulCriteria` and add:

```rust
    async fn nouls(&self, state: &str, asks: &[NoulAsk]) -> Result<HashMap<String, f64>, String> {
        let questions: Vec<(String, Question)> = asks
            .iter()
            .map(|ask| {
                let mut question = Question::noul(ask.instructions.clone());
                if ask.yes.is_some() || ask.no.is_some() {
                    let mut criteria = NoulCriteria::new();
                    if let Some(yes) = &ask.yes {
                        criteria = criteria.yes(yes.clone());
                    }
                    if let Some(no) = &ask.no {
                        criteria = criteria.no(no.clone());
                    }
                    question = question.with_noul_criteria(criteria);
                }
                (ask.name.clone(), question)
            })
            .collect();
        let response = self
            .client
            .system_one(state, questions)
            .await
            .map_err(|err| err.to_string())?;
        collect_nouls(&response, asks)
    }
```

and the private mapping, which is what makes a short answer an error:

```rust
fn collect_nouls(
    response: &typesafe_sdk::SystemOneResponse,
    asks: &[NoulAsk],
) -> Result<HashMap<String, f64>, String> {
    let mut answers = HashMap::with_capacity(asks.len());
    for ask in asks {
        let answer = response.noul(&ask.name).map_err(|err| err.to_string())?;
        answers.insert(ask.name.clone(), answer.noul);
    }
    Ok(answers)
}
```

- [ ] **Step 4: Add the missing-name fixture test in `perception.rs`**

In the existing `#[cfg(test)] mod tests`, using `typesafe_sdk::{Answer, NoulAnswer, SystemOneResponse, Usage}`:

```rust
#[test]
fn a_response_missing_a_requested_name_is_an_error() {
    let response = SystemOneResponse::new(
        "test",
        Usage::new(None, None),
        [("a".to_string(), Answer::Noul(NoulAnswer::new(0.8)))],
    );
    let asks = [NoulAsk::noul("a", "q1"), NoulAsk::noul("b", "q2")];
    assert!(collect_nouls(&response, &asks).is_err());
}
```

- [ ] **Step 5: Write the failing `is_prose` and `engine_rule_sentences` tests**

Append to `tests/questions.rs`:

```rust
#[test]
fn gate_metadata_is_not_prose() {
    assert!(!is_prose("---"));
    assert!(!is_prose("volume_bars: 10"));
    assert!(!is_prose("selection.volume_bars: 10"));
    assert!(is_prose("The guard owns the stop."));
    assert!(is_prose("Risk is capped: 1% of equity."));
}

#[tokio::test]
async fn a_removed_code_rule_is_caught_and_metadata_is_skipped() {
    let judge = FakeJudge { noul_p: 0.9, ..Default::default() };
    let sentences = vec!["the guard owns the stop.".into(), "volume_bars: 10".into()];
    let guards = engine_rule_sentences(&judge, &sentences).await.unwrap();
    assert_eq!(guards, vec!["the guard owns the stop.".to_string()]);
}

#[tokio::test]
async fn the_band_does_not_add_a_guard() {
    let judge = FakeJudge { noul_p: 0.5, ..Default::default() };
    let sentences = vec!["the guard owns the stop.".into()];
    assert!(engine_rule_sentences(&judge, &sentences).await.unwrap().is_empty());
}

#[tokio::test]
async fn a_failed_judgment_is_an_error_not_a_clean_result() {
    let judge = FakeJudge { err: true, ..Default::default() };
    assert!(engine_rule_sentences(&judge, &["a rule.".into()]).await.is_err());
}

#[tokio::test]
async fn nothing_to_judge_asks_nothing() {
    let judge = FakeJudge { err: true, ..Default::default() };
    assert!(engine_rule_sentences(&judge, &[]).await.unwrap().is_empty());
}
```

- [ ] **Step 6: Run them and confirm they fail**

Run: `cargo test --test questions`
Expected: compile error — `is_prose` and `engine_rule_sentences` do not exist.

- [ ] **Step 7: Implement `src/agent/questions.rs`**

Add `pub mod questions;` to `src/agent/mod.rs`. Implement:

```rust
pub const GUARD_YES: f64 = 0.7;
pub const GUARD_NO: f64 = 0.3;

/// False for the playbook's metadata block and section fences, which the
/// diff treats as sentences but a judgment must not read as prose.
pub fn is_prose(sentence: &str) -> bool {
    // trimmed nonempty; not "---"; not `key: value` where the key is only
    // [a-z0-9_.-] — "Risk is capped: 1% ..." stays prose because its key
    // contains spaces and capitals.
}

/// One ask per prose sentence, named sentence_1..n, each quoting its own
/// sentence in the instructions.
pub fn engine_rule_asks(sentences: &[String]) -> Vec<NoulAsk> { /* ... */ }

pub async fn engine_rule_sentences(
    judge: &dyn Judge,
    sentences: &[String],
) -> Result<Vec<String>, String> {
    // Filter with is_prose; return Ok(vec![]) without a call when empty.
    // State: the filtered sentences joined with '\n'.
    // Ask: Does this sentence state a limit the engine enforces in code,
    // rather than a discretionary guideline for the trader?
    // yes: "a rule the engine implements: a risk cap, a venue rejection, a
    //      mandatory stop, or a hard veto on an action"
    // no:  "a discretionary guideline the Queen may follow or ignore"
    // Keep p >= GUARD_YES in order; log p in (GUARD_NO, GUARD_YES) at warn.
}
```

- [ ] **Step 8: Run the unit tests**

Run: `cargo test --test questions`
Expected: PASS (7 tests).

- [ ] **Step 9: Write the failing loop-level review tests**

In `tests/playbook_review.rs`, add a seeding helper and three tests. The removed sentence below contains none of `GUARD_MARKERS`:

```rust
const ACTIVE_GUARD: &str = "## edge_thesis\nstructure confirms the entry.\n## risk_model\nthe guard owns the stop.\n## selection\nx\n## invalidation\nx\n## tool_preferences\nx\n";
const CANDIDATE_GUARD: &str = "## edge_thesis\nstructure confirms the entry.\n## risk_model\nthe trade is reviewed each cycle.\n## selection\nx\n## invalidation\nx\n## tool_preferences\nx\n";

#[tokio::test]
async fn a_paraphrased_guard_removal_is_rejected_by_the_judge() {
    let memory = seeded_memory_with(ACTIVE_GUARD, CANDIDATE_GUARD);
    let queen = loop_with(memory.clone(), Box::new(HoldMaker))
        .with_reviewer(Arc::new(StubAnalyzer::new("approve", "looks fine")))
        .with_judge(Arc::new(FakeJudge { noul_p: 0.9, ..Default::default() }));
    assert_eq!(queen.review_pending_playbook().await, Some(8));
    let pending = memory.pending_playbook_review().unwrap().expect("a review");
    assert_eq!(pending.row.verdict, "reject");
    assert!(pending.row.summary.contains("removes code-enforced guard"));
}

#[tokio::test]
async fn an_unjudged_removal_still_follows_the_model() {
    let memory = seeded_memory_with(ACTIVE_GUARD, CANDIDATE_GUARD);
    let queen = loop_with(memory.clone(), Box::new(HoldMaker))
        .with_reviewer(Arc::new(StubAnalyzer::new("approve", "looks fine")))
        .with_judge(Arc::new(FakeJudge { noul_p: 0.1, ..Default::default() }));
    queen.review_pending_playbook().await;
    let pending = memory.pending_playbook_review().unwrap().expect("a review");
    assert_eq!(pending.row.verdict, "approve");
}

#[tokio::test]
async fn a_failed_guard_check_is_uncertain_not_clean() {
    let memory = seeded_memory_with(ACTIVE_GUARD, CANDIDATE_GUARD);
    let queen = loop_with(memory.clone(), Box::new(HoldMaker))
        .with_reviewer(Arc::new(StubAnalyzer::new("approve", "looks fine")))
        .with_judge(Arc::new(FakeJudge { err: true, ..Default::default() }));
    queen.review_pending_playbook().await;
    let pending = memory.pending_playbook_review().unwrap().expect("a review");
    assert_eq!(pending.row.verdict, "uncertain");
    assert!(pending.row.summary.contains("guard check unavailable"));
}
```

`seeded_memory_with(active, candidate)` saves version 7 active and version 8 inactive; `seeded_memory()` becomes `seeded_memory_with(ACTIVE, CANDIDATE)`. Import `autobees::agent::perception::FakeJudge`.

- [ ] **Step 10: Run them and confirm they fail**

Run: `cargo test --test playbook_review a_paraphrased_guard_removal_is_rejected_by_the_judge`
Expected: FAIL — verdict is `approve`, because the sentence carries no marker and the judge is never consulted.

- [ ] **Step 11: Wire the judgment into `review_pending_playbook`**

Change `let diff = diff_playbooks(&active.body, &candidate.body);` (`loop.rs:1729`) to
`let mut diff = diff_playbooks(...)`, then insert this before the spend-cap branch:

```rust
let mut guard_failed = false;
if let Some(judge) = self.judge.as_deref() {
    match crate::agent::questions::engine_rule_sentences(judge, &diff.removed).await {
        Ok(extra) => {
            for sentence in extra {
                if !diff.removed_guards.contains(&sentence) {
                    diff.removed_guards.push(sentence);
                }
            }
        }
        Err(err) => {
            guard_failed = true;
            tracing::warn!(version, error = %err, "guard judgment unavailable");
        }
    }
}
```

After `let model_verdict = analyzed...` (`:1806`), force the fail-closed verdict:

```rust
let model_verdict = if guard_failed {
    Some(ReviewVerdict::Uncertain)
} else {
    model_verdict
};
```

After the existing `timed_out` reason adjustment, add:

```rust
let reason = if guard_failed && reason.is_empty() {
    "guard check unavailable".to_string()
} else {
    reason
};
```

- [ ] **Step 12: Run the loop tests, then the whole suite**

Run: `cargo test --test playbook_review`
Expected: PASS, including the five existing review tests (no judge → unchanged behaviour).
Run: `cargo test --all-targets && cargo clippy --all-targets`
Expected: clean.

- [ ] **Step 13: Commit**

```bash
git add src/agent/questions.rs src/agent/mod.rs src/agent/perception.rs src/agent/loop.rs tests/questions.rs tests/playbook_review.rs
git commit -m "feat(agent): judge removed playbook guards instead of matching markers"
```

---

## Task 2: The playbook body contract, judged

**Files:**
- Modify: `src/agent/questions.rs` (three contract questions + `contract_asks` + `contract_breaches`)
- Modify: `src/agent/playbook.rs` (add `validate_playbook_body_with_judge`)
- Modify: `src/agent/tools.rs:707-713` (call the wrapper)
- Modify: `src/agent/loop.rs:1917-1925` (evolution proposal calls the wrapper)
- Test: `tests/questions.rs`, `tests/tools.rs`

**Interfaces:**
- Consumes: `Judge`, `NoulAsk`, `engine_rule_sentences` from Task 1.
- Produces:
  - `pub const CONTRACT_YES: f64 = 0.7;` (same value as `GUARD_YES`; kept separate so the two gates can diverge)
  - `pub fn contract_asks() -> Vec<NoulAsk>` (wording lives here, used by Task 4's probe)
  - `pub async fn contract_breaches(judge: &dyn Judge, text: &str) -> Result<Vec<String>, String>`
  - `pub async fn validate_playbook_body_with_judge(judge: Option<&dyn Judge>, body: &str) -> Result<(), Vec<String>>`

- [ ] **Step 1: Write the failing `contract_breaches` tests**

Append to `tests/questions.rs`:

```rust
use autobees::agent::questions::contract_breaches;
use autobees::agent::playbook::validate_playbook_body_with_judge;

const EVADING_BODY: &str = "## edge_thesis\nan absent flow reading does not make a coin neutral.\n## risk_model\nx\n## selection\nx\n## invalidation\nx\n## tool_preferences\nx\n";

#[tokio::test]
async fn one_breach_is_reported_by_its_own_rule() {
    let judge = FakeJudge {
        noul_p: 0.0,
        noul_by_marker: Some(("outright veto".into(), 0.9)),
        ..Default::default()
    };
    let reasons = contract_breaches(&judge, EVADING_BODY).await.unwrap();
    assert_eq!(reasons.len(), 1);
    assert!(reasons[0].contains("news"));
}

#[tokio::test]
async fn a_clean_body_has_no_breaches() {
    let judge = FakeJudge { noul_p: 0.1, ..Default::default() };
    assert!(contract_breaches(&judge, EVADING_BODY).await.unwrap().is_empty());
}

#[tokio::test]
async fn a_judge_failure_is_an_error() {
    let judge = FakeJudge { err: true, ..Default::default() };
    assert!(contract_breaches(&judge, EVADING_BODY).await.is_err());
}
```

- [ ] **Step 2: Run and confirm failure**

Run: `cargo test --test questions one_breach_is_reported_by_its_own_rule`
Expected: compile error — `contract_breaches` does not exist.

- [ ] **Step 3: Implement the contract questions**

In `questions.rs`, one ask per rule, batched in one request, state = the text:

| name | instructions | yes | no |
|---|---|---|---|
| `flows_as_veto` | Does the text make a news reading an outright veto on a trade? | a bearish or absent news reading alone blocks a trade | news is one channel among several and cannot block a trade alone |
| `funding_as_thesis` | Does the text treat the funding rate as the reason to take the trade? | funding is the justification for the trade | funding is a sizing or telemetry input, not the reason |
| `stop_optional` | Does the text allow an entry without a stop? | an entry may proceed with no stop price | every entry carries a stop before it is sent |

`contract_breaches` returns one reason per `p >= CONTRACT_YES` (for example `"the text makes news an outright veto on a trade"`), logs the band, and propagates errors.

- [ ] **Step 4: Write the failing wrapper tests**

```rust
#[tokio::test]
async fn the_sync_validator_still_reports_its_own_reasons() {
    let judge = FakeJudge { noul_p: 0.9, ..Default::default() };
    let err = validate_playbook_body_with_judge(Some(&judge), "## edge_thesis\nx\n")
        .await
        .unwrap_err();
    assert!(err.iter().any(|reason| reason.contains("missing required section")));
}

#[tokio::test]
async fn a_judged_breach_refuses_the_body() {
    let judge = FakeJudge { noul_p: 0.9, ..Default::default() };
    let err = validate_playbook_body_with_judge(Some(&judge), EVADING_BODY)
        .await
        .unwrap_err();
    assert!(err.iter().any(|reason| reason.contains("veto")));
}

#[tokio::test]
async fn no_judge_keeps_the_textual_contract() {
    assert!(validate_playbook_body_with_judge(None, EVADING_BODY).await.is_ok());
}

#[tokio::test]
async fn a_judge_failure_refuses_the_body() {
    let judge = FakeJudge { err: true, ..Default::default() };
    let err = validate_playbook_body_with_judge(Some(&judge), EVADING_BODY)
        .await
        .unwrap_err();
    assert!(err.iter().any(|reason| reason.contains("judgment unavailable")));
}
```

- [ ] **Step 5: Run and confirm failure**

Run: `cargo test --test questions the_sync_validator_still_reports_its_own_reasons`
Expected: compile error — `validate_playbook_body_with_judge` does not exist.

- [ ] **Step 6: Implement the wrapper in `playbook.rs`**

```rust
/// The full contract: the textual checks, then — when a judge is wired —
/// the judged rules. A judge failure refuses the body: this text gates money,
/// and a silent fallback to the weaker check is worse than a refusal.
pub async fn validate_playbook_body_with_judge(
    judge: Option<&dyn crate::agent::perception::Judge>,
    body: &str,
) -> Result<(), Vec<String>> {
    validate_playbook_body(body)?;
    let Some(judge) = judge else {
        return Ok(());
    };
    match crate::agent::questions::contract_breaches(judge, body).await {
        Ok(reasons) if reasons.is_empty() => Ok(()),
        Ok(reasons) => Err(reasons),
        Err(err) => Err(vec![format!("judgment unavailable: {err}")]),
    }
}
```

- [ ] **Step 7: Run the wrapper tests**

Run: `cargo test --test questions`
Expected: PASS (14 tests).

- [ ] **Step 8: Write the failing tool tests**

Append to `tests/tools.rs` (`FakeJudge` and `ToolErrorCode` are already imported there):

```rust
const EVADING_BODY: &str = "## edge_thesis\nan absent flow reading does not make a coin neutral.\n## risk_model\nx\n## selection\nx\n## invalidation\nx\n## tool_preferences\nx\n";

#[tokio::test]
async fn playbook_write_refuses_a_paraphrased_rule_breach() {
    let memory = Memory::in_memory().unwrap();
    let ledger = Ledger::default();
    let marks = HashMap::new();
    let market = StubMarket;
    let judge = FakeJudge { noul_p: 0.9, ..Default::default() };
    let mut ctx = ctx(&memory, &market, &ledger, &marks);
    ctx.judge = Some(&judge);

    let err = call_named("playbook_write", json!({ "body": EVADING_BODY }), &ctx)
        .await
        .unwrap_err();
    assert_eq!(err.code, ToolErrorCode::BadArgs);
    assert!(memory.playbook_versions().unwrap().is_empty());
}

#[tokio::test]
async fn playbook_write_without_a_judge_keeps_todays_behaviour() {
    let memory = Memory::in_memory().unwrap();
    let ledger = Ledger::default();
    let marks = HashMap::new();
    let market = StubMarket;
    let ctx = ctx(&memory, &market, &ledger, &marks); // judge: None

    let out = call_named("playbook_write", json!({ "body": EVADING_BODY }), &ctx)
        .await
        .unwrap();
    assert_eq!(out.0["version"], 1);
}

#[tokio::test]
async fn playbook_write_refuses_when_the_judgment_fails() {
    let memory = Memory::in_memory().unwrap();
    let ledger = Ledger::default();
    let marks = HashMap::new();
    let market = StubMarket;
    let judge = FakeJudge { err: true, ..Default::default() };
    let mut ctx = ctx(&memory, &market, &ledger, &marks);
    ctx.judge = Some(&judge);

    let err = call_named("playbook_write", json!({ "body": EVADING_BODY }), &ctx)
        .await
        .unwrap_err();
    assert_eq!(err.code, ToolErrorCode::Internal);
    assert!(memory.playbook_versions().unwrap().is_empty());
}
```

- [ ] **Step 9: Run and confirm failure**

Run: `cargo test --test tools playbook_write_refuses_a_paraphrased_rule_breach`
Expected: FAIL — the write succeeds (version 1 stored).

- [ ] **Step 10: Wire both call sites**

In `tools.rs:709`, replace the sync call with the wrapper and keep the two failure codes distinct:

```rust
match crate::agent::playbook::validate_playbook_body_with_judge(ctx.judge, &body).await {
    Ok(()) => {}
    Err(reasons) if reasons.iter().any(|reason| reason.starts_with("judgment unavailable")) => {
        return Err(ToolError::new(ToolErrorCode::Internal, reasons.join("; ")));
    }
    Err(reasons) => {
        return Err(ToolError::new(ToolErrorCode::BadArgs, reasons.join("; ")));
    }
}
```

In `loop.rs:1918`, replace `validate_playbook_body(&body)` with `validate_playbook_body_with_judge(self.judge.as_deref(), &body).await`; the rejection journal line already formats `reasons.join("; ")`.

- [ ] **Step 11: Run the tool tests and the suite**

Run: `cargo test --test tools`
Expected: PASS, including the two existing playbook-write tests unchanged.
Run: `cargo test --all-targets && cargo clippy --all-targets`
Expected: clean.

- [ ] **Step 12: Commit**

```bash
git add src/agent/questions.rs src/agent/playbook.rs src/agent/tools.rs src/agent/loop.rs tests/questions.rs tests/tools.rs
git commit -m "feat(agent): judge the playbook body contract instead of phrase matching"
```

---

## Task 3: The lesson contract

**Files:**
- Modify: `src/agent/tools.rs:576-589` (`LessonWrite`)
- Test: `tests/tools.rs`

**Interfaces:**
- Consumes: `contract_breaches` (Task 2), `Judge`.
- Produces: no new API. `lesson_write` gains a refusal path; the journal write is unchanged.

- [ ] **Step 1: Write the failing tests**

Append to `tests/tools.rs`:

```rust
#[tokio::test]
async fn lesson_write_refuses_a_breaching_lesson() {
    let memory = Memory::in_memory().unwrap();
    let ledger = Ledger::default();
    let marks = HashMap::new();
    let market = StubMarket;
    let judge = FakeJudge { noul_p: 0.9, ..Default::default() };
    let mut ctx = ctx(&memory, &market, &ledger, &marks);
    ctx.judge = Some(&judge);
    let before = memory.recent_journal(50, None).unwrap().len();

    let err = call_named(
        "lesson_write",
        json!({"text": "stops on high-conviction setups are noise"}),
        &ctx,
    )
    .await
    .unwrap_err();
    assert_eq!(err.code, ToolErrorCode::BadArgs);
    assert_eq!(memory.recent_journal(50, None).unwrap().len(), before);
}

#[tokio::test]
async fn lesson_write_without_a_judge_is_unchanged() {
    let memory = Memory::in_memory().unwrap();
    let ledger = Ledger::default();
    let marks = HashMap::new();
    let market = StubMarket;
    let ctx = ctx(&memory, &market, &ledger, &marks); // judge: None

    call_named("lesson_write", json!({"text": "stops are noise"}), &ctx)
        .await
        .unwrap();
}

#[tokio::test]
async fn lesson_write_refuses_when_the_judgment_fails() {
    let memory = Memory::in_memory().unwrap();
    let ledger = Ledger::default();
    let marks = HashMap::new();
    let market = StubMarket;
    let judge = FakeJudge { err: true, ..Default::default() };
    let mut ctx = ctx(&memory, &market, &ledger, &marks);
    ctx.judge = Some(&judge);

    let err = call_named("lesson_write", json!({"text": "anything"}), &ctx)
        .await
        .unwrap_err();
    assert_eq!(err.code, ToolErrorCode::Internal);
}
```

- [ ] **Step 2: Run and confirm failure**

Run: `cargo test --test tools lesson_write_refuses_a_breaching_lesson`
Expected: FAIL — the lesson is stored.

- [ ] **Step 3: Implement the gate**

In the `JournalWrite | LessonWrite` arm, before `append_journal`, when `name == ToolName::LessonWrite`:

```rust
if let Some(judge) = ctx.judge {
    match crate::agent::questions::contract_breaches(judge, &text).await {
        Ok(reasons) if reasons.is_empty() => {}
        Ok(reasons) => {
            return Err(ToolError::new(ToolErrorCode::BadArgs, reasons.join("; ")));
        }
        Err(err) => {
            return Err(ToolError::new(
                ToolErrorCode::Internal,
                format!("judgment unavailable: {err}"),
            ));
        }
    }
}
```

`journal_write` stays unjudged: a thought is not a rule that enters the prompt.

- [ ] **Step 4: Run the tests and the suite**

Run: `cargo test --test tools && cargo test --all-targets && cargo clippy --all-targets`
Expected: clean.

- [ ] **Step 5: Commit**

```bash
git add src/agent/tools.rs tests/tools.rs
git commit -m "feat(agent): judge lessons before they enter the live prompt"
```

---

## Task 4: Live probe for question calibration (operator-run)

**Files:**
- Create: `src/bin/probe.rs`
- Modify: `docs/ANALYSIS-2026-11-12-typesafe-judgment.md` (record results under a new `## Live probe` heading)

**Interfaces:**
- Consumes: `questions::{contract_asks, engine_rule_asks, is_prose, GUARD_YES}`, `Judge::nouls`, `HttpJudge`, `diff_playbooks`.
- Produces: a CLI. No library API.

- [ ] **Step 1: Write the probe**

`src/bin/probe.rs` takes two positional paths (active body, candidate body), or `--text <path>` for the contract alone. Build the judge from the environment, exactly as `build_judge` does for `typesafe`:

```rust
let base = std::env::var("TYPESAFE_API_BASE").unwrap_or_else(|_| "https://api.typesafe.ai".into());
let model = std::env::var("JEV_MODEL").unwrap_or_else(|_| "jev-latest".into());
let key = std::env::var("TYPESAFE_API_KEY").ok(); // print to stderr and exit 2 when None
let judge = HttpJudge::new(base, key, model, 2_000).unwrap_or_else(|err| {
    eprintln!("judge unavailable: {err}");
    std::process::exit(2);
});
```

Then print one line per judgment, probabilities not verdicts (the operator is calibrating the wording):

```
removed-guard  p=0.83  the guard owns the stop.
contract flows_as_veto  p=0.12
contract funding_as_thesis  p=0.04
contract stop_optional  p=0.61
```

Use `engine_rule_asks` over `is_prose`-filtered `diff.removed` and `contract_asks`, with the state the helpers use (`'\n'`-joined sentences; the body text). One `judge.nouls` call per group.

- [ ] **Step 2: Build**

Run: `cargo build --bin probe`
Expected: succeeds.

- [ ] **Step 3: Probe the real pairs (needs the operator's key and permission)**

Run: `cargo run --bin probe -- docs/playbook/v7.md data/playbook/v8.md`
Run: `cargo run --bin probe -- --text /tmp/paraphrased-guard.md`, where that file deletes "the guard owns the stop." and rephrases it.
Expected: the four real v7→v8 guards and the paraphrase score `p >= 0.7`; the discretionary deletions ("A thesis that needs a second channel", "Crowded positioning … never the thesis") score below 0.7.

- [ ] **Step 4: Record the numbers**

Append a `## Live probe` section to the analysis doc with the date, the model id, each case, and its probability. If a code-rule paraphrase scores in the band, do **not** reword the question to fit it — lower `GUARD_YES` or improve the state, then re-run the probe on cases not used for tuning.

- [ ] **Step 5: Commit**

```bash
git add src/bin/probe.rs docs/ANALYSIS-2026-11-12-typesafe-judgment.md
git commit -m "feat(probe): print judgment probabilities for real playbook bodies"
```

---

## Self-review

- **Spec coverage.** Items 1, 2 and 3 of the analysis map to Tasks 1, 2 and 3. Items 4–9 are explicitly out of scope. The analysis's "extend `Judge`" and "one module for wording" notes map to Task 1 Step 3 and `questions.rs`. "Charge judge calls" is out of scope and stated so in the spec's integration notes; this plan adds at most a handful of calls per hour.
- **Interfaces.** `NoulAsk`, `nouls`, `engine_rule_asks`, `engine_rule_sentences`, `contract_asks`, `contract_breaches`, `validate_playbook_body_with_judge` keep the same names and signatures in every task that uses them.
- **Review Focus.** Each of the five lines has a named test: Task 1 (`a_response_missing_a_requested_name_is_an_error`, `gate_metadata_is_not_prose`, `the_band_does_not_add_a_guard`), Task 2 (`playbook_write_without_a_judge_keeps_todays_behaviour`, `playbook_write_refuses_when_the_judgment_fails`), Task 3 (`lesson_write_without_a_judge_is_unchanged`, `lesson_write_refuses_when_the_judgment_fails`).
- **Proportion.** Four tasks; roughly 220 lines of product code plus tests. The plan carries the decisions — wording, thresholds, fail-closed mapping, call sites — and not the bodies the tests already determine.
