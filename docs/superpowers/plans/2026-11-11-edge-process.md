# Edge Process Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Make AutoBees' trading measurable and fix the exit asymmetry, then make the quorum and the approved v9 rule honest, so every later decision can be judged by realized expectancy instead of anecdote.

**Architecture:** Four independently shippable phases. Phase 0 is measurement plus exit authority plus fail-closed range evidence. Phase 1 makes the quorum honest (2 real channels, not 3 labels). Phase 2 replaces news-as-flow with computed taker flow, behind a research gate. Phase 3 implements v9's own breakdown exception and adds a Rust universe scan. Every trading behaviour change ships behind a config flag that is off by default; only telemetry is on.

**Tech Stack:** Rust 2024 (Tokio, Axum, rusqlite/SQLite, rust_decimal), React/TypeScript dashboard, `cargo test`, `node --test`.

**Spec:** this plan's Context section. There is no separate spec file; the 2026-11-11 investigation and the owner-approved `docs/playbook/v9.md` are the source of truth.

## Context

Measured from `data/worker`, `data/traces`, and `data/autobees.sqlite` on 2026-11-11:

- 21 opens proposed in 24h; 20 refused (19 `short at the range extreme`, 1 `fewer than two channels agree`); last fill 2026-11-10 11:31.
- 497 coin-senses: short votes >=2 in 317, long >=2 in 29; **128 of 129 quorum-valid shorts with a range reading were at `range_pos_1h <= 0.20`**.
- `oi_delta_sign` is 0 in 461/495 reports; the 34 non-zero votes come from two `/openInterest` reads seconds apart (`+0.0028%`, `+0.015%`).
- `news_sentiment` is -1 in 335/487 reports; it is a macro regime proxy.
- Planned R:R 2.43 (break-even hit rate 29.1%). Realized: 4 losses -0.09 to -1.26R, 1 win **+0.02R**; mean -0.43R/trade.
- Model spend $4.07 per 24h = 0.146%/day of a $2,790 account.

The exit asymmetry is the first-order defect. The quorum is the second. The third is that v9's approved exception is not executable: the playbook says a breakdown below the prior 20-bar low on 1.5x volume may short under 0.25, while `chase_into_range` vetoes every short at or below 0.20 with no exception.

## Global Constraints

- The short gate ships **behind `AGENT_V9_BREAKDOWN` (default false)**. When on, a short at `range_pos_1h < 0.25` is refused unless `breakdown_confirmed` (completed 1h close below the prior 20-bar low, volume >= 1.5x the ten-bar mean). When off, the existing 0.20 gate is unchanged. `RANGE_CHASE_HIGH = 0.80` for longs is unchanged.
- New trading behaviour is behind a config flag, default **off**; telemetry is on by default.
- Schema changes are additive and nullable, applied through `add_column_if_missing` **after** `migrate_queen_thesis` in `src/db.rs`.
- No new LLM call for any indicator Rust can compute.
- Rust edition 2024. `cargo test`, `cargo clippy --all-targets -- -D warnings`, `npm test`, `npm run build` must pass.
- Verification runs on the Binance demo venue and shadow only. No real-money activation, no playbook auto-approval.
- Every task ends with a commit; no task mixes two behavioural changes.

## Review Focus

1. A position with no take-profit, or one on the wrong side, must never be closed by the TP guard.
2. A missing `range_pos_1h` must refuse new risk; it must not silently bypass the veto.
3. Price-structure's two readings (`trend`, `setup`) must never count as two channels.
4. A breakdown must require a **completed** 1h close beyond the prior 20-bar low, on real volume; an intrabar wick or the in-progress bar must not qualify.
5. A genuine invalidation and a loss-cut must still exit; the min-R floor must not trap a position, and a stale position must be able to leave.

---

### Task 1: Realized-R telemetry and the gate summary

**Files:**
- Modify: `src/db.rs` (three `add_column_if_missing` calls for `queen_thesis`, one for `queen_trades`, **after** `migrate_queen_thesis`)
- Modify: `src/agent/memory.rs` (`Thesis`, `upsert_thesis`, `row_to_thesis`, the three thesis `SELECT`s, `record_trade`, `closed_trades`, new `gate_summary`)
- Modify: `src/agent/metrics.rs` (`ClosedTrade.r_multiple`)
- Modify: `src/agent/execute.rs` (store entry/stop/size on the thesis at open)
- Modify: `src/agent/booking.rs` (compute R at close)
- Modify: `src/snapshot.rs` (new `GateSummary`, `Snapshot.gate`)
- Modify: `src/agent/loop.rs` (`refresh_snapshot` fills `gate`)
- Modify: `dashboard/src/useFeed.ts`, `dashboard/src/components/QueenColumn.tsx`
- Test: `tests/memory.rs`, `tests/loop.rs`, `tests/cards.rs`, plus the call-site updates listed below

