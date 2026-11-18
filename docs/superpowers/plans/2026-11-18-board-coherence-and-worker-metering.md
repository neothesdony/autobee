# Board coherence and worker metering — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Make the recommendation board and the paid worker fan-out describe the same coins, and make each worker report and respect its own token cost, so the next edge measurement is taken on honest inputs and honest numbers.

**Architecture:** One config invariant with a startup warning (the board may not exceed the fan-out), one read-only measurement script that reports absolute and benchmark-relative returns, and one metering change inside `ChatToolBrain` (per-instance counters plus a hard token ceiling) that `BrainWorkerService` reads instead of the shared spend tracker. No decision semantics change: the card still advises, the Queen still chooses, nothing new refuses a trade.

**Tech Stack:** Rust 2024, tokio, `rust_decimal`, `AtomicU64`/`Mutex` for the per-brain meter, Python 3 stdlib for the read-only measurement, the existing `FakeTransport`/`brain_ctx` harness in `tests/brain.rs`.

**Spec:** ADR 0009 (`docs/adr/0009-judge-recommends-queen-chooses.md`) for the card/Queen boundary; `docs/ANALYSIS-2026-11-18-long-entry-reclaim.md` for the measurement method; the "Why" section below for the numbers this plan is built on.

## Global Constraints

