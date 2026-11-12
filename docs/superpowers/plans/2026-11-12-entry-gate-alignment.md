# Entry Gate Alignment and Mark-Price Parity Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Align the entry gate with the approved v9 15m long rule, make the evidence row authoritative, remove the hidden risk-cap halving, cover every named coin with a mark, and put the local guard on the same mark price as the venue stop.

**Architecture:** Add deterministic 15m/1h structure readings to `levels.rs`, feed a `structure-15m` vote into `EvidenceReport`, compute structure memos before the Queen decides, enforce a `structure-1h` lower-low veto at execution, fetch marks on demand, and read `markPrice` from `premiumIndex`. The v9 short-floor and the 1% cap stay hard.

**Tech Stack:** Rust 2024, `rust_decimal`, `rusqlite`, `serde`, `tokio`, `async-trait`.

**Spec:** `docs/superpowers/specs/2026-11-12-entry-gate-alignment-design.md`

## Global Constraints

- Edition 2024, `rust-version = "1.85"` (`Cargo.toml`).
- No new dependencies. Use `rust_decimal`, `rusqlite`, `serde`, `tokio`,
  `async-trait`.
- `data/` and `.env` are gitignored. Tests are local and gitignored
  (`/tests/`). Commit only `src/` and `docs/`; never `git add tests/`.
- Defaults: `AGENT_MAX_RISK_PCT=0.01`, `MAX_LEVERAGE=20`,
  `AGENT_UNIVERSE_MAX=20`, `AGENT_WATCHLIST_MAX=10`.
- The approved v9 playbook is the authority. The short-floor rule
  (0.25 / completed 1h breakdown / 1.5x volume) stays exactly as implemented.
- Every structure reading uses completed bars only. A 15m in-progress bar is
  never evidence.
- The venue's protective orders use `workingType=MARK_PRICE`. The local guard
  and the on-demand mark fetch must use `markPrice` from
  `/fapi/v1/premiumIndex`, never `lastPrice` from `/fapi/v1/ticker/24hr`.
- Each task ends with the named test targets green and a commit of only the
  `src/` and `docs/` files listed.

## Review Focus

These are the failure modes the spec implies but no happy-path test exercises.
Each line has a test in the owning task.

1. A 15m reclaim on a coin whose 1h is still making lower lows must not open.
   A 15m reclaim on a coin whose 1h is not making lower lows must be able to
   open with flow.
2. A coin outside the watchlist with a valid mark must open; a missing mark
   must be `MissingMark`, not `BadIntent`.
3. A 0.6% risk trade must pass with a degraded live record; a 1.1% trade must
   fail. The prompt/playbook and the code state the same 1% cap.
4. A held coin's mark set by the guard must survive the watchlist sweep; the
   guard must use the mark price, not the last price.
5. The v9 SOL 22:53 short case must still be refused: completed 1h close
   84.51, prior low 82.23, volume 0.60x.
6. The `EVIDENCE` row must show `structure-15m` when the 15m confirmation
   passes, and the prompt must contain the `TooWeak → actions: []` rule.
7. A v9 body with the `---` block must parse to the expected numbers; a body
   without the block must use defaults and log the warning.
8. A `risk_too_high` journal entry must contain the risk and cap numbers.

---

### Task 1: Timeframe-aware candle completion and structure primitives

**Files:**
- Modify: `src/market/candles.rs`
- Modify: `src/agent/playbook_review.rs`
- Modify: `src/agent/levels.rs`
- Test: `tests/candles.rs` (create), `tests/levels.rs`, `tests/playbook_review.rs`

**Interfaces:**
- Consumes: `Candle` (`open_time`, `open`, `high`, `low`, `close`, `volume`),
  `market::indicators::ema`, the existing `GateParams`.
- Produces:
  - `pub const FIFTEEN_MIN_MS: i64 = 900_000;`
  - `pub fn completed_bars_with(candles: &[Candle], now_ms: i64, bar_ms: i64) -> &[Candle]`
  - `pub fn completed_bars(candles: &[Candle], now_ms: i64) -> &[Candle]` (delegates with `HOUR_MS`)
  - `pub(crate) fn volume_ratio_with(candles: &[Candle], baseline_bars: usize) -> f64`
  - `pub(crate) fn lower_lows(candles: &[Candle]) -> usize`
  - `pub const RECLAIM_EMA_BARS: usize = 20;`
  - `pub const MIN_HIGHER_LOWS: usize = 2;`
  - `pub const MIN_LOWER_LOWS_1H: usize = 2;`
  - `pub fn reclaim_confirmed(candles: &[Candle], now_ms: i64, params: &GateParams) -> bool`
  - `build_tape` computes `last`, `higher_lows_15m`, `volume_ratio_15m`, and the
    EMA/RSI values from completed 1h and 15m bars only.

- [ ] **Step 1: Write the failing tests**

In `tests/candles.rs`:

```rust
use autobees::exchange::types::Candle;
use autobees::market::candles::{completed_bars, completed_bars_with, FIFTEEN_MIN_MS};
use rust_decimal::Decimal;

fn bar(open_time: i64, close: i64) -> Candle {
    Candle {
        open_time,
        open: Decimal::from(close),
        high: Decimal::from(close),
        low: Decimal::from(close),
        close: Decimal::from(close),
        volume: Decimal::from(100),
        quote_volume: Decimal::ZERO,
        taker_buy_quote_volume: Decimal::ZERO,
    }
}

#[test]
fn a_15m_in_progress_bar_is_dropped() {
    let now = 10 * FIFTEEN_MIN_MS + 1;
    let bars = vec![bar(0, 100), bar(FIFTEEN_MIN_MS, 101), bar(2 * FIFTEEN_MIN_MS, 102)];
    let completed = completed_bars_with(&bars, now, FIFTEEN_MIN_MS);
    assert_eq!(completed.len(), 2);
    assert_eq!(completed.last().unwrap().close, Decimal::from(101));
}

#[test]
fn the_1h_window_is_unchanged() {
    let now = 3 * 3_600_000 + 1;
    let bars = vec![bar(0, 100), bar(3_600_000, 101)];
    assert_eq!(completed_bars(&bars, now).len(), 2);
}
```

In `tests/levels.rs` add a `bar_15m` helper and:

