# Calibration Gate Recovery Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Replace the self-locking pooled-Brier veto with a windowed, class-scoped, skill-based verdict that sizes a degraded open down instead of refusing it, so the gate can never starve the sample it is judged on.

**Architecture:** Three changes to existing modules, bottom-up. `queen_calibration` grows an `edge_class` and every real exit writes it (Task 1). `Memory` gains a newest-N-rows, class-filtered read that falls back to the unfiltered window while a class is short of samples (Task 2). `gate.rs` swaps the absolute `Brier > 0.25` check for `Brier > base_rate*(1-base_rate) + 0.05` and returns a verdict — Allow or Probe at 25% of the intended notional (Task 3). `execute.rs` applies the verdict: a degraded **open** is sized down and journalled as `calibration_probe`; a degraded **add** is still refused (Task 4).

**Tech Stack:** Rust 2024 (MSRV 1.85), `rusqlite`, `rust_decimal`, `serde`, `tokio`, `thiserror`.

**Spec:** none exists. The binding authorities are `docs/superpowers/plans/2026-11-05-autobees-evolution.md` for house conventions and the engine-defect evidence in the investigation of 2026-11-20 (journal id 8514: `3x gate: pooled Brier 0.295 > 0.250`).

## Global Constraints

- Rust edition `2024`, `rust-version = "1.85"` (already in `Cargo.toml`; do not change).
- `[lints.clippy] all = "warn"`, `pedantic = "warn"` — new code must be clippy-clean.
- No new crate dependencies.
- Run every Cargo command with `--jobs 2` (the workspace must stay under 50% CPU/RAM).
- Every journal write goes through `Memory::append_journal` (it redacts); never insert journal rows with raw SQL.
- Money is `Decimal`; `f64` is only for probabilities and ratios.
- Unit tests live in-module under `#[cfg(test)]`; integration tests are flat in `tests/*.rs`.
- `tests/gate.rs` already exists and tests the *perception* gate. The new integration file is `tests/entry_gate.rs`.
- Do not edit `dashboard/src/components/EvidenceColumn.tsx` or `dashboard/src/styles.css`; they carry uncommitted owner work. The probe reaches the board through `recent_activity`, which reads every journal kind, so no dashboard change is needed.

## Review Focus

1. **Pre-migration rows carry `other`** — a `trend` read on the existing database returns zero rows, and an empty sample must not read as a clean record. Covered by `the_gate_read_falls_back_to_all_classes_before_the_class_has_samples` (Task 2).
2. **A probe below the venue minimum** — 25% of a small intended size can fall under `min_notional`; that must be an ordinary validation refusal, not a panic and not a phantom order. Covered by `a_probe_below_the_venue_minimum_is_a_normal_refusal` (Task 4).
3. **A degraded add** — the playbook says never add to a decayed edge, so `Add` must keep the hard refusal even though `Open` probes. Covered by `an_add_to_a_degraded_edge_is_still_refused` (Task 4).
4. **Same-second timestamps** — the window is `ORDER BY ts DESC LIMIT n`; ties must resolve deterministically or the gate's input changes run to run. Covered by `the_window_is_deterministic_when_timestamps_tie` (Task 2).
5. **A recovered record** — once the window is calibrated, the gate must restore full size rather than stay capped. Covered by `a_full_size_open_survives_a_clean_record` (Task 4).

---

## Task 1: Record the edge class on every calibration sample

**Files:**
- Modify: `src/db.rs:109-115` (table), `src/db.rs:190-205` (migration block)
- Modify: `src/agent/memory.rs:181-193` (doc on `CalibrationPool`), `src/agent/memory.rs:889-899` (`append_calibration`)
- Modify: `src/agent/book.rs:376-380`
- Modify: `src/agent/reconciler.rs:550-556`
- Test: `src/db.rs` (in-module), `src/agent/memory.rs` (in-module)

