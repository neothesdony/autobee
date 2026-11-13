# autobees — The Queen Design

**Date:** 2026-10-18
**Status:** Implemented. Prose corrected 2026-11-14 to match shipped behaviour; where this document
and the code disagree, the code is the truth. See `GLOSSARY.md` for the vocabulary and `docs/adr/`
for the load-bearing decisions.
**Repo:** `thesdony/autobees` (Rust port of the beebots design, v2026.9.26)
**Owner ask:** "one queen-bee that thinks, analyzes and reasons for itself like a human pro trader, evolves, and can spawn other bees to help it analyze — paper by default, switchable to live."

---

## 1. Intent and why

beebots is **L1 autonomy**: code builds a menu of legal moves and a model picks one label; code then owns size, leverage, stop, veto and forcing. `BrainAsk` proves it — every brain receives `menu` and must return a label from it (`src/ai/types.ts:5-15`).

autobees is **L3**: one agent — the **Queen** — reads real market data, forms a thesis, sizes and stops itself, acts without a code-built menu, and rewrites its own playbook as it learns. Code keeps the *hands*: execution, bookkeeping, venue rules, liquidation clamp. Code stops being the *judge*.

The Queen may also **spawn worker bees** — short-lived analysts it commissions for a specific question — and may decide to sit in cash for as long as it likes.

The experiment: **does an agent given real autonomy, and no code-enforced discipline, behave like a professional trader — or like a gambler?** The dashboard is the evidence.

## 2. Goals

1. The Queen decides **what** to do: open, add, trim, close, or hold, on any eligible instrument, with its own size, leverage, and stop.
2. It may hold **as many concurrent positions as its own calculation says** — position count and per-position size are the Queen's numbers. Code imposes no cap; the only hard limits are available margin and the venue's bracket for each symbol.
2. The Queen **sizes from account equity** — how much money is actually there — not from a fixed ceiling.
3. The Queen **commissions analysts**: it can spawn worker bees, name them, give them a question, and use their memos.
4. The Queen **reasons across multiple steps** with tools, not one 2-second classification.
5. It keeps a **journal and live theses** that persist and change later decisions.
6. It **evolves**: it rewrites its own playbook, never its runtime code.
7. Real data in — the existing feed, not a pre-digested summary.
8. Paper by default; live behind an explicit, deliberate switch.
9. The dashboard shows **process** — thesis, invalidation, journal, worker memos, calibration drift.
10. `AGENT_ENABLED=false` restores beebots behaviour byte-for-byte.

### 2.1 The edge thesis — required output

The Queen must be able to answer one question in one sentence: **why should this system make money?**

That answer is a first-class artifact, not a vibe. It lives at the top of the playbook and has four parts:

| Part | Content |
|---|---|
| **Claim** | one sentence, falsifiable: "Funding flips negative while price holds range highs — shorts pay to stay short into a thin book." |
| **Edge class** | funding · basis · microstructure · trend · mean-reversion · news · other |
| **Evidence** | the trade IDs and counts behind it, and the regime they came from |
| **Decay condition** | what would make the edge disappear: "funding normalises, or bid depth rebuilds above −5%" |

Rules:

1. **Every `QueenIntent` declares its `edge_class`.** A trade that doesn't map to a declared edge is a trade she cannot explain. The decision is malformed and the Queen holds.
2. **The thesis is versioned with the playbook** and revised only with evidence, under the same shadow-test gate as any other process change (§8.8).
3. **The decay condition is checked, not remembered.** It is read at every wake, and a breached decay condition forces a thesis review before new risk.
4. **No thesis, no trade.** If she cannot state why the money should come from the other side of the trade, she stays flat and journals why.

This is the difference between a trader and a generator of orders: a trader can say where the money comes from.

## 3. Non-goals

- The Queen does **not** modify `src/`, deploy, or change its own goals.
- Workers do **not** place orders. Only the Queen acts. (Owner-confirmed.)
- **beebots' bee logic is not ported.** `src/bees/` stays behind: the Queen starts from an empty playbook and earns her own rules.
- No new exchanges or data vendors. **v1 is Binance USDⓈ-M perpetuals only.**
- No COIN-M futures, spot, margin, or options in v1. The venue seam is left open for them; they are not built.
- No OKX path in v1. The beebots adapter stays in the tree as reference, unused.
- No vector/embedding memory in v1.
- No live-by-default, ever.
- Not a backtest engine. `src/replay/` (the replay harness) is reused.

