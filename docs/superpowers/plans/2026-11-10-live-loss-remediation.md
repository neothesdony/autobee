# Live Loss Remediation Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Make the live book's realized PnL unlosable, stop the engine from opening new risk at the extreme of the 1h range, and let live start with paper's calibration and lessons as a permanent minority prior.

**Architecture:** Three mechanisms. (1) One booking path — `QueenLoop::book_exit` — fed by a new `Executor::last_fill` venue read, so a close that filled is booked whether the engine saw the response, lost it, or learns about it at reconcile. (2) A code veto on range chases, driven by a deterministic `range_pos_1h` metric from the price-structure worker. (3) A read-time calibration blend in `Memory` (`pooled_calibration`) that weights paper's samples at `AGENT_PAPER_WEIGHT` forever, plus paper's written lessons in the prompt. Two small guards ride along: a visible protection gap and a risk cap that follows the pooled record.

**Tech Stack:** Rust 2024, `rusqlite`, `rust_decimal`, `tokio`, `async_trait`, `axum` (test venue stub), `serde_json`.

**Spec:** `docs/superpowers/specs/2026-11-10-live-loss-remediation-design.md`

## Global Constraints

- `edition = "2024"`, `rust-version = "1.85"`, `unsafe_code = "warn"`, `clippy::all` + `clippy::pedantic` at warn.
- No SQLite schema change. Durable state goes in `meta` under a namespaced key; `add_column_if_missing` remains the only migration path.
- No new live gate and no change to `build_executor`.
- Every new memory read binds `self.mode`, except the two cross-mode reads D7 and D8 name (`pooled_calibration`, `recent_lessons_any_mode`), which read `paper` beside the calling mode and never write.
- Each of those two reads is off by default: `paper_weight = 0.0` and a paper-mode handle must reproduce today's numbers exactly.
- Paper's trades, theses, ledger, journal entries, and edge attribution never enter a live decision. Only the calibration statistic and the `lesson` rows cross.
- A reconcile or backfill never places a market order. It may place protective orders only through `sync_venue_protection`, which already converges the venue to the book.
- A booked exit price comes from a venue fill, or the position's entry — never from a guess. A zero price is never written into a mark.
- Paper history is not rewritten. Existing paper rows and `ledger:paper` stay valid.
- Tests run with `cargo test`; the existing suite must stay green (460 tests at the last audit).

## Review Focus

These are the inputs a reasonable person expects to work and the plan pins each with a test in the owning task:

1. **A `last_fill` older than the close intent** — the engine would book an exit it already applied and double-count the PnL. Task 3.
2. **A `Trim` that leaves a position** — the recovery path would record a full close and advance the evolution cadence on a partial. Task 3.
3. **Two positions vanishing between reconciles** — attributing the aggregate cash delta to one symbol. Task 4.
4. **A priced worker that never reported `range_pos_1h`** — absence must not veto a trade. Task 6.
5. **A position the guard already closed** — reconcile must not book it twice. Task 4.
6. **`paper_weight = 0`** — a live handle must reproduce today's prompt line, cap, and evolution inputs exactly. Task 8 and Task 9.
7. **A paper handle reading calibration** — it must not blend itself twice or see live rows, and a weight outside `0..=1` must be clamped. Task 8.

---

### Task 1: `VenueFill` and `Executor::last_fill`

**Files:**
- Modify: `src/exchange/types.rs` (after `Fill`, and inside `trait Executor`)
- Modify: `src/exchange/binance/parse.rs` (new function + unit tests)
- Modify: `src/exchange/binance/executor.rs` (impl `last_fill`)
- Test: `tests/live_executor.rs` (uses `tests/common/venue.rs`)

**Interfaces:**
- Consumes: `SignedMethod::Get`, `BinanceExecutor::signed`, the `VenueStub` fixture.
- Produces:
  - `pub struct VenueFill { pub symbol: String, pub side: Side, pub qty: Decimal, pub price: Decimal, pub fee: Decimal, pub ts_ms: i64 }`
  - `pub fn parse_user_trade(value: &serde_json::Value) -> Result<VenueFill, String>`
  - `async fn Executor::last_fill(&self, symbol: &str) -> Result<Option<VenueFill>, ExchangeError>` — default `Ok(None)`.

- [ ] **Step 1: Write the failing parse test**

Add to the `#[cfg(test)] mod tests` in `src/exchange/binance/parse.rs`:

```rust
#[test]
fn a_user_trade_becomes_a_venue_fill() {
    let value = serde_json::json!({
        "symbol": "BTCUSDT",
        "side": "BUY",
        "qty": "0.0361",
        "price": "74749.0",
        "commission": "0.1079",
        "time": 1794261600000i64
    });
    let fill = parse_user_trade(&value).unwrap();
    assert_eq!(fill.symbol, "BTCUSDT");
    assert_eq!(fill.side, Side::Long);
    assert_eq!(fill.qty, Decimal::new(361, 4));
    assert_eq!(fill.price, Decimal::new(747490, 1));
    assert_eq!(fill.fee, Decimal::new(1079, 4));
    assert_eq!(fill.ts_ms, 1_794_261_600_000);
}
```

- [ ] **Step 2: Run it to verify it fails**

Run: `cargo test --lib parse::tests::a_user_trade_becomes_a_venue_fill`
Expected: FAIL — `cannot find function parse_user_trade`.

- [ ] **Step 3: Implement the type, the parser, and the trait method**

In `src/exchange/types.rs`, after `pub struct Fill`:

```rust
/// One trade the venue reports, with the timestamp needed to tell a fresh
/// fill from an old one.
#[derive(Debug, Clone, PartialEq)]
pub struct VenueFill {
    pub symbol: String,
    pub side: Side,
    pub qty: Decimal,
    pub price: Decimal,
    pub fee: Decimal,
    pub ts_ms: i64,
}
```

In `trait Executor`, after `account`:

```rust
/// The venue's most recent fill for `symbol`, if any. Used after an order
/// whose result is unknown, and when reconciling a position that vanished.
async fn last_fill(&self, _symbol: &str) -> Result<Option<VenueFill>, ExchangeError> {
    Ok(None)
}
```

In `src/exchange/binance/parse.rs`, next to `parse_order_fill`:

```rust
/// `/fapi/v1/userTrades` row → a fill. `side` is the trade's side: BUY is a
/// long, SELL is a short. Missing numbers are an error, not a zero.
pub fn parse_user_trade(value: &Value) -> Result<VenueFill, String> {
    let symbol = value["symbol"].as_str().ok_or("user trade: no symbol")?;
    let side = match value["side"].as_str() {
        Some("BUY") => Side::Long,
        Some("SELL") => Side::Short,
        other => return Err(format!("user trade: unknown side {other:?}")),
    };
    let qty = dec(&value["qty"]).ok_or("user trade: no qty")?;
    let price = dec(&value["price"]).ok_or("user trade: no price")?;
    if qty <= Decimal::ZERO || price <= Decimal::ZERO {
        return Err("user trade: non-positive qty or price".into());
    }
    let fee = match value["commissionAsset"].as_str() {
        Some(asset) if asset == "USDT" => dec(&value["commission"]).unwrap_or(Decimal::ZERO),
        Some(other) => {
            // A commission paid in BNB or another asset is not a USDT cost.
            // Booking it as one would misstate the PnL by its whole value.
            tracing::warn!(%other, "user trade commission is not in USDT; not booked");
            Decimal::ZERO
        }
        None => Decimal::ZERO,
    };
    let ts_ms = value["time"].as_i64().ok_or("user trade: no time")?;
    Ok(VenueFill { symbol: symbol.to_string(), side, qty, price, fee, ts_ms })
}
```

