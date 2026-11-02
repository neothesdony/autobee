# Queen Evidence Visibility Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Make the Queen see the code's per-coin channel count, the memo confidence, and a clearly labeled meta-review, without changing the quorum. The only policy edit is a no-veto clarification in Task 5.

**Architecture:** Add a deterministic `WorkerMemo::prompt_line`; add `channels::evidence_block`, which calls `sizing::evidence_report`/`verdict`; inject that block into `BrainMaker::decide_with`; restrict the self-review worker to calibration; and state the no-veto rule in the system prompt and the owner playbook. The quorum in `sizing.rs` is not touched.

**Tech Stack:** Rust 2024, rusqlite, serde_json, the existing worker/channel test harness.

**Spec:** `docs/ANALYSIS-2026-11-02-evidence-loop.md`

## Global Constraints

- Do not change `sizing.rs` arithmetic, `MIN_AGREEMENTS`, `evidence_report`, or `verdict`.
- Do not change the price-structure, positioning, or flow worker questions. Task 4 changes only the self-review question and its tools.
- Do not increase the context budget; the journal cap from `bc5180d` stays.
- Keep `AGENT_PLAYBOOK_AUTO_APPROVE` behavior; this plan does not change evolution.
- Run every cargo command as `nice -n 19 cargo ... --jobs 8`. Do not run a release build.
- Commit style: `feat(agent): ...` or `fix(agent): ...`, short imperative subject, no footer, never the word "AGENTS".
- `data/` is gitignored. The v3 playbook file is operational; the plan document is the record.

**Not in scope:** universe-wide sensing (the 20-name sweep), the evolution/auto-approval guard, and the code-vs-playbook policy fork. Those are separate decisions after this plan's evidence is visible.

## Review Focus

- **Self-review has no coin.** Its `coin` is empty, so `evidence_block` must never emit an EVIDENCE line for it.
- **Duplicate coins.** The rotation and the post-decision extras can both carry the same coin. It must render one line, not two.
- **One-channel coins.** A coin with only a flow memo must render `long=[flow] short=[] | long=TooWeak short=OpposesSide`, not disappear. The short side is an opposition, not a weak agreement.
- **Missing memos.** A `missing` memo must render `[missing]` and `confidence 0.000` without panicking.
- **Confidence precision.** `0.0034` must render as `0.003`, not `0.00`; use `{:.3}`.
- **The evidence block is advisory.** The code gate still calls `sizing::verdict`; the prompt line is not a second gate.

---

### Task 1: Memo prompt line with confidence, channel numbers, and meta label

**Files:**
- Modify: `src/agent/workers.rs` (add `WorkerMemo::prompt_line` and `PROMPT_KEYS`)
- Modify: `src/agent/channels.rs:159-167` (`memo_block` delegates to `prompt_line`)
- Modify: `src/agent/memory.rs:734-790` (`context_pack` recent memos use `prompt_line`)
- Test: `tests/workers.rs`

**Interfaces:**
- Produces:
  ```rust
  impl WorkerMemo {
      /// One deterministic line for the Queen's prompt.
      pub fn prompt_line(&self) -> String;
  }
  ```
- Line format:
  - `- flow (confidence 0.972) [news_sentiment=1]: <findings>\n`
  - `- self-review [META: not a trade channel] (confidence 0.003) [samples=7, mean_brier=0.292]: <findings>\n`
  - `- positioning [missing] (confidence 0.000): deadline\n`
- `PROMPT_KEYS` order: `trend`, `setup`, `funding_sign`, `oi_delta_sign`, `news_sentiment`, `samples`, `mean_brier`, `calibration_ok`. Omit tool scalars such as `ema20`, `sma20`, `rsi14`, `atr14`, `rate`.

- [ ] **Step 1: Write the failing tests**

`tests/workers.rs` already imports `HashMap` and `WorkerMemo`; add the helper and
tests below:

```rust
fn memo(name: &str, numbers: &[(&str, f64)], confidence: f64) -> WorkerMemo {
    WorkerMemo {
        name: name.into(),
        findings: "finding".into(),
        numbers: numbers
            .iter()
            .map(|(key, value)| ((*key).to_string(), *value))
            .collect::<HashMap<_, _>>(),
        confidence,
        ..Default::default()
    }
}

#[test]
fn prompt_line_shows_confidence_and_channel_numbers() {
    let line = memo("flow", &[("news_sentiment", 1.0)], 0.9722).prompt_line();
    assert_eq!(line, "- flow (confidence 0.972) [news_sentiment=1]: finding\n");
}

#[test]
fn prompt_line_marks_self_review_as_meta() {
    let line = memo(
        "self-review",
        &[("samples", 7.0), ("mean_brier", 0.292)],
        0.0034,
    )
    .prompt_line();
    assert_eq!(
        line,
        "- self-review [META: not a trade channel] (confidence 0.003) [samples=7, mean_brier=0.292]: finding\n"
    );
}

#[test]
fn prompt_line_marks_missing_and_omits_tool_scalars() {
    let mut missing = memo("positioning", &[], 0.0);
    missing.missing = true;
    missing.findings = "deadline".into();
    assert_eq!(
        missing.prompt_line(),
        "- positioning [missing] (confidence 0.000): deadline\n"
    );

    let line = memo(
        "price-structure",
        &[("trend", 1.0), ("setup", 0.0), ("ema20", 2283.9)],
        0.8,
    )
    .prompt_line();
    assert!(line.contains("[trend=1, setup=0]"), "{line}");
    assert!(!line.contains("ema20"), "{line}");
}
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `nice -n 19 cargo test --jobs 8 --test workers prompt_line`
Expected: FAIL — `prompt_line` does not exist.

- [ ] **Step 3: Implement `prompt_line` and use it**

In `src/agent/workers.rs`, add beside `WorkerMemo`:

```rust
const PROMPT_KEYS: [&str; 8] = [
    "trend",
    "setup",
    "funding_sign",
    "oi_delta_sign",
    "news_sentiment",
    "samples",
    "mean_brier",
    "calibration_ok",
];

impl WorkerMemo {
    /// One deterministic line for the Queen's prompt. The tool scalars
    /// (EMA, RSI, ATR, raw funding) stay in `findings`; the channel keys are
    /// shown here so the model can see the vote without reading prose.
    #[must_use]
    pub fn prompt_line(&self) -> String {
        let status = if self.missing { " [missing]" } else { "" };
        let meta = if self.name == "self-review" {
            " [META: not a trade channel]"
        } else {
            ""
        };
        let numbers = PROMPT_KEYS
            .iter()
            .filter_map(|key| self.numbers.get(*key).map(|value| format!("{key}={value}")))
            .collect::<Vec<_>>();
        let numbers = if numbers.is_empty() {
            String::new()
        } else {
            format!(" [{}]", numbers.join(", "))
        };
        format!(
            "- {}{}{} (confidence {:.3}){}: {}\n",
            self.name, status, meta, self.confidence, numbers, self.findings
        )
    }
}
```

In `src/agent/channels.rs`, replace the body of `memo_block`:

```rust
pub fn memo_block(memos: &[WorkerMemo]) -> String {
    let mut out = String::new();
    for memo in memos {
        out.push_str(&memo.prompt_line());
    }
    out
}
```

Remove the now-unused `use std::fmt::Write as _;` if it was only for `memo_block`.

In `src/agent/memory.rs`'s `context_pack`, replace the current memo loop with:

```rust
for memo in &memos {
    out.push_str(&memo.prompt_line());
}
```

- [ ] **Step 4: Run the tests to verify they pass**

Run: `nice -n 19 cargo test --jobs 8 --test workers prompt_line`
Expected: PASS.

Run: `nice -n 19 cargo test --jobs 8 --test memory context_pack`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add src/agent/workers.rs src/agent/channels.rs src/agent/memory.rs tests/workers.rs
git commit -m "feat(agent): show memo confidence and channel numbers"
```

---

### Task 2: Render the code's per-coin votes

**Files:**
- Modify: `src/agent/channels.rs` (add `evidence_block`)
- Test: `tests/channels.rs`

**Interfaces:**
- Produces:
  ```rust
  /// Prompt block with the code's own arithmetic for every coin in `memos`.
  /// Empty when no memo names a coin.
  pub fn evidence_block(memos: &[WorkerMemo]) -> String
  ```
