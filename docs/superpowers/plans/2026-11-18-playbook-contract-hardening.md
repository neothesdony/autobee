# Playbook Contract Hardening Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Close the v13 playbook's description/enforcement gaps: one source for the range gate, a reviewer bound to the code contract and tape fit, edit headroom for the body, a real correlation cap, and a v14 body whose quorum, calibration, universe and correlation sentences match the code.

**Architecture:** Keep the playbook subordinate to the core rules and keep versions immutable. Move every hard rule the plan adds into code first, then let the v14 text describe it. The range gate and the correlation cap are fail-closed: a missing reading refuses new risk. The reviewer gets one authoritative contract string plus required model flags; the deterministic checks still outrank the model. v14 is an owner-gated data change through the existing `playbook` CLI, never a direct SQLite write.

**Tech Stack:** Rust 2024, `rust_decimal`, `rusqlite`, `tokio`, `async_trait`, `serde`. No new dependencies.

**Spec:** `docs/ANALYSIS-2026-11-18-playbook-v13.md` (findings F1-F8, decisions D1-D5), with the tape caveats in `docs/playbook/regime-review-2026-11-17.md` and the record in `docs/ANALYSIS-2026-11-17-gate-audit.md`.

## Global Constraints

- `cargo test --jobs 2` for every test command. Do not saturate the machine.
- No new dependencies. Use the crates already in `Cargo.toml`.
- Do not edit `data/autobees.sqlite` with SQL. Playbook writes go through
  `cargo run --quiet --bin playbook -- store|activate`; versions are immutable.
- v14 activation is an **owner** operation. The executor prepares the
  candidate, runs the validator, shows the diff, and waits for explicit
  approval. Do not activate without it.
- Preserve unrelated dirty or untracked files. Check `git status --short`
  before every commit and stage only the files named in the task.
- Do not change the quorum count (`MIN_AGREEMENTS = 2`), the flow mention
  floor (`NEWS_MIN_MENTIONS = 2`), the short floor (`SHORT_RANGE_FLOOR =
  0.25`), the leverage ceiling (`MAX_LEVERAGE = 20`), or the universe floor
  (`MIN_QUOTE_VOLUME_USDT = 100_000_000`) in this plan.
- The correlation cap is fail-closed. Missing, insufficient, or non-finite
  daily data refuses the new open; there is no neutral fallback.
- The reviewer's CODE CONTRACT is the only place the model learns what the
  code enforces. Do not leave a stale rule elsewhere in the prompt.
- Keep the v13 body untouched. v14 is a new immutable version; the tracked
  `docs/playbook/v14.md` must be byte-identical to the DB body after
  activation.

## Review Focus

1. **A worker memo spoofs the range gate** — a `price-structure` memo with
   `range_pos_1h` must not satisfy `require_range_reading`. Covered by Task 1.
2. **The reviewer approves a false code claim** — an `approve` verdict with
   `code_claims_match:false` must be rejected. Covered by Task 2.
3. **The reviewer approves a bad tape fit** — `fits_tape:false` must reject
   even with `approve`. Covered by Task 2.
4. **The correlation cap fails open** — a missing 1d feed must refuse the open
   when a same-direction position exists. Covered by Task 4.
5. **v14 claims a rule that is not in code** — the correlation and quorum
   sentences must land only after Tasks 1-4, and `playbook validate` plus the
   drift check must pass. Covered by Task 5.

---

### Task 1: Make the range gate read only the code's 1h structure

**Files:**
- Modify: `src/agent/sizing.rs:476-508`
- Modify: `src/agent/execute.rs:275-295`
- Test: `tests/sizing.rs`, `tests/range_gate.rs`, `tests/loop.rs`

**Interfaces:**
- Produces: `pub fn structure_1h_needs_refresh(memos: &[WorkerMemo], coin: &str) -> bool`
- Changes: `missing_range_veto(memos, coin, required)` now uses
  `structure_1h_range_reading` (name `structure-1h`, key `range_pos_1h`) and
  ignores the same key on every other memo.

- [ ] **Step 1: Write the failing refresh tests**

Add to `tests/sizing.rs` (add `structure_1h_needs_refresh` to the existing
`use autobees::agent::sizing::{...}` import; the local `memo(name, numbers)`
helper sets `coin = "BTCUSDT"`):

```rust
#[test]
fn a_15m_only_memo_set_needs_a_1h_refresh() {
    let memos = [memo("structure-15m", &[("reclaim", 1.0)])];
    assert!(structure_1h_needs_refresh(&memos, "BTCUSDT"));
}

#[test]
fn a_1h_memo_with_a_range_does_not_need_a_refresh() {
    let memos = [memo(
        "structure-1h",
        &[("range_pos_1h", 0.6), ("lower_lows", 0.0)],
    )];
    assert!(!structure_1h_needs_refresh(&memos, "BTCUSDT"));
}

#[test]
fn a_1h_memo_without_a_range_needs_a_refresh() {
    let memos = [memo("structure-1h", &[("lower_lows", 0.0)])];
    assert!(structure_1h_needs_refresh(&memos, "BTCUSDT"));
}

#[test]
fn an_unreadable_1h_memo_does_not_need_a_second_fetch() {
    let memos = [memo(
        "structure-1h",
        &[("unknown", 1.0), ("lower_lows", 1.0)],
    )];
    assert!(!structure_1h_needs_refresh(&memos, "BTCUSDT"));
}
```

- [ ] **Step 2: Run the tests and confirm they fail**

Run: `cargo test --jobs 2 --test sizing structure_1h_needs_refresh`
Expected: FAIL because `structure_1h_needs_refresh` does not exist.

- [ ] **Step 3: Implement the helper and tighten `missing_range_veto`**

In `src/agent/sizing.rs`, next to `structure_1h_range_reading`:

```rust
/// True when the memo set has no usable 1h reading for `coin`: no
/// `structure-1h` memo, or one without `range_pos_1h` and without the
/// unreadable flag. An unreadable memo is already a long veto; re-fetching it
/// every cycle would only repeat the failure.
#[must_use]
pub fn structure_1h_needs_refresh(memos: &[WorkerMemo], coin: &str) -> bool {
    !memos.iter().any(|memo| {
        memo.coin == coin
            && memo.name == "structure-1h"
            && (memo.numbers.contains_key("range_pos_1h")
                || memo.numbers.get("unknown").is_some_and(|value| *value > 0.0))
    })
}
```

Change the existing function body:

```rust
pub fn missing_range_veto(memos: &[WorkerMemo], coin: &str, required: bool) -> bool {
    required && structure_1h_range_reading(memos, coin).is_none()
}
```

Update the doc comment on `range_reading` to say it is telemetry for any memo
and is **not** the gate; the gate uses `structure_1h_range_reading`.

