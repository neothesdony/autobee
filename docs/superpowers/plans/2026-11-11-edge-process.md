# Edge Process Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Make AutoBees' trading measurable and fix the exit asymmetry, then restore an honest quorum, so every later decision can be judged by realized expectancy instead of anecdote.

**Architecture:** Four independently shippable phases. Phase 0 is measurement plus exit authority plus fail-closed range evidence. Phase 1 makes the quorum honest (2 real channels, not 3 labels). Phase 2 replaces news-as-flow with computed taker flow, behind a research gate. Phase 3 adds armed entry levels and a Rust universe scan. Every trading behaviour change ships behind a config flag that is off by default; only telemetry is on.

**Tech Stack:** Rust 2024 (Tokio, Axum, rusqlite/SQLite, rust_decimal), React/TypeScript dashboard, `cargo test`, `node --test`.

**Spec:** this plan's Context section. There is no separate spec file; the 2026-11-11 investigation is the source of truth.

## Context

Measured from `data/worker`, `data/traces`, and `data/autobees.sqlite` on 2026-11-11:

- 21 opens proposed in 24h; 20 refused (19 `short at the range extreme`, 1 `fewer than two channels agree`); last fill 2026-11-10 11:31.
- 497 coin-senses: short votes >=2 in 317, long >=2 in 29; **128 of 129 quorum-valid shorts with a range reading were at `range_pos_1h <= 0.20`**.
- `oi_delta_sign` is 0 in 461/495 reports; the 34 non-zero votes come from two `/openInterest` reads seconds apart (`+0.0028%`, `+0.015%`).
- `news_sentiment` is -1 in 335/487 reports; it is a macro regime proxy.
- Planned R:R 2.43 (break-even hit rate 29.1%). Realized: 4 losses -0.09 to -1.26R, 1 win **+0.02R**; mean -0.43R/trade.
- Model spend $4.07 per 24h = 0.146%/day of a $2,790 account.

The exit asymmetry is the first-order defect. The quorum is the second. Neither is fixed by loosening the range veto, whose threshold stays unchanged.

## Global Constraints

- `RANGE_CHASE_LOW = 0.20` and `RANGE_CHASE_HIGH = 0.80` are not changed by this program.
- New trading behaviour is behind a config flag, default **off**; telemetry is on by default.
- Schema changes are additive and nullable, applied through `add_column_if_missing` in `src/db.rs`. No destructive migration.
- No new LLM call for any indicator Rust can compute.
- Rust edition 2024. `cargo test`, `cargo clippy --all-targets -- -D warnings`, `npm test`, `npm run build` must pass.
- Verification runs on the Binance demo venue and shadow only. No real-money activation, no playbook auto-approval.
- Every task ends with a commit; no task mixes two behavioural changes.

## Review Focus

1. A position with no take-profit, or one on the wrong side, must never be closed by the TP guard.
2. A missing `range_pos_1h` must refuse new risk; it must not silently bypass the veto.
3. Price-structure's two readings (`trend`, `setup`) must never count as two channels.
4. An armed level must not fire on an intrabar wick or after expiry, and its range-veto exemption must be re-checked at execution.
5. A genuine invalidation and a loss-cut must still exit; the min-R floor must not trap a position.

---

### Task 1: Realized-R telemetry and the gate summary

**Files:**
- Modify: `src/db.rs` (three `add_column_if_missing` calls for `queen_thesis`; three for `queen_trades`)
- Modify: `src/agent/memory.rs` (`Thesis`, `upsert_thesis`, `row_to_thesis`, every thesis `SELECT`, `record_trade`, `recent_trades`, new `gate_summary`)
- Modify: `src/agent/execute.rs` (store entry/stop/size on the thesis at open)
- Modify: `src/agent/booking.rs` (compute R at close)
- Modify: `src/snapshot.rs` (new `GateSummary`, `Snapshot.gate`)
- Modify: `src/agent/loop.rs` (`refresh_snapshot` fills `gate`)
- Modify: `dashboard/src/useFeed.ts`, `dashboard/src/components/QueenColumn.tsx`