- Exact output for the verified ETH case:
  ```text
  EVIDENCE (code arithmetic; an opposing channel is not a veto):
  - ETHUSDT: long=[flow, price-structure] short=[positioning] | long=Allow short=TooWeak
  ```
- Uses `crate::agent::sizing::{evidence_report, verdict}` and `crate::exchange::types::Side`.
- One line per unique non-empty `coin`, in first-seen order.
- `Verdict` labels: `Allow`, `TooWeak`, `OpposesSide`.

- [ ] **Step 1: Write the failing tests**

`tests/channels.rs` already imports `HashMap` and `WorkerMemo`. Change its existing
`use autobees::agent::channels::collect;` to
`use autobees::agent::channels::{collect, evidence_block};`, then add the helper and
tests below:

```rust
fn memo(name: &str, coin: &str, numbers: &[(&str, f64)]) -> WorkerMemo {
    WorkerMemo {
        name: name.into(),
        coin: coin.into(),
        findings: String::new(),
        numbers: numbers
            .iter()
            .map(|(key, value)| ((*key).to_string(), *value))
            .collect::<HashMap<_, _>>(),
        confidence: 1.0,
        ..Default::default()
    }
}

#[test]
fn evidence_block_shows_the_eth_two_channel_long() {
    let memos = vec![
        memo("price-structure", "ETHUSDT", &[("trend", 1.0), ("setup", 0.0)]),
        memo(
            "positioning",
            "ETHUSDT",
            &[("funding_sign", 1.0), ("oi_delta_sign", 0.0)],
        ),
        memo("flow", "ETHUSDT", &[("news_sentiment", 1.0)]),
        memo("self-review", "", &[("calibration_ok", 0.0)]),
    ];

    let block = evidence_block(&memos);
    assert!(block.contains("EVIDENCE (code arithmetic; an opposing channel is not a veto):"));
    assert!(block.contains(
        "- ETHUSDT: long=[flow, price-structure] short=[positioning] | long=Allow short=TooWeak"
    ));
    assert_eq!(block.matches("ETHUSDT").count(), 1);
    assert!(!block.contains("self-review"));
}

#[test]
fn evidence_block_renders_a_one_channel_coin_on_both_sides() {
    let block = evidence_block(&[memo("flow", "ETHUSDT", &[("news_sentiment", 1.0)])]);
    assert!(
        block.contains("long=[flow] short=[] | long=TooWeak short=OpposesSide"),
        "{block}"
    );
}

#[test]
fn evidence_block_is_empty_without_a_coin() {
    assert!(evidence_block(&[]).is_empty());
    assert!(evidence_block(&[memo("self-review", "", &[])]).is_empty());
}
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `nice -n 19 cargo test --jobs 8 --test channels evidence_block`
Expected: FAIL — `evidence_block` does not exist.

- [ ] **Step 3: Implement `evidence_block`**

In `src/agent/channels.rs`, add:

```rust
use crate::agent::sizing::{self, Verdict};
use crate::exchange::types::Side;

fn verdict_label(verdict: Verdict) -> &'static str {
    match verdict {
        Verdict::Allow => "Allow",
        Verdict::TooWeak => "TooWeak",
        Verdict::OpposesSide => "OpposesSide",
    }
}

/// Prompt block with the code's own arithmetic for every coin in `memos`.
/// The code gate still runs `verdict` itself; this is visibility, not a
/// second gate.
#[allow(clippy::format_push_string)]
#[must_use]
pub fn evidence_block(memos: &[WorkerMemo]) -> String {
    let mut coins: Vec<&str> = Vec::new();
    for memo in memos {
        if memo.coin.is_empty() || coins.contains(&memo.coin.as_str()) {
            continue;
        }
        coins.push(memo.coin.as_str());
    }
    if coins.is_empty() {
        return String::new();
    }

    let mut out =
        String::from("EVIDENCE (code arithmetic; an opposing channel is not a veto):\n");
    for coin in coins {
        let report = sizing::evidence_report(coin, memos);
        let long = verdict_label(sizing::verdict(&report, Side::Long));
        let short = verdict_label(sizing::verdict(&report, Side::Short));
        out.push_str(&format!(
            "- {coin}: long=[{}] short=[{}] | long={long} short={short}\n",
            report.long_votes.join(", "),
            report.short_votes.join(", "),
        ));
    }
    out
}
```

- [ ] **Step 4: Run the tests to verify they pass**

Run: `nice -n 19 cargo test --jobs 8 --test channels evidence_block`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add src/agent/channels.rs tests/channels.rs
git commit -m "feat(agent): render the code's channel votes"
```

