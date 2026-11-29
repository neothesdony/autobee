# Architecture

## Module Structure

```
src/
├── main.rs                 # Entry point, boot, supervisor, HTTP server
├── lib.rs                  # Public module exports
├── config.rs               # Environment configuration (100+ vars)
├── config.rs               # Environment configuration (100+ vars)
├── ledger.rs               # Local book: cash, positions, protection
├── events.rs               # EventBus (broadcast channel for SSE)
├── archive.rs              # File-based archive (JSONL + market snapshots)
├── alerts.rs               # Webhook/Telegram alerts
├── snapshot.rs             # Dashboard read model (Snapshot struct)
├── server.rs               # Axum routes: /health, /snapshot, /events, /control/*
├── supervise.rs            # Panic-catching supervisor for QueenLoop
├── replay.rs               # Shadow replay infrastructure
├── redact.rs               # Secret redaction for logs
├── db.rs                   # SQLite connection + migrations
├── market/                 # Market data & indicators
│   ├── mod.rs              # Public exports
│   ├── candles.rs          # Candle fetching & completion
│   ├── indicators.rs       # Technical indicators (EMA, RSI, ATR, etc.)
│   ├── rss_news.rs         # RSS news fetching & caching
│   └── trend_cal.rs        # Trend calendar cache
├── exchange/               # Venue abstraction
│   ├── mod.rs              # MarketApi, Executor, VenueView traits
│   ├── types.rs            # Shared types (Instrument, Order, Fill, etc.)
│   ├── rate_limit.rs       # Token bucket rate limiter
│   └── binance/            # Binance implementation
│       ├── mod.rs          # BinanceMarket, BinanceVenue
│       ├── public.rs       # Public endpoints (exchangeInfo, klines, etc.)
│       ├── sign.rs         # HMAC/Ed25519/RSA signing
│       ├── parse.rs        # Response parsing
│       └── executor.rs     # Order placement, position queries
├── exec/                   # Execution implementations
│   ├── mod.rs              # build_executor() factory
│   └── sim.rs              # PaperModel (simulated fills)
└── agent/                  # Queen's decision layer
    ├── mod.rs              # Module exports + DecisionMaker trait
    ├── loop.rs             # QueenLoop: scheduler, cycle, orchestration
    ├── runtime.rs          # AgentRuntime factory, prompt building
    ├── brain.rs            # ChatToolBrain, HttpChat, tool loop
    ├── tools.rs            # Model tools (Market, Indicators, Equity, etc.)
    ├── questions.rs        # System One question types (choice, score, noul)
    ├── perception.rs       # Perception gate + Judge trait
    ├── perception_state.rs # Structured perception state (BTreeMap + JSON)
    ├── validate.rs         # Schema + physical validation
    ├── execute.rs          # Order building + fill application
    ├── book.rs             # Book mechanics: apply_fill, floor veto, protection
    ├── sizing.rs           # Evidence report + sizing verdict
    ├── risk.rs             # Risk calculations (R, cost ratio, correlation)
    ├── guard.rs            # Guard: stop breach, take profit, stale marks
    ├── reconciler.rs       # Venue reconciliation (Live/NoOp adapters)
    ├── evolution.rs        # Playbook evolution: propose → shadow → promote
    ├── playbook.rs         # Playbook parsing, versioning, storage
    ├── playbook_review.rs  # PlaybookAnalyzer + BrainAnalyzer
    ├── playbook_drift.rs   # Drift detection between playbook versions
    ├── memory.rs           # SQLite persistence: ledger, journal, theses, calibration
    ├── levels.rs           # Gate parameters (selection, risk, etc.)
    ├── readings.rs         # Code-computed readings (range_pos, reclaim, etc.)
    ├── recommend.rs        # RecommendationCard (per-coin card for Queen)
    ├── labels.rs           # Option label table (code-owned)
    ├── types.rs            # QueenDecision, Action, Thesis, JournalEntry, etc.
    ├── flow.rs             # Flow analysis (order flow, funding, OI)
    ├── attribution.rs      # Edge attribution per trade
    ├── correlation.rs      # 30d correlation matrix
    ├── metrics.rs          # Calibration, Brier, expectancy, drawdown
    ├── diagnose.rs         # Self-diagnosis on cycle errors
    ├── fade.rs             # Fade detection logic
    ├── protection.rs       # Stop/target management
    ├── position_view.rs    # Position snapshot for tools
    ├── spend.rs            # Daily USD spend tracker
    ├── symbol.rs           # Symbol metadata (lot size, tick size)
    ├── triggers.rs         # Cycle trigger evaluation
    ├── adaptive_parameters.rs # Adaptive learning (override win rates)
    ├── meta_skill.rs       # Meta-skill framework
    ├── learning_engine.rs  # Learning engine coordination
    ├── Laya_py.rs        # PyO3 bridge to Laya
    ├── Laya_judge.rs     # VegamlJudge implementation
    ├── Laya_questions.rs # Vegaml question encoding
    ├── Laya_learner.rs   # Continuous learning with laya.Learner
    └── Laya_escalator.rs # Teacher escalation for uncertain decisions
```