```rust
use autobees::market::candles::FIFTEEN_MIN_MS;

fn bar_15m(open_time: i64, low: i64, close: i64, volume: i64) -> Candle {
    Candle {
        open_time,
        open: Decimal::from(close),
        high: Decimal::from(close.max(low)),
        low: Decimal::from(low),
        close: Decimal::from(close),
        volume: Decimal::from(volume),
        quote_volume: Decimal::ZERO,
        taker_buy_quote_volume: Decimal::ZERO,
    }
}

#[test]
fn a_15m_reclaim_needs_higher_lows_ema_reclaim_and_volume() {
    let now = 40 * FIFTEEN_MIN_MS;
    let mut bars = Vec::new();
    let mut low = 100;
    let mut close = 100;
    for i in 0..40 {
        let volume = if i == 39 { 200 } else { 100 };
        bars.push(bar_15m(i * FIFTEEN_MIN_MS, low, close, volume));
        low += 1;
        close += 1;
    }
    let params = GateParams::default();
    assert!(reclaim_confirmed(&bars, now, &params));
}

#[test]
fn a_15m_reclaim_without_volume_is_not_confirmed() {
    // Same fixture as above, last bar volume 120 instead of 200.
    // assert!(!reclaim_confirmed(...));
}

#[test]
fn a_15m_reclaim_below_the_ema_is_not_confirmed() {
    // Same fixture, last close 100 instead of 139.
    // assert!(!reclaim_confirmed(...));
}

#[test]
fn lower_lows_counts_the_trailing_run() {
    let candles = vec![
        bar_15m(0, 100, 100, 100),
        bar_15m(1, 130, 130, 100),
        bar_15m(2, 120, 120, 100),
        bar_15m(3, 110, 110, 100),
    ];
    assert_eq!(lower_lows(&candles), 2);
}
```

In `tests/playbook_review.rs`, add:

```rust
#[tokio::test]
async fn the_review_tape_uses_completed_bars() {
    // StubMarket returns 1h bars with a closed last bar and a 15m series
    // whose in-progress bar has a wild close/low/volume.
    // build_tape(&market, &["BTCUSDT".into()]).await;
    // assert the row's last and higher_lows_15m use the completed 15m bar,
    // not the in-progress one.
}
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cargo test --test candles --test levels --test playbook_review`
Expected: FAIL — `completed_bars_with`, `reclaim_confirmed`, `lower_lows`, and the constants do not exist.

- [ ] **Step 3: Implement the primitives**

In `src/market/candles.rs`, add `FIFTEEN_MIN_MS`, `completed_bars_with`, and
delegate `completed_bars` to `completed_bars_with(candles, now_ms, HOUR_MS)`.
The predicate is `c.open_time + bar_ms > now_ms`; a bar whose close equals
`now_ms` is completed.

In `src/agent/playbook_review.rs`, add:

```rust
pub(crate) fn volume_ratio_with(candles: &[Candle], baseline_bars: usize) -> f64 {
    let Some(last) = candles.last() else { return 0.0; };
    let start = candles.len().saturating_sub(1 + baseline_bars);
    let window = &candles[start..candles.len().saturating_sub(1)];
    if window.is_empty() {
        return 0.0;
    }
    let mean = window.iter().map(|c| as_f64(c.volume)).sum::<f64>() / window.len() as f64;
    if mean <= 0.0 { 0.0 } else { as_f64(last.volume) / mean }
}

pub(crate) fn lower_lows(candles: &[Candle]) -> usize {
    let mut run = 0;
    for pair in candles.windows(2).rev() {
        if pair[1].low < pair[0].low { run += 1; } else { break; }
    }
    run
}
```

Make `volume_ratio` delegate to `volume_ratio_with(candles, 10)` so existing
callers do not change.

In `src/agent/levels.rs`, add the constants and:

```rust
#[must_use]
pub fn reclaim_confirmed(candles: &[Candle], now_ms: i64, params: &GateParams) -> bool {
    let completed = completed_bars_with(candles, now_ms, FIFTEEN_MIN_MS);
    if completed.len() < RECLAIM_EMA_BARS + 1 || completed.len() < params.volume_bars + 1 {
        return false;
    }
    let Some(trigger) = completed.last() else { return false; };
    let closes: Vec<Decimal> = completed.iter().map(|c| c.close).collect();
    let Some(ema) = crate::market::indicators::ema(&closes, RECLAIM_EMA_BARS) else {
        return false;
    };
    if trigger.close <= ema {
        return false;
    }
    if crate::agent::playbook_review::higher_lows(completed) < MIN_HIGHER_LOWS {
        return false;
    }
    crate::agent::playbook_review::volume_ratio_with(completed, params.volume_bars)
        >= params.volume_ratio
}
```

In `build_tape`, compute `now_ms` once and use `completed_bars` for the 1h
series and `completed_bars_with(quarter, now_ms, FIFTEEN_MIN_MS)` for the 15m
series before the `closes_*`, `last_*`, `higher_lows`, and `volume_ratio`
calls.

- [ ] **Step 4: Run the tests to verify they pass**

Run: `cargo test --test candles --test levels --test playbook_review`
Expected: PASS.

- [ ] **Step 5: Run the full suite**

Run: `cargo test`
Expected: PASS; the existing 1h breakdown tests are unchanged.

- [ ] **Step 6: Commit**

```bash
git add src/market/candles.rs src/agent/playbook_review.rs src/agent/levels.rs
git commit -m "feat(structure): add 15m reclaim and lower-low primitives"
```

---

### Task 2: Count `structure-15m` in the evidence report

**Files:**
- Modify: `src/agent/sizing.rs`
- Modify: `src/agent/workers.rs` (`PROMPT_KEYS`)
- Test: `tests/sizing.rs`, `tests/channels.rs`

**Interfaces:**
- Consumes: `WorkerMemo`, `evidence_report`, `verdict`, `evidence_block`.
- Produces: `CHANNEL_KEYS` includes `("structure-15m", &["reclaim"])`; a
  `structure-15m` memo votes long when `reclaim > 0`; `structure-1h` does not
  vote; `evidence_block` renders `structure-15m`.

- [ ] **Step 1: Write the failing tests**

In `tests/sizing.rs`:

```rust
#[test]
fn a_15m_reclaim_is_the_second_long_vote() {
    let memos = [
        memo("flow", &[("news_sentiment", 1.0)]),
        memo("structure-15m", &[("reclaim", 1.0)]),
    ];
    let report = evidence_report("BTCUSDT", &memos);
    assert_eq!(report.long_votes, vec!["flow", "structure-15m"]);
    assert_eq!(verdict(&report, Side::Long), Verdict::Allow);
}

#[test]
fn a_structure_1h_memo_does_not_vote() {
    let memos = [
        memo("flow", &[("news_sentiment", 1.0)]),
        memo("structure-1h", &[("lower_lows", 1.0)]),
    ];
    let report = evidence_report("BTCUSDT", &memos);
    assert_eq!(report.long_votes, vec!["flow"]);
    assert_eq!(verdict(&report, Side::Long), Verdict::TooWeak);
}
```