- [ ] **Step 4: Run the refresh tests**

Run: `cargo test --jobs 2 --test sizing structure_1h_needs_refresh`
Expected: PASS (4 tests).

- [ ] **Step 5: Update the positive range test and add the spoof test**

In `tests/range_gate.rs`, `structure_memo` is named `price-structure`, not
`structure-1h`. The existing positive test currently uses
`structure_memo_with_range` (a `price-structure` memo), which the strict gate
must now reject. Replace it with a real `structure-1h` memo:

```rust
#[test]
fn a_range_reading_is_found_and_is_not_a_missing_veto() {
    let mut memo = structure_memo("XRPUSDT", -1.0, 0.0);
    memo.name = "structure-1h".into();
    memo.numbers.insert("range_pos_1h".into(), 0.35);
    assert!(!missing_range_veto(&[memo], "XRPUSDT", true));
}
```

Update `a_non_finite_range_reading_does_not_count` to name the memo
`structure-1h` before inserting `f64::NAN`, so it still exercises the finite
check rather than merely the name check:

```rust
#[test]
fn a_non_finite_range_reading_does_not_count() {
    let mut memo = structure_memo("XRPUSDT", -1.0, 0.0);
    memo.name = "structure-1h".into();
    memo.numbers.insert("range_pos_1h".into(), f64::NAN);
    assert!(missing_range_veto(&[memo], "XRPUSDT", true));
}
```

Add the spoof test:

```rust
#[test]
fn a_worker_range_cannot_satisfy_the_gate() {
    let worker = common::memos::structure_memo_with_range("XRPUSDT", -1.0, 0.0, 0.8);
    assert!(missing_range_veto(&[worker], "XRPUSDT", true));
}
```

`structure_memo_with_range` is a `price-structure` memo by construction; the
range on it must not count.

Run: `cargo test --jobs 2 --test range_gate`
Expected: the positive test passes only with a `structure-1h` memo; the
`price-structure` range is refused.

- [ ] **Step 6: Wire the refresh into execution**

In `src/agent/execute.rs`, replace the structural-memo presence check at
`281-293` with the helper:

```rust
let mut memos = memos.to_vec();
if self.market.is_some()
    && sizing::structure_1h_needs_refresh(&memos, &coin)
    && (self.workers.is_some() || intent.side == Some(Side::Short))
{
    memos.extend(
        self.structure_memos(std::slice::from_ref(&coin), &gate, env.now_ms)
            .await,
    );
}
let memos = memos.as_slice();
```

Do not change the `self.market.is_some()` or the worker/short guard.

- [ ] **Step 7: Add the integration test for the code reading**

In `tests/loop.rs`, reuse the existing `missing_range_cycle` fixture and
`StructureMarket` (defined near line 4604). Add:

```rust
#[tokio::test]
async fn the_code_structure_read_satisfies_the_range_gate() {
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
            rationale: "long".into(),
        })),
        exec.clone(),
        true,
    )
    .with_workers(Arc::new(MissingRangeWorkers))
    .with_market(Arc::new(StructureMarket {
        lower_lows: false,
        reclaim: false,
        breakdown: false,
        fail_15m: true,
    }));
    memory
        .save_playbook_version(&playbook_requiring_range())
        .unwrap();

    queen.cycle(&StubVenue, Decimal::from(1_000)).await;

    assert_eq!(
        exec.orders.lock().unwrap().len(),
        1,
        "the code's 1h structure reading must satisfy the range gate"
    );
}
```

`MissingRangeWorkers` supplies flow and price-structure votes; `StructureMarket`
with `fail_15m: true` supplies the code's 1h reading and no 15m reclaim. The
quorum is two, so the open reaches the range gate.

- [ ] **Step 8: Run the focused suites**

```bash
cargo test --jobs 2 --test range_gate
cargo test --jobs 2 --test sizing
cargo test --jobs 2 --test loop the_code_structure_read_satisfies_the_range_gate
cargo test --jobs 2 --test loop the_approved_playbook_decides_whether_a_missing_reading_vetoes
```

Expected: all pass; the pre-existing missing-range test still refuses when
there is no market.

- [ ] **Step 9: Format and commit**

```bash
cargo fmt --check
git add src/agent/sizing.rs src/agent/execute.rs tests/sizing.rs tests/range_gate.rs tests/loop.rs
git commit -m "fix(gate): read the range gate from the code's 1h structure"
```

---

### Task 2: Bind the playbook reviewer to the code contract and tape fit

**Files:**
- Modify: `src/agent/playbook_review.rs:26-60, 142-253, 404-470, 520-535`
- Modify: `src/agent/loop.rs:1524-1540, 1596-1610`
- Test: `tests/playbook_review.rs`, in-module tests in `src/agent/playbook_review.rs`

**Interfaces:**
- Produces: `pub const CODE_CONTRACT: &str`
- Produces: `PlaybookDiff.code_claims: Vec<String>`
- Produces: `ModelReview.code_claims_match: bool` (required; no serde default)
- Produces: `AnalyzedReview.code_claims_match: bool`
- Produces: `pub struct ModelVerdict { pub verdict: ReviewVerdict, pub fits_tape: bool, pub code_claims_match: bool }`
- Produces: `impl AnalyzedReview { pub fn model_verdict(&self) -> Option<ModelVerdict> }`
- Changes: `combine_verdict(diff: &PlaybookDiff, model: Option<ModelVerdict>) -> (ReviewVerdict, String)`

- [ ] **Step 1: Write the failing tests**

Add to `tests/playbook_review.rs`:

```rust
#[test]
fn the_diff_lists_code_claims() {
    let active = "## edge_thesis\nStructure first.\n";
    let candidate = "## edge_thesis\nStructure first.\nThe code caps risk at 1% of equity.\n";
    let diff = diff_playbooks(active, candidate);
    assert_eq!(diff.code_claims.len(), 1);
    assert!(diff.code_claims[0].contains("caps risk at 1%"));
}

#[test]
fn a_false_code_claim_is_rejected_even_when_the_model_approves() {
    let active = "## edge_thesis\none rule.\n";
    let candidate = "## edge_thesis\none rule.\nA genuinely new second rule about exits.\n";
    let diff = diff_playbooks(active, candidate);
    let model = ModelVerdict {
        verdict: ReviewVerdict::Approve,
        fits_tape: true,
        code_claims_match: false,
    };
    let (verdict, reason) = combine_verdict(&diff, Some(model));
    assert_eq!(verdict, ReviewVerdict::Reject);
    assert!(reason.contains("code behaviour"));
}

#[test]
fn a_bad_tape_fit_is_rejected_even_when_the_model_approves() {
    let active = "## edge_thesis\none rule.\n";
    let candidate = "## edge_thesis\none rule.\nA genuinely new second rule about exits.\n";
    let diff = diff_playbooks(active, candidate);
    let model = ModelVerdict {
        verdict: ReviewVerdict::Approve,
        fits_tape: false,
        code_claims_match: true,
    };
    let (verdict, reason) = combine_verdict(&diff, Some(model));
    assert_eq!(verdict, ReviewVerdict::Reject);
    assert!(reason.contains("unfit for the current tape"));
}

#[test]
fn parse_review_requires_the_code_claim_verdict() {
    let raw = r#"{"verdict":"approve","summary":"x","fits_tape":true,"coins":[],"findings":[]}"#;
    assert!(parse_review(raw).is_none());
}
```

