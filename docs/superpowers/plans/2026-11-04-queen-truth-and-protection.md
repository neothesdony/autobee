# Queen Truth & Protection Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Make the Queen decide on truthful, timestamped state and make every protection change pass a deterministic safety gate, without changing the strategy.

**Architecture:** Four small seams: a read-only `PositionView` that carries the mark; a `protection` policy module called from the `hold` branch; a memory pack whose lines carry timestamps and whose current-cycle memos are not duplicated; and a `set_protection` that reports whether anything moved so no-op churn stops. Reliability and cost are bounded in the same pass: retry only the errors that are safe to retry, persist the daily spend, cap post-decision sensing, and record per-cycle cost.

**Tech Stack:** Rust 2024 (rust-version 1.85), tokio, rusqlite, serde/serde_json, rust_decimal, axum. Tests are `cargo test` integration tests plus in-module unit tests.

**Spec:** `docs/ANALYSIS-2026-11-04-queen-brain.md` (the analysis this plan implements; the P0 chain is §9 and the verification pass is §13).

## Global Constraints

- `edition = "2024"`, `rust-version = "1.85"`, `unsafe_code = "warn"`, clippy `all` + `pedantic`. Every new public item needs the doc comment style already used in the module.
- Money and prices are `rust_decimal::Decimal`; ratios (leverage, confidence, ATR multiples, distances) are `f64`.
- No new crate dependencies. `serde_json`, `chrono`, `rusqlite` and `tokio` are already present.
- Orders are not a model tool. The `ToolName::Order` refusal stays.
- Paper is the default. No task changes the order/executor path; the only new refusal is the protection gate, and it is tested on the paper path plus the live adapter's contract.
- Every failure path still ends in a hold, never a guess.
- New configuration is env-only with a safe default, parsed in `Config::from_env`, copied into `LoopConfig`, and documented in `.env.example`.
- `cargo test` must be green after every task. Commit after every task.
- The plan is Phase 1. Do not start Phase 2 or Phase 3 from this document.

## Review Focus

These are the conditions most likely to break a person using this software; each is pinned by a test in the task that owns the code.

1. **A missing mark must not authorize a protection change, and must render as `null`, never `0`.** A feed hiccup that turns a price into zero would either fabricate PnL or freeze a stop.
2. **A legitimate tighten must still pass the protection gate.** The gate exists to stop widening and wrong-side levels; over-rejecting every hold would leave positions unmanaged.
3. **Deduplication must not drop the only copy of a memo** when the fan-out is empty, all workers timed out, or `skip_recent_memos` exceeds the stored count.
4. **Retry must not double-charge a read timeout** and must not retry a 4xx. A timeout may already have been billed by the provider; a retry there is a cost bug, not a reliability win.
5. **Spend persistence must not double-count on load and must reset exactly once at UTC midnight.** A restart at 23:59 must not hand back a fresh cap at 00:00 with yesterday's spend still loaded.

---

## File Structure

| File | Responsibility | Change |
|---|---|---|
| `src/agent/position_view.rs` | Model-facing position rows with mark, unrealised, distance to stop | Create |
| `src/agent/protection.rs` | Deterministic policy for a `hold` that changes stop/take-profit | Create |
| `src/agent/mod.rs` | Module registry | Modify |
| `src/agent/tools.rs` | `positions()` returns `PositionView` | Modify |
| `src/agent/validate.rs` | Unchanged; physical validation stays opinion-free | — |
| `src/agent/loop.rs` | Protection gate call, `set_protection` change handling, `decision_specs` cap, cycle-cost recording | Modify |
| `src/agent/runtime.rs` | New `LoopConfig` fields; spend persistence wiring | Modify |
| `src/agent/memory.rs` | Timestamped journal lines, memo skip, `queen_cycles` table, `record_cycle` | Modify |
| `src/agent/brain.rs` | Retry policy for 429/5xx/connect; no retry on read timeout | Modify |
| `src/agent/spend.rs` | Persist cost/tokens per UTC day in `meta` | Modify |
| `src/agent/workers.rs` | Truncate memo prose in the prompt line | Modify |
| `src/ledger.rs` | `set_protection` returns `ProtectionChange` | Modify |
| `src/config.rs` | Three new env keys | Modify |
| `.env.example` | Document the new keys | Modify |
| `tests/position_view.rs` | Unit tests for the view | Create |
| `tests/protection.rs` | Policy unit tests | Create |
| `tests/http_retry.rs` | Stub-server retry tests | Create |
| `tests/loop.rs` | Protection gate integration + P0 regression | Modify |
| `tests/ledger.rs` | `ProtectionChange` tests | Modify |
| `tests/spend.rs` | Persistence and rollover tests | Modify |
| `tests/memory.rs` | Timestamp, skip, cycle-row tests | Modify |
| `tests/workers.rs` | Truncation test | Modify |
| `tests/tools.rs` | `positions()` mark test | Modify |

---

## Task 1: The model sees the true mark

**Files:**
- Create: `src/agent/position_view.rs`
- Modify: `src/agent/mod.rs`
- Modify: `src/agent/tools.rs:464`
- Test: `tests/position_view.rs` (create), `tests/tools.rs`

**Interfaces:**
- Produces: `PositionView` with fields `symbol: String`, `side: Side`, `qty: Decimal`, `entry: Decimal`, `leverage: f64`, `stop_px: Option<Decimal>`, `take_profit_px: Option<Decimal>`, `mark: Option<Decimal>`, `unrealised: Option<Decimal>`, `distance_to_stop_pct: Option<f64>` (percent, 0–100).
- Produces: `pub fn view(position: &Position, mark: Option<Decimal>) -> PositionView`
- Produces: `pub fn view_all(ledger: &Ledger, marks: &HashMap<String, Decimal>) -> HashMap<String, PositionView>`

- [ ] **Step 1: Write the failing test**

Create `tests/position_view.rs`:

```rust
use std::collections::HashMap;

use autobees::agent::position_view::{view, view_all};
use autobees::exchange::types::Side;
use autobees::ledger::{Ledger, Position};
use rust_decimal::Decimal;

fn long() -> Position {
    Position {
        symbol: "BTCUSDT".into(),
        side: Side::Long,
        qty: Decimal::ONE,
        entry: Decimal::from(100),
        leverage: 5.0,
        stop_px: Some(Decimal::from(90)),
        take_profit_px: None,
    }
}

#[test]
fn a_mark_is_rendered_with_unrealised_and_stop_distance() {
    let view = view(&long(), Some(Decimal::from(110)));
    assert_eq!(view.mark, Some(Decimal::from(110)));
    assert_eq!(view.unrealised, Some(Decimal::from(10)));
    let pct = view.distance_to_stop_pct.expect("a stop has a distance");
    assert!((pct - 18.1818).abs() < 0.01, "got {pct}");
}

#[test]
fn a_missing_mark_is_null_not_zero() {
    let view = view(&long(), None);
    assert_eq!(view.mark, None);
    assert_eq!(view.unrealised, None);
    assert_eq!(view.distance_to_stop_pct, None);
}

#[test]
fn a_short_distance_is_measured_from_the_mark_up_to_the_stop() {
    let short = Position {
        side: Side::Short,
        qty: Decimal::from(-1),
        entry: Decimal::from(100),
        stop_px: Some(Decimal::from(110)),
        ..long()
    };
    let view = view(&short, Some(Decimal::from(90)));
    assert_eq!(view.unrealised, Some(Decimal::from(10)));
    let pct = view.distance_to_stop_pct.expect("a stop has a distance");
    assert!((pct - 22.2222).abs() < 0.01, "got {pct}");
}

#[test]
fn view_all_keys_by_symbol() {
    let mut ledger = Ledger::default();
    ledger.positions.insert("BTCUSDT".into(), long());
    let marks = HashMap::from([("BTCUSDT".to_string(), Decimal::from(110))]);
    let views = view_all(&ledger, &marks);
    assert_eq!(views["BTCUSDT"].mark, Some(Decimal::from(110)));
}
```