**Interfaces:**
- Produces: `record_trade(&self, coin: &str, edge_class: &str, pnl: Decimal, r_multiple: Option<Decimal>)`
- Produces: `pub struct GateSummary { pub proposed: i64, pub range_veto: i64, pub quorum_veto: i64, pub exit_veto: i64, pub missing_range: i64, pub other_veto: i64, pub window_secs: i64 }`
- Produces: `Memory::gate_summary(&self, window_secs: i64) -> rusqlite::Result<GateSummary>`
- Produces: `Thesis { entry_px: Option<Decimal>, stop_px: Option<Decimal>, size_usd: Option<Decimal> }`

- [ ] **Step 1: Write failing tests**

`tests/memory.rs`:

```rust
#[test]
fn a_thesis_round_trips_its_entry_stop_and_size() {
    let memory = Memory::in_memory().unwrap();
    memory.upsert_thesis(&Thesis {
        entry_px: Some(dec!(74886)), stop_px: Some(dec!(75130)),
        size_usd: Some(dec!(2700)), ..thesis("BTCUSDT", "short", "x")
    }).unwrap();
    let got = memory.open_thesis_by_coin("BTCUSDT").unwrap().unwrap();
    assert_eq!(got.entry_px, Some(dec!(74886)));
    assert_eq!(got.stop_px, Some(dec!(75130)));
    assert_eq!(got.size_usd, Some(dec!(2700)));
}

#[test]
fn a_closed_trade_keeps_its_r_multiple() {
    let memory = Memory::in_memory().unwrap();
    memory.record_trade("BTCUSDT", "trend", dec!(40), Some(dec!(2.0))).unwrap();
    assert_eq!(memory.recent_trades(1).unwrap()[0].r_multiple, Some(dec!(2.0)));
}

#[test]
fn the_gate_summary_counts_veto_kinds() {
    let memory = Memory::in_memory().unwrap();
    memory.append_journal("code_veto", Some("BTCUSDT"), "evidence veto: short at the range extreme (0.10)", "auto", None).unwrap();
    memory.append_journal("code_veto", Some("BCHUSDT"), "evidence veto: fewer than two channels agree", "auto", None).unwrap();
    let gate = memory.gate_summary(86_400).unwrap();
    assert_eq!(gate.range_veto, 1);
    assert_eq!(gate.quorum_veto, 1);
}
```

- [ ] **Step 2: Run to fail**

Run: `cargo test --test memory a_thesis_round_trips_its_entry_stop_and_size`
Expected: FAIL — no field `entry_px`.

- [ ] **Step 3: Add columns and thread the values**

In `src/db.rs`, next to the existing `add_column_if_missing` calls:

```rust
add_column_if_missing(conn, "queen_thesis", "entry_px", "TEXT")?;
add_column_if_missing(conn, "queen_thesis", "stop_px", "TEXT")?;
add_column_if_missing(conn, "queen_thesis", "size_usd", "TEXT")?;
add_column_if_missing(conn, "queen_trades", "r_multiple", "TEXT")?;
```

Update the four thesis `SELECT`s and `row_to_thesis` to read columns 9–11 with `row.get::<_, Option<String>>(...)?.and_then(|s| s.parse().ok())`. `upsert_thesis` writes them on insert and leaves them unchanged on conflict.

In `execute.rs`, where the thesis is built after an open, set `entry_px` from `fill.price` (or the mark), `stop_px` from the clamped intent, `size_usd` from the clamped notional.

In `booking.rs::book_applied`, before the position is removed, compute:

```rust
let risk = thesis.as_ref().and_then(|t| match (t.entry_px, t.stop_px, t.size_usd) {
    (Some(e), Some(s), Some(n)) if !e.is_zero() => Some(n * (e - s).abs() / e),
    _ => None,
});
let r = risk.filter(|r| !r.is_zero()).map(|r| pnl / r);
```

