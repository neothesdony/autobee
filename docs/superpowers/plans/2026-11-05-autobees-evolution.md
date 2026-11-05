# AutoBees Queen Self-Improvement Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use `superpowers:subagent-driven-development` or `superpowers:executing-plans` to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Give the Queen a closed learning loop — realised edge attribution drives both the next decision and the next playbook, and the promotion gate can judge an edge-thesis edit — plus a bounded engine self-diagnosis that surfaces its own repeated faults for repair.

**Architecture:** Extend the modules that already implement this design; do not add a parallel layer. `DecisionMaker`/`MarketApi`/`WorkerService`/`Judge` are already the seam the earlier draft called a "plugin system". `promote()` is deliberately "the Queen proposes; code promotes", so learning stays deterministic. No RL dependency: the house style is replay + a code gate. No in-process rewrite of Rust: a compiled binary cannot patch its own source, so "fix its own coding engine" is implemented as (a) self-diagnosis written to the journal/archive as a machine-readable defect report, and (b) an external agent consuming that report.

**Tech Stack:** Rust 2024 (MSRV 1.85), `rust_decimal`, `rusqlite`, `serde`, `axum` (dashboard feed), React/TS dashboard.

**Spec:** none exists for this work. The binding authorities are the existing modules named per task and `docs/superpowers/plans/2026-11-04-queen-truth-and-protection.md` for house conventions.

## Global Constraints

- Rust edition `2024`, `rust-version = "1.85"` (already set in `Cargo.toml`; do not change).
- `#![warn(clippy::all, clippy::pedantic)]` is enabled in `Cargo.toml`. New code must be clippy-clean; existing `#[allow(...)]` attributes show the accepted escape hatches.
- Every string persisted to the journal passes through `crate::redact::redact` (done inside `Memory::append_journal`; never bypass it with raw SQL).
- Decimal money never becomes `f64`; percentages are the only `f64` outputs.
- Tests live flat in `tests/*.rs` (e.g. `tests/evolution.rs`), unit tests may live in-module under `#[cfg(test)]`.
- New public modules must be declared `pub mod <name>;` in `src/agent/mod.rs`.
- No new crate dependencies.

## Review Focus

1. **Empty history** — a fresh account has zero closed trades. The attribution block must be empty, and the prompt must not gain a dangling header. Covered by `tests/attribution.rs::empty_history_renders_nothing`.
2. **Budget pressure** — `context_pack` is token-bounded and truncates. Attribution must not push calibration/memos out, and the tiny-budget call must still cap. Covered by `tests/memory.rs::context_pack_includes_edge_attribution`.
3. **Candidate that never trades** — still cannot win (existing rule in `maybe_evolve`). Covered by the existing `evolution_discards_candidate_that_never_trades`.
4. **Edge edit without a window win** — dropping a losing edge is a claim, not proof. Covered by `tests/evolution.rs::an_edge_thesis_edit_alone_does_not_promote`.
5. **Defect spam** — a persistent fault must produce one diagnosis per window, not one per cycle. Covered by `tests/diagnose.rs::a_repeated_fault_is_reported_once_per_window`.

---

## Task 1: Edge attribution over realised trades

**Files:**
- Create: `src/agent/attribution.rs`
- Modify: `src/agent/mod.rs` (declare the module)
- Test: `tests/attribution.rs`

**Interfaces:**
- Consumes: `crate::agent::metrics::ClosedTrade { coin, edge_class, pnl, ts, partial }`, `crate::agent::types::EdgeClass`.
- Produces:
  - `pub struct EdgeSummary { pub edge_class: EdgeClass, pub trades: usize, pub wins: usize, pub pnl: Decimal }`
  - `pub fn summarize(trades: &[ClosedTrade]) -> Vec<EdgeSummary>`
  - `pub fn render(summaries: &[EdgeSummary], max: usize) -> String`
  - `pub const MAX_RENDERED: usize = 6;`