## Trait Architecture (Deep Modules)

Following ADR-0006 and the Architecture Plan, the engine uses **traits as seams** to enable testability and paper/live parity:

```
┌─────────────────────────────────────────────────────────────────┐
│                      QueenLoop (Orchestrator)                  │
├─────────────────────────────────────────────────────────────────┤
│  reconciler: Arc<dyn Reconciler>                               │
│  guard_runner: Arc<dyn GuardRunner>  (via Guard)              │
│  execution_engine: Arc<dyn ExecutionEngine>  (planned)        │
│  perception_gate: Arc<dyn PerceptionGate>  (planned)          │
│  evolution_engine: Arc<dyn EvolutionEngine>  (planned)        │
│  maker: Box<dyn DecisionMaker>                                │
│  reviewer: Arc<dyn PlaybookAnalyzer>                          │
│  judge: Option<Arc<dyn Judge>>                                │
└─────────────────────────────────────────────────────────────────┘
```

### Implemented Traits

| Trait | Adapters | Purpose |
|-------|----------|---------|
| `Reconciler` | `LiveReconciler`, `NoOpReconciler`, `UnreconciledReconciler` | Venue reconciliation |
| `GuardRunner` | `GuardRunnerImpl`, `NoOpGuardRunner` | Guard loop (extracted from QueenLoop) |
| `DecisionMaker` | `BrainMaker`, `HoldMaker` | Queen's deep model vs. hold-only |
| `PlaybookAnalyzer` | `BrainAnalyzer` | Playbook review against tape |
| `Judge` | `HttpJudge`, `VegamlJudge` | Perception gate model |
| `Executor` | `BinanceExecutor`, `PaperExecutor` | Order placement |
| `MarketApi` | `BinanceMarket` | Market data |
| `VenueView` | `BinanceVenue` | Venue rules (brackets, lot sizes) |
| `NewsApi` | `RssNews` | News headlines |

### Planned Traits (Architecture Plan Slices 3–6)

| Trait | Adapters | Status |
|-------|----------|--------|
| `ExecutionEngine` | `PaperExecutionEngine`, `LiveExecutionEngine` | **Planned** (Slice 3) |
| `PerceptionGate` | `JudgePerceptionGate`, `DeterministicPerceptionGate` | **Planned** (Slice 4) |
| `EvolutionEngine` | `EvolutionEngineImpl` | **Planned** (Slice 5) |
| `PromotionGate` | `TwoDimensionalGate`, `CalibrationAwareGate` | **Planned** (Slice 5) |
| `LedgerStore` | `RwLockLedgerStore`, `InMemLedgerStore` | **Planned** (Slice 8) |

## Data Flow

### Queen Decision Cycle