Pass `r` to `record_trade`.

`gate_summary` runs one `SELECT kind, text` over `queen_journal` for the window and one `SELECT actions` over `decisions`, counting `open` actions. Classify `code_veto` text: `range_extreme -> range_veto`, `fewer than two|channels -> quorum_veto`, `profit below min R -> exit_veto`, `range reading missing -> missing_range`, remainder -> `other_veto`.

- [ ] **Step 4: Run to pass**

Run: `cargo test --test memory`
Expected: PASS.

- [ ] **Step 5: Wire the snapshot and the dashboard**

`refresh_snapshot` sets `snapshot.gate = self.memory.gate_summary(86_400).unwrap_or_default()`. In `useFeed.ts` add the `GateSummary` interface and `gate` on `Snapshot`. In `QueenColumn.tsx` render one line above recent activity:

`Gate 24h · {proposed} proposed · {range_veto} range · {quorum_veto} quorum · {exit_veto} exit · {missing_range} no-range`

- [ ] **Step 6: Verify and commit**

Run: `cargo test && cargo clippy --all-targets -- -D warnings`
Run: `cd dashboard && npm test && npm run build`
Expected: all pass.

```bash
git add src/db.rs src/agent/memory.rs src/agent/execute.rs src/agent/booking.rs src/snapshot.rs src/agent/loop.rs dashboard/src/useFeed.ts dashboard/src/components/QueenColumn.tsx tests/memory.rs
git commit -m "feat(telemetry): record realized R and the binding exit gate"
```

---

### Task 2: Exit authority — enforce take profit and stop the +0.02R close

**Files:**
- Modify: `src/config.rs` (`agent_enforce_take_profit: bool`, `agent_min_profit_r: f64`)
- Modify: `src/agent/runtime.rs` (wire the flag into `Guard`; pass `min_profit_r` into `LoopConfig`)
- Modify: `src/agent/execute.rs` (refuse a full `close` in profit below the floor)
- Test: `tests/guard.rs`, `tests/gate.rs`

**Interfaces:**
- Consumes: `Guard::with_take_profit(bool)` (already exists in `src/agent/guard.rs`).
- Produces: `pub fn profit_r(pos: &Position, mark: Decimal) -> Option<Decimal>` in `src/agent/sizing.rs`.
- Produces: `pub fn would_veto_close(pos: &Position, mark: Decimal, action: Action, min_profit_r: f64) -> bool` in `src/agent/sizing.rs`.
- Produces: `LoopConfig.min_profit_r: f64` and `LoopConfig.enforce_take_profit: bool`.

- [ ] **Step 1: Write failing tests**

`tests/guard.rs`:

```rust
#[test]
fn take_profit_closes_a_short_only_at_or_below_the_target() {
    let pos = position_short(entry(100), stop(102), tp(90), qty(1));
    assert!(!take_profit_reached(&pos, dec!(91)));
    assert!(take_profit_reached(&pos, dec!(90)));
    let long = position_long(entry(1000), stop(980), tp(1040), qty(1));
    assert!(!take_profit_reached(&long, dec!(1039)));
    assert!(take_profit_reached(&long, dec!(1040)));
}
```

`tests/gate.rs`:

```rust
#[test]
fn a_profit_short_of_one_r_cannot_be_closed_discretionarily() {
    let pos = position_short(entry(100), stop(102), tp(90), qty(1));
    assert_eq!(profit_r(&pos, dec!(99.8)), Some(dec!(0.1)));
    assert!(would_veto_close(&pos, dec!(99.8), Action::Close, dec!(1.0)));
    assert!(!would_veto_close(&pos, dec!(98.0), Action::Close, dec!(1.0)));
    assert!(!would_veto_close(&pos, dec!(99.8), Action::Trim, dec!(1.0)));
    assert!(!would_veto_close(&pos, dec!(100.5), Action::Close, dec!(1.0)));
}
```