---

### Task 3: Put the verdict in the Queen's decision prompt

**Files:**
- Modify: `src/agent/runtime.rs:99-111` (`BrainMaker::decide_with`)
- Test: `src/agent/runtime.rs` (`mod tests`, extend `decide_with_injects_memos`)

**Interfaces:**
- Consumes: `channels::memo_block`, `channels::evidence_block`.
- `decide_with` appends the evidence block after the memo block when it is non-empty. It does not change `SYSTEM`, the context pack, or the tool list.

- [ ] **Step 1: Extend the failing test**

In `src/agent/runtime.rs`'s `decide_with_injects_memos`, replace the single memo with the verified ETH memos:

```rust
let memos = vec![
    WorkerMemo {
        name: "price-structure".into(),
        coin: "ETHUSDT".into(),
        numbers: HashMap::from([("trend".into(), 1.0), ("setup".into(), 0.0)]),
        ..Default::default()
    },
    WorkerMemo {
        name: "positioning".into(),
        coin: "ETHUSDT".into(),
        numbers: HashMap::from([
            ("funding_sign".into(), 1.0),
            ("oi_delta_sign".into(), 0.0),
        ]),
        ..Default::default()
    },
    WorkerMemo {
        name: "flow".into(),
        coin: "ETHUSDT".into(),
        numbers: HashMap::from([("news_sentiment".into(), 1.0)]),
        ..Default::default()
    },
];
```

Then assert:

```rust
assert!(systems.iter().any(|s| s.contains("EVIDENCE (code arithmetic; an opposing channel is not a veto):")));
assert!(systems.iter().any(|s| s.contains("long=[flow, price-structure]")));
assert!(systems.iter().any(|s| s.contains("long=Allow")));
```

- [ ] **Step 2: Run the test to verify it fails**

Run: `nice -n 19 cargo test --jobs 8 --lib runtime decide_with_injects_memos`
Expected: FAIL — the prompt has no EVIDENCE line.

- [ ] **Step 3: Inject the evidence block**

In `src/agent/runtime.rs`'s `decide_with`:

```rust
let block = crate::agent::channels::memo_block(memos);
let evidence = crate::agent::channels::evidence_block(memos);
let system = if pack.is_empty() && block.is_empty() && evidence.is_empty() {
    SYSTEM.to_string()
} else if evidence.is_empty() {
    format!("{SYSTEM}\n\nMEMORY:\n{pack}\n\nMEMOS:\n{block}")
} else {
    format!("{SYSTEM}\n\nMEMORY:\n{pack}\n\nMEMOS:\n{block}\n{evidence}")
};
```

- [ ] **Step 4: Run the test to verify it passes**

