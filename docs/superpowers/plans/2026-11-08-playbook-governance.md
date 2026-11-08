# Playbook Governance and Risk Contract Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Make the core rules authoritative, enforce the playbook's risk/sizing/leverage/stop claims in code, validate and audit every playbook version, and restore the shadow gate.

**Architecture:** Move the hard constraints into `validate.rs` plus a new `risk.rs`; keep the playbook as a validated, subordinate document in the memory pack; remove the quorum size multiplier and the funding channel; gate Queen proposals behind a completed shadow window; make versions immutable with an audit table and a tracked export.

**Tech Stack:** Rust 2024, `rust_decimal`, `rusqlite`, `serde`, `tokio`, `async-trait`.

**Spec:** `docs/superpowers/specs/2026-11-08-playbook-governance-design.md`

## Global Constraints

- Edition 2024, `rust-version = "1.85"` (Cargo.toml).
- No new dependencies.
- `data/` and `.env` are gitignored; never commit them.
- Tests are local and gitignored (`/tests/`); commit only `src/` and `docs/`. Do not `git add tests/`.
- Defaults: `AGENT_MAX_RISK_PCT=0.01`, `MAX_LEVERAGE=20`, `AGENT_REQUEST_TOKENS=8000`.
- Existing public interfaces stay where possible; update call sites and local tests together.
- Every task ends with `cargo test` green for the named test targets and a commit of only the `src/` files listed.

## Review Focus

These are the failure modes the spec implies but no single task's happy-path test exercises. Each line has a test in the owning task.

1. A playbook body that is valid Markdown but omits a section, exceeds 400 words, or restates a core rule differently must be refused, not stored or activated.
2. An `open`/`add` with no stop, or a stop on the wrong side of the mark, must be refused before the order; a valid stop must pass.
3. A trade whose risk at the stop exceeds the cap must be refused; a trade just below the cap must pass, including both long and short.
4. A two-channel trade whose only second channel is funding must be `TooWeak`; price-structure + flow or price-structure + OI must pass.
5. A proposal at the cadence boundary must stay inactive while the shadow window runs, survive a restart, and activate only on a promote.
6. A duplicate version with a different body must be refused and the original body preserved.
7. A request whose base prompt + tools + pack exceed the budget must truncate the pack, not send the overflowing request.

---

### Task 1: Core-rules precedence and subordinate playbook label

**Files:**
- Modify: `src/agent/runtime.rs:235-289` (`SYSTEM_TEMPLATE`)
- Modify: `src/agent/memory.rs:789-795` (`context_pack` label)
- Test: `tests/memory.rs`, `tests/prompt.rs` (create)

**Interfaces:**
- Consumes: `system_prompt(equity: Decimal, live: bool) -> String` (`runtime.rs:319`)
- Produces: `SYSTEM_TEMPLATE` contains a `PRECEDENCE` block; `context_pack` emits `PLAYBOOK v{version} (subordinate to CORE RULES):`

- [ ] **Step 1: Write the failing test**

In `tests/memory.rs`:

```rust
#[test]
fn context_pack_labels_the_playbook_as_subordinate() {
    let m = Memory::in_memory().unwrap();
    m.save_playbook_version(&Playbook {
        version: 1,
        body: "## edge_thesis\nx".into(),
        reason: "test".into(),
        created: 0,
        active: true,
    }).unwrap();
    let pack = m.context_pack(None, 4000, 0).unwrap();
    assert!(pack.contains("PLAYBOOK v1 (subordinate to CORE RULES):"));
}
```

In `tests/prompt.rs`:

```rust
use autobees::agent::runtime::system_prompt;

#[test]
fn the_system_prompt_states_core_rules_precedence() {
    let p = system_prompt(rust_decimal::Decimal::from(500), false);
    assert!(p.contains("The CORE RULES are the contract."));
    assert!(p.contains("must not contradict CORE RULES 2-6"));
}
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cargo test --test memory context_pack_labels_the_playbook_as_subordinate -- --nocapture`
Expected: FAIL, the pack says `PLAYBOOK v1:`.

Run: `cargo test --test prompt the_system_prompt_states_core_rules_precedence`
Expected: FAIL, the text is absent.

- [ ] **Step 3: Implement**

In `memory.rs`, change the format string to:

```rust
"PLAYBOOK v{} (subordinate to CORE RULES):\n{}\n\n",
```

In `runtime.rs`, insert before `CORE RULES`:

```text
PRECEDENCE
The CORE RULES are the contract. The PLAYBOOK in MEMORY may add selection or
tooling guidance, but it must not contradict CORE RULES 2-6. If it does, follow
the CORE RULES and note the conflict in the rationale.
```

- [ ] **Step 4: Run the tests to verify they pass**

Run: `cargo test --test memory --test prompt`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add src/agent/memory.rs src/agent/runtime.rs
git commit -m "feat(agent): make core rules authoritative over the playbook"
```

---

### Task 2: Playbook body validator and proposal gate

**Files:**
- Create: `src/agent/playbook.rs`
- Modify: `src/agent/mod.rs` (export the module)
- Modify: `src/agent/loop.rs:2120-2136` (validate before storing)
- Modify: `src/agent/runtime.rs:366-391` (`auto_approve_pending_playbook`)
- Test: `tests/playbook.rs` (create), `tests/loop.rs`

**Interfaces:**
- Produces:
  ```rust
  pub const REQUIRED_SECTIONS: [&str; 5] = [
      "edge_thesis", "risk_model", "selection", "invalidation", "tool_preferences",
  ];
  pub const MAX_WORDS: usize = 400;
  pub fn validate_playbook_body(body: &str) -> Result<(), Vec<String>>;
  ```
- Consumes: `propose_playbook_edit(...) -> rusqlite::Result<i64>` (`evolution.rs:55`)

Forbidden phrases, matched case-insensitively: `"skip names with no coin-specific news"`, `"flow absent, not neutral"`, `"funding is the thesis"`, `"without a stop"`.

- [ ] **Step 1: Write the failing tests**

Create `tests/playbook.rs`:

```rust
use autobees::agent::playbook::validate_playbook_body;