`parse_user_trade` lives in `parse.rs`, which already uses `tracing`; match
`parse_user_trades_fee`'s posture (it warns and excludes non-quote assets
rather than folding them in).

In `impl BinanceExecutor`, next to `recover_fill`:

```rust
async fn last_fill(&self, symbol: &str) -> Result<Option<VenueFill>, ExchangeError> {
    // The endpoint's row order is not documented. Read a small window and take
    // the newest by `time`, never the first row: an ascending response would
    // otherwise hand back the oldest trade on the symbol.
    let query = format!("symbol={symbol}&limit=10");
    let value = self.signed(SignedMethod::Get, "/fapi/v1/userTrades", &query).await?;
    let Some(rows) = value.as_array() else {
        return Ok(None);
    };
    let mut newest: Option<VenueFill> = None;
    for row in rows {
        let Ok(fill) = parse_user_trade(row) else { continue };
        if newest.as_ref().is_none_or(|best| fill.ts_ms > best.ts_ms) {
            newest = Some(fill);
        }
    }
    Ok(newest)
}
```

- [ ] **Step 4: Run the parse test**

Run: `cargo test --lib parse::tests::a_user_trade_becomes_a_venue_fill`
Expected: PASS.

- [ ] **Step 5: Write the failing venue test**

In `tests/live_executor.rs`, modelled on `a_filled_order_without_an_ack_price_is_read_back` (the stub pattern at line 148), add:

```rust
#[tokio::test]
async fn the_last_fill_is_the_newest_row_not_the_first() {
    let stub = VenueStub::start(vec![(
        "/fapi/v1/userTrades",
        200,
        serde_json::json!([
            // Deliberately oldest-first: the endpoint's order is undocumented.
            {
                "symbol": "BTCUSDT", "side": "SELL", "qty": "0.0100",
                "price": "70000.0", "commission": "0.028", "commissionAsset": "USDT",
                "time": 1794000000000i64
            },
            {
                "symbol": "BTCUSDT", "side": "SELL", "qty": "0.0361",
                "price": "75026.1", "commission": "0.1083", "commissionAsset": "USDT",
                "time": 1794261666817i64
            }
        ]),
    )])
    .await;
    let exec = executor_for(&stub);
    let fill = exec.last_fill("BTCUSDT").await.unwrap().expect("a fill");
    assert_eq!(fill.side, Side::Short);
    assert_eq!(fill.ts_ms, 1_794_261_666_817, "the newest row must win");
    assert_eq!(fill.price, Decimal::new(750261, 1));
    assert!(
        stub.requests().iter().any(|r| r.path == "/fapi/v1/userTrades"
            && r.query.contains("symbol=BTCUSDT") && r.query.contains("limit=10")),
        "the read must name the symbol and ask for a window"
    );
}
```

Reuse the existing `executor_for(&stub)` helper at `tests/live_executor.rs:26`;
it is what the recovery test at line 148 already calls.

- [ ] **Step 6: Run it to verify it fails**

Run: `cargo test --test live_executor the_last_fill_is_the_newest_row_not_the_first`
Expected: FAIL — 404 from the stub, or `last_fill` not found.

- [ ] **Step 7: Wire the stub path and confirm**

Run: `cargo test --test live_executor the_last_fill_is_the_newest_row_not_the_first`
Expected: PASS.

- [ ] **Step 8: Commit**

```bash
git add src/exchange/types.rs src/exchange/binance/parse.rs src/exchange/binance/executor.rs tests/live_executor.rs
git commit -m "feat(exchange): read the venue's last fill for a symbol"
```

---

### Task 2: One exit-booking path

**Files:**
- Modify: `src/agent/loop.rs` (`QueenLoop::guard_tick` body around lines 760-870; new method near `sync_venue_protection`)
- Test: `tests/loop.rs` (existing guard tests at 500 and 1622 are the regression guard)

**Interfaces:**
- Consumes: `Ledger::apply_fill`, `Memory::record_trade`, `Memory::record_partial_trade`, `Memory::append_calibration`, `Memory::open_thesis_by_coin`, `Memory::close_thesis`, `sync_venue_protection`, `metrics::brier`.
- Produces: `async fn QueenLoop::book_exit(&self, fill: &Fill, origin: &str) -> Decimal` — applies the fill, books the trade (partial when the position remains), scores the thesis, archives `calibration` and `fills`, closes the thesis when flat, syncs protection, and returns the realized cash delta.

- [ ] **Step 1: Write the failing test**

In `tests/loop.rs`:

```rust
#[tokio::test]
async fn book_exit_books_a_guard_close_once() {
    let memory = Arc::new(Memory::in_memory().unwrap());
    memory
        .upsert_thesis(&Thesis {
            id: 0, coin: "BTCUSDT".into(), side: "long".into(),
            thesis: "t".into(), invalidation: "i".into(),
            edge_class: "trend".into(), created: 0, closed: false, confidence: 0.6,
        })
        .unwrap();
    let exec = Arc::new(NoopExec);
    let queen = build(memory.clone(), Box::new(FakeMaker(QueenDecision::hold("x"))), exec, true);
    *queen.ledger.write().await = Ledger {
        cash: Decimal::from(1_000),
        margin_used: Decimal::ZERO,
        positions: HashMap::from([(
            "BTCUSDT".to_string(),
            position("BTCUSDT", Decimal::ONE, Decimal::from(100), Some(Decimal::from(90))),
        )]),
    };
    let fill = Fill {
        symbol: "BTCUSDT".into(), side: Side::Short, qty: Decimal::ONE,
        price: Decimal::from(95), fee: Decimal::new(5, 2), leverage: 1.0,
    };

    let pnl = queen.book_exit(&fill, "test").await;

    assert_eq!(pnl, Decimal::from(-5) - Decimal::new(5, 2));
    assert!(queen.ledger.read().await.positions.is_empty());
    assert_eq!(memory.closed_count().unwrap(), 1);
    assert_eq!(memory.calibration_rows(4).unwrap().len(), 1);
    assert_eq!(queen.marks.read().await.get("BTCUSDT"), Some(&Decimal::from(95)));
}

#[tokio::test]
async fn book_exit_persists_the_paper_snapshot() {
    // the same fixture on the default (paper) LoopConfig
    // after book_exit: memory.load_ledger("paper") is Some and the saved book
    // is flat with cash 1000 - 5 - 0.05
}
```

`book_exit` is private in `loop.rs` and `tests/loop.rs` is an integration test, so make it `pub` with the doc comment above. `QueenLoop` is already public and the tests drive its fields directly; a booking operation belongs on the type that owns the book.

- [ ] **Step 2: Run it to verify it fails**

Run: `cargo test --test loop book_exit_books_a_guard_close_once`
Expected: FAIL — no method `book_exit`.

- [ ] **Step 3: Implement `book_exit`**

Move the booking block out of `guard_tick` (from `let thesis = self.memory.open_thesis_by_coin(...)` through the `theses` archive write and `close_thesis`) into:

```rust
/// Book one exit fill: mark, ledger, trade row, calibration, archive,
/// thesis close, protection sync. Returns the realized cash delta.
///
/// A fill that leaves a position is a trim: it is attributed but does not
/// advance the evolution cadence or score the entry.
pub async fn book_exit(&self, fill: &Fill, origin: &str) -> Decimal {
    // 1. mark, when the price is real
    // 2. cash_before = self.ledger.read().await.cash
    // 3. apply_fill; on Err return Decimal::ZERO
    // 4. cash_after; pnl = cash_after - cash_before
    // 5. thesis = open_thesis_by_coin(symbol); edge = thesis.edge_class or "other"
    // 6. flat = !ledger.positions.contains_key(symbol)
    // 7. record_trade when flat, else record_partial_trade
    // 8. if flat && thesis.confidence > 0: calibration row, archive "calibration"
    //    with "exit": origin
    // 9. archive the theses close event when flat
    // 10. persist the paper ledger (save_ledger("paper", ...)) when
    //     self.cfg.mode == "paper" — the paper snapshot is otherwise lost on a
    //     recovered or reconciled close
    // 11. journal "guard"/"protection breached; closed" only when
    //     origin == "guard" (a recovered or reconciled close has its own row)
    // 12. publish "guard_close" only when origin == "guard"
    // 13. archive the fill row with "exit": origin
    // 14. close_thesis when flat
    // 15. sync_venue_protection(symbol) — always, with the post-fill book: a
    //     flat position passes qty 0, which `sync_protection` answers by
    //     cancelling the orphaned legs and placing nothing (see Task 4)
    // 16. pnl
}
```

