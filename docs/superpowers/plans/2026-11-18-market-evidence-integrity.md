# Market Evidence Integrity Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Make the Queen's candle reading and worker evidence carry the code's completed-bar gate numbers and coin identity, so a live partial bar can never be cited as a volume confirmation and prior memos stay attributable.

**Architecture:** Thread the active `GateParams` through `ToolCtx`; the `market` tool returns bars with a `complete` flag plus a `stats` block computed on completed bars; `structure_memos` emits a pass/fail memo for every candidate; worker rows persist `coin`. Thresholds are untouched.

**Tech Stack:** Rust 2024, tokio, serde_json, rusqlite, rust_decimal.

**Spec:** `docs/ANALYSIS-2026-11-18-evidence-integrity.md`

## Global Constraints

- `VOLUME_RATIO = 1.5`, `VOLUME_BASELINE_BARS = 10`, `RECLAIM_EMA_BARS = 20` are unchanged.
- The active playbook's `GateParams` is the only source of `volume_bars` and `volume_ratio`. Tests use `GateParams::default()` unless the test is about a custom gate.
- `completed_bars_with` (`src/market/candles.rs:20`) remains the only definition of a completed bar.
- One clock per cycle: the gate, the `market` stats and the `structure-15m` memo read the same `now_ms`. Do not call `Utc::now()` for gate arithmetic inside the `market` tool.
- DB changes are additive via `add_column_if_missing`; no table rebuild and no destructive migration.
- Run tests as `cargo test --jobs 2` (the workspace's 50% CPU/RAM limit). Never raise the job count.
- Tests never contact a live venue; all `MarketApi` values are stubs or committed fixtures.
- Keep the market archive's `candles` field raw for replay; only the tool's response shape changes.

## Review Focus

1. **A bar that closes between the loop's `now` and the venue response.** It must be treated as not completed and never counted, even by one millisecond.
2. **A venue returning fewer than `volume_bars + 1` completed bars.** `stats.volume_ratio` must be `null`, not `0.0` pretending to be a real ratio.
3. **A 15m fetch failure.** It must produce a `structure-15m` memo that says the feed was unreadable, not a zero reading that looks like a measured failure.
4. **An existing database with `queen_workers` rows.** Migration must keep every row and default `coin` to `''`.
5. **A worker that still emits `range_pos_1h`.** The short gate must keep reading only the `structure-1h` value; the existing `a_price_structure_memo_cannot_spoof_the_short_gate_range` test is the guard.

---

### Task 1: Map a timeframe to its bar duration

**Files:**
- Modify: `src/market/candles.rs`
- Test: `tests/candles.rs`

**Interfaces:**
- Produces: `pub fn interval_ms(interval: &str) -> Option<i64>`

- [ ] **Step 1: Write the failing test**

```rust
#[test]
fn interval_ms_maps_the_gate_timeframes() {
    assert_eq!(interval_ms("15m"), Some(900_000));
    assert_eq!(interval_ms("1h"), Some(3_600_000));
    assert_eq!(interval_ms("4h"), Some(14_400_000));
    assert_eq!(interval_ms("1d"), Some(86_400_000));
    assert_eq!(interval_ms("1M"), None, "a calendar month is not a fixed duration");
    assert_eq!(interval_ms("7m"), None);
}
```

Add `interval_ms` to the existing `use autobees::market::candles::{...}` import.

- [ ] **Step 2: Run test to verify it fails**

Run: `cargo test --jobs 2 --test candles interval_ms_maps_the_gate_timeframes`
Expected: FAIL with "cannot find function `interval_ms`".

- [ ] **Step 3: Implement in `src/market/candles.rs`**

```rust
#[must_use]
pub fn interval_ms(interval: &str) -> Option<i64> {
    match interval {
        "1m" => Some(60_000),
        "3m" => Some(180_000),
        "5m" => Some(300_000),
        "15m" => Some(FIFTEEN_MIN_MS),
        "30m" => Some(1_800_000),
        "1h" => Some(HOUR_MS),
        "2h" => Some(7_200_000),
        "4h" => Some(14_400_000),
        "6h" => Some(21_600_000),
        "8h" => Some(28_800_000),
        "12h" => Some(43_200_000),
        "1d" => Some(86_400_000),
        "3d" => Some(259_200_000),
        "1w" => Some(604_800_000),
        _ => None,
    }
}
```

- [ ] **Step 4: Run test to verify it passes**

Run: `cargo test --jobs 2 --test candles interval_ms_maps_the_gate_timeframes`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add src/market/candles.rs tests/candles.rs
git commit -m "feat(market): name the duration of a kline interval"
```

---

### Task 2: Read the 15m reclaim as named fields

**Files:**
- Modify: `src/agent/levels.rs:65-85`
- Test: `tests/levels.rs`

**Interfaces:**
- Produces:
  ```rust
  #[derive(Debug, Clone, Copy, PartialEq)]
  pub struct ReclaimReading {
      pub confirmed: bool,
      pub higher_lows: usize,
      pub volume_ratio: f64,
      pub close_above_ema20: bool,
  }
  pub fn reclaim_reading(candles: &[Candle], now_ms: i64, params: &GateParams) -> ReclaimReading
  ```
- `reclaim_confirmed` keeps its signature and returns `reclaim_reading(...).confirmed`.

- [ ] **Step 1: Write the failing test**

Add to `tests/levels.rs`:

```rust
#[test]
fn a_reclaim_reading_names_the_failing_condition() {
    let now = 40 * FIFTEEN_MIN_MS;
    let bars = reclaim_series(120, 139);
    let reading = reclaim_reading(&bars, now, &GateParams::default());

    assert!(!reading.confirmed, "1.2x volume must not confirm");
    assert!(reading.higher_lows >= 2);
    assert!(reading.close_above_ema20);
    assert!((reading.volume_ratio - 1.2).abs() < 1e-9);
}

#[test]
fn a_short_series_reads_as_unconfirmed() {
    let now = 40 * FIFTEEN_MIN_MS;
    let bars = reclaim_series(200, 139);
    let reading = reclaim_reading(&bars[..10], now, &GateParams::default());

    assert!(!reading.confirmed);
    assert_eq!(reading.volume_ratio, 0.0);
    assert!(!reading.close_above_ema20);
}
```

Import `reclaim_reading` in the test's `use autobees::agent::levels::{...}`.

- [ ] **Step 2: Run test to verify it fails**

Run: `cargo test --jobs 2 --test levels a_reclaim_reading_names_the_failing_condition`
Expected: FAIL with "cannot find function `reclaim_reading`".

- [ ] **Step 3: Implement in `src/agent/levels.rs`**

Compute the completed bars once, then fill the fields. Keep the existing failure order (short history, EMA, higher lows, volume) so `confirmed` is unchanged. On short history or a missing EMA return `ReclaimReading { confirmed: false, higher_lows: <count>, volume_ratio: 0.0, close_above_ema20: false }`.

- [ ] **Step 4: Run both reclaim tests and the existing ones**

Run: `cargo test --jobs 2 --test levels`
Expected: PASS, including `a_15m_reclaim_needs_higher_lows_ema_reclaim_and_volume`, `a_15m_reclaim_without_volume_is_not_confirmed`, `a_15m_reclaim_below_the_ema_is_not_confirmed`, `a_15m_reclaim_on_short_history_fails_closed`.

- [ ] **Step 5: Commit**

```bash
git add src/agent/levels.rs tests/levels.rs
git commit -m "feat(levels): report why a 15m reclaim failed"
```

---

### Task 3: Thread the active gate and the cycle clock into every tool context

This task changes no behavior. It makes the gate and one clock available to the `market` tool in Task 4.

**Files:**
- Modify: `src/agent/tools.rs:289-330` (`ToolCtx`, `as_worker`)
- Modify: `src/agent/execute.rs:33-44` (`ExecEnv`), `:288` (`structure_memos` call)
- Modify: `src/agent/loop.rs:533-618` (`structure_memos` signature/clock), `:1022-1055` and the ToolCtx literals at `:938`, `:1040`, `:1117`, `:1375`, `:1411`
- Modify: `src/agent/runtime.rs` (test literals)
- Modify: all `ToolCtx` literals under `tests/` (listed below)

**Interfaces:**
- `ToolCtx` gains `pub gate: crate::agent::levels::GateParams` and `pub now_ms: i64`.
- `ExecEnv` gains `pub now_ms: i64`.
- `structure_memos(&self, coins: &[String], gate: &GateParams, now_ms: i64)` replaces the internal `Utc::now()` call with the parameter.
- `GateParams` is `Copy`; `as_worker` copies both fields.

- [ ] **Step 1: Add the fields and the production wiring**

Add both fields to `ToolCtx` and `as_worker`, and `now_ms` to `ExecEnv`.

In `cycle_with`, capture the clock once near the start of the function:

```rust
let now_ms = chrono::Utc::now().timestamp_millis();
```

Move `let gate = self.active_gate();` above the pre-decision sensing
`ToolCtx` (currently `:938`) so both the sensing context and the decision
context use the same values. Pass `gate` and `now_ms` at the three production
literals, to `structure_memos(&coins, &gate, now_ms)`, and into the `ExecEnv`
literal at `:1248`. In `execute.rs`, pass `env.now_ms` to the
`structure_memos` call at `:288`.

In `decide_under`, parse the candidate body rather than the active playbook:

```rust
let gate = crate::agent::levels::parse_gate_params(playbook)
    .ok()
    .flatten()
    .unwrap_or_default();
let now_ms = chrono::Utc::now().timestamp_millis();
```

In `propose_playbook`, use `let gate = self.active_gate();` and
`let now_ms = chrono::Utc::now().timestamp_millis();`.

- [ ] **Step 2: Update every test literal**

Add `gate: GateParams::default(),` and `now_ms: 0,` to each `ToolCtx { ... }` in:

```
src/agent/tools.rs
src/agent/runtime.rs
tests/brain.rs (7)
tests/brain_unknown_action.rs
tests/channels.rs
tests/deep_model_compare_live.rs
tests/deep_provider_live.rs
tests/news_tool.rs
tests/tools.rs
tests/workers.rs
```

Import `autobees::agent::levels::GateParams` where needed. The compiler lists
any literal missed. The one `ExecEnv` literal is in `src/agent/loop.rs:1248`.

The `StructureMarket` stub in `tests/loop.rs` anchors its bars to
`Utc::now()` at fetch time. With the cycle clock now captured earlier, shift
its anchor back by one bar (`let now = Utc::now().timestamp_millis() - bar_ms;`)
so the last bar has closed before the cycle clock. Without this, the reclaim
fixture's last bar is treated as forming and the existing
`the_queen_prompt_sees_the_15m_reclaim` test fails.

- [ ] **Step 3: Verify nothing changed**

Run: `cargo check --jobs 2 --tests`
Expected: success with no new warnings.

Run: `cargo test --jobs 2 --test tools --test channels --test prompt --test brain --test loop`
Expected: PASS. Behavior is unchanged because no tool reads `ctx.gate` or
`ctx.now_ms` yet.

- [ ] **Step 4: Commit**

```bash
git add src/agent/tools.rs src/agent/loop.rs src/agent/runtime.rs tests
git commit -m "refactor(tools): carry the active gate params in ToolCtx"
```

---

### Task 4: Return completed-bar stats from `market`

**Files:**
- Modify: `src/agent/tools.rs:92-121` (description/parameters), `:289-310` (ctx), `:485-505` (`Market` arm)
- Test: `tests/tools.rs`
- Create: `tests/fixtures/sol-2026-11-18-0146-15m.json`

**Interfaces:**
- Produces:
  ```rust
  pub fn market_payload(
      coin: &str,
      tf: &str,
      n: usize,
      candles: &[Candle],
      now_ms: i64,
      gate: &GateParams,
  ) -> serde_json::Value
  ```
- `Market` returns `market_payload(...)`.

**Payload shape (15m):**

```json
{
  "coin": "SOLUSDT",
  "tf": "15m",
  "n": 50,
  "bars": [ { "...candle fields...": "...", "complete": true } ],
  "stats": {
    "bar_ms": 900000,
    "last_completed_open_time": 1794965400000,
    "volume_ratio": 0.7614,
    "volume_bars": 20,
    "volume_ratio_required": 1.5,
    "higher_lows": 0,
    "close_above_ema20": true,
    "reclaim_confirmed": false
  }
}
```

For `tf == "1h"`, `stats` carries `range_pos`, `lower_lows` and
`breakdown_confirmed` instead of `reclaim_confirmed`.

- `complete` is present only when `interval_ms(tf)` is `Some`.
- `stats` is `null` when `interval_ms(tf)` is `None`.
- `volume_ratio`, `volume_bars`, `volume_ratio_required`, `higher_lows` and
  `close_above_ema20` are present only when
  `completed.len() >= gate.volume_bars + 1`.
- `reclaim_confirmed` is present only for `tf == "15m"`.
- `range_pos`, `lower_lows` and `breakdown_confirmed` are present only for
  `tf == "1h"`.
- `breakdown_confirmed` is `breakdown_confirmed(completed, gate)`.
- `range_pos` is `range_position(completed)`.

- [ ] **Step 1: Write the failing tests**

Add a stub that returns a forming last bar:

```rust
struct FormingBarMarket {
    now: i64,
}

#[async_trait]
impl MarketApi for FormingBarMarket {
    async fn candles(
        &self,
        _symbol: &str,
        interval: &str,
        _limit: usize,
    ) -> Result<Vec<Candle>, ExchangeError> {
        let bar = if interval == "1h" { 3_600_000 } else { 900_000 };
        Ok((0..22)
            .map(|i| {
                let low = 100 + i;
                let volume = if i == 21 { 10_000 } else if i == 20 { 200 } else { 100 };
                Candle {
                    open_time: self.now - (21 - i) * bar,
                    open: Decimal::from(low),
                    high: Decimal::from(low + 1),
                    low: Decimal::from(low),
                    close: Decimal::from(low),
                    volume: Decimal::from(volume),
                    quote_volume: Decimal::ZERO,
                    taker_buy_quote_volume: Decimal::ZERO,
                }
            })
            .collect())
    }
    // instruments/funding/open_interest/ticker: copy StubMarket.
}
```

```rust
#[tokio::test]
async fn market_stats_exclude_the_forming_bar() {
    let memory = Memory::in_memory().unwrap();
    let ledger = Ledger::default();
    let marks = HashMap::new();
    let market = FormingBarMarket {
        now: chrono::Utc::now().timestamp_millis(),
    };
    let mut ctx = ctx(&memory, &market, &ledger, &marks);
    ctx.gate.volume_bars = 20;
    ctx.now_ms = market.now + 1;

    let out = call_named("market", json!({"coin": "BTCUSDT", "tf": "15m"}), &ctx)
        .await
        .unwrap();
    let bars = out.0["bars"].as_array().unwrap();
    assert_eq!(bars.len(), 22);
    assert_eq!(bars[20]["complete"], json!(true));
    assert_eq!(bars[21]["complete"], json!(false), "the bar opening at now is forming");
    assert!((out.0["stats"]["volume_ratio"].as_f64().unwrap() - 2.0).abs() < 1e-9);
    assert_eq!(out.0["stats"]["higher_lows"], json!(20));
    assert_eq!(out.0["stats"]["reclaim_confirmed"], json!(true));
    assert_eq!(out.0["stats"]["volume_ratio_required"], json!(1.5));
}

#[tokio::test]
async fn market_stats_for_1h_report_range_and_lower_lows() {
    let memory = Memory::in_memory().unwrap();
    let ledger = Ledger::default();
    let marks = HashMap::new();
    let market = FormingBarMarket {
        now: chrono::Utc::now().timestamp_millis(),
    };
    let mut ctx = ctx(&memory, &market, &ledger, &marks);
    ctx.gate.volume_bars = 20;
    ctx.now_ms = market.now + 1;

    let out = call_named("market", json!({"coin": "BTCUSDT", "tf": "1h"}), &ctx)
        .await
        .unwrap();

    assert!(out.0["stats"]["range_pos"].is_number(), "{}", out.0["stats"]);
    assert_eq!(out.0["stats"]["lower_lows"], json!(0));
    assert_eq!(out.0["stats"]["breakdown_confirmed"], json!(false));
    assert!(out.0["stats"].get("reclaim_confirmed").is_none());
}

#[tokio::test]
async fn market_stats_omit_the_ratio_on_a_short_series() {
    let memory = Memory::in_memory().unwrap();
    let ledger = Ledger::default();
    let marks = HashMap::new();
    let market = StubMarket;
    let mut ctx = ctx(&memory, &market, &ledger, &marks);
    ctx.gate.volume_bars = 20;
    ctx.now_ms = 10_000_000;

    let out = call_named("market", json!({"coin": "BTCUSDT", "tf": "15m", "n": 5}), &ctx)
        .await
        .unwrap();

    assert!(
        out.0["stats"]["volume_ratio"].is_null(),
        "five completed bars cannot describe a 20-bar baseline: {}",
        out.0["stats"]
    );
}

#[tokio::test]
async fn market_stats_are_null_without_a_gate_timeframe() {
    let memory = Memory::in_memory().unwrap();
    let ledger = Ledger::default();
    let marks = HashMap::new();
    let market = StubMarket;
    let ctx = ctx(&memory, &market, &ledger, &marks);

    let out = call_named("market", json!({"coin": "BTCUSDT", "tf": "7m"}), &ctx)
        .await
        .unwrap();

    assert!(out.0["stats"].is_null());
    assert!(out.0["bars"][0].get("complete").is_none());
}
```

Create the incident fixture and pin the real numbers:

```bash
mkdir -p tests/fixtures
curl -s "https://fapi.binance.com/fapi/v1/klines?symbol=SOLUSDT&interval=15m&limit=50&endTime=1794966403000" \
  > tests/fixtures/sol-2026-11-18-0146-15m.json
```

```rust
#[test]
fn market_on_the_incident_bars_reports_the_completed_ratio() {
    let raw: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/sol-2026-11-18-0146-15m.json")).unwrap();
    let bars = autobees::exchange::binance::parse::parse_klines(&raw).unwrap();
    let gate = GateParams { volume_bars: 20, volume_ratio: 1.5, require_range_reading: true };

    let payload = market_payload(
        "SOLUSDT", "15m", 50, &bars, 1_794_966_403_000, &gate,
    );

    let stats = &payload["stats"];
    assert!((stats["volume_ratio"].as_f64().unwrap() - 0.761).abs() < 0.001, "{stats}");
    assert_eq!(stats["higher_lows"], json!(0));
    assert_eq!(stats["reclaim_confirmed"], json!(false));
    assert_eq!(
        payload["bars"].as_array().unwrap().last().unwrap()["complete"],
        json!(false),
        "the 01:45 bar was still forming at 01:46:43"
    );
    assert_eq!(stats["last_completed_open_time"], json!(1_794_965_400_000i64));
}
```

Update `market_returns_candles` to the new shape:

```rust
assert_eq!(out.0["bars"].as_array().unwrap().len(), 10);
assert_eq!(out.0["tf"], "15m");
```

Import `market_payload`, `GateParams` and `MarketApi` in `tests/tools.rs`.

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cargo test --jobs 2 --test tools market_`
Expected: FAIL; the current tool returns an array.

- [ ] **Step 3: Implement `market_payload` and call it from the `Market` arm**

Serialize each candle with `serde_json::to_value`, then insert `complete` when
`interval_ms(tf)` is `Some`. Build `stats` as described above, using
`completed_bars_with`, `volume_ratio_with`, `higher_lows`, `ema`,
`reclaim_reading`, `range_position`, `lower_lows` and `breakdown_confirmed`.
The `Market` arm passes `ctx.now_ms`; the tool never calls `Utc::now()` for
these numbers. Archive the raw candles as today; the archive shape does not
change.

Update the tool description to: `"OHLCV candles for one perpetual, with completed-bar gate stats."`

- [ ] **Step 4: Run the tool tests**

Run: `cargo test --jobs 2 --test tools`
Expected: PASS, including the new tests and the updated `market_returns_candles`.

- [ ] **Step 5: Commit**

```bash
git add src/agent/tools.rs tests/tools.rs tests/fixtures/sol-2026-11-18-0146-15m.json
git commit -m "fix(tools): report completed-bar gate stats with the candles"
```

---

### Task 5: Name a failed 15m reclaim instead of omitting it

**Files:**
- Modify: `src/agent/loop.rs:600-618` (`structure_memos`)
- Test: `tests/loop.rs:4700-4770`

**Interfaces:**
- Consumes: `levels::reclaim_reading` from Task 2.
- Produces: a `structure-15m` memo on every outcome:
  - pass: `reclaim=1`, findings `15m reclaim: higher_lows=<n>, volume_ratio=<x.xx>`
  - measured fail: `reclaim=0`, findings `15m reclaim not confirmed: higher_lows=<n>, volume_ratio=<x.xx>, close_above_ema20=<bool>`
  - unreadable feed: `reclaim=0`, findings `15m structure unreadable: <err>`
  - numbers always include `reclaim`; a measured read also includes `higher_lows` and `volume_ratio`.

- [ ] **Step 1: Write the failing tests**

```rust
#[tokio::test]
async fn a_failed_15m_reclaim_is_named_not_omitted() {
    let captured = Arc::new(Mutex::new(Vec::new()));
    let queen = QueenLoop::new(
        Arc::new(Memory::in_memory().unwrap()),
        Arc::new(NoopExec),
        Box::new(CaptureMemosMaker { memos: captured.clone() }),
        LoopConfig {
            agent_enabled: true,
            watchlist: vec!["BTCUSDT".into()],
            ..LoopConfig::default()
        },
    )
    .with_market(Arc::new(StructureMarket {
        lower_lows: false,
        reclaim: false,
        breakdown: false,
        fail_15m: false,
    }));

    let _ = queen.cycle(&StubVenue, Decimal::from(1_000)).await;
    let memos = captured.lock().unwrap();
    let memo = memos
        .iter()
        .find(|m| m.coin == "BTCUSDT" && m.name == "structure-15m")
        .expect("a failed reclaim must still be reported");
    assert_eq!(memo.numbers["reclaim"], 0.0);
    assert!(memo.findings.contains("higher_lows="), "{}", memo.findings);
    assert!(
        !autobees::agent::sizing::evidence_report("BTCUSDT", &memos)
            .long_votes
            .contains(&"structure-15m"),
        "a zero reclaim must not vote"
    );
}

#[tokio::test]
async fn an_unreadable_15m_feed_is_named_not_scored_zero() {
    let captured = Arc::new(Mutex::new(Vec::new()));
    let queen = QueenLoop::new(
        Arc::new(Memory::in_memory().unwrap()),
        Arc::new(NoopExec),
        Box::new(CaptureMemosMaker { memos: captured.clone() }),
        LoopConfig {
            agent_enabled: true,
            watchlist: vec!["BTCUSDT".into()],
            ..LoopConfig::default()
        },
    )
    .with_market(Arc::new(StructureMarket {
        lower_lows: false,
        reclaim: true,
        breakdown: false,
        fail_15m: true,
    }));

    let _ = queen.cycle(&StubVenue, Decimal::from(1_000)).await;
    let memos = captured.lock().unwrap();
    let memo = memos
        .iter()
        .find(|m| m.coin == "BTCUSDT" && m.name == "structure-15m")
        .expect("an unreadable feed must still be reported");
    assert_eq!(memo.numbers["reclaim"], 0.0);
    assert!(memo.findings.contains("unreadable"), "{}", memo.findings);
}
```

Add `fail_15m: bool` to `StructureMarket` and update its six existing
literals with `fail_15m: false`. In `candles`, when `fail_15m` and
`interval == "15m"`, return
`Err(ExchangeError::Other("15m feed down".into()))`.

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cargo test --jobs 2 --test loop a_failed_15m_reclaim_is_named_not_omitted an_unreadable_15m_feed_is_named_not_scored_zero`
Expected: the first fails with "a failed reclaim must still be reported"; the second fails the same way (the fetch error is swallowed today).

- [ ] **Step 3: Implement in `structure_memos`**

Replace the `if levels::reclaim_confirmed(...) { ... }` block with one
`reclaim_reading` call and an unconditional memo push. Use the findings and
numbers above. Replace the 15m fetch's `.unwrap_or_default()` with a match
that pushes the `unreadable` memo and `continue`s on `Err`. Keep the 1h
lower-low `continue` before this block: a coin making lower lows still gets
only the veto memo.

- [ ] **Step 4: Run the gate tests**

Run: `cargo test --jobs 2 --test loop the_queen_prompt_sees_the_15m_reclaim a_failed_15m_reclaim_is_named_not_omitted an_unreadable_15m_feed_is_named_not_scored_zero a_1h_lower_low_run_adds_the_veto_memo_instead`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add src/agent/loop.rs tests/loop.rs
git commit -m "fix(loop): report a failed 15m reclaim by name"
```

---

### Task 6: Persist the coin on worker memos

**Files:**
- Modify: `src/agent/memory.rs:206-213` (`WorkerRecord`), `:913-930` (`record_worker`), `:1074-1102` (`recent_memos`)
- Modify: `src/db.rs:76-86` (schema) and the migration block near `:186`
- Modify: `src/agent/workers.rs:496-510`
- Test: `tests/memory.rs`, `src/db.rs` tests

**Interfaces:**
- `WorkerRecord` gains `pub coin: String`.
- `recent_memos` returns memos with `coin` populated.
- Schema: `queen_workers.coin TEXT NOT NULL DEFAULT ''`.

- [ ] **Step 1: Write the failing tests**

In `tests/memory.rs`, update `recent_memos_returns_latest` to set
`coin: "SOLUSDT".into()` and `coin: "ETHUSDT".into()` and add:

```rust
assert_eq!(memos[0].coin, "ETHUSDT", "the newest memo keeps its coin");
```

In `src/db.rs` tests, add:

```rust
#[test]
fn an_old_workers_table_gains_a_coin_column() {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(
        "CREATE TABLE queen_workers (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            mode TEXT NOT NULL DEFAULT 'paper',
            name TEXT NOT NULL,
            question TEXT NOT NULL,
            tokens INTEGER NOT NULL DEFAULT 0,
            cost TEXT NOT NULL DEFAULT '0',
            outcome TEXT NOT NULL DEFAULT '',
            memo_id INTEGER,
            created INTEGER NOT NULL
        );
        INSERT INTO queen_workers (name, question, created)
        VALUES ('flow', 'q', 1);",
    )
    .unwrap();

    create_schema(&conn).unwrap();

    assert!(column_exists(&conn, "queen_workers", "coin").unwrap());
    let coin: String = conn
        .query_row("SELECT coin FROM queen_workers WHERE name = 'flow'", [], |r| r.get(0))
        .unwrap();
    assert_eq!(coin, "");
}
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cargo test --jobs 2 --test memory recent_memos_returns_latest`
Expected: FAIL to compile, `WorkerRecord` has no `coin`.

Run: `cargo test --jobs 2 --lib db::tests::an_old_workers_table_gains_a_coin_column`
Expected: FAIL, no `coin` column.

- [ ] **Step 3: Implement**

- Add `coin TEXT NOT NULL DEFAULT ''` to the `queen_workers` `CREATE TABLE`.
- Add `add_column_if_missing(conn, "queen_workers", "coin", "TEXT NOT NULL DEFAULT ''")?;` beside the other additive migrations.
- Add `coin: String` to `WorkerRecord`; insert it in `record_worker`.
- In `recent_memos`, select `w.coin` and map it into the memo.
- In `workers.rs`, pass `coin: spec.coin.clone()`.
- Add `coin: String::new()` (or the test's coin) to every `WorkerRecord` literal the compiler names (`src/agent/memory.rs`, `src/agent/runtime.rs`, `src/agent/workers.rs`, `tests/memory.rs`).

- [ ] **Step 4: Run the memory and db tests**

Run: `cargo test --jobs 2 --test memory`
Run: `cargo test --jobs 2 --lib db::tests`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add src/agent/memory.rs src/db.rs src/agent/workers.rs tests/memory.rs
git commit -m "fix(memory): keep the coin on injected worker memos"
```

---

### Task 7: Stop asking the price-structure worker for `range_pos_1h`

**Files:**
- Modify: `src/agent/channels.rs:32-46`
- Test: `tests/channels.rs`

**Interfaces:**
- The price-structure question still asks the worker to use `range_position`
  when judging `setup`; it no longer asks it to report `range_pos_1h`.
- The metrics example becomes `{"trend":1,"setup":1}`.

- [ ] **Step 1: Write the failing test**

```rust
#[test]
fn the_price_structure_channel_does_not_report_range_pos_1h() {
    let spec = spec_for(Channel::PriceStructure, "BTCUSDT");
    assert!(!spec.question.contains("range_pos_1h"), "{}", spec.question);
    assert!(
        spec.question.contains("range_position"),
        "the setup judgment still uses the range: {}",
        spec.question
    );
}
```

- [ ] **Step 2: Run the test to verify it fails**

Run: `cargo test --jobs 2 --test channels the_price_structure_channel_does_not_report_range_pos_1h`
Expected: FAIL; the question contains `range_pos_1h`.

- [ ] **Step 3: Implement**

Change the example metrics to `{"trend":1,"setup":1}` and drop the
`range_pos_1h:` clause. Keep the sentence that derives `setup` from `rsi14`
and `range_position`.

- [ ] **Step 4: Run the channel tests**

Run: `cargo test --jobs 2 --test channels`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add src/agent/channels.rs tests/channels.rs
git commit -m "fix(channels): let the code own range_pos_1h"
```

---

### Task 8: Point the Queen at the stats block and verify the whole suite

**Files:**
- Modify: `src/agent/runtime.rs` (CORE RULES, item 1)
- Test: `tests/prompt.rs`

**Interfaces:**
- Consumes: the `stats` block from Task 4.
- Produces: no code interface; prompt copy only.

- [ ] **Step 1: Write the failing test**

```rust
#[test]
fn the_prompt_sends_the_queen_to_the_completed_bar_stats() {
    let p = system_prompt(false);
    assert!(p.contains("stats"), "{p}");
    assert!(p.contains("do not compute"), "{p}");
}
```

- [ ] **Step 2: Run the test to verify it fails**

Run: `cargo test --jobs 2 --test prompt the_prompt_sends_the_queen_to_the_completed_bar_stats`
Expected: FAIL.

- [ ] **Step 3: Implement**

In CORE RULES item 1, after "never invent an edge", add:

> When you read candles, the `market` tool's `stats` block is the code's
> completed-bar reading. Use those numbers; do not compute a volume ratio or
> a reclaim from the raw bars.

- [ ] **Step 4: Run the full suite**

Run: `cargo test --jobs 2`
Expected: PASS.

- [ ] **Step 5: Replay the incident**

Run:

```bash
cargo test --jobs 2 --test tools market_on_the_incident_bars_reports_the_completed_ratio -- --nocapture
```

Expected: PASS with `volume_ratio ≈ 0.761`, `higher_lows = 0`,
`reclaim_confirmed = false`, and the last bar `complete = false`.

- [ ] **Step 6: Commit**

```bash
git add src/agent/runtime.rs tests/prompt.rs
git commit -m "docs(prompt): read the gate numbers from the market stats"
```

---

## Self-review notes

- Spec coverage: D1 (Tasks 1, 3, 4, 8), D2 (Tasks 2, 5), D3 (Task 6), D4
  (Task 7). D5 is a separate plan.
- No task changes `VOLUME_RATIO` or any gate threshold.
- The fixture test pins the incident numbers without needing the live venue
  at test time.