- [ ] **Step 2: Run it to confirm it fails**

Run: `cargo test --test position_view`
Expected: FAIL — `unresolved import autobees::agent::position_view`.

- [ ] **Step 3: Implement `src/agent/position_view.rs`**

```rust
//! Model-facing position rows. The mark is the only price the Queen can act
//! on; a missing mark is `None`, never zero.

use std::collections::HashMap;

use rust_decimal::Decimal;
use rust_decimal::prelude::ToPrimitive;
use serde::Serialize;

use crate::exchange::types::Side;
use crate::ledger::{Ledger, Position};

#[derive(Debug, Clone, Serialize)]
pub struct PositionView {
    pub symbol: String,
    pub side: Side,
    pub qty: Decimal,
    pub entry: Decimal,
    pub leverage: f64,
    pub stop_px: Option<Decimal>,
    pub take_profit_px: Option<Decimal>,
    pub mark: Option<Decimal>,
    pub unrealised: Option<Decimal>,
    /// Percent from the mark to the stop, on the side that would lose money.
    /// `None` when there is no mark or no stop.
    pub distance_to_stop_pct: Option<f64>,
}

pub fn view(position: &Position, mark: Option<Decimal>) -> PositionView {
    let unrealised = mark.map(|mark| (mark - position.entry) * position.qty);
    let distance_to_stop_pct = match (mark, position.stop_px) {
        (Some(mark), Some(stop)) if !mark.is_zero() => {
            let away = match position.side {
                Side::Long => mark - stop,
                Side::Short => stop - mark,
            };
            (away / mark * Decimal::from(100)).to_f64()
        }
        _ => None,
    };
    PositionView {
        symbol: position.symbol.clone(),
        side: position.side,
        qty: position.qty,
        entry: position.entry,
        leverage: position.leverage,
        stop_px: position.stop_px,
        take_profit_px: position.take_profit_px,
        mark,
        unrealised,
        distance_to_stop_pct,
    }
}

pub fn view_all(
    ledger: &Ledger,
    marks: &HashMap<String, Decimal>,
) -> HashMap<String, PositionView> {
    ledger
        .positions
        .iter()
        .map(|(symbol, position)| {
            let view = view(position, marks.get(symbol).copied());
            (symbol.clone(), view)
        })
        .collect()
}
```

Add `pub mod position_view;` to `src/agent/mod.rs` (alphabetical, after `perception`).

Change the `Positions` arm in `src/agent/tools.rs` to:

```rust
ToolName::Positions => Ok(ToolOutput(json!(
    crate::agent::position_view::view_all(ctx.ledger, ctx.marks)
))),
```

- [ ] **Step 4: Run the tests**

Run: `cargo test --test position_view`
Expected: PASS (4 tests).

Run: `cargo test --test tools`
Expected: PASS. If a test asserted the old raw `Position` shape, update it to read the same field from `PositionView`; do not remove an assertion.

- [ ] **Step 5: Commit**

```bash
git add src/agent/position_view.rs src/agent/mod.rs src/agent/tools.rs tests/position_view.rs
git commit -m "feat(agent): give the Queen the mark, unrealised and stop distance on positions"
```

---

## Task 2: Protection writes pass a deterministic gate

**Files:**
- Create: `src/agent/protection.rs`
- Modify: `src/agent/mod.rs`
- Modify: `src/agent/loop.rs:59-118, 1250-1289`
- Modify: `src/agent/runtime.rs:398-420`
- Modify: `src/config.rs:114-180, 257-292`
- Modify: `.env.example`
- Test: `tests/protection.rs` (create), `tests/loop.rs`

**Interfaces:**
- Produces: `pub enum ProtectionReject { MarkMissing, MarkStale, WrongSide, WidensRisk, TakeProfitWrongSide }` with `pub fn code(self) -> &'static str`.
- Produces: `pub enum ProtectionDecision { NoChange, Allow, Reject(ProtectionReject) }`.
- Produces: `pub fn check(position: &Position, mark: Option<Decimal>, mark_age_secs: u64, max_mark_age_secs: u64, proposed_stop: Option<Decimal>, proposed_take_profit: Option<Decimal>, allow_widen: bool) -> ProtectionDecision`.
- Consumes: `Ledger::positions`, `QueenLoop::marks`, `QueenLoop::market_updated_at`, `LoopConfig`.

- [ ] **Step 1: Write the failing policy tests**

Create `tests/protection.rs`:

```rust
use autobees::agent::protection::{ProtectionDecision, ProtectionReject, check};
use autobees::exchange::types::Side;
use autobees::ledger::Position;
use rust_decimal::Decimal;

fn short() -> Position {
    Position {
        symbol: "HYPEUSDT".into(),
        side: Side::Short,
        qty: Decimal::new(-59, 2),
        entry: Decimal::new(84665, 3),
        leverage: 5.0,
        stop_px: Some(Decimal::new(865, 1)),
        take_profit_px: Some(Decimal::new(83, 0)),
    }
}

const FRESH: u64 = 10;

#[test]
fn a_wider_stop_is_refused() {
    let decision = check(
        &short(),
        Some(Decimal::new(837, 1)),
        FRESH,
        120,
        Some(Decimal::new(88, 0)),
        Some(Decimal::new(84, 0)),
        false,
    );
    assert_eq!(decision, ProtectionDecision::Reject(ProtectionReject::WidensRisk));
}

#[test]
fn a_stop_on_the_wrong_side_is_refused() {
    // A short's stop must sit above the mark; 80 is below 83.7.
    let decision = check(
        &short(),
        Some(Decimal::new(837, 1)),
        FRESH,
        120,
        Some(Decimal::new(80, 0)),
        None,
        false,
    );
    assert_eq!(decision, ProtectionDecision::Reject(ProtectionReject::WrongSide));
}

#[test]
fn a_tighter_stop_on_the_correct_side_is_allowed() {
    let decision = check(
        &short(),
        Some(Decimal::new(837, 1)),
        FRESH,
        120,
        Some(Decimal::new(84, 0)),
        None,
        false,
    );
    assert_eq!(decision, ProtectionDecision::Allow);
}

#[test]
fn an_unchanged_request_is_a_no_op() {
    let decision = check(
        &short(),
        Some(Decimal::new(837, 1)),
        FRESH,
        120,
        Some(Decimal::new(865, 1)),
        Some(Decimal::new(83, 0)),
        false,
    );
    assert_eq!(decision, ProtectionDecision::NoChange);
}

#[test]
fn a_missing_mark_refuses_a_change() {
    let decision = check(&short(), None, FRESH, 120, Some(Decimal::new(84, 0)), None, false);
    assert_eq!(decision, ProtectionDecision::Reject(ProtectionReject::MarkMissing));
}

#[test]
fn a_stale_mark_refuses_a_change() {
    let decision = check(
        &short(),
        Some(Decimal::new(837, 1)),
        121,
        120,
        Some(Decimal::new(84, 0)),
        None,
        false,
    );
    assert_eq!(decision, ProtectionDecision::Reject(ProtectionReject::MarkStale));
}

#[test]
fn a_stop_that_only_adds_protection_is_allowed_when_none_existed() {
    let mut bare = short();
    bare.stop_px = None;
    let decision = check(
        &bare,
        Some(Decimal::new(837, 1)),
        FRESH,
        120,
        Some(Decimal::new(85, 0)),
        None,
        false,
    );
    assert_eq!(decision, ProtectionDecision::Allow);
}

#[test]
fn a_legacy_wrong_side_stop_can_be_corrected() {
    let mut legacy = short();
    // Below the mark, which is the wrong side for a short: this is a broken
    // legacy level, not a risk the gate should preserve.
    legacy.stop_px = Some(Decimal::new(80, 0));
    let decision = check(
        &legacy,
        Some(Decimal::new(837, 1)),
        FRESH,
        120,
        Some(Decimal::new(85, 0)),
        None,
        false,
    );
    assert_eq!(decision, ProtectionDecision::Allow);
}

#[test]
fn a_take_profit_on_the_wrong_side_is_refused() {
    let decision = check(
        &short(),
        Some(Decimal::new(837, 1)),
        FRESH,
        120,
        None,
        Some(Decimal::new(90, 0)),
        false,
    );
    assert_eq!(
        decision,
        ProtectionDecision::Reject(ProtectionReject::TakeProfitWrongSide)
    );
}
```