Run: `nice -n 19 cargo test --jobs 8 --lib runtime decide_with_injects_memos`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add src/agent/runtime.rs
git commit -m "feat(agent): show the code verdict to the queen"
```

---

### Task 4: Make the self-review calibration-only

**Files:**
- Modify: `src/agent/channels.rs:54-60` (`Channel::SelfReview` question)
- Modify: `src/agent/channels.rs:64-71` (`Channel::SelfReview` tools)
- Test: `tests/channels.rs`

**Interfaces:**
- `Channel::SelfReview.question("")` contains `"calibration"` and `"Do not restate"`.
- `Channel::SelfReview.tools()` is exactly `vec![ToolName::Calibration]`; `History` is removed.

- [ ] **Step 1: Write the failing test**

Add to `tests/channels.rs`:

```rust
#[test]
fn self_review_reads_calibration_not_the_journal() {
    let spec = spec_for(Channel::SelfReview, "");
    assert!(spec.question.contains("calibration"), "{}", spec.question);
    assert!(spec.question.contains("Do not restate"), "{}", spec.question);
    assert!(
        !spec.question.contains("perception"),
        "the self-review must not summarize perception: {}",
        spec.question
    );
    assert!(
        spec.tools.iter().any(|tool| tool.as_str() == "calibration"),
        "{:?}",
        spec.tools
    );
    assert!(
        !spec.tools.iter().any(|tool| tool.as_str() == "history"),
        "the self-review must not read the journal: {:?}",
        spec.tools
    );
}
```

- [ ] **Step 2: Run the test to verify it fails**

Run: `nice -n 19 cargo test --jobs 8 --test channels self_review`
Expected: FAIL — the current question says "Review recent decisions" and the tools include `history`.

- [ ] **Step 3: Change the question and tools**

In `src/agent/channels.rs`:

```rust
Self::SelfReview => {
    "Review the calibration record only. Return \
     {\"actions\":[],\"rationale\":\"<Brier, sample count, hit rate, \
     over/under-confidence>\",\"metrics\":{\"calibration_ok\":1}} where \
     calibration_ok is 1 when recent calls are well calibrated, else 0. \
     Do not restate trade rationales or journal conclusions; report the \
     calibration numbers only."
        .to_string()
}
```

and:

```rust
Self::SelfReview => vec![ToolName::Calibration],
```

- [ ] **Step 4: Run the tests to verify they pass**

Run: `nice -n 19 cargo test --jobs 8 --test channels`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add src/agent/channels.rs tests/channels.rs
git commit -m "fix(agent): keep self-review out of the journal echo"
```

---

### Task 5: State the no-veto and perception-gate rules, and replace the active playbook with an owner v3

**Files:**
- Modify: `src/agent/runtime.rs:177-184` (`SYSTEM`)
- Test: `src/agent/runtime.rs` (`the_system_prompt_states_the_quorum_rule`)
- Operational: `data/playbook/v3.md` and the activation SQL (not committed; `data/` is ignored)

**Interfaces:**
- `SYSTEM` contains:
  ```text
  Two agreeing channels are sufficient. An opposing channel is an
  opposition, not a veto: price structure plus flow is two channels even
  when funding points the other way. State the count the code gives you,
  not a different count.

  The perception gate uses opportunity, not confidence. Confidence is
  recorded, never a veto.
  ```
- The active playbook's `edge_thesis` contains the no-veto rule, and its `selection`
  contains the perception-gate rule.

**Owner review required.** This task changes the Queen's policy text. Do not run the SQL until the owner approves the v3 body.

- [ ] **Step 1: Write the failing prompt test**

In `src/agent/runtime.rs`'s `the_system_prompt_states_the_quorum_rule`, add:

```rust
assert!(SYSTEM.contains("opposition, not a veto"));
assert!(SYSTEM.contains("not a different count"));
assert!(SYSTEM.contains("opportunity, not confidence"));
assert!(SYSTEM.contains("Confidence is recorded, never a veto"));
```

- [ ] **Step 2: Run the test to verify it fails**

Run: `nice -n 19 cargo test --jobs 8 --lib runtime the_system_prompt_states_the_quorum_rule`
Expected: FAIL.

- [ ] **Step 3: Add the paragraph to `SYSTEM`**

Immediately after the two-channel paragraph in `src/agent/runtime.rs`:

```text
Two agreeing channels are sufficient. An opposing channel is an
opposition, not a veto: price structure plus flow is two channels even
when funding points the other way. State the count the code gives you,
not a different count.

The perception gate uses opportunity, not confidence. Confidence is
recorded, never a veto.
```

- [ ] **Step 4: Run the test to verify it passes**

Run: `nice -n 19 cargo test --jobs 8 --lib runtime the_system_prompt_states_the_quorum_rule`
Expected: PASS.

- [ ] **Step 5: Create and activate the owner v3 playbook**

Back up the database:

```bash
sqlite3 data/autobees.sqlite ".backup data/backups/autobees-pre-v3-$(date -u +%F).sqlite"
```

Confirm `data/playbook/v2.md` exists. If it does not, export the active v2 body first:

```bash
sqlite3 data/autobees.sqlite \
  "SELECT body FROM queen_playbook WHERE version = 2" > data/playbook/v2.md
```

Create `data/playbook/v3.md` by copying v2, replacing its `edge_thesis` paragraph with the text below, and appending one sentence to `## selection`:

```markdown
## edge_thesis
Fade confirmed extension, not anticipated reversal. Enter only after structure confirms: lower high for shorts; higher low with expanding volume and reclaim above 15m EMA20 for longs. Crowded positioning is fuel after structure confirms, never the thesis. Funding is a sizing input, never the thesis. Two agreeing channels are sufficient. An opposing channel is an opposition, not a veto. Price structure plus flow is two channels even when funding opposes. Crowded positioning only adds conviction when it aligns; it is not a requirement. When no two-channel agreement exists, cash is the position — but state the code's count, not a different one.
```

Append to `## selection`:

```text
Perception opportunity is the gate; confidence is recorded, never a veto.
```

Keep the rest of v2 unchanged. Activate it:

```bash
sqlite3 data/autobees.sqlite <<'SQL'
PRAGMA busy_timeout = 5000;
BEGIN IMMEDIATE;
UPDATE queen_playbook SET active = 0;
INSERT INTO queen_playbook (version, body, reason, created, active)
VALUES (
  (SELECT COALESCE(MAX(version), 0) + 1 FROM queen_playbook),
  CAST(readfile('data/playbook/v3.md') AS TEXT),
  'owner: no-veto and perception-gate rules',
  CAST(strftime('%s','now') AS INTEGER),
  1
);
COMMIT;
SQL
```

Verify exactly one active row:

```bash
sqlite3 -header -column data/autobees.sqlite \
  "SELECT version, active, reason FROM queen_playbook ORDER BY version;"
```

Expected: one row with `active = 1`, reason `owner: no-veto and perception-gate rules`.

Because `AGENT_PLAYBOOK_AUTO_APPROVE=true`, a new Queen proposal can replace v3.
For the verification window, either set `AGENT_PLAYBOOK_AUTO_APPROVE=false` and
restart, or check `queen_playbook` after each cycle and re-activate v3 if a Queen
proposal replaced it. Do not let an auto-approved Queen proposal silently undo the
no-veto clarification before the live check.

- [ ] **Step 6: Commit the prompt change**

```bash
git add src/agent/runtime.rs
git commit -m "fix(agent): state the no-veto quorum rule"
```

The v3 playbook file is operational and ignored by git; do not `git add data/`.

---

### Task 6: Regression and live verification

**Files:**
- Test: run the existing suite; no new code.
- Live evidence: the next decision trace under `data/traces/`.

- [ ] **Step 1: Run the full test suite and clippy**

```bash
nice -n 19 cargo test --jobs 8
nice -n 19 cargo clippy --all-targets --jobs 8 -- -D warnings
```

Expected: both exit 0.

- [ ] **Step 2: Verify the ETH regression is pinned**

Run: `nice -n 19 cargo test --jobs 8 --test channels evidence_block`
Expected: the ETH test passes with `long=[flow, price-structure] | long=Allow`.

- [ ] **Step 3: Verify the live prompt after the next decision**

With tracing enabled (`AGENT_TRACE=true`), wait for a cycle that reaches the deep
prompt (a perception-gated hold does not). Find the newest trace whose
`messages[0].content` contains `MEMOS:`:

```bash
grep -l 'MEMOS:' data/traces/*.json | xargs -r ls -t | head -1
```

In that trace's `messages[0].content`, verify:

- an `EVIDENCE (code arithmetic; an opposing channel is not a veto):` line exists;
- the line for the rotation coin matches that coin's memos;
- if the rotation coin is ETH, the exact line is:
  ```text
  - ETHUSDT: long=[flow, price-structure] short=[positioning] | long=Allow short=TooWeak
  ```
- the self-review line is labeled:
  ```text
  - self-review [META: not a trade channel] (confidence 0.003)
  ```

- [ ] **Step 4: Record the outcome**

If the Queen still writes "No two-channel agreement" while the prompt contains `long=Allow`, the prompt is no longer the binding constraint. Record that cycle and move to the separate policy decision: either make `sizing.rs` implement the confirmed-structure playbook, or make the playbook accept the code's `setup`-inclusive count. Do not lower `MIN_AGREEMENTS`; the ETH case already has two votes.

- [ ] **Step 5: Commit any test-only adjustments**

If the live verification required no code change, there is nothing to commit. If a test needed a fixture correction, commit it with:

```bash
git add tests/
git commit -m "test(agent): pin the evidence visibility regression"
```