fn body(sections: &[(&str, &str)]) -> String {
    sections.iter().map(|(h, b)| format!("## {h}\n{b}\n")).collect()
}

#[test]
fn rejects_a_missing_section() {
    let b = body(&[
        ("edge_thesis", "x"), ("risk_model", "x"), ("selection", "x"),
        ("invalidation", "x"),
    ]);
    let err = validate_playbook_body(&b).unwrap_err();
    assert!(err.iter().any(|e| e.contains("tool_preferences")));
}

#[test]
fn rejects_more_than_400_words() {
    let b = body(&[
        ("edge_thesis", &"word ".repeat(401)),
        ("risk_model", "x"), ("selection", "x"),
        ("invalidation", "x"), ("tool_preferences", "x"),
    ]);
    assert!(validate_playbook_body(&b).is_err());
}

#[test]
fn rejects_the_news_veto() {
    let b = body(&[
        ("edge_thesis", "x"),
        ("risk_model", "x"),
        ("selection", "Skip names with no coin-specific news: flow absent, not neutral."),
        ("invalidation", "x"),
        ("tool_preferences", "x"),
    ]);
    assert!(validate_playbook_body(&b).is_err());
}

#[test]
fn rejects_funding_as_the_thesis() {
    let b = body(&[
        ("edge_thesis", "Funding is the thesis."),
        ("risk_model", "x"), ("selection", "x"),
        ("invalidation", "x"), ("tool_preferences", "x"),
    ]);
    assert!(validate_playbook_body(&b).is_err());
}

#[test]
fn rejects_stop_optional_language() {
    let b = body(&[
        ("edge_thesis", "x"),
        ("risk_model", "Stops are optional; trade without a stop."),
        ("selection", "x"), ("invalidation", "x"), ("tool_preferences", "x"),
    ]);
    assert!(validate_playbook_body(&b).is_err());
}

#[test]
fn accepts_a_well_formed_body() {
    let b = body(&[
        ("edge_thesis", "Fade confirmed extension."),
        ("risk_model", "Risk at the stop is capped by the code."),
        ("selection", "Two agreeing channels."),
        ("invalidation", "Exit on the structure break."),
        ("tool_preferences", "Indicators on 15m and 1h."),
    ]);
    assert!(validate_playbook_body(&b).is_ok());
}
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cargo test --test playbook`
Expected: FAIL, the module/function does not exist.

- [ ] **Step 3: Implement the validator**

In `src/agent/playbook.rs`, parse `## ` headings (trimmed, lowercase, first token), require each `REQUIRED_SECTIONS` entry, count `body.split_whitespace()`, and scan the lowercased body for the forbidden phrases. Return all reasons, not just the first.

Export it in `src/agent/mod.rs`:

```rust
pub mod playbook;
```

- [ ] **Step 4: Gate the proposal path**

In `loop.rs`, after `let Some(body) = self.propose_playbook(marks).await else { ... }` and the `if body.trim().is_empty()` check (anchor on that check, not the line numbers), add:

```rust
if let Err(reasons) = crate::agent::playbook::validate_playbook_body(&body) {
    let text = format!("playbook proposal rejected: {}", reasons.join("; "));
    let _ = self.memory.append_journal("hold", None, &text, "auto", None);
    return;
}
```

In `tools.rs::playbook_write`, validate `body` before `propose_playbook_edit` and return `ToolError::new(ToolErrorCode::BadArgs, reasons.join("; "))` on `Err`. (`BadArgs` is the existing variant; there is no `InvalidArgument`.) This is the tool path the Queen can call directly; `loop.rs` alone does not cover it.

In `runtime.rs::auto_approve_pending_playbook`, validate `candidate.body` before activation and return on `Err`.

- [ ] **Step 5: Run the tests to verify they pass**

Run: `cargo test --test playbook --test loop --test evolution`
Expected: PASS.

- [ ] **Step 6: Commit**

```bash
git add src/agent/playbook.rs src/agent/mod.rs src/agent/loop.rs src/agent/runtime.rs
git commit -m "feat(agent): validate playbook bodies before storage or activation"
```

---

### Task 3: Stop-required and risk-at-stop cap

**Files:**
- Create: `src/agent/risk.rs`
- Modify: `src/agent/mod.rs` (export)
- Modify: `src/agent/validate.rs:50-85` (`check_decision`)
- Modify: `src/agent/validate.rs:114-150` (`RejectReason`)
- Modify: `src/agent/validate.rs:155-235` (`physical_validate`)
- Modify: `src/config.rs` (add `agent_max_risk_pct`)
- Modify: `src/agent/loop.rs` (call sites + `LoopConfig`)
- Modify: `src/agent/runtime.rs` (build `LoopConfig`)
- Test: `tests/risk.rs` (create), `tests/validate.rs`, `tests/validate_physical.rs`, `tests/loop.rs`

**Interfaces:**
- Produces:
  ```rust
  pub struct RiskContext {
      pub equity: Decimal,
      pub mark: Decimal,
      pub max_risk_pct: Decimal,
  }
  pub fn risk_at_stop(
      notional: Decimal,
      mark: Decimal,
      stop: Decimal,
      side: Side,
  ) -> Option<Decimal>;
  pub fn physical_validate(
      intent: QueenIntent,
      venue: &dyn VenueView,
      open_count: usize,
      max_positions: usize,
      margin: &dyn MarginView,
      risk: &RiskContext,
  ) -> Result<QueenIntent, RejectReason>;
  ```
- Adds `RejectReason::MissingStop` (`"missing_stop"`) and `RejectReason::RiskTooHigh` (`"risk_too_high"`).
- Adds `Config::agent_max_risk_pct: Decimal` (`AGENT_MAX_RISK_PCT`, default `0.01`) and `LoopConfig::max_risk_pct: Decimal`.

- [ ] **Step 1: Write the failing risk tests**

Create `tests/risk.rs`:

```rust
use autobees::agent::risk::risk_at_stop;
use autobees::agent::types::Side;
use rust_decimal::Decimal;

#[test]
fn long_risk_is_distance_times_quantity() {
    // notional 100 at mark 100 -> qty 1; stop 99 -> loss 1.
    assert_eq!(
        risk_at_stop(Decimal::from(100), Decimal::from(100), Decimal::from(99), Side::Long),
        Some(Decimal::ONE)
    );
}

#[test]
fn short_risk_is_distance_times_quantity() {
    assert_eq!(
        risk_at_stop(Decimal::from(100), Decimal::from(100), Decimal::from(101), Side::Short),
        Some(Decimal::ONE)
    );
}

#[test]
fn wrong_side_stop_is_none() {
    assert_eq!(
        risk_at_stop(Decimal::from(100), Decimal::from(100), Decimal::from(101), Side::Long),
        None
    );
}
```

- [ ] **Step 2: Write the failing validation tests**

In `tests/validate_physical.rs`, add a `risk()` helper:

```rust
fn risk() -> autobees::agent::risk::RiskContext {
    // Permissive by default: the existing venue/position tests are not about
    // risk. The risk tests below use tight_risk().
    autobees::agent::risk::RiskContext {
        equity: Decimal::from(1000),
        mark: Decimal::from(100),
        max_risk_pct: Decimal::ONE, // 100%
    }
}

fn tight_risk() -> autobees::agent::risk::RiskContext {
    autobees::agent::risk::RiskContext {
        max_risk_pct: Decimal::new(1, 2), // 1%
        ..risk()
    }
}
```

Add:

```rust
#[test]
fn an_open_without_a_stop_is_refused() {
    let mut i = intent(Action::Open, Decimal::from(100), 5.0);
    i.stop_px = None;
    assert_eq!(
        physical_validate(i, &venue(), 0, 10, &StubMargin(Decimal::from(1000)), &risk()),
        Err(RejectReason::MissingStop)
    );
}

#[test]
fn risk_above_the_cap_is_refused() {
    let mut i = intent(Action::Open, Decimal::from(100), 5.0);
    i.stop_px = Some(Decimal::from(89)); // 11 USD / 1000 = 1.1% > 1%
    assert_eq!(
        physical_validate(i, &venue(), 0, 10, &StubMargin(Decimal::from(1000)), &tight_risk()),
        Err(RejectReason::RiskTooHigh)
    );
}

#[test]
fn risk_at_the_cap_is_allowed() {
    let mut i = intent(Action::Open, Decimal::from(100), 5.0);
    i.stop_px = Some(Decimal::from(90)); // 10 USD / 1000 = 1%
    assert!(physical_validate(i, &venue(), 0, 10, &StubMargin(Decimal::from(1000)), &tight_risk()).is_ok());
}
```

In `tests/validate.rs`, add:

```rust
#[test]
fn an_open_without_a_stop_is_rejected_by_the_schema_layer() {
    let raw = json!({
        "actions": [{
            "action": "open", "coin": "BTCUSDT", "side": "long",
            "size_usd": "100", "leverage": 5, "confidence": 0.5
        }],
        "rationale": "x"
    });
    let err = schema_validate(raw).unwrap_err();
    assert!(err.iter().any(|e| e.contains("stop_px required")));
}
```

- [ ] **Step 3: Run the tests to verify they fail**

Run: `cargo test --test risk --test validate --test validate_physical`
Expected: FAIL, `risk` module and the new rejects do not exist.

- [ ] **Step 4: Implement `risk.rs`**

```rust
pub fn risk_at_stop(
    notional: Decimal,
    mark: Decimal,
    stop: Decimal,
    side: Side,
) -> Option<Decimal> {
    if notional <= Decimal::ZERO || mark <= Decimal::ZERO {
        return None;
    }
    let distance = match side {
        Side::Long if stop < mark => mark - stop,
        Side::Short if stop > mark => stop - mark,
        _ => return None,
    };
    Some(distance / mark * notional)
}
```

- [ ] **Step 5: Enforce it in `check_decision` and `physical_validate`**

In `check_decision`, for `Open | Add`, add:

```rust
if intent.stop_px.is_none() {
    reasons.push(format!("actions[{i}]: stop_px required"));
}
```

In `physical_validate`, after the notional and margin checks:

```rust
let stop = intent.stop_px.ok_or(RejectReason::MissingStop)?;
let side = intent.side.ok_or(RejectReason::BadIntent)?;
let risk_usd = risk_at_stop(notional, risk.mark, stop, side)
    .ok_or(RejectReason::BadIntent)?;
if risk.equity > Decimal::ZERO && risk_usd / risk.equity > risk.max_risk_pct {
    return Err(RejectReason::RiskTooHigh);
}
```

Add the two `RejectReason` variants and their `code()` arms.

In `src/agent/loop.rs`, compute the context once per cycle before the intent loop:

```rust
let equity = self.ledger.read().await.equity(&marks);
```

Then, per intent, immediately before `physical_validate`:

```rust
let mark = intent.coin.as_ref()
    .and_then(|c| marks.get(c))
    .copied()
    .unwrap_or_default();
let risk = RiskContext { equity, mark, max_risk_pct: self.cfg.max_risk_pct };
```

and pass `&risk` as the last argument. There is one `physical_validate` call site in `loop.rs`; do not add a second.

Add the wrong-side and short-side tests:

```rust
#[test]
fn a_stop_on_the_wrong_side_is_bad_intent() {
    let mut i = intent(Action::Open, Decimal::from(100), 5.0);
    i.stop_px = Some(Decimal::from(101)); // long stop above the mark
    assert_eq!(
        physical_validate(i, &venue(), 0, 10, &StubMargin(Decimal::from(1000)), &risk()),
        Err(RejectReason::BadIntent)
    );
}

#[test]
fn short_risk_above_the_cap_is_refused() {
    let mut v = venue();
    v.position = Decimal::ZERO; // flat venue, so the opposing-side guard does not fire
    let mut i = intent(Action::Open, Decimal::from(100), 5.0);
    i.side = Some(Side::Short);
    i.stop_px = Some(Decimal::from(111)); // 11 USD / 1000 = 1.1%
    assert_eq!(
        physical_validate(i, &v, 0, 10, &StubMargin(Decimal::from(1000)), &tight_risk()),
        Err(RejectReason::RiskTooHigh)
    );
}
```