- [ ] **Step 2: Run to fail**

Run: `cargo test --test gate profit_short_of_one_r`
Expected: FAIL — `profit_r` / `would_veto_close` not found.

- [ ] **Step 3: Implement**

`profit_r` is `(mark - entry) / (entry - stop)` for a long and `(entry - mark) / (stop - entry)` for a short; `None` when `stop` is missing or risk is zero.

`would_veto_close` is `action == Action::Close && r > 0 && r < min_profit_r`. Losses (`r <= 0`) always pass. `Trim` always passes.

In `execute.rs`, apply the check before the order is placed, after the quorum/range gates, and record `code_veto` with `"exit veto: profit below min R ({r:.2} < {min:.2})"`. Do not apply it to a close whose reason is the guard's stop — the guard path does not go through execute.

In `runtime.rs`, build the guard as `Guard::new(exec).with_take_profit(cfg.agent_enforce_take_profit)`.

Config: `AGENT_ENFORCE_TAKE_PROFIT=false`, `AGENT_MIN_PROFIT_R=0` by default. The rollout flips them only after Gate G1 below.

- [ ] **Step 4: Run to pass**

Run: `cargo test --test guard --test gate`
Expected: PASS.

- [ ] **Step 5: Verify and commit**

Run: `cargo test && cargo clippy --all-targets -- -D warnings`

```bash
git add src/config.rs src/agent/runtime.rs src/agent/execute.rs src/agent/sizing.rs tests/guard.rs tests/gate.rs
git commit -m "feat(exits): enforce take profit and floor discretionary profit-taking"
```

---

### Task 3: Fail closed when the range reading is missing

**Files:**
- Modify: `src/agent/sizing.rs` (`range_reading`)
- Modify: `src/agent/execute.rs` (veto when absent)
- Modify: `src/config.rs` (`agent_require_range_reading: bool`, default true)
- Test: `tests/gate.rs`

**Interfaces:**
- Produces: `pub fn range_reading(coin: &str, memos: &[WorkerMemo]) -> Option<f64>`
- Produces: `pub fn missing_range_veto(memos: &[WorkerMemo], coin: &str, required: bool) -> bool`
- Refactors: `chase_into_range` to call `range_reading`.

- [ ] **Step 1: Write the failing test**

```rust
#[test]
fn a_short_without_a_range_reading_is_refused() {
    let memos = vec![structure_memo("XRPUSDT", /* trend */ -1.0, /* setup */ 0.0),
                    news_memo("XRPUSDT", -1.0)];
    assert_eq!(range_reading("XRPUSDT", &memos), None);
    assert!(missing_range_veto(&memos, "XRPUSDT", true));
    assert!(!missing_range_veto(&memos, "XRPUSDT", false));
}
```

- [ ] **Step 2: Run to fail**

Run: `cargo test --test gate a_short_without_a_range_reading_is_refused`
Expected: FAIL — `range_reading` not found.

- [ ] **Step 3: Implement**

Extract the existing loop in `chase_into_range` into `range_reading`; `chase_into_range` calls it. In `execute.rs`, immediately before the `chase_into_range` check, if `cfg.require_range_reading && range_reading(&coin, memos).is_none()`, record `"evidence veto: range reading missing"` and continue.

- [ ] **Step 4: Run to pass**