**Rules the implementer cannot infer:**
- `wins` counts strictly positive `pnl` (`pnl > 0`); a break-even trade is not a win.
- `summarize` returns one row per `edge_class` present, sorted by `pnl` descending; ties break by `edge_class.as_str()` ascending, so the output is deterministic.
- `render` returns the empty string when `summaries` is empty. Otherwise:
  - header line: `EDGE ATTRIBUTION (realised, closed trades):`
  - one line per row, at most `max`: `- {edge}: {n} trades, net {sign}{pnl}, {pct}% win`
  - `sign` is `+` when `pnl >= 0`, otherwise nothing (`-` comes from the decimal itself)
  - `pnl` is `round_dp(2)` and always shows two decimal places (`rust_decimal` `round_dp(2)` does this)
  - `pct` is integer `wins * 100 / trades`
  - when `summaries.len() > max`, append `- ... {rest} more edge classes`
- `max == 0` renders the header and the omitted-count line only.

- [ ] **Step 1: Write the failing test** `tests/attribution.rs`

```rust
use autobees::agent::attribution::{render, summarize};
use autobees::agent::metrics::ClosedTrade;
use autobees::agent::types::EdgeClass;
use rust_decimal::Decimal;

fn trade(edge: EdgeClass, pnl: i64) -> ClosedTrade {
    ClosedTrade {
        coin: "BTCUSDT".into(),
        edge_class: edge,
        pnl: Decimal::from(pnl),
        ts: 0,
        partial: false,
    }
}

#[test]
fn summarises_net_and_win_rate_per_edge() {
    let trades = vec![
        trade(EdgeClass::Trend, 10),
        trade(EdgeClass::Trend, -4),
        trade(EdgeClass::Trend, 2),
        trade(EdgeClass::Funding, -5),
    ];
    let rows = summarize(&trades);
    let trend = rows.iter().find(|r| r.edge_class == EdgeClass::Trend).unwrap();
    assert_eq!((trend.trades, trend.wins, trend.pnl), (3, 2, Decimal::from(8)));
    let funding = rows.iter().find(|r| r.edge_class == EdgeClass::Funding).unwrap();
    assert_eq!((funding.trades, funding.wins, funding.pnl), (1, 0, Decimal::from(-5)));
}

#[test]
fn renders_in_pnl_order_with_a_header() {
    let text = render(&summarize(&[trade(EdgeClass::Funding, -5), trade(EdgeClass::Trend, 8)]), 6);
    assert_eq!(
        text,
        "EDGE ATTRIBUTION (realised, closed trades):\n\
         - trend: 1 trades, net +8.00, 100% win\n\
         - funding: 1 trades, net -5.00, 0% win"
    );
}

#[test]
fn empty_history_renders_nothing() {
    assert!(render(&summarize(&[]), 6).is_empty());
}

#[test]
fn caps_rows_and_counts_the_rest() {
    let trades: Vec<_> = [
        EdgeClass::Funding,
        EdgeClass::Basis,
        EdgeClass::Microstructure,
        EdgeClass::Trend,
        EdgeClass::MeanReversion,
        EdgeClass::News,
        EdgeClass::Other,
    ]
    .into_iter()
    .enumerate()
    .map(|(i, edge)| trade(edge, i64::try_from(i).unwrap()))
    .collect();
    let text = render(&summarize(&trades), 2);
    assert_eq!(text.lines().count(), 4, "{text}");
    assert!(text.ends_with("... 5 more edge classes"), "{text}");
}
```

- [ ] **Step 2: Run it and watch it fail**

Run: `cargo test --test attribution 2>&1 | tail -20`
Expected: `error[E0432]: unresolved import autobees::agent::attribution`.

- [ ] **Step 3: Implement `src/agent/attribution.rs` and declare it**

Add `pub mod attribution;` to `src/agent/mod.rs` (alphabetical: after `pub mod brain;`).

`src/agent/attribution.rs`:

```rust
use std::collections::HashMap;

use rust_decimal::Decimal;

use crate::agent::metrics::ClosedTrade;
use crate::agent::types::EdgeClass;

/// How many rows a rendered attribution block shows by default.
pub const MAX_RENDERED: usize = 6;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EdgeSummary {
    pub edge_class: EdgeClass,
    pub trades: usize,
    pub wins: usize,
    pub pnl: Decimal,
}

/// One row per edge class that actually closed a trade.
pub fn summarize(trades: &[ClosedTrade]) -> Vec<EdgeSummary> { /* accumulate, then sort */ }

/// The prompt block. Empty history renders nothing at all.
pub fn render(summaries: &[EdgeSummary], max: usize) -> String { /* see rules */ }
```

Implement the two bodies; the sort is `b.pnl.cmp(&a.pnl).then_with(|| a.edge_class.as_str().cmp(b.edge_class.as_str()))`, accumulation is a `HashMap<EdgeClass, EdgeSummary>`.

- [ ] **Step 4: Run the test and the module's lints**

Run: `cargo test --test attribution 2>&1 | tail -20`
Expected: `test result: ok. 4 passed`.

Run: `cargo clippy --all-targets -- -D warnings 2>&1 | tail -20`
Expected: no warnings from `attribution.rs`.

- [ ] **Step 5: Commit**

```bash
git add src/agent/attribution.rs src/agent/mod.rs tests/attribution.rs
git commit -m "feat(agent): attribute realised pnl and win rate per edge class"
```

---

## Task 2: Show attribution to the Queen in the context pack

**Files:**
- Modify: `src/agent/memory.rs` (`context_pack`, after the `CALIBRATION` block, before the memo budget check)
- Test: `tests/memory.rs`

**Interfaces:**
- Consumes: `crate::agent::attribution::{summarize, render, MAX_RENDERED}`, `Memory::closed_trades(limit)`.
- Produces: no new signature. `context_pack` output gains an `EDGE ATTRIBUTION ...` block whenever realised trades exist.

**Rules:**
- Read at most 500 trades: `self.closed_trades(500).unwrap_or_default()`. A read failure must not fail the pack.
- The block goes before the `max_chars` early-return, so it is truncated with everything else rather than crowding the journal.
- Place it immediately after the `CALIBRATION:` line and one blank line.
- Do not change `context_pack`'s signature.

- [ ] **Step 1: Write the failing test** — append to `tests/memory.rs`

```rust
#[test]
fn context_pack_includes_edge_attribution() {
    let m = mem();
    m.record_trade("BTCUSDT", "trend", rust_decimal::Decimal::from(25))
        .unwrap();
    m.record_trade("BTCUSDT", "funding", rust_decimal::Decimal::from(-10))
        .unwrap();

    let pack = m.context_pack(None, 2000, 0).unwrap();
    assert!(pack.contains("EDGE ATTRIBUTION"), "{pack}");
    assert!(pack.contains("trend: 1 trades, net +25.00, 100% win"), "{pack}");
    assert!(pack.contains("funding: 1 trades, net -10.00, 0% win"), "{pack}");

    // A pack with no realised trades must not grow a dangling header.
    let empty = mem();
    let pack = empty.context_pack(None, 2000, 0).unwrap();
    assert!(!pack.contains("EDGE ATTRIBUTION"), "{pack}");
}
```

- [ ] **Step 2: Run it and watch it fail**

Run: `cargo test --test memory context_pack_includes_edge_attribution 2>&1 | tail -20`
Expected: FAIL on the first `contains("EDGE ATTRIBUTION")` assertion.

- [ ] **Step 3: Implement in `context_pack`**

Immediately after the `CALIBRATION:` `push_str` block:

```rust
let trades = self.closed_trades(500).unwrap_or_default();
let attribution = crate::agent::attribution::render(
    &crate::agent::attribution::summarize(&trades),
    crate::agent::attribution::MAX_RENDERED,
);
if !attribution.is_empty() {
    out.push_str(&attribution);
    out.push_str("\n\n");
}
```

- [ ] **Step 4: Run the memory suite and the budget assertion**

Run: `cargo test --test memory 2>&1 | tail -20`
Expected: all pass, including `context_pack_includes_memory_and_respects_budget` (`tiny.chars().count() <= 16`).