**Interfaces:**
- Produces: `record_trade(&self, coin: &str, edge_class: &str, pnl: Decimal, r_multiple: Option<Decimal>)`
- Produces: `Thesis { entry_px: Option<Decimal>, stop_px: Option<Decimal>, size_usd: Option<Decimal> }`
- Produces: `ClosedTrade { r_multiple: Option<Decimal>, .. }`
- Produces: `#[derive(Default)] pub struct GateSummary { pub proposed: i64, pub range_veto: i64, pub quorum_veto: i64, pub exit_veto: i64, pub missing_range: i64, pub other_veto: i64, pub window_secs: i64 }`
- Produces: `Memory::gate_summary(&self, window_secs: i64) -> rusqlite::Result<GateSummary>`

- [ ] **Step 1: Write failing tests**

`tests/memory.rs` — define a local helper; the `thesis(...)` in `src/agent/memory.rs` is private to that module:

```rust
fn local_thesis(coin: &str, side: &str) -> Thesis {
    Thesis { id: 0, coin: coin.into(), side: side.into(), thesis: "x".into(),
             invalidation: "x".into(), edge_class: "trend".into(), created: 0,
             closed: false, confidence: 0.5, entry_px: None, stop_px: None, size_usd: None }
}

#[test]
fn a_thesis_round_trips_its_entry_stop_and_size() {
    let memory = Memory::in_memory().unwrap();
    memory.upsert_thesis(&Thesis {
        entry_px: Some(Decimal::from(74886)), stop_px: Some(Decimal::from(75130)),
        size_usd: Some(Decimal::from(2700)), ..local_thesis("BTCUSDT", "short")
    }).unwrap();
    let got = memory.open_thesis_by_coin("BTCUSDT").unwrap().unwrap();
    assert_eq!(got.entry_px, Some(Decimal::from(74886)));
    assert_eq!(got.stop_px, Some(Decimal::from(75130)));
    assert_eq!(got.size_usd, Some(Decimal::from(2700)));
}

#[test]
fn a_closed_trade_keeps_its_r_multiple() {
    let memory = Memory::in_memory().unwrap();
    memory.record_trade("BTCUSDT", "trend", Decimal::from(40), Some(Decimal::from(2))).unwrap();
    assert_eq!(memory.closed_trades(1).unwrap()[0].r_multiple, Some(Decimal::from(2)));
}

#[test]
fn the_gate_summary_counts_veto_kinds_and_filters_mode() {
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

- [ ] **Step 3: Add columns in the right place**

In `src/db.rs`, **after** `migrate_queen_thesis(conn)?` (currently `src/db.rs:182`), so the mode rebuild cannot drop them:

```rust
add_column_if_missing(conn, "queen_thesis", "entry_px", "TEXT")?;
add_column_if_missing(conn, "queen_thesis", "stop_px", "TEXT")?;
add_column_if_missing(conn, "queen_thesis", "size_usd", "TEXT")?;
add_column_if_missing(conn, "queen_trades", "r_multiple", "TEXT")?;
```

- [ ] **Step 4: Thread the values**

Update the three thesis `SELECT`s (`memory.rs:538`, `548`, `560`) and `row_to_thesis` to read columns 9–11 as `Option<String>` then `.and_then(|s| s.parse().ok())`. `upsert_thesis` writes them on insert **and updates them on conflict** — an `add` upserts new entry/stop/size, and leaving the old ones makes close-time R wrong.

In `execute.rs`, where the thesis is built after an open, set `entry_px` from `fill.price` (or the mark), `stop_px` from the clamped intent, `size_usd` from the clamped notional.

In `booking.rs::book_applied`, before the position is removed:

```rust
let risk = thesis.as_ref().and_then(|t| match (t.entry_px, t.stop_px, t.size_usd) {
    (Some(e), Some(s), Some(n)) if !e.is_zero() => Some(n * (e - s).abs() / e),
    _ => None,
});
let r = risk.filter(|r| !r.is_zero()).map(|r| pnl / r);
```

Pass `r` to `record_trade`. `record_partial_trade` stays without R; note that in its doc comment.

- [ ] **Step 5: Gate summary**

`gate_summary` runs one `SELECT kind, text` over `queen_journal WHERE mode = ?` and one `SELECT actions` over `decisions WHERE mode = ?`, both bounded by the window. Classify `code_veto` text:

- `range extreme` -> `range_veto`
- `fewer than two` or `channels` -> `quorum_veto`
- `profit below min R` -> `exit_veto`
- `range reading missing` -> `missing_range`
- remainder -> `other_veto`

`proposed` counts JSON actions with `"action":"open"`. Use `serde_json::from_str::<Vec<QueenIntent>>` and `Action::Open`.

- [ ] **Step 6: Run to pass**

Run: `cargo test --test memory`
Expected: PASS.

- [ ] **Step 7: Update the blast radius**

`record_trade`'s signature changes at `booking.rs:80` and `tests/memory.rs:1809`; `Thesis { .. }` literals change in `tests/loop.rs`, `tests/cards.rs`, and `tests/memory.rs:79,156,315,344`. Update every one. Do not add `rust_decimal_macros`; use `Decimal::from`.

- [ ] **Step 8: Snapshot and dashboard**

`refresh_snapshot` sets `snapshot.gate = self.memory.gate_summary(86_400).unwrap_or_default()`. Add `GateSummary` to `useFeed.ts` and one line in `QueenColumn.tsx`:

`Gate 24h · {proposed} proposed · {range_veto} range · {quorum_veto} quorum · {exit_veto} exit · {missing_range} no-range`

- [ ] **Step 9: Verify and commit**

Run: `cargo test && cargo clippy --all-targets -- -D warnings`
Run: `cd dashboard && npm test && npm run build`
Expected: all pass.

```bash
git add src/db.rs src/agent/memory.rs src/agent/execute.rs src/agent/booking.rs src/snapshot.rs src/agent/loop.rs dashboard/src/useFeed.ts dashboard/src/components/QueenColumn.tsx tests/memory.rs tests/loop.rs tests/cards.rs
git commit -m "feat(telemetry): record realized R and the binding exit gate"
```

---

### Task 2: Exit authority — enforce take profit and stop the +0.02R close

**Files:**
- Modify: `src/config.rs` (`agent_enforce_take_profit: bool`, `agent_min_profit_r: f64`, `agent_stale_bars: u64`)
- Modify: `src/agent/runtime.rs` (wire the TP flag; pass the two numbers into `LoopConfig`)
- Modify: `src/agent/sizing.rs` (`profit_r`, `would_veto_close`)
- Modify: `src/agent/execute.rs` (apply the floor immediately before the `Close` sizing block)
- Test: `tests/guard.rs`, `tests/exit_gate.rs` (new), `tests/common/mod.rs` (shared `position_*` helpers)

**Interfaces:**
- Consumes: `Guard::with_take_profit(bool)` (already exists, `src/agent/guard.rs:106`).
- Produces: `pub fn profit_r(pos: &Position, mark: Decimal) -> Option<Decimal>`
- Produces: `pub fn would_veto_close(pos: &Position, mark: Decimal, action: Action, min_profit_r: f64, bars_held: u64, stale_bars: u64) -> bool`
- Produces: `LoopConfig { min_profit_r: f64, stale_bars: u64 }`

- [ ] **Step 1: Write failing tests**

`tests/guard.rs`:

```rust
#[test]
fn take_profit_closes_only_on_the_profit_side() {
    let short = position_short(Decimal::from(100), Decimal::from(102), Decimal::from(90), Decimal::ONE);
    assert!(!take_profit_reached(&short, Decimal::from(91)));
    assert!(take_profit_reached(&short, Decimal::from(90)));
}
```

`tests/exit_gate.rs`:

```rust
#[test]
fn a_profit_short_of_one_r_cannot_be_closed_discretionarily() {
    let pos = position_short(Decimal::from(100), Decimal::from(102), Decimal::from(90), Decimal::ONE);
    assert_eq!(profit_r(&pos, Decimal::new(998, 1)), Some(Decimal::new(1, 1)));
    assert!(would_veto_close(&pos, Decimal::new(998, 1), Action::Close, 1.0, 2, 8));
    assert!(!would_veto_close(&pos, Decimal::from(98), Action::Close, 1.0, 2, 8));
    assert!(!would_veto_close(&pos, Decimal::new(998, 1), Action::Trim, 1.0, 2, 8));
    assert!(!would_veto_close(&pos, Decimal::new(998, 1), Action::Close, 1.0, 8, 8)); // stale
    assert!(!would_veto_close(&pos, Decimal::new(1005, 1), Action::Close, 1.0, 2, 8)); // loss
}
```

- [ ] **Step 2: Run to fail**

Run: `cargo test --test gate a_profit_short_of_one_r`
Expected: FAIL — `profit_r` not found.

- [ ] **Step 3: Implement**

`profit_r` is `(mark - entry) / (entry - stop)` for a long and `(entry - mark) / (stop - entry)` for a short; `None` when `stop` is missing, on the wrong side, or risk is zero.

`would_veto_close` is `action == Action::Close && r > 0 && r < min_profit_r && bars_held < stale_bars`. Losses (`r <= 0`), partial trims, and stale positions always pass. A position with no open thesis passes (there is nothing to judge it against). A `Trim` whose clamped quantity equals the whole position is a full close: the caller evaluates it as `Action::Close` before this call, because `to_order` clamps a trim up to the position size.

In `execute.rs`, apply the check immediately before the `Close` sizing block (`src/agent/execute.rs:355`), not in the `Open|Add` gate at `:203`. Look up the open thesis for `bars_held`; if none, do not veto. Record `code_veto` with `"exit veto: profit below min R ({r:.2} < {min:.2})"`.

In `runtime.rs`, build the guard as `Guard::new(exec).with_take_profit(cfg.agent_enforce_take_profit)`.

Config defaults: `AGENT_ENFORCE_TAKE_PROFIT=false`, `AGENT_MIN_PROFIT_R=0`, `AGENT_STALE_BARS=8`. The rollout flips them only after G1.

- [ ] **Step 4: Run to pass and commit**

Run: `cargo test --test guard --test exit_gate && cargo test`
Expected: PASS.

```bash
git add src/config.rs src/agent/runtime.rs src/agent/sizing.rs src/agent/execute.rs tests/guard.rs tests/exit_gate.rs tests/common/mod.rs
git commit -m "feat(exits): enforce take profit and floor discretionary profit-taking"
```

---

### Task 3: Fail closed when the range reading is missing

**Files:**
- Modify: `src/agent/sizing.rs` (`range_reading`, `missing_range_veto`)
- Modify: `src/agent/execute.rs` (veto when absent)
- Modify: `src/config.rs`, `src/agent/loop.rs` (`LoopConfig.require_range_reading`), `src/agent/runtime.rs` (wire it)
- Test: `tests/range_gate.rs` (new), `tests/common/mod.rs` (memo helpers)

**Interfaces:**
- Produces: `pub fn range_reading(coin: &str, memos: &[WorkerMemo]) -> Option<f64>`
- Produces: `pub fn missing_range_veto(memos: &[WorkerMemo], coin: &str, required: bool) -> bool`
- Produces: `LoopConfig.require_range_reading: bool`
- Refactors: `chase_into_range` to call `range_reading`.

- [ ] **Step 1: Write the failing test**

```rust
#[test]
fn a_short_without_a_range_reading_is_refused() {
    let memos = vec![structure_memo("XRPUSDT", -1.0, 0.0), news_memo("XRPUSDT", -1.0)];
    assert_eq!(range_reading("XRPUSDT", &memos), None);
    assert!(missing_range_veto(&memos, "XRPUSDT", true));
    assert!(!missing_range_veto(&memos, "XRPUSDT", false));
}
```

- [ ] **Step 2: Run to fail**

Run: `cargo test --test range_gate a_short_without_a_range_reading_is_refused`
Expected: FAIL — `range_reading` not found.

- [ ] **Step 3: Implement**

Extract the loop in `chase_into_range` into `range_reading`. In `execute.rs`, immediately before the range check, if `self.cfg.require_range_reading && missing_range_veto(...)` record `"evidence veto: range reading missing"` and continue.

Add the field to `LoopConfig` and its `Default`, and to the runtime literal at `runtime.rs:578-619`. Default `false`, so G0 remains a true baseline; the rollout turns it on.

When the flag is on, `tests/loop.rs:3590` (`a_missing_range_reading_does_not_veto_a_short`) must be split: the flag-off case keeps the old no-veto expectation, and a flag-on case expects the new veto.

- [ ] **Step 4: Run to pass and commit**

Run: `cargo test --test range_gate && cargo test`
Expected: PASS.

```bash
git add src/agent/sizing.rs src/agent/execute.rs src/config.rs src/agent/loop.rs src/agent/runtime.rs tests/range_gate.rs tests/common/mod.rs tests/loop.rs
git commit -m "fix(gate): refuse new risk when the range reading is missing"
```

---

### Task 4: Remove the noise positioning vote and make the prompt 2-of-2

**Files:**
- Modify: `src/agent/sizing.rs` (`CHANNEL_KEYS` drops positioning; `balanced` note)
- Modify: `src/agent/channels.rs` (positioning question marked telemetry)
- Modify: `src/agent/workers.rs` (`prompt_line` META tag for positioning)
- Modify: `src/agent/runtime.rs` (core rule 3/4 text, `:695` test)
- Test: `tests/sizing.rs`, `tests/workers.rs`, `tests/loop.rs` (rewrite the affected fixtures)

**Interfaces:**
- `CHANNEL_KEYS: [(&str, &[&str]); 1] = [("flow", &["news_sentiment"])]` for this task; Task 6 replaces the const with a `flow_key` parameter.
- `balanced()` becomes unreachable with two channels; keep it (it still guards a future third channel) and say so in a comment.

- [ ] **Step 1: Write the failing test**

```rust
#[test]
fn a_noisy_oi_vote_does_not_change_the_verdict() {
    let base = vec![structure_memo("XRPUSDT", -1.0, 0.0), news_memo("XRPUSDT", -1.0)];
    let with_oi = { let mut m = base.clone(); m.push(oi_memo("XRPUSDT", 1.0)); m };
    assert_eq!(verdict(&evidence_report("XRPUSDT", &base), Side::Short), Verdict::Allow);
    assert_eq!(verdict(&evidence_report("XRPUSDT", &with_oi), Side::Short), Verdict::Allow);
    let report = evidence_report("XRPUSDT", &with_oi);
    assert!(report.long_votes.is_empty());
    assert_eq!(report.short_votes, vec!["flow", "price-structure"]);
}
```

- [ ] **Step 2: Run to fail**

Run: `cargo test --test sizing a_noisy_oi_vote_does_not_change_the_verdict`
Expected: FAIL — the OI memo casts a long vote.

- [ ] **Step 3: Implement and rewrite the tests**

Delete the positioning entry from `CHANNEL_KEYS`. Keep the positioning worker for funding/OI telemetry. In `workers.rs::prompt_line`, extend the existing `self-review` META branch to also tag `name == "positioning"` with `" [META: telemetry, not a vote]"`.

Update `runtime.rs` core rules 3/4 from "three channels" to "price structure and flow; both must agree" and update the assertion at `:695`.

Tests in `tests/sizing.rs` that assume positioning votes must be rewritten: `opposing_channels_are_both_reported`, `side_opposes_score`, `bearish_evidence_supports_a_short`, `an_opposing_channel_does_not_destroy_an_agreeing_one`, `a_quorum_with_two_agreeing_and_one_opposing_is_allowed`, `a_channel_that_reports_nothing_is_not_a_vote`, `a_coin_that_supports_both_sides_is_balanced`, and the three-to-two agreement test at `:215`. Also update `tests/workers.rs:294` (the positioning META tag) and the four `tests/loop.rs` tests at `:1763`, `:2188`, `:3555`, `:3572`. Change the fixtures to price-structure + flow, and keep one explicit test that an OI memo is ignored.

- [ ] **Step 4: Run to pass and commit**

Run: `cargo test --test sizing && cargo test`
Expected: PASS.

```bash
git add src/agent/sizing.rs src/agent/channels.rs src/agent/workers.rs src/agent/runtime.rs tests/sizing.rs tests/workers.rs tests/loop.rs
git commit -m "fix(quorum): stop counting a seconds-apart OI tick as evidence"
```

---

### Task 5: News mention floor

**Files:**
- Modify: `src/agent/channels.rs` (flow question requires `"mentions": 2`)
- Modify: `src/agent/workers.rs` (`PROMPT_KEYS` includes `mentions`)
- Modify: `src/agent/sizing.rs` (`NEWS_MIN_MENTIONS`, abstain below it)
- Test: `tests/sizing.rs`, `tests/loop.rs`, `tests/workers.rs`

**Interfaces:**
- Produces: `pub const NEWS_MIN_MENTIONS: usize = 2;`
- `evidence_report` reads `mentions` from the flow memo; below the floor, or absent, the channel abstains.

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

Add `mentions` to the flow worker's required `metrics` in `channels.rs` and to `PROMPT_KEYS` in `workers.rs`. In `evidence_report`, for the `flow` key only, require `mentions >= NEWS_MIN_MENTIONS`; an absent count abstains. Note in the task: the news tool returns no mention count (`src/agent/tools.rs:622`), so the model must supply it; a non-compliant model makes every open refuse. That is the fail-closed direction G2 must expect. Update the flow fixtures in `tests/loop.rs` and the `tests/sizing.rs` flow test at `:433` to carry a `mentions` value.

- [ ] **Step 4: Run to pass and commit**

Run: `cargo test --test sizing`
Expected: PASS.

```bash
git add src/agent/channels.rs src/agent/workers.rs src/agent/sizing.rs tests/sizing.rs tests/loop.rs tests/workers.rs
git commit -m "fix(quorum): require coin-specific mention volume for a news vote"
```

---

### Task 6: Computed taker flow, with a research gate

**Files:**
- Modify: `src/exchange/types.rs` (`Candle.quote_volume`, `Candle.taker_buy_quote_volume`)
- Modify: `src/exchange/binance/parse.rs` (kline indices 7 and 10)
- Create: `src/market/candles.rs` (`completed`, shared with Task 7)
- Create: `src/agent/flow.rs` (`taker_flow`)
- Create: `src/bin/flow_study.rs` (offline hit-rate study)
- Modify: `src/agent/sizing.rs` (`evidence_report` takes the flow key)
- Modify: `src/agent/channels.rs` (`evidence_block` takes the flow key)
- Modify: `src/agent/loop.rs` (build the synthetic flow memo after `channels::collect`; pass the key)
- Modify: `src/config.rs` (`agent_flow_channel: bool`)
- Test: `tests/flow.rs`, `tests/parity.rs`

**Interfaces:**
- Produces: `pub fn completed(candles: &[Candle], now_ms: i64) -> Option<&Candle>` in `src/market/candles.rs` — drops a last bar whose `open_time + 3_600_000 > now_ms`, then returns the last remaining bar.
- Produces: `pub fn taker_flow(candles: &[Candle], now_ms: i64) -> Option<f64>` in `-1.0..=1.0`: `(buy - sell) / (buy + sell)` over the last 24 completed 1h bars, using `candles::completed` so the in-progress bar never counts. Returns `None` when fewer than 24 completed bars have a non-zero total.
- Produces: `pub fn evidence_report(coin: &str, memos: &[WorkerMemo], flow_key: &str) -> EvidenceReport` (Task 4's const is replaced).
- Produces: `pub fn evidence_block(memos: &[WorkerMemo], flow_key: &str) -> String`.
- Produces: `LoopConfig.flow_channel: bool`, from `AGENT_FLOW_CHANNEL`, default `false`.
- Produces: `flow_study` printing `n`, hit rate, and mean forward 4h return by sign bucket.

- [ ] **Step 1: Research gate first**

Implement `src/bin/flow_study.rs` and run it against 30 days of 1h klines for the top 10. **Do not wire it as a vote unless** `n >= 200` and the hit rate of `sign(flow)` vs the next completed 4h return is `>= 0.55`. Record the output in the commit message.

- [ ] **Step 2: Write the failing tests**

```rust
#[test]
fn taker_flow_is_positive_when_buyers_dominate() {
    let now = 30 * 3_600_000;
    let bars: Vec<Candle> = (0..24).map(|i| bar(i, 100.0, 70.0)).collect();
    assert!(taker_flow(&bars, now).unwrap() > 0.0);
    assert_eq!(taker_flow(&[], now), None);
}

