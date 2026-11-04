# Add-Position-Cap Bypass Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Close the route around `AGENT_MAX_POSITIONS` where an `add` intent on a coin the venue does not hold is sized like an entry, passes `physical_validate`, and creates a new position without ever reaching the `position_cap` check.

**Architecture:** The rule belongs in `physical_validate`, the single gate every executed intent passes before `to_order`: an `Add` requires `venue.position_qty(coin) > 0`. It returns a new `RejectReason::AddWithoutPosition` (code `add_without_position`) rather than reusing `NoPosition`, because `loop.rs` treats `NoPosition` as a stale exit and would journal a refused add as "exit skipped" instead of recording a code veto. The rule is additive: `Add` to a held same-side coin stays legal even at the cap, since it does not increase the position count. The shadow replay in `evolution.rs` learns the same rule so a candidate playbook is not scored on trades live would never place.

**Tech Stack:** Rust 2024 (`rust_decimal`, `async-trait`, `tokio`), integration tests in `tests/*.rs`, `cargo test`, `cargo clippy --all-targets`.

**Spec:** `docs/2026-10-18-autonomous-agent-design.md` — §10 "Position count is operational, not editorial" (line 272) and §11 "Position ceiling" (line 378).

## Global Constraints

- No new environment variable. `AGENT_MAX_POSITIONS` keeps its meaning: a count of open positions, not a count of actions. Default stays 10.
- `RejectReason` has no message renderer beyond `code()`; the new variant needs an enum arm and a `code()` arm only. Run `grep -rn "RejectReason::" src/ tests/ | grep -v "src/agent/validate.rs"` and confirm no exhaustive `match` elsewhere needs an arm.
- Do not reuse `RejectReason::NoPosition`. `src/agent/loop.rs:1554` routes that variant to the stale-exit journal and suppresses the veto — wrong for a malformed entry.
- No behavior change for `open`, `trim`, `close`, or `hold`. `open` at the cap must still return `position_cap`.
- An `add` to an existing same-side position must remain allowed, including when `open_count == max_positions`.
- `edition = "2024"`, `rust-version = "1.85"`; `clippy::all` and `clippy::pedantic` are warnings and new code must be clean under `cargo clippy --all-targets`.
- Commits are conventional and scoped to one task: `fix(agent): ...`, `fix(evolution): ...`.
- After each task: the named suites green, then `cargo test` before that task's commit.
- Line numbers are indicative. Locate by the named function; the tree shifts under you.

## Review Focus

1. **An `add` on an unheld coin below the cap** — it must be refused too. The rule is about the action, not the count; only checking at the cap would leave malformed entries creating position 2, 3, … Pinned by Task 1 (`an_add_on_an_unheld_coin_is_refused` with `open_count = 0`).
2. **An `add` on a held coin at the cap** — must stay allowed. A count-based check on `Add` would over-block a legitimate increase that adds no position. Pinned by Task 1 (`an_add_at_the_position_cap_on_a_held_coin_is_allowed`).
3. **A refused `add` routed to the stale-exit path** — the new refusal must record a `code_veto`, not journal "exit skipped: position already closed". Pinned by Task 1's loop test (`an_add_on_an_unheld_coin_cannot_exceed_the_position_cap`) and by the distinct variant.
4. **Ten positions plus an `add` on an eleventh coin** — no order may reach the executor and the book must stay at ten. Pinned by the same Task 1 loop test.
5. **A shadow window whose candidate emits `add` on an unheld coin** — the replay must not count a trade the live path refuses, or promotion is decided on a book live cannot hold. Pinned by Task 2 (`shadow_replay_refuses_an_add_with_no_position`), with `shadow_replay_counts_an_add_to_a_held_position` guarding the allowed case.
6. **An opposing-side `add` on a held coin** — still `OpposingSide`, unchanged. Covered by the existing `an_opposing_open_on_a_held_coin_is_refused`; do not weaken it.

---

### Task 1: Refuse an `add` with no position to add to

**Files:**
- Modify: `src/agent/validate.rs:115-146` (`RejectReason` enum and `code()`)
- Modify: `src/agent/validate.rs:176-192` (the `Open | Add` branch of `physical_validate`)
- Modify: `tests/loop.rs:322-327` (helper area, next to `open_coin`)
- Test: `tests/validate_physical.rs`
- Test: `tests/loop.rs`
- Modify: `docs/2026-10-18-autonomous-agent-design.md:378` (§11 testing bullet)