- [ ] **Step 2: Run it to confirm it fails**

Run: `cargo test --test protection`
Expected: FAIL — `unresolved import autobees::agent::protection`.

- [ ] **Step 3: Implement `src/agent/protection.rs`**

```rust
//! Deterministic policy for a `hold` that changes a position's protection.
//! The Queen may tighten or add protection; she may not widen it or put a
//! level on the wrong side of the mark. No model judgment lives here.

use rust_decimal::Decimal;

use crate::exchange::types::Side;
use crate::ledger::Position;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProtectionReject {
    MarkMissing,
    MarkStale,
    WrongSide,
    WidensRisk,
    TakeProfitWrongSide,
}

impl ProtectionReject {
    pub fn code(self) -> &'static str {
        match self {
            Self::MarkMissing => "protection_mark_missing",
            Self::MarkStale => "protection_mark_stale",
            Self::WrongSide => "protection_wrong_side",
            Self::WidensRisk => "protection_widens_risk",
            Self::TakeProfitWrongSide => "protection_take_profit_wrong_side",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProtectionDecision {
    NoChange,
    Allow,
    Reject(ProtectionReject),
}

/// `max_mark_age_secs == 0` disables the age check (tests and paper).
pub fn check(
    position: &Position,
    mark: Option<Decimal>,
    mark_age_secs: u64,
    max_mark_age_secs: u64,
    proposed_stop: Option<Decimal>,
    proposed_take_profit: Option<Decimal>,
    allow_widen: bool,
) -> ProtectionDecision {
    if position.qty.is_zero() {
        return ProtectionDecision::NoChange;
    }
    if proposed_stop == position.stop_px && proposed_take_profit == position.take_profit_px {
        return ProtectionDecision::NoChange;
    }
    let Some(mark) = mark else {
        return ProtectionDecision::Reject(ProtectionReject::MarkMissing);
    };
    if max_mark_age_secs > 0 && mark_age_secs > max_mark_age_secs {
        return ProtectionDecision::Reject(ProtectionReject::MarkStale);
    }

    if let Some(stop) = proposed_stop {
        let correct_side = match position.side {
            Side::Long => stop < mark,
            Side::Short => stop > mark,
        };
        if !correct_side {
            return ProtectionDecision::Reject(ProtectionReject::WrongSide);
        }
        if !allow_widen {
            if let Some(old_stop) = position.stop_px {
                // A legacy stop on the wrong side is a broken level, not a
                // baseline to preserve: any correct stop is an improvement.
                let old_side_ok = match position.side {
                    Side::Long => old_stop < mark,
                    Side::Short => old_stop > mark,
                };
                if old_side_ok {
                    let old_risk = risk_per_unit(position.side, mark, old_stop);
                    let new_risk = risk_per_unit(position.side, mark, stop);
                    if new_risk > old_risk {
                        return ProtectionDecision::Reject(ProtectionReject::WidensRisk);
                    }
                }
            }
        }
    }

    if let Some(take_profit) = proposed_take_profit {
        let correct_side = match position.side {
            Side::Long => take_profit > mark,
            Side::Short => take_profit < mark,
        };
        if !correct_side {
            return ProtectionDecision::Reject(ProtectionReject::TakeProfitWrongSide);
        }
    }

    ProtectionDecision::Allow
}

fn risk_per_unit(side: Side, mark: Decimal, stop: Decimal) -> Decimal {
    match side {
        Side::Long => (mark - stop).max(Decimal::ZERO),
        Side::Short => (stop - mark).max(Decimal::ZERO),
    }
}
```

Add `pub mod protection;` to `src/agent/mod.rs`.

- [ ] **Step 4: Run the policy tests**

Run: `cargo test --test protection`
Expected: PASS (10 tests).

- [ ] **Step 5: Wire the gate into the hold branch**

In `src/agent/loop.rs`, replace the `if clamped.action == Action::Hold` block's protection section with:

```rust
if clamped.action == Action::Hold {
    if clamped.stop_px.is_some() || clamped.take_profit_px.is_some() {
        let symbol = clamped.coin.clone().unwrap_or_default();
        let position = self.ledger.read().await.positions.get(&symbol).cloned();
        let Some(position) = position else {
            continue;
        };
        let mark = marks.get(&symbol).copied();
        let updated_at = self.market_updated_at.load(Ordering::Relaxed);
        let age = if updated_at > 0 {
            u64::try_from(chrono::Utc::now().timestamp().saturating_sub(updated_at)).unwrap_or(u64::MAX)
        } else {
            u64::MAX
        };
        match crate::agent::protection::check(
            &position,
            mark,
            age,
            self.cfg.protection_max_mark_age_secs,
            clamped.stop_px,
            clamped.take_profit_px,
            self.cfg.allow_protection_widen,
        ) {
            crate::agent::protection::ProtectionDecision::NoChange => continue,
            crate::agent::protection::ProtectionDecision::Reject(reject) => {
                self.record_code_veto(&symbol, reject.code(), decision_id);
                continue;
            }
            crate::agent::protection::ProtectionDecision::Allow => {}
        }
    }
    // ... existing set_protection / journal / sync block, unchanged ...
    continue;
}
```

Add to `LoopConfig` (`src/agent/loop.rs`):

```rust
pub protection_max_mark_age_secs: u64,
pub allow_protection_widen: bool,
```

Defaults in `impl Default for LoopConfig`: `120`, `false`.

In `src/agent/runtime.rs`'s `LoopConfig { ... }`, add:

```rust
protection_max_mark_age_secs: cfg.agent_protection_max_mark_age_secs,
allow_protection_widen: cfg.agent_allow_protection_widen,
```

In `src/config.rs`, add fields `agent_protection_max_mark_age_secs: u64` and `agent_allow_protection_widen: bool`, parsed as:

```rust
agent_protection_max_mark_age_secs: parse_or("AGENT_PROTECTION_MAX_MARK_AGE_SECS", 120)?,
agent_allow_protection_widen: parse_or("AGENT_ALLOW_PROTECTION_WIDEN", false)?,
```

Add to `.env.example` near the stop/tick settings:

```
# A protection change (stop/take-profit) is refused when the mark is older
# than this. 0 disables the age check.
AGENT_PROTECTION_MAX_MARK_AGE_SECS=120
# The playbook says never widen. Leave false unless the owner explicitly
# accepts the risk; every bypass is journaled as a code veto.
AGENT_ALLOW_PROTECTION_WIDEN=false
```

- [ ] **Step 6: Update the test fixture**

In `tests/loop.rs`, in `build()`, after inserting the BTC mark, call `queen.note_marks_now();` so the fixture models a live feed. This keeps `hold_updates_protection_without_ordering` valid; the stop it proposes (82,500) is below the mark (82,700) and below the entry, so it tightens.

The end-to-end pin for the gate is Task 10, which replays the 2026-11-04 decision exactly. Task 2's own tests are the policy unit tests in `tests/protection.rs`; the integration test is deliberately written once, at the gate task, so a reviewer sees the P0 and its proof together.

- [ ] **Step 7: Run the suites**

Run: `cargo test --test protection --test loop`
Expected: PASS.

Run: `cargo test`
Expected: PASS. If a test that changes protection now fails only because it never called `note_marks_now`, add that call; do not weaken the age rule.

- [ ] **Step 8: Commit**