- [ ] **Step 2: Run the tests and confirm they fail**

Run: `cargo test --jobs 2 --test playbook_review the_diff_lists_code_claims`
Expected: FAIL because `code_claims` does not exist.

- [ ] **Step 3: Add `code_claims` to the deterministic diff**

In `PlaybookDiff` add `pub code_claims: Vec<String>`. In `diff_playbooks`,
collect candidate sentences whose lowercase contains `"code"`, deduplicated in
candidate order:

```rust
let code_claims: Vec<String> = candidate_sentences
    .iter()
    .filter(|sentence| sentence.to_lowercase().contains("code"))
    .fold(Vec::new(), |mut out, sentence| {
        if !out.contains(sentence) {
            out.push((*sentence).clone());
        }
        out
    });
```

Return it in the struct. Run:
`cargo test --jobs 2 --test playbook_review the_diff_lists_code_claims`
Expected: PASS.

- [ ] **Step 4: Add the authoritative contract and required model flags**

Above `REVIEW_SYSTEM`, add:

```rust
/// The code behaviour the reviewer must hold the candidate to. Keep this in
/// lockstep with `validate.rs`, `sizing.rs`, `execute.rs`, and the universe
/// filter. A sentence that contradicts this list is a reject, not a style
/// note.
pub const CODE_CONTRACT: &str = "\
CODE CONTRACT (authoritative; the candidate must not contradict it)
- Risk at the stop is the Queen's decision. The code does not cap the loss as a
  percentage of equity. It requires a stop on the losing side and refuses a
  stop whose round-trip cost exceeds the configured cost-ratio limit
  (AGENT_COST_RATIO_MAX, default 0.35R base, adaptive ATR-scaled: 0.35R–0.525R of stop distance).
- Leverage is clamped to 20x; initial margin must fit free margin.
- Quorum: two of flow (>= 2 coin-specific mentions whose sentiment matches the
  side), structure-15m (confirmed reclaim: 2 higher lows, close above EMA20,
  volume >= 1.5x the 20-bar baseline), and price-structure (washed-out setup
  for a long, overbought setup for a short; a trend alone is not an entry).
  Positioning, funding and open interest never vote.
- A short below range_pos_1h 0.25 is refused unless the most recent completed
  1h bar closed below the prior 20-bar low on >= 1.5x the volume baseline.
  Missing range readings refuse shorts; require_range_reading=true refuses all
  new risk without the code's 1h reading. A worker memo cannot supply it.
- New entries are limited to COIN-underlying USDT perpetuals, status TRADING,
  >= $100M 24h quote volume.
- One position per coin.
";
```

Update `REVIEW_SYSTEM`:

- Replace the stale quorum block (currently "3. Channel quorum: price
  structure, positioning, news flow. At least two must agree. The count is
  conviction, not a size multiplier.") with:

  ```text
  3. Quorum: two of flow (>= 2 coin-specific mentions whose sentiment matches
     the side), structure-15m (confirmed reclaim), and price-structure
     (washed-out setup for a long, overbought setup for a short; a trend alone
     is not an entry). Positioning, funding and open interest never vote. The
     count is conviction, not a size multiplier.
  ```

- Add: "Check every sentence in the candidate that mentions code against CODE
  CONTRACT. Set `code_claims_match` false if any claim is contradicted."
- Add `"code_claims_match":true` to the JSON example.

Add the field to both structs:

```rust
pub struct ModelReview {
    // ...
    pub code_claims_match: bool,
}

pub struct AnalyzedReview {
    // ...
    pub code_claims_match: bool,
}
```

In `analyze`, copy `review.code_claims_match` into `AnalyzedReview`.

- [ ] **Step 5: Replace the verdict type and combine the new checks**

Add:

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModelVerdict {
    pub verdict: ReviewVerdict,
    pub fits_tape: bool,
    pub code_claims_match: bool,
}

impl AnalyzedReview {
    #[must_use]
    pub fn model_verdict(&self) -> Option<ModelVerdict> {
        Some(ModelVerdict {
            verdict: ReviewVerdict::parse(&self.verdict)?,
            fits_tape: self.fits_tape,
            code_claims_match: self.code_claims_match,
        })
    }
}
```

Change `combine_verdict` to take `Option<ModelVerdict>` and, after the
deterministic checks, add:

```rust
let Some(model) = model else {
    return (
        ReviewVerdict::Uncertain,
        "no verdict from the analyzer".into(),
    );
};
if !model.code_claims_match {
    return (
        ReviewVerdict::Reject,
        "proposal claims a code behaviour the code does not enforce".into(),
    );
}
if !model.fits_tape {
    return (
        ReviewVerdict::Reject,
        "the analyzer judged the proposal unfit for the current tape".into(),
    );
}
(model.verdict, String::new())
```

- [ ] **Step 6: Include the contract and claims in the review prompt**

In `review_prompt`, insert the contract and the claims before the tape:

```rust
format!(
    "PROPOSED VERSION: v{}\n\n{} \n\nCODE CLAIMS TO VERIFY\n{}\n\nACTIVE PLAYBOOK\n{}\n\nCANDIDATE PLAYBOOK\n{}\n\nDETERMINISTIC DIFF\n{}\n\nTAPE (fetched at review time; — means not available)\n{}",
    request.version,
    CODE_CONTRACT,
    request.diff.code_claims.join("\n- "),
    request.active,
    request.candidate,
    serde_json::to_string(&request.diff).unwrap_or_default(),
    request.tape
)
```

- [ ] **Step 7: Update the call sites**

In `src/agent/loop.rs`:

```rust
// spend-cap path: keep the deterministic checks, and preserve the operator
// message that the model call was skipped.
let (verdict, reason) = combine_verdict(&diff, None);
let summary = if reason == "no verdict from the analyzer" {
    "analysis skipped: daily spend cap".to_string()
} else {
    reason
};

// analyzer path
let model = analyzed.as_ref().and_then(AnalyzedReview::model_verdict);
let (verdict, reason) = combine_verdict(&diff, model);
```

Add `AnalyzedReview` to the existing
`use crate::agent::playbook_review::{...}` import in `src/agent/loop.rs`.

- [ ] **Step 8: Update fixtures and the in-module tests**

- Add `ModelVerdict` (and `CODE_CONTRACT` where the contract is asserted) to
  the `use autobees::agent::playbook_review::{...}` imports in
  `tests/playbook_review.rs`.
- Every `AnalyzedReview { ... }` literal (including `StubAnalyzer` in
  `tests/playbook_review.rs`) gets `code_claims_match: true` unless the test
  is about a false claim.
- Every `parse_review` JSON fixture gets `"code_claims_match":true`.
- Every `combine_verdict(&diff, Some(ReviewVerdict::Approve))` becomes
  `Some(ModelVerdict { verdict: ReviewVerdict::Approve, fits_tape: true, code_claims_match: true })`.
  Add a small test helper:
  ```rust
  fn model(verdict: ReviewVerdict) -> Option<ModelVerdict> {
      Some(ModelVerdict { verdict, fits_tape: true, code_claims_match: true })
  }
  ```
- Update the in-module `a_removed_guard_forces_reject` and
  `no_verdict_from_the_model_is_uncertain` tests to the new type.
- Add an in-module assertion that `REVIEW_SYSTEM` does not contain the stale
  phrase `"positioning, news flow"` and that `CODE_CONTRACT` contains
  `"never vote"`.

- [ ] **Step 9: Run the reviewer suite**

```bash
cargo test --jobs 2 --test playbook_review
cargo test --jobs 2 --lib playbook_review
cargo test --jobs 2 --test loop playbook_review
```

Expected: all pass. A proposal the model calls `approve` with a false code
claim or a bad tape fit is stored as `rejected`.

- [ ] **Step 10: Format and commit**

```bash
cargo fmt --check
git add src/agent/playbook_review.rs src/agent/loop.rs tests/playbook_review.rs
git commit -m "feat(playbook): bind reviews to the code contract and tape fit"
```

---

### Task 3: Give the playbook body edit headroom

**Files:**
- Modify: `src/agent/playbook.rs:18-20`
- Modify: `src/agent/runtime.rs:254`
- Test: `tests/playbook.rs`

**Interfaces:**
- Produces: `MAX_WORDS = 500`
- Changes: `PROPOSE_SYSTEM` says "under 500 words".

- [ ] **Step 1: Write the failing cap test**

In `tests/playbook.rs`, rename `rejects_more_than_400_words` to
`rejects_more_than_500_words` and use `&"word ".repeat(491)` (491 words plus
the five two-token headings is 501). Add the boundary test that must fail
before the cap change:

```rust
#[test]
fn accepts_a_body_at_the_new_cap() {
    let b = body(&[
        ("edge_thesis", &"word ".repeat(490)),
        ("risk_model", "x"),
        ("selection", "x"),
        ("invalidation", "x"),
        ("tool_preferences", "x"),
    ]);
    // 490 prose words + five `## heading` pairs = 500 tokens.
    assert!(validate_playbook_body(&b).is_ok());
}
```

Also add:

```rust
#[test]
fn the_active_v13_body_still_validates() {
    let body = std::fs::read_to_string("docs/playbook/v13.md").unwrap();
    assert!(validate_playbook_body(&body).is_ok());
}
```

- [ ] **Step 2: Run the tests and confirm the cap test fails**

Run: `cargo test --jobs 2 --test playbook accepts_a_body_at_the_new_cap`
Expected: FAIL because the 400-word cap rejects 500 tokens.

- [ ] **Step 3: Raise the cap**

```rust
pub const MAX_WORDS: usize = 500;
```

Update the doc comment: "The body cap. 500 leaves room to state the code
contract without turning the playbook into the code."

In `src/agent/runtime.rs` change:
`Keep the prose under 400 words; the block does not count.`
to
`Keep the prose under 500 words; the block does not count.`

- [ ] **Step 4: Run the playbook suite**

```bash
cargo test --jobs 2 --test playbook
cargo test --jobs 2 --lib playbook
```

Expected: all pass; 501 is rejected and the v13 body validates.

- [ ] **Step 5: Format and commit**

```bash
cargo fmt --check
git add src/agent/playbook.rs src/agent/runtime.rs tests/playbook.rs
git commit -m "feat(playbook): give the body edit headroom"
```

---

### Task 4: Enforce the correlation cap

**Files:**
- Create: `src/agent/correlation.rs`
- Modify: `src/agent/mod.rs`
- Modify: `src/config.rs:112-192, 374-428`
- Modify: `src/agent/runtime.rs:610-643`
- Modify: `src/agent/loop.rs:69-200`
- Modify: `src/agent/execute.rs:437-440`
- Modify: `src/agent/playbook_review.rs` (`CODE_CONTRACT` only)
- Test: `tests/correlation.rs`, `tests/loop.rs`, `tests/playbook_review.rs`

**Interfaces:**
- Produces: `pub const CORRELATION_THRESHOLD: f64 = 0.7;`
- Produces: `pub const CORRELATION_BARS: usize = 30;`
- Produces: `pub const MIN_RETURNS: usize = 20;`
- Produces: `pub enum CorrelationVeto { Clear, Correlated(String), Unreadable(String) }`
- Produces: `pub fn returns_from_closes(closes: &[Decimal]) -> Option<Vec<f64>>`
- Produces: `pub fn pearson(a: &[f64], b: &[f64]) -> Option<f64>`
- Produces: `pub fn correlated_peer(returns: &HashMap<String, Vec<f64>>, positions: &HashMap<String, Position>, candidate: &str, side: Side) -> CorrelationVeto`
- Produces: `pub async fn correlation_veto(market: &dyn MarketApi, candidate: &str, side: Side, positions: &HashMap<String, Position>) -> CorrelationVeto`
- Produces: `Config.agent_correlation_cap: bool`, `LoopConfig.correlation_cap: bool`

- [ ] **Step 1: Write the failing pure tests**

Create `tests/correlation.rs`:

```rust
use std::collections::HashMap;

use autobees::agent::correlation::{
    CorrelationVeto, correlated_peer, pearson, returns_from_closes,
};
use autobees::exchange::types::Side;
use autobees::ledger::Position;
use rust_decimal::Decimal;

fn closes(values: &[i64]) -> Vec<Decimal> {
    values.iter().map(|v| Decimal::from(*v)).collect()
}

#[test]
fn returns_are_relative_changes() {
    let returns = returns_from_closes(&closes(&[100, 110, 99])).unwrap();
    assert_eq!(returns.len(), 2);
    assert!((returns[0] - 0.1).abs() < 1e-12);
    assert!((returns[1] + 0.1).abs() < 1e-12);
}

#[test]
fn a_non_positive_close_is_unreadable() {
    assert!(returns_from_closes(&closes(&[100, 0, 90])).is_none());
}

#[test]
fn a_flat_series_has_no_defined_correlation() {
    let a = vec![0.0; 20];
    let b: Vec<f64> = (0..20).map(|i| i as f64 * 0.01).collect();
    assert!(pearson(&a, &b).is_none());
}

#[test]
fn a_perfectly_correlated_peer_is_refused() {
    let candidate = (0..20)
        .map(|i| (i as f64 * 0.01) - 0.1)
        .collect::<Vec<_>>();
    let peer = candidate.iter().map(|value| value * 2.0).collect::<Vec<_>>();
    let returns = HashMap::from([
        ("BTCUSDT".to_string(), candidate),
        ("ETHUSDT".to_string(), peer),
    ]);
    let positions = HashMap::from([(
        "ETHUSDT".to_string(),
        Position {
            symbol: "ETHUSDT".into(),
            side: Side::Long,
            qty: Decimal::ONE,
            entry: Decimal::from(2_000),
            leverage: 5.0,
            stop_px: None,
            take_profit_px: None,
        },
    )]);
    assert_eq!(
        correlated_peer(&returns, &positions, "BTCUSDT", Side::Long),
        CorrelationVeto::Correlated("ETHUSDT".into())
    );
}

#[test]
fn an_opposite_side_peer_is_not_counted() {
    let candidate = (0..20).map(|i| i as f64 * 0.01).collect::<Vec<_>>();
    let returns = HashMap::from([("BTCUSDT".to_string(), candidate)]);
    let positions = HashMap::from([(
        "ETHUSDT".to_string(),
        Position {
            symbol: "ETHUSDT".into(),
            side: Side::Short,
            qty: Decimal::ONE,
            entry: Decimal::from(2_000),
            leverage: 5.0,
            stop_px: None,
            take_profit_px: None,
        },
    )]);
    assert_eq!(
        correlated_peer(&returns, &positions, "BTCUSDT", Side::Long),
        CorrelationVeto::Clear
    );
}
```

- [ ] **Step 2: Run the tests and confirm they fail**

Run: `cargo test --jobs 2 --test correlation`
Expected: FAIL because the module does not exist.

- [ ] **Step 3: Implement the pure module**

Create `src/agent/correlation.rs` with:

```rust
//! A symmetric correlation cap on new risk.
//!
//! The playbook's "one correlated position per direction" was prose until
//! this module: a second BTC/ETH/SOL long is one factor bet, not two. The cap
//! is a position-count rule, not a percentage risk cap; there is no risk unit
//! to aggregate.

use std::collections::HashMap;

use rust_decimal::Decimal;
use rust_decimal::prelude::ToPrimitive;

use crate::exchange::types::{MarketApi, Side};
use crate::ledger::Position;

pub const CORRELATION_THRESHOLD: f64 = 0.7;
pub const CORRELATION_BARS: usize = 30;
pub const MIN_RETURNS: usize = 20;
const DAY_MS: i64 = 86_400_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CorrelationVeto {
    Clear,
    Correlated(String),
    Unreadable(String),
}

/// Daily returns from completed closes. A non-positive close makes the whole
/// series unreadable instead of quietly shifting the alignment.
#[must_use]
pub fn returns_from_closes(closes: &[Decimal]) -> Option<Vec<f64>> {
    let mut out = Vec::with_capacity(closes.len().saturating_sub(1));
    for pair in closes.windows(2) {
        let previous = pair[0].to_f64()?;
        let current = pair[1].to_f64()?;
        if previous <= 0.0 || current <= 0.0 {
            return None;
        }
        out.push((current - previous) / previous);
    }
    Some(out)
}

/// Pearson correlation. `None` for a length mismatch, too few observations,
/// non-finite input, or a zero-variance series.
#[must_use]
pub fn pearson(a: &[f64], b: &[f64]) -> Option<f64> {
    if a.len() != b.len() || a.len() < MIN_RETURNS {
        return None;
    }
    if a.iter().chain(b).any(|value| !value.is_finite()) {
        return None;
    }
    let n = a.len() as f64;
    let mean_a = a.iter().sum::<f64>() / n;
    let mean_b = b.iter().sum::<f64>() / n;
    let mut covariance = 0.0;
    let mut variance_a = 0.0;
    let mut variance_b = 0.0;
    for (x, y) in a.iter().zip(b) {
        let dx = x - mean_a;
        let dy = y - mean_b;
        covariance += dx * dy;
        variance_a += dx * dx;
        variance_b += dy * dy;
    }
    if variance_a <= f64::EPSILON || variance_b <= f64::EPSILON {
        return None;
    }
    Some(covariance / (variance_a.sqrt() * variance_b.sqrt()))
}

/// The first same-direction peer whose |rho| clears the threshold, in symbol
/// order. Missing or undefined returns are unreadable, never "uncorrelated".
#[must_use]
pub fn correlated_peer(
    returns: &HashMap<String, Vec<f64>>,
    positions: &HashMap<String, Position>,
    candidate: &str,
    side: Side,
) -> CorrelationVeto {
    let Some(candidate_returns) = returns.get(candidate) else {
        return CorrelationVeto::Unreadable(format!("no daily returns for {candidate}"));
    };
    let mut peers: Vec<&Position> = positions
        .values()
        .filter(|position| position.side == side && position.symbol != candidate)
        .collect();
    peers.sort_by(|a, b| a.symbol.cmp(&b.symbol));
    for peer in peers {
        let Some(peer_returns) = returns.get(&peer.symbol) else {
            return CorrelationVeto::Unreadable(format!(
                "no daily returns for {}",
                peer.symbol
            ));
        };
        match pearson(candidate_returns, peer_returns) {
            Some(rho) if rho.abs() >= CORRELATION_THRESHOLD => {
                return CorrelationVeto::Correlated(peer.symbol.clone());
            }
            Some(_) => {}
            None => {
                return CorrelationVeto::Unreadable(format!(
                    "correlation undefined for {} and {}",
                    candidate, peer.symbol
                ));
            }
        }
    }
    CorrelationVeto::Clear
}

/// Fetch the daily series and apply the cap. No same-direction positions is
/// `Clear` without a fetch; any fetch or data failure is `Unreadable`.
pub async fn correlation_veto(
    market: &dyn MarketApi,
    candidate: &str,
    side: Side,
    positions: &HashMap<String, Position>,
) -> CorrelationVeto {
    let peers: Vec<String> = {
        let mut peers: Vec<String> = positions
            .values()
            .filter(|position| position.side == side && position.symbol != candidate)
            .map(|position| position.symbol.clone())
            .collect();
        peers.sort();
        peers
    };
    if peers.is_empty() {
        return CorrelationVeto::Clear;
    }

    let mut symbols = vec![candidate.to_string()];
    symbols.extend(peers);
    let mut returns = HashMap::new();
    let now = chrono::Utc::now().timestamp_millis();
    for symbol in &symbols {
        let candles = match market.candles(symbol, "1d", CORRELATION_BARS + 1).await {
            Ok(candles) => candles,
            Err(err) => {
                return CorrelationVeto::Unreadable(format!("{symbol}: {err}"));
            }
        };
        let completed = crate::market::candles::completed_bars_with(&candles, now, DAY_MS);
        let closes: Vec<Decimal> = completed.iter().map(|candle| candle.close).collect();
        let Some(series) = returns_from_closes(&closes) else {
            return CorrelationVeto::Unreadable(format!(
                "{symbol}: non-positive daily close"
            ));
        };
        if series.len() < MIN_RETURNS {
            return CorrelationVeto::Unreadable(format!(
                "{symbol}: fewer than {MIN_RETURNS} daily returns"
            ));
        }
        returns.insert(symbol.clone(), series);
    }
    correlated_peer(&returns, positions, candidate, side)
}
```

Register `pub mod correlation;` in `src/agent/mod.rs`.

- [ ] **Step 4: Run the pure tests**

Run: `cargo test --jobs 2 --test correlation`
Expected: PASS (5 tests).

- [ ] **Step 5: Add the config switch**

In `src/config.rs` add the field and parse:

```rust
/// Refuse a new open when a same-direction position's 30d daily return
/// correlation is at or above 0.7. A missing 1d feed refuses the open.
pub agent_correlation_cap: bool,
```

```rust
agent_correlation_cap: parse_or("AGENT_CORRELATION_CAP", true)?,
```

In `src/agent/loop.rs` add `pub correlation_cap: bool,` to `LoopConfig` and
`correlation_cap: false,` to `Default` (tests opt in).

In `src/agent/runtime.rs` add `correlation_cap: cfg.agent_correlation_cap,`
to the `LoopConfig` literal.

- [ ] **Step 6: Wire the execution gate**

In `src/agent/execute.rs`, immediately after the
`if matches!(intent.action, Action::Open | Action::Add) { ... }` block closes
and before `let view = FixedMargin(remaining);`, add:

```rust
// A second same-direction position in the same factor is not new edge.
// Only a full open is capped: an add is the same position, and one position
// per coin is already enforced above.
if intent.action == Action::Open && self.cfg.correlation_cap {
    if let (Some(coin), Some(market), Some(side)) = (
        intent.coin.as_deref(),
        self.market.as_deref(),
        intent.side,
    ) {
        let positions = self.ledger.read().await.positions.clone();
        match crate::agent::correlation::correlation_veto(market, coin, side, &positions)
            .await
        {
            crate::agent::correlation::CorrelationVeto::Clear => {}
            crate::agent::correlation::CorrelationVeto::Correlated(peer) => {
                self.record_code_veto(
                    coin,
                    &format!("evidence veto: correlated with open {peer}"),
                    decision_id,
                );
                continue;
            }
            crate::agent::correlation::CorrelationVeto::Unreadable(reason) => {
                self.record_code_veto(
                    coin,
                    &format!("evidence veto: correlation reading unreadable ({reason})"),
                    decision_id,
                );
                continue;
            }
        }
    }
}
```

- [ ] **Step 7: Add the loop integration tests**

Create a `CorrelationMarket` fixture in `tests/loop.rs` implementing
`MarketApi`:

- `candles(_, "1d", _)` returns the map's series for the symbol; a missing
  symbol or `fail_1d` returns `ExchangeError::Other`.
- `candles(_, "1h", _)` returns 30 closed rising bars.
- `candles(_, "15m", _)` returns 30 closed rising bars.
- `instruments`, `funding`, `open_interest`, `ticker` return the minimal valid
  values used by `StructureMarket`.

Give it a constructor:

```rust
impl CorrelationMarket {
    fn new(series: HashMap<String, Vec<Candle>>, fail_1d: bool) -> Self {
        Self { series, fail_1d }
    }
}
```

Add the candle helper next to it:

```rust
fn series_candles(closes: &[i64], step_ms: i64) -> Vec<Candle> {
    let now = chrono::Utc::now().timestamp_millis();
    closes
        .iter()
        .enumerate()
        .map(|(index, close)| Candle {
            open_time: now - ((closes.len() - index) as i64) * step_ms,
            open: Decimal::from(*close),
            high: Decimal::from(*close + 1),
            low: Decimal::from(*close - 1),
            close: Decimal::from(*close),
            volume: Decimal::ONE,
            quote_volume: Decimal::ZERO,
            taker_buy_quote_volume: Decimal::ZERO,
        })
        .collect()
}

fn daily_candles(closes: &[i64]) -> Vec<Candle> {
    series_candles(closes, 86_400_000)
}
```

The 1h and 15m arms use `series_candles(&rising, 3_600_000)` and
`series_candles(&rising, 900_000)` with a 30-point rising series.

Add the tests:

```rust
fn long_eth() -> Position {
    Position {
        symbol: "ETHUSDT".into(),
        side: Side::Long,
        qty: Decimal::ONE,
        entry: Decimal::from(2_000),
        leverage: 5.0,
        stop_px: Some(Decimal::from(1_900)),
        take_profit_px: None,
    }
}

fn correlation_loop(
    memory: Arc<Memory>,
    exec: Arc<RecordingExec>,
    market: CorrelationMarket,
) -> QueenLoop {
    let queen = QueenLoop::new(
        memory,
        exec,
        Box::new(FakeMaker(QueenDecision {
            actions: vec![open(50)],
            rationale: "long".into(),
        })),
        LoopConfig {
            agent_enabled: true,
            correlation_cap: true,
            ..LoopConfig::default()
        },
    )
    .with_market(Arc::new(market));
    queen
        .marks
        .write()
        .await
        .insert("BTCUSDT".into(), Decimal::from(100));
    queen
        .marks
        .write()
        .await
        .insert("ETHUSDT".into(), Decimal::from(2_000));
    queen.note_marks_now();
    queen
}

#[tokio::test]
async fn a_correlated_second_long_is_refused() {
    let memory = Arc::new(Memory::in_memory().unwrap());
    let exec = Arc::new(RecordingExec {
        orders: Mutex::new(Vec::new()),
        decisions_at_call: Mutex::new(Vec::new()),
        memory: memory.clone(),
        price: Decimal::from(100),
    });
    let closes: Vec<i64> = (0..31).map(|i| 100 + (i % 5)).collect();
    let queen = correlation_loop(
        memory.clone(),
        exec.clone(),
        CorrelationMarket::new(
            HashMap::from([
                ("BTCUSDT".to_string(), daily_candles(&closes)),
                ("ETHUSDT".to_string(), daily_candles(&closes)),
            ]),
            false,
        ),
    );
    *queen.ledger.write().await = local_book(1_000, vec![long_eth()]);

    queen.cycle(&StubVenue, Decimal::from(1_000)).await;

    assert!(exec.orders.lock().unwrap().is_empty());
    let vetoes = memory.recent_journal_kinds(&["code_veto"], 5).unwrap();
    assert!(
        vetoes
            .iter()
            .any(|entry| entry.text.contains("correlated with open ETHUSDT")),
        "{vetoes:?}"
    );
}

#[tokio::test]
async fn an_uncorrelated_second_long_is_allowed() {
    let memory = Arc::new(Memory::in_memory().unwrap());
    let exec = Arc::new(RecordingExec {
        orders: Mutex::new(Vec::new()),
        decisions_at_call: Mutex::new(Vec::new()),
        memory: memory.clone(),
        price: Decimal::from(100),
    });
    let btc: Vec<i64> = (0..31).map(|i| 100 + (i % 5)).collect();
    let eth: Vec<i64> = (0..31).map(|i| 100 + ((i * 3) % 7)).collect();
    let queen = correlation_loop(
        memory.clone(),
        exec.clone(),
        CorrelationMarket::new(
            HashMap::from([
                ("BTCUSDT".to_string(), daily_candles(&btc)),
                ("ETHUSDT".to_string(), daily_candles(&eth)),
            ]),
            false,
        ),
    );
    *queen.ledger.write().await = local_book(1_000, vec![long_eth()]);

    queen.cycle(&StubVenue, Decimal::from(1_000)).await;

    assert_eq!(exec.orders.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn an_unreadable_daily_feed_refuses_the_open() {
    let memory = Arc::new(Memory::in_memory().unwrap());
    let exec = Arc::new(RecordingExec {
        orders: Mutex::new(Vec::new()),
        decisions_at_call: Mutex::new(Vec::new()),
        memory: memory.clone(),
        price: Decimal::from(100),
    });
    let queen = correlation_loop(
        memory.clone(),
        exec.clone(),
        CorrelationMarket::new(HashMap::new(), true),
    );
    *queen.ledger.write().await = local_book(1_000, vec![long_eth()]);

    queen.cycle(&StubVenue, Decimal::from(1_000)).await;

    assert!(exec.orders.lock().unwrap().is_empty());
    let vetoes = memory.recent_journal_kinds(&["code_veto"], 5).unwrap();
    assert!(
        vetoes
            .iter()
            .any(|entry| entry.text.contains("correlation reading unreadable")),
        "{vetoes:?}"
    );
}
```

The `CorrelationMarket` constructor stores the map and the `fail_1d` flag. Do
not use the `build` helper for these tests: it leaves `correlation_cap` at the
test default (`false`).

Use `local_book(1_000, vec![long_eth()])` for the ledger. The `Position`
fixture needs `symbol`, `side`, `qty`, `entry`, `leverage`, `stop_px`,
`take_profit_px`.

- [ ] **Step 8: Add the correlation rule to the code contract**

In `CODE_CONTRACT` (Task 2), append:

```text
- When AGENT_CORRELATION_CAP is enabled (default), a new open is refused when
  any same-direction position's 30d daily return correlation is at or above
  0.7. An unreadable or insufficient daily feed refuses the open.
```

Add a test in `tests/playbook_review.rs`:

```rust
#[test]
fn the_contract_names_the_correlation_cap() {
    assert!(CODE_CONTRACT.contains("same-direction position"));
    assert!(CODE_CONTRACT.contains("0.7"));
}
```

- [ ] **Step 9: Document the switch**

Add to `.env.example` near the risk settings:

```text
# Refuse a new open when a same-direction position's 30d daily return
# correlation is at or above 0.7. The check is fail-closed: a missing or
# unreadable 1d feed refuses the open. Set false only as an explicit rollback.
AGENT_CORRELATION_CAP=true
```

Add to `docker-compose.yml` in the engine environment block:

```yaml
      AGENT_CORRELATION_CAP: ${AGENT_CORRELATION_CAP:-true}
```

- [ ] **Step 10: Run the correlation suites**

```bash
cargo test --jobs 2 --test correlation
cargo test --jobs 2 --test loop a_correlated_second_long_is_refused
cargo test --jobs 2 --test loop an_uncorrelated_second_long_is_allowed
cargo test --jobs 2 --test loop an_unreadable_daily_feed_refuses_the_open
cargo test --jobs 2 --test playbook_review the_contract_names_the_correlation_cap
cargo test --jobs 2 --lib
```

Expected: all pass. The default `LoopConfig` leaves the cap off, so existing
tests are unchanged.

- [ ] **Step 11: Format and commit**

```bash
cargo fmt --check
git add src/agent/correlation.rs src/agent/mod.rs src/agent/execute.rs src/agent/loop.rs src/agent/runtime.rs src/agent/playbook_review.rs src/config.rs tests/correlation.rs tests/loop.rs tests/playbook_review.rs .env.example docker-compose.yml
git commit -m "feat(risk): cap correlated positions per direction"
```

---

### Task 5: Activate v14 with the code-aligned body

**Files:**
- Create: `docs/playbook/v14.md` (through the CLI export)
- Create: `docs/playbook/change-2026-11-18-v14.md`
- Read: `docs/playbook/v13.md`
- Modify through the CLI only: `data/autobees.sqlite`

**Interfaces:**
- Consumes: Task 3's 500-word cap, Task 4's correlation cap, Task 1's range
  gate, Task 2's reviewer.
- Produces: active v14 whose body is byte-identical to
  `docs/playbook/v14.md`; audit rows with actor `owner`.

- [ ] **Step 1: Confirm the prerequisites and the version line**

```bash
cargo run --quiet --bin playbook -- list
```

Expected: v13 is active and the maximum version is 13. If a v14 already
exists, stop and re-plan; do not store v15 by accident.

Confirm the target deployment has Task 4's code and
`AGENT_CORRELATION_CAP=true`. If not, do not activate v14; the correlation
sentence would claim a rule the running engine does not enforce.

- [ ] **Step 2: Prepare the candidate without touching the DB**

```bash
mkdir -p /tmp/opencode
python3 - <<'PY'
from pathlib import Path

src = Path("docs/playbook/v13.md").read_text()
reps = [
    (
        "Top-10 by 24h quote volume.",
        "Top-10 by 24h quote volume among COIN USDT perpetuals that are trading "
        "with at least $100M turnover.",
    ),
    (
        "Open only with price structure plus one of positioning/flow/news pointing the same way.",
        "Open only when two of price structure, the 15m reclaim and flow agree; "
        "positioning and funding are sizing inputs, never a vote. Flow votes "
        "only on at least two coin-specific mentions whose sentiment matches the side.",
    ),
    (
        "One correlated long at a time.",
        "One correlated position per direction at a time (30d daily returns, "
        "|rho| >= 0.7).",
    ),
    (
        "Calibration is overconfident on both slices (live 2/9 at 0.53 stated; "
        "pooled Brier 0.273), so size down, and never add to a decayed edge.",
        "Read the CALIBRATION block when present: when pooled Brier is above "
        "0.25, size down; never add to a decayed edge.",
    ),
]
for old, new in reps:
    assert src.count(old) == 1, f"expected exactly one occurrence: {old}"
    src = src.replace(old, new)
Path("/tmp/opencode/v14-body.md").write_text(src)
prose = src.split("---", 2)[2].strip()
print("prose words:", len(prose.split()))
PY
cargo run --quiet --bin playbook -- validate /tmp/opencode/v14-body.md
```

Expected: `prose words: 438` (or within a few words) and `valid`.

- [ ] **Step 3: Owner review gate**

```bash
diff -u docs/playbook/v13.md /tmp/opencode/v14-body.md
```

Expected diff: the four replacements only, no reflowed prose. Show the diff
and wait for explicit owner approval. If rejected, stop; v13 remains active.

- [ ] **Step 4: Store and activate**

```bash
cargo run --quiet --bin playbook -- store /tmp/opencode/v14-body.md \
  --reason "owner: align quorum, universe, calibration and correlation text with code"
cargo run --quiet --bin playbook -- activate 14 \
  --reason "owner: v14 states the enforced contract"
cargo run --quiet --bin playbook -- drift
```

Expected: `stored v14`, `activated v14`, and `active=v14 match=true`.

If `store` prints a version other than 14, stop and do not activate. If
`activate` fails, v13 remains active; do not use direct SQL.

- [ ] **Step 5: Verify the live body and the journal**

```bash
python3 - <<'PY'
import hashlib, sqlite3
from pathlib import Path
con = sqlite3.connect("file:data/autobees.sqlite?mode=ro", uri=True)
body = con.execute(
    "SELECT body FROM queen_playbook WHERE active = 1"
).fetchone()[0]
tracked = Path("docs/playbook/v14.md").read_text()
print("db == tracked:", body == tracked)
print("db sha256:", hashlib.sha256(body.encode()).hexdigest())
PY
sqlite3 -readonly data/autobees.sqlite \
  "SELECT version, active FROM queen_playbook WHERE active = 1;"
sqlite3 -readonly data/autobees.sqlite \
  "SELECT text FROM queen_journal WHERE kind = 'playbook_change' ORDER BY id DESC LIMIT 2;"
```

Expected: `db == tracked: True`, active v14, and an owner activation row.

- [ ] **Step 6: Record the change**

Create `docs/playbook/change-2026-11-18-v14.md` with:

- the v13 and v14 SHA-256 values;
- the four sentence changes verbatim;
- the validator output and the drift output;
- the owner approval statement and the activation reason;
- the test commands run for Tasks 1-4;
- the open items: F2 (mechanical setup reading), calibration-scaled sizing,
  a percentage risk cap, ATR stop floor, regime stand-down, and the stale
  `metrics:peak_equity:live` high-water mark.

- [ ] **Step 7: Commit the tracked export and the record**

```bash
git add docs/playbook/v14.md docs/playbook/change-2026-11-18-v14.md
git commit -m "playbook: activate v14 code-aligned contract"
```

Do not add `data/autobees.sqlite*` to Git.

---

### Task 6: Final verification and handoff

**Files:**
- Modify: `docs/DOCKER.md` only if it does not already mention
  `AGENT_CORRELATION_CAP` and the v14 drift check.
- Read: all changed files.

**Interfaces:**
- Consumes: Tasks 1-5.
- Produces: a recorded acceptance run and a handoff statement of what is
  enforced, what is active, and what remains unapproved.

- [ ] **Step 1: Run the full acceptance set**

```bash
git diff --check
cargo fmt --check
cargo test --jobs 2 --test range_gate
cargo test --jobs 2 --test sizing
cargo test --jobs 2 --test correlation
cargo test --jobs 2 --test playbook
cargo test --jobs 2 --test playbook_review
cargo test --jobs 2 --test loop
cargo test --jobs 2 --lib
```

Expected: zero failures. If `--test loop` exceeds the local budget, run the
named loop tests and record exactly which ones were skipped and why.

- [ ] **Step 2: Re-run the drift proof**

```bash
cargo run --quiet --bin playbook -- drift
```

Expected: `active=v14 match=true`.

- [ ] **Step 3: Verify the contract in the running binary**

Confirm the running deployment was rebuilt from the commit that contains
Tasks 1-4. A v14 active body with an old binary is a text-only claim; state
that explicitly in the handoff. Do not resume live risk on an old image.

- [ ] **Step 4: Post-deploy observation checklist**

For the first 24 hours after deployment, check `queen_journal`:

- a `range reading missing` veto appears only when the code's 1h read is
  genuinely absent, never while the Queen's own tool call returned a range;
- a `correlated with open ...` veto appears only when a same-direction
  position exists;
- no new `correlation reading unreadable` veto repeats every cycle (that would
  mean the 1d feed is down, not that the book is correlated);
- v14's `selection` sentences match the code veto texts.

Record the observed counts in the change record. Do not tune the cap or the
gate in the same session as the deployment.

- [ ] **Step 5: Final review checklist**

Before hand-off, state:

1. which memo the range gate reads now;
2. which sentence in v14 states the quorum, and where the code enforces it;
3. whether the reviewer rejects a false code claim and a bad tape fit;
4. whether the correlation cap is enabled in the target deployment;
5. that v14 is active and drift-clean;
6. what remains unapproved: F2 mechanical setup, calibration-scaled sizing, a
   percentage risk cap, ATR stop floors, regime stand-down, and the stale live
   high-water mark.

- [ ] **Step 6: Update the operator doc**

Add to `docs/DOCKER.md` if missing:

```markdown
## Playbook contract checks

- `cargo run --quiet --bin playbook -- drift` must report `match=true` before
  a restart that changes the active body.
- `AGENT_CORRELATION_CAP=true` (the default) refuses a new open when a
  same-direction position's 30d daily return correlation is at or above 0.7.
  The check is fail-closed on a missing 1d feed; set it false only as an
  explicit rollback.
```

- [ ] **Step 7: Commit the doc update**

If Step 1 changed `docs/DOCKER.md`, commit it; otherwise skip this step.

```bash
git add docs/DOCKER.md
git commit -m "docs: record the playbook contract checks"
```