In `tests/channels.rs` (or `tests/sizing.rs`):

```rust
#[test]
fn the_evidence_block_shows_the_15m_vote() {
    let memos = [
        memo("flow", &[("news_sentiment", 1.0)]),
        memo("structure-15m", &[("reclaim", 1.0)]),
    ];
    let block = autobees::agent::channels::evidence_block(&memos);
    assert!(block.contains("long=[flow, structure-15m]"), "{block}");
    assert!(block.contains("long=Allow"), "{block}");
}
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cargo test --test sizing --test channels`
Expected: FAIL — `structure-15m` is not a channel; the vote list is `["flow"]`.

- [ ] **Step 3: Implement the channel**

In `src/agent/sizing.rs`, change `CHANNEL_KEYS` to:

```rust
const CHANNEL_KEYS: [(&str, &[&str]); 2] = [
    ("flow", &["news_sentiment"]),
    ("structure-15m", &["reclaim"]),
];
```

The flow mention check stays; the `structure-15m` channel has no mention
check. In `src/agent/workers.rs`, add `"reclaim"` and `"lower_lows"` to
`PROMPT_KEYS` so the memo line shows the numbers.

- [ ] **Step 4: Run the tests to verify they pass**

Run: `cargo test --test sizing --test channels`
Expected: PASS; the existing order in `tests/sizing.rs`
(`long_votes == vec!["flow", "price-structure"]`) still holds because no
`structure-15m` memo is present in those fixtures.

- [ ] **Step 5: Commit**

```bash
git add src/agent/sizing.rs src/agent/workers.rs
git commit -m "feat(quorum): count the 15m reclaim as a channel"
```

---

### Task 3: Compute structure memos before the Queen decides

**Files:**
- Modify: `src/agent/loop.rs`
- Modify: `src/agent/execute.rs` (`ExecEnv.gate`)
- Test: `tests/loop.rs`

**Interfaces:**
- Consumes: `reclaim_confirmed`, `lower_lows`, `MIN_LOWER_LOWS_1H`,
  `completed_bars`, `completed_bars_with`, `FIFTEEN_MIN_MS`, `GateParams`,
  `WorkerMemo`.
- Produces:
  - `fn QueenLoop::active_gate(&self) -> levels::GateParams`
  - `async fn QueenLoop::structure_memos(&self, coins: &[String], gate: &levels::GateParams) -> Vec<WorkerMemo>`
  - `ExecEnv<'a> { gate: levels::GateParams, ... }`
  - `structure_memos` returns a `structure-1h` memo with
    `numbers["lower_lows"] = 1.0` when the trailing 1h lower-low run is
    `>= MIN_LOWER_LOWS_1H`; otherwise it returns a `structure-15m` memo with
    `numbers["reclaim"] = 1.0` when `reclaim_confirmed` passes.

- [ ] **Step 1: Write the failing tests**

In `tests/loop.rs`, add a `StructureMarket` that returns interval-specific
fixtures and a `CaptureMemosMaker` that records the memos passed to
`decide_with`:

```rust
struct StructureMarket { lower_lows: bool, reclaim: bool }

// candles("1h", ..) -> 30 completed bars; lows descend when lower_lows,
// otherwise rise. candles("15m", ..) -> 30 completed bars; lows rise 100..130,
// closes 100..130, last volume 200 vs 100 baseline when reclaim, else 100.
// ticker -> Ticker { last: 100, mark: Some(100) }.

struct CaptureMemosMaker { memos: Arc<Mutex<Vec<WorkerMemo>>> }

#[async_trait]
impl DecisionMaker for CaptureMemosMaker {
    async fn decide(&self, _ctx: &ToolCtx<'_>) -> QueenDecision { QueenDecision::hold("capture") }
    async fn decide_with(&self, _ctx: &ToolCtx<'_>, memos: &[WorkerMemo]) -> QueenDecision {
        *self.memos.lock().unwrap() = memos.to_vec();
        QueenDecision::hold("capture")
    }
}

#[tokio::test]
async fn the_queen_prompt_sees_the_15m_reclaim() {
    let captured = Arc::new(Mutex::new(Vec::new()));
    let queen = QueenLoop::new(
        Arc::new(Memory::in_memory().unwrap()),
        Arc::new(NoopExec),
        Box::new(CaptureMemosMaker { memos: captured.clone() }),
        LoopConfig { agent_enabled: true, watchlist: vec!["BTCUSDT".into()], ..Default::default() },
    )
    .with_market(Arc::new(StructureMarket { lower_lows: false, reclaim: true }));
    queen.cycle(&StubVenue, Decimal::from(1_000)).await;
    let memos = captured.lock().unwrap();
    assert!(memos.iter().any(|m| m.coin == "BTCUSDT" && m.name == "structure-15m"));
}

#[tokio::test]
async fn a_1h_lower_low_run_adds_the_veto_memo_instead() {
    // Same fixture with lower_lows: true.
    // assert a structure-1h memo exists and no structure-15m memo exists.
}
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cargo test --test loop the_queen_prompt_sees_the_15m_reclaim a_1h_lower_low_run_adds_the_veto_memo_instead`
Expected: FAIL — no structure memos are produced.

- [ ] **Step 3: Implement `active_gate` and `structure_memos`**

In `src/agent/loop.rs`:

```rust
pub(crate) fn active_gate(&self) -> levels::GateParams {
    match self.memory.current_playbook() {
        Ok(book) => match levels::parse_gate_params(&book.body) {
            Ok(Some(params)) => params,
            Ok(None) => {
                if book.version > 0 {
                    tracing::warn!(version = book.version,
                        "active playbook has no parameter block; the gate uses defaults");
                }
                levels::GateParams::default()
            }
            Err(reasons) => {
                tracing::warn!(version = book.version, ?reasons,
                    "playbook parameter block is invalid; the gate uses defaults");
                levels::GateParams::default()
            }
        },
        Err(_) => levels::GateParams::default(),
    }
}

pub(crate) async fn structure_memos(
    &self,
    coins: &[String],
    gate: &levels::GateParams,
) -> Vec<WorkerMemo> {
    let Some(market) = self.market.as_deref() else { return Vec::new(); };
    let now = chrono::Utc::now().timestamp_millis();
    let mut out = Vec::new();
    for coin in coins {
        let hourly = market.candles(coin, "1h", 50).await.unwrap_or_default();
        let hourly = crate::market::candles::completed_bars(&hourly, now);
        let lower = crate::agent::playbook_review::lower_lows(hourly);
        if lower >= levels::MIN_LOWER_LOWS_1H {
            out.push(WorkerMemo {
                name: "structure-1h".into(),
                findings: format!("1h lower lows: {lower}"),
                numbers: HashMap::from([("lower_lows".to_string(), 1.0)]),
                confidence: 1.0,
                coin: coin.clone(),
                ..Default::default()
            });
            continue;
        }
        let quarter = market.candles(coin, "15m", 50).await.unwrap_or_default();
        if levels::reclaim_confirmed(&quarter, now, gate) {
            let completed = crate::market::candles::completed_bars_with(
                &quarter, now, crate::market::candles::FIFTEEN_MIN_MS);
            let hl = crate::agent::playbook_review::higher_lows(completed);
            let vr = crate::agent::playbook_review::volume_ratio_with(completed, gate.volume_bars);
            out.push(WorkerMemo {
                name: "structure-15m".into(),
                findings: format!("15m reclaim: higher_lows={hl}, volume_ratio={vr:.2}"),
                numbers: HashMap::from([("reclaim".to_string(), 1.0)]),
                confidence: 1.0,
                coin: coin.clone(),
                ..Default::default()
            });
        }
    }
    out
}
```

In `cycle_with`, after the first-pass `memos` is built and before
`self.maker.decide_with`:

```rust
let gate = self.active_gate();
if self.market.is_some() {
    let mut coins = self.cfg.watchlist.clone();
    for pos in ledger_snapshot.positions.values() {
        if !coins.contains(&pos.symbol) {
            coins.push(pos.symbol.clone());
        }
    }
    memos.extend(self.structure_memos(&coins, &gate).await);
}
```

Pass `gate` into `ExecEnv`; add `pub gate: levels::GateParams` to the struct.
In `execute_actions`, replace the inline playbook parse with `let gate = env.gate;`.

In `decision_specs`, exclude the synthetic memos from the `covered` set:

```rust
let covered: HashSet<&str> = memos.iter()
    .filter(|m| m.name != "structure-15m" && m.name != "structure-1h")
    .map(|m| m.coin.as_str())
    .collect();
```

- [ ] **Step 4: Run the tests to verify they pass**

Run: `cargo test --test loop the_queen_prompt_sees_the_15m_reclaim a_1h_lower_low_run_adds_the_veto_memo_instead`
Expected: PASS.

- [ ] **Step 5: Run the full suite**

Run: `cargo test`
Expected: PASS; the existing v9 short-floor tests ignore the synthetic memos
because their 15m fixture is a flat/below-EMA series.

- [ ] **Step 6: Commit**

```bash
git add src/agent/loop.rs src/agent/execute.rs
git commit -m "feat(gate): compute the 15m and 1h structure before the Queen decides"
```

---

### Task 4: Enforce the 1h lower-low veto and named-coin structure at execution

**Files:**
- Modify: `src/agent/sizing.rs` (`structure_1h_lower_lows`)
- Modify: `src/agent/execute.rs`
- Test: `tests/sizing.rs`, `tests/loop.rs`

**Interfaces:**
- Consumes: `structure_memos`, `WorkerMemo`, `sizing::evidence_report`.
- Produces:
  - `pub fn structure_1h_lower_lows(memos: &[WorkerMemo], coin: &str) -> bool`
  - `execute_actions` appends `structure_memos([coin], &gate)` for a named
    coin with no `structure-15m`/`structure-1h` memo, then vetoes a long when
    `structure_1h_lower_lows` is true before the quorum verdict.

- [ ] **Step 1: Write the failing tests**

In `tests/sizing.rs`:

```rust
#[test]
fn the_structure_1h_memo_is_a_veto_helper_not_a_vote() {
    let memos = [memo("structure-1h", &[("lower_lows", 1.0)])];
    assert!(structure_1h_lower_lows(&memos, "BTCUSDT"));
    assert!(!structure_1h_lower_lows(&memos, "SOLUSDT"));
}
```

In `tests/loop.rs`:

```rust
#[tokio::test]
async fn a_1h_lower_low_veto_blocks_a_15m_reclaim() {
    // QueenLoop with LongWorkers (flow + price-structure long), a
    // StructureMarket { lower_lows: true, reclaim: true }, a FakeMaker that
    // opens BTC long 10, and a RecordingExec.
    // assert exec.orders is empty and the journal contains
    // "1h structure is still making lower lows".
}

#[tokio::test]
async fn a_named_coin_outside_the_watchlist_gets_a_structure_vote_and_a_mark() {
    // watchlist ["BTCUSDT"], FakeMaker opens ETHUSDT long 10 stop 90.
    // LongWorkers returns flow + price-structure for ETH.
    // StructureMarket { lower_lows: false, reclaim: true } returns the
    // 15m reclaim and ticker mark Some(100) for ETH.
    // assert exec.orders has one ETHUSDT order.
}
```