- [ ] **Step 5: Commit**

```bash
git add src/agent/memory.rs tests/memory.rs
git commit -m "feat(agent): put realised edge attribution in the Queen's context"
```

---

## Task 3: Attribute shadow replay per edge and make the gate edge-aware

**Files:**
- Modify: `src/agent/evolution.rs` (`ShadowResult`, `shadow_run_with_fees`, `build_promo_metrics`)
- Test: `tests/evolution.rs`

**Interfaces:**
- `ShadowResult` gains `pub edge_pnl: HashMap<EdgeClass, Decimal>` (default empty).
- `build_promo_metrics(live, cand) -> PromoMetrics` now sets `edge_thesis_edit` from
  `pub fn dropped_losing_edge(live: &ShadowResult, cand: &ShadowResult) -> bool`.
- `promote()` is unchanged: an `edge_thesis_edit` still needs `shifted_window_win` to promote.

**Rules:**
- Per applied fill, attribute the **equity delta at the same marks**: `before = ledger.equity(step_marks)` before `apply_fill`, `after = ledger.equity(step_marks)` after; add `after - before` to `edge_pnl[intent.edge_class]`. This is exact (fees included) and needs no ledger changes.
- `dropped_losing_edge` is true when live lost money on at least one edge class (`pnl < 0`) and the candidate has **no entry at all** for that class.
- Do not change `promote`; do not add a new promotion rule beyond making the existing `edge_thesis_edit` field real.

- [ ] **Step 1: Write the failing tests** — append to `tests/evolution.rs`

```rust
#[test]
fn shadow_replay_attributes_pnl_to_the_edge_that_earned_it() {
    use autobees::agent::evolution::{shadow_run_with_fees, ShadowWindow};
    // (reuse the existing intent helpers in this file: one open, one close)
    let mut window = ShadowWindow::new(9, "candidate", 2);
    // ... record open@100 then close@110 exactly as shadow_window_is_full_and_evaluates does
    let (live, _cand) = window.evaluate(Decimal::from(1_000));
    let trend = live.edge_pnl.get(&EdgeClass::Trend).copied().unwrap_or_default();
    assert_eq!(trend, Decimal::from(10) - Decimal::new(44, 3), "fee at 4 bps twice on 100 then 110");
    let total: Decimal = live.edge_pnl.values().sum();
    assert_eq!(total, live.pnl, "attribution must account for the whole book");
}
```

Note for the implementer: `shadow_run_with_fees` is what `evaluate` uses; the existing test builds `ShadowWindow::new(2, ...)` without fees, so `fee_bps == 0` there and the delta is exactly `+10`.

```rust
fn book(pnl: i64, trades: usize, edges: &[(EdgeClass, i64)]) -> autobees::agent::evolution::ShadowResult {
    use autobees::agent::evolution::ShadowResult;
    let mut result = ShadowResult { pnl: Decimal::from(pnl), trades, ..Default::default() };
    for (edge, pnl) in edges {
        result.edge_pnl.insert(*edge, Decimal::from(*pnl));
    }
    result
}

#[test]
fn dropping_a_losing_edge_is_an_edge_thesis_edit() {
    use autobees::agent::evolution::{build_promo_metrics, promote, PromoteDecision};
    let live = book(-10, 2, &[(EdgeClass::Trend, -10)]);
    let cand = book(-5, 1, &[(EdgeClass::Funding, -5)]);
    let metrics = build_promo_metrics(&live, &cand);
    assert!(metrics.edge_thesis_edit);
    assert!(metrics.shifted_window_win);
    assert_eq!(promote(2, 1, &metrics), PromoteDecision::Promote);
}

#[test]
fn an_edge_thesis_edit_alone_does_not_promote() {
    use autobees::agent::evolution::{build_promo_metrics, promote, PromoteDecision};
    let live = book(-10, 2, &[(EdgeClass::Trend, -10)]);
    let cand = book(-20, 1, &[(EdgeClass::Funding, -20)]);
    let metrics = build_promo_metrics(&live, &cand);
    assert!(metrics.edge_thesis_edit);
    assert!(!metrics.shifted_window_win);
    assert_eq!(promote(2, 1, &metrics), PromoteDecision::Discard);
}

#[test]
fn keeping_a_losing_edge_is_not_an_edit() {
    use autobees::agent::evolution::build_promo_metrics;
    let live = book(-10, 2, &[(EdgeClass::Trend, -10)]);
    let cand = book(5, 1, &[(EdgeClass::Trend, 5)]);
    assert!(!build_promo_metrics(&live, &cand).edge_thesis_edit);
}
```