- [ ] **Step 6: Wire the config and call sites**

`Config`: add `agent_max_risk_pct` parsed from `AGENT_MAX_RISK_PCT` with default `Decimal::new(1, 2)`.
`LoopConfig`: add `max_risk_pct: Decimal`; set it from `cfg.agent_max_risk_pct` in `runtime.rs`.
`loop.rs`: compute `let equity = self.ledger.read().await.equity(&marks);` once before the intent loop, then per intent `let mark = intent.coin.as_ref().and_then(|c| marks.get(c)).copied().unwrap_or_default();` and pass `&RiskContext { equity, mark, max_risk_pct: self.cfg.max_risk_pct }`.

Update `tests/validate_physical.rs::intent()` to set a valid default `stop_px` (`Some(Decimal::from(99))` for longs; short tests set `Some(Decimal::from(101))`). Append `&risk()` to every `physical_validate` call in the test file.

Update every `open`/`add` fixture in `tests/validate.rs` to include `"stop_px": "99"` (notably `missing_edge_class_defaults_to_other`, `unknown_edge_class_defaults_to_other`, `positive_size_accepted`, and the partition tests). If a coin has no mark in `marks`, `RiskContext.mark` is zero and `risk_at_stop` returns `None`; `physical_validate` returns `BadIntent`. That is intentional: an open the engine cannot price cannot be risk-checked.

- [ ] **Step 7: Run the tests to verify they pass**

Run: `cargo test --test risk --test validate --test validate_physical --test loop`
Expected: PASS.

- [ ] **Step 8: Commit**

```bash
git add src/agent/risk.rs src/agent/mod.rs src/agent/validate.rs src/config.rs src/agent/loop.rs src/agent/runtime.rs
git commit -m "feat(agent): require stops and cap risk at the stop"
```

---

### Task 4: One sizing authority

**Files:**
- Modify: `src/agent/loop.rs:1374-1393` (remove the clamp block)
- Modify: `src/agent/sizing.rs` (remove `size_multiplier` and `clamped_size`)
- Modify: `src/agent/runtime.rs:253-261` (rules 2 and 3)
- Test: `tests/sizing.rs`, `tests/prompt.rs`

**Interfaces:**
- Produces: the model's `size_usd` is the final notional; `physical_validate` enforces the risk cap and the venue floor.
- Changes: `system_prompt(equity: Decimal, live: bool, max_risk_pct: Decimal) -> String`.
- Adds: `BrainMaker.max_risk_pct: Decimal` (from `cfg.agent_max_risk_pct`).
- Removes: `size_multiplier`, `clamped_size` (and their tests).

- [ ] **Step 1: Write the failing prompt test**

In `tests/prompt.rs`:

```rust
#[test]
fn the_prompt_has_one_sizing_rule() {
    // Uses the three-argument signature introduced in this task.
    let p = system_prompt(
        rust_decimal::Decimal::from(500),
        false,
        rust_decimal::Decimal::new(1, 2),
    );
    assert!(p.contains("does not scale size by channel count"));
    assert!(!p.contains("the code halves it"));
    assert!(p.contains("loss from entry to stop"));
}
```

- [ ] **Step 2: Run the test to verify it fails**

Run: `cargo test --test prompt the_prompt_has_one_sizing_rule`
Expected: FAIL.

- [ ] **Step 3: Remove the clamp and the multiplier**

Delete the `if let Some(size) = intent.size_usd { ... }` clamp block in `loop.rs` (the `clamped_size`/`floor`/`final_size` block). Delete `size_multiplier` and `clamped_size` from `sizing.rs`; remove the now-unused `RoundingStrategy` import. Remove the three tests in `tests/sizing.rs` that call them (`the_size_multiplier_keys_off_the_agreement_count`, `clamped_size_rounds_down`, `an_opposing_channel_does_not_reduce_the_size`).

Replace prompt rules 2 and 3 with:

```text
2. Call `equity` before any open or add. size_usd is the order's NOTIONAL, not
   the margin posted; the margin is size_usd / leverage. Size from the stop:
   the code rejects any entry whose loss from entry to stop exceeds
   {{MAX_RISK_PCT}}% of equity. There is no fixed percentage of equity to copy.
3. Channel quorum: price structure, positioning, news flow.
   At least two must agree with the side. The count is conviction, not a
   mechanical size multiplier: the code does not scale size by channel count.
```

Render `{{MAX_RISK_PCT}}` in `system_prompt` by adding the parameter and the replacement:

```rust
pub fn system_prompt(equity: Decimal, live: bool, max_risk_pct: Decimal) -> String {
    // ... existing label/cap/leverage ...
    let risk_pct = (max_risk_pct * Decimal::from(100)).normalize().to_string();
    SYSTEM_TEMPLATE
        .replace("{{MAX_RISK_PCT}}", &risk_pct)
        // ... existing replacements ...
}
```

Add `max_risk_pct: Decimal` to `BrainMaker` (from `cfg.agent_max_risk_pct`) and pass it in `system_for`. Set it in the build at `src/agent/runtime.rs:529` **and** in the `maker()` test helper at `src/agent/runtime.rs:882-895` (`max_risk_pct: Decimal::new(1, 2)`); a struct literal that misses the field will not compile. Update **every** `system_prompt` call; `grep -n 'system_prompt(' src tests` is the check:

- `src/agent/runtime.rs:180` (`system_for`)
- `src/agent/runtime.rs:662, 670, 685, 700, 707, 715, 730, 741, 745, 758, 764` (runtime unit tests)
- `tests/deep_model_compare_live.rs:440`
- `tests/prompt.rs` (Task 1 and Task 4 tests)

