# Agent Flow Remediation Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Close the verified defects in the Queen's decision loop — the risk cap that does not aggregate, the degradation brake that paper neutralises, the all-or-nothing validator, the duplicate exit booking, the untracked test suite, the dead ledger error type, and the lint gate that is red.

**Architecture:** Behaviour fixes land first, each behind its own test: risk (per-position cap, live-only degradation), validation (partition invalid actions instead of refusing the decision), booking (one `book_applied` used by both the cycle and the guard), ledger (return unit, refuse an exit on a flat book). The suite is tracked and the lint gate restored before any of it so every later diff is reviewable and gated. The 4,026-line `loop.rs` is split last, as a pure move verified by the unchanged suite.

**Tech Stack:** Rust 2024 (1.85), tokio, rusqlite (WAL), rust_decimal, async-trait, axum; tests in `tests/` (currently gitignored).

**Spec:** This plan's §Findings — the 2026-11-10 verification pass against HEAD `b64d318`. Prior context: `docs/ANALYSIS-2026-11-07-fill-parity.md`, `docs/IMPLEMENTATION-STATUS.md`, `docs/superpowers/plans/2026-11-10-live-loss-remediation.md`.

## Global Constraints

- `edition = "2024"`, `rust-version = "1.85"`, `unsafe_code = "warn"`, clippy `all` + `pedantic` at `warn`.
- The lint gate is `cargo clippy --all-targets -- -D warnings`; it must be clean at the end of every task.
- The test gate is `cargo test --all-targets`; baseline is **567 passed, 0 failed, 49 suites**. It must never regress.
- Money and quantity are `rust_decimal::Decimal`. Never `f64` for cash, size, price or PnL.
- Every SQL read or write that touches Queen state is mode-scoped (`WHERE mode = ?1`); paper and live never mix except the explicitly allowed `lesson` rows and the weighted paper calibration prior.
- Orders are never a model tool. Every order passes `check_decision` → `physical_validate` → `to_order`.
- New risk requires `venue_ok`; the exit guard never consults the model.
- `AGENT_*` values are parsed with `parse_or`, then validated/clamped; a nonsense value falls back to the constant.
- One Conventional Commit per task.
- The engine currently runs the live path against `demo-fapi.binance.com`. Treat every behaviour change as if it were real money: no task may loosen a gate without a test that pins the new bound.

## Findings

| ID | Finding | Task |
|---|---|---|
| F12 | `/tests/` is gitignored; 417 of 567 tests are unversioned | 1 |
| F5 | `cargo clippy --all-targets -- -D warnings` fails with 15 lints | 2 |
| F2 | Degradation brake tests a hit **count**; paper wins make it unreachable | 3 |
| F7 | `effective_risk_cap` runs 3 SQL reads per action | 3 |
| F11 | Risk cap is per **intent**; `Add` stacks past 1% on one coin | 4 |
| F1 | One invalid action refuses the whole decision, including a valid close | 5 |
| F8 | `confidence ∈ 0..=1` is enforced on `close` and `hold` | 5 |
| F6 | `apply_fill` returns a `Result` it can never fail; the error branch is dead | 6 |
| F3 | The cycle duplicates `book_exit` and attributes an exit differently | 7 |
| F9 | JSON repair paths succeed silently; no counter, no flag | 8 |
| F4 | `cycle_with` is ~1,150 lines with eight responsibilities | 9 |
| F10 | Stale unscoped `metrics:peak_equity` row | 10 (operator, no code) |

## Review Focus

- A decision mixing a valid `close` with an invalid `open` — the close must still execute (Task 5).
- A second `add` on a coin already carrying its full 1% at stop — refused (Task 4).
- A live record of 0/3 while paper wins — the cap halves (Task 3).
- A guard close and a model close of the same thesis — one trade row, the same edge class, one calibration sample; a close with no thesis is `other` on both paths (Task 7).
- An exit fill for a symbol the book no longer holds — nothing is invented, no cash moves (Task 6).

---

### Task 1: Track the test suite

**Files:**
- Modify: `.gitignore:24-25`
- Add: `tests/**` (48 files, 540 KB)
- Test: the suite itself

**Interfaces:**
- Consumes: nothing.
- Produces: `tests/` in the index, so every later task's tests are part of its diff.

- [ ] **Step 1: Confirm the suite carries no credentials**

Run: `grep -rIn "BEGIN .*PRIVATE KEY\|api_key\s*=\s*\"[A-Za-z0-9]\|secret\s*=\s*\"[A-Za-z0-9]" tests/ | head`
Expected: no output. If anything appears, stop and report it; do not commit.

- [ ] **Step 2: Remove the ignore**

Delete these two lines from `.gitignore` (they are the only occurrence):

```text
# The test suite is local: it is not tracked or pushed.
/tests/
```

Replace them with:

```text
# The integration suite is tracked: it is the only evidence the engine's
# gates work, and an untracked suite cannot be reviewed, cloned or CI-gated.
```

- [ ] **Step 3: Stage and verify the file count**

Run: `git add .gitignore tests && git ls-files tests | wc -l`
Expected: `48`.

- [ ] **Step 4: Verify the suite still runs from the index**

Run: `cargo test --all-targets 2>&1 | grep -E "^test result:" | awk -F'[ ;]' '{p+=$4; f+=$6} END {print "suites:",NR," passed:",p," failed:",f}'`
Expected: `suites: 49  passed: 567  failed: 0`.

- [ ] **Step 5: Commit**

```bash
git add .gitignore tests
git commit -m "chore(tests): track the integration suite"
```

---

### Task 2: Restore the lint gate

**Files:**
- Modify: `src/agent/tools.rs:863-905`, `src/market/indicators.rs:292-324`, `src/market/trend_cal.rs:129-145` (test modules only)
- Modify: `tests/live_executor.rs:589-603`, `tests/playbook.rs:4`, `tests/deep_model_compare_live.rs:117`, `tests/loop.rs:772`, `tests/loop.rs:3472`
- Test: the gate itself