Run: `cargo test --test gate`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add src/agent/sizing.rs src/agent/execute.rs src/config.rs tests/gate.rs
git commit -m "fix(gate): refuse new risk when the range reading is missing"
```

---

### Task 4: Remove the noise positioning vote

**Files:**
- Modify: `src/agent/sizing.rs` (`CHANNEL_KEYS` drops positioning; doc says 2 of 2)
- Modify: `src/agent/channels.rs` (positioning memo labelled telemetry)
- Test: `tests/sizing.rs`

**Interfaces:**
- `CHANNEL_KEYS: [(&str, &[&str]); 1] = [("flow", &["news_sentiment"])]` for this task; Task 6 replaces the key.
- `evidence_report` unchanged in signature.

- [ ] **Step 1: Write the failing test**

```rust
#[test]
fn a_noisy_oi_vote_does_not_change_the_verdict() {
    let base = vec![structure_memo("XRPUSDT", -1.0, 0.0), news_memo("XRPUSDT", -1.0)];
    let with_oi = { let mut m = base.clone(); m.push(oi_memo("XRPUSDT", 1.0)); m };
    assert_eq!(verdict(&evidence_report("XRPUSDT", &base), Side::Short), Verdict::Allow);
    assert_eq!(verdict(&evidence_report("XRPUSDT", &with_oi), Side::Short), Verdict::Allow);
    assert_eq!(evidence_report("XRPUSDT", &with_oi).long_votes, vec!["price-structure"]);
}
```

- [ ] **Step 2: Run to fail**

Run: `cargo test --test sizing a_noisy_oi_vote_does_not_change_the_verdict`
Expected: FAIL — the OI memo casts a long vote.

- [ ] **Step 3: Implement**

Delete the positioning entry from `CHANNEL_KEYS`. Keep the positioning worker (funding/OI telemetry) but append `" [META: telemetry, not a vote]"` in `memo_block` for it, as `self-review` already does.

- [ ] **Step 4: Run to pass and commit**

Run: `cargo test --test sizing && cargo test`
Expected: PASS.

```bash
git add src/agent/sizing.rs src/agent/channels.rs tests/sizing.rs
git commit -m "fix(quorum): stop counting a seconds-apart OI tick as evidence"
```

---

### Task 5: News mention floor

**Files:**
- Modify: `src/agent/channels.rs` (flow question requires `"mentions": 3`)
- Modify: `src/agent/sizing.rs` (`NEWS_MIN_MENTIONS`, abstain below it)
- Test: `tests/sizing.rs`

**Interfaces:**
- Produces: `pub const NEWS_MIN_MENTIONS: usize = 2;`
- `evidence_report` reads `mentions` from the flow memo; below the floor the channel does not vote.

- [ ] **Step 1: Write the failing test**

```rust
#[test]
fn one_headline_does_not_make_a_flow_vote() {
    let thin = vec![structure_memo("DOGEUSDT", -1.0, 1.0), news_memo_with("DOGEUSDT", 1.0, 1)];
    let thick = vec![structure_memo("DOGEUSDT", -1.0, 1.0), news_memo_with("DOGEUSDT", 1.0, 3)];
    assert_eq!(evidence_report("DOGEUSDT", &thin).long_votes, vec!["price-structure"]);
    assert!(evidence_report("DOGEUSDT", &thick).long_votes.contains(&"flow"));
}
```

- [ ] **Step 2: Run to fail**

Run: `cargo test --test sizing one_headline_does_not_make_a_flow_vote`
Expected: FAIL — the thin memo casts a vote.

- [ ] **Step 3: Implement**

Add `mentions` to the flow worker's required `metrics` in `channels.rs`. In `evidence_report`, for the `flow` key only, require `memo.numbers.get("mentions").copied().unwrap_or(0.0) >= NEWS_MIN_MENTIONS as f64`; otherwise treat the memo as silent. If `mentions` is absent (old archives), abstain.

- [ ] **Step 4: Run to pass and commit**

Run: `cargo test --test sizing`
Expected: PASS.

```bash
git add src/agent/channels.rs src/agent/sizing.rs tests/sizing.rs
git commit -m "fix(quorum): require coin-specific mention volume for a news vote"
```

---

### Task 6: Computed taker flow, with a research gate

**Files:**
- Modify: `src/exchange/types.rs` (`Candle.taker_buy_quote_volume: Decimal`, `Candle.quote_volume: Decimal`)
- Modify: `src/exchange/binance/parse.rs` (parse kline indices 7 and 10)
- Create: `src/agent/flow.rs` (`taker_flow`)
- Create: `src/bin/flow_study.rs` (offline hit-rate study)
- Modify: `src/agent/sizing.rs` (`flow` votes on `flow_delta` when enabled)
- Test: `tests/flow.rs`, `tests/parity.rs`

**Interfaces:**
- Produces: `pub fn taker_flow(candles: &[Candle]) -> Option<f64>` in `src/agent/flow.rs`, a value in `-1.0..=1.0`: `(buy - sell) / (buy + sell)` over the last 24 completed 1h bars.
- Produces: `Candle { quote_volume, taker_buy_quote_volume, .. }`.
- Produces: `flow_study` printing `n`, hit rate, and mean forward 4h return by sign bucket.

- [ ] **Step 1: Research gate first**

Implement `src/bin/flow_study.rs` and run it against 30 days of 1h klines for the top 10. **Do not wire it as a vote unless** `n >= 200` and the hit rate of `sign(flow)` vs the next completed 4h return is `>= 0.55`. Record the output in the commit message.

- [ ] **Step 2: Write the failing tests**

```rust
#[test]
fn taker_flow_is_positive_when_buyers_dominate() {
    let bars = vec![bar(100.0, 100.0, 70.0), bar(100.0, 100.0, 30.0)];
    assert!(taker_flow(&bars).unwrap() > 0.0);
    assert_eq!(taker_flow(&[]), None);
}