- [ ] **Step 2: Run them and watch them fail**

Run: `cargo test --test evolution 2>&1 | tail -30`
Expected: `no field edge_pnl` / `no function dropped_losing_edge` compile errors.

- [ ] **Step 3: Implement in `src/agent/evolution.rs`**

- Add `pub edge_pnl: HashMap<EdgeClass, Decimal>` to `ShadowResult` (import `EdgeClass` from `crate::agent::types`).
- In `shadow_run_with_fees`, compute before/after equity around each `apply_fill` and accumulate.
- Add `dropped_losing_edge` and set `edge_thesis_edit` in `build_promo_metrics`.

- [ ] **Step 4: Run the full evolution and loop suites**

Run: `cargo test --test evolution 2>&1 | tail -20`
Run: `cargo test --test loop 2>&1 | tail -20`
Expected: both green; `evolution_promotes_a_better_candidate` and `evolution_discards_candidate_that_never_trades` unchanged.

- [ ] **Step 5: Commit**

```bash
git add src/agent/evolution.rs tests/evolution.rs
git commit -m "feat(agent): attribute shadow pnl per edge and gate on edge-thesis edits"
```

---

## Task 4: Bounded engine self-diagnosis

**Files:**
- Create: `src/agent/diagnose.rs`
- Modify: `src/agent/mod.rs` (declare the module)
- Modify: `src/agent/loop.rs` (call the diagnosis after `archive_metrics` in `cycle_with`; write the archive artifact)
- Test: `tests/diagnose.rs`

**Interfaces:**
- Consumes: `crate::agent::memory::{JournalEntry, Memory}`, `crate::archive::Archive`, `crate::events::EventBus`.
- Produces:
  - `pub struct Fault { pub reason: String, pub count: i64 }`
  - `pub struct Diagnosis { pub code: String, pub count: i64, pub action: &'static str }`
  - `pub fn summarize(entries: &[JournalEntry], window_secs: i64, now: i64, min_count: i64) -> Vec<Fault>`
  - `pub fn action_for(reason: &str) -> &'static str`
  - `pub fn render(faults: &[Fault]) -> String`
  - `QueenLoop::diagnose(&self)` (private, `async fn`)

**Rules:**
- A "fault" is a `code_veto` journal entry at or after `now - window_secs`. Group by exact `text` — the call sites use code-authored constant strings.
- A fault is reported when `count >= min_count` and `min_count >= 1`.
- Sort faults by `count` descending, then `reason` ascending.
- `action_for` maps by substring, checked in this order:
  - `"reconcil"` or `"venue book"` → `"check venue reconciliation; new risk stays refused until green"`
  - `"stale"` or `"mark"` → `"inspect the mark feed and AGENT_TICK_SECS"`
  - `"stop"` or `"protect"` → `"inspect guard sync and resting venue orders"`
  - `"margin"` or `"notional"` or `"leverage"` → `"review sizing against venue limits"`
  - otherwise → `"inspect the veto and the playbook risk_model"`
- `render` produces one line per fault: `- {count}x {reason} → {action}`; empty input renders nothing.
- `QueenLoop::diagnose` reads `recent_journal_kinds(&["code_veto"], 200)`, uses `self.cfg.review_secs` as the window (floor 60s), `min_count = 3`, and for each fault:
  - appends a journal entry of kind `engine_defect` with the rendered line,
  - publishes `"engine_defect"` on the bus,
  - writes `diagnostics/defects-{unix_ts}.json` to the archive when one is set (pretty JSON array of `{reason, count, action}`).