**Interfaces:**
- Consumes: `VenueView::position_qty(&str) -> Decimal`, `RejectReason`, `physical_validate(intent, venue, open_count, max_positions, margin)`; `QueenLoop::cycle(&dyn VenueView, Decimal)`, `RecordingExec`, `Memory::recent_journal`.
- Produces: `RejectReason::AddWithoutPosition`, `code() == "add_without_position"`. `physical_validate` returns it for `Action::Add` when `venue.position_qty(&coin) <= Decimal::ZERO`, before the notional, leverage, and margin checks. The function signature is unchanged. Adds the test helper `fn add_coin(coin: &str, size: i64) -> QueenIntent`.

- [ ] **Step 1: Write the failing unit tests**

Append to `tests/validate_physical.rs`:

```rust
/// `add` means "increase a position that exists". On a coin the venue does
/// not hold it is a malformed entry that would open new exposure while the
/// position cap, which counts only `open`, never saw it.
#[test]
fn an_add_on_an_unheld_coin_is_refused() {
    let err = physical_validate(
        intent(Action::Add, Decimal::from(100), 5.0),
        &StubVenue {
            position: Decimal::ZERO,
            ..venue()
        },
        0,
        10,
        &StubMargin(Decimal::from(1000)),
    )
    .expect_err("an add with nothing to add to must be refused");
    assert_eq!(err, RejectReason::AddWithoutPosition);
    assert_eq!(err.code(), "add_without_position");
}

/// The position cap counts positions. An add to a position that already
/// exists does not increase the count, so it stays available at the cap.
#[test]
fn an_add_at_the_position_cap_on_a_held_coin_is_allowed() {
    let err = physical_validate(
        intent(Action::Add, Decimal::from(100), 5.0),
        &venue(),
        10,
        10,
        &StubMargin(Decimal::from(10_000)),
    );
    assert!(
        err.is_ok(),
        "an add to an existing position does not need a free slot"
    );
}
```

- [ ] **Step 2: Add the intent helper and write the failing loop test**

Next to `open_coin` in `tests/loop.rs`:

```rust
fn add_coin(coin: &str, size: i64) -> QueenIntent {
    QueenIntent {
        action: Action::Add,
        coin: Some(coin.into()),
        ..open(size)
    }
}
```

Append to `tests/loop.rs`:

```rust
/// The position cap counts `open`, so the code used to size an `add` on an
/// unheld coin like an entry and insert an eleventh position. The add has
/// nothing to add to; it must be refused and recorded as a code veto.
#[tokio::test]
async fn an_add_on_an_unheld_coin_cannot_exceed_the_position_cap() {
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
            actions: vec![add_coin("ETHUSDT", 50)],
            rationale: "add".into(),
        })),
        exec.clone(),
        true,
    );
    queen
        .marks
        .write()
        .await
        .insert("ETHUSDT".into(), Decimal::from(100));
    {
        let mut ledger = queen.ledger.write().await;
        for i in 0..10 {
            let coin = format!("C{i}USDT");
            ledger.positions.insert(
                coin.clone(),
                position(&coin, Decimal::ONE, Decimal::from(100), None),
            );
        }
    }

    // The caller reports funded margin. `cycle` measures what the guard did
    // during the turn as a delta from this reading, so a lone add needs a
    // funded starting figure or it would be refused for insufficient margin
    // before the rule under test is reached.
    queen.cycle(&StubVenue, Decimal::from(1_000)).await;

    assert!(
        exec.orders.lock().unwrap().is_empty(),
        "an add with nothing to add to must not reach the executor"
    );
    let ledger = queen.ledger.read().await;
    assert!(!ledger.positions.contains_key("ETHUSDT"));
    assert_eq!(
        ledger.positions.len(),
        10,
        "the position cap is still ten after the refused add"
    );
    drop(ledger);

    let log = memory.recent_journal(20, None).unwrap();
    assert!(
        log.iter()
            .any(|e| e.kind == "code_veto" && e.text == "add_without_position"),
        "the refusal is a code veto, not a stale exit"
    );
    assert!(
        !log.iter()
            .any(|e| e.text.contains("position already closed")),
        "an add with no position is not an exit"
    );
}
```