## 4. Anti-goals (failure even if it works)

- **Trading to look busy.** A pro is selective. High trade count with no edge is failure, not productivity.
- **Confidence inflation.** Learning that only makes it more certain, with no calibration gain, is the primary failure mode (§8.8).
- **Unbounded cost.** Workers multiply token spend; a Queen that spawns a committee every candle is broke by Friday.
- **Silent divergence from paper.** Live and paper must run the same loop so results are comparable.

## 5. Constraints

- Rust, edition 2024, `rust-version = "1.85"`, `unsafe_code = "warn"`. A single binary crate `autobees` at the repo root; the React dashboard lives in `dashboard/` and talks to it over HTTP/SSE.
- **A port, not a fork.** Only the beebots *design* and *test intent* carry over; the Binance adapter, feed, executor, ledger and server are rewritten. The dashboard keeps the beebots look.
- **Precision:** money and prices are `rust_decimal::Decimal`, never `f64`. Ratios that are not money — leverage, confidence, ATR multiples, probabilities — are `f64`. The TS design used `number` throughout; Rust corrects this per the fintech rule (no floating point for money).
- Providers already available: `laya` (TypeSafe, single-shot), `local`, `ollama`, `opencode`, `openrouter`. Laya config exists; the OpenAI-compatible chat brain exists in beebots.
- **TypeSafe has no Rust SDK** (only Python and JS). The Queen reaches Jev over the HTTP API — `POST https://api.typesafe.ai/v1/systemone` with `model: "jev-latest"` and typed `noul`/`choice`/`score` questions — via `reqwest`. The deep chat loop uses OpenAI-compatible `/chat/completions`.
- **None of the existing brains can call tools.** `LayaBrain`/`Jev` answer a typed question (one label or one score); `OpenAiCompatBrain` sends one prompt and parses one JSON object. Multi-step tool calling is new code in the port.
- **Jev cannot drive the loop.** It speaks `/v1/systemone` — questions in, typed answers out. It is usable for single-shot perception, scoring and judging one tool result. It cannot request a tool and continue.
- A zero-cost local path remains valuable, but it is a *scanner*, not the thinker.

### 5.1 Venue scope

**One venue: Binance USDⓈ-M perpetual futures (USDT-margined).** Symbols are `*USDT` (`BTCUSDT`, `ETHUSDT`), endpoints under `/fapi`. Later, other venues and product types can be added; not now.

Port of the beebots venue seam (rewritten in Rust, same contracts):

| Concern | Module |
|---|---|
| exchange-neutral contracts | `src/exchange/types.rs` (`MarketApi`, `ExchangeApi`, `OrderReq`, `StopReq`) |
| Binance public data | `src/exchange/binance/public.rs` |
| Binance signed API | `src/exchange/binance/private.rs` |
| symbols, filters, lot/tick | `src/exchange/binance/symbols.rs` |
| **leverage brackets** | `src/exchange/binance/brackets.rs` |
| order execution | `src/exchange/binance/executor.rs` |
| request signing | `src/exchange/binance/sign.rs` |

The venue seam already exists (`MarketApi` / `ExchangeApi`), so adding COIN-M or spot later is an adapter, not a refactor. The Queen's tool surface is venue-neutral; only the adapter knows it is talking to Binance.

**Consequence for validation:** Binance's maximum leverage is not a constant. It depends on the position notional tier (`/fapi/v1/leverageBracket`, `brackets.rs`). The Queen may choose any leverage up to the bracket that its chosen notional falls into; code clamps to that bracket and nothing lower.

## 6. Decisions made by the owner

| Decision | Owner's words |
|---|---|
| One autonomous agent, not three | "just 1 queen-bee" |
| It may spawn helpers | "it can create another bees to help to analyze to do anything it want" |
| Sizing is its own call, from equity | "loose, let queen-bee decide base on how much money we have" |
| Staying flat is its own call | "queen-bee decide" |
| Many concurrent positions, sized by calculation | "queen-bee can open as many as it need but with calculation" |
| Paper default, live switchable | "paper by default but can be change to live" |
| Real data, own reasoning | "bee calculated base on data, real data" |
| Evolves | "can make it smarter" |
| Port | "create new repo autobees" |
| Models | Laya (Jev) + DeepSeek-class |