Rewrite the two stale runtime tests:
- `the_system_prompt_states_the_equity_size_floor` (`runtime.rs:684`) must assert the risk-cap wording, not `"10% of equity — never open smaller"` or `"propose 20% of equity"`.
- `the_system_prompt_states_the_quorum_rule` (`runtime.rs:669`) must assert `"does not scale size by channel count"` instead of `"the code halves it"`.

Run `cargo test --lib --test prompt` to prove no call site was missed.

- [ ] **Step 4: Run the tests to verify they pass**

Run: `cargo test --test sizing --test prompt --test loop`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add src/agent/loop.rs src/agent/sizing.rs src/agent/runtime.rs
git commit -m "feat(agent): make the Queen's size final and remove the quorum multiplier"
```

---

### Task 5: Funding out of the quorum

**Files:**
- Modify: `src/agent/sizing.rs:15-18` (`CHANNEL_KEYS`)
- Modify: `src/agent/sizing.rs:102-184` (`evidence_report` comments)
- Test: `tests/sizing.rs`

**Interfaces:**
- Produces: `CHANNEL_KEYS = [("positioning", &["oi_delta_sign"]), ("flow", &["news_sentiment"])];`
- Keeps: `longs_favourable_funding_sign` public for sizing/telemetry.

- [ ] **Step 1: Write the failing tests**

In `tests/sizing.rs`:

```rust
#[test]
fn funding_alone_does_not_complete_a_quorum() {
    let memos = [
        memo("price-structure", &[("trend", -1.0)]),
        memo("positioning", &[("funding_sign", 1.0)]),
    ];
    let report = evidence_report("BTCUSDT", &memos);
    assert_eq!(report.agreements(Side::Short), 1);
    assert_eq!(verdict(&report, Side::Short), Verdict::TooWeak);
}

#[test]
fn price_structure_and_flow_complete_a_quorum() {
    let memos = [
        memo("price-structure", &[("trend", -1.0)]),
        memo("flow", &[("news_sentiment", -1.0)]),
    ];
    let report = evidence_report("BTCUSDT", &memos);
    assert_eq!(report.agreements(Side::Short), 2);
    assert_eq!(verdict(&report, Side::Short), Verdict::Allow);
}
```

Migrate every existing `tests/sizing.rs` case that expects `funding_sign` to be a **channel vote**. Run `grep -n "funding_sign" tests/sizing.rs`; the affected channel cases are at lines 81, 108, 150, 251, 259, 298, 315, 404, 428, 443, 457, and 537. Replace the funding value with `oi_delta_sign` when the test is about the positioning channel, or add a `flow` memo when the test needs a second channel. Keep the four pure helper tests at lines 193–235 (`negative_funding_...`, `positive_funding_...`, `zero_funding_...`, `funding_sign_uses_the_sign_not_the_value`); they test `longs_favourable_funding_sign`, not the channel.

Specifically, `bearish_evidence_supports_a_short` becomes a two-channel test with `("positioning", &[("oi_delta_sign", -1.0)])` and `("flow", &[("news_sentiment", -1.0)])`.

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cargo test --test sizing funding_alone_does_not_complete_a_quorum`
Expected: FAIL, funding still votes.

- [ ] **Step 3: Implement**

Change `CHANNEL_KEYS` to:

```rust
const CHANNEL_KEYS: [(&str, &[&str]); 2] = [
    ("positioning", &["oi_delta_sign"]),
    ("flow", &["news_sentiment"]),
];
```

Update the module doc and `evidence_report` comment: funding is a sizing input; it is not a quorum channel. Keep `INVERTED_KEY` only if `longs_favourable_funding_sign` is still used; otherwise remove it.

- [ ] **Step 4: Run the tests to verify they pass**

Run: `cargo test --test sizing`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add src/agent/sizing.rs
git commit -m "feat(sizing): remove funding from the quorum"
```

---

### Task 6: Enforce the 20x leverage cap

**Files:**
- Modify: `src/agent/validate.rs:215-219`
- Modify: `src/agent/runtime.rs:291-294` (move/import `MAX_LEVERAGE`)
- Test: `tests/validate_physical.rs`

**Interfaces:**
- Produces: `pub const MAX_LEVERAGE: u8 = 20;` in `validate.rs`; `physical_validate` clamps to `min(bracket_max, 20.0)`.

- [ ] **Step 1: Write the failing tests**

In `tests/validate_physical.rs`:

```rust
#[test]
fn leverage_is_capped_at_twenty() {
    let mut v = venue();
    v.bracket_max = 125.0;
    let mut i = intent(Action::Open, Decimal::from(100), 50.0);
    i.stop_px = Some(Decimal::from(99));
    let ok = physical_validate(i, &v, 0, 10, &StubMargin(Decimal::from(1000)), &risk()).unwrap();
    assert_eq!(ok.leverage, Some(20.0));
}

#[test]
fn leverage_below_the_cap_is_kept() {
    let mut i = intent(Action::Open, Decimal::from(100), 10.0);
    i.stop_px = Some(Decimal::from(99));
    let ok = physical_validate(i, &venue(), 0, 10, &StubMargin(Decimal::from(1000)), &risk()).unwrap();
    assert_eq!(ok.leverage, Some(10.0));
}

#[test]
fn the_venue_bracket_wins_below_the_cap() {
    let mut v = venue();
    v.bracket_max = 5.0;
    let mut i = intent(Action::Open, Decimal::from(100), 20.0);
    i.stop_px = Some(Decimal::from(99));
    let ok = physical_validate(i, &v, 0, 10, &StubMargin(Decimal::from(1000)), &risk()).unwrap();
    assert_eq!(ok.leverage, Some(5.0));
}
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cargo test --test validate_physical leverage_is_capped_at_twenty`
Expected: FAIL, 50x passes.

- [ ] **Step 3: Implement**

Move the constant:

```rust
// validate.rs
pub const MAX_LEVERAGE: u8 = 20;
```

In `physical_validate`:

```rust
let cap = bracket_max.min(f64::from(MAX_LEVERAGE));
if leverage > cap {
    intent.leverage = Some(cap);
}
```

In `runtime.rs`, replace the local `const MAX_LEVERAGE` with `use crate::agent::validate::MAX_LEVERAGE;`. Update the `runtime.rs` test import (`use super::{BrainMaker, MAX_LEVERAGE, ...}`) to `use crate::agent::validate::MAX_LEVERAGE;` if the parent re-export does not resolve.

- [ ] **Step 4: Run the tests to verify they pass**

Run: `cargo test --test validate_physical`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add src/agent/validate.rs src/agent/runtime.rs
git commit -m "feat(validate): clamp leverage to 20x in code"
```