```bash
git add src/agent/protection.rs src/agent/mod.rs src/agent/loop.rs src/agent/runtime.rs src/config.rs .env.example tests/protection.rs tests/loop.rs
git commit -m "fix(agent): refuse protection that widens risk or sits on the wrong side"
```

---

## Task 3: The prompt carries time

**Files:**
- Modify: `src/agent/memory.rs:740-828`
- Test: `src/agent/memory.rs` (in-module tests), `tests/memory.rs`

**Interfaces:**
- Produces: `fn age_label(now: i64, ts: i64) -> String` (private).
- Produces: the pack starts with `CONTEXT AS OF <RFC3339>` and every journal line renders `- [kind] <RFC3339> (<age> ago) <coin>: <text>`.

- [ ] **Step 1: Write the failing unit test**

Add to `src/agent/memory.rs` a `#[cfg(test)] mod tests` (or extend it if one exists) with:

```rust
#[test]
fn a_journal_line_carries_a_timestamp_and_an_age() {
    let memory = Memory::in_memory().unwrap();
    memory.guard().execute(
        "INSERT INTO queen_journal (ts, kind, coin, text, tags, decision_id)
         VALUES (?1, 'thought', 'HYPEUSDT', 'price 87.487', '', NULL)",
        rusqlite::params![now() - 3600],
    ).unwrap();

    let pack = memory.context_pack(None, 4000).unwrap();

    assert!(pack.contains("CONTEXT AS OF"), "pack: {pack}");
    assert!(pack.contains("(1h0m ago)"), "pack: {pack}");
    assert!(pack.contains("price 87.487"), "pack: {pack}");
}
```

Task 4 changes this call to three arguments when it adds the skip parameter.

- [ ] **Step 2: Run it to confirm it fails**

Run: `cargo test agent::memory::tests::a_journal_line_carries_a_timestamp_and_an_age`
Expected: FAIL — `CONTEXT AS OF` not found.

- [ ] **Step 3: Implement the timestamp**

At the top of `context_pack`, before the playbook:

```rust
let now = now();
out.push_str(&format!("CONTEXT AS OF {}\n\n", stamp(now)));
```

Add:

```rust
fn stamp(ts: i64) -> String {
    chrono::DateTime::<chrono::Utc>::from_timestamp(ts, 0)
        .map_or_else(|| ts.to_string(), |at| at.format("%Y-%m-%dT%H:%M:%SZ").to_string())
}

fn age_label(now: i64, ts: i64) -> String {
    let secs = u64::try_from(now.saturating_sub(ts)).unwrap_or(0);
    if secs < 60 {
        format!("{secs}s")
    } else if secs < 3_600 {
        format!("{}m", secs / 60)
    } else if secs < 86_400 {
        format!("{}h{}m", secs / 3_600, (secs % 3_600) / 60)
    } else {
        format!("{}d", secs / 86_400)
    }
}
```

Change the journal line format:

```rust
let line = format!(
    "- [{}] {} ({} ago) {}: {}\n",
    e.kind,
    stamp(e.ts),
    age_label(now, e.ts),
    e.coin.as_deref().unwrap_or("macro"),
    e.text
);
```

- [ ] **Step 4: Run the tests**

Run: `cargo test agent::memory::tests::a_journal_line_carries_a_timestamp_and_an_age`
Expected: PASS.

Run: `cargo test --test memory`
Expected: PASS. The existing tests assert section names and budget caps, not the exact line shape; if one asserted `- [thought] BTCUSDT:`, update it to assert the timestamp is present.

- [ ] **Step 5: Commit**

```bash
git add src/agent/memory.rs tests/memory.rs
git commit -m "fix(memory): timestamp journal lines and the context pack"
```

---

## Task 4: Each memo appears once

**Files:**
- Modify: `src/agent/memory.rs:740-828`
- Modify: `src/agent/runtime.rs:64-153`
- Test: `tests/memory.rs`, `src/agent/runtime.rs` tests

**Interfaces:**
- Produces: `pub fn context_pack(&self, coin: Option<&str>, budget_tokens: usize, skip_recent_memos: usize) -> rusqlite::Result<String>`.
- Consumes: `BrainMaker` tracks the current fan-out size in `last_fanout: AtomicUsize`.

- [ ] **Step 1: Write the failing memory test**

In `tests/memory.rs`:

```rust
fn record(memory: &Memory, name: &str) {
    let worker = memory.record_worker(&autobees::agent::memory::WorkerRecord {
        name: name.into(),
        question: "q".into(),
        tokens: 0,
        cost: "0".into(),
        outcome: "ok".into(),
        memo_id: None,
    }).unwrap();
    memory.put_memo(worker, name, name, 0.5).unwrap();
}

#[test]
fn context_pack_can_skip_the_current_cycles_memos() {
    let memory = Memory::in_memory().unwrap();
    for name in ["old-0", "old-1", "old-2", "old-3", "new-0", "new-1", "new-2", "new-3"] {
        record(&memory, name);
    }

    let pack = memory.context_pack(None, 4000, 4).unwrap();

    assert!(pack.contains("old-0"), "the older memos must survive: {pack}");
    assert!(!pack.contains("new-0"), "the newest four must be skipped: {pack}");
}

#[test]
fn skipping_more_memos_than_exist_is_not_a_panic() {
    let memory = Memory::in_memory().unwrap();
    record(&memory, "one");

    let pack = memory.context_pack(None, 4000, 10).unwrap();

    assert!(!pack.contains("RECENT WORKER MEMOS"));
}
```

`recent_memos` returns newest-first, so the newest four are the current cycle's fan-out and the next four are the previous cycle's. The assertion is the contract.

- [ ] **Step 2: Run it to confirm it fails**

Run: `cargo test --test memory context_pack_can_skip`
Expected: FAIL — the current signature takes two arguments.

- [ ] **Step 3: Implement the skip**

Change `context_pack`:

```rust
pub fn context_pack(
    &self,
    coin: Option<&str>,
    budget_tokens: usize,
    skip_recent_memos: usize,
) -> rusqlite::Result<String> {
    // ...
    let memos = self.recent_memos(4 + skip_recent_memos)?;
    let memos: Vec<_> = memos.into_iter().skip(skip_recent_memos).collect();
```

`recent_memos` already returns newest-first. Fetching `4 + skip` and skipping the newest `skip` leaves the previous four.

- [ ] **Step 4: Wire `BrainMaker`**

Add to `BrainMaker`:

```rust
last_fanout: std::sync::atomic::AtomicUsize,
```

Initialize it to `AtomicUsize::new(0)` in `runtime::init`.

In `decide_with`, before building:

```rust
self.last_fanout.store(memos.len(), std::sync::atomic::Ordering::Relaxed);
```

In `decide`, `decide_under`, and `propose_playbook`, replace the `context_pack(None, self.context_tokens)` call with:

```rust
.context_pack(None, self.context_tokens, self.last_fanout.load(std::sync::atomic::Ordering::Relaxed))
```

Update every other call site with a third argument of `0`: the four in `tests/memory.rs` and the Task 3 in-module test. The `decide_with` path is the only one that sets a non-zero skip.

- [ ] **Step 5: Run the tests**

Run: `cargo test --test memory`
Expected: PASS.

Run: `cargo test agent::runtime::tests`
Expected: PASS, including `decide_with_injects_memos`. Add an assertion to that test that the memo marker appears once:

```rust
let text = systems.last().unwrap();
assert_eq!(text.matches("- price-structure (confidence").count(), 1, "the current memo must appear once");
```

If the marker differs in the fixture, count the `findings` string instead.

- [ ] **Step 6: Commit**

```bash
git add src/agent/memory.rs src/agent/runtime.rs tests/memory.rs
git commit -m "fix(memory): stop rendering the current cycle's memos twice"
```

---

## Task 5: A no-op protection update is a no-op