Add an `open_coin(coin, size, stop)` helper next to the existing `open`
helper; the `open` helper is BTC-only and the new tests need ETH/AVAX.

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cargo test --test sizing the_structure_1h_memo_is_a_veto_helper_not_a_vote`
Run: `cargo test --test loop a_1h_lower_low_veto_blocks_a_15m_reclaim a_named_coin_outside_the_watchlist_gets_a_structure_vote_and_a_mark`
Expected: FAIL — the helper does not exist; the lower-low memo is not vetoed;
the ETH order fails on the missing mark or the missing structure vote.

- [ ] **Step 3: Implement the helper and the execution path**

In `src/agent/sizing.rs`:

```rust
pub fn structure_1h_lower_lows(memos: &[WorkerMemo], coin: &str) -> bool {
    memos.iter().any(|m| {
        m.coin == coin
            && m.name == "structure-1h"
            && m.numbers.get("lower_lows").is_some_and(|v| *v > 0.0)
    })
}
```

In `execute_actions`, after `let intent = planned.clone();` and before the
evidence gate, create `let mut memos = env.memos.to_vec();`. Inside the
`if let Some(coin) = intent.coin.clone()` block:

```rust
if self.workers.is_some()
    && !memos.iter().any(|m| {
        m.coin == coin && (m.name == "structure-15m" || m.name == "structure-1h")
    })
{
    memos.extend(self.structure_memos(std::slice::from_ref(&coin), &gate).await);
}
if intent.side == Some(Side::Long) && sizing::structure_1h_lower_lows(&memos, &coin) {
    self.record_code_veto(
        &coin,
        "evidence veto: 1h structure is still making lower lows",
        decision_id,
    );
    continue;
}
```

Use `&memos` for `sizing::evidence_report`, `range_reading`, and
`chase_into_range` in the rest of the block.

- [ ] **Step 4: Run the tests to verify they pass**

Run: `cargo test --test sizing the_structure_1h_memo_is_a_veto_helper_not_a_vote`
Run: `cargo test --test loop a_1h_lower_low_veto_blocks_a_15m_reclaim a_named_coin_outside_the_watchlist_gets_a_structure_vote_and_a_mark`
Expected: PASS.

- [ ] **Step 5: Run the full suite**

Run: `cargo test`
Expected: PASS; the v9 short-floor tests are unchanged.

- [ ] **Step 6: Commit**

```bash
git add src/agent/sizing.rs src/agent/execute.rs
git commit -m "feat(gate): veto long trades against a 1h lower-low run"
```

---

### Task 5: On-demand mark fetch and `MissingMark`

**Files:**
- Modify: `src/agent/validate.rs`
- Modify: `src/agent/execute.rs`
- Test: `tests/validate_physical.rs`, `tests/loop.rs`

**Interfaces:**
- Consumes: `MarketApi::ticker`, `Ticker.mark`, `RiskContext.mark`.
- Produces:
  - `RejectReason::MissingMark`, `code() == "missing_mark"`.
  - `physical_validate` returns `MissingMark` when an open/add has
    `risk.mark <= 0`, before `risk_at_stop`.
  - `QueenLoop::ensure_mark(&self, coin: &str, marks: &mut HashMap<String, Decimal>) -> Result<Decimal, String>`
    fetches `ticker.mark`, inserts it into both the local map and
    `self.marks`, and returns `Err("no mark for {coin}")` when the venue has
    no mark.
  - `execute_actions` records `missing_mark: {err}` and continues when the
    fetch fails.

- [ ] **Step 1: Write the failing tests**

In `tests/validate_physical.rs`:

```rust
#[test]
fn a_missing_mark_is_missing_mark_not_bad_intent() {
    let mut ctx = risk();
    ctx.mark = Decimal::ZERO;
    let err = physical_validate(
        intent(Action::Open, Decimal::from(100), 5.0),
        &venue(),
        0,
        10,
        &StubMargin(Decimal::from(1000)),
        &ctx,
    )
    .unwrap_err();
    assert_eq!(err, RejectReason::MissingMark);
    assert_eq!(err.code(), "missing_mark");
}
```

In `tests/loop.rs`:

```rust
struct MarkMarket { mark: Option<Decimal> }
// candles -> empty; instruments -> empty; funding -> 0; open_interest -> 0;
// quote_volumes -> empty; ticker -> Ok(Ticker { last: 100, mark: self.mark })

#[tokio::test]
async fn an_open_fetches_a_missing_mark() {
    // build() inserts BTC 100; use the open_coin helper from Task 4 to open
    // ETHUSDT 10 stop 90.
    // .with_market(Arc::new(MarkMarket { mark: Some(100) }))
    // assert exec.orders has one ETHUSDT order.
}