---

### Task 7: Shadow gate; no auto-approve for Queen proposals

**Files:**
- Modify: `src/agent/loop.rs:2137-2173` (delete the auto-approve branch)
- Modify: `src/agent/loop.rs:2179-2191` (journal `shadow_started`)
- Modify: `src/agent/runtime.rs:366-391` (`auto_approve_pending_playbook` no-op)
- Modify: `src/agent/tools.rs:642-665` (`playbook_write` must not auto-approve)
- Modify: `src/config.rs:149` and `src/agent/loop.rs:85-87` (document the flag)
- Test: `tests/loop.rs:690` (replace the auto-approve test)

**Interfaces:**
- Produces: `maybe_evolve` always stores the proposal inactive and starts a shadow window; `shadow_started` is journaled; `playbook_auto_approve` is ignored for `reason LIKE 'queen proposal%'`.

- [ ] **Step 1: Replace the failing test**

Replace `auto_approve_activates_the_queen_playbook_without_the_shadow` in `tests/loop.rs` with:

```rust
#[tokio::test]
async fn a_queen_proposal_is_not_active_until_the_shadow_completes() {
    let memory = Arc::new(Memory::in_memory().unwrap());
    memory.record_trade("BTCUSDT", "trend", Decimal::from(1)).unwrap();
    memory.append_calibration(0.9, 0.0, 0.9).unwrap();
    let maker = EvolvingMaker {
        cand: Mutex::new(VecDeque::from([
            QueenDecision { actions: vec![open(100)], rationale: "open".into() },
            QueenDecision { actions: vec![close(110)], rationale: "close".into() },
        ])),
        proposals: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
    };
    let queen = QueenLoop::new(
        memory.clone(),
        Arc::new(NoopExec),
        Box::new(maker),
        LoopConfig {
            agent_enabled: true,
            max_positions: 10,
            evolve_trades: 1,
            shadow_trades: 2,
            supersede_min_samples: 1,
            playbook_auto_approve: true,
            ..LoopConfig::default()
        },
    );
    queen.marks.write().await.insert("BTCUSDT".into(), Decimal::from(100));
    queen.cycle(&StubVenue, Decimal::from(10_000)).await;

    // The proposal is stored but inactive; the window has one decision.
    assert_eq!(memory.current_playbook().unwrap().version, 0);
    let v1 = memory.playbook_versions().unwrap()
        .into_iter().find(|p| p.version == 1).unwrap();
    assert!(!v1.active);
    let snap = queen.snapshot.read().await;
    assert_eq!(snap.shadow_version, 1);
    assert_eq!(snap.shadow_decisions, 1);
    assert_eq!(snap.shadow_max, 2);
    drop(snap);

    // The window survives a restart: a new loop loads it from the same memory.
    let restarted = QueenLoop::new(
        memory.clone(),
        Arc::new(NoopExec),
        Box::new(EvolvingMaker {
            cand: Mutex::new(VecDeque::new()),
            proposals: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        }),
        LoopConfig {
            agent_enabled: true,
            max_positions: 10,
            evolve_trades: 1,
            shadow_trades: 2,
            supersede_min_samples: 1,
            playbook_auto_approve: true,
            ..LoopConfig::default()
        },
    );
    let restored = restarted.shadow.lock().await;
    let restored = restored.as_ref().expect("the window survives a restart");
    assert_eq!(restored.version, 1);
    assert_eq!(restored.decisions, 1);
    drop(restored);

    queen.marks.write().await.insert("BTCUSDT".into(), Decimal::from(110));
    queen.cycle(&StubVenue, Decimal::from(10_000)).await;

    let playbook = memory.current_playbook().unwrap();
    assert!(playbook.active);
    assert_eq!(playbook.version, 1);
    assert!(playbook.body.contains("CANDIDATE"));
}
```

Use the existing `evolution_promotes_a_better_candidate` helper types (`EvolvingMaker`, `open`, `close`, `StubVenue`, `NoopExec`) from `tests/loop.rs`.

- [ ] **Step 2: Run the test to verify it fails**

Run: `cargo test --test loop a_queen_proposal_is_not_active_until_the_shadow_completes`
Expected: FAIL, the auto-approve branch activates immediately.

- [ ] **Step 3: Implement**

Delete the `if self.cfg.playbook_auto_approve { ... return; }` block (`loop.rs:2137-2173`). After `let window = evolution::ShadowWindow::new(...)`, add:

```rust
let _ = self.memory.append_journal(
    "playbook_change",
    None,
    &format!("shadow started v{version}"),
    "auto",
    None,
);
```

In `runtime.rs::auto_approve_pending_playbook`, replace the activation with a log and return:

```rust
if let Ok(Some(candidate)) = memory.latest_inactive_queen_playbook() {
    tracing::warn!(
        version = candidate.version,
        "queen playbook proposal left inactive for shadow review"
    );
}
```

In `tools.rs::playbook_write`, delete the `let active = ctx.playbook_auto_approve; if active { ... }` block; the tool only stores an inactive proposal. Change the returned JSON from `json!({ "version": version, "active": active })` to `json!({ "version": version, "active": false })` so the caller is not told a proposal is live when it is not.

Keep `playbook_auto_approve` in `Config` for compatibility but document it as "owner versions only; Queen proposals always shadow."

- [ ] **Step 4: Run the tests to verify they pass**