**Files:**
- Modify: `src/ledger.rs:119-135`
- Modify: `src/agent/loop.rs:1250-1289, 1354`
- Test: `tests/ledger.rs`, `tests/loop.rs`

**Interfaces:**
- Produces: `pub struct ProtectionChange { pub changed: bool, pub old_stop: Option<Decimal>, pub old_take_profit: Option<Decimal> }`.
- Produces: `pub fn set_protection(&mut self, symbol: &str, stop_px: Option<Decimal>, take_profit_px: Option<Decimal>) -> Option<ProtectionChange>`.

- [ ] **Step 1: Write the failing ledger test**

In `tests/ledger.rs`:

```rust
#[test]
fn set_protection_reports_whether_anything_moved() {
    let mut ledger = Ledger::default();
    ledger.positions.insert("BTCUSDT".into(), Position {
        symbol: "BTCUSDT".into(), side: Side::Long, qty: Decimal::ONE,
        entry: Decimal::from(100), leverage: 1.0,
        stop_px: Some(Decimal::from(90)), take_profit_px: Some(Decimal::from(120)),
    });

    let change = ledger.set_protection("BTCUSDT", Some(Decimal::from(90)), Some(Decimal::from(120))).unwrap();
    assert!(!change.changed, "the same levels are not a change");

    let change = ledger.set_protection("BTCUSDT", Some(Decimal::from(95)), None).unwrap();
    assert!(change.changed);
    assert_eq!(change.old_stop, Some(Decimal::from(90)));
    assert_eq!(change.old_take_profit, Some(Decimal::from(120)));

    assert!(ledger.set_protection("NOPE", Some(Decimal::from(1)), None).is_none());
}
```

- [ ] **Step 2: Run it to confirm it fails**

Run: `cargo test --test ledger set_protection_reports`
Expected: FAIL — `set_protection` returns `bool`.

- [ ] **Step 3: Implement `ProtectionChange`**

Replace the body:

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProtectionChange {
    pub changed: bool,
    pub old_stop: Option<Decimal>,
    pub old_take_profit: Option<Decimal>,
}

pub fn set_protection(
    &mut self,
    symbol: &str,
    stop_px: Option<Decimal>,
    take_profit_px: Option<Decimal>,
) -> Option<ProtectionChange> {
    let pos = self.positions.get_mut(symbol)?;
    let old_stop = pos.stop_px;
    let old_take_profit = pos.take_profit_px;
    if stop_px.is_some() { pos.stop_px = stop_px; }
    if take_profit_px.is_some() { pos.take_profit_px = take_profit_px; }
    Some(ProtectionChange {
        changed: pos.stop_px != old_stop || pos.take_profit_px != old_take_profit,
        old_stop,
        old_take_profit,
    })
}
```

- [ ] **Step 4: Update the two call sites**

At `loop.rs:1253` (the hold branch), after the Task 2 gate has returned `Allow`:

```rust
let Some(change) = self.ledger.write().await.set_protection(
    &symbol, clamped.stop_px, clamped.take_profit_px,
) else {
    continue;
};
if !change.changed {
    continue;
}
```

Journal the change with old→new:

```rust
&format!(
    "stop={:?}->{:?} take_profit={:?}->{:?}",
    change.old_stop, clamped.stop_px,
    change.old_take_profit, clamped.take_profit_px
),
```

At `loop.rs:1354` (after an open/add fill), ignore the result:

```rust
let _ = ledger.set_protection(&fill.symbol, clamped.stop_px, clamped.take_profit_px);
```

- [ ] **Step 5: Add the loop test**

In `tests/loop.rs` add:

```rust
#[tokio::test]
async fn an_unchanged_protection_hold_writes_one_row() {
    let memory = Arc::new(Memory::in_memory().unwrap());
    let exec = Arc::new(RecordingExec {
        orders: Mutex::new(Vec::new()),
        decisions_at_call: Mutex::new(Vec::new()),
        memory: memory.clone(),
        price: Decimal::from(100),
    });
    let hold = QueenDecision {
        actions: vec![QueenIntent {
            action: Action::Hold,
            coin: Some("BTCUSDT".into()),
            side: Some(Side::Long),
            size_usd: None,
            leverage: None,
            stop_px: Some(Decimal::from(82_500)),
            take_profit_px: Some(Decimal::from(84_000)),
            edge_class: EdgeClass::Trend,
            thesis: "trail".into(),
            invalidation: "below shelf".into(),
            confidence: 0.6,
            evidence: Vec::new(),
        }],
        rationale: "trail stop".into(),
    };
    let queen = build(
        memory.clone(),
        Box::new(QueueMaker(Mutex::new(VecDeque::from([hold.clone(), hold])))),
        exec,
        true,
    );
    queen.ledger.write().await.positions.insert(
        "BTCUSDT".into(),
        Position {
            symbol: "BTCUSDT".into(),
            side: Side::Long,
            qty: Decimal::ONE,
            entry: Decimal::from(82_700),
            leverage: 5.0,
            stop_px: None,
            take_profit_px: None,
        },
    );
    queen.marks.write().await.insert("BTCUSDT".into(), Decimal::from(82_700));

    queen.cycle(&StubVenue, Decimal::from(10_000)).await;
    queen.note_marks_now();
    queen.cycle(&StubVenue, Decimal::from(10_000)).await;

    let rows = memory.recent_journal_kinds(&["protect"], 10).unwrap();
    assert_eq!(rows.len(), 1, "the second identical hold must not write again");
}
```

- [ ] **Step 6: Run the suites**

Run: `cargo test --test ledger --test loop`
Expected: PASS.

- [ ] **Step 7: Commit**

```bash
git add src/ledger.rs src/agent/loop.rs tests/ledger.rs tests/loop.rs
git commit -m "fix(ledger): report protection changes and skip no-op churn"
```

---

## Task 6: Retry only what is safe to retry

**Files:**
- Modify: `src/agent/brain.rs:62-238`
- Test: `tests/http_retry.rs` (create)

**Interfaces:**
- Produces: `fn retryable_status(status: reqwest::StatusCode) -> bool` (429, 500, 502, 503, 504).
- Produces: `fn retryable_error(err: &reqwest::Error) -> bool` (`is_connect` only; **never** `is_timeout`).
- Produces: `HttpChat::with_retries(self, retries: u32) -> Self`; default 1.

- [ ] **Step 1: Write the failing test**

Create `tests/http_retry.rs`:

```rust
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use autobees::agent::brain::{ChatMessage, ChatTransport, HttpChat};

fn chat(base: String) -> HttpChat {
    HttpChat::new(base, None, 5_000)
}