#[tokio::test]
async fn an_open_without_a_mark_is_missing_mark() {
    // Same, MarkMarket { mark: None }.
    // assert exec.orders is empty; journal contains "missing_mark: no mark for ETHUSDT".
}
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cargo test --test validate_physical a_missing_mark_is_missing_mark_not_bad_intent`
Run: `cargo test --test loop an_open_fetches_a_missing_mark an_open_without_a_mark_is_missing_mark`
Expected: FAIL — `MissingMark` does not exist; the ETH open has no mark and
fails with `bad_intent`.

- [ ] **Step 3: Implement `MissingMark` and `ensure_mark`**

In `src/agent/validate.rs`, add `MissingMark` to `RejectReason` and
`"missing_mark"` to `code()`. In `physical_validate`, inside the
`Open | Add` block and before `risk_at_stop`:

```rust
if risk.mark <= Decimal::ZERO {
    return Err(RejectReason::MissingMark);
}
```

In `src/agent/execute.rs`:

```rust
pub(crate) async fn ensure_mark(
    &self,
    coin: &str,
    marks: &mut HashMap<String, Decimal>,
) -> Result<Decimal, String> {
    if let Some(mark) = marks.get(coin).copied() {
        return Ok(mark);
    }
    let Some(market) = self.market.as_deref() else {
        return Err("no market feed".into());
    };
    let ticker = market.ticker(coin).await.map_err(|e| e.to_string())?;
    let mark = ticker.mark.ok_or_else(|| format!("no mark for {coin}"))?;
    if mark <= Decimal::ZERO {
        return Err(format!("non-positive mark for {coin}"));
    }
    self.marks.write().await.insert(coin.to_string(), mark);
    marks.insert(coin.to_string(), mark);
    Ok(mark)
}
```

In `execute_actions`, inside the `Open | Add` block, after the evidence/v9
gate and before `let view = FixedMargin(remaining)`:

```rust
if let Some(coin) = intent.coin.as_deref() {
    if let Err(err) = self.ensure_mark(coin, &mut marks).await {
        self.record_code_veto(coin, &format!("missing_mark: {err}"), decision_id);
        continue;
    }
}
```

- [ ] **Step 4: Run the tests to verify they pass**

Run: `cargo test --test validate_physical a_missing_mark_is_missing_mark_not_bad_intent`
Run: `cargo test --test loop an_open_fetches_a_missing_mark an_open_without_a_mark_is_missing_mark`
Expected: PASS.

- [ ] **Step 5: Run the full suite**

Run: `cargo test`
Expected: PASS.

- [ ] **Step 6: Commit**

```bash
git add src/agent/validate.rs src/agent/execute.rs
git commit -m "feat(marks): price any named coin on demand with a missing-mark veto"
```

---

### Task 6: Remove the hidden risk-cap halving

**Files:**
- Modify: `src/agent/loop.rs`
- Modify: `src/agent/execute.rs`
- Modify: `src/config.rs`
- Modify: `src/agent/runtime.rs`
- Modify: `.env.example`
- Modify: `docs/IMPLEMENTATION-STATUS.md`
- Test: `tests/loop.rs`, `tests/prompt.rs`

**Interfaces:**
- Consumes: `LoopConfig.max_risk_pct`, `Config.agent_max_risk_pct`.
- Produces: `physical_validate` always receives `self.cfg.max_risk_pct`;
  `effective_risk_cap` and `degraded_hit_rate`/`degraded_min_samples` are gone.

- [ ] **Step 1: Write the failing tests**

In `tests/loop.rs`, rename `a_zero_hit_record_halves_the_risk_cap` to
`a_zero_hit_record_still_gets_the_full_cap` and assert one order at 0.6%
risk (`open(60)`). Rename
`a_losing_live_record_halves_the_cap_even_when_paper_wins` to
`a_losing_live_record_still_gets_the_full_cap` and assert one order at 0.6%
risk. Add:

```rust
#[tokio::test]
async fn a_risk_above_the_approved_cap_is_refused() {
    // open(110): 11.0 risk on 1_000 equity = 1.1% > 1%.
    // assert exec.orders is empty and the journal has "risk_too_high".
}
```

In `tests/prompt.rs`:

```rust
#[test]
fn the_prompt_states_the_full_one_percent_cap() {
    let p = system_prompt(false, Decimal::new(1, 2));
    assert!(p.contains("1% of equity"));
    assert!(!p.contains("halves"));
}
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cargo test --test loop a_zero_hit_record_still_gets_the_full_cap a_losing_live_record_still_gets_the_full_cap a_risk_above_the_approved_cap_is_refused`
Run: `cargo test --test prompt the_prompt_states_the_full_one_percent_cap`
Expected: FAIL — the 0.6% trades are still refused by the halved cap.

- [ ] **Step 3: Remove the halving**

In `src/agent/execute.rs`, replace `let risk_cap = self.effective_risk_cap();`
with `let risk_cap = self.cfg.max_risk_pct;`. Delete `effective_risk_cap` from
`src/agent/loop.rs` and the `degraded_hit_rate`/`degraded_min_samples` fields
from `LoopConfig`, `Config`, `LoopConfig::default`, and the runtime mapping.
Remove the `AGENT_DEGRADED_HIT_RATE`/`AGENT_DEGRADED_MIN_SAMPLES` parsing block
from `Config::from_env`. In `.env.example`, add a comment above
`AGENT_MAX_RISK_PCT`:

```
# Hard per-trade risk cap. The code always enforces this value; it is not
# halved by the calibration record.
AGENT_MAX_RISK_PCT=0.01
```

In `docs/IMPLEMENTATION-STATUS.md`, replace the "Degradation is judged on the
caller's own record" paragraph's cap-halving sentences with: the cap is
always `AGENT_MAX_RISK_PCT`; calibration still drives the playbook/evolution
path and the Queen's own sizing.

- [ ] **Step 4: Run the tests to verify they pass**

Run: `cargo test --test loop a_zero_hit_record_still_gets_the_full_cap a_losing_live_record_still_gets_the_full_cap a_risk_above_the_approved_cap_is_refused a_winning_record_keeps_the_full_risk_cap`
Run: `cargo test --test prompt`
Expected: PASS.

- [ ] **Step 5: Run the full suite and lint**

Run: `cargo test`
Run: `cargo clippy --all-targets -- -D warnings`
Expected: PASS; no unused `degraded_*` fields or config warnings.

- [ ] **Step 6: Commit**

```bash
git add src/agent/loop.rs src/agent/execute.rs src/config.rs src/agent/runtime.rs .env.example docs/IMPLEMENTATION-STATUS.md
git commit -m "fix(risk): enforce the approved cap instead of a hidden halving"
```

---

### Task 7: Read the real mark price and put the guard on it

**Files:**
- Modify: `src/exchange/binance/parse.rs` (`parse_mark`)
- Modify: `src/exchange/binance/public.rs` (`ticker`)
- Modify: `src/agent/loop.rs` (`refresh_position_marks`, the watch insert,
  `watch_mark_insert`)
- Test: `tests/binance.rs`, `tests/guard.rs`, `src/agent/loop.rs` unit test

**Interfaces:**
- Consumes: `/fapi/v1/ticker/24hr` (last price), `/fapi/v1/premiumIndex`
  (mark/index), `Ticker.mark`.
- Produces:
  - `pub fn parse_mark(value: &Value) -> Option<Decimal>`
  - `BinanceMarket::ticker` returns `Ticker { last, mark: parse_mark(premium) }`.
  - `refresh_position_marks` inserts `ticker.mark` only when `Some`; a `None`
    leaves the last known mark in place and logs a warning (the stale check
    then stops the guard after three ticks).
  - `fn watch_mark_insert(is_position: bool, guard_running: bool) -> bool`
    returns `false` for a held coin while the guard runs.

- [ ] **Step 1: Write the failing tests**

In `tests/binance.rs`:

```rust
use autobees::exchange::binance::parse::{parse_mark, parse_ticker};

#[test]
fn the_24hr_ticker_has_no_mark() {
    let t = parse_ticker(&json!({"lastPrice": "100.5"})).unwrap();
    assert_eq!(t.mark, None);
}

#[test]
fn the_premium_index_carries_the_mark() {
    assert_eq!(
        parse_mark(&json!({"markPrice": "100.25", "indexPrice": "100.1"})),
        Some(Decimal::new(10025, 2))
    );
    assert_eq!(
        parse_mark(&json!({"indexPrice": "100.1"})),
        Some(Decimal::new(1001, 1))
    );
    assert_eq!(parse_mark(&json!({})), None);
}
```

In `tests/guard.rs`, add a `QueenLoop` with a `MarkMarket`:

```rust
#[tokio::test]
async fn the_guard_uses_the_mark_not_the_last_price() {
    // MarkMarket { last: 95, mark: Some(105) }, long BTC qty 1 entry 100 stop 100.
    // refresh_position_marks -> marks["BTCUSDT"] == 105.
    // guard_tick -> no order (105 > 100), while last 95 would have closed.
}