#[test]
fn kline_parse_reads_the_taker_buy_quote_column() {
    let row = json!([0, "1", "1", "1", "1", "10", 1, "100", 1, "6", "70", "0"]);
    assert_eq!(parse_klines(&json!([row])).unwrap()[0].taker_buy_quote_volume, Decimal::from(70));
}
```

- [ ] **Step 3: Implement the Candle fields and parser**

`quote_volume` is index 7; `taker_buy_quote_volume` is index 10. Update the 14 `Candle { .. }` literals in `src` and `tests` (tests may use `volume * close`).

- [ ] **Step 4: Wire only if the gate passed**

If the study passed, add `LoopConfig.flow_channel`. In `cycle_with`, after `channels::collect`, compute `taker_flow` for each sensed coin's 1h candles and append a synthetic `WorkerMemo { name: "flow", coin, numbers: {"flow_delta": x}, .. }`. Rename the news worker's memo to `name: "news"` when the flag is on, so it stays telemetry and cannot vote. `execute.rs` and `channels::evidence_block` pass `"flow_delta"` when the flag is on and `"news_sentiment"` otherwise. If the study did not pass, stop after Step 3 and commit only the parser plus the study, with the channel unchanged.

- [ ] **Step 5: Verify and commit**

Run: `cargo test --test flow --test parity && cargo clippy --all-targets -- -D warnings`

```bash
git add src/exchange/types.rs src/exchange/binance/parse.rs src/market/candles.rs src/agent/flow.rs src/bin/flow_study.rs src/agent/sizing.rs src/agent/loop.rs src/config.rs tests/flow.rs tests/parity.rs
git commit -m "feat(flow): compute taker flow from klines behind a hit-rate gate"
```

---

### Task 7: Implement v9's breakdown exception

This replaces the earlier armed-level design. It needs no new action, no new table, and no prompt block; it makes the approved playbook text executable.

**Files:**
- Create: `src/agent/levels.rs` (`prior_low`, `breakdown_confirmed`; consumes `market::candles::completed`)
- Modify: `src/agent/sizing.rs` (`V9_SHORT_FLOOR = 0.25`; `RANGE_CHASE_LOW` stays `0.20`; `chase_into_range` keeps the long side at 0.80)
- Modify: `src/agent/execute.rs` (evaluate the short floor with the exception before the veto)
- Modify: `src/config.rs`, `src/agent/loop.rs` (`LoopConfig.v9_breakdown: bool`), `src/agent/runtime.rs` (wire it)
- Test: `tests/levels.rs`, `tests/range_gate.rs`

**Interfaces:**
- Consumes: `market::candles::completed(candles, now_ms)` from Task 6.
- Produces: `pub fn prior_low(candles: &[Candle], now_ms: i64, bars: usize) -> Option<Decimal>` — the minimum `low` of the `bars` completed bars before the trigger bar.
- Produces: `pub fn breakdown_confirmed(candles: &[Candle], now_ms: i64, min_volume_ratio: f64) -> bool` — the trigger bar's close is below `prior_low(..., 20)` and its volume is `>= min_volume_ratio * mean(volume of the ten bars before the trigger)`.
- Produces: `pub const V9_SHORT_FLOOR: f64 = 0.25;`, `pub const BREAKDOWN_VOLUME_RATIO: f64 = 1.5;`, and `LoopConfig.v9_breakdown: bool` from `AGENT_V9_BREAKDOWN`, default `false`.

- [ ] **Step 1: Replay the five live losers**

Before enabling anything, run the predicate against the five live entries of 2026-11-10 (BTC, XRP, ETH, XRP, ETH) using 1h klines and the 200-bar reading. If any loser qualifies as a breakdown, **report it to the owner before enabling**; the exception is the owner's approved text, so this is a finding for the decision, not an automatic veto.

- [ ] **Step 2: Write the failing tests**

```rust
#[test]
fn a_breakdown_needs_a_completed_close_and_volume() {
    let now = 12 * 3_600_000;
    let mut bars = vec![candle(100.0, 100.0, 100.0); 21];
    let mut trigger = candle(100.0, 100.0, 100.0);
    trigger.open_time = 11 * 3_600_000;
    trigger.close = Decimal::from(98);
    trigger.volume = Decimal::from(200);
    bars.push(trigger);
    assert!(breakdown_confirmed(&bars, now, 1.5));
    let mut wick = bars.clone();
    wick.last_mut().unwrap().close = Decimal::from(100);
    wick.last_mut().unwrap().low = Decimal::from(98);
    assert!(!breakdown_confirmed(&wick, now, 1.5));
}

