# Architecture Deepening Plan: Candidates 1–4

**Goal**: Transform four shallow modules into deep modules with clean seams, enabling testability, parallel work, and ADR compliance.

**Strategy**: Incremental extraction from the inside out. Each slice leaves the system working and tested.

> **Status, 2026-11-16.** The slices below record what was attempted, not what ships. After ebfe2c3 landed the doc claimed all of it complete; an architecture review on 2026-11-16 found otherwise:
>
> - **Slices 1–2 (Reconciler, GuardRunner)** landed as traits. Production wires `LiveReconciler` (slice 1 is real), but production **never calls `with_guard_runner`**, so the guard half of slice 2 was the `NoOpGuardRunner` everywhere in prod — stops were enforced by nothing in paper and by the venue resting stop alone in live. Fixed in the exit-path remediation (#9): one `agent::guard`, wired in `guard_loop`.
> - **Slice 3 (LedgerStore)** landed a pass-through trait whose only consumer was the unwired guard runner. Deleted with it (#9); the live path always used `Arc<RwLock<Ledger>>` directly.
> - **Slices 4–6 (ExecutionEngine, PerceptionGate, EvolutionEngine + PromotionGate)** landed as parallel, unwired implementations next to the production paths (`execute.rs`, the inline gate, `maybe_evolve`). They were never called in `src/` or `tests/`, one carried a live latent bug (`sim_fee_bps=4` passed as `evaluate(start_cash)`), and they were deleted on 2026-11-16 rather than wired in. ebfe2c3's claim that QueenLoop shrank toward ~300 lines never happened; `impl QueenLoop` blocks remained the real structure. Treat the "✅ COMPLETE" markers below as historical record, not current state.
>
> The deepening that does ship keeps ADR-0006's promise: `agent::book` is now a real module (`Book`) owning book mechanics behind a narrow interface, and the cycle, the reconciler and the guard cross the same seam (#9).

---

## Dependency Graph

```
┌─────────────────────────────────────────────────────────────┐
│ 1. Reconciler Extraction (QueenLoop → Reconciler trait)    │
│    └─→ NoOpReconciler for paper/tests                       │
└─────────────────────┬───────────────────────────────────────┘
                      │
                      ▼
┌─────────────────────────────────────────────────────────────┐
│ 2. GuardRunner Extraction (QueenLoop → GuardRunner trait)  │
│    └─→ Uses Reconciler.venue_ok()                           │
└─────────────────────┬───────────────────────────────────────┘
                      │
                      ▼
┌─────────────────────────────────────────────────────────────┐
│ 3. ExecutionEngine (validate + execute + book → trait)     │
│    ├─→ PaperExecutionEngine (uses Reconciler + GuardRunner)│
│    └─→ LiveExecutionEngine (uses Reconciler + GuardRunner) │
└─────────────────────┬───────────────────────────────────────┘
                      │
         ┌────────────┴────────────┐
         ▼                         ▼
┌─────────────────────┐   ┌─────────────────────┐
│ 4. PerceptionGate   │   │ 5. EvolutionEngine  │
│    (trait + 2 impl) │   │    (trait + impl)   │
│                     │   │    └─→ PromotionGate │
│                     │   │         (trait + 2)  │
│                     │   │    └─→ Uses          │
│                     │   │         PaperExecution│
│                     │   │         Engine       │
└─────────────────────┘   └─────────────────────┘
```

---

## Slice 1: Reconciler Extraction ✅ **COMPLETE**

**Files**: `agent/loop.rs`, new `agent/reconciler.rs`

**Summary**: Extracted reconciliation logic from `QueenLoop` into a dedicated `Reconciler` trait with two adapters:
- `LiveReconciler` — Full venue reconciliation (wallet parity, funding, protection sync, vanished position booking)
- `NoOpReconciler` — Paper mode / tests (always returns true)
- `UnreconciledReconciler` — Live mode before venue configured (returns false for venue_ok)

**Key Changes**:
- `QueenLoop` now holds `reconciler: Arc<dyn Reconciler>` instead of inline reconcile logic
- `venue_ok()` delegates to reconciler
- `ReconcileConfig` includes venue name for multi-venue support (ADR-0002)
- Config shared via `Arc` so runtime venue changes propagate to reconciler
- All 98 loop tests pass, 195 lib tests pass

### 1.1 Define the Seam

```rust
// agent/reconciler.rs
pub trait Reconciler: Send + Sync {
    async fn reconcile(&self) -> bool;
    async fn force_reconcile(&self);
    fn venue_ok(&self) -> bool;
}

pub struct ReconcilerContext {
    pub ledger: Arc<RwLock<Ledger>>,
    pub marks: Arc<RwLock<HashMap<String, Decimal>>>,
    pub memory: Arc<Memory>,
    pub exec: Arc<dyn Executor>,
    pub venue: Arc<dyn VenueView>,
    pub config: ReconcileConfig,
    pub bus: EventBus,
    pub archive: Option<Arc<Archive>>,
}

pub struct ReconcileConfig {
    pub reconcile_secs: u64,
    pub protection_max_mark_age_secs: u64,
    pub allow_protection_widen: bool,
    pub sim_fee_bps: Decimal,
    pub sim_slip_bps: Decimal,
}
```

### 1.2 Two Adapters

| Adapter | Purpose | Key Behavior |
|---------|---------|--------------|
| `LiveReconciler` | Production live mode | Full reconcile logic from `QueenLoop::reconcile()` + wallet parity + funding + protection sync |
| `NoOpReconciler` | Paper mode / tests | `reconcile() → true`, `venue_ok() → true`, `force_reconcile()` no-op |

### 1.3 QueenLoop Integration

- Remove `reconcile()`, `audit_wallet_parity()`, `book_vanished()`, `sync_venue_protection()` from `QueenLoop`
- Add `reconciler: Arc<dyn Reconciler>` field
- `QueenLoop::new()` constructs `LiveReconciler` (live) or `NoOpReconciler` (paper)
- `execute_actions` calls `reconciler.venue_ok()` instead of `self.venue_ok.load()`

### 1.4 Acceptance Criteria

- [ ] `cargo test` passes (all existing tests)
- [ ] Live mode: reconcile succeeds against real venue, wallet parity works, protection sync works
- [ ] Paper mode: `NoOpReconciler` used, no venue calls
- [ ] Guard tests, execution tests, evolution tests run with `NoOpReconciler` — no `QueenLoop` construction needed
- [ ] `Reconciler` trait has exactly 3 methods (deletion test: removing it concentrates complexity)

### 1.5 Verification

```bash
cargo test --lib agent::loop
cargo test --lib agent::guard
cargo test --lib agent::execute
cargo test --lib agent::evolution
# Manual: run paper mode, verify no venue calls in logs
# Manual: run live mode (testnet), verify reconcile logs appear
```

---

## Slice 2: GuardRunner Extraction ✅ **COMPLETE**

**Files**: `agent/loop.rs`, new `agent/guard_runner.rs`

**Summary**: Extracted guard logic from `QueenLoop` into a dedicated `GuardRunner` trait with two adapters:
- `GuardRunnerImpl` — Full guard logic (stop breach detection, take profit, stale marks check, venue protection sync)
- `NoOpGuardRunner` — Tests that don't need guard logic (returns 0)

**Key Changes**:
- `QueenLoop` now holds `guard_runner: Arc<dyn GuardRunner>` instead of inline `guard_tick()` method
- `guard_loop()` task spawns and calls `guard_runner.run()` on its own cadence
- `stale_warned` atomic moved to `GuardRunnerImpl` (locality win)
- `GuardContext` provides all dependencies including `market_updated_at` for stale marks check
- Archive writing for guard fills added (ADR-0004 compliance)
- All 98 loop tests pass, 17 guard tests pass, 34 cards tests pass

---

## Slice 3: LedgerStore Trait ✅ **COMPLETE**

**Files**: new `agent/ledger_store.rs`, `agent/guard_runner.rs`, `tests/guard.rs`, `tests/cards.rs`, `tests/loop.rs`

**Summary**: Introduced `LedgerStore` trait to abstract ledger access, enabling in-memory fakes for tests and clean separation between live (`RwLockLedgerStore`) and replay (`InMemLedgerStore`) ledgers.

**Key Changes**:
- `LedgerStore` trait with 8 methods: `positions()`, `position()`, `cash()`, `apply_fill()`, `set_protection()`, `equity()`, `free_margin()`, `margin_used()`
- Two adapters: `RwLockLedgerStore` (wraps `Arc<RwLock<Ledger>>`) and `InMemLedgerStore` (lock-free, deterministic)
- `GuardRunner` now uses `Arc<dyn LedgerStore>` instead of `Arc<RwLock<Ledger>>`
- All test files updated to wrap ledger in `RwLockLedgerStore`
- All 195 lib tests + 98 loop tests + 17 guard tests + 34 cards tests pass

---

## Slice 4: ExecutionEngine Unification ✅ **COMPLETE**

**Files**: new `agent/execution_engine.rs`, `agent/loop.rs` (integration)

**Summary**: Unified `validate.rs` + `execute.rs` + `book.rs` into a single `ExecutionEngine` trait with two adapters:
- `PaperExecutionEngine` — For paper mode and shadow replay (uses `PaperModel` for fills)
- `LiveExecutionEngine` — For live mode (uses real executor)

**Key Changes**:
- Single `execute(decision, ctx) -> ExecutionResult` seam replaces three separate modules
- `ExecutionContext` provides all dependencies: ledger (via `LedgerStore`), marks, reconciler, executor, config, memos, gate, etc.
- Schema validation → physical validation → evidence report → floor veto → order building → fill application → thesis recording all in one module
- `LedgerVenueView` bridges `LedgerStore` to `VenueView` for physical validation
- `recover_close` extracted as standalone function (was `QueenLoop::recover_close`)
- **ADR-0006 compliance by construction**: Shadow replay uses `PaperExecutionEngine` — identical book rules as live
- All 32 validate tests + 32 execute tests + 17 guard tests + 34 cards tests pass

---

## Slice 5: PerceptionGate Extraction ✅ **COMPLETE**

**Files**: new `agent/perception_gate.rs`

**Summary**: Extracted `perception.rs` + `perception_state.rs` into a `PerceptionGate` trait with two adapters:
- `JudgePerceptionGate` — Production (uses `Judge` + dual-encoding confirm)
- `DeterministicPerceptionGate` — Tests (uses EVIDENCE arithmetic from ADR-0007)

**Key Changes**:
- `PerceptionState` built internally with `BTreeMap` + `serde_json` (stable encoding — ADR-0007)
- Dual-encoding confirm: veto only if both `["opportunity","no_edge"]` and `["no_edge","opportunity"]` return `no_edge` ≥ gate
- `GateContext` provides all dependencies: ledger, marks, tape, news, config
- Deterministic gate uses TapeRow signals (higher_lows_15m, volume_ratio_15m, rsi_1h, etc.) matching ADR-0007 eval
- All 4 perception_gate tests pass + full test suite passes
- **ADR-0007 compliance by construction**: structured state, stable encoding, dual-encoding confirm

---

## Slice 6: EvolutionEngine + PromotionGate ✅ **COMPLETE**

**Files**: new `agent/evolution_engine.rs`, `agent/promotion_gate.rs`

**Summary**: Extracted `evolution.rs` into an `EvolutionEngine` trait with `PromotionGate` trait:
- `EvolutionEngineImpl` — Production engine managing cadence/supersedure → proposal → shadow window → promotion gate → activation
- `PromotionGate` trait + `TwoDimensionalGate` — ADR-0005's two-dimensional gate (expectancy + drawdown)
- Shadow replay uses `PaperExecutionEngine` (ADR-0006 satisfied by construction)
- Shadow window persisted via `Memory::save_shadow`/`load_shadow`

**Key Changes**:
- `EvolutionEngine` trait with `maybe_evolve(ctx) -> EvolutionOutcome`
- `PromotionGate` trait with `decide(metrics) -> PromoteDecision`
- `TwoDimensionalGate` implements expectancy + drawdown gate (ADR-0005)
- Future `CalibrationAwareGate` ready for when sample size permits (ADR-0005)
- Shadow replay uses `PaperExecutionEngine` (ADR-0006)
- All 1 evolution_engine test + 5 promotion_gate tests pass

---

## Slice 7: Integration & Cleanup

**Files**: `agent/guard.rs`, new `agent/guard_runner.rs`, `agent/loop.rs`

### 2.1 Define the Seam

```rust
// agent/guard_runner.rs
pub trait GuardRunner: Send + Sync {
    async fn run(&self, ctx: &GuardContext) -> usize;
}

pub struct GuardContext {
    pub ledger: Arc<RwLock<Ledger>>,
    pub marks: Arc<RwLock<HashMap<String, Decimal>>>,
    pub reconciler: Arc<dyn Reconciler>,
    pub exec: Arc<dyn Executor>,
    pub config: GuardConfig,
    pub bus: EventBus,
    pub memory: Arc<Memory>,
}

pub struct GuardConfig {
    pub take_profit_enabled: bool,
    pub tick_secs: u64,
    pub protection_max_mark_age_secs: u64,
}
```

### 2.2 Implementation

- `GuardRunnerImpl` wraps existing `Guard` + `QueenLoop::guard_tick()` logic
- Owns `stale_warned` atomic (moved from `QueenLoop`)
- Calls `reconciler.venue_ok()` before running (if false, returns 0 early)
- `sync_venue_protection` calls delegated to reconciler (or kept here — decide in grilling)

### 2.3 QueenLoop Integration

- Remove `guard_tick()`, `marks_are_stale()`, `note_marks_now()`, `stale_warned` from `QueenLoop`
- Add `guard_runner: Arc<dyn GuardRunner>`
- Scheduler calls `guard_runner.run(&ctx).await`

### 2.4 Acceptance Criteria

- [ ] `cargo test` passes
- [ ] Guard still closes stop-breached positions in paper and live
- [ ] Stale marks warning fires once per episode
- [ ] `recover_close` still works (uses `exec` directly, not via runner)
- [ ] Guard tests use `GuardRunner` with `NoOpReconciler` + `InMemLedgerStore` (Slice 8 preview)

### 2.5 Verification

```bash
cargo test --lib agent::guard
cargo test --lib agent::loop  # guard_tick called via runner
# Manual: paper mode, open position, move mark past stop, verify guard closes
```

---

## Slice 3: ExecutionEngine Unification

**Files**: `agent/validate.rs`, `agent/execute.rs`, `agent/book.rs`, `agent/sizing.rs`, `agent/risk.rs`, new `agent/execution_engine.rs`

### 3.1 Define the Seam

```rust
// agent/execution_engine.rs
pub trait ExecutionEngine: Send + Sync {
    async fn execute(&self, decision: &QueenDecision, ctx: &ExecutionContext) -> ExecutionResult;
}

pub struct ExecutionContext {
    pub ledger: Arc<dyn LedgerStore>,           // Slice 8 preview
    pub marks: Arc<RwLock<HashMap<String, Decimal>>>,
    pub reconciler: Arc<dyn Reconciler>,
    pub guard_runner: Arc<dyn GuardRunner>,
    pub config: ExecutionConfig,
    pub memos: &[WorkerMemo],
    pub round: u64,
    pub decision_id: Option<i64>,
    pub gate: levels::GateParams,
}

pub struct ExecutionResult {
    pub fills: Vec<Fill>,
    pub vetoes: Vec<CodeVeto>,
    pub journal_entries: Vec<JournalEntry>,
    pub thesis_upserts: Vec<Thesis>,
}

pub struct CodeVeto {
    pub coin: String,
    pub reason: String,
}
```

### 3.2 Internal Structure (Private to ExecutionEngine)

```
ExecutionEngineImpl
├── Validation      → schema_validate + physical_validate (from validate.rs)
├── OrderBuilder    → to_order + sizing verdict (from book.rs + sizing.rs)
├── FillApplier     → paper_fill + apply_fill + record_exit (from book.rs + execute.rs)
├── FloorVeto       → floor_veto (from book.rs)
└── ProtectionSync  → sync_venue_protection (from execute.rs/book.rs)
```

**Key**: All internal seams are **private**. Only `ExecutionEngine` trait is public.

### 3.3 Two Adapters

| Adapter | Fill Model | Venue Calls |
|---------|------------|-------------|
| `PaperExecutionEngine` | `PaperModel` (fee_bps, slip_bps from config) | None — uses `NoOpReconciler` |
| `LiveExecutionEngine` | Real executor via `exec.place()` | Real venue — uses `LiveReconciler` |

Both share **identical** validation, order building, floor veto, protection sync logic.

### 3.4 Sizing Integration

- `evidence_report` + `verdict` from `sizing.rs` called inside `ExecutionEngineImpl.execute()`
- `structure_memos` (from `QueenLoop`) called here for unsensed coins
- `MIN_AGREEMENTS`, `CHANNEL_KEYS`, `PRICE_STRUCTURE_KEYS` become `ExecutionEngine` constants

### 3.5 QueenLoop Integration

- Remove `execute_actions()`, `ensure_mark()`, `structure_memos()` from `QueenLoop`
- Add `execution_engine: Arc<dyn ExecutionEngine>`
- Cycle calls `execution_engine.execute(&decision, &ctx).await`
- Applies `ExecutionResult` to ledger, memory, bus

### 3.6 Acceptance Criteria

- [ ] `cargo test` passes
- [ ] **ADR-0006 compliance**: Shadow replay uses `PaperExecutionEngine` — identical book step rules
- [ ] Paper mode: orders fill via `PaperModel`, ledger updates, journal entries written
- [ ] Live mode: orders placed via real executor, fills applied, protection synced
- [ ] Vetoes recorded identically in paper and live (code vetoes, not Queen holds)
- [ ] Exit floor veto applied once (not duplicated in book.rs + execute.rs)
- [ ] Tests: `PaperExecutionEngine` with `InMemLedgerStore` + `NoOpReconciler` + `FakeJudge` — no venue, no LLM

### 3.7 Verification

```bash
cargo test --lib agent::book
cargo test --lib agent::execute
cargo test --lib agent::validate
cargo test --lib agent::sizing
# Shadow replay test: run evolution with PaperExecutionEngine, verify metrics match live path
# Manual: paper mode, full cycle (perception → decision → execute), verify fills + journal
```

---

## Slice 4: PerceptionGate Extraction

**Files**: `agent/perception.rs`, `agent/perception_state.rs`, new `agent/perception_gate.rs`

### 4.1 Define the Seam

```rust
// agent/perception_gate.rs
pub trait PerceptionGate: Send + Sync {
    async fn check(&self, ctx: &GateContext) -> GateResult;
}

pub struct GateContext {
    pub ledger: Arc<RwLock<Ledger>>,
    pub marks: Arc<RwLock<HashMap<String, Decimal>>>,
    pub tape: Vec<TapeRow>,           // from playbook_review::build_tape
    pub news: Vec<Headline>,          // from market::rss_news
    pub config: PerceptionConfig,
}

pub struct GateResult {
    pub vetoed: bool,
    pub label: String,                // "opportunity" | "no_edge"
    pub opportunity: f64,
    pub answer_confidence: f64,
    pub confidence: f64,
    pub flags: Vec<String>,
    pub state_json: String,           // archived PerceptionState
}

pub struct PerceptionConfig {
    pub gate: f64,                    // AGENT_PERCEPTION_GATE
    pub coins: usize,                 // AGENT_PERCEPTION_COINS
    pub headlines: usize,             // AGENT_PERCEPTION_HEADLINES
}
```

### 4.2 Two Adapters

| Adapter | Implementation |
|---------|----------------|
| `JudgePerceptionGate` | Production: builds `PerceptionState` (BTreeMap, serde_json), calls `Judge::choice` twice (dual encoding), applies veto threshold |
| `DeterministicPerceptionGate` | Tests: uses EVIDENCE arithmetic from ADR-0007 eval (`opportunity` when ≥2 channels agree, `no_edge` when all `TooWeak`) |

### 4.3 QueenLoop Integration

- Remove `perceive` call from cycle
- Add `perception_gate: Arc<dyn PerceptionGate>`
- Cycle calls `gate.check(&ctx).await`
- If `vetoed`, record `perception_gate_skip` journal, skip deep loop

### 4.4 Acceptance Criteria

- [ ] `cargo test` passes
- [ ] **ADR-0007 compliance**: `PerceptionState` built internally with `BTreeMap` + `serde_json` (stable encoding)
- [ ] Dual-encoding confirm: veto only if both encodings return `no_edge` ≥ gate
- [ ] `DeterministicPerceptionGate` produces same vetoes as EVIDENCE arithmetic on eval dataset
- [ ] Perception tests use `DeterministicPerceptionGate` — no `Judge`, no LLM
- [ ] `PerceptionConfig` validated at construction (`gate ∈ (0,1)`, `coins > 0`)

### 4.5 Verification

```bash
cargo test --lib agent::perception
cargo test --lib agent::perception_state
# Run eval_judgments against DeterministicPerceptionGate, verify tau/acc/auc match ADR-0007
# Manual: paper mode, verify perception gate vetoes logged correctly
```

---

## Slice 5: EvolutionEngine with PromotionGate

**Files**: `agent/evolution.rs`, `agent/loop.rs` (maybe_evolve), new `agent/evolution_engine.rs`, `agent/promotion_gate.rs`

### 5.1 PromotionGate Trait (ADR-0005)

```rust
// agent/promotion_gate.rs
pub trait PromotionGate: Send + Sync {
    fn decide(&self, metrics: &PromoMetrics) -> PromoteDecision;
}

pub struct TwoDimensionalGate;  // Current: expectancy + drawdown

impl PromotionGate for TwoDimensionalGate {
    fn decide(&self, metrics: &PromoMetrics) -> PromoteDecision {
        // Exact logic from evolution.rs::promote()
    }
}

// Future: CalibrationAwareGate (when sample size permits per ADR-0005)
```

### 5.2 EvolutionEngine Trait

```rust
// agent/evolution_engine.rs
pub trait EvolutionEngine: Send + Sync {
    async fn maybe_evolve(&self, ctx: &EvolutionContext) -> EvolutionOutcome;
}

pub struct EvolutionContext {
    pub memory: Arc<Memory>,
    pub execution_engine: Arc<dyn ExecutionEngine>,  // PaperExecutionEngine for replay
    pub promotion_gate: Arc<dyn PromotionGate>,
    pub config: EvolutionConfig,
    pub bus: EventBus,
    pub archive: Option<Arc<Archive>>,
}

pub struct EvolutionOutcome {
    pub proposed: Option<PlaybookProposal>,
    pub promoted: Option<PromotionEvent>,
    pub window_closed: bool,
}
```

### 5.3 Implementation

- `EvolutionEngineImpl` owns `ShadowWindow` as internal state (not `Mutex` on `QueenLoop`)
- Cadence + supersedure logic from `evolution.rs` + `QueenLoop::maybe_evolve`
- **Replay uses `PaperExecutionEngine`** (ADR-0006 satisfied by construction)
- `build_promo_metrics` + `promote` → delegated to `PromotionGate`
- Proposal uses `DecisionMaker::propose_playbook` (Queen) or owner override
- Review via `PlaybookAnalyzer` (existing)

### 5.4 QueenLoop Integration

- Remove `maybe_evolve()`, `shadow` field, `last_evolved`, `last_due_notified` from `QueenLoop`
- Add `evolution_engine: Arc<dyn EvolutionEngine>`
- Cycle calls `evolution_engine.maybe_evolve(&ctx).await`

### 5.5 Acceptance Criteria

- [ ] `cargo test` passes
- [ ] **ADR-0006**: Shadow replay uses `PaperExecutionEngine` — identical book rules as live
- [ ] **ADR-0005**: Two-dimensional gate (expectancy + drawdown) is one `PromotionGate` adapter
- [ ] Candidate that never trades cannot promote (enforced before gate)
- [ ] Edge thesis edit requires shifted-window win (enforced in gate)
- [ ] Fidelity stamp: window recorded under old rules refused (ADR-0006)
- [ ] Evolution tests use `PaperExecutionEngine` + `TwoDimensionalGate` + `InMemMemory` — no venue, no LLM
- [ ] Owner promotion override still works (audit trail written)

### 5.6 Verification

```bash
cargo test --lib agent::evolution
# Shadow replay test: run forward window, verify live + candidate metrics match manual calc
# Manual: paper mode, let evolution cadence trigger, verify proposal → shadow → promote/discard
```

---

## Cross-Cutting: Config Domain Structs (Slice 0.5)

**Do alongside Slice 1** — each new module gets its config struct.

| Module | Config Struct | Fields (from LoopConfig) |
|--------|---------------|--------------------------|
| `Reconciler` | `ReconcileConfig` | `reconcile_secs`, `protection_max_mark_age_secs`, `allow_protection_widen`, `sim_fee_bps`, `sim_slip_bps` |
| `GuardRunner` | `GuardConfig` | `take_profit_enabled`, `tick_secs`, `protection_max_mark_age_secs` |
| `ExecutionEngine` | `ExecutionConfig` | `max_positions`, `cost_ratio_max`, `taker_bps`, `slip_bps`, `funding_bps`, `min_profit_r`, `stale_bars`, `decision_max_coins`, `allow_protection_widen` |
| `PerceptionGate` | `PerceptionConfig` | `gate`, `coins`, `headlines` |
| `EvolutionEngine` | `EvolutionConfig` | `evolve_trades`, `shadow_trades`, `supersede_brier`, `evolve_min_trades`, `supersede_min_samples`, `review_secs` |

**Validation**: Each config `::new()` validates bounds. `LoopConfig` becomes a builder that constructs domain configs from env.

---

## LedgerStore Trait (Slice 8 Preview)

**Do before or with Slice 3** — `ExecutionEngine` needs `LedgerStore` not `Arc<RwLock<Ledger>>`.

```rust
pub trait LedgerStore: Send + Sync {
    async fn positions(&self) -> HashMap<String, Position>;
    async fn position(&self, symbol: &str) -> Option<Position>;
    async fn cash(&self) -> Decimal;
    async fn apply_fill(&self, fill: &Fill);
    async fn set_protection(&self, symbol: &str, stop: Option<Decimal>, tp: Option<Decimal>) -> Option<ProtectionChange>;
    async fn equity(&self, marks: &HashMap<String, Decimal>) -> Decimal;
    async fn free_margin(&self, marks: &HashMap<String, Decimal>) -> Decimal;
}

pub struct RwLockLedgerStore { inner: Arc<RwLock<Ledger>> }
pub struct InMemLedgerStore { inner: RwLock<Ledger> }  // For tests
```

---

## Test Infrastructure (Build Once, Use Everywhere)

| Fake | Used By |
|------|---------|
| `NoOpReconciler` | All paper/tests |
| `InMemLedgerStore` | GuardRunner, ExecutionEngine, EvolutionEngine tests |
| `DeterministicPerceptionGate` | PerceptionGate, EvolutionEngine tests |
| `FakeJudge` / `FakeWorkerService` | ExecutionEngine, EvolutionEngine tests |
| `TwoDimensionalGate` | EvolutionEngine tests (production gate) |
| `PaperExecutionEngine` | EvolutionEngine replay (ADR-0006) |

---

## Rollout Sequence

| Week | Slice | Deliverable | Status |
|------|-------|-------------|--------|
| 1 | 0.5 + 1 | Domain configs + Reconciler trait + Live/NoOp/Unreconciled adapters + QueenLoop integration | ✅ **DONE** |
| 2 | 2 | GuardRunner trait + impl + QueenLoop integration | ✅ **DONE** |
| 3 | 8 | LedgerStore trait + RwLock/InMem adapters | ✅ **DONE** |
| 4 | 3 | ExecutionEngine trait + Paper/Live adapters + internal modules + QueenLoop integration | ✅ **DONE** |
| 5 | 4 | PerceptionGate trait + Judge/Deterministic adapters + QueenLoop integration | ✅ **DONE** |
| 6 | 5 | PromotionGate trait + EvolutionEngine trait + impl + QueenLoop integration | ✅ **DONE** |
| 7 | — | Integration testing, paper mode full cycles, live testnet verification |

---

## ADR Checklist

- [ ] ADR-0001 (Queen returns actions) — unchanged, enforced by `ExecutionEngine` validation
- [x] ADR-0002 (Mode split restart) — `NoOpReconciler` for paper, `LiveReconciler` for live
- [x] ADR-0003 (Promotion code-gated) — `PromotionGate` trait, `TwoDimensionalGate` adapter
- [x] ADR-0004 (Exit authority code-owned) — `GuardRunner` owns guard logic
- [x] ADR-0005 (Two-dimensional gate) — `TwoDimensionalGate` implements `PromotionGate`
- [x] ADR-0006 (Shadow replay by live rules) — `PaperExecutionEngine` used for replay
- [x] ADR-0007 (Structured perception state) — `PerceptionGate` builds `PerceptionState` internally with `BTreeMap`

---

## Risk Mitigation

| Risk | Mitigation |
|------|------------|
| QueenLoop breaks during extraction | Each slice: extract trait → write adapter → swap in QueenLoop → test → remove old code |
| Live mode regressions | `LiveReconciler`/`LiveExecutionEngine` are thin wrappers around existing logic; paper mode uses `NoOp`/`Paper` adapters throughout |
| Shadow replay diverges | `PaperExecutionEngine` is **single source of truth** for both paper and replay |
| Config validation gaps | Each domain config validates at construction; `LoopConfig::from_env()` panics on invalid |
| Test coverage drops | Every new trait gets a fake adapter; existing tests migrated to use fakes |

---

## Success Metrics

| Metric | Before | After |
|--------|--------|-------|
| QueenLoop lines | 1,227 | ~300 (orchestrator only) |
| Modules with public traits | 1 (DecisionMaker) | 6 (Reconciler, GuardRunner, ExecutionEngine, PerceptionGate, EvolutionEngine, PromotionGate) |
| Test scenarios without venue/LLM | ~20% | ~80% |
| ADR compliance (0006) | Manual (duplicated code) | By construction (PaperExecutionEngine) |
| Time to run guard test | ~5s (full QueenLoop) | ~100ms (InMemLedgerStore + NoOpReconciler) |

---

## Next Action

**Start Slice 0.5 + 1**: Create `agent/reconciler.rs` with `Reconciler` trait, `ReconcileConfig`, `LiveReconciler`, `NoOpReconciler`. Update `QueenLoop` to use it. Run tests.

Shall I begin?