#[tokio::test]
async fn a_503_is_retried_once_and_then_succeeds() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let hits = Arc::new(AtomicUsize::new(0));
    let seen = hits.clone();
    std::thread::spawn(move || {
        for _ in 0..2 {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = [0u8; 8192];
            let _ = stream.read(&mut buf);
            let n = seen.fetch_add(1, Ordering::SeqCst);
            if n == 0 {
                stream.write_all(b"HTTP/1.1 503 Service Unavailable\r\ncontent-length: 0\r\nconnection: close\r\n\r\n").unwrap();
            } else {
                let body = r#"{"choices":[{"message":{"content":"{}"}}],"usage":{"prompt_tokens":1,"completion_tokens":1}}"#;
                write!(stream, "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}", body.len(), body).unwrap();
            }
        }
    });

    let response = chat(format!("http://{addr}"))
        .complete("m", &[ChatMessage { role: "user".into(), content: Some("hi".into()), ..Default::default() }], &[])
        .await
        .expect("the second attempt succeeds");

    assert_eq!(response.content.as_deref(), Some("{}"));
    assert_eq!(hits.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn a_400_is_not_retried() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let hits = Arc::new(AtomicUsize::new(0));
    let seen = hits.clone();
    std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut buf = [0u8; 8192];
        let _ = stream.read(&mut buf);
        seen.fetch_add(1, Ordering::SeqCst);
        stream.write_all(b"HTTP/1.1 400 Bad Request\r\ncontent-length: 0\r\nconnection: close\r\n\r\n").unwrap();
    });

    let result = chat(format!("http://{addr}"))
        .complete("m", &[ChatMessage { role: "user".into(), content: Some("hi".into()), ..Default::default() }], &[])
        .await;

    assert!(result.is_err());
    assert_eq!(hits.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn a_read_timeout_is_not_retried() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let hits = Arc::new(AtomicUsize::new(0));
    let seen = hits.clone();
    std::thread::spawn(move || {
        while let Ok((_stream, _)) = listener.accept() {
            seen.fetch_add(1, Ordering::SeqCst);
            // Hold the connection open and never answer. The client must
            // time out once and give up, not retry a turn that may be billed.
            std::thread::sleep(std::time::Duration::from_secs(2));
        }
    });

    let result = HttpChat::new(format!("http://{addr}"), None, 100)
        .complete("m", &[ChatMessage { role: "user".into(), content: Some("hi".into()), ..Default::default() }], &[])
        .await;

    assert!(result.is_err());
    assert_eq!(hits.load(Ordering::SeqCst), 1, "a timeout must not be retried");
}
```

- [ ] **Step 2: Run it to confirm it fails**

Run: `cargo test --test http_retry`
Expected: FAIL — the 503 test sees one request and an error.

- [ ] **Step 3: Implement the retry**

In `HttpChat`, add `retries: u32` (default 1) and a builder. Replace the single `send()` with a loop that rebuilds the request each attempt:

```rust
for attempt in 0..=self.retries {
    let mut request = self.client
        .post(format!("{}/chat/completions", self.base.trim_end_matches('/')))
        .timeout(self.timeout)
        .json(&body);
    if let Some(key) = &self.api_key {
        request = request.bearer_auth(key);
    }
    let resp = match request.send().await {
        Ok(resp) => resp,
        Err(err) if retryable_error(&err) && attempt < self.retries => {
            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
            continue;
        }
        Err(err) => return Err(describe_error(&err, self.timeout)),    };
    let status = resp.status();
    if retryable_status(status) && attempt < self.retries {
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        continue;
    }
    // ... existing status handling and body parsing ...
}
unreachable!("the loop returns on the final attempt")
```

Add:

```rust
fn retryable_status(status: reqwest::StatusCode) -> bool {
    matches!(status.as_u16(), 429 | 500 | 502 | 503 | 504)
}

/// A read timeout is not retried: the provider may already have billed the
/// turn. The cycle holds; a retry would double the cost for the same failure.
fn retryable_error(err: &reqwest::Error) -> bool {
    err.is_connect()
}

/// The same strings the single-attempt client produced, so the loop's
/// engine-hold classification (`TRANSPORT_PREFIX`) is unchanged.
fn describe_error(err: &reqwest::Error, timeout: std::time::Duration) -> String {
    if err.is_timeout() {
        format!("request timeout after {}ms", timeout.as_millis())
    } else if err.is_connect() {
        format!("connect error: {err}")
    } else {
        err.to_string()
    }
}
```

Keep the existing timeout/connect error messages (`request timeout after ...ms`, `connect error: ...`).

Do not change the operator's `.env`; add a comment to `.env.example` beside `AGENT_DEEP_TIMEOUT_MS` that a read timeout is a hold, not a retry, so the timeout should be generous enough for the model (90 s is a reasonable starting point).

- [ ] **Step 4: Run the tests**

Run: `cargo test --test http_retry`
Expected: PASS (3 tests).

Run: `cargo test`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add src/agent/brain.rs tests/http_retry.rs
git commit -m "fix(brain): retry 429/5xx/connect once, never a billed timeout"
```

---

## Task 7: The daily spend survives a restart

**Files:**
- Modify: `src/agent/spend.rs`
- Modify: `src/agent/runtime.rs:273-287`
- Test: `tests/spend.rs`

**Interfaces:**
- Produces: `SpendTracker::with_persistence(self, memory: Arc<Memory>) -> Self`.
- Persists under `meta` key `spend:<YYYY-MM-DD>` as `{"cost":"...","tokens":N}`.
- Keeps the existing `charge`, `spent`, `tokens`, `remaining`, `cap`, `is_unpriced` signatures.

- [ ] **Step 1: Write the failing test**

In `tests/spend.rs`:

```rust
#[test]
fn spend_is_restored_from_memory_after_a_restart() {
    let memory = std::sync::Arc::new(Memory::in_memory().unwrap());
    let first = SpendTracker::new(Decimal::from(10), Decimal::ONE, Decimal::ONE)
        .with_persistence(memory.clone());
    first.charge(1_000_000, 0);
    let spent = first.spent();
    drop(first);

    let second = SpendTracker::new(Decimal::from(10), Decimal::ONE, Decimal::ONE)
        .with_persistence(memory);
    assert_eq!(second.spent(), spent);
    assert_eq!(second.remaining(), Decimal::from(10) - spent);
}
```

Add a second test in `src/agent/spend.rs`'s own `#[cfg(test)] mod tests`, because `force_day` is test-only and is not visible to an integration test:

```rust
#[test]
fn the_day_roll_resets_and_persists_zero() {
    let memory = std::sync::Arc::new(crate::agent::memory::Memory::in_memory().unwrap());
    let tracker = SpendTracker::new(Decimal::from(10), Decimal::ONE, Decimal::ONE)
        .with_persistence(memory.clone());
    tracker.charge(1_000_000, 0);
    tracker.force_day("2030-01-01");
    assert_eq!(tracker.spent(), Decimal::ZERO);
    let saved = memory.meta("spend:2030-01-01").unwrap().expect("the roll persisted");
    assert!(saved.contains("\"tokens\":0"), "saved: {saved}");
}
```

- [ ] **Step 2: Run them to confirm they fail**

Run: `cargo test --test spend`
Expected: FAIL — `with_persistence` does not exist.

Run: `cargo test agent::spend::tests::the_day_roll`
Expected: FAIL — `force_day` does not exist.

- [ ] **Step 3: Implement persistence**

Replace the tuple state with:

```rust
struct SpendState {
    day: String,
    cost: Decimal,
    tokens: u64,
}
```

`SpendTracker` gains `persist: Option<Arc<Memory>>` and `state: Mutex<SpendState>`.

```rust
pub fn with_persistence(mut self, memory: Arc<Memory>) -> Self {
    let saved = memory.meta(&format!("spend:{}", today())).ok().flatten();
    if let Ok(snapshot) = serde_json::from_str::<SpendSnapshot>(&saved.unwrap_or_default()) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.cost = snapshot.cost;
        state.tokens = snapshot.tokens;
    }
    self.persist = Some(memory);
    self
}

#[derive(serde::Serialize, serde::Deserialize, Default)]
struct SpendSnapshot { cost: Decimal, tokens: u64 }
```

`charge`, `spent` and `tokens` call `self.roll(&mut state)`; `roll` compares `state.day` with `today()`, resets both fields and calls `self.save(&state)` on a change. `charge` calls `self.save(&state)` after adding.

`save` writes `serde_json::to_string` to `memory.set_meta(&format!("spend:{}", state.day), &json)`.

Add, under `#[cfg(test)]`:

```rust
pub fn force_day(&self, day: &str) {
    let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
    if state.day != day {
        state.day = day.to_string();
        state.cost = Decimal::ZERO;
        state.tokens = 0;
        let snapshot = SpendSnapshot { cost: state.cost, tokens: state.tokens };
        if let Some(memory) = &self.persist {
            let _ = memory.set_meta(&format!("spend:{day}"), &serde_json::to_string(&snapshot).unwrap_or_default());
        }
    }
}
```

- [ ] **Step 4: Wire it in `runtime::init`**

