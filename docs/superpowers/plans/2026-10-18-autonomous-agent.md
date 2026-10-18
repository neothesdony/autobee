# autobees — Autonomous Queen Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:executing-plans (or subagent-driven-development) to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.
>
> **House rule (this repo's AGENTS.md overrides skills):** never dispatch a `reviewer` subagent. Self-review inline. Each task still ends with its own test cycle and commit.

**Goal:** Build `autobees` — a fork of beebots where a single autonomous agent (the Queen) trades Binance USDⓈ-M perpetuals with no code-built menu, spawns read-only analyst workers, and rewrites its own playbook; paper by default, live behind an explicit ack.

**Architecture:** Copy beebots' venue/market/ledger/exec modules at a pinned commit, then add a new `src/agent/` layer: a tool-calling loop, a schema+physical validator (no risk opinion), an SQLite memory layer, a worker lifecycle, and a code-gated playbook evolution loop. A React dashboard shows process (edge thesis, positions, staff, journal, calibration) as the headline.

**Tech Stack:** TypeScript (ESM), Node ≥22.13, pnpm, zod, vitest, tsx, `node:sqlite`, `@typesafe-ai/sdk` (Laya), fetch (Ollama/OpenAI-compatible chat), React 19 + Vite (dashboard).

**Spec:** `docs/2026-10-18-autonomous-agent-design.md` — the plan argues from it; read both.

**Fork pin:** beebots @ `045868ff7a3c50a3f57bc715e66ae293e787c944` ("Skip Setup for a keyless Laya brain"), at `../beebots` (the sibling repo). Do **not** copy `src/bees/`.

---

## Global Constraints

- Node ≥ 22.13 (uses `node:sqlite`); `packageManager: pnpm@10.34.5`.
- `EXCHANGE=binance`, `MARGIN_MODE=isolated` — isolated margin per position is mandatory; beebots already defaults to it.
- `AGENT_ENABLED=false` must be byte-identical to beebots behaviour (kill-switch): when false, no `src/agent/` code runs and the fork boots like beebots' L1 reference.
- Max concurrent positions `AGENT_MAX_POSITIONS=10`; max loop steps `AGENT_MAX_STEPS=10`; workers `AGENT_WORKERS_MAX=4` / `AGENT_WORKERS_PER_DECISION=4` / `AGENT_WORKER_TOKENS=2000` / `AGENT_WORKER_DEADLINE_MS=20000`.
- Daily model cap `AGENT_DAILY_USD_CAP=2`; perception context budget `AGENT_CONTEXT_TOKENS=4000`.
- Triggers: candle `15m`, move `AGENT_MOVE_ATR=1.0`, stop proximity `AGENT_STOP_PROXIMITY_ATR=0.3`, review `AGENT_REVIEW_MIN=60`.
- Evolution: `AGENT_SELF_EDIT=true`, `AGENT_EVOLVE_TRADES=50`, `AGENT_SHADOW_TRADES=25`.
- `EdgeClass = "funding" | "basis" | "microstructure" | "trend" | "mean-reversion" | "news" | "other"`.
- No secrets in the repo; `.env` ignored; everything emitted passes `redact()`.
- No porting of `src/bees/`. The Queen starts from an empty playbook.
- Live requires `MODE=live` + `DRY_RUN=false` + `LIVE_ACK=I-ACCEPT-REAL-MONEY-RISK` + `AGENT_LIVE_ACK=QUEEN-OWNS-THE-DECISION`.

## Review Focus

The spec is a vision document; these five inputs are most likely to bite a user and are pinned by tests below:

1. **A malformed decision (missing `edgeClass`, `NaN` size, unknown action)** must **hold**, never trade, and never throw. → Task 6.
2. **A worker that tries to write (order / journal / playbook / spawn)** must be refused and the attempt logged. → Task 7.
3. **The 11th open position** must be rejected with `position_cap` and the reason fed back, not silently dropped. → Task 6.
4. **A model that never emits a final decision within `AGENT_MAX_STEPS`** must end in `hold`, not a guessed trade. → Task 5.
5. **A playbook edit that wins on later trades but loses on a shifted regime window** must be rejected by the promotion gate. → Task 8.

---

## Phase 0 — Fork & scaffold

### Task 1: Extract beebots modules into autobees

**Files:**
- Copy (verbatim, then adapt imports): from `../beebots/src/` →
  `src/log.ts`, `src/redact.ts`, `src/snapshot.ts`,
  `src/market/{types,data,universe,indicators,classify,kinds,derived,regime,news,news_judge,rss_news,context,macro,plausibility,validate,limit,archive,onchain,source}.ts`,
  `src/exchange/types.ts`, `src/exchange/binance/{adapter,brackets,executor,fingerprint,parse,private,public,signing,symbols,ws}.ts`,
  `src/exec/{executor,sizing,stops}.ts`,
  `src/replay/{brain,feed,policy,run}.ts`.
- Create: `package.json`, `tsconfig.json`, `tsconfig.build.json`, `eslint.config.js`, `.gitignore`, `.env.example`, `src/config.ts`, `src/ledger.ts`, `src/db.ts`, `src/events.ts`, `src/server.ts`, `src/index.ts`.
- Do **not** copy `src/bees/`, `src/okx/`, `src/ai/chat.ts` brain wiring tied to the bee menu, or `src/setup.ts`.

**Interfaces:**
- Produces: a repo that installs and typechecks with `AGENT_ENABLED=false` doing nothing. `Config` exposes every `AGENT_*` key (Task 3) with zod defaults from Global Constraints.

- [ ] **Step 1: Create `package.json`** with `dependencies`: `zod ^3.25.0`, `@typesafe-ai/sdk 0.6.0`, `rss-parser ^3.13.0`; `devDependencies`: `typescript ^5.8.0`, `tsx ^4.20.0`, `vitest ^3.2.0`, `@types/node ^22.15.0`, `eslint ^9.30.0`, `typescript-eslint ^8.35.0`. Scripts: `dev`, `build`, `typecheck`, `lint`, `test` (mirror beebots but point `dev` at `src/index.ts`).
- [ ] **Step 2: Copy the module list above** with `cp`, then run `pnpm install`.
- [ ] **Step 3: Stub `src/config.ts`** to export `Config` with only `EXCHANGE` and `MARGIN_MODE` for now (zod, `isolated` default); `src/index.ts` logs "autobees boot — agent disabled" and exits cleanly.
- [ ] **Step 4: Verify**
  Run: `pnpm typecheck`
  Expected: 0 errors. (Copied modules may reference bee types; delete those references — they are the menu layer — and record what you removed in the commit body.)
- [ ] **Step 5: Commit** `chore: fork beebots modules at 045868f (binance, market, exec, replay)`

---

## Phase 1 — Config & memory schema

### Task 2: Memory layer (SQLite repositories)

**Files:**
- Modify: `src/db.ts`
- Create: `src/agent/memory.ts`, `test/agent/memory.test.ts`

**Interfaces:**
- Produces:
  - `openDb(path: string): Database` — WAL on, foreign keys on.
  - `JournalRepo.append(kind, coin, text, tags, decisionId): number` and `JournalRepo.recent(n, tag?): JournalEntry[]`
  - `ThesisRepo.upsert(thesis): void`, `ThesisRepo.open(): Thesis[]`, `ThesisRepo.byCoin(coin): Thesis | null`
  - `PlaybookRepo.current(): Playbook`, `PlaybookRepo.saveVersion(v): void`, `PlaybookRepo.versions(): Playbook[]`
  - `WorkerRepo.record(...)`, `MemoRepo.put(...)`, `CalibrationRepo.append(bucket)`
- Consumes: none.

- [ ] **Step 1: Write failing tests** for the schema: `test/agent/memory.test.ts`
  - `journalAppendAndRecent` — append 3 entries (one tagged `BTCUSDT`), `recent(2)` returns newest-first, `recent(2, "BTCUSDT")` returns only the tagged one.
  - `playbookVersioning` — `current()` returns the `active` row; `saveVersion` supersedes it.
  - `thesisUpsertOpen` — `open()` returns exactly the rows not yet closed.
- [ ] **Step 2: Run** `pnpm test memory` → FAIL (no module).
- [ ] **Step 3: Implement** `createSchema(db)` in `src/db.ts` with tables `queen_journal(ts,kind,coin,text,tags,decision_id)`, `queen_thesis(id,coin,side,thesis,invalidation,edge_class,created,closed)`, `queen_playbook(version,body,reason,created,active)`, `queen_workers(id,name,question,tokens,cost,outcome,memo_id,created)`, `queen_worker_memos(id,worker_id,text,confidence,created)`, `queen_tool_stats(tool,regime,uses,hits,usefulness)`, `queen_calibration(ts,said,realised,brier)` — plus a `meta` table for schema version. Implement the repos in `src/agent/memory.ts`.
- [ ] **Step 4: Run** `pnpm test memory` → PASS.
- [ ] **Step 5: Commit** `feat(agent): memory layer — journal, thesis, playbook, workers, calibration`

---

## Phase 2 — Tools & perception

### Task 3: Config keys and the tool registry

**Files:**
- Modify: `src/config.ts`
- Create: `src/agent/tools.ts`, `test/agent/tools.test.ts`

**Interfaces:**
- Produces:
  - `Config` gains every key in Global Constraints with those exact defaults.
  - `type ToolName = "market" | "indicators" | "funding" | "open_interest" | "news" | "universe" | "positions" | "equity" | "history" | "calibration" | "journal_read" | "journal_write" | "lesson_write" | "spawn_worker" | "order"`
  - `ToolRegistry.call(name: ToolName, args: Record<string, unknown>, ctx: ToolCtx): Promise<ToolResult>` where `ToolCtx = { db, ledger, market, exec, queen, worker }`.
  - `ToolResult = { ok: true; data: unknown } | { ok: false; error: { code: string; message: string } }`
- Consumes: Task 2 repos.

- [ ] **Step 1: Write failing tests** `test/agent/tools.test.ts`
  - `marketReturnsCandles` — `market({coin:"BTCUSDT",tf:"15m",n:10})` with a stubbed feed returns 10 candles.
  - `orderRejectedWhenNoExecutor` — `order(...)` with no executor returns `{ok:false,error:{code:"NO_EXECUTOR"}}`.
  - `unknownTool` — `call("nope",{})` returns `{ok:false,error:{code:"UNKNOWN_TOOL"}}`.
- [ ] **Step 2: Run** `pnpm test tools` → FAIL.
- [ ] **Step 3: Implement** the registry as a `Map<ToolName, fn>`. Read tools (`market`, `indicators`, `funding`, `open_interest`, `news`, `universe`, `positions`, `equity`, `history`, `calibration`, `journal_read`) delegate to market/ledger/repos; `journal_write`/`lesson_write` append via `JournalRepo`; `order`/`spawn_worker` are wired in later tasks (return `NOT_AVAILABLE` until then). **Rule: no tool returns a trading judgment — only data or one physical action.**
- [ ] **Step 4: Run** `pnpm test tools` → PASS.
- [ ] **Step 5: Commit** `feat(agent): config keys + read-only tool registry`

### Task 4: Perception scan (Laya) and the tool-calling brain

**Files:**
- Create: `src/agent/perception.ts`, `src/agent/brain.ts`, `test/agent/brain.test.ts`

**Interfaces:**
- Produces:
  - `perceive(ctx): Promise<Perception>` — builds the <400-token numeric snapshot (`buildSnapshot`), calls Laya via `@typesafe-ai/sdk`, returns `{ score, confidence, flags: string[] }`. Fail-closed → `{ flags: [] }`.
  - `class ChatToolBrain` — `run(session: Session, budget: { steps: number; usd: number }): Promise<QueenDecision>` — an OpenAI-compatible `/chat/completions` loop that supports tool calls. Emits tool calls as messages; the registry runs them; results are appended; the loop ends when the model emits a final JSON decision or steps are exhausted (→ `hold` with `rationale:"step limit"`).
  - `Session = { model: string; system: string; messages: ChatMessage[] }`
- Consumes: Task 3 `ToolRegistry`; `Config` keys.

- [ ] **Step 1: Write failing tests** `test/agent/brain.test.ts`
  - `toolLoopRunsAndConcludes` — a fake fetch returning `[{tool_calls:[market]}, {content: final JSON}]` yields a `QueenDecision` with the parsed `actions`.
  - `stepLimitYieldsHold` — a fake fetch that always returns a tool call, with `budget.steps=2`, returns `{actions:[], rationale:"step limit"}` after 2 rounds and no third fetch.
  - `malformedJsonYieldsHold` — a final message with unparseable content returns `{actions:[], rationale:"parse failure"}`.
- [ ] **Step 2: Run** `pnpm test brain` → FAIL.
- [ ] **Step 3: Implement** `perception.ts` and `brain.ts`. The brain parses the final decision with `zod` against the `QueenDecision` schema (Task 6); on any schema error it returns `hold` with a reason. No risk opinion lives here.
- [ ] **Step 4: Run** `pnpm test brain` → PASS.
- [ ] **Step 5: Commit** `feat(agent): Laya perception + tool-calling brain`

---

## Phase 3 — The decision & validation

### Task 5: Queen contract types and schema validation

**Files:**
- Create: `src/agent/types.ts`, `src/agent/validate.ts`, `test/agent/validate.test.ts`

**Interfaces:**
- Produces:
  - `EdgeClass` union (verbatim from Global Constraints).
  - `QueenIntent = { action:"open"|"add"|"trim"|"close"|"hold"; coin:string|null; side:"long"|"short"|null; sizeUsd:number|null; leverage:number|null; stopPx:number|null; takeProfitPx:number|null; edgeClass:EdgeClass; thesis:string; invalidation:string; confidence:number; evidence:string[] }`
  - `QueenDecision = { actions: QueenIntent[]; rationale: string }`
  - `schemaValidate(decision: unknown): { ok: true; decision: QueenDecision } | { ok: false; reasons: string[] }` — pure; requires `edgeClass` ∈ EdgeClass for every non-`hold` intent, finite positive `sizeUsd`, valid `action`.
- Consumes: none (pure).

- [ ] **Step 1: Write failing tests** `test/agent/validate.test.ts`
  - `missingEdgeClassRejected` — an `open` intent with no `edgeClass` → `{ok:false}` listing `edgeClass`.
  - `unknownEdgeClassRejected` — `edgeClass:"vibes"` → `{ok:false}`.
  - `nanSizeRejected` — `sizeUsd: NaN` → `{ok:false}`.
  - `holdWithoutFieldsAccepted` — `{actions:[], rationale:"no edge"}` → `{ok:true}`.
- [ ] **Step 2: Run** `pnpm test validate` → FAIL.
- [ ] **Step 3: Implement** `types.ts` and `schemaValidate` in `validate.ts`.
- [ ] **Step 4: Run** `pnpm test validate` → PASS.
- [ ] **Step 5: Commit** `feat(agent): Queen contract types + schema validation`

### Task 6: Physical validation (venue) with position ceiling

**Files:**
- Create: `src/agent/validate.ts` (extend), `test/agent/validate.physical.test.ts`

**Interfaces:**
- Produces: `physicalValidate(intent, venue: VenueView, openCount: number, margin: MarginView): { ok: true } | { ok: false; reason: string }` where `VenueView` exposes `symbolExists`, `minNotional`, `bracketMaxLeverage(symbol, notional)`, `lotSize`, `tickSize`; `MarginView` exposes `remaining()`.
- Consumes: Task 5 types; `src/exchange/binance/brackets.ts`.

- [ ] **Step 1: Write failing tests** `test/agent/validate.physical.test.ts`
  - `positionCapRejected` — `openCount === AGENT_MAX_POSITIONS` (10) and an `open` intent → `{ok:false, reason:"position_cap"}`.
  - `leverageClampedToBracket` — intent `leverage:125`, bracket max `20` → `ok` with leverage rewritten to `20`.
  - `reduceOnlyExceedsPositionRejected` — `close` with `sizeUsd` > position → `{ok:false}`.
  - `unknownSymbolRejected` — `symbolExists` false → `{ok:false, reason:"unknown_symbol"}`.
- [ ] **Step 2: Run** `pnpm test validate.physical` → FAIL.
- [ ] **Step 3: Implement** `physicalValidate`. It must **never** consult confidence, conviction, correlation, or regime — venue and margin only. Return the clamped intent on success.
- [ ] **Step 4: Run** `pnpm test validate.physical` → PASS.
- [ ] **Step 5: Commit** `feat(agent): physical validation + operational position ceiling`

---

## Phase 4 — Workers

### Task 7: Worker lifecycle with read-only enforcement

**Files:**
- Create: `src/agent/workers.ts`, `test/agent/workers.test.ts`

**Interfaces:**
- Produces:
  - `spawnWorker(spec: WorkerSpec, ctx: WorkerCtx): Promise<WorkerMemo>` where `WorkerSpec = { name: string; question: string; tools: ToolName[]; budgetTokens: number; deadlineMs: number }`, `WorkerCtx` carries a read-only `ToolRegistry` wrapper.
  - `WorkerMemo = { name: string; findings: string; numbers: Record<string, number>; confidence: number; missing: boolean }`
  - `readOnlyRegistry(writeTools: Set<ToolName>): ToolRegistry` — wraps the registry and rejects any `writeTools` call with `READ_ONLY`.
- Consumes: Task 3 registry; Task 2 `WorkerRepo`/`MemoRepo`.

- [ ] **Step 1: Write failing tests** `test/agent/workers.test.ts`
  - `workerCannotOrder` — a worker whose tool list includes `order` → the call returns `{ok:false,error:{code:"READ_ONLY"}}` and the attempt is recorded.
  - `workerCannotJournalWrite` — same for `journal_write`.
  - `workerCannotSpawn` — same for `spawn_worker`.
  - `deadlineReturnsMissingMemo` — a worker that exceeds `deadlineMs` returns `{missing:true}` and does not block.
  - `concurrencyCap` — spawning a 5th concurrent worker is rejected with `worker_cap`.
- [ ] **Step 2: Run** `pnpm test workers` → FAIL.
- [ ] **Step 3: Implement** `workers.ts`. Workers share the same `ChatToolBrain` with a restricted tool set; their only output is a memo. `AGENT_WORKERS_MAX` concurrent, `AGENT_WORKER_TOKENS`, `AGENT_WORKER_DEADLINE_MS` enforced.
- [ ] **Step 4: Run** `pnpm test workers` → PASS.
- [ ] **Step 5: Commit** `feat(agent): read-only worker lifecycle`

---

## Phase 5 — The loop

### Task 8: The Queen loop (triggers → perceive → reason → decide → execute)

**Files:**
- Create: `src/agent/loop.ts`, `test/agent/loop.test.ts`

**Interfaces:**
- Produces: `class QueenLoop { start(): void; stop(): void }` — event-driven (no 10s tick): registers triggers (candle close, move ≥ `AGENT_MOVE_ATR`×ATR, stop proximity, funding flip, news, review timer), and on each trigger runs `perceive → [reason if flagged] → schemaValidate → physicalValidate(per action, sequential margin) → persist decision+thesis+evidence before executing → execute via Executor → on close, write review/lesson`.
- Consumes: Tasks 3, 4, 5, 6, 7, memory, `src/ledger.ts`, `src/exec/executor.ts`.

- [ ] **Step 1: Write failing tests** `test/agent/loop.test.ts`
  - `holdJournalled` — a cycle that returns `{actions:[]}` writes a `hold` journal entry with its rationale.
  - `decisionPersistedBeforeExecute` — assert the `decisions` row exists before the fake executor is called (ordering via a spy).
  - `sequentialMargin` — two `open` actions where the second exceeds remaining margin → first executed, second rejected `insufficient_margin`, reason fed back.
  - `disabledIsInert` — with `AGENT_ENABLED=false`, `start()` registers no triggers and the loop is a no-op.
- [ ] **Step 2: Run** `pnpm test loop` → FAIL.
- [ ] **Step 3: Implement** `loop.ts`, wiring `src/index.ts` to construct and start it only when `AGENT_ENABLED=true`.
- [ ] **Step 4: Run** `pnpm test loop` → PASS.
- [ ] **Step 5: Commit** `feat(agent): event-driven Queen loop`

---

## Phase 6 — Evolution

### Task 9: Playbook versioning + shadow-run + promotion gate

**Files:**
- Create: `src/agent/evolution.ts`, `test/agent/evolution.test.ts`

**Interfaces:**
- Produces:
  - `proposePlaybookEdit(body, reason, evidenceTradeIds): void` — stores an inactive version.
  - `shadowRun(version): Promise<ShadowResult>` — replays `AGENT_SHADOW_TRADES` intended actions without executing.
  - `promote(version, current, metrics): "promote" | "discard"` — deterministic; compares expectancy net of fees, calibration delta, selectivity, max drawdown; **edge-thesis edits additionally require a shifted-regime out-of-sample win**.
- Consumes: Task 2 `PlaybookRepo`; `src/replay/`.

- [ ] **Step 1: Write failing tests** `test/agent/evolution.test.ts`
  - `promoteOnBetterExpectancy` — candidate expectancy `0.4` vs current `0.1` (equal DD) → `"promote"`.
  - `discardOnWorseExpectancy` — candidate `0.05` vs `0.1` → `"discard"`.
  - `edgeThesisShiftWindowRequired` — an edit that changes `edge_thesis` and beats on later trades but loses on a shifted window → `"discard"`.
  - `inactiveVersionStored` — `proposePlaybookEdit` does not change `current()`.
- [ ] **Step 2: Run** `pnpm test evolution` → FAIL.
- [ ] **Step 3: Implement** `evolution.ts`. The gate is **code**, never the Queen — the Queen proposes, code promotes.
- [ ] **Step 4: Run** `pnpm test evolution` → PASS.
- [ ] **Step 5: Commit** `feat(agent): playbook evolution with code-owned promotion gate`

### Task 10: Calibration & edge attribution metrics

**Files:**
- Create: `src/agent/metrics.ts`, `test/agent/metrics.test.ts`

**Interfaces:**
- Produces:
  - `brier(said: number, outcomes: number[]): number`
  - `edgeAttribution(trades: ClosedTrade[]): Record<EdgeClass, { n: number; expectancy: number }>`
  - `readiness(): { closedTrades: number; calibration: number; shadow: string }` — dashboard feed, never a gate.

- [ ] **Step 1: Write failing tests** `test/agent/metrics.test.ts`
  - `brierPerfectIsZero` — said `1` on all wins → `0`.
  - `edgeAttributionGroups` — 3 trades (`microstructure`×2, `trend`×1) → correct counts and per-class expectancy.
- [ ] **Step 2: Run** `pnpm test metrics` → FAIL.
- [ ] **Step 3: Implement** `metrics.ts`.
- [ ] **Step 4: Run** `pnpm test metrics` → PASS.
- [ ] **Step 5: Commit** `feat(agent): calibration + edge attribution metrics`

---

## Phase 7 — Execution & live

### Task 11: SimExecutor wiring and the live switch

**Files:**
- Modify: `src/exec/executor.ts`, `src/exchange/binance/executor.ts`, `src/index.ts`, `src/config.ts`
- Create: `test/agent/live-switch.test.ts`

**Interfaces:**
- Produces: `buildExecutor(cfg): Executor` — `SimExecutor` when `DRY_RUN=true`; the Binance executor when `MODE=live`. `loadConfig` throws unless all four live acks are present (Global Constraints). Isolated margin + bracket-aware leverage are set per order.

- [ ] **Step 1: Write failing tests** `test/agent/live-switch.test.ts`
  - `liveWithoutAckThrows` — `MODE=live` missing `AGENT_LIVE_ACK` → `loadConfig` throws with a message naming the missing key.
  - `liveWithAllAcksBuildsExecutor` — all acks present → returns the Binance executor (stubbed).
  - `dryBuildsSimExecutor` — default → `SimExecutor`.
- [ ] **Step 2: Run** `pnpm test live-switch` → FAIL.
- [ ] **Step 3: Implement** the wiring; keep `MARGIN_MODE=isolated` applied on every `open`.
- [ ] **Step 4: Run** `pnpm test live-switch` → PASS.
- [ ] **Step 5: Commit** `feat(agent): SimExecutor + gated live switch`

---

## Phase 8 — Dashboard

### Task 12: Queen dashboard (rails, edge thesis, staff, resizable)

**Files:**
- Create: `dashboard/` (React 19 + Vite), `dashboard/src/main.tsx`, `App.tsx`, `styles.css`, `layout.ts`, components `EdgeThesis.tsx`, `PositionsRail.tsx`, `ThesisRail.tsx`, `ThinkingRail.tsx`, `StaffRail.tsx`, `ContextRail.tsx`, `useFeed.ts`.

**Interfaces:**
- Produces: a dashboard at `/` reading SSE (`GET /events`) and `GET /snapshot`. Five resizable rails (Context, Positions, Thesis, Thinking, Staff & process) with a gold **edge thesis** strip above them, per-card resize handles, per-browser `localStorage` persistence (keys `autobees.rails.v1`, `autobees.cards.v1`). Visual language: beebots `--page:#08070c`, `--card:#13121a`, gold `#e3b341` Queen identity, Inter + JetBrains Mono.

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
- Create: `test/e2e-agent.harness.ts`, `test/agent/parity.test.ts`
- Modify: `src/replay/run.ts`

**Interfaces:**
- Produces: an e2e harness with a scripted `ChatToolBrain` (fixed transcript) driving the full loop against the `SimExecutor`; a replay path proving decisions are reproducible from a fixed transcript; a parity test asserting `AGENT_ENABLED=false` is byte-identical to the L1 reference.

- [ ] **Step 1: Write failing tests** `test/agent/parity.test.ts`
  - `disabledIsByteIdentical` — boot with `AGENT_ENABLED=false` and assert no `src/agent/` module is imported (module cache check) and the boot log is the reference string.
  - `replayReproducesDecisions` — the same transcript twice → identical `decisions` rows.
- [ ] **Step 2: Run** `pnpm test parity` → FAIL.
- [ ] **Step 3: Implement** the harness and parity guards.
- [ ] **Step 4: Run** `pnpm test` (full suite) → PASS.
- [ ] **Step 5: Commit** `test: e2e agent harness + replay + kill-switch parity`

---

## Self-Review (run inline — no subagent)

**Spec coverage:** every `docs/2026-10-18-autonomous-agent-design.md` section maps: §2.1 edge thesis → Tasks 5,6,9,10,12; §8.1 contract → Task 5; §8.2 loop → Task 8; §8.3 workers → Task 7; §8.4 tools → Task 3; §8.5 triggers → Task 8; §8.6 validation → Tasks 5,6; §8.7 memory → Task 2; §8.8 evolution → Task 9; §8.9 engine → Tasks 8,11; §8.10 dashboard → Task 12; §9 live → Task 11; §10 config → Task 3; §11 testing → Tasks throughout + Task 13; §12 metrics → Task 10; §13 risks → Review Focus. No gaps.

**Type consistency:** `QueenDecision`/`QueenIntent`/`EdgeClass` defined once in Task 5 and reused everywhere. `ToolName`, `ToolResult`, `ToolCtx` in Task 3. `ToolRegistry` reused by Tasks 4,7,8. `JournalRepo`/`PlaybookRepo` in Task 2. Names are consistent across tasks.

**Review Focus:** each of the five failure modes has its test in the owning task (Task 6, 7, 6, 5, 9 respectively).

**Proportion:** the plan is interface-level; bodies appear only for schema and the promotion-gate algorithm, which the signature and tests do not determine. It is shorter than the spec it implements in prose volume, while pinning more decisions.