```
┌─────────────────────────────────────────────────────────────────┐
│                        QUEEN CYCLE                              │
├─────────────────────────────────────────────────────────────────┤
│                                                                 │
│  1. TRIGGER CHECK                                               │
│     ┌─────────────────────────────────────────────────────┐     │
│     │ Tick → check triggers: candle close, ATR move,     │     │
│     │ stop proximity, funding flip, news, review timer   │     │
│     └─────────────────────────────────────────────────────┘     │
│                              │                                  │
│                              ▼                                  │
│  2. PERCEPTION GATE                                           │
│     ┌─────────────────────────────────────────────────────┐     │
│     │ For each watched coin:                             │     │
│     │   → Build PerceptionState (marks, structure,       │     │
│     │     funding, headlines)                            │     │
│     │   → Judge.choice("opportunity" | "no_edge")        │     │
│     │   → Dual-encoding confirm (swap option order)      │     │
│     │   → If all HOLD + confirm → skip deep loop         │     │
│     └─────────────────────────────────────────────────────┘     │
│                              │                                  │
│                              ▼                                  │
│  3. BUILD CONTEXT PACK                                          │
│     ┌─────────────────────────────────────────────────────┐     │
│     │ Active playbook + gate numbers                      │     │
│     │ Lessons (paper + live per paper_weight)             │     │
│     │ Open theses                                         │     │
│     │ Calibration (Brier, expectancy, drawdown)           │     │
│     │ Recent journal memos                                │     │
│     │ Edge attribution                                    │     │
│     │ Recommendation cards (perception + readings)       │     │
│     └─────────────────────────────────────────────────────┘     │
│                              │                                  │
│                              ▼                                  │
│  4. QUEEN DECISION (Deep Model)                                 │
│     ┌─────────────────────────────────────────────────────┐     │
│     │ BrainMaker.decide(ctx)                              │     │
│     │ → Tool calls (Market, Indicators, Equity, etc.)    │     │
│     │ → Returns QueenDecision { actions, reviewed,      │     │
│     │      rationale, coverage }                         │     │
│     └─────────────────────────────────────────────────────┘     │
│                              │                                  │
│                              ▼                                  │
│  5. VALIDATION                                                  │
│     ┌─────────────────────────────────────────────────────┐     │
│     │ Schema validation: known actions, required fields  │     │
│     │ Physical validation:                               │     │
│     │   - Position caps (max_positions)                  │     │
│     │   - Available margin                                │     │
│     │   - Permitted leverage (bracket, 20x ceiling)     │     │
│     │   - Stop on losing side (absolute price)           │     │
│     │ Floor veto: stop_distance_pct < 0.5% OR           │     │
│     │   cost_ratio > 0.30R → reject unless override      │     │
│     └─────────────────────────────────────────────────────┘     │
│                              │                                  │
│                              ▼                                  │
│  6. EXECUTION                                                   │
│     ┌─────────────────────────────────────────────────────┐     │
│     │ Build orders (venue precision, lot size)           │     │
│     │ Place via Executor (live) or PaperModel (paper)    │     │
│     │ Apply fills → update ledger                        │     │
│     │ Record thesis (one per symbol per mode)            │     │
│     │ Write journal entries (decision, fills, vetoes)    │     │
│     └─────────────────────────────────────────────────────┘     │
│                              │                                  │
│                              ▼                                  │
│  7. REFRESH SNAPSHOT                                            │
│     ┌─────────────────────────────────────────────────────┐     │
│     │ Equity, positions, marks, gate/veto summaries,     │     │
│     │ calibration, recent activity                       │     │
│     └─────────────────────────────────────────────────────┘     │
│                                                                 │
└─────────────────────────────────────────────────────────────────┘
```

### Guard Loop (Independent)

```
┌─────────────────────────────────────────────────────────────────┐
│                        GUARD LOOP                               │
├─────────────────────────────────────────────────────────────────┤
│  Runs every AGENT_TICK_SECS (default 10s)                      │
│                                                                 │
│  1. Check venue_ok() via Reconciler                            │
│     → If false, return early (live: no venue = no guard)       │
│                                                                 │
│  2. For each open position:                                    │
│     a) Stop breach? → Close immediately (code-owned exit)      │
│     b) Take profit hit? → Close if AGENT_ENFORCE_TAKE_PROFIT   │
│     c) Marks stale? (> AGENT_PROTECTION_MAX_MARK_AGE_SECS)     │
│        → Warn once per episode, widen protection if allowed    │
│     d) Funding flip? → Adjust protection                       │
│                                                                 │
│  3. Record guard fills to archive (ADR-0004)                   │
│                                                                 │
│  4. Notify flatten channel if owner requested                  │
└─────────────────────────────────────────────────────────────────┘
```

### Reconciliation Loop (Live Only)