## 7. Decisions I am making (veto any)

1. **Repo shape:** separate repo `autobees` (settled). It is a **Rust port** — a fresh crate, not a TypeScript fork. The design and test intent are ported from beebots deliberately; venue rules and ledger arithmetic are rewritten to match, never inherited silently.
2. **Two model speeds, split by capability (owner-accepted):** Jev (TypeSafe, local/cheap) for single-shot perception, scoring, and judging one tool result; a DeepSeek-class chat model for the Queen's tool loop and for workers, because they must call tools. A Jev worker is only possible as a single-shot judgment over data the Queen already fetched.
3. **Event-driven loop:** candle close, real move, stop proximity, funding flip, material news, position review. No 10s tick.
4. **Validation is physical and operational only:** instrument exists, margin available, venue minimums, venue bracket max leverage, lot/tick rounding, `reduceOnly` on exits, and an **operational** position ceiling (`AGENT_MAX_POSITIONS`, default 10 — API rate limits, one stop order per position, reconciliation cost). **No notional ceiling, no leverage ceiling, no daily stop, no confidence gate, no forced entry.** The Queen may risk the account; that is the experiment. **Isolated margin per position** (owner-accepted): a bad idea can only kill itself, and margin accounting stays per-position.
5. **Workers are read-only analysts** (owner-confirmed): ephemeral, budgeted, deadline-bound, no order authority, and not restricted to market analysis — the Queen may commission any read-only investigation it needs. One accountable decision-maker keeps the audit trail clean.
6. **Journal in SQLite** via `rusqlite` (bundled), alongside the existing tables.
7. **Dashboard stays recognisably beebots** but the headline is the Queen's reasoning, not PnL.
8. **Holds are journaled (owner-accepted).** Every cycle that ends in no action writes a one-line reason, so selectivity can be told apart from paralysis.
9. **No burn-in gate.** Live timing is the owner's decision. The dashboard shows readiness — closed trades, calibration, shadow results — without blocking the switch.

## 8. Architecture

### 8.1 The Queen's contract

One think cycle produces a decision — zero or more actions, applied in order:

```rust
/// Empty `actions` is "hold". Each action is validated after the previous one has landed.
/// `rationale` is written to the journal on every cycle, including holds — this is the "why not" record.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QueenDecision {
    pub actions: Vec<QueenIntent>,
    pub rationale: String,
}

/// Which declared edge a trade expresses (§2.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum EdgeClass { Funding, Basis, Microstructure, Trend, MeanReversion, News, Other }

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Action { Open, Add, Trim, Close, Hold }

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Side { Long, Short }

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QueenIntent {
    pub action: Action,
    pub coin: Option<String>,
    pub side: Option<Side>,
    pub size_usd: Option<Decimal>,        // notional, chosen from equity
    pub leverage: Option<f64>,
    pub stop_px: Option<Decimal>,
    pub take_profit_px: Option<Decimal>,
    pub edge_class: EdgeClass,           // required; a trade with no declared edge holds instead
    pub thesis: String,                  // one sentence: why now
    pub invalidation: String,            // one sentence: what proves this wrong
    pub confidence: f64,                 // 0..1, self-reported, tracked for calibration
    pub evidence: Vec<String>,            // tool results and worker memos actually used
}
```

`Decimal` is `rust_decimal::Decimal`. The `size_usd`, `stop_px`, `take_profit_px` fields are money and are `Decimal`; `leverage` and `confidence` are ratios and are `f64`. Field names are the serde default (snake_case).

`edge_class` is a Rust enum. An unknown or missing class maps to `Other` rather than failing deserialization, so a sloppy label costs attribution quality and never a cycle. An unknown `action` becomes `Unknown` and is dropped by schema validation, which turns the turn into a hold.

### 8.2 The loop

```
wake(trigger)
  → load playbook, journal, open thesis, position, equity, calibration
  → perceive (fast scan, Jev)
  → [if opportunity or review due]
      → reason (deep model, tool loop, up to AGENT_MAX_STEPS)
      → optionally commission workers (§8.3)
      → emit QueenDecision: one or more actions, or none
  → validate (physical only, §8.6)
  → persist decision + thesis + evidence   (before executing)
  → execute (existing Executor)
  → on close: write review + lesson
```