Run: `cargo test --test loop --test evolution`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add src/agent/loop.rs src/agent/runtime.rs src/config.rs
git commit -m "fix(agent): require a completed shadow window for Queen playbooks"
```

---

### Task 8: Immutable history, audit, owner activation, tracked export

**Files:**
- Modify: `src/db.rs:43-49` (schema + `add_column_if_missing`)
- Modify: `src/agent/memory.rs:416-438` (`save_playbook_version` + `activate_playbook`)
- Create: `src/bin/playbook.rs`
- Modify: `src/agent/mod.rs`
- Test: `tests/memory.rs`

**Interfaces:**
- Produces:
  ```rust
  #[derive(Debug)]
  pub enum PlaybookError {
      Db(rusqlite::Error),
      Immutable { version: i64 },
      Validation(Vec<String>),
  }
  pub fn save_playbook_version(&self, p: &Playbook) -> Result<(), PlaybookError>;
  pub fn activate_playbook(&self, version: i64, actor: &str, reason: &str)
      -> Result<(), PlaybookError>;
  pub struct PlaybookAudit {
      pub id: i64,
      pub version: i64,
      pub body_sha256: String,
      pub reason: String,
      pub actor: String,
      pub created: i64,
      pub active: bool,
  }
  pub fn playbook_audit(&self) -> rusqlite::Result<Vec<PlaybookAudit>>;
  ```
- Schema: `queen_playbook.body_sha256 TEXT NOT NULL DEFAULT ''`; `queen_playbook_audit(id, version, body_sha256, reason, actor, created, active)`.
- Export: `pub fn export_playbook(version: i64, body: &str, dir: &Path) -> std::io::Result<()>`; `activate_playbook` does DB work only, and the CLI/promote path calls `export_playbook` with `PLAYBOOK_EXPORT_DIR` (default `docs/playbook`).
- Hash: `sha2::Sha256` + `hex::encode` (both already in `Cargo.toml`).
- CLI: `cargo run --bin playbook -- list`, `validate <file>`, `activate <version> --reason <text>`.

- [ ] **Step 1: Write the failing tests**

In `tests/memory.rs`:

```rust
#[test]
fn a_version_body_is_immutable() {
    let m = Memory::in_memory().unwrap();
    m.save_playbook_version(&Playbook {
        version: 1, body: "a".into(), reason: "t".into(), created: 0, active: true,
    }).unwrap();
    let err = m.save_playbook_version(&Playbook {
        version: 1, body: "b".into(), reason: "t".into(), created: 0, active: true,
    }).unwrap_err();
    assert!(matches!(err, PlaybookError::Immutable { version: 1 }));
    assert_eq!(m.current_playbook().unwrap().body, "a");
}

fn valid_body() -> String {
    "## edge_thesis\nx\n## risk_model\nx\n## selection\nx\n## invalidation\nx\n## tool_preferences\nx\n".into()
}