- Dedup: before emitting, read `memory.meta("diagnosis:last:{reason}")`; skip when its timestamp is newer than `now - window_secs`; after emitting, `set_meta` it to `now`. The meta key is `reason` with every character outside `[a-z0-9]` replaced by `_`, truncated to 120 chars.

- [ ] **Step 1: Write the failing tests** `tests/diagnose.rs`

```rust
use autobees::agent::diagnose::{action_for, render, summarize};
use autobees::agent::memory::JournalEntry;

fn veto(ts: i64, text: &str) -> JournalEntry {
    JournalEntry {
        id: ts,
        ts,
        kind: "code_veto".into(),
        coin: Some("BTCUSDT".into()),
        text: text.into(),
        tags: String::new(),
        decision_id: None,
    }
}

#[test]
fn only_faults_at_or_above_the_threshold_are_reported() {
    let now = 1_000;
    let entries = vec![
        veto(990, "venue book not reconciled"),
        veto(995, "venue book not reconciled"),
        veto(999, "venue book not reconciled"),
        veto(998, "stop too close to mark"),
        veto(900, "venue book not reconciled"), // outside the window
    ];
    let faults = summarize(&entries, 60, now, 3);
    assert_eq!(faults.len(), 1);
    assert_eq!(faults[0].reason, "venue book not reconciled");
    assert_eq!(faults[0].count, 3);
}

#[test]
fn a_repeated_fault_renders_one_actionable_line() {
    let faults = summarize(
        &[veto(990, "venue book not reconciled"), veto(995, "venue book not reconciled")],
        60,
        1_000,
        2,
    );
    assert_eq!(
        render(&faults),
        "- 2x venue book not reconciled → check venue reconciliation; new risk stays refused until green"
    );
}

#[test]
fn unrelated_reasons_get_the_generic_action() {
    assert_eq!(action_for("evidence below quorum"), "inspect the veto and the playbook risk_model");
    assert_eq!(action_for("venue book not reconciled"), "check venue reconciliation; new risk stays refused until green");
}
```

- [ ] **Step 2: Run them and watch them fail**

Run: `cargo test --test diagnose 2>&1 | tail -20`
Expected: `unresolved import autobees::agent::diagnose`.

- [ ] **Step 3: Implement `src/agent/diagnose.rs` and declare it**

Add `pub mod diagnose;` to `src/agent/mod.rs` (after `channels`). Implement the four pure functions exactly per the rules above.

- [ ] **Step 4: Wire `QueenLoop::diagnose`**

In `src/agent/loop.rs`, at the end of `cycle_with` (after `self.archive_metrics().await;`), call `self.diagnose().await;`. Implement:

```rust
async fn diagnose(&self) {
    let now = chrono::Utc::now().timestamp();
    let window = i64::try_from(self.cfg.review_secs.max(60)).unwrap_or(60);
    let entries = self
        .memory
        .recent_journal_kinds(&["code_veto"], 200)
        .unwrap_or_default();
    let faults = diagnose::summarize(&entries, window, now, 3);
    for fault in faults {
        let key = format!("diagnosis:last:{}", diagnose::meta_key(&fault.reason));
        if let Ok(Some(last)) = self.memory.meta(&key) {
            if last.parse::<i64>().is_ok_and(|ts| ts > now - window) {
                continue;
            }
        }
        let line = diagnose::render(std::slice::from_ref(&fault));
        let _ = self.memory.append_journal("engine_defect", None, &line, "engine", None);
        let _ = self.memory.set_meta(&key, &now.to_string());
        self.bus.publish(
            "engine_defect",
            serde_json::json!({ "reason": fault.reason, "count": fault.count, "action": diagnose::action_for(&fault.reason) }),
        );
        if let Some(archive) = &self.archive {
            archive.write_json(
                &format!("diagnostics/defects-{now}.json"),
                &serde_json::json!([{ "reason": fault.reason, "count": fault.count, "action": diagnose::action_for(&fault.reason) }]),
            );
        }
    }
}
```