Bounded at `AGENT_MAX_STEPS` (default 10). If no valid intent by the last step, the Queen **holds** — fail-closed to inaction, never to a trade.

### 8.3 Worker bees

A tool the Queen can call:

```rust
async fn spawn_worker(spec: WorkerSpec, ctx: &WorkerCtx) -> Result<WorkerMemo, WorkerError>;

pub struct WorkerSpec {
    pub name: String,
    pub question: String,
    pub tools: Vec<ToolName>,
    pub budget_tokens: u32,       // 0 means the configured default
    pub deadline_ms: u64,         // 0 means the configured default
}
```

- **Purpose-bound.** A worker gets one question, a restricted tool set, and a token budget. It returns a memo: findings, numbers, confidence, and what it could not determine.
- **Scope is whatever the Queen needs.** Market analysis is the common case, but the Queen may commission any read-only investigation — a history audit, a correlation check, a news sweep, a comparison of two theses. The Queen picks the tool subset; the worker never gets a write tool.
- **Read-only.** No `order`, no journal writes, no playbook writes, no `spawn_worker`. Its only output is the memo.
- **Ephemeral.** Created for the question, killed after. Nothing persists except the memo (and a counter).
- **Named by the Queen.** It picks the names; names are recorded so the dashboard can show the staff at work.
- **Bounded:** `AGENT_WORKERS_MAX` concurrent (default 4), `AGENT_WORKERS_PER_DECISION` (default 4), `AGENT_WORKER_TOKENS` (default 2000), `AGENT_WORKER_DEADLINE_MS` (default 20000).
- **Paid from the same pot.** Worker spend counts against `AGENT_DAILY_USD_CAP`; Jev workers are free.
- **Parallelism:** workers run concurrently (`tokio::spawn` + `tokio::time::timeout`); the Queen waits with a deadline and proceeds with whatever memos returned. A missing memo is recorded as missing — it does not block the decision.
- **Memo hygiene:** every memo passes through `redact()` before persistence and broadcast. Model output is untrusted.

Why this shape: "spawn anything it wants" is powerful and expensive. Purpose-bound, read-only, bounded workers give the Queen a staff without giving it a way to bypass its own accountability or the budget.

### 8.4 Tools

| Tool | Backed by | Queen | Worker |
|---|---|---|---|
| `market(coin, tf, n)` | `src/exchange/…` + feed | ✓ | ✓ |
| `indicators(coin)` | indicators module | ✓ | ✓ |
| `funding(coin)` | funding fetch | ✓ | ✓ |
| `open_interest(coin)` | OI fetch | ✓ | ✓ |
| `news(coin \| "macro")` | news fetch | ✓ | ✓ |
| `universe()` | instruments | ✓ | ✓ |
| `positions()` | `src/ledger.rs` + venue | ✓ | ✓ |
| `equity()` | `src/ledger.rs` | ✓ | ✓ |
| `history(n)` | `decisions` + `fills` | ✓ | ✓ |
| `calibration()` | calibration repo | ✓ | — |
| `journal_read/write` | memory tables | ✓ | read only |
| `lesson_write` | memory table | ✓ | — |
| `spawn_worker` | §8.3 | ✓ | — |
| `order(intent)` | — refused by design | ✗ | ✗ |

Design rule: **no tool encodes a trading judgment.** If a tool can answer "should I?", it is wrong. The only judgment in the system is the Queen's.

`order` is the exception that proves it: the name is recognised so that asking for it returns an explicit refusal, and it is absent from the advertised tool list. Actions are the only route to an order (ADR-0001).

### 8.5 Triggers

- candle close, default `15m`
- price move ≥ `AGENT_MOVE_ATR` × ATR since last thought
- stop within `AGENT_STOP_PROXIMITY_ATR` × ATR
- funding flip on a held coin
- material news on a held or watched coin
- position review every `AGENT_REVIEW_MIN`
- re-think when a validation rejection changed the picture

### 8.6 Validation — the floor

Two layers, neither of which is a risk opinion:

- **Schema** — the decision is well-formed: required fields present, `edge_class` a known variant, sizes finite and positive. A malformed decision **holds**; it is never guessed at. (Serde rejects unknown enum variants and non-finite/negative `Decimal` at the type boundary; explicit invariants catch the rest.)
- **Physical** — the venue can accept it.