```rust
let spend = Arc::new(
    SpendTracker::new(cfg.agent_daily_usd_cap, cfg.agent_usd_per_mtok_in, cfg.agent_usd_per_mtok_out)
        .with_persistence(memory.clone()),
);
```

- [ ] **Step 5: Run the tests**

Run: `cargo test --test spend`
Expected: PASS.

Run: `cargo test`
Expected: PASS.

- [ ] **Step 6: Commit**

```bash
git add src/agent/spend.rs src/agent/runtime.rs tests/spend.rs
git commit -m "fix(spend): persist the daily cap across restarts"
```

---

## Task 8: Bound the post-decision fan-out and the prompt prose

**Files:**
- Modify: `src/agent/loop.rs:59-118, 2561-2578, 398-420`
- Modify: `src/agent/workers.rs:69-89`
- Modify: `src/config.rs:114-180, 257-292`
- Modify: `.env.example`
- Test: `src/agent/loop.rs` tests, `tests/workers.rs`

**Interfaces:**
- Produces: `LoopConfig.decision_max_coins: usize` (default 2; `0` = no post-decision sensing).
- Produces: `fn decision_specs(decision: &QueenDecision, covered: &HashSet<&str>, max_coins: usize) -> Vec<WorkerSpec>`.
- Produces: `const MAX_FINDINGS_PROMPT_CHARS: usize = 1_200` in `workers.rs`.

- [ ] **Step 1: Write the failing tests**

In `tests/workers.rs`:

```rust
#[test]
fn a_long_memo_is_truncated_in_the_prompt_line() {
    let memo = WorkerMemo {
        name: "flow".into(),
        findings: "x".repeat(5_000),
        confidence: 0.5,
        ..Default::default()
    };
    let line = memo.prompt_line();
    assert!(line.contains('…'), "the truncation marker is missing");
    assert!(line.chars().count() < 1_400, "line length {}", line.chars().count());
}
```

In `src/agent/loop.rs`'s test module, add:

```rust
#[test]
fn decision_specs_stops_after_the_configured_coin_cap() {
    let decision = QueenDecision {
        actions: (0..5).map(|i| QueenIntent {
            action: Action::Open,
            coin: Some(format!("C{i}USDT")),
            ..open(100)
        }).collect(),
        rationale: "five names".into(),
    };
    let specs = decision_specs(&decision, &std::collections::HashSet::new(), 2);
    assert_eq!(specs.len(), 6, "two coins x three channels");
}
```

- [ ] **Step 2: Run them to confirm they fail**

Run: `cargo test --test workers a_long_memo`
Expected: FAIL — the line is 5,000 characters.

Run: `cargo test agent::loop::tests::decision_specs_stops`
Expected: FAIL — the signature takes two arguments.

- [ ] **Step 3: Implement the cap and the truncation**

`decision_specs`:

```rust
fn decision_specs(
    decision: &QueenDecision,
    covered: &std::collections::HashSet<&str>,
    max_coins: usize,
) -> Vec<WorkerSpec> {
    let mut specs = Vec::new();
    let mut coins: Vec<&str> = Vec::new();
    for intent in &decision.actions {
        let Some(coin) = intent.coin.as_deref() else { continue };
        if coin.is_empty() || covered.contains(coin) || coins.contains(&coin) { continue; }
        if coins.len() >= max_coins { break; }
        coins.push(coin);
        for channel in channels::coin_channels() {
            specs.push(channels::spec_for(channel, coin));
        }
    }
    specs
}
```

Update the call site in `cycle_with` to pass `self.cfg.decision_max_coins`. Add the `LoopConfig` field, the `Config` field parsed with `AGENT_DECISION_MAX_COINS` (default 2), and the runtime mapping. Document in `.env.example`:

```
# How many coins a single decision may add to the post-decision evidence
# sweep. Each coin costs three worker calls. 0 disables the sweep and every
# open then fails the evidence gate.
AGENT_DECISION_MAX_COINS=2
```

In `workers.rs`:

```rust
pub const MAX_FINDINGS_PROMPT_CHARS: usize = 1_200;

fn prompt_findings(findings: &str) -> String {
    if findings.chars().count() <= MAX_FINDINGS_PROMPT_CHARS {
        return findings.to_string();
    }
    let mut truncated: String = findings.chars().take(MAX_FINDINGS_PROMPT_CHARS).collect();
    truncated.push('…');
    truncated
}
```

Use `prompt_findings(&self.findings)` in `prompt_line`.

- [ ] **Step 4: Run the tests**

Run: `cargo test --test workers`
Expected: PASS.

Run: `cargo test agent::loop::tests::decision_specs_stops`
Expected: PASS.