#[test]
fn the_in_progress_bar_is_ignored() {
    let now = 12 * 3_600_000 + 1;
    let mut bars = vec![candle(100.0, 100.0, 100.0); 21];
    let mut open = candle(100.0, 100.0, 100.0);
    open.open_time = 12 * 3_600_000;
    open.close = Decimal::from(90);
    open.volume = Decimal::from(500);
    bars.push(open);
    assert!(!breakdown_confirmed(&bars, now, 1.5));
}
```

- [ ] **Step 3: Wire the short floor**

In `execute.rs`, when `self.cfg.v9_breakdown` is **on**, a short goes through the new floor: if `range_pos < V9_SHORT_FLOOR` and `!breakdown_confirmed(fresh_1h_klines, now_ms, BREAKDOWN_VOLUME_RATIO)`, record `"evidence veto: short at the range extreme ({pos:.2})"` and continue. When the flag is **off**, the short keeps today's `chase_into_range` at `RANGE_CHASE_LOW` exactly. Longs always branch to `chase_into_range` with `low = 0.0` and `high = RANGE_CHASE_HIGH`; they never take the new path.

Edge cases, all fail-closed when the flag is on: `self.market` is `None` -> veto; the candle fetch fails -> veto; `range_pos` is `None` -> veto (Task 3's `require_range_reading` may already have caught it). The fetch holds `exec_lock` for up to ~30.5 s worst case (3 x 10 s timeout + backoff, `src/exchange/binance/public.rs:22,58-80`); it fires only for a short that already passed the quorum below 0.25, and the plan accepts that bounded stall.

- [ ] **Step 4: Run to pass and commit**

Run: `cargo test --test levels --test range_gate && cargo test`
Expected: PASS.

```bash
git add src/agent/levels.rs src/agent/sizing.rs src/agent/execute.rs src/config.rs src/agent/loop.rs src/agent/runtime.rs tests/levels.rs tests/range_gate.rs
git commit -m "feat(gate): implement v9's volume-confirmed breakdown exception"
```

---

### Task 8: Rust universe scan, behind a flag

**Files:**
- Create: `src/agent/scan.rs`
- Modify: `src/agent/loop.rs` (`fanout_specs` takes `Option<&[String]>`)
- Modify: `src/config.rs` (`agent_scan_enabled: bool`, default false; `agent_scan_coins: usize`, default 3)
- Test: `tests/scan.rs`; the fanout tests stay in `src/agent/loop.rs`'s `#[cfg(test)]` module because `fanout_specs` is private