```
┌─────────────────────────────────────────────────────────────────┐
│                    RECONCILIATION LOOP                          │
├─────────────────────────────────────────────────────────────────┤
│  Runs every AGENT_RECONCILE_SECS (default 300s)                │
│                                                                 │
│  1. Fetch venue positions + wallet balance                     │
│  2. Wallet parity: venue cash ≈ local cash ± threshold         │
│  3. Position adoption: overwrite local with venue (never merge)│
│  4. Vanished positions: book as fills at mark                  │
│  5. Protection sync: push local stops/targets to venue         │
│  6. Set venue_ok = true on success                             │
│     → Live engine refuses new risk until venue_ok = true       │
└─────────────────────────────────────────────────────────────────┘
```

## ADR Compliance

| ADR | Title | Implementation |
|-----|-------|----------------|
| ADR-0001 | Queen returns actions, not orders | `QueenDecision.actions` are intents; `execute.rs` validates → orders |
| ADR-0002 | Mode split restart | `NoOpReconciler` for paper, `LiveReconciler` for live; paper ledger restored, live adopts |
| ADR-0003 | Promotion is code-gated | `PromotionGate` trait; `TwoDimensionalGate` implements; Queen proposes, code promotes |
| ADR-0004 | Exit authority is code-owned | `GuardRunner` owns stop/take-profit enforcement; Queen never closes |
| ADR-0005 | Promotion gate is two-dimensional | `TwoDimensionalGate`: expectancy + drawdown; future `CalibrationAwareGate` |
| ADR-0006 | Shadow replay by live rules | **Planned**: `PaperExecutionEngine` used for both paper and shadow replay |
| ADR-0007 | Perception reads structured state | `PerceptionState` built with `BTreeMap` + `serde_json`; dual-encoding confirm |
| ADR-0008 | Judge labels are closed and described | `agent::labels` table; unknown label = no judgement |
| ADR-0009 | Judge recommends, Queen chooses | Perception gate vetoes; Queen decides actions |
| ADR-0010 | News direction becomes a score | News sentiment aggregated to score in perception state |
| ADR-0011 | NOUL support | `noul` (none of the above) in System One questions |

## Database Schema (SQLite)

### Core Tables

```sql
-- Ledger snapshot (paper mode)
CREATE TABLE ledger_snapshot (
    mode TEXT PRIMARY KEY,
    start_cash TEXT NOT NULL,
    cash TEXT NOT NULL,
    positions_json TEXT NOT NULL,
    updated_at INTEGER NOT NULL
);

-- Journal (append-only narrative)
CREATE TABLE journal (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    mode TEXT NOT NULL,
    kind TEXT NOT NULL,  -- perception, thesis, hold, protection, veto, lesson, ...
    coin TEXT,
    text TEXT NOT NULL,
    meta_json TEXT,
    created_at INTEGER NOT NULL
);

-- Thesis (one per symbol per mode)
CREATE TABLE thesis (
    mode TEXT NOT NULL,
    coin TEXT NOT NULL,
    thesis TEXT NOT NULL,
    invalidation TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    PRIMARY KEY (mode, coin)
);

-- Calibration (per decision)
CREATE TABLE calibration (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    mode TEXT NOT NULL,
    coin TEXT NOT NULL,
    confidence REAL NOT NULL,
    outcome INTEGER NOT NULL,  -- 1=win, 0=loss, -1=open
    brier REAL NOT NULL,
    created_at INTEGER NOT NULL
);

-- Playbook versions
CREATE TABLE playbook_version (
    version INTEGER PRIMARY KEY,
    body TEXT NOT NULL,
    reason TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    active INTEGER NOT NULL DEFAULT 0
);

-- Playbook reviews
CREATE TABLE playbook_review (
    version INTEGER PRIMARY KEY,
    ts INTEGER NOT NULL,
    model TEXT NOT NULL,
    verdict TEXT NOT NULL,
    summary TEXT NOT NULL,
    diff_json TEXT NOT NULL,
    findings_json TEXT NOT NULL,
    tape_ts INTEGER NOT NULL,
    status TEXT NOT NULL  -- pending, approved, rejected, superseded
);

-- Playbook audit trail
CREATE TABLE playbook_audit (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    version INTEGER NOT NULL,
    actor TEXT NOT NULL,
    action TEXT NOT NULL,  -- proposed, approved, rejected, superseded
    reason TEXT,
    created_at INTEGER NOT NULL
);

-- Shadow window state
CREATE TABLE shadow_window (
    version INTEGER PRIMARY KEY,
    body TEXT NOT NULL,
    trades_target INTEGER NOT NULL,
    metrics_json TEXT,
    closed_at INTEGER
);

-- Spend tracking
CREATE TABLE spend (
    date TEXT PRIMARY KEY,  -- YYYY-MM-DD
    usd_in REAL NOT NULL,
    usd_out REAL NOT NULL
);

-- Adaptive learning state
CREATE TABLE adaptive_state (
    key TEXT PRIMARY KEY,
    value_json TEXT NOT NULL,
    updated_at INTEGER NOT NULL
);
```