Run: `cargo test`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add src/agent/loop.rs src/agent/workers.rs src/config.rs src/agent/runtime.rs .env.example tests/workers.rs
git commit -m "fix(agent): cap post-decision sensing and truncate memo prose"
```

---

## Task 9: Record what each cycle cost

**Files:**
- Modify: `src/db.rs:14-102`
- Modify: `src/agent/memory.rs`
- Modify: `src/agent/loop.rs:2177-2399`
- Test: `tests/memory.rs`, `src/agent/loop.rs` tests

**Interfaces:**
- Produces: a `queen_cycles` table: `id, ts, tokens, cost, duration_ms, actions, outcome`.
- Produces: `Memory::record_cycle(&self, tokens: u64, cost: Decimal, duration_ms: u64, actions: usize, outcome: &str) -> rusqlite::Result<i64>`.
- Produces: `Memory::recent_cycles(&self, n: usize) -> rusqlite::Result<Vec<CycleRow>>` with `CycleRow { ts, tokens, cost, duration_ms, actions, outcome }`.
- Produces: `fn cycle_cost(spend: Option<&SpendTracker>, tokens_before: u64, spent_before: Decimal) -> (u64, Decimal)` (private, unit-tested).

- [ ] **Step 1: Write the failing test**

In `tests/memory.rs`:

```rust
#[test]
fn a_cycle_cost_row_round_trips() {
    let m = Memory::in_memory().unwrap();
    m.record_cycle(1234, Decimal::new(42, 2), 900, 2, "act").unwrap();
    let rows = m.recent_cycles(1).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].tokens, 1234);
    assert_eq!(rows[0].cost, Decimal::new(42, 2));
    assert_eq!(rows[0].actions, 2);
    assert_eq!(rows[0].outcome, "act");
}
```

- [ ] **Step 2: Run it to confirm it fails**

Run: `cargo test --test memory a_cycle_cost_row_round_trips`
Expected: FAIL — `record_cycle` does not exist.

- [ ] **Step 3: Implement the table and the methods**

In `db.rs`'s `create_schema`, add:

```sql
CREATE TABLE IF NOT EXISTS queen_cycles (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    ts          INTEGER NOT NULL,
    tokens      INTEGER NOT NULL DEFAULT 0,
    cost        TEXT NOT NULL DEFAULT '0',
    duration_ms INTEGER NOT NULL DEFAULT 0,
    actions     INTEGER NOT NULL DEFAULT 0,
    outcome     TEXT NOT NULL DEFAULT ''
);
```

In `memory.rs`, add `CycleRow` and the two methods. `record_cycle` inserts `now()`, the values and the outcome. `recent_cycles` selects the newest `n`, `ORDER BY id DESC`, and parses `cost` with `Decimal`.

- [ ] **Step 4: Wire it into `run`**

In `QueenLoop::run`, around the `cycle_with` call:

```rust
let tokens_before = self.spend.as_ref().map_or(0, |s| s.tokens());
let spent_before = self.spend.as_ref().map_or(Decimal::ZERO, |s| s.spent());
let started = Instant::now();
let decision = self.cycle_with(venue.as_ref(), margin, review_due).await;
let (tokens, cost) = cycle_cost(self.spend.as_deref(), tokens_before, spent_before);
let outcome = if decision.actions.is_empty() { "hold" } else { "act" };
let _ = self.memory.record_cycle(
    tokens,
    cost,
    u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
    decision.actions.len(),
    outcome,
);
```

Add the helper:

```rust
fn cycle_cost(
    spend: Option<&SpendTracker>,
    tokens_before: u64,
    spent_before: Decimal,
) -> (u64, Decimal) {
    spend.map_or((0, Decimal::ZERO), |s| {
        (
            s.tokens().saturating_sub(tokens_before),
            (s.spent() - spent_before).max(Decimal::ZERO),
        )
    })
}
```

Add a unit test for `cycle_cost` with a `SpendTracker` in `src/agent/loop.rs`'s test module: charge between the two readings and assert the delta, including a negative delta clamping to zero.

A cycle that straddles UTC midnight records the post-roll delta (zero or the new day's spend), not a negative number. That is acceptable for v1; the spend counter itself is the authority, not this row.

- [ ] **Step 5: Run the tests**

Run: `cargo test --test memory --lib`
Expected: PASS.

Run: `cargo test`
Expected: PASS.

- [ ] **Step 6: Commit**

```bash
git add src/db.rs src/agent/memory.rs src/agent/loop.rs tests/memory.rs
git commit -m "feat(agent): record tokens, cost and duration per cycle"
```

---

## Task 10: The P0 regression stays fixed

**Files:**
- Test: `tests/loop.rs`
- Test: `tests/live_contract.rs` (only if the live protection invariant is not already covered there)

**Interfaces:**
- Consumes: Tasks 1-5. No production code.

- [ ] **Step 1: Add the 2026-11-04 19:46 replay**

In `tests/loop.rs`:

```rust
#[tokio::test]
async fn the_2026_11_04_hype_protection_change_is_refused() {
    let memory = Arc::new(Memory::in_memory().unwrap());
    let exec = Arc::new(RecordingExec {
        orders: Mutex::new(Vec::new()),
        decisions_at_call: Mutex::new(Vec::new()),
        memory: memory.clone(),
        price: Decimal::new(837, 1),
    });
    let decision = QueenDecision {
        actions: vec![QueenIntent {
            action: Action::Hold,
            coin: Some("HYPEUSDT".into()),
            side: Some(Side::Short),
            size_usd: None,
            leverage: None,
            stop_px: Some(Decimal::from(88)),
            take_profit_px: Some(Decimal::from(84)),
            edge_class: EdgeClass::Microstructure,
            thesis: "price ~87.5 below stop 88.0".into(),
            invalidation: String::new(),
            confidence: 0.55,
            evidence: Vec::new(),
        }],
        rationale: "HYPE short intact".into(),
    };
    let queen = build(memory.clone(), Box::new(FakeMaker(decision)), exec.clone(), true);
    queen.ledger.write().await.positions.insert(
        "HYPEUSDT".into(),
        Position {
            symbol: "HYPEUSDT".into(),
            side: Side::Short,
            qty: Decimal::new(-59, 2),
            entry: Decimal::new(84665, 3),
            leverage: 5.0,
            stop_px: Some(Decimal::new(865, 1)),
            take_profit_px: Some(Decimal::new(83, 0)),
        },
    );
    queen.marks.write().await.insert("HYPEUSDT".into(), Decimal::new(837, 1));
    queen.note_marks_now();

    queen.cycle(&StubVenue, Decimal::from(10_000)).await;

    let ledger = queen.ledger.read().await;
    let pos = &ledger.positions["HYPEUSDT"];
    assert_eq!(pos.stop_px, Some(Decimal::new(865, 1)), "the stop must not widen");
    assert_eq!(pos.take_profit_px, Some(Decimal::from(83)), "the take profit must not move");

    let protect = memory.recent_journal_kinds(&["protect"], 10).unwrap();
    assert!(protect.is_empty(), "a refused change must not be journaled as a protection update");
    let vetoes = memory.recent_journal_kinds(&["code_veto"], 10).unwrap();
    assert!(
        vetoes.iter().any(|row| row.text == "protection_widens_risk"),
        "the veto reason must be visible: {:?}",
        vetoes.iter().map(|row| row.text.as_str()).collect::<Vec<_>>()
    );
}
```

- [ ] **Step 2: Run it**

Run: `cargo test --test loop the_2026_11_04_hype_protection_change_is_refused`
Expected: PASS. If it fails, the failure names the missing gate; fix the production code, not the assertion.

- [ ] **Step 3: Add the live protection invariant if absent**

Check `tests/live_contract.rs` for a case that proves a failed stop placement closes the position reduce-only, and a reconcile re-applies protection. If it exists, run it. If it does not, add one test using the existing `StubVenue` pattern: `sync_protection` returns `Err` → the executor places a reduce-only close; assert one order, reduce-only, exit side.

Do not change live behavior in this task.

- [ ] **Step 4: Run the full suite**

Run: `cargo test`
Expected: PASS, including `loop`, `live_contract`, `parity`, `replay`.

- [ ] **Step 5: Commit**

```bash
git add tests/loop.rs tests/live_contract.rs
git commit -m "test(agent): pin the 2026-11-04 stale-price protection failure"
```

---

## Coverage Map

| Analysis recommendation | Task |
|---|---|
| 1. Show the mark in `positions()` | Task 1 |
| 2. Validate protection writes | Task 2, Task 10 |
| 3. Timestamp the prompt | Task 3 |
| 4. Deduplicate memos | Task 4 |
| 5. `set_protection` reports change | Task 5 |
| 6a. Retry safe failures | Task 6 |
| 6b. Persist spend | Task 7 |
| 7. Bound fan-out and prose; per-cycle cost | Task 8, Task 9 |
| 8. Enforce thesis/invalidation/lesson/edge rules | Phase 3 — requires owner decisions |
| 9. Confidence policy | Phase 3 — requires owner decisions |
| 10. Evolution policy | Phase 3 — requires owner decisions |
| 11. Model bake-off | Phase 2 — separate plan |
| 12. Live gate | Do not go live until this plan and Task 10 are green, plus a 30-day paper sample |

## Follow-On Plans (not this document)

**Phase 2 — `2026-11-05-queen-eval-harness.md`:** turn the archived traces into a replay set; score `beam`/low against `deepseek-v4.1-flash` on JSON validity, unknown-tool rate, channel-count accuracy, cost per decision, and validator outcomes; pick the thinker with data. This is independent of the code changes above.

**Phase 3 — decision memo, then plan:** six owner decisions before code:
1. Does memo confidence abstain, weight, or get deleted?
2. Is `open` required to carry a stop and a non-empty thesis/invalidation?
3. Do we add `invalidation_px` and force a review at the level?
4. Does a lesson get written on every close, by code or model?
5. Do losing edge classes get retired after N trades, and what is N?
6. Auto-approve or shadow A/B — and if shadow, fix trim-at-mark, position cap, min notional and the hard-coded promo metrics first.

Each answer becomes a small plan with its own tests. Do not implement them from this document.

## Self-Review

- **Spec coverage:** Tasks 1-9 implement recommendations 1-7; Task 10 pins the P0. Recommendations 8-12 are explicitly deferred to Phase 2/3 with reasons. No analysis finding is silently dropped.
- **Step scan:** Every step names a file, a signature or a test assertion. The long blocks are the tests, the position view (whose formulas the tests pin) and the protection policy (whose branch order is the decision); the rest are signatures and wiring.
- **Type consistency:** `PositionView`, `ProtectionDecision`, `ProtectionChange`, `context_pack(_, _, skip)`, `with_persistence`, `decision_specs(_, _, max_coins)` and `record_cycle` are used with the same names and arities in every task that touches them.
- **Review Focus:** Every line has an owning test: missing mark (Task 1), legitimate tighten (Task 2), dedup with an empty or short memo set (Task 4), no retry on 400/timeout (Task 6), persistence and midnight rollover (Task 7).
- **Proportion:** The plan is longer than the spec because it covers eleven files and ten gates, but the bodies are omitted except where branch order is the decision.