#[tokio::test]
async fn a_missing_mark_does_not_become_the_last_price() {
    // marks starts at 105; MarkMarket { last: 95, mark: None }.
    // refresh_position_marks leaves 105; guard_tick does not close.
}
```

In `src/agent/loop.rs` unit tests:

```rust
#[test]
fn a_held_coin_mark_is_not_overwritten_by_the_watchlist() {
    assert!(!watch_mark_insert(true, true));
    assert!(watch_mark_insert(true, false));
    assert!(watch_mark_insert(false, true));
}
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cargo test --test binance the_24hr_ticker_has_no_mark the_premium_index_carries_the_mark`
Run: `cargo test --test guard the_guard_uses_the_mark_not_the_last_price a_missing_mark_does_not_become_the_last_price`
Expected: FAIL — `parse_mark` does not exist; the guard uses the last price.

- [ ] **Step 3: Implement the mark path**

In `src/exchange/binance/parse.rs`:

```rust
pub fn parse_mark(value: &Value) -> Option<Decimal> {
    value["markPrice"]
        .as_str()
        .or_else(|| value["indexPrice"].as_str())
        .and_then(|s| s.parse().ok())
}
```

In `src/exchange/binance/public.rs`:

```rust
let last_value = self.get("/fapi/v1/ticker/24hr", &[("symbol", symbol)]).await?;
let mut ticker = parse_ticker(&last_value)?;
match self.get("/fapi/v1/premiumIndex", &[("symbol", symbol)]).await {
    Ok(value) => ticker.mark = parse_mark(&value),
    Err(err) => tracing::warn!(symbol, %err, "mark price unavailable; the guard will not use the last price"),
}
Ok(ticker)
```

In `src/agent/loop.rs`:

```rust
fn watch_mark_insert(is_position: bool, guard_running: bool) -> bool {
    !is_position || !guard_running
}
```

In `refresh_position_marks`:

```rust
if let Ok(ticker) = market.ticker(&symbol).await {
    if let Some(mark) = ticker.mark {
        self.marks.write().await.insert(symbol, mark);
        self.note_marks_now();
    } else {
        tracing::warn!(symbol = %symbol, "no mark price; leaving the held mark unchanged");
    }
}
```

In the watchlist sweep, replace the unconditional
`self.marks.write().await.insert(symbol.clone(), last.close);` with:

```rust
if watch_mark_insert(is_position, self.guard.is_some()) {
    self.marks.write().await.insert(symbol.clone(), last.close);
}
```

In `ensure_mark`, use `ticker.mark` (Task 5 already does).

- [ ] **Step 4: Run the tests to verify they pass**

Run: `cargo test --test binance the_24hr_ticker_has_no_mark the_premium_index_carries_the_mark`
Run: `cargo test --test guard the_guard_uses_the_mark_not_the_last_price a_missing_mark_does_not_become_the_last_price`
Run: `cargo test --lib a_held_coin_mark_is_not_overwritten_by_the_watchlist`
Expected: PASS.

- [ ] **Step 5: Run the full suite**

Run: `cargo test`
Expected: PASS.

- [ ] **Step 6: Commit**

```bash
git add src/exchange/binance/parse.rs src/exchange/binance/public.rs src/agent/loop.rs
git commit -m "fix(marks): use premiumIndex markPrice and keep the guard on it"
```

---

### Task 8: Make the risk veto and the prompt rule actionable

**Files:**
- Modify: `src/agent/execute.rs` (the `RiskTooHigh` branch)
- Modify: `src/agent/runtime.rs` (`SYSTEM_TEMPLATE`)
- Test: `tests/loop.rs`, `tests/prompt.rs`

**Interfaces:**
- Consumes: `RejectReason::RiskTooHigh`, `RiskContext`, `intent.stop_px`,
  `intent.size_usd`, `intent.side`.
- Produces: a `code_veto` text of the form
  `risk_too_high: risk {loss} > cap {cap}; max notional at stop {stop} is {max}`;
  the prompt contains the EVIDENCE rule.

- [ ] **Step 1: Write the failing tests**

In `tests/loop.rs`:

```rust
#[tokio::test]
async fn risk_too_high_names_the_risk_and_the_cap() {
    // open(110), local_book(1_000), RecordingExec.
    // queen.cycle(&StubVenue, 1_000).await;
    // let text = vetoes.iter().find(|e| e.text.starts_with("risk_too_high")).unwrap();
    // assert!(text.text.contains("11"), "{}", text.text);
    // assert!(text.text.contains("10"), "{}", text.text);
    // assert!(text.text.contains("max notional"), "{}", text.text);
}
```

In `tests/prompt.rs`:

```rust
#[test]
fn the_prompt_requires_holding_on_a_too_weak_evidence_row() {
    let p = system_prompt(false, Decimal::new(1, 2));
    assert!(p.contains("If the EVIDENCE row says TooWeak"), "{p}");
    assert!(p.contains("structure-15m"), "{p}");
}
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cargo test --test loop risk_too_high_names_the_risk_and_the_cap`
Run: `cargo test --test prompt the_prompt_requires_holding_on_a_too_weak_evidence_row`
Expected: FAIL — the veto text is just `risk_too_high`; the prompt has no rule.

- [ ] **Step 3: Format the veto and add the rule**

In the `Err(reason)` match in `execute_actions`, special-case
`RejectReason::RiskTooHigh`:

```rust
Err(RejectReason::RiskTooHigh) => {
    let size = intent.size_usd.unwrap_or_default();
    let stop = intent.stop_px.unwrap_or_default();
    let side = intent.side.unwrap_or(Side::Long);
    let loss = crate::agent::risk::risk_at_stop(size, risk.mark, stop, side)
        .unwrap_or_default()
        .round_dp(2);
    let cap = (risk.equity * risk.max_risk_pct).round_dp(2);
    let max_notional = if risk.mark > Decimal::ZERO && stop != risk.mark {
        (cap * risk.mark / (risk.mark - stop).abs()).round_dp(2)
    } else {
        Decimal::ZERO
    };
    if let Some(coin) = intent.coin.as_deref() {
        self.record_code_veto(
            coin,
            &format!(
                "risk_too_high: risk {loss} > cap {cap}; max notional at stop {stop} is {max_notional}"
            ),
            decision_id,
        );
    }
}
```

Add the rest of the existing `Err(reason)` handling after this arm. In
`SYSTEM_TEMPLATE` add after the quorum rule:

```
EVIDENCE RULE
If the EVIDENCE row says TooWeak for the side you intend, return
{"actions":[],"rationale":"..."} and say why. Do not claim a different
channel count. Your 15m read is only a vote when the row shows
structure-15m.
```

- [ ] **Step 4: Run the tests to verify they pass**

Run: `cargo test --test loop risk_too_high_names_the_risk_and_the_cap`
Run: `cargo test --test prompt the_prompt_requires_holding_on_a_too_weak_evidence_row`
Expected: PASS.

- [ ] **Step 5: Run the full suite**

Run: `cargo test`
Expected: PASS.

- [ ] **Step 6: Commit**

```bash
git add src/agent/execute.rs src/agent/runtime.rs
git commit -m "feat(prompt): hold on too-weak evidence and explain risk vetoes"
```

---

### Task 9: Put the `---` parameter block into the active playbook

**Files:**
- Create: `docs/playbook/v10.md`
- Modify: `.env.example` (`AGENT_UNIVERSE_MAX` comment/default)
- Test: `tests/levels.rs`, `tests/playbook.rs`

**Interfaces:**
- Consumes: the v9 prose, `parse_gate_params`, `validate_playbook_body`.
- Produces: a tracked v10 body that starts with the block and parses to
  `short_floor 0.25`, `chase_high 0.80`, `prior_low_bars 20`,
  `volume_bars 10`, `volume_ratio 1.5`, `require_range_reading false`.

- [ ] **Step 1: Write the failing tests**

In `tests/levels.rs`:

```rust
#[test]
fn the_tracked_v10_body_parses_to_the_v9_numbers() {
    let body = std::fs::read_to_string("docs/playbook/v10.md").unwrap();
    let params = parse_gate_params(&body).unwrap().unwrap();
    assert!((params.short_floor - 0.25).abs() < f64::EPSILON);
    assert!((params.chase_high - 0.80).abs() < f64::EPSILON);
    assert_eq!(params.prior_low_bars, 20);
    assert_eq!(params.volume_bars, 10);
    assert!((params.volume_ratio - 1.5).abs() < f64::EPSILON);
    assert!(!params.require_range_reading);
}
```

In `tests/playbook.rs`:

```rust
#[test]
fn the_tracked_v10_body_is_valid() {
    let body = std::fs::read_to_string("docs/playbook/v10.md").unwrap();
    assert!(validate_playbook_body(&body).is_ok());
}
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cargo test --test levels the_tracked_v10_body_parses_to_the_v9_numbers`
Run: `cargo test --test playbook the_tracked_v10_body_is_valid`
Expected: FAIL — `docs/playbook/v10.md` does not exist.

- [ ] **Step 3: Create the v10 body**

Create `docs/playbook/v10.md` with:

```
---
selection.short_floor: 0.25
selection.chase_high: 0.80
selection.prior_low_bars: 20
selection.volume_bars: 10
selection.volume_ratio: 1.5
selection.require_range_reading: false
---
```

then append the entire v9 prose from `docs/playbook/v9.md` unchanged. In
`.env.example`, change `AGENT_UNIVERSE_MAX=0` to `AGENT_UNIVERSE_MAX=10` and
add the comment: "The playbook's selection is top-10; the on-demand mark path
allows a wider universe, but 10 matches the approved selection."

- [ ] **Step 4: Run the tests to verify they pass**

Run: `cargo test --test levels the_tracked_v10_body_parses_to_the_v9_numbers`
Run: `cargo test --test playbook the_tracked_v10_body_is_valid`
Expected: PASS.

- [ ] **Step 5: Validate and activate the body (operator step)**

Run:

```bash
cargo run --bin playbook -- validate docs/playbook/v10.md
cargo run --bin playbook -- store docs/playbook/v10.md --reason "v9 prose plus the gate parameter block"
cargo run --bin playbook -- list   # capture the new version
cargo run --bin playbook -- activate <version> --reason "owner: explicit gate block; no strategy change"
```

Expected: `validate` says valid; `store` prints `stored v<version>`; `list`
shows the new version active after `activate`; the export writes
`docs/playbook/v<version>.md`.

- [ ] **Step 6: Commit**

```bash
git add docs/playbook/v10.md .env.example
git commit -m "docs(playbook): give v10 an explicit gate parameter block"
```

---

### Task 10: End-to-end regression and verification

**Files:**
- Test: `tests/loop.rs` (add the AVAX-like and SOL-like cases)
- No production code unless a test exposes a defect.

**Interfaces:**
- Consumes: all prior tasks.
- Produces: two end-to-end regressions and a green full suite.

- [ ] **Step 1: Add the AVAX-like regression test**

In `tests/loop.rs`:

```rust
#[tokio::test]
async fn an_avax_like_named_coin_opens_with_15m_reclaim_and_mark() {
    // watchlist ["BTCUSDT"]; FakeMaker opens AVAXUSDT long 200 stop 8.545,
    // with a mark of 8.697 from MarkMarket/StructureMarket.
    // LongWorkers returns flow (mentions 4, sentiment 1) and price-structure
    // (trend 1, setup 0, range_pos_1h 0.6) for AVAX.
    // StructureMarket returns 15m higher lows/reclaim for AVAX and 1h no
    // lower lows.
    // assert exec.orders has one AVAXUSDT order; risk at stop is < 1%.
}
```

- [ ] **Step 2: Add the SOL 22:53 regression test**

In `tests/loop.rs`, add a fixture with the actual 1h numbers: last completed
close 84.51, prior 20-bar low 82.23, trigger volume 0.60x the baseline. The
short at range_pos 0.13 must be refused with `range extreme`.

- [ ] **Step 3: Run the regressions to verify they pass**

Run: `cargo test --test loop an_avax_like_named_coin_opens_with_15m_reclaim_and_mark a_v9_short_without_a_breakdown_is_refused`
Expected: PASS.

- [ ] **Step 4: Run the full verification**

Run:

```bash
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test --all-targets
```

Expected: all pass.

- [ ] **Step 5: Commit the final test-driven fixes (if any) and the docs**

```bash
git add src \
  docs/superpowers/specs/2026-11-12-entry-gate-alignment-design.md \
  docs/superpowers/plans/2026-11-12-entry-gate-alignment.md \
  docs/playbook/v10.md
git commit -m "test(gate): cover the 15m reclaim, mark coverage, and guard parity"
```

---

## Self-Review Notes

- **Spec coverage:** Task 1 implements the 15m structure; Task 2 counts it;
  Task 3 computes it before the decision; Task 4 enforces the 1h lower-low
  veto; Task 5 covers the mark gap; Task 6 removes the hidden cap; Task 7
  fixes the mark-price/guard parity; Task 8 adds the prompt/veto text; Task 9
  puts the block in the active playbook; Task 10 regresses the live cases.
- **Type consistency:** `structure_memos` returns `Vec<WorkerMemo>`;
  `structure_15m`/`structure_1h` are memo names; `reclaim`/`lower_lows` are
  the `numbers` keys; `ExecEnv.gate` is `levels::GateParams`; `ensure_mark`
  returns `Result<Decimal, String>`; `structure_1h_lower_lows` takes
  `&[WorkerMemo]` and `&str`.
- **Review Focus:** each line maps to a test in Tasks 3, 4, 5, 6, 7, 8, 9,
  and 10.
- **Proportion:** the plan gives signatures and test assertions; the only
  full algorithm is the 15m reclaim, because the sequence is the design.