- Test runs use `cargo test --jobs 2`; the workspace allows 50% CPU/RAM (`AGENTS.md`).
- Every code task ends with `cargo clippy --all-targets --jobs 2 -- -D warnings` and `cargo fmt --check` clean.
- The live engine runs the **demo** venue (`demo: true`, `BINANCE_DEMO_API_BASE=https://demo-fapi.binance.com`). Any price the measurement reads must come from that same base, or the numbers are about a different market.
- **No decision-layer semantics change.** This plan adds no veto, removes none, and changes no label, prompt or playbook.
- Restart the engine only when `positions == []` (check `data/equity/<day>.jsonl`'s last line first).
- Conventional commits (`fix(agent): …`, `chore(env): …`, `feat(scripts): …`).
- `.env` is gitignored; changes to it are ops steps, never commits.

## Why

Three measurements from the 2026-11-18 audit drive this plan.

| finding | evidence |
|---|---|
| The board carries more coins than the paid fan-out senses | `cards=10`, `fan-out specs=19` = 6 coins × 3 channels + self-review; BLESSUSDT carried `Laya LONG 0.95` with `votes 0/2`, `flow ?/?` |
| Per-worker cost is 3× the cycle's own number | cycle 2005: `tokens=166783`, `cost=0.01818`; its 19 `queen_workers` rows sum to **491917 tokens, 0.05016** |
| The label's edge is not yet measurable, and the metric matters | 1h signed return −20.8bp absolute but **+32.0bp vs BTC**, 19/22 answers beating the benchmark — same trades, opposite readings |

The first is a config mismatch that the cards now disclose but do not fix. The second is a shared-counter artifact: each worker reports `spend.tokens() - tokens_before` from one global tracker, so concurrent workers count each other. The third is why the plan stops at measurement and does not touch the layer.

## Review Focus

- **A worker that legitimately needs more than its cap** (a `market` call with `n=200` is ~42KB): it must come back as a missing memo with a token-budget finding, never as a half-answer the card turns into a vote.
- **Two workers finishing concurrently**: each must report its own tokens and cost; the cycle total must be the sum, not a multiple.
- **A brain with no `SpendTracker`** (tests, paper paths, the playbook proposer): it must still count its own tokens.
- **`AGENT_PERCEPTION_COINS > AGENT_SENSE_COINS` in another deployment**: the startup warning fires, and the surplus cards still print `not run:`.
- **The measurement pointed at the wrong venue**: the report's first line names the base, because demo and mainnet disagree (PTBUSDT 0.00007 vs 0.0003406).

---

### Task 1: The board may not exceed the fan-out

**Files:**
- Modify: `src/agent/loop.rs` (add `unsensed_cards`, warn in `QueenLoop::new`, tests in the existing `mod tests`)
- Modify: `.env` (ops, untracked)

**Interfaces:**
- Produces: `pub(crate) fn unsensed_cards(perception_coins: usize, sense_coins: usize, sense_watchlist: bool) -> usize` — the number of cards the board will carry beyond what the fan-out senses; `0` when `sense_watchlist` is false because the fan-out then rotates one coin per cycle.

- [x] **Step 1: Write the failing test** in `src/agent/loop.rs`'s `mod tests`

```rust
#[test]
fn the_board_reports_the_cards_the_fanout_cannot_reach() {
    assert_eq!(unsensed_cards(10, 6, true), 4);
    assert_eq!(unsensed_cards(6, 6, true), 0);
    assert_eq!(unsensed_cards(3, 6, true), 0, "a small board is not a mismatch");
    assert_eq!(unsensed_cards(10, 1, false), 0, "rotation has no board");
}
```

- [x] **Step 2: Run it to verify it fails**

Run: `cargo test --jobs 2 --lib the_board_reports_the_cards_the_fanout_cannot_reach`
Expected: FAIL with `cannot find function unsensed_cards`.

- [x] **Step 3: Implement `unsensed_cards` in `src/agent/loop.rs`**

```rust
/// How many cards the board will carry beyond the coins the paid fan-out
/// senses. With `sense_watchlist` false the fan-out rotates through the
/// watchlist one coin per cycle, so there is no board to compare and this
/// returns 0.
pub(crate) fn unsensed_cards(
    perception_coins: usize,
    sense_coins: usize,
    sense_watchlist: bool,
) -> usize {
    if sense_watchlist {
        perception_coins.saturating_sub(sense_coins)
    } else {
        0
    }
}
```

- [x] **Step 4: Warn at construction** — in `QueenLoop::new`, before the struct literal:

```rust
let unsensed = unsensed_cards(
    cfg.perception_coins,
    cfg.sense_coins,
    cfg.sense_watchlist,
);
if unsensed > 0 {
    tracing::warn!(
        perception = cfg.perception_coins,
        sense = cfg.sense_coins,
        unsensed,
        "the board carries more cards than the fan-out senses; the surplus cards have no worker evidence"
    );
}
```

- [x] **Step 5: Run the test and the loop suite**

Run: `cargo test --jobs 2 --lib the_board_reports_the_cards_the_fanout_cannot_reach`
Expected: PASS.

Run: `cargo test --jobs 2 --test loop`
Expected: PASS, `tests/loop.rs` unchanged.

- [x] **Step 6: Set the live knobs (ops)** — in `.env`, set `AGENT_PERCEPTION_COINS=6` so the board matches `AGENT_SENSE_COINS`'s default of 6. Do not touch `AGENT_PERCEPTION_GATE` (it is re-fitted only after the measurement clears its gate).

- [x] **Step 7: Lint, format, commit**

```bash
cargo clippy --all-targets --jobs 2 -- -D warnings
cargo fmt --check
git add src/agent/loop.rs
git commit -m "fix(agent): warn when the board outruns the worker fan-out"
```

---

### Task 2: A read-only measurement that reports both metrics

**Files:**
- Create: `scripts/measure_labels.py` (executable)

**Interfaces:**
- Produces: a CLI `python3 scripts/measure_labels.py [--db PATH] [--base demo|mainnet|URL] [--btc SYMBOL] [--gate N]` that reads the journal and 5m klines and prints one report line per horizon plus a gate line; exit 0 when the 1h cycle count reaches `--gate`, 2 otherwise.

**Behaviour (the implementer writes the body):**

Follow `scripts/measure_risk.py`'s conventions: `argparse`, `ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))`, `DB = os.path.join(ROOT, "data", "autobees.sqlite")`, stdlib only.

- Open SQLite **read-only**: `sqlite3.connect(f"file:{db}?mode=ro", uri=True)`.
- Select `ts, coin, text FROM queen_journal WHERE kind='perception' AND mode='live' AND coin IS NOT NULL`; parse `recommendation=(LONG|SHORT|HOLD) conviction=([0-9.]+) confidence=([0-9.]+)`. Rows that do not parse are skipped silently.
- One `GET {base}/fapi/v1/klines?symbol=<coin>&interval=5m&startTime=<min_ts−1h>&limit=1000` per coin via `urllib.request.urlopen(..., timeout=10)`, JSON-decoded; cache per coin. A failed fetch drops that coin and says so on stderr.
- `price_at(bars, ms)` = close of the last bar whose `open_time <= ms`. A window is complete only when the last fetched bar's close time (`open_time + 300000`) is at or after the target.
- Per answer and horizon `h ∈ {900, 3600, 14400}`: `signed = sign × (exit/entry − 1)` with `sign = +1` for `LONG`, `−1` for `SHORT`; `excess = signed − sign × (btc_exit/btc_entry − 1)`.
- Report per horizon, then per label, then by confidence (`≥ 0.80` vs `< 0.80`), aggregating per **cycle** (`ts`): a cycle is one observation.
- First line: `db=<path> base=<base> answers=<n> cycles=<n> labels={...}`. Then one line per block:

```
15m answers=41 cycles=13 absolute=+1.2bp cycle-absolute=+1.4bp excess=-10.3bp cycle-excess=-10.3bp hit=51% cycle-hit=54%
```

- Last line: `gate: 1h cycles=<c>/<n>`; exit 2 below the gate.

- [x] **Step 1: Write the script**

- [x] **Step 2: Compile-check it**

Run: `python3 -m py_compile scripts/measure_labels.py`
Expected: exit 0, no output.

- [x] **Step 3: Run it against the live data**

Run: `python3 scripts/measure_labels.py`
Expected: first line names `base=https://demo-fapi.binance.com` and `db=/…/AutoBees/data/autobees.sqlite`; the 15m block reports about 46 answers / 20 cycles; the last line says `gate: 1h cycles=7/30`; exit code 2.

- [x] **Step 4: Commit**

```bash
git add scripts/measure_labels.py
git commit -m "feat(scripts): measure the label against absolute and BTC-relative returns"
```

---

### Task 3: Each worker meters and caps itself

**Files:**
- Modify: `src/agent/brain.rs` (fields, methods, budget check, `TOKEN_BUDGET_HOLD`, a `note_usage` next to every `spend.charge`)
- Modify: `src/agent/workers.rs` (drop the shared-counter delta, set the budget, mark a cut memo missing)
- Modify: `src/config.rs:420` (default `AGENT_WORKER_TOKENS` 6000 → 20000)
- Modify: `.env.example:170`
- Test: `tests/brain.rs` (three tests)

**Interfaces:**
- Consumes: `ChatResponse.usage: Usage`, `SpendTracker::charge(input, output) -> Decimal`, `WorkerSpec.budget_tokens: u32`.
- Produces in `src/agent/brain.rs`:
  - `pub const TOKEN_BUDGET_HOLD: &str = "token budget";`
  - `pub fn with_token_budget(self, tokens: u64) -> Self` — `0` means no ceiling.
  - `pub fn used_tokens(&self) -> u64`
  - `pub fn used_cost(&self) -> Decimal`
  - private `fn note_usage(&self, usage: Usage, cost: Decimal)`

- [x] **Step 1: Write the failing test — the meter is per brain, not global** in `tests/brain.rs`

```rust
#[tokio::test]
async fn each_brain_counts_its_own_tokens() {
    use autobees::agent::spend::SpendTracker;

    // Two workers share one spend tracker; each brain reports only its own.
    let spend = Arc::new(SpendTracker::new(
        Decimal::from(100),
        Decimal::ONE,
        Decimal::ONE,
    ));
    let slow = ChatToolBrain::new(
        FakeTransport {
            responses: Mutex::new(VecDeque::from(vec![reply_with_usage(final_json(), 10, 0)])),
            calls: Arc::new(AtomicUsize::new(0)),
        },
        Vec::new(),
    )
    .with_spend(spend.clone());
    let quick = ChatToolBrain::new(
        FakeTransport {
            responses: Mutex::new(VecDeque::from(vec![reply_with_usage(final_json(), 1, 1)])),
            calls: Arc::new(AtomicUsize::new(0)),
        },
        Vec::new(),
    )
    .with_spend(spend.clone());
    // A brain with no tracker still counts: tests, paper, the proposer.
    let unattached = ChatToolBrain::new(
        FakeTransport {
            responses: Mutex::new(VecDeque::from(vec![reply_with_usage(final_json(), 2, 2)])),
            calls: Arc::new(AtomicUsize::new(0)),
        },
        Vec::new(),
    );

    let memory = Memory::in_memory().unwrap();
    let market = StubMarket;
    let ledger = Ledger::default();
    let marks = HashMap::new();
    let ctx = brain_ctx(&memory, &market, &ledger, &marks);
    let _ = slow
        .run(&mut Session::default(), Budget { steps: 1 }, &ctx)
        .await;
    let _ = quick
        .run(&mut Session::default(), Budget { steps: 1 }, &ctx)
        .await;
    let _ = unattached
        .run(&mut Session::default(), Budget { steps: 1 }, &ctx)
        .await;

    assert_eq!(slow.used_tokens(), 10);
    assert_eq!(quick.used_tokens(), 2);
    assert_eq!(unattached.used_tokens(), 4);
    assert_eq!(unattached.used_cost(), Decimal::ZERO);
}
```

Add the helper the test needs next to `final_json()`:

```rust
fn reply_with_usage(content: String, input_tokens: u64, output_tokens: u64) -> ChatResponse {
    ChatResponse {
        content: Some(content),
        tool_calls: Vec::new(),
        usage: Usage { input_tokens, output_tokens },
    }
}
```


- [x] **Step 2: Run it to verify it fails**

Run: `cargo test --jobs 2 --test brain each_brain_counts_its_own_tokens`
Expected: FAIL — `used_tokens` does not exist.

- [x] **Step 3: Write the failing budget test**

```rust
#[tokio::test]
async fn a_brain_stops_before_the_request_that_breaks_its_budget() {
    let memory = Memory::in_memory().unwrap();
    let market = StubMarket;
    let ledger = Ledger::default();
    let marks = HashMap::new();
    let ctx = brain_ctx(&memory, &market, &ledger, &marks);
    // Step 0 returns a tool call and costs 10 tokens; the next request would
    // exceed a 10-token ceiling, so the run must stop with TOKEN_BUDGET_HOLD.
    let transport = FakeTransport {
        responses: Mutex::new(VecDeque::from(vec![
            ChatResponse {
                content: Some("looking".into()),
                tool_calls: vec![ToolCall {
                    id: "c1".into(),
                    name: "market".into(),
                    arguments: json!({"coin": "BTCUSDT"}),
                }],
                usage: Usage { input_tokens: 5, output_tokens: 5 },
            },
            ChatResponse {
                content: Some(final_json()),
                tool_calls: Vec::new(),
                usage: Usage::default(),
            },
        ])),
        calls: Arc::new(AtomicUsize::new(0)),
    };
    let calls = transport.calls.clone();
    let brain = ChatToolBrain::new(transport, vec![ToolName::Market]).with_token_budget(10);

    let decision = brain
        .run(&mut Session::default(), Budget { steps: 3 }, &ctx)
        .await;

    assert_eq!(decision.rationale, TOKEN_BUDGET_HOLD);
    assert_eq!(calls.load(Ordering::SeqCst), 1, "no second request");
}
```

- [x] **Step 4: Run it to verify it fails**

Run: `cargo test --jobs 2 --test brain a_brain_stops_before_the_request_that_breaks_its_budget`
Expected: FAIL — `with_token_budget` does not exist.

- [x] **Step 5: Write the failing worker test** — a cut worker is a missing memo, not a weak answer

```rust
#[tokio::test]
async fn a_worker_cut_by_its_budget_is_missing_not_wrong() {
    use autobees::agent::workers::{
        BrainWorkerService, WorkerPool, WorkerService, WorkerSpec,
    };

    let service = BrainWorkerService {
        pool: Arc::new(WorkerPool::new(1)),
        chat: Arc::new(FakeTransport {
            responses: Mutex::new(VecDeque::from(vec![
                ChatResponse {
                    content: Some("reading".into()),
                    tool_calls: vec![ToolCall {
                        id: "c1".into(),
                        name: "market".into(),
                        arguments: json!({"coin": "BTCUSDT"}),
                    }],
                    usage: Usage { input_tokens: 1200, output_tokens: 1200 },
                },
                ChatResponse {
                    content: Some(final_json()),
                    tool_calls: Vec::new(),
                    usage: Usage::default(),
                },
            ])),
            calls: Arc::new(AtomicUsize::new(0)),
        }),
        model: "m".into(),
        // 2000 tokens is 3 steps by the existing `budget_tokens / 512` rule, so
        // the loop really does reach the second budget check.
        max_tokens: 2000,
        deadline_ms: 5_000,
        spend: None,
        judge: None,
    };
    let spec = WorkerSpec {
        name: "market".into(),
        question: "read the 15m bars".into(),
        tools: vec![ToolName::Market],
        budget_tokens: 2000,
        deadline_ms: 5_000,
        coin: "BTCUSDT".into(),
    };
    let memory = Memory::in_memory().unwrap();
    let market = StubMarket;
    let ledger = Ledger::default();
    let marks = HashMap::new();
    let ctx = brain_ctx(&memory, &market, &ledger, &marks);

    let memo = service.spawn(spec, &ctx).await;

    assert!(memo.missing, "a cut worker has no answer: {memo:?}");
    assert!(memo.tokens >= 2000, "its own tokens, not the cycle's: {memo:?}");
    assert_eq!(memo.confidence, 0.0);
}
```

- [x] **Step 6: Run it to verify it fails**

Run: `cargo test --jobs 2 --test brain a_worker_cut_by_its_budget_is_missing_not_wrong`
Expected: FAIL — the memo reports the global delta and `missing == false`.

- [x] **Step 7: Implement in `src/agent/brain.rs`**

Add the fields to `ChatToolBrain` (`used_tokens: AtomicU64`, `used_cost: Mutex<Decimal>`, `token_budget: Option<u64>`), the three methods, and `note_usage` (`used_tokens.fetch_add(input + output)`; `*used_cost.lock() += cost`, with `PoisonError::into_inner` as the rest of the crate does). Call `self.note_usage(response.usage, charged)` beside all three `spend.charge` sites (`complete` :543, `run` :633, `repair_decision` :800); `charged` is the `Decimal` `charge` returns, or `Decimal::ZERO` when no tracker is attached. The budget is checked before **every** request, so a repair turn cannot slip past the ceiling:

```rust
// top of the step loop in `run` and the first line of `repair_decision`
if self.token_budget.is_some_and(|cap| self.used_tokens() >= cap) {
    return QueenDecision::hold(TOKEN_BUDGET_HOLD);
}
```

Store the ceiling with `with_token_budget`: `token_budget: (tokens > 0).then_some(tokens)`, so `0` disables the cap instead of blocking the first request.

- [x] **Step 8: Implement in `src/agent/workers.rs`**

Delete `tokens_before`/`spent_before` and the `spend_delta` read; set the budget on the brain (`brain.with_token_budget(u64::from(run_spec.budget_tokens))`), and report `tokens = brain.used_tokens()`, `cost = brain.used_cost()`. `spend_delta` and its test become dead with the read that used them — delete both (clippy runs with `-D warnings`). In the memo:

```rust
let cut = decision.rationale == crate::agent::brain::TOKEN_BUDGET_HOLD;
let confidence = if cut { 0.0 } else { /* the existing judge block */ };
// …
WorkerMemo { …, missing: cut, confidence, … }
```

- [x] **Step 9: Raise the worker default**

`src/config.rs:420` → `parse_or("AGENT_WORKER_TOKENS", 20_000)?`; `.env.example:170` → `AGENT_WORKER_TOKENS=20000` with the comment `# total tokens per worker; also sets its turn allowance (max 6)`. A 6000 ceiling cuts a worker that reads one 200-bar series (~42KB).

- [x] **Step 10: Run the three tests, the brain suite, and the workers suite**

Run: `cargo test --jobs 2 --test brain --lib agent::workers`
Expected: all pass, including the three new tests.

- [x] **Step 11: Lint, format, commit**

```bash
cargo clippy --all-targets --jobs 2 -- -D warnings
cargo fmt --check
git add src/agent/brain.rs src/agent/workers.rs src/config.rs .env.example tests/brain.rs
git commit -m "fix(worker): meter each worker by its own usage and enforce its token budget"
```

---

### Task 4: Deploy and verify on the live engine

**Files:** none (ops)

- [x] **Step 1: Confirm the knobs before restarting** — `.env` holds `AGENT_PERCEPTION_COINS=6` (Task 1) and `AGENT_WORKER_TOKENS=20000` (Task 3). A restart with 2000 would cut every worker before it answers.

- [x] **Step 2: Full verification**

Run: `cargo test --jobs 2`
Expected: every binary green except `live_executor` (17 pre-existing `no venue filters` failures).

Run: `cargo clippy --all-targets --jobs 2 -- -D warnings && cargo fmt --check`
Expected: exit 0.

- [x] **Step 3: Confirm the engine is flat**

Run: `tail -n 1 data/equity/$(date +%Y%m%d).jsonl | python3 -c "import json,sys;print(json.load(sys.stdin)['positions'])"`
Expected: `[]`. Do not restart with an open position.

- [x] **Step 4: Build and restart**

```bash
docker compose build engine
docker compose up -d engine
```

- [x] **Step 5: Verify the next cycle**

```bash
grep -a "recommendation board built" data/logs/autobees.log.$(date +%Y-%m-%d) | tail -1
grep -a "the board carries more cards" data/logs/autobees.log.$(date +%Y-%m-%d) || echo "no mismatch warning (expected)"
sqlite3 data/autobees.sqlite "select id, tokens, cost from queen_cycles order by id desc limit 1;"
sqlite3 data/autobees.sqlite "select count(*), sum(tokens), sum(cast(cost as real)) from queen_workers where created > strftime('%s','now') - 900;"
```

Expected: `cards=6`; the warning is absent; the worker token sum is within ~1.2× the cycle's `tokens` (not ~3×); no `worker memo … missing=true` row whose findings are `token budget`.

- [x] **Step 6: Report the pair, no commit** — quote the cycle's `tokens`/`cost` next to the worker `sum(tokens)`/`sum(cost)` and the measurement's `gate:` line in the handoff. `.env` is untracked and Task 4 changed no source, so there is nothing to commit.

---

## Out of scope

- The class-stat table (`#3`), `force_reconcile` (`#5`), and archive retention (`#6`) stay deferred.
- Fitting `AGENT_PERCEPTION_GATE` and choosing 6/6 vs 10/10 wait for the measurement's gate (≥30 cycles at 1h).
- No change to the card, the prompt, or the playbook: every change resets the sample being measured.