Schema and physical validation are implemented as three stages, not one function: `partition_actions`
(drop `Unknown`), `partition_invalid` (drop intents missing required fields) and `physical_validate`.
If nothing survives, the turn is a hold. Physical validation may only reject or clamp on venue
grounds:

- instrument exists and is tradeable at the venue (`/fapi/v1/exchangeInfo` filters), and new exposure is USDT-quoted only
- the open-position ceiling (`AGENT_MAX_POSITIONS`) is not exceeded by an `open`
- `add` requires a position that is actually held; an opposing-side open on the same symbol is refused
- notional ≥ venue minimum; **remaining account margin covers the initial margin** after every earlier action in the same decision
- leverage ≤ the **venue's bracket maximum**, itself capped at 20×
- a stop is mandatory, and it sits on the losing side of the entry
- the round-trip cost ratio is acceptable at the size proposed
- `close`/`trim` are `reduceOnly` and ≤ that position's size, with the side taken from the venue
- a discretionary `close`/`trim` in profit below the minimum-R exit floor is vetoed
- rounding to lot size / tick size

**Position count is operational, not editorial.** `AGENT_MAX_POSITIONS` (default 10) exists for API rate limits, one stop order per position, and reconciliation cost. Inside that ceiling the Queen opens as many as its calculation justifies and margin allows. **Isolated margin** per position means one position cannot liquidate another; `MARGIN_MODE=isolated` is already beebots' default and is kept. Binance one-way mode means one net position per symbol, so breadth comes from symbol count, not from stacking sides on the same coin.

No confidence gate. No daily stop. No forced entry. No correlation veto.

Rejections are recorded with a reason and fed into the next thought, so the Queen learns the venue's constraints.

### 8.7 Memory

New SQLite tables (WAL, same DB), via `rusqlite`:

- `queen_journal` — append-only: ts, kind, coin, text, tags, decision_id. Kinds are `perception`, `thesis`, `hold`, `protect`, `protection`, `code_veto`, `reconcile`, `unbooked_pnl`, `unbooked_fill`, `close_recovered`, `guard`, `engine_defect`, `playbook_change`, `flatten`, `lesson`, `thought`. There is no `review` kind.
- `queen_thesis` — one live row per open position: thesis, invalidation, created, last_reviewed
- `queen_playbook` — versioned process document: version, body, reason, created, active. The body is **structured, with required sections**: `edge_thesis` (§2.1), `risk_model`, `selection`, `invalidation`, `tool_preferences`
- `queen_workers` — name, question, tokens, cost, outcome, memo_id, created
- `queen_worker_memos` — memo text, findings, confidence, created
- `queen_tool_stats` — per tool, per regime: uses, hits, usefulness
- `queen_calibration` — bucket history extending the calibration table

Retrieval at wake: playbook + last N journal entries + entries tagged with this coin + open thesis + equity + calibration summary. Bounded by `AGENT_CONTEXT_TOKENS` (default 4000).

Every write passes through `redact()` before persistence and SSE.

### 8.8 Evolution

| Loop | Cadence | What changes | Gate |
|---|---|---|---|
| Perception | every cycle | opportunity reading | perception gate |
| Lesson | per closed trade | journal, calibration, tool stats | none |
| Process | every `AGENT_EVOLVE_TRADES` (50) closed trades, or on measured degradation (supersedure) | **playbook version** | shadow replay + promotion rule |
| Code | never | — | owner only |

Only the Process row is a loop in code. Perception is a per-cycle call, lessons are side effects of
booking, and "Code" is the owner's. The four-row framing is a map, not a type hierarchy.

Playbook promotion:

1. The Queen proposes an edit with a stated reason and evidence (trade IDs). As built, the reason is
   the fixed string `queen proposal at cadence` and the evidence list is empty — issue #3.
2. Stored as a new inactive version.
3. Shadow-runs for `AGENT_SHADOW_TRADES` (25): every cycle inside the window records both the live and the candidate intent against the same marks. The window counts **decisions**, not trades — a quiet window can hold two trades, a busy one thirty — so the trade-count floor below, not the window length, is what stops a thin sample from being promoted.
4. A deterministic comparison decides promote or discard: **expectancy net of fees**, **max drawdown** against a tolerance of 25% of account equity, and a **minimum candidate trade floor** (default 5). A candidate that never traded cannot win regardless of how good its zero looks, and a window that fills with fewer than the floor is **inconclusive**: discarded, never promoted, and never left open. **Code makes this call, not the Queen**, because a system cannot be the sole judge of its own improvement.

   Calibration delta and selectivity were in the original list and are deliberately **not** used: over a 25-decision replay a calibration delta is noise, and selectivity has no agreed definition in the code. A gate that computes a number it cannot defend is worse than a narrower gate that it can (ADR-0005).
