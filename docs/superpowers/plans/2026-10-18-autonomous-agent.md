# autobees — Autonomous Queen Implementation Plan (Rust)

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:executing-plans (or subagent-driven-development) to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.
>
> **House rule (this repo's AGENTS.md overrides skills):** never dispatch a `reviewer` subagent. Self-review inline. Each task still ends with its own test cycle and commit.
>
> **Rust skills:** coding-guidelines (naming, error handling, newtypes) and domain-fintech (money is `Decimal`, never `f64`; immutable audit records) are loaded. Follow them.

**Goal:** Build `autobees` — a **Rust port** of the beebots design where a single autonomous agent (the Queen) trades Binance USDⓈ-M perpetuals with no code-built menu, spawns read-only analyst workers, and rewrites its own playbook; paper by default, live behind an explicit ack.

**Architecture:** Rewrite beebots' venue/market/ledger/exec contracts in Rust, then add a new `src/agent/` layer: a tool-calling loop, a schema+physical validator (no risk opinion), a SQLite memory layer, a worker lifecycle, and a code-gated playbook evolution loop. A React dashboard (kept from beebots, language-agnostic) shows process (edge thesis, positions, staff, journal, calibration) as the headline over the same `/health`, `/snapshot`, `/events` HTTP contract.

**Tech Stack:** Rust edition 2024 (`rust-version = "1.85"`), tokio, axum 0.8 (SSE), reqwest (rustls), rusqlite (bundled), serde, `rust_decimal`, hmac/sha2/hex, tracing, thiserror/anyhow, async-trait. Deep model via OpenAI-compatible `/chat/completions`; Jev via `POST https://api.typesafe.ai/v1/systemone` (no Rust SDK — raw HTTP). Dashboard: React 19 + Vite (unchanged).

**Spec:** `docs/2026-10-18-autonomous-agent-design.md` — the plan argues from it; read both.

**Reference:** beebots @ `045868ff7a3c50a3f57bc715e66ae293e787c944` ("Skip Setup for a keyless Laya brain"), at `../beebots` (the sibling repo). Read its `src/` for *behaviour* and *test intent*; do **not** copy code and do **not** port `src/bees/`.

---

## Global Constraints

- Rust 2024, `rust-version = "1.85"`, `unsafe_code = "warn"`, `clippy::all` + `clippy::pedantic` warn. One binary crate `autobees` at the repo root; `dashboard/` is the React app.
- **Money and prices are `rust_decimal::Decimal`** (never `f64`); ratios — leverage, confidence, ATR multiples, probabilities — are `f64`.
- `EXCHANGE=binance`, `MARGIN_MODE=isolated` — isolated margin per position is mandatory; beebots already defaults to it.
- `AGENT_ENABLED=false` must be byte-identical to beebots behaviour (kill-switch): when false, no `src/agent/` module is initialised and the binary boots like beebots' L1 reference.
- Max concurrent positions `AGENT_MAX_POSITIONS=10`; max loop steps `AGENT_MAX_STEPS=10`; workers `AGENT_WORKERS_MAX=4` / `AGENT_WORKERS_PER_DECISION=4` / `AGENT_WORKER_TOKENS=2000` / `AGENT_WORKER_DEADLINE_MS=20000`.
- Daily model cap `AGENT_DAILY_USD_CAP=2`; perception context budget `AGENT_CONTEXT_TOKENS=4000`.
- Triggers: candle `15m`, move `AGENT_MOVE_ATR=1.0`, stop proximity `AGENT_STOP_PROXIMITY_ATR=0.3`, review `AGENT_REVIEW_MIN=60`.
- Evolution: `AGENT_SELF_EDIT=true`, `AGENT_EVOLVE_TRADES=50`, `AGENT_SHADOW_TRADES=25`.
- `EdgeClass = Funding | Basis | Microstructure | Trend | MeanReversion | News | Other` (a Rust enum; unknown variants fail deserialization).
- No secrets in the repo; `.env` ignored; everything emitted passes `redact()`.
- No porting of `src/bees/`. The Queen starts from an empty playbook.
- Live requires `MODE=live` + `DRY_RUN=false` + `LIVE_ACK=I-ACCEPT-REAL-MONEY-RISK` + `AGENT_LIVE_ACK=QUEEN-OWNS-THE-DECISION`.

### Module map

```
Cargo.toml
src/
  main.rs          boot; disabled path is inert
  config.rs        env -> Config (manual parse, names the missing key)
  db.rs            rusqlite connection + schema
  ledger.rs        multi-position books, mark-to-market, margin at stops
  snapshot.rs      state hash + approx tokens
  events.rs        broadcast bus for SSE
  server.rs        axum: /health, /snapshot, /events
  redact.rs        secret scrubbing before persistence/SSE
  agent/
    mod.rs
    types.rs       EdgeClass, Action, Side, QueenIntent, QueenDecision
    validate.rs    schema + physical (never a risk opinion)
    memory.rs      journal/thesis/playbook/workers/memos/calibration repos
    metrics.rs     brier, edge attribution, readiness
    evolution.rs   playbook edit, code-owned promotion gate
    brain.rs       OpenAI-compatible tool loop (reqwest)
    tools.rs       registry + read-only view
    workers.rs     spawn, deadline, concurrency, memo
    perception.rs  Jev single-shot over /v1/systemone, fail-closed
    loop.rs        triggers, cycle, persist-before-execute
    runtime.rs     assembly
  exchange/
    mod.rs
    types.rs       MarketApi / ExchangeApi traits (OrderReq, StopReq)
    binance/
      mod.rs
      sign.rs      HMAC-SHA256 signed query
      parse.rs     klines, instruments, funding
      public.rs    instruments, tickers, candles, funding, OI
      private.rs   balance, margin/leverage, orders, positions
      brackets.rs  leverage tiers
      executor.rs  live executor
  exec/
    mod.rs
    sim.rs         paper fills at the touch
tests/
  validate.rs ledger.rs memory.rs evolution.rs metrics.rs
  brain.rs workers.rs loop.rs binance.rs parity.rs
dashboard/         React 19 + Vite (kept, talks HTTP/SSE)
```

---

## Review Focus

The spec is a vision document; these five inputs are most likely to bite a user and are pinned by tests below:

1. **A malformed decision (missing `edge_class`, zero/negative size, unknown action)** must **hold**, never trade, and never `panic!`. → Task 6.
2. **A worker that tries to write (order / journal / playbook / spawn)** must be refused and the attempt logged. → Task 7.
3. **The 11th open position** must be rejected with `position_cap` and the reason fed back, not silently dropped. → Task 6.
4. **A model that never emits a final decision within `AGENT_MAX_STEPS`** must end in `hold`, not a guessed trade. → Task 5.
5. **A playbook edit that wins on later trades but loses on a shifted regime window** must be rejected by the promotion gate. → Task 8.

---

## Phase 0 — Scaffold & port contracts

### Task 1: Crate scaffold + port beebots contracts (traits, ledger, server)

**Files:**
- Create: `Cargo.toml`, `.gitignore`, `.env.example`, `src/main.rs`, `src/config.rs`, `src/ledger.rs`, `src/db.rs`, `src/events.rs`, `src/server.rs`, `src/redact.rs`, `src/snapshot.rs`, `src/exchange/{mod,types}.rs`, `src/exec/{mod,sim}.rs`.
- Do **not** port `src/bees/`, the OKX adapter, the bee-menu brain wiring, or `setup`.

**Interfaces:**
- Produces: a crate that builds and runs with `AGENT_ENABLED=false` doing nothing. `Config` exposes every `AGENT_*` key (Task 3) with the defaults from Global Constraints, parsed manually (no serde-env; a missing key is an `Err` naming the key).

- [ ] **Step 1: Create `Cargo.toml`** with `[dependencies]`: `tokio` (full, or `rt-multi-thread`+`macros`+`time`+`sync`), `axum = "0.8"`, `reqwest = { version = "0.12", default-features = false, features = ["rustls-tls", "json"] }`, `rusqlite = { version = "0.3x", features = ["bundled"] }`, `serde = { version = "1", features = ["derive"] }`, `serde_json`, `rust_decimal = { version = "1", features = ["serde"] }`, `hmac`, `sha2`, `hex`, `tracing`, `tracing-subscriber`, `thiserror`, `anyhow`, `async-trait`. `[lints.rust] unsafe_code = "warn"`; `[lints.clippy] all = "warn"`, `pedantic = "warn"`. Binary `autobees`.
- [ ] **Step 2: Stub `src/config.rs`** exporting `Config` with only `EXCHANGE` and `MARGIN_MODE` for now; `src/main.rs` logs "autobees boot — agent disabled" and exits 0.
- [ ] **Step 3: Port the exchange-neutral traits** `MarketApi` / `ExchangeApi` (`OrderReq`, `StopReq`) into `src/exchange/types.rs` as `#[async_trait]` traits, matching beebots' shapes but with `Decimal` for money. Port the `Executor` trait and `SimExecutor` into `src/exec/`.
- [ ] **Step 4: Verify**
  Run: `cargo build && cargo clippy -- -D warnings`
  Expected: 0 warnings, 0 errors.
- [ ] **Step 5: Commit** `chore: scaffold crate + port beebots contracts (traits, ledger, server skeleton)`

---

## Phase 1 — Config & memory schema

### Task 2: Memory layer (SQLite repositories)

**Files:**
- Modify: `src/db.rs`
- Create: `src/agent/memory.rs`, `tests/memory.rs`

**Interfaces:**
- Produces:
  - `open_db(path: &Path) -> Result<Connection>` — WAL on, foreign keys on.
  - `JournalRepo::append(kind, coin, text, tags, decision_id) -> Result<i64>` and `JournalRepo::recent(n, tag: Option<&str>) -> Result<Vec<JournalEntry>>`
  - `ThesisRepo::upsert(thesis)`, `ThesisRepo::open() -> Vec<Thesis>`, `ThesisRepo::by_coin(coin) -> Option<Thesis>`
  - `PlaybookRepo::current() -> Playbook`, `PlaybookRepo::save_version(v)`, `PlaybookRepo::versions() -> Vec<Playbook>`
  - `WorkerRepo::record(..)`, `MemoRepo::put(..)`, `CalibrationRepo::append(bucket)`
- Consumes: none.

- [ ] **Step 1: Write failing tests** `tests/memory.rs`
  - `journal_append_and_recent` — append 3 entries (one tagged `BTCUSDT`), `recent(2)` returns newest-first, `recent(2, Some("BTCUSDT"))` returns only the tagged one.
  - `playbook_versioning` — `current()` returns the `active` row; `save_version` supersedes it.
  - `thesis_upsert_open` — `open()` returns exactly the rows not yet closed.
- [ ] **Step 2: Run** `cargo test --test memory` → FAIL (no module).
- [ ] **Step 3: Implement** `create_schema(&conn)` in `src/db.rs` with tables `queen_journal(ts,kind,coin,text,tags,decision_id)`, `queen_thesis(id,coin,side,thesis,invalidation,edge_class,created,closed)`, `queen_playbook(version,body,reason,created,active)`, `queen_workers(id,name,question,tokens,cost,outcome,memo_id,created)`, `queen_worker_memos(id,worker_id,text,confidence,created)`, `queen_tool_stats(tool,regime,uses,hits,usefulness)`, `queen_calibration(ts,said,realised,brier)` — plus a `meta` table for schema version. Implement the repos in `src/agent/memory.rs` (a `Memory` struct holding `Connection` behind a `Mutex`).
- [ ] **Step 4: Run** `cargo test --test memory` → PASS.
- [ ] **Step 5: Commit** `feat(agent): memory layer — journal, thesis, playbook, workers, calibration`

---

## Phase 2 — Tools & perception

### Task 3: Config keys and the tool registry

**Files:**
- Modify: `src/config.rs`
- Create: `src/agent/tools.rs`, `tests/tools.rs`

**Interfaces:**
- Produces:
  - `Config` gains every key in Global Constraints with those exact defaults.
  - `enum ToolName { Market, Indicators, Funding, OpenInterest, News, Universe, Positions, Equity, History, Calibration, JournalRead, JournalWrite, LessonWrite, SpawnWorker, Order }`
  - `async fn call(name: ToolName, args: serde_json::Value, ctx: &ToolCtx) -> Result<ToolOutput, ToolError>` where `ToolCtx { db, ledger, market, exec, queen, worker }`.
  - `struct ToolError { code: ToolErrorCode, message: String }` with variants `UnknownTool`, `NoExecutor`, `NotAvailable`, `ReadOnly`, ….
- Consumes: Task 2 repos.

- [ ] **Step 1: Write failing tests** `tests/tools.rs`
  - `market_returns_candles` — `market({coin:"BTCUSDT",tf:"15m",n:10})` with a stubbed feed returns 10 candles.
  - `order_rejected_when_no_executor` — `order(..)` with no executor returns `Err(ToolError { code: NoExecutor, .. })`.
  - `unknown_tool` — `call(..)` with an unknown name returns `Err(UnknownTool)`.
- [ ] **Step 2: Run** `cargo test --test tools` → FAIL.
- [ ] **Step 3: Implement** the registry as a `HashMap<ToolName, fn>`/match. Read tools (`market`, `indicators`, `funding`, `open_interest`, `news`, `universe`, `positions`, `equity`, `history`, `calibration`, `journal_read`) delegate to market/ledger/repos; `journal_write`/`lesson_write` append via `JournalRepo`; `order`/`spawn_worker` are wired in later tasks (return `NotAvailable` until then). **Rule: no tool returns a trading judgment — only data or one physical action.**
- [ ] **Step 4: Run** `cargo test --test tools` → PASS.
- [ ] **Step 5: Commit** `feat(agent): config keys + read-only tool registry`

### Task 4: Perception scan (Jev) and the tool-calling brain

**Files:**
- Create: `src/agent/perception.rs`, `src/agent/brain.rs`, `tests/brain.rs`

**Interfaces:**
- Produces:
  - `async fn perceive(ctx: &Ctx) -> Perception` — builds the <400-token numeric snapshot (`build_snapshot`), calls Jev via `POST /v1/systemone` with `noul`/`score` questions, returns `Perception { score: f64, confidence: f64, flags: Vec<String> }`. Fail-closed → `flags: []`.
  - `struct ChatToolBrain` — `async fn run(&self, session: &mut Session, budget: Budget) -> QueenDecision` — an OpenAI-compatible `/chat/completions` loop that supports tool calls. Emits tool calls as messages; the registry runs them; results are appended; the loop ends when the model emits a final JSON decision or steps are exhausted (→ `hold` with `rationale:"step limit"`).
  - `Session { model: String, system: String, messages: Vec<ChatMessage> }`; `Budget { steps: u32, usd: Decimal }`
- Consumes: Task 3 `ToolRegistry`; `Config` keys.

- [ ] **Step 1: Write failing tests** `tests/brain.rs`
  - `tool_loop_runs_and_concludes` — a fake HTTP client returning `[{tool_calls:[market]}, {content: final JSON}]` yields a `QueenDecision` with the parsed `actions`.
  - `step_limit_yields_hold` — a fake client that always returns a tool call, with `budget.steps = 2`, returns `{ actions: [], rationale: "step limit" }` after 2 rounds and no third request.
  - `malformed_json_yields_hold` — a final message with unparseable content returns `{ actions: [], rationale: "parse failure" }`.
- [ ] **Step 2: Run** `cargo test --test brain` → FAIL.
- [ ] **Step 3: Implement** `perception.rs` and `brain.rs`. The brain deserializes the final decision with `serde_json` into the `QueenDecision` schema (Task 5); on any parse error it returns `hold` with a reason. No risk opinion lives here. The brain takes an HTTP client as a trait so tests inject a fake.
- [ ] **Step 4: Run** `cargo test --test brain` → PASS.
- [ ] **Step 5: Commit** `feat(agent): Jev perception + tool-calling brain`

---

## Phase 3 — The decision & validation

### Task 5: Queen contract types and schema validation

**Files:**
- Create: `src/agent/types.rs`, `src/agent/validate.rs`, `tests/validate.rs`

**Interfaces:**
- Produces:
  - `EdgeClass` enum (verbatim from Global Constraints), `Action`, `Side`.
  - `QueenIntent { action, coin: Option<String>, side: Option<Side>, size_usd: Option<Decimal>, leverage: Option<f64>, stop_px: Option<Decimal>, take_profit_px: Option<Decimal>, edge_class: EdgeClass, thesis: String, invalidation: String, confidence: f64, evidence: Vec<String> }`
  - `QueenDecision { actions: Vec<QueenIntent>, rationale: String }`
  - `fn schema_validate(d: QueenDecision) -> Result<QueenDecision, Vec<String>>` — pure; requires a known `edge_class` for every non-`hold` intent, `size_usd` positive and finite for `open`/`add`, valid `action`. (Unknown variants are already rejected by serde; this catches the semantic invariants.)
- Consumes: none (pure).

- [ ] **Step 1: Write failing tests** `tests/validate.rs`
  - `missing_edge_class_rejected` — an `open` intent built without an `edge_class` (serde default/`Option` probe) → `Err` listing `edge_class`. (Model the contract so a missing class is impossible to construct normally; test via a raw JSON path that lacks it.)
  - `unknown_edge_class_rejected` — JSON `"edge_class":"vibes"` fails `serde_json::from_str::<QueenIntent>`.
  - `zero_size_rejected` — `size_usd: Decimal::ZERO` → `Err` from `schema_validate`.
  - `hold_without_fields_accepted` — `{ actions: [], rationale: "no edge" }` → `Ok`.
- [ ] **Step 2: Run** `cargo test --test validate` → FAIL.
- [ ] **Step 3: Implement** `types.rs` and `schema_validate` in `validate.rs`.
- [ ] **Step 4: Run** `cargo test --test validate` → PASS.
- [ ] **Step 5: Commit** `feat(agent): Queen contract types + schema validation`

### Task 6: Physical validation (venue) with position ceiling

**Files:**
- Create: `src/agent/validate.rs` (extend), `tests/validate_physical.rs`

**Interfaces:**
- Produces: `fn physical_validate(intent: QueenIntent, venue: &dyn VenueView, open_count: usize, margin: &dyn MarginView) -> Result<QueenIntent, RejectReason>` where `VenueView` exposes `symbol_exists(&str) -> bool`, `min_notional(&str) -> Decimal`, `bracket_max_leverage(&str, Decimal) -> f64`, `lot_size(&str) -> Decimal`, `tick_size(&str) -> Decimal`; `MarginView` exposes `remaining() -> Decimal`. `RejectReason` is an enum (`PositionCap`, `InsufficientMargin`, `UnknownSymbol`, `ReduceOnlyExceedsPosition`, …) with a `&'static str` code.
- Consumes: Task 5 types; `src/exchange/binance/brackets.rs`.

- [ ] **Step 1: Write failing tests** `tests/validate_physical.rs`
  - `position_cap_rejected` — `open_count == AGENT_MAX_POSITIONS` (10) and an `open` intent → `Err(RejectReason::PositionCap)`.
  - `leverage_clamped_to_bracket` — intent `leverage: 125.0`, bracket max `20.0` → `Ok` with `leverage` rewritten to `20.0`.
  - `reduce_only_exceeds_position_rejected` — `close` with `size_usd` > position → `Err(ReduceOnlyExceedsPosition)`.
  - `unknown_symbol_rejected` — `symbol_exists` false → `Err(UnknownSymbol)`.
- [ ] **Step 2: Run** `cargo test --test validate_physical` → FAIL.
- [ ] **Step 3: Implement** `physical_validate`. It must **never** consult confidence, conviction, correlation, or regime — venue and margin only. Return the clamped intent on success.
- [ ] **Step 4: Run** `cargo test --test validate_physical` → PASS.
- [ ] **Step 5: Commit** `feat(agent): physical validation + operational position ceiling`

---

## Phase 4 — Workers

### Task 7: Worker lifecycle with read-only enforcement

**Files:**
- Create: `src/agent/workers.rs`, `tests/workers.rs`

**Interfaces:**
- Produces:
  - `async fn spawn_worker(spec: WorkerSpec, ctx: &WorkerCtx) -> Result<WorkerMemo, WorkerError>` where `WorkerSpec { name: String, question: String, tools: Vec<ToolName>, budget_tokens: u32, deadline_ms: u64 }`, `WorkerCtx` carries a read-only `ToolRegistry` wrapper.
  - `WorkerMemo { name: String, findings: String, numbers: HashMap<String, f64>, confidence: f64, missing: bool }`
  - `fn read_only_registry(inner: &ToolRegistry, write_tools: &HashSet<ToolName>) -> ReadOnlyRegistry` — wraps the registry and rejects any `write_tools` call with `ToolError { code: ReadOnly }`.
- Consumes: Task 3 registry; Task 2 `WorkerRepo`/`MemoRepo`.

- [ ] **Step 1: Write failing tests** `tests/workers.rs`
  - `worker_cannot_order` — a worker whose tool list includes `order` → the call returns `Err(ReadOnly)` and the attempt is recorded.
  - `worker_cannot_journal_write` — same for `journal_write`.
  - `worker_cannot_spawn` — same for `spawn_worker`.
  - `deadline_returns_missing_memo` — a worker that exceeds `deadline_ms` returns a memo with `missing: true` and does not block.
  - `concurrency_cap` — spawning a 5th concurrent worker is rejected with `WorkerCap`.
- [ ] **Step 2: Run** `cargo test --test workers` → FAIL.
- [ ] **Step 3: Implement** `workers.rs`. Workers share the same `ChatToolBrain` with a restricted tool set; their only output is a memo. `AGENT_WORKERS_MAX` concurrent (a `tokio::sync::Semaphore`), `AGENT_WORKER_TOKENS`, `AGENT_WORKER_DEADLINE_MS` (`tokio::time::timeout`) enforced.
- [ ] **Step 4: Run** `cargo test --test workers` → PASS.
- [ ] **Step 5: Commit** `feat(agent): read-only worker lifecycle`

---

## Phase 5 — The loop

### Task 8: The Queen loop (triggers → perceive → reason → decide → execute)

**Files:**
- Create: `src/agent/loop.rs`, `tests/loop.rs`

**Interfaces:**
- Produces: `struct QueenLoop { /* … */ }` with `async fn run(self, shutdown: CancellationToken)` — event-driven (no 10s tick): registers triggers (candle close, move ≥ `AGENT_MOVE_ATR`×ATR, stop proximity, funding flip, news, review timer via `tokio::time::interval`), and on each trigger runs `perceive → [reason if flagged] → schema_validate → physical_validate(per action, sequential margin) → persist decision+thesis+evidence before executing → execute via Executor → on close, write review/lesson`.
- Consumes: Tasks 3, 4, 5, 6, 7, memory, `src/ledger.rs`, `src/exec/`.

- [ ] **Step 1: Write failing tests** `tests/loop.rs`
  - `hold_journalled` — a cycle that returns `{ actions: [] }` writes a `hold` journal entry with its rationale.
  - `decision_persisted_before_execute` — assert the `decisions` row exists before the fake executor is called (ordering via a recording executor).
  - `sequential_margin` — two `open` actions where the second exceeds remaining margin → first executed, second rejected `insufficient_margin`, reason fed back.
  - `disabled_is_inert` — with `AGENT_ENABLED=false`, the loop is never constructed and boot is a no-op.
- [ ] **Step 2: Run** `cargo test --test loop` → FAIL.
- [ ] **Step 3: Implement** `loop.rs`, wiring `src/main.rs` to construct and run it only when `AGENT_ENABLED=true`. Use `tokio::select!` over triggers and the shutdown `CancellationToken`.
- [ ] **Step 4: Run** `cargo test --test loop` → PASS.
- [ ] **Step 5: Commit** `feat(agent): event-driven Queen loop`

---

## Phase 6 — Evolution

### Task 9: Playbook versioning + shadow-run + promotion gate

**Files:**
- Create: `src/agent/evolution.rs`, `tests/evolution.rs`

**Interfaces:**
- Produces:
  - `fn propose_playbook_edit(body: &str, reason: &str, evidence_trade_ids: &[String]) -> Result<()>` — stores an inactive version.
  - `async fn shadow_run(version: u32, ctx: &Ctx) -> ShadowResult` — replays `AGENT_SHADOW_TRADES` intended actions without executing.
  - `fn promote(version: u32, current: u32, metrics: &PromoMetrics) -> PromoteDecision` — deterministic; compares expectancy net of fees, calibration delta, selectivity, max drawdown; **edge-thesis edits additionally require a shifted-regime out-of-sample win**. `PromoteDecision` is `Promote | Discard`.
- Consumes: Task 2 `PlaybookRepo`; the replay harness.

- [ ] **Step 1: Write failing tests** `tests/evolution.rs`
  - `promote_on_better_expectancy` — candidate expectancy `0.4` vs current `0.1` (equal DD) → `Promote`.
  - `discard_on_worse_expectancy` — candidate `0.05` vs `0.1` → `Discard`.
  - `edge_thesis_shift_window_required` — an edit that changes `edge_thesis` and beats on later trades but loses on a shifted window → `Discard`.
  - `inactive_version_stored` — `propose_playbook_edit` does not change `current()`.
- [ ] **Step 2: Run** `cargo test --test evolution` → FAIL.
- [ ] **Step 3: Implement** `evolution.rs`. The gate is **code**, never the Queen — the Queen proposes, code promotes.
- [ ] **Step 4: Run** `cargo test --test evolution` → PASS.
- [ ] **Step 5: Commit** `feat(agent): playbook evolution with code-owned promotion gate`

### Task 10: Calibration & edge attribution metrics

**Files:**
- Create: `src/agent/metrics.rs`, `tests/metrics.rs`

**Interfaces:**
- Produces:
  - `fn brier(said: f64, outcomes: &[f64]) -> f64`
  - `fn edge_attribution(trades: &[ClosedTrade]) -> HashMap<EdgeClass, EdgeStats>` where `EdgeStats { n: usize, expectancy: Decimal }`
  - `fn readiness() -> Readiness { closed_trades: usize, calibration: f64, shadow: String }` — dashboard feed, never a gate.

- [ ] **Step 1: Write failing tests** `tests/metrics.rs`
  - `brier_perfect_is_zero` — said `1.0` on all wins → `0.0`.
  - `edge_attribution_groups` — 3 trades (`Microstructure`×2, `Trend`×1) → correct counts and per-class expectancy.
- [ ] **Step 2: Run** `cargo test --test metrics` → FAIL.
- [ ] **Step 3: Implement** `metrics.rs`.
- [ ] **Step 4: Run** `cargo test --test metrics` → PASS.
- [ ] **Step 5: Commit** `feat(agent): calibration + edge attribution metrics`

---

## Phase 7 — Execution & live

### Task 11: SimExecutor wiring and the live switch

**Files:**
- Modify: `src/exec/sim.rs`, `src/exchange/binance/executor.rs`, `src/main.rs`, `src/config.rs`
- Create: `tests/live_switch.rs`

**Interfaces:**
- Produces: `fn build_executor(cfg: &Config) -> Result<Box<dyn Executor>>` — `SimExecutor` when `DRY_RUN=true`; the Binance executor when `MODE=live`. `Config::from_env()` returns `Err` naming the missing key unless all four live acks are present (Global Constraints). Isolated margin + bracket-aware leverage are set per order.

- [ ] **Step 1: Write failing tests** `tests/live_switch.rs`
  - `live_without_ack_errors` — `MODE=live` missing `AGENT_LIVE_ACK` → `Config::from_env()` returns `Err` naming the missing key.
  - `live_with_all_acks_builds_executor` — all acks present → returns the Binance executor (stubbed transport).
  - `dry_builds_sim_executor` — default → `SimExecutor`.
- [ ] **Step 2: Run** `cargo test --test live_switch` → FAIL.
- [ ] **Step 3: Implement** the wiring; keep `MARGIN_MODE=isolated` applied on every `open`.
- [ ] **Step 4: Run** `cargo test --test live_switch` → PASS.
- [ ] **Step 5: Commit** `feat(agent): SimExecutor + gated live switch`

---

## Phase 8 — Dashboard

### Task 12: Queen dashboard (rails, edge thesis, staff, resizable)

**Files:**
- Create: `dashboard/` (React 19 + Vite), `dashboard/src/main.tsx`, `App.tsx`, `styles.css`, `layout.ts`, components `EdgeThesis.tsx`, `PositionsRail.tsx`, `ThesisRail.tsx`, `ThinkingRail.tsx`, `StaffRail.tsx`, `ContextRail.tsx`, `useFeed.ts`.

**Interfaces:**
- Produces: a dashboard at `/` reading SSE (`GET /events`) and `GET /snapshot` from the Rust server. Five resizable rails (Context, Positions, Thesis, Thinking, Staff & process) with a gold **edge thesis** strip above them, per-card resize handles, per-browser `localStorage` persistence (keys `autobees.rails.v1`, `autobees.cards.v1`). Visual language: beebots `--page:#08070c`, `--card:#13121a`, gold `#e3b341` Queen identity, Inter + JetBrains Mono.

- [ ] **Step 1: Scaffold** `dashboard/` with Vite + React 19; `pnpm dev` renders an empty dark shell.
- [ ] **Step 2: Implement `layout.ts`** — `Layout { columns, widths, rails, heights }`, `parseLayout`, `loadLayout`, `saveLayout`, gutter drag + card-edge resize (mirror the reference mockup `docs/dashboard-mockup.html` if present, else the design §8.10).
- [ ] **Step 3: Implement the five rails + edge-thesis strip** consuming the feed; numbers render in JetBrains Mono, statuses colour-coded.
- [ ] **Step 4: Wire SSE** and the readiness strip (`closed trades, calibration, shadow`).
- [ ] **Step 5: Verify** `pnpm --dir dashboard build` passes `tsc --noEmit` + `vite build`.
- [ ] **Step 6: Commit** `feat(dashboard): five-rail Queen cockpit with edge thesis`

---

## Phase 9 — Harness & parity

### Task 13: End-to-end dry harness + replay + kill-switch parity

**Files:**
- Create: `tests/e2e_agent.rs`, `tests/parity.rs`
- Modify: the replay path

**Interfaces:**
- Produces: an e2e harness with a scripted `ChatToolBrain` (fixed transcript) driving the full loop against the `SimExecutor`; a replay path proving decisions are reproducible from a fixed transcript; a parity test asserting `AGENT_ENABLED=false` is byte-identical to the L1 reference.

- [ ] **Step 1: Write failing tests** `tests/parity.rs`
  - `disabled_is_byte_identical` — boot with `AGENT_ENABLED=false` and assert no `agent` module is initialised (a flag in `runtime`) and the boot log is the reference string.
  - `replay_reproduces_decisions` — the same transcript twice → identical `decisions` rows.
- [ ] **Step 2: Run** `cargo test --test parity` → FAIL.
- [ ] **Step 3: Implement** the harness and parity guards.
- [ ] **Step 4: Run** `cargo test` (full suite) → PASS.
- [ ] **Step 5: Commit** `test: e2e agent harness + replay + kill-switch parity`

---

## Self-Review (run inline — no subagent)

**Spec coverage:** every `docs/2026-10-18-autonomous-agent-design.md` section maps: §2.1 edge thesis → Tasks 5,6,9,10,12; §8.1 contract → Task 5; §8.2 loop → Task 8; §8.3 workers → Task 7; §8.4 tools → Task 3; §8.5 triggers → Task 8; §8.6 validation → Tasks 5,6; §8.7 memory → Task 2; §8.8 evolution → Task 9; §8.9 engine → Tasks 8,11; §8.10 dashboard → Task 12; §9 live → Task 11; §10 config → Task 3; §11 testing → Tasks throughout + Task 13; §12 metrics → Task 10; §13 risks → Review Focus. No gaps.

**Type consistency:** `QueenDecision`/`QueenIntent`/`EdgeClass` defined once in Task 5 and reused everywhere. `ToolName`, `ToolError`, `ToolCtx` in Task 3. `ToolRegistry` reused by Tasks 4,7,8. `JournalRepo`/`PlaybookRepo` in Task 2. `Decimal` is the money type everywhere; `f64` only for leverage/confidence. Names are consistent across tasks.

**Precision:** no `f64` touches a balance, price, notional, or size. The venue's decimal strings deserialize into `Decimal`; rounding to lot/tick is done in `Decimal`, not floating point.

**Review Focus:** each of the five failure modes has its test in the owning task (Task 6, 7, 6, 5, 9 respectively).

**Proportion:** the plan is interface-level; bodies appear only for schema and the promotion-gate algorithm, which the signature and tests do not determine. It is shorter than the spec it implements in prose volume, while pinning more decisions.