**Interfaces:**
- Produces: `pub struct ScanRow { pub coin: String, pub score: f64, pub range_pos_1h: Option<f64>, pub hl_run: usize, pub volume_ratio: f64, pub rsi_1h: Option<f64> }`
- Produces: `pub async fn scan(market: &dyn MarketApi, coins: &[String]) -> Vec<ScanRow>`
- Produces: `pub fn shortlist(rows: &[ScanRow], n: usize) -> Vec<String>`
- Score: `volume_ratio + 0.5 * hl_run as f64 + (rsi_1h.map_or(0.0, |r| (r - 50.0).abs() / 50.0))`; descending, symbol tie-break.
- Reuse `market::indicators::{ema, rsi, range_position}` and make `playbook_review::{higher_lows, volume_ratio}` `pub(crate)`. Do **not** call `build_tape`: it fetches 1h x100, exposes 15m names, and has no 20-bar-low math.

- [ ] **Step 1: Write the failing tests**

```rust
#[test]
fn the_shortlist_ranks_by_the_documented_score() {
    let rows = vec![row("A", 2.0), row("B", 1.0)];
    assert_eq!(shortlist(&rows, 1), vec!["A"]);
    assert_eq!(shortlist(&rows, 10).len(), 2);
}

#[test]
fn fanout_rotates_when_the_shortlist_is_empty() {
    // Lives in src/agent/loop.rs's test module; round 0 selects index 0.
    let specs = fanout_specs(&Ledger::default(), &["A".into(), "B".into()], 0, None);
    assert_eq!(sensed_coin(&specs), "A");
}
```