Steps 10-12 are not optional polish: the current guard path does all three
(`loop.rs:826-834`, `857-863`, `864-871`). Dropping them would stop paper
snapshots for any close booked through recovery or reconcile, and would remove
the `guard_close` event the dashboard and the cooldown logic read.

- [ ] **Step 4: Replace the guard body with one call**

In `guard_tick`, delete the inlined booking and keep the pre-checks (position exists, qty non-zero, qty within the position). Replace with:

```rust
let pnl = self.book_exit(&fill, "guard").await;
tracing::debug!(symbol = %fill.symbol, pnl = %pnl, "guard close booked");
closed += 1;
```

The mark insert inside the guard (`fill.price > Decimal::ZERO`) moves into `book_exit`; remove it from `guard_tick`.

- [ ] **Step 5: Run the suite**

Run: `cargo test --test loop`
Expected: PASS, including `guard_tick_closes_breached_before_cycle` and the calibration assertion at line 500.

- [ ] **Step 6: Commit**

```bash
git add src/agent/loop.rs tests/loop.rs
git commit -m "refactor(loop): one path books an exit fill"
```

---

### Task 3: Recover a filled reduce-only order

**Files:**
- Modify: `src/agent/loop.rs` (order loop: capture `order_started_ms` before `self.exec.place(req)`, handle the `Err` branch; new method `recover_close`)
- Test: `tests/loop.rs`

**Interfaces:**
- Consumes: `Executor::last_fill` (Task 1), `QueenLoop::book_exit` (Task 2), `Side::exit_side`.
- Produces: `async fn QueenLoop::recover_close(&self, intent: &QueenIntent, since_ms: i64) -> bool` — true when an exit fill was booked.

- [ ] **Step 1: Write the failing tests**

Add a stub executor and a maker that closes:

```rust
struct FailingCloseExec {
    fill: Option<VenueFill>,
    orders: Mutex<Vec<OrderReq>>,
}

#[async_trait]
impl Executor for FailingCloseExec {
    async fn place(&self, req: OrderReq) -> Result<Fill, ExchangeError> {
        self.orders.lock().unwrap().push(req);
        Err(ExchangeError::Other(
            "binance /fapi/v1/order 400 Bad Request: {\"code\":-2022,\"msg\":\"ReduceOnly Order is rejected.\"}".into(),
        ))
    }
    async fn last_fill(&self, _symbol: &str) -> Result<Option<VenueFill>, ExchangeError> {
        Ok(self.fill.clone())
    }
}

#[tokio::test]
async fn a_rejected_reduce_only_close_is_booked_from_the_venue_fill() {
    let memory = Arc::new(Memory::in_memory().unwrap());
    memory
        .upsert_thesis(&Thesis {
            id: 0, coin: "BTCUSDT".into(), side: "long".into(),
            thesis: "t".into(), invalidation: "i".into(),
            edge_class: "trend".into(), created: 0, closed: false, confidence: 0.6,
        })
        .unwrap();
    let exec = Arc::new(FailingCloseExec {
        fill: Some(VenueFill {
            symbol: "BTCUSDT".into(), side: Side::Short, qty: Decimal::ONE,
            price: Decimal::from(95), fee: Decimal::new(5, 2),
            ts_ms: chrono::Utc::now().timestamp_millis(),
        }),
        orders: Mutex::new(Vec::new()),
    });
    let queen = build(
        memory.clone(),
        Box::new(FakeMaker(QueenDecision { actions: vec![close(1)], rationale: "x".into() })),
        exec,
        true,
    );
    *queen.ledger.write().await = Ledger {
        cash: Decimal::from(1_000), margin_used: Decimal::ZERO,
        positions: HashMap::from([(
            "BTCUSDT".to_string(),
            position("BTCUSDT", Decimal::ONE, Decimal::from(100), Some(Decimal::from(90))),
        )]),
    };

    queen.cycle(&StubVenue, Decimal::from(1_000)).await;

    assert!(queen.ledger.read().await.positions.is_empty(), "the close must land");
    assert_eq!(memory.closed_count().unwrap(), 1, "the trade must be recorded");
    assert_eq!(memory.calibration_rows(4).unwrap().len(), 1, "and scored");
    let vetoes = memory.recent_journal_kinds(&["code_veto"], 5).unwrap();
    assert!(
        !vetoes.iter().any(|e| e.text.contains("ReduceOnly")),
        "a filled close is not an exec error: {vetoes:?}"
    );
}

#[tokio::test]
async fn a_stale_last_fill_does_not_book_the_close() {
    // same fixture, but ts_ms = chrono::Utc::now().timestamp_millis() - 600_000
    // expect: the ledger still holds the position and the code_veto row exists
}

#[tokio::test]
async fn a_partial_recovery_does_not_close_the_thesis() {
    // same fixture, but the venue fill is qty 0.4 against a position of 1.0
    // expect: positions still holds 0.6, closed_count() == 0, the calibration
    //         row count is unchanged, and queen_trades holds one partial row
}
```

`close(1)` is the existing helper at `tests/loop.rs:293`; `position(...)` is at 340. Add `VenueFill` to the `autobees::exchange::types` import list at the top of `tests/loop.rs`.

- [ ] **Step 2: Run them to verify they fail**

Run: `cargo test --test loop a_rejected_reduce_only_close_is_booked_from_the_venue_fill`
Expected: FAIL — the ledger still holds the position.

- [ ] **Step 3: Implement `recover_close`**

```rust
/// A reduce-only order the venue rejected may already have filled. Believe
/// the venue's fill, not the error, when it is fresh and reduces this side.
async fn recover_close(&self, intent: &QueenIntent, since_ms: i64) -> bool {
    // coin → local position; no position means nothing to recover
    // last_fill(coin)? → None means no evidence, return false
    // reject when: ts_ms + 120s < since_ms (the trade's `time` is the venue's
    //              clock, `since_ms` is ours, and they are not identical),
    //              side != pos.side.exit_side(),
    //              qty > pos.qty.abs(), price <= ZERO
    // fill = Fill { qty: min(v.qty, pos.qty.abs()), leverage: pos.leverage, ... }
    // book_exit(&fill, "recovered"); journal "close_recovered" with price/qty; true
}
```

- [ ] **Step 4: Call it from the error branch**

Before `match self.exec.place(req).await {`, add:

```rust
let order_started_ms = chrono::Utc::now().timestamp_millis();
```

In the `Err(err)` arm, first:

```rust
if matches!(clamped.action, Action::Close | Action::Trim)
    && self.recover_close(&clamped, order_started_ms).await
{
    continue;
}
```

Keep the existing `reconcile_due`, `record_code_veto`, and archive lines after it — they now only run when recovery failed.

- [ ] **Step 5: Run the tests**

Run: `cargo test --test loop`
Expected: PASS, both new tests.

- [ ] **Step 6: Commit**

```bash
git add src/agent/loop.rs tests/loop.rs
git commit -m "fix(loop): book a reduce-only close the venue already filled"
```

---

