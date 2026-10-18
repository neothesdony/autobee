# autobees — Rust engine (port of the TypeScript design)

**Goal:** the same Queen, in Rust. Same env keys, same HTTP contract (`/health`, `/snapshot`, `/events`), same
SQLite tables, same decision contract and two-layer validation. The React dashboard is unchanged and reads the
same snapshot.

**Why a port, not a fork:** beebots is TypeScript. Only the design and the test intent carry over; the Binance
adapter, feed, executor and server are rewritten.

**Layout:** `rust/` is a single binary crate (`autobees`). Root TS stays on `main` as history; the dashboard keeps
living in `dashboard/`.

**Stack:** Rust 2024, tokio, axum 0.8 (SSE), reqwest (rustls), rusqlite (bundled), serde, hmac/sha2/hex, tracing,
thiserror/anyhow, async-trait. Money and prices are `f64` (same precision model as the venue's decimal strings).

## Invariants (unchanged from the spec)

- `AGENT_ENABLED=false` → boot logs `autobees boot — agent disabled`, no agent module initialised, exit 0.
- Every non-hold intent carries `edge_class`; schema failure → hold, never throw.
- Physical validation consults venue + margin only: symbol, min notional, bracket leverage, tick size, position cap,
  reduce-only ceiling. No confidence, correlation or regime.
- The decision row is written before any order is sent.
- Workers get a registry that refuses `order`, `journal_write`, `lesson_write`, `spawn_worker`.
- Live needs all four acks: `MODE=live`, `DRY_RUN=false`, `LIVE_ACK`, `AGENT_LIVE_ACK`.
- Isolated margin per position via Binance `marginType=ISOLATED` in `prepare`.
- Hold is a decision and is journalled with its reason.

## Modules

```
rust/src/
  config.rs        env -> Config (zod-equivalent manual parse, names the missing key)
  db.rs            rusqlite connection + schema (same tables)
  ledger.rs        multi-position books, mark-to-market, margin, risk at stops
  snapshot.rs      state hash + approx tokens
  events.rs        broadcast bus for SSE
  server.rs        axum: /health, /snapshot, /events
  main.rs          boot; disabled path is inert
  agent/
    types.rs       EdgeClass, QueenIntent, QueenDecision
    validate.rs    schema + physical
    memory.rs      journal / thesis / playbook / workers / memos / calibration
    metrics.rs     brier, edge attribution, readiness
    evolution.rs   playbook edit, promotion gate (code-owned)
    brain.rs       OpenAI-compatible tool loop (reqwest)
    tools.rs       registry + read-only view
    workers.rs     spawn, deadline, concurrency, memo parse
    perception.rs  Laya single-shot, fail-closed
    loop.rs        triggers, cycle, persist-before-execute
    runtime.rs     assembly
  exchange/
    types.rs       MarketApi / Executor traits
    binance/
      sign.rs      HMAC-SHA256 signed query
      parse.rs     klines, instruments, funding
      public.rs    instruments, tickers, candles, funding, OI
      private.rs   balance, margin/leverage, orders, positions
      brackets.rs  leverage tiers
      executor.rs  live executor
  exec/sim.rs      paper fills at the touch
rust/tests/
  validate.rs  ledger.rs  memory.rs  evolution.rs  metrics.rs
  brain.rs     workers.rs loop.rs  binance.rs  parity.rs
```

## Tasks

1. **config + types + validate.** Manual env parse with the same names/defaults. `EdgeClass` enum, `QueenIntent`,
   `QueenDecision`, `schema_validate`, `physical_validate`. Tests: missing/unknown edge class, NaN size, empty
   hold accepted; position cap, bracket clamp, reduce-only ceiling, unknown symbol.
2. **ledger + db + memory.** `apply_fill` (open/add/reduce/flip), mark, free margin, risk at stops. Schema identical
   to TS. Repos with the same signatures. Tests: apply/reduce/flip, journal ordering/tag, playbook versioning,
   thesis open/close.
3. **metrics + evolution.** Brier, per-edge expectancy, readiness. Promotion gate: trades ≥ 25, expectancy, drawdown
   ≤ 1.25×, calibration, selectivity −15%, shifted-window rule for thesis edits. Tests mirror the TS suite.
4. **exchange.** Signing (known-vector test), kline/instrument parsing, public market, private client with
   `prepare` (ISOLATED + leverage), live executor, sim executor. Tests: signature determinism, parse, sim fill.
5. **agent.** Tool registry (read tools + journal/lesson + order/spawn hooks), brain tool loop over
   `/chat/completions` (step limit → hold `"step limit"`, bad JSON → `"parse failure"`), workers (READ_ONLY,
   deadline, cap, memo), perception (no key → empty).
6. **loop + runtime + server.** Cycle: mark, perceive, brain, schema, persist, per-action physical validation
   (sequential margin), execute, journal. Triggers: review timer, move ≥ ATR, stop proximity, funding flip,
   candle close. Axum server with the exact snapshot fields the dashboard reads.
7. **parity.** Disabled boot line; a scripted transcript run twice yields identical decision rows; dashboard
   contract snapshot shape.

## Verification

`cargo test` (all), `cargo clippy --all-targets -- -D warnings`, `cargo fmt --check`, plus the dashboard build.