5. Rejected edits stay in history; the Queen can see what it tried and why it failed.
6. **Edge-thesis edits need more.** A change to `edge_thesis` — the claim, the edge class, or the decay condition — faces the stricter promotion rule. As built, that rule compares the candidate's and the live version's PnL over the same forward window, so an edge edit must beat the incumbent on identical marks rather than merely on later trades. Changing why you believe you make money is the highest-stakes edit in the system.

### 8.9 Engine integration

The beebots 10-second tick is replaced for the Queen. Shared position management, funding booking, and reconciliation are reused, not duplicated. The beebots bee code stays in the repo as the L1 reference implementation, reachable with `AGENT_ENABLED=false`.

### 8.10 Dashboard

New SSE events: `thought`, `thesis`, `tool_call`, `worker_spawned`, `worker_memo`, `playbook_change`, `code_veto`.

Queen panel: **the edge thesis sits above everything** — claim, edge class, evidence count, decay condition. Below it, **a positions list** (one row per open position, each carrying its own thesis, edge class and invalidation), aggregate exposure, margin used and free collateral, evidence used, last thought, journal stream, the staff (workers spawned, their questions and memos), calibration drift (predicted vs realized), tool usage, cost today, equity. Holds appear in the journal with their reason. A **readiness strip** shows closed trades, calibration and shadow results — information for the owner, not a gate on going live.

## 9. Live switch

```
EXCHANGE=binance                       # USDⓈ-M only in v1
MODE=live
DRY_RUN=false
QUEEN_BINANCE_API_KEY=...
QUEEN_BINANCE_API_SECRET=...
LIVE_ACK=I-ACCEPT-REAL-MONEY-RISK
AGENT_LIVE_ACK=QUEEN-OWNS-THE-DECISION
```

Use `BINANCE_DEMO_API_BASE` for the Binance demo environment; paper needs no keys at all.

There is no notional or leverage ceiling. Sizing comes from equity, and the Queen decides. The venue's own limits and the account balance are the only hard facts.

**Say it plainly:** on live, this system can lose the whole account. That is the design the owner chose, and paper is the default for that reason.

## 10. Config

```
EXCHANGE=binance
MARGIN_MODE=isolated
AGENT_ENABLED=false
AGENT_PROVIDER=typesafe
AGENT_DEEP_PROVIDER=ollama
AGENT_DEEP_MODEL=deepseek-v4.1-flash
AGENT_DAILY_USD_CAP=2
AGENT_MAX_STEPS=10
AGENT_MAX_POSITIONS=10
AGENT_TRIGGER_CANDLE=15m
AGENT_MOVE_ATR=1.0
AGENT_STOP_PROXIMITY_ATR=0.3
AGENT_REVIEW_MIN=60
AGENT_CONTEXT_TOKENS=4000
AGENT_WORKERS_MAX=4
AGENT_WORKERS_PER_DECISION=4
AGENT_WORKER_TOKENS=2000
AGENT_WORKER_DEADLINE_MS=20000
AGENT_EVOLVE_TRADES=50
AGENT_SHADOW_TRADES=25
```

> **Removed after this draft:** `AGENT_SELF_EDIT` is gone (the playbook path is
> gated by calibration now, not self-direction); `AGENT_CONTEXT_TOKENS` is still
> read by the model maker but no longer part of the loop's config.

Config is parsed manually in Rust (no zod) — a missing or malformed key fails startup with an error naming the key. `AGENT_PROVIDER=typesafe` selects Jev for perception; `AGENT_DEEP_PROVIDER` selects the OpenAI-compatible chat base URL for the tool loop.

Cost fail-closed: when the daily cap trips, the deep model and paid workers are unavailable; the Queen degrades to Jev-only perception and hold. Exits remain available on the fast path — it can always get out.

## 11. Testing