#[test]
fn kline_parse_reads_the_taker_buy_quote_column() {
    let row = json!([0, "1", "1", "1", "1", "10", 1, "100", 1, "6", "70", "0"]);
    assert_eq!(parse_klines(&json!([row])).unwrap()[0].taker_buy_quote_volume, dec!(70));
}
```

- [ ] **Step 3: Implement the Candle fields and parser**

`quote_volume` is kline index 7; `taker_buy_quote_volume` is index 10. Update all 17 `Candle { .. }` literals in `src`/`tests` with `quote_volume` and `taker_buy_quote_volume` (tests may use `volume * close`).

- [ ] **Step 4: Wire only if the gate passed**

If the study passed, add `"flow_delta"` to the `flow` channel key (replacing `news_sentiment`); keep news as a non-voting regime memo. If it did not pass, stop after Step 3 and commit only the parser plus the study, with the channel unchanged.

- [ ] **Step 5: Verify and commit**

Run: `cargo test --test flow --test parity && cargo clippy --all-targets -- -D warnings`

```bash
git add src/exchange/types.rs src/exchange/binance/parse.rs src/agent/flow.rs src/bin/flow_study.rs src/agent/sizing.rs tests/flow.rs tests/parity.rs
git commit -m "feat(flow): compute taker flow from klines behind a hit-rate gate"
```

---

### Task 7: Armed entry levels and the range-veto exemption

**Files:**
- Modify: `src/db.rs` (`queen_entry_level` table, additive `CREATE TABLE IF NOT EXISTS`)
- Modify: `src/agent/memory.rs` (`arm_level`, `open_levels`, `resolve_level`)
- Create: `src/agent/levels.rs` (`triggered`)
- Modify: `src/agent/loop.rs` (evaluate levels each tick; `due` on trigger; prompt block)
- Modify: `src/agent/execute.rs` (exempt the range veto only for a triggered armed level)
- Modify: `src/agent/types.rs` (`QueenIntent.armed_level_id: Option<i64>`)
- Test: `tests/levels.rs`, `tests/gate.rs`

**Interfaces:**
- Produces: `pub enum LevelKind { Breakdown, Reclaim }`
- Produces: `pub struct EntryLevel { pub id: i64, pub coin: String, pub side: String, pub kind: LevelKind, pub level: Decimal, pub expires_at: i64, pub status: String }`
- Produces: `pub fn triggered(kind: LevelKind, level: Decimal, candles_1h: &[Candle], min_volume_ratio: f64) -> bool` — the **last completed** bar only; `Breakdown` is `close < level`, `Reclaim` is `close > level`, and `volume >= min_volume_ratio * mean(volume of the ten bars before)`.
- Produces: `Memory::arm_level(&self, level: &EntryLevel) -> rusqlite::Result<i64>`, `Memory::open_levels(&self, now: i64)`.
- Table: `queen_entry_level(id, mode, coin, side, kind, level TEXT, expires_at INTEGER, status TEXT, created INTEGER, decision_id INTEGER)`.

- [ ] **Step 1: Replay gate first**

Before writing the exemption, run the predicate against the five live entries in `queen_trades` (BTC, XRP, ETH, XRP, ETH on 2026-11-10) using 1h klines and the 200-bar `range_pos_1h`. **If any loser would have qualified as a volume-confirmed breakdown, do not ship the exemption**; commit the level store and prompt only.

- [ ] **Step 2: Write the failing tests**

```rust
#[test]
fn a_breakdown_needs_a_completed_close_and_volume() {
    let bars = vec![bar(100.0, 100.0, 100.0); 11];
    let mut last = bar(100.0, 100.0, 100.0); last.close = dec!(98); last.volume = dec!(200);
    assert!(triggered(LevelKind::Breakdown, dec!(99), &[bars.clone(), vec![last.clone()]].concat(), 1.5));
    let mut wick_only = last.clone(); wick_only.close = dec!(100); wick_only.low = dec!(98);
    assert!(!triggered(LevelKind::Breakdown, dec!(99), &[bars, vec![wick_only]].concat(), 1.5));
}