**Interfaces:**
- Consumes: Task 1 (the `tests/` files are now in the diff).
- Produces: a green `cargo clippy --all-targets -- -D warnings` gate for every later task.

- [ ] **Step 1: Fix the three duplicated test helpers**

In each of `src/agent/tools.rs`, `src/market/indicators.rs`, `src/market/trend_cal.rs`, the `#[cfg(test)]` candle generator is:

```rust
fn walk(n: usize, vol: f64, seed: u64) -> Vec<Candle> {
```

Rename the bindings (`n` → `count`, `vol` → `volatility`) and update every use in the body. Replace each `x as i64` cast in the helper with `i64::try_from(x).unwrap_or(i64::MAX)`. Do not extract a shared helper; that is a separate refactor.

- [ ] **Step 2: Fix the four one-off lints**

| File | Lint | Change |
|---|---|---|
| `tests/live_executor.rs:589,594` | `unseparated_literal` | `1794000000000` → `1_794_000_000_000`; `1794261666817` → `1_794_261_666_817` |
| `tests/playbook.rs:4` | `format_push_string` | build the string with `let mut out = String::new(); for s in sections { out.push_str(s); }` |
| `tests/deep_model_compare_live.rs:117` | `needless_borrow` | `BinanceMarket::new(env_or(...))`, drop the `&` |
| `tests/loop.rs:3472` | `unused_async` | `async fn range_chase_cycle(` → `fn range_chase_cycle(`; drop `.await` at its call sites |
| `tests/loop.rs:772` | `drop_ref` | replace `let restored = restarted.shadow.lock().await; let restored = restored.as_ref()…; drop(restored);` with a block: `{ let guard = restarted.shadow.lock().await; let restored = guard.as_ref().expect(...); assert_eq!(…); }` so the guard drops at block end |

- [ ] **Step 3: Run the gate**

Run: `cargo clippy --all-targets -- -D warnings`
Expected: `Finished` with no `error:` lines.

- [ ] **Step 4: Run the suite**

Run: `cargo test --all-targets 2>&1 | grep -E "^test result:" | awk -F'[ ;]' '{p+=$4; f+=$6} END {print "passed:",p," failed:",f}'`
Expected: `passed: 567  failed: 0`.

- [ ] **Step 5: Commit**

```bash
git add src/agent/tools.rs src/market/indicators.rs src/market/trend_cal.rs tests/
git commit -m "chore(lint): make the full clippy gate green"
```

---

### Task 3: A losing live record halves the cap (F2, F7)

**Files:**
- Modify: `src/config.rs` (new fields near `agent_supersede_min_samples`; parse block near line 384)
- Modify: `src/agent/loop.rs` (`LoopConfig` + `Default`, `effective_risk_cap`, the execution phase)
- Modify: `src/agent/runtime.rs` (loop config mapping, near line 594)
- Test: `tests/loop.rs`