- [ ] **Step 2: Run to fail**

Run: `cargo test --test scan the_shortlist_ranks_by_the_documented_score`
Expected: FAIL — no `src/agent/scan.rs`.

- [ ] **Step 3: Implement**

`scan` fetches 1h (200) and 15m (50) candles and mirrors `build_tape`'s indicator math through the shared helpers. `fanout_specs` gains an `Option<&[String]>` shortlist: `Some` emits `coin_channels()` for each shortlisted coin; `None` keeps the existing `watchlist[round % len]` rotation exactly. The self-review spec is appended in **both** branches. `agent_scan_enabled` defaults `false`; when false the loop passes `None`.

- [ ] **Step 4: Run to pass and commit**

Run: `cargo test --test scan --test loop`
Expected: PASS.

```bash
git add src/agent/scan.rs src/agent/loop.rs src/config.rs tests/scan.rs tests/loop.rs
git commit -m "feat(scan): rank the universe in Rust behind a disabled flag"
```

---

## Rollout and measurement gates

Do not flip a trading flag on the strength of one good day. Each gate is a release condition, not a suggestion.

- **G0 — baseline (before any behaviour flag):** record 7 days of `gate` and R on the current build. This is the comparison.
- **G1 — exits (Task 2):** enable `AGENT_ENFORCE_TAKE_PROFIT=true` and `AGENT_MIN_PROFIT_R=1.0` in paper, then demo. After **30 closed trades**, require mean R > 0 and average win / average loss >= 1.5. If not, revert both flags and keep the telemetry.
- **G2 — quorum (Tasks 3–5):** after 30 closed trades, compare the veto mix and mean R with G0. Expect fewer opens: absent `mentions` makes the flow channel abstain, and missing range now refuses. Fail-closed must not reduce mean R.
- **G3 — flow (Task 6):** ship only if the study's hit rate >= 0.55 on n >= 200. Otherwise leave news as telemetry and keep 2-of-2 on structure + mention-filtered news.
- **G4 — v9 exception (Task 7):** report the five-loser replay first. Then 30 shadow trades with mean R > 0 before setting `AGENT_V9_BREAKDOWN=true`. Until then the 0.20 gate is unchanged.
- **G5 — scan (Task 8):** set `AGENT_SCAN_ENABLED=true` and `AGENT_SCAN_COINS=3` only if the daily spend stays under the cap. Three coins at 3 workers + self-review is 10 specs vs 4 today (2.5x). At $0.0209/cycle and 195 cycles/day that is ~$10.2/day, at the `.env` cap of $10 (the code default is $2). Pair it with fewer cycles or a cheaper worker model before enabling.

**Kill criteria.** If after 100 shadow trades the mean R is <= 0, disable the new exit policy and stay flat. If the flow study misses 0.55, do not wire it. If the v9 replay admits a known loser, report it and let the owner decide; do not quietly widen the exception. A flat book is a valid outcome; a loosened range veto is not.

## Self-Review

- **Spec coverage:** exits (Task 2), missing-range bypass (Task 3), noise channel (Task 4), mention floor (Task 5), real flow (Task 6), v9's exception behind `AGENT_V9_BREAKDOWN` (Task 7), scan behind `AGENT_SCAN_ENABLED` (Task 8), telemetry (Task 1). Cost and kill criteria are in Rollout.
- **Step scan:** each step names a file, a signature, and a checkable result.
- **Type consistency:** `GateSummary`, `profit_r`, `would_veto_close`, `range_reading`, `missing_range_veto`, `taker_flow`, `breakdown_confirmed`, `ScanRow` are defined once and referenced by the same names.
- **Review Focus:** each of the five failure modes has a test in the task that owns the code (Tasks 2, 3, 4, 7).
- **Proportion:** four phases, each independently shippable and reversible; no task changes the long-side 0.80 gate.