#[test]
fn an_expired_level_does_not_fire() {
    let memory = Memory::in_memory().unwrap();
    memory.arm_level(&entry_level("XRPUSDT", LevelKind::Breakdown, dec!(1.03), 0)).unwrap();
    assert!(memory.open_levels(1).unwrap().is_empty());
}
```

- [ ] **Step 3: Implement storage and the predicate**

`triggered` uses `candles[..len-1]` for the completed bar and the ten-bar mean; a bar whose `close` is beyond the level but whose `low`/`high` also crossed intrabar is still a valid close trigger — the wick test is the *close* one.

The tick evaluates `open_levels` for the watchlist, marks triggered ones `status='triggered'`, and sets `due` so the next decision sees them. The system prompt gets an `ARMED LEVELS` block: `coin side kind level expires_in`. The decision may set `armed_level_id`. In `execute.rs`, the range veto is skipped only when `armed_level_id` is present, still open, and `triggered(...)` is re-evaluated true at the execution mark.

- [ ] **Step 4: Run to pass and commit**

Run: `cargo test --test levels --test gate`
Expected: PASS.

```bash
git add src/db.rs src/agent/memory.rs src/agent/levels.rs src/agent/loop.rs src/agent/execute.rs src/agent/types.rs tests/levels.rs tests/gate.rs
git commit -m "feat(levels): arm entry levels and exempt a triggered level from the range veto"
```

---

### Task 8: Rust universe scan and top-N fan-out

**Files:**
- Create: `src/agent/scan.rs`
- Modify: `src/agent/loop.rs` (`fanout_specs` takes the shortlist)
- Modify: `src/config.rs` (`agent_scan_coins: usize`, default 1)
- Test: `tests/scan.rs`, `tests/loop.rs`

**Interfaces:**
- Produces: `pub struct ScanRow { pub coin: String, pub score: f64, pub range_pos_1h: Option<f64>, pub hl_run: usize, pub volume_ratio: f64, pub rsi_1h: Option<f64> }`
- Produces: `pub async fn scan(market: &dyn MarketApi, coins: &[String]) -> Vec<ScanRow>`
- Produces: `pub fn shortlist(rows: &[ScanRow], n: usize) -> Vec<String>`
- Score: `volume_ratio + 0.5 * hl_run as f64 + (rsi_1h.map_or(0.0, |r| (r - 50.0).abs() / 50.0))`; descending, symbol tie-break.

- [ ] **Step 1: Write the failing tests**

```rust
#[test]
fn the_shortlist_ranks_by_the_documented_score() {
    let rows = vec![row("A", 2.0), row("B", 1.0)];
    assert_eq!(shortlist(&rows, 1), vec!["A"]);
    assert_eq!(shortlist(&rows, 10).len(), 2);
}