**Interfaces:**
- Consumes: `crate::agent::types::EdgeClass::as_str()`, `Memory::mode`.
- Produces:
  - `queen_calibration.edge_class TEXT NOT NULL DEFAULT 'other'`
  - `pub fn append_calibration_for(&self, edge_class: &str, said: f64, realised: f64, brier: f64) -> rusqlite::Result<()>`
  - `pub fn append_calibration(&self, said: f64, realised: f64, brier: f64) -> rusqlite::Result<()>` (unchanged signature; records `other`, for fixtures and legacy callers)
  - `pub fn calibration_classes(&self) -> rusqlite::Result<Vec<String>>` (this mode's distinct classes, for the test and the board)

**Rules the implementer cannot infer:**
- Add the column to the `CREATE TABLE IF NOT EXISTS queen_calibration` body **and** to the existing migration loop at `src/db.rs:190-205`, as `("queen_calibration", "edge_class", "TEXT NOT NULL DEFAULT 'other'")`.
- Existing rows keep `other` on purpose. Do not backfill from `queen_trades`; the join is not reliable and Task 2 handles the shortfall.
- `append_calibration` delegates to `append_calibration_for("other", …)` so the ~29 existing fixture call sites in `src/` and `tests/` keep compiling unchanged.
- Both production exits already hold the class: `book.rs` and `reconciler.rs` compute `let (edge, stated) = thesis_edge(…)`. Pass `edge.as_str()`.
- `EdgeClass::Other.as_str()` is `"other"`, matching the column default.

- [ ] **Step 1: Write the failing in-module test** `src/agent/memory.rs`, in the existing `mod tests`

```rust
#[test]
fn a_calibration_sample_carries_its_edge_class() {
    let memory = Memory::in_memory().unwrap();
    memory
        .append_calibration_for("trend", 0.6, 1.0, 0.16)
        .unwrap();
    memory
        .append_calibration_for("mean-reversion", 0.5, 0.0, 0.25)
        .unwrap();
    let classes = memory.calibration_classes().unwrap();
    assert!(classes.contains(&"trend".to_string()), "{classes:?}");
    assert!(classes.contains(&"mean-reversion".to_string()), "{classes:?}");
}
```

- [ ] **Step 2: Write the failing migration test** `src/db.rs`, in `mod tests`

```rust
#[test]
fn an_old_calibration_table_gains_the_edge_class_column() {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(
        "CREATE TABLE queen_calibration (
            mode TEXT NOT NULL DEFAULT 'paper',
            ts INTEGER NOT NULL,
            said REAL NOT NULL,
            realised REAL NOT NULL,
            brier REAL NOT NULL
        );",
    )
    .unwrap();
    create_schema(&conn).unwrap();
    assert!(column_exists(&conn, "queen_calibration", "edge_class").unwrap());
    conn.execute(
        "INSERT INTO queen_calibration (ts, said, realised, brier) VALUES (1, 0.5, 0.0, 0.25)",
        [],
    )
    .unwrap();
    let class: String = conn
        .query_row("SELECT edge_class FROM queen_calibration", [], |r| r.get(0))
        .unwrap();
    assert_eq!(class, "other", "an unclassifiable old row is other, not trend");
}
```

- [ ] **Step 3: Run both tests and confirm they fail**

Run: `cargo test --jobs 2 --lib edge_class`
Expected: FAIL — `no method named append_calibration_for` / `no method named calibration_classes`; `no column named edge_class`.

- [ ] **Step 4: Add the column and the class-aware writer**

In `src/db.rs`, add `edge_class TEXT NOT NULL DEFAULT 'other'` to the `queen_calibration` table body and the migration tuple. In `src/agent/memory.rs`:

```rust
pub fn append_calibration_for(
    &self,
    edge_class: &str,
    said: f64,
    realised: f64,
    brier: f64,
) -> rusqlite::Result<()> {
    let conn = self.guard();
    conn.execute(
        "INSERT INTO queen_calibration (mode, ts, said, realised, brier, edge_class)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![self.mode, now(), said, realised, brier, edge_class],
    )?;
    Ok(())
}

pub fn append_calibration(&self, said: f64, realised: f64, brier: f64) -> rusqlite::Result<()> {
    self.append_calibration_for("other", said, realised, brier)
}
```

Add the read used by the test:

```rust
/// The distinct edge classes present in this mode's calibration rows.
pub fn calibration_classes(&self) -> rusqlite::Result<Vec<String>> {
    let conn = self.guard();
    let mut stmt = conn.prepare(
        "SELECT DISTINCT edge_class FROM queen_calibration WHERE mode = ?1 ORDER BY edge_class",
    )?;
    let rows = stmt.query_map(params![self.mode], |row| row.get(0))?;
    rows.collect()
}
```

- [ ] **Step 5: Point both production exits at the class-aware writer**

`src/agent/book.rs` — replace `append_calibration(confidence, realised, brier)` with
`append_calibration_for(edge.as_str(), confidence, realised, brier)`.

`src/agent/reconciler.rs` — same replacement; `edge` is already bound by `thesis_edge`.

- [ ] **Step 6: Run the tests and the touched suites**

Run: `cargo test --jobs 2 --lib`
Expected: PASS.
Run: `cargo test --jobs 2 --test cards --test tools`
Expected: PASS (the fixture calls still compile through the old signature).

- [ ] **Step 7: Commit**

```bash
git add src/db.rs src/agent/memory.rs src/agent/book.rs src/agent/reconciler.rs
git commit -m "feat(memory): record the edge class on every calibration sample"
```

---

## Task 2: Windowed, class-scoped calibration reads

**Files:**
- Modify: `src/agent/memory.rs:1120-1175` (`calibration_stats`, `pooled_calibration`)
- Test: `src/agent/memory.rs` (in-module)

**Interfaces:**
- Consumes: `queen_calibration.edge_class` from Task 1; `Memory::mode`, `Memory::paper_weight`.
- Produces:
  - `pub const CALIBRATION_WINDOW_ROWS: usize = 30;`
  - `pub fn pooled_calibration_for(&self, edge_class: &str, rows: usize) -> rusqlite::Result<CalibrationPool>`
  - `pub fn calibration_for_gate(&self, edge_class: &str, rows: usize, min_rows: i64) -> rusqlite::Result<CalibrationPool>`
  - `pooled_calibration(&self)` keeps its exact signature and cumulative, all-class semantics.
  - The unfiltered window used by the fallback is the private helper, not a third public method.

**Rules the implementer cannot infer:**
- The window is the newest `rows` rows per mode, ordered `ts DESC, rowid DESC` so same-second rows resolve deterministically.
- `pooled_calibration_for` blends paper exactly like `pooled_calibration` does today: a `paper` handle never blends; a weight of `0.0` reads its own mode alone.
- `calibration_for_gate` returns the class-scoped read when `live_samples >= min_rows`, otherwise the unfiltered window. The fallback is what makes Task 1's unclassified history safe: a class read with no rows must not read as a clean record.
- The inner query, identical in every read:

```sql
SELECT COUNT(*),
       COALESCE(SUM(CASE WHEN realised > 0 THEN 1 ELSE 0 END), 0),
       COALESCE(AVG(brier), 0)
FROM (SELECT realised, brier FROM queen_calibration
      WHERE mode = ?1 AND (?2 IS NULL OR edge_class = ?2)
      ORDER BY ts DESC, rowid DESC LIMIT ?3)
```

Bind `None::<&str>` for the unfiltered read and `i64::MAX` for "no limit".

- [ ] **Step 1: Write the failing tests** `src/agent/memory.rs`, in `mod tests`

```rust
#[test]
fn a_class_read_ignores_other_classes() {
    let memory = Memory::in_memory().unwrap();
    for _ in 0..5 {
        memory
            .append_calibration_for("trend", 0.6, 0.0, 0.36)
            .unwrap();
    }
    for _ in 0..7 {
        memory
            .append_calibration_for("mean-reversion", 0.5, 1.0, 0.25)
            .unwrap();
    }
    let trend = memory.pooled_calibration_for("trend", 30).unwrap();
    assert_eq!(trend.live_samples, 5);
    assert!((trend.effective_brier - 0.36).abs() < 1e-9);
    let mr = memory
        .pooled_calibration_for("mean-reversion", 30)
        .unwrap();
    assert_eq!(mr.live_samples, 7);
}

#[test]
fn the_window_keeps_only_the_newest_rows() {
    let memory = Memory::in_memory().unwrap();
    for _ in 0..10 {
        memory.append_calibration_for("trend", 0.6, 0.0, 0.9).unwrap();
    }
    for _ in 0..5 {
        memory
            .append_calibration_for("trend", 0.6, 1.0, 0.1)
            .unwrap();
    }
    let window = memory.pooled_calibration_for("trend", 5).unwrap();
    assert_eq!(window.live_samples, 5, "the newest five only");
    assert_eq!(window.live_hits, 5);
    assert!((window.effective_brier - 0.1).abs() < 1e-9);
}

#[test]
fn the_window_is_deterministic_when_timestamps_tie() {
    let memory = Memory::in_memory().unwrap();
    // All rows land in the same second; rowid breaks the tie.
    for _ in 0..8 {
        memory.append_calibration_for("trend", 0.6, 0.0, 0.36).unwrap();
    }
    for _ in 0..4 {
        memory.append_calibration_for("trend", 0.6, 1.0, 0.16).unwrap();
    }
    let first = memory.pooled_calibration_for("trend", 6).unwrap();
    let second = memory.pooled_calibration_for("trend", 6).unwrap();
    assert_eq!(first, second);
    assert_eq!(
        first.live_hits, 4,
        "the newest four wins are inside the window"
    );
}

#[test]
fn the_gate_read_falls_back_to_all_classes_before_the_class_has_samples() {
    let memory = Memory::in_memory().unwrap();
    for _ in 0..5 {
        memory
            .append_calibration_for("trend", 0.6, 0.0, 0.36)
            .unwrap();
    }
    for _ in 0..20 {
        memory.append_calibration_for("other", 0.5, 0.0, 0.25).unwrap();
    }
    let scoped = memory.calibration_for_gate("trend", 30, 20).unwrap();
    assert_eq!(
        scoped.live_samples, 25,
        "five trend rows are too few; the gate reads the unfiltered window"
    );
    for _ in 0..15 {
        memory
            .append_calibration_for("trend", 0.6, 0.0, 0.36)
            .unwrap();
    }
    let scoped = memory.calibration_for_gate("trend", 30, 20).unwrap();
    assert_eq!(scoped.live_samples, 20, "now the class owns enough history");
}
```

- [ ] **Step 2: Run the tests and confirm they fail**

Run: `cargo test --jobs 2 --lib`
Expected: FAIL — `no method named pooled_calibration_for` / `no method named calibration_for_gate`.

- [ ] **Step 3: Implement the reads**

Replace `calibration_stats` with a parameterised private `calibration_stats_of(mode, class: Option<&str>, rows: Option<usize>)` using the SQL above, and add:

```rust
pub const CALIBRATION_WINDOW_ROWS: usize = 30;

pub fn pooled_calibration_for(&self, edge_class: &str, rows: usize) -> rusqlite::Result<CalibrationPool>
pub fn calibration_for_gate(&self, edge_class: &str, rows: usize, min_rows: i64) -> rusqlite::Result<CalibrationPool>
```

`pooled_calibration()` becomes `self.pool(None, None)`, preserving today's numbers exactly.

- [ ] **Step 4: Run the tests and the existing calibration suite**

Run: `cargo test --jobs 2 --lib`
Expected: PASS, including `a_live_handle_blends_paper_at_the_configured_weight` and `weight_zero_is_the_old_number` unchanged.

- [ ] **Step 5: Commit**

```bash
git add src/agent/memory.rs
git commit -m "feat(memory): read calibration over a window, scoped by edge class"
```

---

## Task 3: Skill-based calibration verdict

**Files:**
- Modify: `src/agent/gate.rs:15-50` (constants and `GateReject`), `src/agent/gate.rs:100-130` (`calibration_gate`)
- Test: `src/agent/gate.rs` (in-module, replace the three `calibration_gate_*` brier tests)

**Interfaces:**
- Consumes: `CalibrationPool` (fields `live_samples`, `live_hits`, `effective_samples`, `effective_hits`, `effective_brier`), `MIN_TREND_WIN_RATE`, `MIN_LIVE_SAMPLES_FOR_WIN_RATE_GATE`.
- Produces:
  - `pub const MIN_BRIER_SKILL_MARGIN: f64 = 0.05;`
  - `pub fn probe_fraction() -> Decimal` → `Decimal::new(25, 2)`
  - `pub enum CalibrationVerdict { Allow, Probe { fraction: Decimal, reason: GateReject } }`
  - `pub fn calibration_verdict(pool: &CalibrationPool, class: &str) -> CalibrationVerdict`
  - `calibration_gate(pool, class) -> Result<(), GateReject>` keeps its signature and now returns the skill failure.

**Rules the implementer cannot infer:**
- The check order is: `class != "trend"` → `Ok`; `live_samples < 20` → `Ok`; skill → `Err`; win rate → `Err`.
- The skill check uses the **effective** (blended) population for both sides:
  `let base_rate = effective_hits / effective_samples;`
  `let baseline = base_rate * (1.0 - base_rate);`
  `if effective_brier > baseline + MIN_BRIER_SKILL_MARGIN { Err(BrierAboveBaseline { … }) }`.
  Guard `effective_samples == 0.0` as `Ok`.
- The win-rate branch stays live-only and unchanged in threshold: `live_samples >= 20 && live_hits/live_samples < MIN_TREND_WIN_RATE`.
- Replace `GateReject::BrierTooHigh` with:

```rust
#[error("Brier {brier:.3} exceeds the {base_rate:.3} base rate by {excess:.3} (margin 0.050) — confidence uncalibrated")]
BrierAboveBaseline { brier: f64, base_rate: f64, excess: f64 },
```

- `calibration_verdict` maps `Ok(())` → `Allow`, `Err(reason)` → `Probe { fraction: probe_fraction(), reason }`.
- `GateReject` must gain `Clone, PartialEq` in its derive list so `CalibrationVerdict` can derive `PartialEq` and the tests can `assert_eq!` a verdict. Its fields are `f64`, `String` and `i64`, all `PartialEq`.
- `gate.rs` gains `use rust_decimal::Decimal;`; the test module already has it but the module body only imports `ToPrimitive`.

- [ ] **Step 1: Replace the brier tests with the failing ones** `src/agent/gate.rs`, in `mod tests`

```rust
#[test]
fn an_overconfident_window_becomes_a_probe_not_a_refusal() {
    let pool = CalibrationPool {
        live_samples: 22,
        live_hits: 5,
        effective_samples: 22.0,
        effective_hits: 5.0,
        effective_brier: 0.3145,
        ..Default::default()
    };
    match calibration_verdict(&pool, "trend") {
        CalibrationVerdict::Probe { fraction, reason } => {
            assert_eq!(fraction, Decimal::new(25, 2));
            assert!(matches!(reason, GateReject::BrierAboveBaseline { .. }));
        }
        CalibrationVerdict::Allow => panic!("a 0.139 excess must not read as calibrated"),
    }
}

#[test]
fn a_brier_above_025_alone_no_longer_vetoes() {
    // 9 wins in 20 at 0.55 said: Brier 0.2575, base rate 0.45, baseline 0.2475.
    // The old absolute threshold refused this; a 0.010 excess is noise.
    let pool = CalibrationPool {
        live_samples: 20,
        live_hits: 9,
        effective_samples: 20.0,
        effective_hits: 9.0,
        effective_brier: 0.2575,
        ..Default::default()
    };
    assert_eq!(calibration_verdict(&pool, "trend"), CalibrationVerdict::Allow);
}

#[test]
fn a_calibrated_window_allows_full_size() {
    // 16 wins in 30 at 0.55: Brier 0.2492, base rate 0.533, baseline 0.2489.
    let pool = CalibrationPool {
        live_samples: 30,
        live_hits: 16,
        effective_samples: 30.0,
        effective_hits: 16.0,
        effective_brier: 0.2492,
        ..Default::default()
    };
    assert_eq!(calibration_verdict(&pool, "trend"), CalibrationVerdict::Allow);
}

#[test]
fn a_short_record_allows_full_size() {
    let pool = CalibrationPool {
        live_samples: 5,
        live_hits: 0,
        effective_samples: 5.0,
        effective_hits: 0.0,
        effective_brier: 0.9,
        ..Default::default()
    };
    assert_eq!(calibration_verdict(&pool, "trend"), CalibrationVerdict::Allow);
}

#[test]
fn a_non_trend_class_is_never_capped() {
    let pool = CalibrationPool {
        live_samples: 22,
        live_hits: 0,
        effective_samples: 22.0,
        effective_hits: 0.0,
        effective_brier: 0.9,
        ..Default::default()
    };
    assert_eq!(calibration_verdict(&pool, "mean-reversion"), CalibrationVerdict::Allow);
}
```

Keep `calibration_gate_rejects_low_win_rate` but set `effective_brier: 0.15` and `effective_samples/hits` so the skill check passes; keep `calibration_gate_allows_insufficient_samples`, `calibration_gate_allows_non_trend_class`, and `calibration_gate_allows_low_brier` (base 0.6, baseline 0.24, Brier 0.20 still passes).

- [ ] **Step 2: Run and confirm they fail**

Run: `cargo test --jobs 2 --lib gate::tests`
Expected: FAIL — `cannot find type CalibrationVerdict` / `no variant BrierAboveBaseline`.

- [ ] **Step 3: Implement the verdict and the skill check**

Per the Rules above. `probe_fraction()` returns `Decimal::new(25, 2)`; `GateReject` derives `Debug, Clone, PartialEq, Error`; `CalibrationVerdict` derives `Debug, Clone, PartialEq`.

- [ ] **Step 4: Run the gate suite**

Run: `cargo test --jobs 2 --lib gate::tests`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add src/agent/gate.rs
git commit -m "feat(gate): judge calibration against the base rate, not a fixed Brier"
```

---

## Task 4: Apply the verdict in execution — probe opens, refuse adds

**Files:**
- Modify: `src/agent/execute.rs:186-197` (gate setup), `src/agent/execute.rs:271-282` (application)
- Modify: `src/agent/loop.rs:480-500` (add `record_calibration_probe` next to `record_code_veto`)
- Create: `tests/entry_gate.rs`
- Test: `tests/entry_gate.rs`

**Interfaces:**
- Consumes: `calibration_verdict`, `CalibrationVerdict`, `probe_fraction` (Task 3); `Memory::calibration_for_gate` and `CALIBRATION_WINDOW_ROWS` (Task 2); `Memory::append_calibration_for` (Task 1).
- Produces: journal kind `calibration_probe`; `QueenLoop::record_calibration_probe(&self, coin: &str, reason: &GateReject, size: Decimal, decision_id: Option<i64>)`.

**Rules the implementer cannot infer:**
- Compute the verdict once per cycle, before the action loop, and name it `trend_verdict` (not `calibration_verdict`, which is the function):
  `let trend_verdict = self.memory.calibration_for_gate("trend", CALIBRATION_WINDOW_ROWS, MIN_LIVE_SAMPLES_FOR_WIN_RATE_GATE).map_or(CalibrationVerdict::Allow, |pool| calibration_verdict(&pool, "trend"));`
- Replace the import at `src/agent/execute.rs:12` with `use crate::agent::gate::{calibration_verdict, range_pos_gate, volume_confirmation_gate, CalibrationVerdict, MIN_LIVE_SAMPLES_FOR_WIN_RATE_GATE};`, and extend the existing `use crate::agent::memory::Thesis;` to `use crate::agent::memory::{Thesis, CALIBRATION_WINDOW_ROWS};`.
- Apply it only when `intent.edge_class == EdgeClass::Trend`.
- `Action::Open` + `Probe` → multiply `intent.size_usd` by `fraction` (default `Decimal::ZERO` when absent), journal the probe, and **continue** to the range/volume gates.
- Any other action + `Probe` (in practice `Add`) → `record_code_veto(&coin, &format!("gate: {reason}"), decision_id)` and `continue`.
- `record_calibration_probe` writes `append_journal("calibration_probe", Some(coin), &text, "engine", decision_id)` with `text = format!("sized down to {size} ({:.0}% probe): {reason}", fraction * 100)`; it does **not** publish on the bus (no dashboard kind list change).
- `intent` must become `let mut intent = planned.clone();`.
- The probe must not bypass `physical_validate`; it is a smaller ordinary order.

- [ ] **Step 1: Write the failing integration test** `tests/entry_gate.rs`

Use the `RecordingExec` + `StubVenue` + `FakeMaker` harness from `tests/cards.rs` (copy the impls; set `position_qty` to `Decimal::ZERO`). Seed the pool with `memory.append_calibration_for("trend", 0.6, realised, brier)`.

```rust
fn degraded(memory: &Memory) {
    // 5 wins, 17 losses at 0.6 said: Brier 0.3145, base rate 0.227.
    for _ in 0..5 {
        memory.append_calibration_for("trend", 0.6, 1.0, 0.16).unwrap();
    }
    for _ in 0..17 {
        memory.append_calibration_for("trend", 0.6, 0.0, 0.36).unwrap();
    }
}

fn calibrated(memory: &Memory) {
    // 16 wins, 14 losses at 0.55 said: Brier 0.2492, base rate 0.533.
    for _ in 0..16 {
        memory.append_calibration_for("trend", 0.55, 1.0, 0.2025).unwrap();
    }
    for _ in 0..14 {
        memory.append_calibration_for("trend", 0.55, 0.0, 0.3025).unwrap();
    }
}

#[tokio::test]
async fn a_degraded_open_is_sized_down_not_refused() {
    let memory = Arc::new(Memory::in_memory().unwrap());
    degraded(&memory);
    let exec = Arc::new(RecordingExec { orders: Mutex::new(Vec::new()), price: Decimal::from(100) });
    let queen = QueenLoop::new(
        memory.clone(),
        exec.clone(),
        Box::new(FakeMaker(QueenDecision { actions: vec![trend_open(200)], rationale: "go".into() })),
        LoopConfig::default(),
    );
    let marks = HashMap::from([("BTCUSDT".to_string(), Decimal::from(100))]);
    queen.marks.write().await.extend(marks);
    queen.ledger.write().await.cash = Decimal::from(1_000);
    queen.cycle(&StubVenue { min_notional: Decimal::from(5) }, Decimal::from(1_000)).await;

    let orders = exec.orders.lock().unwrap();
    assert_eq!(orders.len(), 1, "the probe is an ordinary order");
    assert_eq!(orders[0].notional, Decimal::from(50), "25% of 200");
    drop(orders);
    let log = memory.recent_journal(20, None).unwrap();
    assert!(log.iter().any(|e| e.kind == "calibration_probe"), "{log:?}");
    assert!(!log.iter().any(|e| e.kind == "code_veto"), "not a refusal");
}

#[tokio::test]
async fn an_add_to_a_degraded_edge_is_still_refused() {
    let memory = Arc::new(Memory::in_memory().unwrap());
    degraded(&memory);
    let exec = Arc::new(RecordingExec { orders: Mutex::new(Vec::new()), price: Decimal::from(100) });
    let queen = QueenLoop::new(
        memory.clone(),
        exec.clone(),
        Box::new(FakeMaker(QueenDecision { actions: vec![trend_add(200)], rationale: "add".into() })),
        LoopConfig::default(),
    );
    queen.marks.write().await.extend(HashMap::from([("BTCUSDT".to_string(), Decimal::from(100))]));
    queen.ledger.write().await.cash = Decimal::from(1_000);
    queen.cycle(&StubVenue { min_notional: Decimal::from(5) }, Decimal::from(1_000)).await;

    assert!(exec.orders.lock().unwrap().is_empty(), "never add to a decayed edge");
    let log = memory.recent_journal(20, None).unwrap();
    let vetoes: Vec<_> = log.iter().filter(|e| e.kind == "code_veto").collect();
    assert_eq!(vetoes.len(), 1, "{log:?}");
    assert!(vetoes[0].text.contains("base rate"), "{}", vetoes[0].text);
}

#[tokio::test]
async fn a_full_size_open_survives_a_clean_record() {
    let memory = Arc::new(Memory::in_memory().unwrap());
    calibrated(&memory);
    let exec = Arc::new(RecordingExec { orders: Mutex::new(Vec::new()), price: Decimal::from(100) });
    let queen = QueenLoop::new(
        memory.clone(),
        exec.clone(),
        Box::new(FakeMaker(QueenDecision { actions: vec![trend_open(200)], rationale: "go".into() })),
        LoopConfig::default(),
    );
    queen.marks.write().await.extend(HashMap::from([("BTCUSDT".to_string(), Decimal::from(100))]));
    queen.ledger.write().await.cash = Decimal::from(1_000);
    queen.cycle(&StubVenue { min_notional: Decimal::from(5) }, Decimal::from(1_000)).await;

    let orders = exec.orders.lock().unwrap();
    assert_eq!(orders.len(), 1);
    assert_eq!(orders[0].notional, Decimal::from(200), "a calibrated record keeps the size");
    drop(orders);
    assert!(!memory.recent_journal(20, None).unwrap().iter().any(|e| e.kind == "calibration_probe"));
}

#[tokio::test]
async fn a_probe_below_the_venue_minimum_is_a_normal_refusal() {
    let memory = Arc::new(Memory::in_memory().unwrap());
    degraded(&memory);
    let exec = Arc::new(RecordingExec { orders: Mutex::new(Vec::new()), price: Decimal::from(100) });
    let queen = QueenLoop::new(
        memory.clone(),
        exec.clone(),
        Box::new(FakeMaker(QueenDecision { actions: vec![trend_open(200)], rationale: "go".into() })),
        LoopConfig::default(),
    );
    queen.marks.write().await.extend(HashMap::from([("BTCUSDT".to_string(), Decimal::from(100))]));
    queen.ledger.write().await.cash = Decimal::from(1_000);
    // 25% of 200 is 50, under this venue's 60 minimum.
    queen.cycle(&StubVenue { min_notional: Decimal::from(60) }, Decimal::from(1_000)).await;

    assert!(exec.orders.lock().unwrap().is_empty(), "no phantom probe reaches the venue");
    let log = memory.recent_journal(20, None).unwrap();
    assert!(log.iter().any(|e| e.kind == "code_veto"), "the venue refusal is recorded: {log:?}");
}
```

`trend_open(size)` mirrors `tests/cards.rs::open` with `edge_class: EdgeClass::Trend` and `stop_px: Some(Decimal::from(90))`; `trend_add(size)` is the same body with `action: Action::Add`. Give `StubVenue` a `min_notional: Decimal` field (the copy from `tests/cards.rs` is fieldless) and return it from `VenueView::min_notional`.

- [ ] **Step 2: Run and confirm it fails**

Run: `cargo test --jobs 2 --test entry_gate`
Expected: FAIL — the order is absent (or the full 200 is placed), and no `calibration_probe` row exists.

- [ ] **Step 3: Wire the verdict into `execute.rs` and add the journal helper**

Per the Rules above. Keep the `venue_ok()` refusal first; the calibration branch replaces the current `if let Some(err) = &calibration_veto { record_code_veto; continue; }`.

- [ ] **Step 4: Run the integration tests and the loop/cards suites**

Run: `cargo test --jobs 2 --test entry_gate --test cards --test loop --test e2e_agent`
Expected: PASS.

- [ ] **Step 5: Run the full suite**

Run: `cargo test --jobs 2`
Expected: PASS.

- [ ] **Step 6: Commit**

```bash
git add src/agent/execute.rs src/agent/loop.rs tests/entry_gate.rs
git commit -m "feat(agent): probe a degraded trend edge instead of freezing it"
```

---

## Verification after all tasks

- [ ] `cargo test --jobs 2` passes.
- [ ] `cargo clippy --jobs 2 --all-targets -- -D warnings` is clean.
- [ ] Against a copy of `data/autobees.sqlite`, the gate still reads the current record as degraded (live Brier 0.3036, 5 wins in 22) and therefore probes rather than refills: this is intended; the point is that new rows can now be produced.
- [ ] The `engine_defect` record for `gate: pooled Brier …` stops recurring for opens, because a probe is journalled as `calibration_probe`, not `code_veto`.

## Follow-ups (not in this plan)

- Rewrite the veto text so the drifting number is a separate field, not part of the grouping key (`diagnose::summarize` groups by exact string).
- Update playbook `risk_model` ("when pooled Brier is above 0.25 … advisory") and CORE RULE 10 ("confidence is recorded, never a veto") to state the new behaviour: a degraded trend record sizes opens to 25% and refuses adds.
- Decide whether `Add` should ever probe; today it refuses.