Add `pub fn meta_key(reason: &str) -> String` to `diagnose.rs` with the sanitising rule above and a unit test in the same file.

- [ ] **Step 5: Run the diagnose and loop suites**

Run: `cargo test --test diagnose 2>&1 | tail -20`
Run: `cargo test --test loop 2>&1 | tail -20`
Expected: green.

- [ ] **Step 6: Commit**

```bash
git add src/agent/diagnose.rs src/agent/mod.rs src/agent/loop.rs tests/diagnose.rs
git commit -m "feat(agent): diagnose repeated engine faults into an actionable report"
```

---

## Task 5: Surface diagnoses on the board

**Files:**
- Modify: `src/snapshot.rs` (`Snapshot` field)
- Modify: `src/agent/loop.rs` (`refresh_snapshot`)
- Modify: `dashboard/src/useFeed.ts` (`Snapshot` type)
- Modify: `dashboard/src/components/EvidenceColumn.tsx` (card)
- Test: `tests/cards.rs`

**Interfaces:**
- Consumes: journal kind `engine_defect`.
- Produces: `Snapshot::engine_defects: Vec<JournalEntry>` in Rust and TS; a `Self-diagnosis` card in `evidenceCards`.

**Rules:**
- Rust: `#[serde(default)] pub engine_defects: Vec<JournalEntry>` so an older payload still deserialises.
- `refresh_snapshot`: `snap.engine_defects = self.memory.recent_journal_kinds(&["engine_defect"], 4).unwrap_or_default();`
- TS: `engine_defects: JournalEntry[];`
- Card: mirror `RejectsCard`; eyebrow `self-diagnosis`, value `rows.length`, sub `reported by the engine`, tone `amber` if `ui.tsx` defines it, otherwise `red`.

- [ ] **Step 1: Write the failing test** — append to `tests/cards.rs`

```rust
#[test]
fn snapshot_carries_engine_defects() {
    // Follow the existing snapshot-building helper in this file.
    let mut snap = autobees::snapshot::Snapshot::default();
    snap.engine_defects = vec![autobees::agent::memory::JournalEntry {
        id: 1,
        ts: 0,
        kind: "engine_defect".into(),
        coin: None,
        text: "- 3x venue book not reconciled → check venue reconciliation".into(),
        tags: "engine".into(),
        decision_id: None,
    }];
    let json = serde_json::to_value(&snap).unwrap();
    assert_eq!(json["engine_defects"][0]["kind"], "engine_defect");
}
```

- [ ] **Step 2: Run it and watch it fail**

Run: `cargo test --test cards snapshot_carries_engine_defects 2>&1 | tail -20`
Expected: `no field engine_defects`.

- [ ] **Step 3: Implement the Rust field and the snapshot read**

- [ ] **Step 4: Run the cards suite**

Run: `cargo test --test cards 2>&1 | tail -20`
Expected: green.

- [ ] **Step 5: Implement the dashboard type and card, then type-check**

Run: `cd dashboard && npm run build 2>&1 | tail -20`
Expected: `built in` with no TypeScript errors. If the dashboard build is unavailable (missing `node_modules`), report that and leave the TS change unverified — do not claim it passes.

- [ ] **Step 6: Commit**

```bash
git add src/snapshot.rs src/agent/loop.rs dashboard/src/useFeed.ts dashboard/src/components/EvidenceColumn.tsx tests/cards.rs
git commit -m "feat(dashboard): show the engine's own diagnosis on the board"
```

---

## Final Review

- Full suite: `cargo test --quiet 2>&1 | tail -25` — every target green.
- Lints: `cargo clippy --all-targets -- -D warnings 2>&1 | tail -20` — clean.
- Spec coverage: attribution (T1), decision-visible learning (T2), promotion-visible learning (T3), engine self-diagnosis (T4), operator visibility (T5).
- Review Focus tests exist in the named tasks.