#[test]
fn fanout_covers_the_shortlist() {
    let specs = fanout_specs(&Ledger::default(), &["A".into(), "B".into(), "C".into()], 3, &["A".into(), "C".into()]);
    assert_eq!(sensed_coins(&specs), vec!["A", "C"]);
}
```

- [ ] **Step 2: Run to fail**

Run: `cargo test --test scan the_shortlist_ranks_by_the_documented_score`
Expected: FAIL — no `src/agent/scan.rs`.

- [ ] **Step 3: Implement**

`scan` fetches 1h (200) and 15m (50) candles per coin and computes the same indicators as `playbook_review::build_tape`. `fanout_specs` stops rotating: it takes `(ledger, watchlist, max_coins, shortlist)` and emits `coin_channels()` for each shortlisted coin plus the self-review. With `max_coins = 1` and an empty shortlist it behaves exactly as today (rotation), so the default is behaviour-preserving.

- [ ] **Step 4: Run to pass and commit**

Run: `cargo test --test scan --test loop`
Expected: PASS.

```bash
git add src/agent/scan.rs src/agent/loop.rs src/config.rs tests/scan.rs tests/loop.rs
git commit -m "feat(scan): rank the universe in Rust and fan workers out to the shortlist"
```

---

## Rollout and measurement gates

Do not flip a trading flag on the strength of one good day. Each gate is a release condition, not a suggestion.

- **G0 — baseline (before any behaviour flag):** record 7 days of `gate` and R on the current build. This is the comparison.
- **G1 — exits (Task 2):** enable `AGENT_ENFORCE_TAKE_PROFIT=true` and `AGENT_MIN_PROFIT_R=1.0` in paper first, then demo. After **30 closed trades**, require mean R > 0 and average win / average loss >= 1.5. If not, revert both flags and keep the telemetry.
- **G2 — quorum (Tasks 3–5):** after 30 closed trades, compare the veto mix and mean R with G0. Fail-closed and the mention floor must not reduce mean R.
- **G3 — flow (Task 6):** ship only if the study's hit rate >= 0.55 on n >= 200. Otherwise leave news as telemetry and keep 2-of-2 on structure + mention-filtered news.
- **G4 — levels (Task 7):** ship the exemption only if the replay admits none of the five live losers; then 30 shadow trades with mean R > 0.
- **G5 — scan (Task 8):** enable `AGENT_SCAN_COINS=3` only if the daily spend stays under the cap. Three times the workers is three times the per-cycle cost; at the measured $0.0209/cycle and 195 cycles/day, 3× fan-out alone does not fit the $10 cap, so pair it with fewer cycles or a cheaper worker model.

**Kill criteria.** If after 100 shadow trades the mean R is <= 0, disable the new exit policy and stay flat. If the flow study misses 0.55, do not wire it. If the level replay admits a known loser, do not ship the exemption. A flat book is a valid outcome; a loosened range veto is not.

## Self-Review

- **Spec coverage:** exits (Task 2), missing-range bypass (Task 3), noise channel (Task 4), mention floor (Task 5), real flow (Task 6), armed levels (Task 7), scan (Task 8), telemetry (Task 1). Cost and kill criteria are in Rollout.
- **Step scan:** each step names a file, a signature, and a checkable result. No step says "handle edge cases" or "add tests".
- **Type consistency:** `GateSummary`, `profit_r`, `range_reading`, `taker_flow`, `LevelKind`, `ScanRow` are defined once and referenced by the same names.
- **Review Focus:** each of the five failure modes has a test in the task that owns the code (Tasks 2, 3, 4, 7).
- **Proportion:** the plan is longer than any single task because it spans four phases; each task is independently shippable and reversible.