**Interfaces:**
- Consumes: `Memory::pooled_calibration() -> CalibrationPool { live_samples, live_hits, live_brier, … }`.
- Produces:
  - `Config.agent_degraded_hit_rate: f64` (`AGENT_DEGRADED_HIT_RATE`, default `0.5`, clamped `0.0..=1.0`)
  - `Config.agent_degraded_min_samples: i64` (`AGENT_DEGRADED_MIN_SAMPLES`, default `3`, clamped `>= 1`)
  - `LoopConfig.degraded_hit_rate: f64`, `LoopConfig.degraded_min_samples: i64`
  - `fn QueenLoop::effective_risk_cap(&self) -> Decimal` — unchanged signature, **own-record** inputs (paper's rows never vote in a live handle).

- [ ] **Step 1: Write the failing tests**

In `tests/loop.rs`:

```rust
fn paper_and_live(dir: &std::path::Path) -> (Arc<Memory>, Arc<Memory>) {
    let path = dir.join("memory.sqlite");
    (
        Arc::new(Memory::open_with_mode(&path, "live").unwrap().with_paper_weight(0.3)),
        Arc::new(Memory::open_with_mode(&path, "paper").unwrap()),
    )
}

fn seed(memory: &Memory, samples: &[(f64, f64)]) {
    for (said, realised) in samples {
        memory.append_calibration(*said, *realised, (said - realised).powi(2)).unwrap();
    }
}

#[tokio::test]
async fn a_losing_live_record_halves_the_cap_even_when_paper_wins() {
    let dir = tempfile::tempdir().unwrap();
    let (live, paper) = paper_and_live(dir.path());
    seed(&live, &[(0.6, 0.0), (0.5, 0.0), (0.55, 0.0), (0.5, 1.0)]); // 1 of 4
    for _ in 0..27 {
        seed(&paper, &[(0.5, 1.0)]);
    }
    let exec = Arc::new(RecordingExec {
        orders: Mutex::new(Vec::new()),
        decisions_at_call: Mutex::new(Vec::new()),
        memory: live.clone(),
        price: Decimal::from(100),
    });
    let queen = build(live.clone(), Box::new(FakeMaker(QueenDecision {
        actions: vec![open(75)], rationale: "x".into(),
    })), exec.clone(), true);
    *queen.ledger.write().await = Ledger { cash: Decimal::from(1_000), ..Default::default() };

    queen.cycle(&StubVenue, Decimal::from(1_000)).await;

    assert!(exec.orders.lock().unwrap().is_empty(), "0.75% must exceed the halved 0.5% cap");
    let vetoes = live.recent_journal_kinds(&["code_veto"], 5).unwrap();
    assert!(vetoes.iter().any(|e| e.text == "risk_too_high"), "{vetoes:?}");
}

#[tokio::test]
async fn a_winning_live_record_keeps_the_full_cap() {
    let dir = tempfile::tempdir().unwrap();
    let (live, _paper) = paper_and_live(dir.path());
    seed(&live, &[(0.6, 1.0), (0.5, 1.0), (0.55, 1.0), (0.5, 1.0)]);
    // … the identical order fixture from the test above …
    assert_eq!(exec.orders.lock().unwrap().len(), 1, "0.75% fits the full 1% cap");
}

#[tokio::test]
async fn paper_losses_cannot_halve_a_cap_with_no_live_record() {
    let dir = tempfile::tempdir().unwrap();
    let (live, paper) = paper_and_live(dir.path());
    for _ in 0..27 {
        seed(&paper, &[(0.6, 0.0)]);
    }
    // … the identical order fixture from the first test …
    assert_eq!(exec.orders.lock().unwrap().len(), 1, "no live sample, no live degradation");
}
```

- [ ] **Step 2: Delete the test that pins the old rule**

`tests/loop.rs:3668` `paper_wins_keep_the_live_risk_cap_whole` seeds a 0-for-3 live record beside 27 winning paper rows and asserts the full cap. That is exactly the behaviour this task reverses: under the new rule the live sample floor is met and the hit rate is 0.0, so the cap halves. **Delete the test and its doc comment**; `a_losing_live_record_halves_the_cap_even_when_paper_wins` replaces it.

Keep `a_zero_hit_record_halves_the_risk_cap` and `a_winning_record_keeps_the_full_risk_cap` — both still pass. Keep `paper_degradation_can_force_a_live_playbook_proposal`: evolution still reads the pooled record; only the **cap** stops listening to paper.

- [ ] **Step 3: Run them to verify they fail**

Run: `cargo test --test loop losing_live_record`
Expected: FAIL — the order is placed, because the pooled hit count is `1 live + 0.3 × 27 paper = 9.1 ≥ 0.5` and the cap never halves.

- [ ] **Step 4: Add the config**

`src/config.rs`, after `agent_supersede_min_samples`:

```rust
/// The live hit rate below which the per-trade risk cap is halved. Paper's
/// record is a prompt prior, never a risk authority: a losing live account
/// must shrink even while paper is winning.
pub agent_degraded_hit_rate: f64,
/// How many live calibration samples the degradation brake needs.
pub agent_degraded_min_samples: i64,
```

Parse with `parse_or("AGENT_DEGRADED_HIT_RATE", 0.5)?` and `parse_or("AGENT_DEGRADED_MIN_SAMPLES", 3)?`, then `clamp(0.0, 1.0)` the rate (and fall back to 0.5 when non-finite) and `.max(1)` the samples.

- [ ] **Step 5: Rewrite the cap**

`LoopConfig` gains both fields (defaults `0.5`, `3`); `runtime.rs` maps them. Replace `effective_risk_cap`:

```rust
/// The per-trade risk cap, halved while the caller's own record is degraded.
///
/// Paper is a prompt prior, never a risk authority: a live handle reads its
/// own calibration rows, never paper's. The hit test is a RATE with a sample
/// floor, not the old `effective_hits < 0.5` count: paper's wins made that
/// count unreachable, so the brake never fired on a losing live book.
fn effective_risk_cap(&self) -> Decimal {
    let pool = self.memory.pooled_calibration().unwrap_or_default();
    let hit_rate = if pool.live_samples > 0 {
        pool.live_hits as f64 / pool.live_samples as f64
    } else {
        1.0
    };
    let degraded = evolution::supersede_due(
        pool.live_brier,
        self.cfg.supersede_brier,
        pool.live_samples,
        self.cfg.supersede_min_samples,
    ) || (pool.live_samples >= self.cfg.degraded_min_samples
        && hit_rate < self.cfg.degraded_hit_rate);
    if degraded {
        self.cfg.max_risk_pct / Decimal::TWO
    } else {
        self.cfg.max_risk_pct
    }
}
```

- [ ] **Step 6: Read the cap once per cycle (F7)**

In the execution phase, hoist `let risk_cap = self.effective_risk_cap();` to just after `let equity = …`, before `for (index, planned) in decision.actions.iter().enumerate()`. Replace `max_risk_pct: self.effective_risk_cap()` inside the loop with `max_risk_pct: risk_cap`.

- [ ] **Step 7: Run the tests**

Run: `cargo test --test loop` then `cargo test --all-targets`
Expected: all three new tests pass; `a_zero_hit_record_halves_the_risk_cap` and `a_winning_record_keeps_the_full_risk_cap` still pass; the deleted test is gone.

- [ ] **Step 8: Commit**

```bash
git add src/config.rs src/agent/loop.rs src/agent/runtime.rs tests/loop.rs
git commit -m "fix(loop): the risk cap follows the live record, not paper's"
```

**Operator note:** on the current live DB (4 samples, 1 hit) this task halves the cap to 0.5% on the next boot. That is the intended effect; say so in the commit body.

---

### Task 4: The risk cap aggregates per position (F11)

**Files:**
- Modify: `src/agent/risk.rs` (`RiskContext`)
- Modify: `src/agent/validate.rs` (the Open/Add risk block; the test `ctx` fixture)
- Modify: `src/agent/loop.rs` (per-action ledger snapshot + `RiskContext` construction)
- Test: `tests/validate_physical.rs`, `tests/loop.rs`

**Interfaces:**
- Consumes: `Ledger.positions: HashMap<String, Position>` with `Position { qty, entry, stop_px, … }`.
- Produces: `RiskContext.position_risk: Option<Decimal>` — the coin's **existing** risk at its stop as a fraction of equity; `Some(0)` when the coin is not held, `None` when it is held without a stop.

- [ ] **Step 1: Write the failing unit tests**

In `tests/validate_physical.rs`:

```rust
fn held(risk_pct: Option<Decimal>) -> autobees::agent::risk::RiskContext {
    autobees::agent::risk::RiskContext { position_risk: risk_pct, ..tight_risk() }
}

#[test]
fn an_add_that_takes_the_position_past_the_cap_is_refused() {
    let mut i = intent(Action::Add, Decimal::from(10), 5.0);
    i.stop_px = Some(Decimal::from(90));
    // existing 1% + this add's 0.1% = 1.1% > 1%
    let err = physical_validate(i, &venue(), 1, 10, &StubMargin(Decimal::from(10_000)),
        &held(Some(Decimal::new(1, 2)))).unwrap_err();
    assert_eq!(err, RejectReason::RiskTooHigh);
}

#[test]
fn an_add_inside_the_cap_is_allowed() {
    let mut i = intent(Action::Add, Decimal::from(50), 5.0);
    i.stop_px = Some(Decimal::from(90));
    // existing 0.4% + this add's 0.5% = 0.9%
    assert!(physical_validate(i, &venue(), 1, 10, &StubMargin(Decimal::from(10_000)),
        &held(Some(Decimal::new(4, 3)))).is_ok());
}

#[test]
fn an_add_to_an_unprotected_position_is_refused() {
    let mut i = intent(Action::Add, Decimal::from(10), 5.0);
    i.stop_px = Some(Decimal::from(90));
    let err = physical_validate(i, &venue(), 1, 10, &StubMargin(Decimal::from(10_000)),
        &held(None)).unwrap_err();
    assert_eq!(err, RejectReason::MissingStop);
}

#[test]
fn a_flat_coin_adds_no_existing_risk() {
    let mut i = intent(Action::Open, Decimal::from(100), 5.0);
    i.stop_px = Some(Decimal::from(90)); // 10 USD = exactly 1% of 1000
    assert!(physical_validate(i, &venue(), 0, 10, &StubMargin(Decimal::from(1000)),
        &held(Some(Decimal::ZERO))).is_ok());
}
```

- [ ] **Step 2: Run to verify they fail**

Run: `cargo test --test validate_physical an_add_that_takes`
Expected: FAIL — no field `position_risk`.

- [ ] **Step 3: Add the field and the check**

`risk.rs`:

```rust
/// The coin's existing risk at its resting stop, as a fraction of equity.
/// `Some(0)` for a coin not held; `None` when held without a stop, which
/// refuses new risk on it rather than treating unknown loss as zero.
pub position_risk: Option<Decimal>,
```

`validate.rs`, replacing the existing cap comparison:

```rust
let existing = risk.position_risk.ok_or(RejectReason::MissingStop)?;
if risk.equity > Decimal::ZERO
    && existing + risk_usd / risk.equity > risk.max_risk_pct
{
    return Err(RejectReason::RiskTooHigh);
}
```

Update the `ctx()` fixture in `src/agent/validate.rs` and `risk()` in `tests/validate_physical.rs` with `position_risk: Some(Decimal::ZERO)`.

- [ ] **Step 4: Compute it in the cycle**

In `loop.rs`, extend the per-action ledger snapshot (where `open_count, sizes, sides, qtys` are built):

```rust
let risks: HashMap<String, Option<Decimal>> = ledger
    .positions
    .iter()
    .map(|(symbol, pos)| {
        let mark = marks.get(symbol).copied().unwrap_or(pos.entry);
        let risk = if equity > Decimal::ZERO {
            pos.stop_px.map(|stop| pos.qty.abs() * (mark - stop).abs() / equity)
        } else {
            Some(Decimal::ZERO)
        };
        (symbol.clone(), risk)
    })
    .collect();
```

and in `RiskContext`:

```rust
position_risk: match intent.coin.as_ref().and_then(|coin| risks.get(coin)) {
    Some(risk) => *risk,
    None => Some(Decimal::ZERO),
},
```

- [ ] **Step 5: Write the end-to-end test**

`tests/loop.rs`:

```rust
#[tokio::test]
async fn a_second_add_cannot_exceed_one_percent_on_one_coin() {
    // open 60 notional at mark 100, stop 90 -> 6 USD risk = 0.6% of 1000.
    // The add of 60 at the same stop is another 0.6%: 1.2% must be refused.
    let mut add = open(60);
    add.action = Action::Add;
    let memory = Arc::new(Memory::in_memory().unwrap());
    let exec = Arc::new(RecordingExec { orders: Mutex::new(Vec::new()),
        decisions_at_call: Mutex::new(Vec::new()), memory: memory.clone(),
        price: Decimal::from(100) });
    let queen = build(memory.clone(), Box::new(FakeMaker(QueenDecision {
        actions: vec![open(60), add], rationale: "stack".into() })), exec.clone(), true);
    *queen.ledger.write().await = Ledger { cash: Decimal::from(1_000), ..Default::default() };

    queen.cycle(&StubVenue, Decimal::from(1_000)).await;

    assert_eq!(exec.orders.lock().unwrap().len(), 1, "only the open may land");
}
```

- [ ] **Step 6: Run the tests**

Run: `cargo test --test validate_physical` then `cargo test --test loop a_second_add`
Expected: PASS. Then `cargo test --all-targets` — the 75-notional fixture tests are on flat coins and must be unaffected.

- [ ] **Step 7: Commit**

```bash
git add src/agent/risk.rs src/agent/validate.rs src/agent/loop.rs tests/validate_physical.rs tests/loop.rs
git commit -m "fix(risk): cap the position, not the intent"
```

---

### Task 5: An invalid action does not hold a valid exit (F1, F8)

**Files:**
- Modify: `src/agent/validate.rs` (`check_decision` → `check_action` + `partition_invalid`; confidence rule)
- Modify: `src/agent/loop.rs` (the schema block in `cycle_with`)
- Test: `tests/validate.rs`, `tests/loop.rs`

**Interfaces:**
- Consumes: `partition_actions`, `RejectReason`.
- Produces:
  - `pub fn partition_invalid(decision: &QueenDecision) -> (Vec<QueenIntent>, Vec<String>)`
  - `pub fn check_decision(decision: &QueenDecision) -> Result<(), Vec<String>>` — kept, now implemented over `partition_invalid`.

- [ ] **Step 1: Write the failing tests**

`tests/validate.rs`:

```rust
#[test]
fn a_valid_close_survives_an_invalid_open() {
    let raw = json!({ "actions": [
        { "action": "close", "coin": "BTCUSDT", "confidence": 0.5 },
        { "action": "open", "coin": "ETHUSDT", "side": "long",
          "size_usd": "100", "leverage": 5, "confidence": 0.5 }
    ], "rationale": "x" });

    let decision = schema_validate(raw).expect("the close must survive");
    assert_eq!(decision.actions.len(), 1);
    assert_eq!(decision.actions[0].action, Action::Close);
    assert_eq!(decision.actions[0].coin.as_deref(), Some("BTCUSDT"));
}

#[test]
fn a_close_with_confidence_above_one_is_not_refused() {
    let raw = json!({ "actions": [
        { "action": "close", "coin": "BTCUSDT", "confidence": 1.4 }
    ], "rationale": "x" });
    assert!(schema_validate(raw).is_ok(), "a close does not use confidence");
}

#[test]
fn an_open_with_confidence_above_one_is_refused() {
    let raw = json!({ "actions": [
        { "action": "open", "coin": "BTCUSDT", "side": "long",
          "size_usd": "100", "stop_px": "90", "leverage": 5, "confidence": 1.4 }
    ], "rationale": "x" });
    let err = schema_validate(raw).unwrap_err();
    assert!(err.iter().any(|r| r.contains("confidence")));
}
```

`tests/loop.rs`:

```rust
#[tokio::test]
async fn an_invalid_open_does_not_block_a_risk_reducing_close() {
    let mut bad = open(100);
    bad.coin = Some("ETHUSDT".into());
    bad.stop_px = None; // invalid new risk
    let memory = Arc::new(Memory::in_memory().unwrap());
    memory.upsert_thesis(&Thesis { id: 0, coin: "BTCUSDT".into(), side: "long".into(),
        thesis: "t".into(), invalidation: "i".into(), edge_class: "trend".into(),
        created: 0, closed: false, confidence: 0.6 }).unwrap();
    let exec = Arc::new(RecordingExec { orders: Mutex::new(Vec::new()),
        decisions_at_call: Mutex::new(Vec::new()), memory: memory.clone(),
        price: Decimal::from(100) });
    let queen = build(memory.clone(), Box::new(FakeMaker(QueenDecision {
        actions: vec![close(1), bad], rationale: "reduce".into() })), exec.clone(), true);
    *queen.ledger.write().await = Ledger {
        cash: Decimal::from(1_000), margin_used: Decimal::ZERO,
        positions: HashMap::from([("BTCUSDT".into(),
            position("BTCUSDT", Decimal::ONE, Decimal::from(100), Some(Decimal::from(90))))]),
    };

    queen.cycle(&StubVenue, Decimal::from(1_000)).await;

    let orders = exec.orders.lock().unwrap();
    assert_eq!(orders.len(), 1, "the close must be the order that lands");
    assert!(orders[0].reduce_only);
}
```

- [ ] **Step 2: Run to verify they fail**

Run: `cargo test --test validate a_valid_close_survives`
Expected: FAIL — `schema_validate` returns `Err` (the open has no `stop_px`).

- [ ] **Step 3: Partition instead of refusing**

`validate.rs`:

```rust
/// One action's schema reasons. `confidence` is a calibration input, so the
/// 0..=1 range binds only where it is recorded: new risk. A close or a hold
/// with an out-of-range confidence is a model wart, not a reason to lose a
/// risk-reducing action.
fn check_action(index: usize, intent: &QueenIntent) -> Vec<String> { … }

pub fn partition_invalid(decision: &QueenDecision) -> (Vec<QueenIntent>, Vec<String>) {
    let mut kept = Vec::new();
    let mut dropped = Vec::new();
    for (index, intent) in decision.actions.iter().enumerate() {
        let reasons = check_action(index, intent);
        if reasons.is_empty() { kept.push(intent.clone()); } else { dropped.extend(reasons); }
    }
    (kept, dropped)
}

pub fn check_decision(decision: &QueenDecision) -> Result<(), Vec<String>> {
    let (_, dropped) = partition_invalid(decision);
    if dropped.is_empty() { Ok(()) } else { Err(dropped) }
}
```

`schema_validate` runs `partition_actions` then `partition_invalid` and refuses only when `kept.is_empty() && !dropped.is_empty()`.

- [ ] **Step 4: Use the survivor list in the cycle**

Replace the `check_decision` block in `cycle_with`:

```rust
let (valid, invalid) = partition_invalid(&decision);
if !invalid.is_empty() {
    let text = invalid.join("; ");
    self.memory.append_journal("hold", None, &text, "", None);
    if let Some(archive) = &self.archive {
        archive.append_daily("rejections", &serde_json::json!({ "kind": "schema", "reasons": invalid }));
    }
}
decision.actions = valid;
if decision.actions.is_empty() && !invalid.is_empty() {
    // The existing refused-decision body, unchanged: publish the reasons on
    // `thought`, set `last_thought`, refresh the snapshot, archive equity and
    // metrics, and return `QueenDecision::hold(text)`.
}
```

- [ ] **Step 5: Run the tests**

Run: `cargo test --test validate` then `cargo test --test loop an_invalid_open`
Expected: PASS, and the existing `unknown action` tests still pass.

- [ ] **Step 6: Commit**

```bash
git add src/agent/validate.rs src/agent/loop.rs tests/validate.rs tests/loop.rs
git commit -m "fix(validate): drop an invalid action, keep a valid exit"
```

---

### Task 6: The ledger stops promising an error it cannot raise (F6)

**Files:**
- Modify: `src/ledger.rs` (`LedgerError`, `apply_fill`)
- Modify: `src/agent/loop.rs` (`book_exit`, `flatten_all`)
- Modify: `src/agent/evolution.rs:194`
- Test: `tests/ledger.rs`, `tests/loop.rs`

**Interfaces:**
- Consumes: nothing.
- Produces: `Ledger::apply_fill(&mut self, fill: &Fill)` returning `()`; `book_exit` refuses an exit fill on a flat book.

- [ ] **Step 1: Write the failing test**

`tests/loop.rs`:

```rust
#[tokio::test]
async fn a_close_on_a_flat_book_invents_nothing() {
    let memory = Arc::new(Memory::in_memory().unwrap());
    let exec = Arc::new(RecordingExec { orders: Mutex::new(Vec::new()),
        decisions_at_call: Mutex::new(Vec::new()), memory: memory.clone(),
        price: Decimal::from(100) });
    let queen = build(memory.clone(), Box::new(FakeMaker(QueenDecision::hold("x"))), exec, true);
    *queen.ledger.write().await = Ledger { cash: Decimal::from(1_000), ..Default::default() };

    let pnl = queen.book_exit(&Fill { symbol: "BTCUSDT".into(), side: Side::Short,
        qty: Decimal::ONE, price: Decimal::from(100), fee: Decimal::ZERO,
        leverage: 1.0 }, "test").await;

    assert_eq!(pnl, Decimal::ZERO);
    assert!(queen.ledger.read().await.positions.is_empty());
    assert_eq!(queen.ledger.read().await.cash, Decimal::from(1_000));
}
```

- [ ] **Step 2: Run it to verify it fails**

Run: `cargo test --test loop a_close_on_a_flat_book`
Expected: FAIL — `apply_fill` inserts a short position, cash is unchanged but the book is not empty.

- [ ] **Step 3: Make the type honest**

`ledger.rs`:

```rust
// Delete `LedgerError`, its `thiserror` import, and the
// `#[allow(clippy::unnecessary_wraps)]` on `apply_fill` (it was there only
// because the Result could never be Err). The ledger is an accounting
// primitive: a fill that crosses zero flips the position on purpose
// (`a_flip_rebases_the_entry_price`), so it cannot know an exit from an
// entry. The reduce-only invariant belongs to the callers.
pub fn apply_fill(&mut self, fill: &Fill) { … }
```

`book_exit` gains the guard the old error branch pretended to provide:

```rust
if !self.ledger.read().await.positions.contains_key(&fill.symbol) {
    tracing::warn!(symbol = %fill.symbol, origin, "exit fill for a symbol the book does not hold");
    return Decimal::ZERO;
}
let cash_before = self.ledger.read().await.cash;
self.ledger.write().await.apply_fill(fill);
```

Update every call site, which now becomes unconditional:

- `flatten_all`: `if self.ledger.write().await.apply_fill(&fill).is_ok()` → apply, then journal.
- the cycle's execution phase: `let applied = { … apply_fill … set_protection … };` → call `apply_fill` inside the write lock and follow it with the `set_protection` call; delete every `applied.is_ok()` condition (the fill always applies) at the **six** sites that read it (the `set_protection` guard, the `remaining += released` guard, the paper-snapshot guard, the protection-sync guard, the reduction-booking guard, and the `"fill applied to the ledger"` debug line's `applied`/`error` fields), keeping the bodies and leaving the debug line without those two fields.
- `evolution.rs:194`: `let _ = ledger.apply_fill(…)` → `ledger.apply_fill(…)`.
- `tests/ledger.rs`: drop `.unwrap()` from all seven `apply_fill` calls.

The cycle's inline booking block is left in place until Task 7; only its `is_ok()` plumbing changes here.

- [ ] **Step 4: Run the tests**

Run: `cargo test --test ledger` then `cargo test --all-targets`
Expected: PASS. No test asserted the error variants; the flip tests are unchanged.

- [ ] **Step 5: Commit**

```bash
git add src/ledger.rs src/agent/loop.rs src/agent/evolution.rs tests/ledger.rs tests/loop.rs
git commit -m "refactor(ledger): apply_fill is infallible; the exit guard owns the invariant"
```

---

### Task 7: One booking path for every exit (F3)

**Files:**
- Modify: `src/agent/loop.rs` (`book_exit` → `book_applied`; the cycle's reduction block; `exit_score`)
- Test: `tests/loop.rs`

**Interfaces:**
- Consumes: `Memory::{record_trade, record_partial_trade, append_calibration, open_thesis_by_coin, close_thesis}`, `metrics::brier`.
- Produces:
  - `pub async fn QueenLoop::book_exit(&self, fill: &Fill, origin: &str) -> Decimal`
  - `async fn QueenLoop::book_applied(&self, fill: &Fill, cash_before: Decimal, origin: &str) -> Decimal`
  - `fn thesis_edge(thesis: Option<&Thesis>) -> (EdgeClass, Option<f64>)`

- [ ] **Step 1: Write the failing test**

`tests/loop.rs`:

```rust
#[tokio::test]
async fn a_close_without_a_thesis_is_attributed_to_other() {
    // A thesis-bearing close already agrees on both paths
    // (`tests/loop.rs:480 an_close_is_attributed_and_scored_at_entry`). The
    // arm that differs is this one: with no thesis the cycle booked the exit
    // intent's declared class, the guard booked "other". Both must say other.
    let memory = Arc::new(Memory::in_memory().unwrap());
    let mut exit = close(1);
    exit.edge_class = EdgeClass::MeanReversion;
    let exec = Arc::new(RecordingExec { orders: Mutex::new(Vec::new()),
        decisions_at_call: Mutex::new(Vec::new()), memory: memory.clone(),
        price: Decimal::from(100) });
    let queen = build(memory.clone(), Box::new(FakeMaker(QueenDecision {
        actions: vec![exit], rationale: "close".into() })), exec, true);
    *queen.ledger.write().await = Ledger {
        cash: Decimal::from(1_000), margin_used: Decimal::ZERO,
        positions: HashMap::from([("BTCUSDT".into(),
            position("BTCUSDT", Decimal::ONE, Decimal::from(100), Some(Decimal::from(90))))]),
    };

    queen.cycle(&StubVenue, Decimal::from(1_000)).await;

    let trades = memory.closed_trades(5).unwrap();
    assert_eq!(trades.len(), 1);
    assert_eq!(
        trades[0].edge_class,
        EdgeClass::Other,
        "no thesis, no declared edge"
    );
}
```

- [ ] **Step 2: Run it to verify it fails**

Run: `cargo test --test loop a_close_without_a_thesis`
Expected: FAIL — the cycle books `mean-reversion` for a close with no thesis. Do **not** rewrite `an_close_is_attributed_and_scored_at_entry`; it passes today and is the regression guard for the thesis-bearing case.

- [ ] **Step 3: Split the booking**

`book_exit` becomes the wrapper (pre-check → apply → `book_applied`). `book_applied` re-reads the open thesis after the fill (it is unchanged until `close_thesis` runs) and holds the current body from the `cash_after` line onward. Delete `exit_score`; add:

```rust
/// Attribution follows the entry thesis. A close with no thesis is `other`:
/// the exit intent's declared class describes the exit, not the edge that
/// was scored.
fn thesis_edge(thesis: Option<&Thesis>) -> (EdgeClass, Option<f64>) { … }
```

Update the two `exit_score` tests to `thesis_edge`, and change the no-thesis expectation to `EdgeClass::Other`.

- [ ] **Step 4: Replace the cycle's inline block**

In the execution phase, after the fill is applied:

```rust
if matches!(clamped.action, Action::Close | Action::Trim) {
    self.book_applied(&fill, cash_before, "queen").await;
}
```

Delete the whole inline block: thesis lookup, `exit_score`, calibration, `record_trade`/`record_partial_trade`, the thesis-close archive, `close_thesis`. Keep the `released` margin credit, the `remaining` arithmetic, the thesis **open** upsert, and the `theses` action archive row.

The inline `fills` archive row (`loop.rs:2077`) sits **outside** the reduction branch and is the only archive source for an `Open`/`Add` fill. Split it: keep it for `Open | Add`, delete it for `Close | Trim` — `book_applied` writes the exit-shaped row (with `"exit": origin`) for those, and keeping both would double-book every exit.

- [ ] **Step 5: Run the tests**

Run: `cargo test --test loop` then `cargo test --all-targets`
Expected: PASS; the guard tests (`book_exit_books_a_guard_close_once`, `guard_tick_closes_breached_before_cycle`) still pass.

- [ ] **Step 6: Commit**

```bash
git add src/agent/loop.rs tests/loop.rs
git commit -m "refactor(loop): the cycle books an exit through the guard's path"
```

---

### Task 8: A repaired decision is visible (F9)

**Files:**
- Modify: `src/agent/brain.rs` (`parse_decision`, its two callers)
- Test: `src/agent/brain.rs` (new `#[cfg(test)] mod tests`)

**Interfaces:**
- Consumes: `rebuild_decision_json`, `repair_decision_json`, `extract_json`, `parse_candidate`.
- Produces: `fn parse_decision(content: &str) -> Option<(QueenDecision, bool)>` — the bool is true when the accepted form came from a repair path.

- [ ] **Step 1: Write the failing test**

At the bottom of `src/agent/brain.rs`:

```rust
#[cfg(test)]
mod tests {
    use super::parse_decision;

    /// The same malformed shape `tests/brain.rs::repairs_extra_actions_bracket`
    /// already proves the brain recovers from. Reused verbatim so this test
    /// pins the flag, not the repair.
    #[test]
    fn an_extra_actions_bracket_is_repaired_and_reported() {
        let raw = r#"{"actions":[{"action":"hold","coin":"BTCUSDT","take_profit_px":"110","evidence":["x"]]}],"rationale":"hold"}"#;
        let (decision, repaired) = parse_decision(raw).expect("the extra bracket is repairable");
        assert_eq!(decision.actions.len(), 1);
        assert_eq!(decision.rationale, "hold");
        assert!(repaired, "a repaired parse must say so");
    }

    #[test]
    fn a_clean_decision_is_not_reported_as_repaired() {
        let raw = r#"{"actions":[],"rationale":"no edge"}"#;
        let (decision, repaired) = parse_decision(raw).expect("clean");
        assert!(decision.actions.is_empty());
        assert!(!repaired);
    }
}
```

- [ ] **Step 2: Run to verify they fail**

Run: `cargo test --lib brain::tests`
Expected: FAIL — `parse_decision` returns `Option<QueenDecision>`, not a tuple.

- [ ] **Step 3: Return the flag**

`parse_decision` returns `Some((decision, false))` on the clean path and `Some((decision, true))` **only** when the accepted form came from `rebuild_decision_json` or `repair_decision_json`. The `missing_rationale` case that ends at `.or(parsed)` returns the original candidate, which no repair produced: report `false` there. Both callers (the step loop at ~line 655 and `repair_decision` at ~line 732) destructure, and the step loop traces:

```rust
tracing::warn!(
    target: BRAIN_LOG_TARGET,
    model = %session.model,
    step,
    "decision json repaired before it could be read"
);
```

- [ ] **Step 4: Run the tests**

Run: `cargo test --lib brain::tests` then `cargo test --all-targets`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add src/agent/brain.rs
git commit -m "feat(brain): a repaired decision says so"
```

---

### Task 9: Split the cycle (F4)

**Files:**
- Create: `src/agent/booking.rs` (`impl QueenLoop { book_exit, book_applied }`, `thesis_edge`)
- Create: `src/agent/execute.rs` (`impl QueenLoop { execute_actions }`, `struct ExecEnv`, `LedgerVenue`, `FixedMargin`)
- Modify: `src/agent/mod.rs` (two `pub mod` lines)
- Modify: `src/agent/loop.rs` (remove the moved code; `cycle_with` calls `execute_actions`; mark helpers `pub(crate)`)
- Test: the existing suite

**Interfaces:**
- Consumes: Tasks 6 and 7 (the booking API is final before the move).
- Produces:
  - `pub(crate) struct ExecEnv<'a> { venue: &'a dyn VenueView, margin: Decimal, margin_at_start: Decimal, marks: HashMap<String, Decimal>, memos: &'a [WorkerMemo], round: u64, decision_id: Option<i64> }`
  - `pub(crate) async fn QueenLoop::execute_actions(&self, decision: &QueenDecision, env: ExecEnv<'_>)`

- [ ] **Step 1: Record the baseline**

Run: `wc -l src/agent/loop.rs && cargo test --all-targets 2>&1 | grep -c "^test result: ok"`
Expected: `4026`-ish and `49`. Note both numbers in the commit body.

- [ ] **Step 2: Move booking**

Cut `book_exit`, `book_applied` and `thesis_edge` out of `loop.rs` into `booking.rs` verbatim. Add `pub mod booking;` to `src/agent/mod.rs`. Fields are already `pub`; only the methods need `pub(crate)` except `book_exit`, which stays `pub` (tests call it).

- [ ] **Step 3: Move execution**

Cut the body of the `{ let _exec = self.exec_lock.lock().await; … }` block into `execute_actions`, taking `ExecEnv` for the values it closed over. The body also reads `memos` (`sizing::evidence_report(&coin, &memos)` at ~1582 and `sizing::chase_into_range(&coin, &memos, …)` at ~1646), so `ExecEnv.memos` carries the cycle's `&memos` slice; with a slice the calls drop the extra borrow (`&coin, env.memos`). Move `LedgerVenue` and `FixedMargin` with it. Add `pub mod execute;`.

Mark the `QueenLoop` methods the moved code calls `pub(crate)`: `sync_venue_protection`, `record_code_veto`, `recover_close`, `effective_risk_cap`, `book_applied`. Mark the free functions `to_order`, `client_order_id` and `floor_to` `pub(crate)` and import them from `crate::agent::r#loop` (note the raw identifier) — their unit test and its `TestVenue` stay in `loop.rs`.

- [ ] **Step 4: Call it from the cycle**

In `cycle_with`, replace the block with:

```rust
{
    let _exec = self.exec_lock.lock().await;
    let marks = self.marks.read().await.clone();
    self.execute_actions(&decision, ExecEnv {
        venue, margin, margin_at_start, marks, memos: &memos, round, decision_id,
    }).await;
}
```

`execute_actions` re-reads `margin_now` and `equity` from the ledger under the lock exactly as the current body does, so the two numbers cannot disagree with the book they are applied to.

- [ ] **Step 5: Verify no behaviour changed**

Run: `cargo test --all-targets` → 567 passed, 49 suites.
Run: `cargo clippy --all-targets -- -D warnings` → clean.
Run: `wc -l src/agent/loop.rs` → about 3,100 (4,026 minus the ~960 moved lines); anything above 3,200 means a block was not moved.

- [ ] **Step 6: Commit**

```bash
git add src/agent/booking.rs src/agent/execute.rs src/agent/mod.rs src/agent/loop.rs
git commit -m "refactor(loop): move booking and execution out of the cycle"
```

**Constraint:** this task adds no logic, changes no constant, and reorders no statement. If the diff contains anything but moves, visibility changes and the `ExecEnv` plumbing, it is wrong.

---

### Task 10: Record the new state (docs; F10 operator note)

**Files:**
- Modify: `docs/IMPLEMENTATION-STATUS.md`

**Interfaces:**
- Consumes: Tasks 1–9.
- Produces: a status entry an operator can read before booting.

- [ ] **Step 1: Update the status document**

Add a section `## Agent flow remediation (2026-11-10)` recording, one line each:

- the suite is tracked; `cargo test --all-targets` = 567 / 49 suites (the 341/341 figure already in this document is stale).
- the lint gate command and its result.
- risk is now capped **per position** (`RiskContext.position_risk`); an `Add` cannot take a coin past `AGENT_MAX_RISK_PCT`.
- degradation is judged on the **caller's own record**, with paper excluded from the cap: `AGENT_DEGRADED_HIT_RATE` (0.5) over `AGENT_DEGRADED_MIN_SAMPLES` (3). This deliberately reverses the 2026-11-10 pooled-prior decision for the **cap only** — evolution still reads the pooled record, and the prompt still shows it. The current live record (4 samples, 1 hit) halves the cap to 0.5% on the next boot.
- the decision validator drops an invalid action instead of holding the decision; a valid close survives a malformed open.
- attribution follows the entry thesis; a close with no thesis is `other`, on every path.
- `MODE=live` is still `demo-fapi.binance.com`; none of the above has been exercised against a funded venue.

- [ ] **Step 2: Operator data note (not automated)**

Record, but do not run, the cleanup for the stale unscoped high-water mark:

```sql
DELETE FROM meta WHERE key = 'metrics:peak_equity';
```

It is a leftover row with no writer; the mode-scoped keys are authoritative.

- [ ] **Step 3: Commit**

```bash
git add docs/IMPLEMENTATION-STATUS.md
git commit -m "docs(status): record the agent flow remediation"
```

---

## Deferred (needs its own spec)

- **Account-wide risk cap.** Per-position is now bounded, but 10 positions × 1% = 10% of equity can still be at risk at once. A book-level cap (`AGENT_MAX_BOOK_RISK_PCT`) is an owner number, not a bug fix.
- **`Open` on a held coin.** `physical_validate` refuses the opposite side but allows a same-side `Open` to act as an `Add`. It is now risk-capped, but the action vocabulary should say what it means.
- **Exit policy and correlation cap.** Unchanged from `2026-11-10-live-loss-remediation.md`.