### Task 4: Reconcile books what vanished, and never silently absorbs PnL

**Files:**
- Modify: `src/agent/loop.rs` (`reconcile`, inside the `exec_lock` block at 494-530)
- Test: `tests/loop.rs`

**Interfaces:**
- Consumes: `Executor::last_fill`, `QueenLoop::book_exit`, `Ledger::from_account`, `same_book`.
- Produces: `async fn QueenLoop::book_vanished(&self, local: &Ledger, account: &VenueAccount) -> Vec<String>` — symbols booked.

- [ ] **Step 1: Write the failing tests**

```rust
struct FlatAccountExec {
    fill: Option<VenueFill>,
}
#[async_trait]
impl Executor for FlatAccountExec {
    async fn place(&self, _req: OrderReq) -> Result<Fill, ExchangeError> {
        Err(ExchangeError::Other("no orders".into()))
    }
    fn has_venue(&self) -> bool { true }
    async fn account(&self) -> Result<Option<VenueAccount>, ExchangeError> {
        Ok(Some(VenueAccount {
            wallet: Decimal::from(975), equity: Decimal::from(975),
            positions: Vec::new(), orphan_orders: Vec::new(),
        }))
    }
    async fn last_fill(&self, _symbol: &str) -> Result<Option<VenueFill>, ExchangeError> {
        Ok(self.fill.clone())
    }
}

#[tokio::test]
async fn reconcile_books_a_position_the_venue_closed() {
    // local: BTC long 1 @ 100; account: flat; wallet 975 (a 25 loss)
    // last_fill: Some(short 1 @ 75, fee 0, ts=now)
    // after reconcile: closed_count == 1, cash == 975, positions empty,
    //                  no journal row containing "unbooked_pnl"
}

#[tokio::test]
async fn reconcile_without_a_fill_reports_unbooked_pnl() {
    // same, but last_fill: None
    // after reconcile: closed_count == 0, cash == 975,
    //                  a journal row contains "unbooked_pnl"
}

#[tokio::test]
async fn a_guard_close_is_not_booked_again_by_reconcile() {
    // local: flat (guard already booked); account: flat; wallet unchanged
    // after reconcile: closed_count == 0 and no new trade row
}

#[tokio::test]
async fn two_vanished_positions_are_not_attributed_to_one() {
    // local: BTC long 1 @ 100 and ETH short 1 @ 100; account: flat;
    // last_fill returns None for both; wallet 940 (a 60 loss)
    // after reconcile: closed_count == 0, cash == 940, and the journal names
    //                  BOTH symbols under one "unbooked_pnl" row with the total
}

#[tokio::test]
async fn booking_a_vanished_position_places_no_market_order() {
    // local: BTC long 1 @ 100; account: flat; last_fill: short 1 @ 75
    // after reconcile: the executor recorded no `place` call, only a
    //                  cancel-all protection sync for the flat coin
}
```