#[test]
fn activation_writes_an_audit_row_and_exports() {
    let dir = std::env::temp_dir().join(format!("autobees-playbook-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let m = Memory::in_memory().unwrap();
    let body = valid_body();
    m.save_playbook_version(&Playbook {
        version: 1, body: body.clone(), reason: "t".into(), created: 0, active: false,
    }).unwrap();
    m.activate_playbook(1, "owner", "test").unwrap();
    assert_eq!(m.playbook_audit().unwrap().len(), 1);
    autobees::agent::memory::export_playbook(1, &body, &dir).unwrap();
    assert!(dir.join("v1.md").exists());
}
```

Do not add a test-only constructor. `activate_playbook` writes the DB only; the test calls `export_playbook` directly, and the CLI/promote path uses `PLAYBOOK_EXPORT_DIR`.

Update the callers of `save_playbook_version` for the new `PlaybookError`:
- `evolution.rs::propose_playbook_edit` becomes `Result<i64, PlaybookError>`; its `loop.rs:2128` and `tools.rs:642` callers already use `let Ok(...) = ... else` or `.map_err(|e| ToolError::new(..., e.to_string()))`, which works once `PlaybookError: Display`.
- `loop.rs:2238` and `tools.rs:649` use `let _ =` or `.map_err(...)`; log the error instead of discarding it.
- `runtime.rs:373` is removed by Task 7.

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cargo test --test memory a_version_body_is_immutable activation_writes_an_audit_row_and_exports`
Expected: FAIL, the error type and methods do not exist.

- [ ] **Step 3: Implement the schema and the store**

In `db.rs`, add `body_sha256` via `add_column_if_missing` and create `queen_playbook_audit`. In `memory.rs`:

- `PlaybookError`: `#[derive(Debug)]`, `impl std::fmt::Display`, `impl std::error::Error`, and `impl From<rusqlite::Error>`. The `.to_string()` call sites in `tools.rs` and the `?` in `evolution.rs` depend on these.
- `save_playbook_version`: read the existing row for `version`; if present and `body != existing`, return `Immutable`; otherwise upsert and set `body_sha256 = hex::encode(Sha256::digest(body.as_bytes()))`. **It does not write an audit row**; auditing is activation-specific.
- `activate_playbook`: load the version, `validate_playbook_body`, deactivate all, set `active = 1`, and write **exactly one** audit row (`actor`, `active = 1`). It does not write files.
- **Promote path:** replace the shadow promotion's `save_playbook_version(... active: true)` (`loop.rs:2238`) with `activate_playbook(window.version, "queen", "promoted by shadow A/B")` and `export_playbook(window.version, &body, &export_dir)`. Resolve `export_dir` exactly as the CLI does:

  ```rust
  let export_dir = std::env::var("PLAYBOOK_EXPORT_DIR")
      .map_or_else(|_| std::path::PathBuf::from("docs/playbook"), std::path::PathBuf::from);
  ```

  The candidate passed the validator at proposal time; if activation fails, journal the error and leave the active playbook unchanged. Keep the `Archive::write_text("playbook/vN.md")` local mirror if useful; the tracked copy is `docs/playbook/vN.md`.
- `export_playbook(version, body, dir)`: write `dir/vN.md`; the CLI and the promote path call it.
- `playbook_audit`: select the audit rows.

Update callers in `evolution.rs`, `runtime.rs`, `loop.rs`, and `tools.rs` to handle `PlaybookError` (log and continue where the old code logged).

- [ ] **Step 4: Add the CLI**

`src/bin/playbook.rs` with `std::env::args`:

```text
playbook list
playbook validate <file>
playbook activate <version> --reason <text>
```

Open the DB with the same path resolution as `main.rs` (`AUTOBEES_DB`, else `data/autobees.sqlite`); do not hardcode a second path. Read `PLAYBOOK_EXPORT_DIR` for the tracked export (default `docs/playbook`), and call `activate_playbook` then `export_playbook`.

- [ ] **Step 5: Run the tests and CLI**

Run: `cargo test --test memory --test evolution --test loop`
Expected: PASS.

Run: `cargo run --bin playbook -- list`
Expected: prints the versions.

- [ ] **Step 6: Commit**

```bash
git add src/db.rs src/agent/memory.rs src/bin/playbook.rs src/agent/mod.rs
git commit -m "feat(playbook): immutable versions, audit trail, and owner activation CLI"
```

---

### Task 9: Request-budget preflight

**Files:**
- Modify: `src/agent/runtime.rs:64-74` (`BrainMaker` fields) and `:179-191` (`pack`)
- Modify: `src/agent/brain.rs` (tool-token estimate)
- Modify: `src/config.rs` (`AGENT_REQUEST_TOKENS`)
- Test: `tests/prompt.rs`

**Interfaces:**
- Produces:
  ```rust
  pub fn pack_budget(request_tokens: usize, base_chars: usize, tool_tokens: usize) -> usize;
  ```
  `BrainMaker` gains `request_tokens: usize`; `pack` uses `pack_budget`.

- [ ] **Step 1: Write the failing test**

In `tests/prompt.rs`:

```rust
use autobees::agent::runtime::pack_budget;

#[test]
fn pack_budget_reserves_the_base_prompt_and_tools() {
    // base 4000 chars ~ 1000 tokens; 2500 tool tokens; 256 message allowance.
    assert_eq!(pack_budget(8000, 4000, 2500), 8000 - 1000 - 2500 - 256);
}

#[test]
fn pack_budget_has_a_floor() {
    assert_eq!(pack_budget(1000, 8000, 5000), 512);
}
```

- [ ] **Step 2: Run the test to verify it fails**

Run: `cargo test --test prompt pack_budget_reserves_the_base_prompt_and_tools`
Expected: FAIL.

- [ ] **Step 3: Implement**

```rust
pub fn pack_budget(request_tokens: usize, base_chars: usize, tool_tokens: usize) -> usize {
    let reserved = base_chars / 4 + tool_tokens + 256;
    request_tokens.saturating_sub(reserved).max(512)
}
```

Add `tool_tokens(&self) -> usize` to `ChatToolBrain` (sum `serde_json::to_string(tool).map_or(0, |s| s.len())` over the stored tool definitions, divided by 4).

`pack` currently has no access to the base prompt. Change its signature and body:

```rust
fn pack(&self, ctx: &ToolCtx<'_>, skip: usize) -> String {
    let base = self.system_for(ctx);
    let budget = pack_budget(
        self.request_tokens,
        base.chars().count(),
        self.brain.tool_tokens(),
    );
    self.memory
        .context_pack(None, budget, skip)
        .unwrap_or_default()
}
```

Update the four call sites in `runtime.rs`: `self.pack(0)` at lines 79, 97, 146 becomes `self.pack(ctx, 0)`; `self.pack(memos.len())` at line 114 becomes `self.pack(ctx, memos.len())`. `propose_playbook` currently takes `_ctx`; rename it to `ctx` and use `self.pack(ctx, 0)`.

Add `agent_request_tokens` to `Config` (`AGENT_REQUEST_TOKENS`, default 8000) and set `request_tokens: cfg.agent_request_tokens` in the `BrainMaker` build at `runtime.rs:529` and `request_tokens: 8000` in the `maker()` test helper at `runtime.rs:882-895`.

- [ ] **Step 4: Run the tests to verify they pass**

Run: `cargo test --test prompt --test loop`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add src/agent/runtime.rs src/agent/brain.rs src/config.rs
git commit -m "feat(agent): budget the whole request, not just the memory pack"
```

---

## Rollout (after the code lands)

1. Set `AGENT_MAX_RISK_PCT=0.01` and `AGENT_REQUEST_TOKENS=8000` in `.env`/`.env.example`.
2. Build v7 from v6: remove `"Skip names with no coin-specific news: flow absent, not neutral."`; replace the sizing/leverage paragraph with the risk-cap wording; keep the rest.
3. Validate: `cargo run --bin playbook -- validate /tmp/v7.md`.
4. Activate: `cargo run --bin playbook -- activate 7 --reason "owner: align with core rules; remove news veto"`.
5. Restart the engine; confirm `PLAYBOOK v7 (subordinate to CORE RULES):` in the first prompt.
6. After 3 fills, run `python3 scripts/measure_risk.py` and confirm risk at stop is under 1% and notional is no longer mechanically halved.

## Deferred to separate plans

- Correlation/exposure cap (replace "one correlated long at a time").
- Unify the cycle and worker spend ledgers; make `queen_workers.cost` additive.
- Retry a provider context-size error with a smaller pack (the preflight prevents it; the retry is defense in depth).
- Backtest the new sizing against the 21 closed trades before trusting it live.

## Self-review notes

- Spec coverage: goals 1–8 map to Tasks 1–9. Non-goals are explicitly deferred.
- Every step names the exact file, signature, test, command, and expected result.
- Type consistency: `RiskContext`, `PlaybookError`, `pack_budget`, `MAX_LEVERAGE` are defined once and used consistently.
- Tests are local and gitignored; commits add only `src/` (and the spec/plan already in `docs/`).