- [ ] **Step 3: Run the loop test to verify the bug is live**

Run: `cargo test --test loop an_add_on_an_unheld_coin_cannot_exceed_the_position_cap`
Expected: FAIL — one order is recorded and `positions.len()` is 11. This test compiles against the current library because it uses no new symbol.

- [ ] **Step 4: Run the unit tests to verify they fail**

Run: `cargo test --test validate_physical`
Expected: FAIL to compile — `no variant or associated item named 'AddWithoutPosition' found for enum 'RejectReason'`.

- [ ] **Step 5: Add the variant, its code, and the guard**

In `src/agent/validate.rs`, add to the `RejectReason` enum:

```rust
    /// The coin is not held, so there is nothing to add to. Letting it through
    /// would open a new position while bypassing the position cap, which
    /// counts only `Open`.
    AddWithoutPosition,
```

Add to `code()`:

```rust
            Self::AddWithoutPosition => "add_without_position",
```

In `physical_validate`, inside the `if matches!(intent.action, Action::Open | Action::Add) {` block, bind the quantity once and use it for both checks:

```rust
        // `add` increases a position; it does not create one. An add on a coin
        // the venue does not hold is a malformed entry: it would size and open
        // new exposure while the position cap, which counts only `Open`, never
        // saw it. Refuse it rather than reinterpreting the action.
        let held = venue.position_qty(&coin);
        if intent.action == Action::Add && held <= Decimal::ZERO {
            return Err(RejectReason::AddWithoutPosition);
        }
        if held > Decimal::ZERO {
            if let Some(side) = venue.position_side(&coin) {
                if intent.side.is_some_and(|wanted| wanted != side) {
                    return Err(RejectReason::OpposingSide);
                }
            }
        }
```

This replaces the existing `if venue.position_qty(&coin) > Decimal::ZERO { … }` block. Do not move the check after the margin block: an unheld add must be refused for being malformed, not for being unfunded.

- [ ] **Step 6: Check for exhaustive matches outside `validate.rs`**

Run: `grep -rn "RejectReason::" src/ tests/ | grep -v "src/agent/validate.rs"`
Expected: comparisons only (`reason == RejectReason::NoPosition`) and `code()` consumers. If a `match` over `RejectReason` appears anywhere, add the `AddWithoutPosition` arm there before continuing.

- [ ] **Step 7: Update the design doc's testing bullet**

In `docs/2026-10-18-autonomous-agent-design.md`, after the "Position ceiling" bullet, add:

```markdown
- **Add without a position:** an `add` on a coin the venue does not hold is refused with `add_without_position`; the position cap counts only `open`, so an unguarded add would be the way around it.
```

- [ ] **Step 8: Run both suites to verify they pass**

Run: `cargo test --test validate_physical && cargo test --test loop`
Expected: PASS. Pay attention to `an_add_on_the_same_side_of_a_held_coin_is_allowed`, `position_cap_rejected`, and `a_close_releases_margin_and_a_slot_for_the_next_open`; the last must still execute two orders.

- [ ] **Step 9: Commit**

```bash
git add src/agent/validate.rs tests/validate_physical.rs tests/loop.rs docs/2026-10-18-autonomous-agent-design.md
git commit -m "fix(agent): refuse an add with no position to add to"
```

---

### Task 2: Make the shadow replay refuse the same add

**Files:**
- Modify: `src/agent/evolution.rs:117-121` (the `Action::Open | Action::Add` arm of `shadow_run_with_fees`)
- Test: `tests/evolution.rs`

**Interfaces:**
- Consumes: `shadow_run(version, trades, intents, marks, starting_cash)`; `Ledger::positions: HashMap<String, Position>`.
- Produces: no new API. In the replay, `Action::Add` on a symbol absent from `ledger.positions` is skipped (`continue`), exactly as the live gate refuses it. `Action::Add` on a held symbol keeps the existing sizing (`size_usd / mark`).

- [ ] **Step 1: Write the failing tests**

Append to `tests/evolution.rs`:

```rust
/// The live path refuses an `add` on a coin that is not held. The replay must
/// refuse it too, or a candidate is scored on trades live would never place.
#[test]
fn shadow_replay_refuses_an_add_with_no_position() {
    use autobees::agent::evolution::shadow_run;
    use autobees::agent::types::{Action, EdgeClass, QueenIntent, Side};
    use std::collections::HashMap;

    let add = QueenIntent {
        action: Action::Add,
        coin: Some("ETHUSDT".into()),
        side: Some(Side::Long),
        size_usd: Some(Decimal::from(100)),
        leverage: Some(1.0),
        stop_px: None,
        take_profit_px: None,
        edge_class: EdgeClass::Funding,
        thesis: "t".into(),
        invalidation: "i".into(),
        confidence: 0.5,
        evidence: Vec::new(),
    };
    let marks = vec![HashMap::from([("ETHUSDT".to_string(), Decimal::from(100))])];

    let result = shadow_run(2, 1, &[add], &marks, Decimal::from(1_000));
    assert_eq!(result.trades, 0, "an add with nothing to add to is not a trade");
    assert_eq!(result.ending_equity, Decimal::from(1_000));
}

/// An add to a position the replay already holds is still a trade.
#[test]
fn shadow_replay_counts_an_add_to_a_held_position() {
    use autobees::agent::evolution::shadow_run;
    use autobees::agent::types::{Action, EdgeClass, QueenIntent, Side};
    use std::collections::HashMap;

    let open = QueenIntent {
        action: Action::Open,
        coin: Some("BTCUSDT".into()),
        side: Some(Side::Long),
        size_usd: Some(Decimal::from(100)),
        leverage: Some(1.0),
        stop_px: None,
        take_profit_px: None,
        edge_class: EdgeClass::Funding,
        thesis: "t".into(),
        invalidation: "i".into(),
        confidence: 0.5,
        evidence: Vec::new(),
    };
    let add = QueenIntent {
        action: Action::Add,
        ..open.clone()
    };
    let marks = vec![
        HashMap::from([("BTCUSDT".to_string(), Decimal::from(100))]),
        HashMap::from([("BTCUSDT".to_string(), Decimal::from(100))]),
    ];

    let result = shadow_run(2, 2, &[open, add], &marks, Decimal::from(1_000));
    assert_eq!(result.trades, 2);
    assert_eq!(result.ending_equity, Decimal::from(1_000));
}
```

- [ ] **Step 2: Run the tests to verify one fails**

Run: `cargo test --test evolution shadow_replay`
Expected: `shadow_replay_refuses_an_add_with_no_position` FAILS with `left: 1, right: 0` on `trades`; `shadow_replay_counts_an_add_to_a_held_position` PASSES.

- [ ] **Step 3: Split `Open` and `Add` in the replay**

Replace the `Action::Open | Action::Add` arm in `shadow_run_with_fees` with:

```rust
            Action::Open => {
                let qty = intent.size_usd.unwrap_or(Decimal::ZERO) / mark;
                (intent.side.unwrap_or(Side::Long), qty)
            }
            Action::Add => {
                // The live gate refuses an add on a coin the book does not
                // hold. The replay applies the same rule, so a candidate is
                // not credited with a position live would never open.
                if !ledger.positions.contains_key(&symbol) {
                    continue;
                }
                let qty = intent.size_usd.unwrap_or(Decimal::ZERO) / mark;
                (intent.side.unwrap_or(Side::Long), qty)
            }
```

Leave `Close`, `Trim`, and `Hold | Unknown` untouched.

- [ ] **Step 4: Run the tests to verify they pass**

Run: `cargo test --test evolution shadow_replay`
Expected: both PASS.

- [ ] **Step 5: Commit**

```bash
git add src/agent/evolution.rs tests/evolution.rs
git commit -m "fix(evolution): refuse a shadow add with no position"
```

---

## Final Verification

- [ ] Run `cargo test` — expected: all suites pass.
- [ ] Run `cargo clippy --all-targets` — expected: no new warnings.
- [ ] Run `cargo fmt --check` — expected: clean.
- [ ] Confirm the invariant end to end: with `AGENT_MAX_POSITIONS=10` and ten open positions, a decision containing only `add` on an unheld coin produces zero orders and one `add_without_position` code veto.