## Concurrency Model

| Component | Concurrency Primitive | Notes |
|-----------|----------------------|-------|
| `QueenLoop` fields | `Arc<RwLock<T>>` / `Arc<AtomicBool>` | Ledger, snapshot, marks, paused, flatten |
| `EventBus` | `tokio::sync::broadcast` | Multi-subscriber SSE |
| `Memory` | `Arc<Memory>` + internal `Mutex` | SQLite connection pool (rusqlite) |
| `Guard` | Spawned task + `Notify` for flatten | Independent of Queen cycle |
| `Reconciler` | Spawned task | Independent loop |
| `Supervisor` | `tokio::spawn` + `CancellationToken` | Catches panics, restarts cycle only |

## Testing Architecture

### Test Fakes (No Venue, No LLM)

| Fake | Used By |
|------|---------|
| `NoOpReconciler` | All paper/tests |
| `InMemLedgerStore` | GuardRunner, ExecutionEngine, EvolutionEngine tests |
| `DeterministicPerceptionGate` | PerceptionGate, EvolutionEngine tests |
| `FakeJudge` / `FakeWorkerService` | ExecutionEngine, EvolutionEngine tests |
| `TwoDimensionalGate` | EvolutionEngine tests (production gate) |
| `PaperExecutionEngine` | EvolutionEngine replay (ADR-0006) |

### Test Commands

```bash
# All tests
cargo test --lib

# Specific modules
cargo test --lib agent::loop
cargo test --lib agent::guard
cargo test --lib agent::execute
cargo test --lib agent::validate
cargo test --lib agent::book
cargo test --lib agent::evolution
cargo test --lib agent::perception
cargo test --lib agent::perception_gate
cargo test --lib agent::promotion_gate
cargo test --lib agent::reconciler

# Integration (require .env with MODE=paper)
cargo test --test integration
```

## Build & Performance

### Release Build

```bash
# Default: 2 parallel jobs (shared box)
cargo build --release

# Override
CARGO_BUILD_JOBS=4 cargo build --release
```

### Binary Size

| Binary | Size (release) |
|--------|----------------|
| `autobees` | ~15 MB |
| `eval_judgments` | ~12 MB |
| `strategy` | ~12 MB |
| `playbook` | ~10 MB |
| `probe` | ~10 MB |

### Key Dependencies

| Crate | Purpose |
|-------|---------|
| `tokio` | Async runtime |
| `axum` | HTTP server |
| `rusqlite` | SQLite (bundled) |
| `pyo3` | Python embedding (Laya) |
| `typesafe-sdk` | System One API client |
| `reqwest` | HTTP client (rustls-tls) |
| `tracing` | Structured logging |
| `rust_decimal` | Financial math |
| `ed25519-dalek` / `rsa` | Binance signing |
| `chrono` | Time handling |

## Extending the Engine

### Adding a Perception Provider

1. Implement `Judge` trait in `src/agent/perception.rs`
2. Add construction in `runtime::build_judge()`
3. Add config vars in `src/config.rs`
4. Add Docker env in `docker-compose.yml`

### Adding a Deep Model Provider

1. Ensure OpenAI-compatible `/chat/completions`
2. Set `AGENT_DEEP_PROVIDER` and `AGENT_DEEP_API_BASE`
3. For custom auth, extend `HttpChat` in `src/agent/brain.rs`

### Adding a Tool

1. Add `ToolName` variant in `src/agent/tools.rs`
2. Implement `call` in `ToolCtx` handler
3. Add to `BrainMaker` tool list in `runtime.rs`
4. Update system prompt in `runtime.rs` if needed

### Adding a Validation Rule

1. Add check in `validate.rs` (schema or physical)
2. Return `CodeVeto` with stable reason code
3. Add test in `tests/validate.rs`