- **Pure unit:** `validate` (every physical rule), tool adapters against fixtures, journal retrieval/token budget, playbook versioning, promotion math, worker cap/deadline/budget.
- **Tool loop:** a scripted model that emits tool calls then a final decision — asserts results feed back, steps are bounded by `AGENT_MAX_STEPS`, and a model that never concludes ends in **hold**, not a guessed trade.
- **Hold journal:** every actionless cycle writes a `hold` entry with a reason.
- **Position ceiling:** the 11th open is rejected with `position_cap`, and the reason is fed back.
- **Add without a position:** an `add` on a coin the venue does not hold is refused with `add_without_position`; the position cap counts only `open`, so an unguarded add would be the way around it.
- **Margin:** each order is placed `isolated`; a position's loss cannot be covered by another's collateral.
- **Worker authority:** a worker that tries `order` or `journal_write` is refused and the attempt is logged.
- **Edge contract:** an intent with a missing or unknown `edge_class` is schema-invalid and holds; every closed trade carries its class.
- **Thesis promotion:** an edge-thesis edit faces the stricter promotion rule — it must beat the incumbent on the same forward window, not on later trades.
- **Deterministic harness:** scripted fake Queen emitting fixed tool calls, worker spawns and intents; asserts loop, persistence, execution order, rejection feedback.
- **Replay:** historical candles + recorded transcript; decisions reproducible given a fixed transcript.
- **Kill-switch:** `AGENT_ENABLED=false` is byte-identical to beebots.
- **Live guard:** every live-only path tested with the ack missing → returns `Err`.

Rust test harness: inline `#[cfg(test)] mod tests` for unit tests, `tests/` for integration tests, `cargo test` to run, `cargo clippy -- -D warnings` and `cargo fmt --check` as gates.

## 12. Success measures

Per regime, on paper first:

- **Calibration** — Brier score; does a stated 0.7 mean 0.7?
- **Process adherence** — did it honour its own invalidation?
- **Selectivity** — time flat vs in market; trades per week
- **Expectancy** — net of fees and funding
- **Margin discipline** — how much of equity is committed, free collateral, how close it runs to the edge
- **Edge attribution** — expectancy per edge class; a class that never pays gets retired
- **Thesis survival** — does the stated edge still hold out-of-sample, in a regime it wasn't written in?
- **Concentration** — how many positions, and whether they are the same bet wearing different tickers
- **Drawdown** — max and time-to-recover
- **Cost** — model spend (Queen + workers) vs PnL
- **Staff value** — did worker memos change decisions for the better? (memo → decision → outcome)
- **Pro-review sample** — weekly, a human reads 10 decisions blind: "would a pro do this?"

Success = calibration and process adherence improve while expectancy does not degrade. PnL alone is not the measure; a lucky gambler fails this.

## 13. Risks and mitigations

| Risk | Mitigation |
|---|---|
| Confidence inflation | calibration tracked as a number that can worsen; promotion gate is code-owned |
| Runaway cost from workers | caps, budgets, deadlines, Jev default |
| Worker committee theater | staff value is a measured metric; memos must cite numbers |
| Overtrading | selectivity is a success metric |
| Live blow-up | paper default; double ack; balance is the only ceiling — by design |
| Unreproducible behaviour | every decision persisted pre-execution; replay transcript |
| Prompt drift | playbook versioned and diffable |
| Precision drift | money is `Decimal` end-to-end; no `f64` touches a balance, price, or size |

## 14. Left to the builder

- Exact deep-think prompt and tool-call schema.
- Journal retrieval trimming policy.
- Trigger threshold tuning.
- Worker memo schema and how the Queen cites them.
- Dashboard layout for the Queen panel and staff view.
- Whether beebots' position-management heuristics survive as *defaults the Queen can ignore* (recommended) or disappear.
- The `Venue` abstraction boundary: keep `MarketApi`/`ExchangeApi` as traits and add USDⓈ-M specifics beside them, rather than pre-building COIN-M and spot shapes.
- Crate choice for the Binance websocket feed (the beebots `ws.ts` port) — tokio-tungstenite, or REST polling for v1.

## 15. Resolved

**Can workers place orders?** No. Owner's decision: *"worker can not place order. only queen-bee do that. worker bees only to help queen-bee for everything queen-bee needed."*

Workers are read-only, ephemeral, and purpose-bound. Only the Queen acts. There are no remaining open questions in this design.