`reconcile` early-returns unless `cfg.mode == "live"`, so build these loops with
`LoopConfig { mode: "live".into(), ..LoopConfig::default() }` (not the `build`
helper's default) and call `queen.reconcile().await` directly. Add
`VenueAccount` to the `autobees::exchange::types` import list.

- [ ] **Step 2: Run to verify they fail**

Run: `cargo test --test loop reconcile_books_a_position_the_venue_closed`
Expected: FAIL — `closed_count` is 0.

- [ ] **Step 3: Implement `book_vanished`**

```rust
/// Book every local position the venue no longer holds, from the venue's
/// fill history. Returns the symbols booked. A position with no readable
/// fill is left to the caller's unbooked-PnL report.
async fn book_vanished(&self, local: &Ledger, account: &VenueAccount) -> Vec<String> {
    // for (symbol, pos) in &local.positions where account has no such symbol:
    //   last_fill(symbol) → Some(v) where v.side == pos.side.exit_side(),
    //   v.price > ZERO, v.ts_ms > 0
    //   book_exit(&Fill { qty: min(v.qty, pos.qty.abs()), leverage: pos.leverage, .. }, "reconcile")
    //   push symbol
}
```

**Invariant:** the book applied here makes the position flat before any
protection call, so `book_exit`'s `sync_venue_protection` sees `qty == 0` and
is cancel-only. That is what keeps the global constraint "a reconcile never
places a market order" true even though `BinanceExecutor::sync_protection`'s
stop-leg fallback is a reduce-only market order. To make the invariant
structural rather than incidental, the sync always runs with the post-fill
book: a flat position passes `qty == 0`, and `BinanceExecutor::sync_protection`
cancels the resting legs and returns before any placement (`executor.rs:779`).
The guard depends on that same call to clear the stop it just orphaned. Add
the test named in Step 1 for it.

- [ ] **Step 4: Call it inside the lock, before adoption**

Move the divergence `notes` computation (currently lines 468-492, before the
lock) to *after* the booking, then do this inside the
`let _exec = self.exec_lock.lock().await;` block, after the `same_book`
check:

```rust
let booked = self.book_vanished(&local, &account).await;
// The bookings changed the book, so the divergence notes and the unbooked
// report must read the post-booking book.
let local = self.ledger.read().await.clone();
let mut adopted = Ledger::from_account(&account);
let adopted_cash = adopted.cash;
// ... keep the local-stop merge and the write exactly as they are ...
*self.ledger.write().await = adopted;
// ... recompute `notes` here from the post-booking `local` and journal them ...
let delta = adopted_cash - local.cash;
let vanished_without_fill: Vec<&str> = local
    .positions
    .keys()
    .filter(|s| !account.positions.iter().any(|p| &p.symbol == *s))
    .map(String::as_str)
    .collect();
if !vanished_without_fill.is_empty() && !delta.is_zero() {
    let text = format!(
        "unbooked_pnl: {} closed at the venue without a readable fill; cash moved {}",
        vanished_without_fill.join(", "),
        delta
    );
    // journal "unbooked_pnl", alerts::send
}
```

`local` is shadowed after the booking, so `vanished_without_fill` is exactly
the positions that are still local-only. The aggregate-delta report names
every such symbol and the total: it never attributes the cash delta to one
symbol when more than one vanished.

The reordered `same_book` check still compares the current book to the
pre-booking `local`, so an order that filled mid-read still aborts the
reconcile.

- [ ] **Step 5: Run the tests**

Run: `cargo test --test loop`
Expected: PASS.

- [ ] **Step 6: Commit**

```bash
git add src/agent/loop.rs tests/loop.rs
git commit -m "fix(loop): reconcile books vanished positions and reports unbooked pnl"
```

---

### Task 5: A protection gap is visible

**Files:**
- Modify: `src/agent/loop.rs` (`reconcile`, after the book is written)
- Test: `tests/loop.rs`

**Interfaces:**
- Consumes: the adopted `Ledger`.
- Produces: a journal row of kind `reconcile` whose text is prefixed `protection_gap:`; one alert whose text is stable while the gap persists.

- [ ] **Step 1: Write the failing test**

```rust
#[tokio::test]
async fn an_adopted_position_without_a_stop_is_reported() {
    // account: ETH short 1.692, no stop/tp, wallet 1000
    // local: empty ledger
    // after reconcile: a journal row whose text contains "protection_gap"
}

#[tokio::test]
async fn the_same_gap_produces_stable_alert_text() {
    // two consecutive reconciles with the same unprotected position:
    // two journal rows, and both texts are byte-identical (symbols sorted),
    // so alerts::send's 10-minute dedupe suppresses the repeat
}
```

Build the loop with `mode: "live"` (as in Task 4) and call
`queen.reconcile().await` directly. Assert on the text, not the kind:
`recent_journal(10, None)` and `entry.text.contains("protection_gap")`.

- [ ] **Step 2: Run to verify it fails**

Run: `cargo test --test loop an_adopted_position_without_a_stop_is_reported`
Expected: FAIL — no such row.

- [ ] **Step 3: Implement**

After `*self.ledger.write().await = adopted;`:

```rust
let mut gaps: Vec<String> = self
    .ledger
    .read()
    .await
    .positions
    .values()
    .filter(|p| p.stop_px.is_none())
    .map(|p| p.symbol.clone())
    .collect();
// Sorted so the text is stable while the gap persists. `alerts::send`
// dedupes identical text for 10 minutes; an unstable order would defeat it.
gaps.sort();
if !gaps.is_empty() {
    let text = format!("protection_gap: {} held with no resting stop", gaps.join(", "));
    // journal "reconcile" with the text; alerts::send(&text)
    // Do NOT set reconcile_due: the periodic reconcile and the convergence
    // pass already retry, and a due flag would re-run this every guard tick
    // for as long as the gap exists.
}
```

The convergence pass already re-places a stop when the book has one; this reports the case where the book has none.

- [ ] **Step 4: Run the test**

Run: `cargo test --test loop an_adopted_position_without_a_stop_is_reported`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add src/agent/loop.rs tests/loop.rs
git commit -m "feat(loop): journal and alert a live protection gap"
```

---

### Task 6: Refuse a range chase

**Files:**
- Modify: `src/agent/channels.rs` (price-structure question)
- Modify: `src/agent/workers.rs` (`PROMPT_KEYS`)
- Modify: `src/agent/sizing.rs` (helper + constants + unit tests)
- Modify: `src/agent/loop.rs` (veto after the quorum verdict)
- Modify: `src/config.rs`, `src/agent/runtime.rs`, `src/agent/loop.rs` (`LoopConfig`)
- Test: `tests/loop.rs`

**Interfaces:**
- Consumes: `WorkerMemo.numbers["range_pos_1h"]`, `self.cfg.range_chase_low/high`.
- Produces:
  - `pub const RANGE_CHASE_LOW: f64 = 0.20;` and `RANGE_CHASE_HIGH: f64 = 0.80;`
  - `pub fn chase_into_range(coin: &str, memos: &[WorkerMemo], side: Side, low: f64, high: f64) -> Option<f64>`
  - `LoopConfig.range_chase_low: f64`, `LoopConfig.range_chase_high: f64`
  - `Config.agent_range_chase_low/high`, env `AGENT_RANGE_CHASE_LOW` / `AGENT_RANGE_CHASE_HIGH`.

- [ ] **Step 1: Write the failing unit tests**

In `src/agent/sizing.rs`:

```rust
fn memo(name: &str, coin: &str, key: &str, value: f64) -> WorkerMemo {
    WorkerMemo {
        name: name.into(), coin: coin.into(),
        numbers: HashMap::from([(key.to_string(), value)]),
        ..Default::default()
    }
}

#[test]
fn a_short_in_the_bottom_quintile_is_a_chase() {
    let memos = vec![memo("price-structure", "XRPUSDT", "range_pos_1h", 0.09)];
    assert_eq!(
        chase_into_range("XRPUSDT", &memos, Side::Short, 0.20, 0.80),
        Some(0.09)
    );
    let memos = vec![memo("price-structure", "XRPUSDT", "range_pos_1h", 0.21)];
    assert_eq!(chase_into_range("XRPUSDT", &memos, Side::Short, 0.20, 0.80), None);
}

#[test]
fn a_long_in_the_top_quintile_is_a_chase() {
    let memos = vec![memo("price-structure", "BTCUSDT", "range_pos_1h", 0.81)];
    assert_eq!(chase_into_range("BTCUSDT", &memos, Side::Long, 0.20, 0.80), Some(0.81));
    let memos = vec![memo("price-structure", "BTCUSDT", "range_pos_1h", 0.79)];
    assert_eq!(chase_into_range("BTCUSDT", &memos, Side::Long, 0.20, 0.80), None);
}

#[test]
fn a_missing_range_reading_is_not_a_chase() {
    let memos = vec![memo("price-structure", "BTCUSDT", "trend", -1.0)];
    assert_eq!(chase_into_range("BTCUSDT", &memos, Side::Short, 0.20, 0.80), None);
}
```

- [ ] **Step 2: Run to verify they fail**

Run: `cargo test --lib sizing::tests::a_short_in_the_bottom_quintile_is_a_chase`
Expected: FAIL — `cannot find function chase_into_range`.

- [ ] **Step 3: Implement the helper**

```rust
/// The 1h range position when a new entry on `side` is a chase into the
/// extreme of that range, else `None`. A price-structure memo that did not
/// report `range_pos_1h` is not a chase: missing evidence does not veto.
pub fn chase_into_range(
    coin: &str,
    memos: &[WorkerMemo],
    side: Side,
    low: f64,
    high: f64,
) -> Option<f64> {
    // one price-structure memo for `coin` with a finite range_pos_1h
    // (side == Short && pos <= low) || (side == Long && pos >= high) → Some(pos)
}
```

- [ ] **Step 4: Extend the worker contract**

`src/agent/channels.rs`, `PriceStructure` question — the metrics object becomes
`{"trend":1,"setup":1,"range_pos_1h":0.09}` and the text adds:
`range_pos_1h is the 1h range_position: 0 at the range low, 1 at the range high`.

`src/agent/workers.rs` — `const PROMPT_KEYS: [&str; 9]` gains `"range_pos_1h"`.

- [ ] **Step 5: Add the config**

`src/config.rs`, next to `agent_supersede_brier`:

```rust
pub agent_range_chase_low: f64,
pub agent_range_chase_high: f64,
```

Parse with `parse_or("AGENT_RANGE_CHASE_LOW", RANGE_CHASE_LOW)?` and
`parse_or("AGENT_RANGE_CHASE_HIGH", RANGE_CHASE_HIGH)?`, then reject nonsense:
if either is outside `0.0..=1.0`, or `low >= high`, fall back to the
constants. `LoopConfig` gains the two fields; `runtime.rs:578` maps them;
`LoopConfig::default()` uses the constants.

- [ ] **Step 6: Write the failing loop test**

In `tests/loop.rs`, modelled on `TwoAgreeOneOpposes` at 1704:

```rust
struct RangeLowShorts;

#[async_trait]
impl autobees::agent::workers::WorkerService for RangeLowShorts {
    async fn spawn(&self, spec: autobees::agent::workers::WorkerSpec, _ctx: &ToolCtx<'_>)
        -> autobees::agent::workers::WorkerMemo
    {
        let numbers = match spec.name.as_str() {
            "price-structure" => HashMap::from([
                ("trend".to_string(), -1.0),
                ("range_pos_1h".to_string(), 0.09),
            ]),
            "positioning" => HashMap::from([("funding_sign".to_string(), -1.0)]),
            _ => HashMap::from([("news_sentiment".to_string(), -1.0)]),
        };
        autobees::agent::workers::WorkerMemo {
            name: spec.name, findings: "stub".into(), numbers,
            confidence: 0.8, coin: spec.coin, ..Default::default()
        }
    }
}

#[tokio::test]
async fn a_short_at_the_range_low_is_vetoed() {
    let memory = Arc::new(Memory::in_memory().unwrap());
    let exec = Arc::new(RecordingExec {
        orders: Mutex::new(Vec::new()), decisions_at_call: Mutex::new(Vec::new()),
        memory: memory.clone(), price: Decimal::from(100),
    });
    let queen = build(
        memory.clone(),
        Box::new(FakeMaker(QueenDecision {
            actions: vec![open_short(50)], rationale: "short".into(),
        })),
        exec.clone(), true,
    )
    .with_workers(Arc::new(RangeLowShorts));

    queen.cycle(&StubVenue, Decimal::from(1_000)).await;

    assert!(exec.orders.lock().unwrap().is_empty(), "the chase must not be placed");
    let vetoes = memory.recent_journal_kinds(&["code_veto"], 5).unwrap();
    assert!(
        vetoes.iter().any(|e| e.text.contains("range extreme")),
        "the veto must name the range: {vetoes:?}"
    );
}
```

Add `open_short(size)` next to `open` at `tests/loop.rs:276` (same shape with
`side: Some(Side::Short)`).

The counter-test is the same fixture with `range_pos_1h = 0.35`; name it
`a_short_mid_range_is_not_vetoed` and assert `exec.orders` holds the order and
no `code_veto` row mentions the range. Write both tests in this step.

- [ ] **Step 7: Run to verify it fails**

Run: `cargo test --test loop a_short_at_the_range_low_is_vetoed`
Expected: FAIL — the order is placed.

- [ ] **Step 8: Implement the veto**

In `loop.rs`, inside the `if self.workers.is_some()` block, after the
`match sizing::verdict(...)` that ends in `TooWeak` (around line 1400), before
the block closes:

```rust
if matches!(intent.action, Action::Open | Action::Add) {
    let side = intent.side.unwrap_or(Side::Long);
    if let Some(pos) = sizing::chase_into_range(
        &coin, &memos, side, self.cfg.range_chase_low, self.cfg.range_chase_high,
    ) {
        let label = if side == Side::Short { "short" } else { "long" };
        self.record_code_veto(
            &coin,
            &format!("evidence veto: {label} at the range extreme ({pos:.2})"),
            decision_id,
        );
        continue;
    }
}
```

- [ ] **Step 9: Run the tests**

Run: `cargo test --lib sizing::tests` then `cargo test --test loop a_short_at_the_range_low_is_vetoed`
Expected: PASS, and the allowed-side counter-test places its order.

- [ ] **Step 10: Commit**

```bash
git add src/agent/channels.rs src/agent/workers.rs src/agent/sizing.rs src/agent/loop.rs src/config.rs src/agent/runtime.rs tests/loop.rs
git commit -m "feat(sizing): veto entries at the extreme of the 1h range"
```

---

### Task 7: The risk cap follows a degraded record

**Files:**
- Modify: `src/agent/memory.rs` (`calibration_hits`)
- Modify: `src/agent/loop.rs` (`effective_risk_cap`, used where `RiskContext` is built)
- Test: `tests/loop.rs`

**Interfaces:**
- Consumes: `Memory::calibration_summary`, `Memory::closed_count`, `evolution::supersede_due`.
- Produces: `fn QueenLoop::effective_risk_cap(&self) -> Decimal`, and `Memory::calibration_hits` — **temporary**: Task 9 replaces it with the pooled hit count and deletes it. Do not build anything else on it.

- [ ] **Step 1: Write the failing test**

```rust
#[tokio::test]
async fn a_zero_hit_record_halves_the_risk_cap() {
    let memory = Arc::new(Memory::in_memory().unwrap());
    for _ in 0..3 {
        memory.append_calibration(0.6, 0.0, 0.36).unwrap();
        memory.record_trade("BTCUSDT", "trend", Decimal::from(-10)).unwrap();
    }
    let exec = Arc::new(RecordingExec {
        orders: Mutex::new(Vec::new()),
        decisions_at_call: Mutex::new(Vec::new()),
        memory: memory.clone(),
        price: Decimal::from(100),
    });
    let queen = build(memory.clone(), Box::new(FakeMaker(QueenDecision {
        actions: vec![open(75)], rationale: "x".into() })), exec.clone(), true);

    // The loop's ledger starts empty (equity 0 skips the risk check), so the
    // fixture must set cash: `*queen.ledger.write().await = Ledger { cash:
    // 1_000, .. }`. Then 75 notional at 100 with the stop at 90 = 7.5 risk =
    // 0.75% of 1_000 equity: it fits the full 1% cap, not the halved 0.5%.
    queen.cycle(&StubVenue, Decimal::from(1_000)).await;

    assert!(exec.orders.lock().unwrap().is_empty(), "the halved cap must refuse it");
    let vetoes = memory.recent_journal_kinds(&["code_veto"], 5).unwrap();
    assert!(vetoes.iter().any(|e| e.text == "risk_too_high"), "{vetoes:?}");
}

#[tokio::test]
async fn a_winning_record_keeps_the_full_risk_cap() {
    // identical, but all three samples are append_calibration(0.6, 1.0, 0.16)
    // and record_trade(+10): the same 75-notional order must be PLACED.
}
```

- [ ] **Step 2: Run to verify it fails**

Run: `cargo test --test loop a_zero_hit_record_halves_the_risk_cap`
Expected: FAIL — the order is placed.

- [ ] **Step 3: Implement**

`src/agent/memory.rs`:

```rust
/// Calibration samples that resolved in the Queen's favour.
pub fn calibration_hits(&self) -> rusqlite::Result<i64> {
    let conn = self.guard();
    conn.query_row(
        "SELECT COUNT(*) FROM queen_calibration WHERE mode = ?1 AND realised > 0",
        params![self.mode],
        |row| row.get(0),
    )
}
```

`src/agent/loop.rs`:

```rust
/// The per-trade risk cap, halved while the record is degraded. A record of
/// 0 for 3 or more, or a Brier above the supersede threshold on enough
/// samples, means the Queen has not earned the full cap.
fn effective_risk_cap(&self) -> Decimal {
    let (samples, brier) = self.memory.calibration_summary().unwrap_or((0, 0.0));
    let closed = self.memory.closed_count().unwrap_or(0);
    let hits = self.memory.calibration_hits().unwrap_or(0);
    let degraded = evolution::supersede_due(
        brier,
        self.cfg.supersede_brier,
        samples,
        self.cfg.supersede_min_samples,
    ) || (closed >= 3 && hits == 0);
    if degraded { self.cfg.max_risk_pct / Decimal::TWO } else { self.cfg.max_risk_pct }
}
```

Use it where `RiskContext` is constructed (the `max_risk_pct: self.cfg.max_risk_pct` line around 1412):

```rust
max_risk_pct: self.effective_risk_cap(),
```

- [ ] **Step 4: Run the tests**

Run: `cargo test --test loop a_zero_hit_record_halves_the_risk_cap`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add src/agent/memory.rs src/agent/loop.rs tests/loop.rs
git commit -m "feat(loop): halve the risk cap while the record is degraded"
```

---

---

### Task 8: `Memory` carries a paper weight and pools calibration

**Sequencing:** the blend's live half must be true before it is given a vote,
so this task lands after Task 4. It is independent of Tasks 5-7.

**Files:**
- Modify: `src/agent/memory.rs` (`Memory` struct, constructors, `pooled_calibration`, unit tests)
- Modify: `src/config.rs` (`agent_paper_weight`)
- Modify: `src/main.rs` (`with_paper_weight` on the live handle)
- Test: `src/agent/memory.rs` unit tests

**Interfaces:**
- Consumes: `queen_calibration` rows for both modes; `Memory.mode`.
- Produces:
  - `pub struct CalibrationPool { pub live_samples: i64, pub live_hits: i64, pub live_brier: f64, pub paper_samples: i64, pub paper_hits: i64, pub paper_brier: f64, pub effective_samples: f64, pub effective_hits: f64, pub effective_brier: f64 }` — `#[derive(Debug, Clone, Copy, Default, PartialEq)]`
  - `pub fn Memory::with_paper_weight(self, weight: f64) -> Self`
  - `pub fn Memory::pooled_calibration(&self) -> rusqlite::Result<CalibrationPool>`
  - `Config.agent_paper_weight: f64`, env `AGENT_PAPER_WEIGHT`, default `0.3`.

- [ ] **Step 1: Write the failing tests**

In `src/agent/memory.rs` tests:

```rust
fn paper_and_live(dir: &std::path::Path) -> (Memory, Memory) {
    let path = dir.join("memory.sqlite");
    (
        Memory::open_with_mode(&path, "live").unwrap().with_paper_weight(0.3),
        Memory::open_with_mode(&path, "paper").unwrap(),
    )
}

#[test]
fn a_live_handle_blends_paper_at_the_configured_weight() {
    let dir = tempfile::tempdir().unwrap();
    let (live, paper) = paper_and_live(dir.path());
    for _ in 0..3 {
        live.append_calibration(0.6, 0.0, 0.36).unwrap();
    }
    for _ in 0..27 {
        paper.append_calibration(0.5, 1.0, 0.25).unwrap();
    }
    let pool = live.pooled_calibration().unwrap();
    assert_eq!(pool.live_samples, 3);
    assert_eq!(pool.paper_samples, 27);
    assert!((pool.effective_samples - 11.1).abs() < 1e-9, "{}", pool.effective_samples);
    assert!((pool.effective_brier - 0.2797297297).abs() < 1e-6, "{}", pool.effective_brier);
    assert!((pool.effective_hits - 8.1).abs() < 1e-9, "{}", pool.effective_hits);
}

#[test]
fn weight_zero_is_the_old_number() {
    // same fixture, but `Memory::open_with_mode(.., "live")` with no
    // with_paper_weight call: pooled == live-only (3, 0, 0.36)
}

#[test]
fn a_paper_handle_does_not_blend_itself() {
    // the paper handle (weight default 0.0) with the same rows:
    // pooled_samples == 27 and paper_samples == 27
}

#[test]
fn a_weight_above_one_is_clamped() {
    // with_paper_weight(5.0) then 27 paper rows: effective_samples == 30
    // (3 live + 1.0 * 27), not 138
}
```

- [ ] **Step 2: Run them to verify they fail**

Run: `cargo test --lib memory::tests::a_live_handle_blends_paper_at_the_configured_weight`
Expected: FAIL — no method `with_paper_weight`.

- [ ] **Step 3: Implement**

`Memory` gains `paper_weight: f64` (default `0.0` in both constructors).
`with_paper_weight` clamps to `0.0..=1.0`.

```rust
/// Samples, hits and mean Brier for one mode in a single read.
fn calibration_stats(&self, mode: &str) -> rusqlite::Result<(i64, i64, f64)> {
    let conn = self.guard();
    conn.query_row(
        "SELECT COUNT(*),
                COALESCE(SUM(CASE WHEN realised > 0 THEN 1 ELSE 0 END), 0),
                COALESCE(AVG(brier), 0)
         FROM queen_calibration WHERE mode = ?1",
        params![mode],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )
}

/// The live record with paper as a permanent weighted prior. A paper handle,
/// or a weight of zero, returns its own mode alone.
pub fn pooled_calibration(&self) -> rusqlite::Result<CalibrationPool> {
    // live = calibration_stats(&self.mode)
    // paper = if self.mode == "paper" || self.paper_weight == 0.0 { zeros }
    //         else { calibration_stats("paper") }
    // w = if self.mode == "paper" { 0.0 } else { self.paper_weight }
    // n_eff = live.0 as f64 + w * paper.0 as f64
    // brier_eff = if n_eff == 0.0 { 0.0 } else {
    //     (live.0 as f64 * live.2 + w * paper.0 as f64 * paper.2) / n_eff }
    // hits_eff = live.1 as f64 + w * paper.1 as f64
}
```

`src/config.rs`, next to `agent_supersede_brier`:

```rust
/// How much weight paper's calibration keeps in a live decision, forever.
pub agent_paper_weight: f64,
```

with `parse_or("AGENT_PAPER_WEIGHT", 0.3)?`, clamped to `0.0..=1.0`.

`src/main.rs:61`:

```rust
let memory = Arc::new(
    Memory::open_with_mode(Path::new(&db_path), &cfg.mode)?
        .with_paper_weight(cfg.agent_paper_weight),
);
```

- [ ] **Step 4: Run the tests**

Run: `cargo test --lib memory::tests`
Expected: PASS, including the existing `paper_and_live_memory_are_isolated`.

- [ ] **Step 5: Commit**

```bash
git add src/agent/memory.rs src/config.rs src/main.rs
git commit -m "feat(memory): pool paper calibration as a weighted prior"
```

---

### Task 9: The three consumers read the pooled record

**Files:**
- Modify: `src/agent/memory.rs` (`context_pack` calibration line)
- Modify: `src/agent/loop.rs` (`effective_risk_cap`, `maybe_evolve`)
- Test: `src/agent/memory.rs`, `tests/loop.rs`

**Interfaces:**
- Consumes: `Memory::pooled_calibration` (Task 8).
- Produces: `fn QueenLoop::evolution_inputs(&self) -> (u64, i64, f64)` — live closed trades, pooled samples, pooled Brier; used by both `evolution_due` call sites. Deletes `Memory::calibration_hits` (Task 7's pre-pooling path).

- [ ] **Step 1: Write the failing tests**

`src/agent/memory.rs`:

```rust
#[test]
fn the_pack_shows_the_paper_prior_beside_the_live_record() {
    // live: 3 rows (0.6, 0.0, 0.36); paper: 27 rows (0.5, 1.0, 0.25)
    // weight 0.3
    let pack = live.context_pack(None, 4_000, 0).unwrap();
    assert!(pack.contains("paper"), "{pack}");
    assert!(pack.contains("11.1"), "the effective sample count must be shown: {pack}");
    assert!(pack.contains("0.280"), "the pooled brier must be shown: {pack}");
}

#[test]
fn a_paper_handle_prints_the_old_calibration_line() {
    // paper handle, 27 rows: the line must read exactly
    // "CALIBRATION: 27 samples, mean brier 0.250" and contain no "paper"
}
```

`tests/loop.rs` — the behaviour the operator asked for:

```rust
#[tokio::test]
async fn paper_wins_keep_the_live_risk_cap_whole() {
    // 3 live zero-hit rows + 27 paper winning rows on the same DB,
    // live handle with weight 0.3: the 75-notional order from Task 7 is PLACED.
}

#[tokio::test]
async fn paper_degradation_can_force_a_live_playbook_proposal() {
    // 5 live closed trades (below the cadence minimum), 27 paper rows at
    // brier 0.40, weight 0.3, EvolvingMaker: one proposal is made because
    // the POOLED brier crosses supersede_brier while closed alone would not.
}
```

- [ ] **Step 2: Run them to verify they fail**

Run: `cargo test --test loop paper_wins_keep_the_live_risk_cap_whole`
Expected: FAIL — the cap is still halved by the live-only record.

- [ ] **Step 3: Implement**

`context_pack`, replacing the current two lines:

```rust
let pool = self.pooled_calibration()?;
if pool.paper_samples > 0 {
    out.push_str(&format!(
        "CALIBRATION: {:.1} effective samples (live {} + paper {} at weight {:.2}), \
         mean brier {:.3} | live-only {:.3}\n\n",
        pool.effective_samples, pool.live_samples, pool.paper_samples,
        self.paper_weight, pool.effective_brier, pool.live_brier
    ));
} else {
    out.push_str(&format!(
        "CALIBRATION: {} samples, mean brier {:.3}\n\n",
        pool.live_samples, pool.live_brier
    ));
}
```

`effective_risk_cap`:

```rust
let pool = self.memory.pooled_calibration().unwrap_or_default();
let closed = self.memory.closed_count().unwrap_or(0);
let samples = pool.effective_samples.round() as i64;
let degraded = evolution::supersede_due(
    pool.effective_brier,
    self.cfg.supersede_brier,
    samples,
    self.cfg.supersede_min_samples,
) || (closed >= 3 && pool.effective_hits < 0.5);
```

`maybe_evolve`, replacing `let (samples, brier) = self.memory.calibration_summary()...`.
Introduce one helper so the two `evolution_due` call sites cannot disagree
(`maybe_evolve` at `loop.rs:2113` and the "due" announcement in `cycle_with`
at `loop.rs:1944-1967`, which the first draft of this plan missed and which
still reads `calibration_summary`):

```rust
/// The inputs `evolution_due` is judged on: live closed trades for the
/// cadence, the pooled record for degradation.
fn evolution_inputs(&self) -> (u64, i64, f64) {
    let pool = self.memory.pooled_calibration().unwrap_or_default();
    let closed = u64::try_from(self.memory.closed_count().unwrap_or(0)).unwrap_or(0);
    (closed, pool.effective_samples.round() as i64, pool.effective_brier)
}
```

In `maybe_evolve`:

```rust
let (closed, samples, brier) = self.evolution_inputs();
```

In the `cycle_with` announcement block, the same three-line replacement, so
the `"playbook_change" { status: "due" }` event and the actual proposal are
decided by identical numbers.

`closed` stays live-only: the cadence is earned by live trades.

Finally, delete `Memory::calibration_hits` and its call from
`effective_risk_cap`: Task 7 added it as the pre-pooling path, and the pooled
`effective_hits` replaces it.

- [ ] **Step 4: Run the tests**

Run: `cargo test --lib memory::tests` then `cargo test --test loop`
Expected: PASS. The existing Task 7 test still halves the cap, because it has no paper rows.

- [ ] **Step 5: Commit**

```bash
git add src/agent/memory.rs src/agent/loop.rs tests/loop.rs
git commit -m "feat(loop): calibration, the prompt and the risk cap read the pooled record"
```

---

### Task 10: Paper's written lessons reach a live decision

**Files:**
- Modify: `src/agent/memory.rs` (`recent_lessons_any_mode`, `context_pack`)
- Test: `src/agent/memory.rs`

**Interfaces:**
- Consumes: `queen_journal` rows of kind `lesson`.
- Produces: `pub fn Memory::recent_lessons_any_mode(&self, n: usize) -> rusqlite::Result<Vec<JournalEntry>>` — the calling mode's lessons plus paper's, newest first.

- [ ] **Step 1: Write the failing tests**

```rust
#[test]
fn a_live_pack_reads_paper_lessons_but_not_paper_theses() {
    // paper handle: append_journal("lesson", None, "never short into support", "auto", None)
    //               and upsert_thesis(a paper thesis)
    // live handle on the same DB
    let pack = live.context_pack(None, 8_000, 0).unwrap();
    assert!(pack.contains("PAPER LESSONS"), "{pack}");
    assert!(pack.contains("never short into support"), "{pack}");
    assert!(!pack.contains("paper thesis"), "no paper thesis may cross: {pack}");
}

#[test]
fn a_paper_pack_does_not_get_a_paper_lessons_block() {
    // the paper handle's own pack contains the lesson under RECENT JOURNAL,
    // and no "PAPER LESSONS" header
}
```

- [ ] **Step 2: Run them to verify they fail**

Run: `cargo test --lib memory::tests::a_live_pack_reads_paper_lessons_but_not_paper_theses`
Expected: FAIL — the live pack has no lesson.

- [ ] **Step 3: Implement**

```rust
/// Lessons written by this mode and by paper. A lesson is a rule, not a
/// position, so it may cross; a thesis, trade or journal prose may not.
pub fn recent_lessons_any_mode(&self, n: usize) -> rusqlite::Result<Vec<JournalEntry>> {
    let conn = self.guard();
    let mut stmt = conn.prepare(
        "SELECT id, ts, kind, coin, text, tags, decision_id
         FROM queen_journal
         WHERE kind = 'lesson' AND mode IN (?1, ?2)
         ORDER BY id DESC LIMIT ?3",
    )?;
    let rows = stmt.query_map(
        params![self.mode, "paper", i64::try_from(n).unwrap_or(i64::MAX)],
        row_to_journal,
    )?;
    rows.collect()
}
```

In `context_pack`, after the playbook block and only when `self.mode != "paper"`:

```rust
let lessons = self.recent_lessons_any_mode(3).unwrap_or_default();
if !lessons.is_empty() {
    out.push_str("PAPER LESSONS (rules written in paper mode; not positions):\n");
    for lesson in &lessons {
        out.push_str(&format!("- {}\n", lesson.text));
    }
    out.push('\n');
}
```

The block sits before `OPEN THESES` so a tight budget keeps it; the truncation
at the end of the function still applies.

- [ ] **Step 4: Run the tests**

Run: `cargo test --lib memory::tests`
Expected: PASS, and `paper_and_live_memory_are_isolated` still passes (it asserts theses and journal counts, not lessons).

- [ ] **Step 5: Commit**

```bash
git add src/agent/memory.rs
git commit -m "feat(memory): show paper's written lessons to a live decision"
```

---

## Deferred (needs its own spec)

- **Exit policy.** Whether the 15m structure flip becomes a venue trailing stop, or a discretionary close is gated on the declared invalidation, changes how every trade behaves. It is a design decision with a backtest, not a bug fix.
- **Correlation cap.** A code-level "one correlated position per side" needs a beta definition and a book-level view in `physical_validate`.
- **Fee attribution.** Booking the entry fee on the trade row needs a stored entry fee per position and a schema change.

## Record repair (operator decision, not automated)

The live record is still wrong after these fixes: 4 trades instead of ≥7,
calibration 0/3 instead of ≈0/7. Two options, both mode-scoped so paper is
untouched:

1. **Backfill** from the demo account's income history, while it exists:

```sql
-- run after exporting /fapi/v1/income?incomeType=REALIZED_PNL&startTime=... for the run window
-- then insert one queen_trades row per matched close and one queen_calibration
-- row per close that had a thesis with a stated confidence
```

2. **Reset** the live rows and restart the record from a known baseline:

```sql
DELETE FROM queen_trades      WHERE mode = 'live';
DELETE FROM queen_calibration WHERE mode = 'live';
DELETE FROM queen_thesis      WHERE mode = 'live';
DELETE FROM queen_journal     WHERE mode = 'live';
DELETE FROM decisions         WHERE mode = 'live';
DELETE FROM queen_cycles      WHERE mode = 'live';
DELETE FROM queen_workers     WHERE mode = 'live';
DELETE FROM queen_worker_memos WHERE mode = 'live';
DELETE FROM queen_tool_stats  WHERE mode = 'live';
DELETE FROM meta WHERE key LIKE '%:live';
```

Whichever is chosen, record the decision in `docs/IMPLEMENTATION-STATUS.md`
so the discontinuity is visible next to the numbers that follow it.

## Definition of done

- `cargo test` passes, including the seven Review Focus tests.
- `cargo clippy --all-targets` reports no new warnings.
- A live boot reconciles without placing an order; `reconcile` on a flat
  venue with a local position either books a trade row or journals
  `unbooked_pnl`.
- A reduce-only close that the venue answers with `-2022` leaves the ledger
  flat, a trade row, and one calibration sample.
- A short with `range_pos_1h = 0.09` is refused with a `code_veto` naming the
  range; the same short at `0.35` is placed.
- A live prompt shows `11.1 effective samples (live 3 + paper 27 at weight
  0.30), mean brier 0.281` on the current data; the same prompt with
  `AGENT_PAPER_WEIGHT=0` shows `3 samples, mean brier 0.304`.
- Paper's written lessons appear under `PAPER LESSONS` in a live pack; no
  paper thesis, trade, or journal prose does.
