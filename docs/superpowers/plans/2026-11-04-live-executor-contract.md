# Live Executor Contract Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Make live mode place real market orders and real venue-side protection against the current Binance USDⓈ-M API, and stop the exit path from creating risk.

**Architecture:** The loop computes one exact base quantity from the decision mark and venue lot size; both executors trade that quantity. The live executor sends `MARKET` orders by `quantity`, sends protective legs to `/fapi/v1/algoOrder`, reads them from `/fapi/v1/openAlgoOrders`, and escalates a failed stop placement to a reduce-only close. Order outcomes are classified as ambiguous or refused, and only ambiguous ones are looked up.

**Tech Stack:** Rust 1.85 / edition 2024, tokio, reqwest, rust_decimal, axum (already a dependency; used here only as a test venue), serde_json.

**Spec:** `docs/superpowers/specs/2026-11-04-live-executor-contract-design.md`

## Global Constraints

- `POST /fapi/v1/order` takes `quantity`, never `quoteOrderQty`; `MARKET` requires `quantity`.
- Protective orders go to `POST /fapi/v1/algoOrder` with `algoType=CONDITIONAL`, `triggerPrice`, `closePosition=true`, `workingType=MARK_PRICE`, `clientAlgoId`. `closePosition=true` forbids `quantity` and `reduceOnly`.
- Protection is read from `GET /fapi/v1/openAlgoOrders` (`triggerPrice`, `orderType`, `algoStatus`) and cancelled with `DELETE /fapi/v1/algoOpenOrders?symbol=`.
- Client ids match `^[\.A-Z\:/a-z0-9_-]{1,36}$`.
- One-way mode, isolated margin only. The four live acks are unchanged.
- No new crate dependencies. `cargo fmt --check` and `cargo clippy --all-targets` must be clean.
- Paper and live must trade the same `qty` for the same intent.

## Review Focus

1. **Venue accepted the order but the response was lost** (timeout, reset, `5xx`): the engine must look the order up by client id, never send a second one. Owned by Task 3.
2. **`exchangeInfo` is unavailable at order time**: no order may be sent with a guessed lot size. Owned by Task 7.
3. **The stop leg is rejected after the old protection was cancelled**: the position must end flat or protected, never naked. Owned by Task 6.
4. **A close or trim arrives with no stated leverage**: no `marginType` or `leverage` call may be made on the way out. Owned by Task 4.
5. **The computed quantity rounds to zero or below `min_notional`**: the order must be vetoed before it reaches the venue. Owned by Task 1.

---

### Task 1: The order's unit is an exact base quantity

**Files:**
- Modify: `src/exchange/types.rs:123-144`
- Modify: `src/exec/sim.rs:71-116`
- Modify: `src/agent/guard.rs:63-76`
- Modify: `src/agent/loop.rs:1274-1277`, `src/agent/loop.rs:2600-2638`, `src/agent/loop.rs:538`
- Test: `tests/parity.rs:52-137`, `tests/binance.rs:138-207`, `tests/guard.rs:70-180`, `tests/loop.rs:192`

**Interfaces:**
- Produces: `OrderReq { symbol: String, side: Side, notional: Decimal, qty: Decimal, leverage: f64, client_order_id: Option<String>, stop_px: Option<Decimal>, take_profit_px: Option<Decimal>, reduce_only: bool }` — `qty` is the exact base quantity, `notional` is the intent record and margin basis.
- Produces: `fn to_order(intent: &QueenIntent, ledger: &Ledger, marks: &HashMap<String, Decimal>, venue: &dyn VenueView, client_order_id: Option<String>) -> Result<OrderReq, String>` (private to `loop.rs`). The client id stays a parameter: it is the idempotency key the timeout recovery depends on.
- Produces: `fn floor_to(value: Decimal, step: Decimal) -> Decimal` (private to `loop.rs`) — `(value / step).floor() * step`, reused by the trim and entry branches.
- Consumes: `VenueView::lot_size(&str) -> Decimal`, `VenueView::min_notional(&str) -> Decimal`.

- [ ] **Step 1: Write the failing test — paper fills the requested quantity even when the mark moved**

In `tests/parity.rs`, replace `paper_and_live_price_the_same_intent_identically` with a test where the request names `qty = 10` and the mark is `95`:

```rust
#[test]
fn paper_fills_the_quantity_the_intent_asked_for() {
    use autobees::exchange::types::{OrderReq, Side};
    use rust_decimal::Decimal;

    let marks = HashMap::from([("BTCUSDT".to_string(), Decimal::from(95))]);
    let paper = SimExecutor::new(marks).with_fee_bps(Decimal::from(4));
    let fill = futures_executor_block_on(paper.place(OrderReq {
        symbol: "BTCUSDT".into(),
        side: Side::Long,
        notional: Decimal::from(1_000),
        qty: Decimal::from(10),
        client_order_id: None,
        leverage: 5.0,
        stop_px: None,
        take_profit_px: None,
        reduce_only: false,
    }))
    .unwrap();

    assert_eq!(fill.qty, Decimal::from(10));
    assert_eq!(fill.price, Decimal::from(95));
    assert_eq!(fill.fee, Decimal::new(38, 2));
}
```

- [ ] **Step 2: Run it to confirm it fails**

Run: `cargo test --test parity paper_fills_the_quantity_the_intent_asked_for`
Expected: compile error, no field `qty` on `OrderReq`.

- [ ] **Step 3: Replace `reduce_qty` with `qty` and make `to_order` fallible**

In `src/exchange/types.rs`, rename the field and document it: `qty` is the exact base quantity for entries and reductions; `notional` is the intent record. In `src/exec/sim.rs`, set `let qty = req.qty;` and keep the defensive lot rounding (error when it rounds to zero). In `src/agent/guard.rs`, `close_order` sets `qty: pos.qty.abs()`.

In `src/agent/loop.rs`, `to_order` computes:

```rust
let coin = intent.coin.clone().ok_or_else(|| "no coin".to_string())?;
let mark = marks.get(&coin).copied().ok_or_else(|| format!("no mark for {coin}"))?;
let qty = match intent.action {
    Action::Close => ledger.positions.get(&coin).map(|p| p.qty.abs())
        .ok_or_else(|| format!("no {coin} position to close"))?,
    Action::Hold => return Err("a hold is not an order".into()),
    _ => {
        let notional = intent.size_usd.unwrap_or(Decimal::ZERO);
        floor_to(notional / mark, venue.lot_size(&coin))
    }
};
```

`floor_to(value, step)` is `if step <= 0 { value } else { (value / step).floor() * step }`, extracted so the trim and entry branches share it. The struct literal it returns keeps `client_order_id` from the new parameter and `notional` from `intent.size_usd`; do not drop the id while moving the body into the fallible form. Reject `qty <= 0` with `"quantity rounds below the venue step"`, and for non-`Close` actions reject `qty * mark < venue.min_notional(&coin)` with `"rounded size is under the venue minimum"`. For `Trim`, `min(qty, position qty)` as today.

At the call site (`loop.rs:1274`), replace the infallible call with:

```rust
let req = {
    let ledger = self.ledger.read().await;
    to_order(&clamped, &ledger, &marks, &venue_view, Some(client_order_id(decision_id, index)))
};
let req = match req {
    Ok(req) => req,
    Err(reason) => {
        if let Some(coin) = clamped.coin.as_deref() {
            self.record_code_veto(coin, &reason, decision_id);
        }
        continue;
    }
};
```

`venue_view` is the `LedgerVenue` value already built at `loop.rs:1087` in the same scope; `&LedgerVenue` coerces to `&dyn VenueView`.

- [ ] **Step 4: Add the rounding-veto unit test**

In the existing `#[cfg(test)] mod tests` at `src/agent/loop.rs:2640`, add `an_order_that_rounds_to_zero_is_refused`. Define a local `struct TestVenue;` implementing `VenueView` with `lot_size = 0.001`, `tick_size = 0.1`, `min_notional = 5`, `symbol_exists = true`, `position_qty = 0`, `position_mark = 0`, `position_side = None`, and assert:

```rust
let intent = open_intent("BTCUSDT", Decimal::from(6));
let err = to_order(&intent, &Ledger::default(), &marks, &TestVenue, None).unwrap_err();
assert!(err.contains("step"), "{err}");
```

`marks` maps `BTCUSDT` to `100000`; $6 / 100000 is 0.00006, which floors to zero at the venue's step. Add `fn open_intent(coin: &str, size_usd: Decimal) -> QueenIntent` beside the existing `exit_intent` — it sets `action: Action::Open`, `side: Some(Side::Long)`, `size_usd: Some(size_usd)`, `leverage: Some(2.0)` and the same `edge_class` the other helper uses.

- [ ] **Step 5: Update the existing call sites**

`tests/guard.rs` asserts on `order.reduce_qty` → `order.qty`. `tests/binance.rs` and `tests/parity.rs` construct `OrderReq` → supply `qty`. `tests/loop.rs:192` (the fake executor) → `qty: req.qty`.

- [ ] **Step 6: Run the suites**

Run: `cargo test --test parity --test binance --test guard --test loop`
Expected: all pass, including the new quantity test and the in-crate rounding test.

- [ ] **Step 7: Commit**

```bash
git add src/exchange/types.rs src/exec/sim.rs src/agent/guard.rs src/agent/loop.rs tests/parity.rs tests/binance.rs tests/guard.rs tests/loop.rs
git commit -m "refactor(exec): orders carry an exact base quantity"
```

---

### Task 2: A stub venue, and market entries by quantity

**Files:**
- Create: `tests/common/mod.rs`, `tests/common/venue.rs`
- Create: `tests/live_executor.rs`
- Modify: `src/exchange/binance/executor.rs:397-478`

**Interfaces:**
- Produces (test support): `VenueStub::start(overrides: Vec<(&'static str, u16, serde_json::Value)>) -> VenueStub`, `VenueStub::base(&self) -> String`, `VenueStub::requests(&self) -> Vec<Recorded>`, `Recorded { method: String, path: String, query: String, body: String }`.
- Produces: `fn market_body(req: &OrderReq, lot: Decimal) -> Result<String, ExchangeError>` in `executor.rs` — pure, returns the urlencoded body for `POST /fapi/v1/order`.
- Produces (test helpers, one definition each, reused by Tasks 3, 4, 6, 7): `fn entry_order() -> OrderReq`, `fn reduce_only_order(qty: Decimal) -> OrderReq`, `fn order_with_id(id: &str) -> OrderReq`.

- [ ] **Step 1: Build the stub venue**

`tests/common/venue.rs` serves a `Router` on a bound `127.0.0.1:0` listener with `axum::serve`, records every request, and answers from a default table overridden by `overrides` (matched on the path, consumed once, in order):

| Path | Default reply |
|---|---|
| `/fapi/v1/time` | `{"serverTime": <now ms>}` |
| `/fapi/v1/exchangeInfo` | one `BTCUSDT` PERPETUAL with `LOT_SIZE.stepSize=0.001`, `PRICE_FILTER.tickSize=0.1`, `MIN_NOTIONAL.notional=5` |
| `/fapi/v1/marginType` | `{}` |
| `/fapi/v1/leverageBracket` | `[{"symbol":"BTCUSDT","brackets":[{"notionalFloor":0,"notionalCap":1000000,"initialLeverage":20}]}]` |
| `/fapi/v1/leverage` | `{"leverage":5}` |
| `/fapi/v1/order` (POST) | `{"orderId":1,"status":"FILLED","executedQty":"10","avgPrice":"100"}` |
| `/fapi/v1/userTrades` | `[{"commission":"0.04","commissionAsset":"USDT"}]` |
| anything else | `{}` |

`tests/common/mod.rs` is `pub mod venue;` — the subdirectory keeps Cargo from building it as its own test binary.

Overrides are per-path queues, not a single global queue: each path has a `VecDeque`, a request pops its path's front, and the last entry repeats. That is what lets Task 3 script `503` then `200` on the same path, and Task 7 keep answering `500` for all three of `get_public`'s attempts.

- [ ] **Step 2: Write the failing test — an entry is a quantity order**

In `tests/live_executor.rs`:

```rust
mod common;

use autobees::exchange::binance::BinanceExecutor;
use autobees::exchange::rate_limit::RateLimiter;
use autobees::exchange::types::{Executor, OrderReq, Side};
use rust_decimal::Decimal;
use std::sync::Arc;

#[tokio::test]
async fn a_market_entry_is_a_quantity_order() {
    let stub = common::venue::VenueStub::start(vec![]);
    let exec = BinanceExecutor::with_limiter(
        stub.base(), "key", "secret", "isolated", Arc::new(RateLimiter::unlimited()),
    );
    let fill = exec
        .place(OrderReq {
            symbol: "BTCUSDT".into(),
            side: Side::Long,
            notional: Decimal::from(1_000),
            qty: Decimal::from(10),
            client_order_id: Some("ab7-0".into()),
            leverage: 5.0,
            stop_px: None,
            take_profit_px: None,
            reduce_only: false,
        })
        .await
        .unwrap();

    let order = stub
        .requests()
        .into_iter()
        .find(|r| r.method == "POST" && r.path == "/fapi/v1/order")
        .expect("an order was posted");
    assert!(order.body.contains("type=MARKET"));
    assert!(order.body.contains("quantity=10"));
    assert!(order.body.contains("newClientOrderId=ab7-0"));
    assert!(order.body.contains("newOrderRespType=RESULT"));
    assert!(!order.body.contains("quoteOrderQty"));
    assert_eq!(fill.qty, Decimal::from(10));
    assert_eq!(fill.price, Decimal::from(100));
    assert_eq!(fill.fee, Decimal::new(4, 2));
}
```

- [ ] **Step 3: Run it to confirm it fails**

Run: `cargo test --test live_executor a_market_entry_is_a_quantity_order`
Expected: FAIL — the body contains `quoteOrderQty=1000`, not `quantity=10`.

- [ ] **Step 4: Implement `market_body` and use it**

In `executor.rs`, build `market_body(req, lot)`:

```
symbol={symbol}&side={BUY|SELL}&type=MARKET&quantity={round_step(qty, lot)}&newOrderRespType=RESULT
```

append `&reduceOnly=true` when `req.reduce_only`, and `&newClientOrderId={cid}` when present. Return `ExchangeError::Other` for a zero quantity. Reuse the existing `round_step` rather than writing a second floor. `place` calls `prepare` then posts this body to `/fapi/v1/order`; the timeout-recovery branch and the fill/fee handling are unchanged.

- [ ] **Step 5: Add the reduction test**

In the same file, a second test asserts the body for `qty = 0.0628696712440265478442974668`, `reduce_only: true`, lot `0.001`, contains `quantity=0.062`, `reduceOnly=true`, and no `quoteOrderQty`.

- [ ] **Step 6: Run it to confirm it passes**

Run: `cargo test --test live_executor`
Expected: PASS, 2 tests.

- [ ] **Step 7: Commit**

```bash
git add tests/common tests/live_executor.rs src/exchange/binance/executor.rs
git commit -m "fix(exchange): send market orders by base quantity"
```

---

### Task 3: Ambiguous outcomes are looked up, exit orders are identifiable

**Files:**
- Modify: `src/exchange/types.rs:156-165`
- Modify: `src/exchange/binance/executor.rs:198-222`, `src/exchange/binance/executor.rs:434-444`
- Modify: `src/agent/guard.rs:63-76`, `src/agent/guard.rs:112`
- Modify: `src/agent/loop.rs:538`
- Test: `tests/live_executor.rs`, `tests/guard.rs`

**Interfaces:**
- Produces: `ExchangeError::Transport(String)`; `ExchangeError::is_ambiguous(&self) -> bool` true for `Timeout` and `Transport`.
- Produces: `fn close_order(pos: &Position, mark: Decimal, client_order_id: String) -> OrderReq`.
- Consumes: `VenueStub` from Task 2.

- [ ] **Step 1: Write the failing test — a 5xx is recovered, not retried blind**

```rust
#[tokio::test]
async fn a_5xx_after_the_order_was_sent_is_looked_up_not_resent() {
    let stub = common::venue::VenueStub::start(vec![
        ("/fapi/v1/order", 503, serde_json::json!({"msg": "unavailable"})),
        ("/fapi/v1/order", 200, serde_json::json!({
            "orderId": 9, "status": "FILLED", "executedQty": "10", "avgPrice": "100"
        })),
    ]);
    let exec = /* as in Task 2 */;
    let fill = exec.place(order_with_id("ab7-1")).await.unwrap();

    let calls: Vec<_> = stub.requests().into_iter()
        .filter(|r| r.path == "/fapi/v1/order").collect();
    assert_eq!(calls[0].method, "POST");
    assert_eq!(calls[1].method, "GET");
    assert!(calls[1].query.contains("origClientOrderId=ab7-1"));
    assert_eq!(fill.qty, Decimal::from(10));
}
```

- [ ] **Step 2: Run it to confirm it fails**

Run: `cargo test --test live_executor a_5xx_after_the_order_was_sent_is_looked_up_not_resent`
Expected: FAIL — `place` returns the 503 error and no `GET` is recorded.

- [ ] **Step 3: Implement the classification**

In `types.rs`, add `Transport(String)` and `is_ambiguous`. In `signed()`, map a `reqwest` send failure to `Transport` (keep the timeout message), a `5xx` status to `Transport(format!("binance {path} {status}: {body}"))`, and leave `4xx` as `Other`. In `place`, replace `Err(ExchangeError::Timeout(msg))` with:

```rust
Err(err) if err.is_ambiguous() => match &req.client_order_id {
    Some(cid) => self.recover_order(&req.symbol, cid).await?,
    None => return Err(err),
},
```

- [ ] **Step 4: Give guard and flatten orders an id**

`close_order(pos, mark, client_order_id: String)` sets `client_order_id: Some(...)`. Then update both call sites so the tree compiles:

- `src/agent/guard.rs:112` — `let id = format!("abg{}{}", &pos.symbol[..pos.symbol.len().min(16)], chrono::Utc::now().timestamp_millis()); self.exec.place(close_order(pos, mark, id)).await`.
- `src/agent/loop.rs:538` — the same, with the `abf` prefix and `position.symbol.as_str()`.

Both ids satisfy `^[\.A-Z\:/a-z0-9_-]{1,36}$`: `abg` + at most 16 + 13 = 32 characters.

Add to `tests/guard.rs`:

```rust
#[test]
fn a_guard_close_is_identifiable_at_the_venue() {
    let order = close_order(&long, Decimal::from(90), "abgBTCUSDT1".into());
    assert_eq!(order.client_order_id.as_deref(), Some("abgBTCUSDT1"));
    assert!(order.reduce_only);
}
```

- [ ] **Step 5: Run both suites**

Run: `cargo test --test live_executor --test guard`
Expected: PASS.

- [ ] **Step 6: Commit**

```bash
git add src/exchange/types.rs src/exchange/binance/executor.rs src/agent/guard.rs src/agent/loop.rs tests/live_executor.rs tests/guard.rs
git commit -m "fix(exchange): recover ambiguous order outcomes, identify exit orders"
```

---

### Task 4: Exits never touch margin type or leverage

**Files:**
- Modify: `src/exchange/binance/executor.rs:397-400`
- Test: `tests/live_executor.rs`

**Interfaces:**
- Consumes: `OrderReq.reduce_only`, `VenueStub`.

- [ ] **Step 1: Write the failing test**

```rust
#[tokio::test]
async fn a_reduce_only_order_never_changes_leverage() {
    let stub = common::venue::VenueStub::start(vec![]);
    let exec = /* as in Task 2 */;
    exec.place(reduce_only_order(Decimal::from(10))).await.unwrap();

    let paths: Vec<_> = stub.requests().into_iter().map(|r| r.path).collect();
    assert!(!paths.iter().any(|p| p == "/fapi/v1/leverage"));
    assert!(!paths.iter().any(|p| p == "/fapi/v1/marginType"));
    assert!(paths.iter().any(|p| p == "/fapi/v1/order"));
}

#[tokio::test]
async fn an_entry_still_prepares_the_symbol() {
    let stub = common::venue::VenueStub::start(vec![]);
    let exec = /* as in Task 2 */;
    exec.place(entry_order()).await.unwrap();
    let paths: Vec<_> = stub.requests().into_iter().map(|r| r.path).collect();
    assert!(paths.iter().any(|p| p == "/fapi/v1/marginType"));
    assert!(paths.iter().any(|p| p == "/fapi/v1/leverage"));
}
```

- [ ] **Step 2: Run to confirm the first fails**

Run: `cargo test --test live_executor a_reduce_only_order_never_changes_leverage`
Expected: FAIL — `/fapi/v1/leverage` is recorded.

- [ ] **Step 3: Guard `prepare`**

In `place`:

```rust
let effective = if req.reduce_only {
    req.leverage
} else {
    self.prepare(&req.symbol, req.notional, req.leverage).await?
};
```

`prepare`'s doc comment gains one line: a reduction never mutates the position's margin or leverage.

- [ ] **Step 4: Run**

Run: `cargo test --test live_executor`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add src/exchange/binance/executor.rs tests/live_executor.rs
git commit -m "fix(exchange): never change leverage on the way out of a position"
```

---

### Task 5: Protection is an algo order, and the engine can read it back

**Files:**
- Modify: `src/exchange/binance/executor.rs:345-369`, `src/exchange/binance/executor.rs:480-544`
- Modify: `src/exchange/binance/parse.rs:231-332`, `src/exchange/binance/parse.rs:469-514` (the two inline tests that still build `stopPrice` payloads)
- Test: `tests/binance.rs`, `tests/live_executor.rs`

**Interfaces:**
- Produces: `pub fn protective_body(symbol: &str, side: Side, kind: &str, trigger: Decimal, tick: Decimal, client_id: &str) -> Result<String, String>`.
- Produces: `pub fn parse_algo_orders(value: &Value) -> Result<Vec<RestingOrder>, String>`; `RestingOrder` keeps its shape (`symbol`, `kind`, `stop_px`).
- Consumes: `VenueStub`.

- [ ] **Step 1: Write the failing test — the body is an algo order**

```rust
#[test]
fn a_protective_order_is_an_algo_order() {
    use autobees::exchange::binance::executor::protective_body;
    use autobees::exchange::types::Side;
    let body = protective_body(
        "BTCUSDT", Side::Long, "STOP_MARKET",
        Decimal::from(90), Decimal::new(1, 1), "abpBTC1S",
    ).unwrap();
    assert!(body.contains("algoType=CONDITIONAL"));
    assert!(body.contains("type=STOP_MARKET"));
    assert!(body.contains("triggerPrice=90"));
    assert!(body.contains("closePosition=true"));
    assert!(body.contains("workingType=MARK_PRICE"));
    assert!(body.contains("clientAlgoId=abpBTC1S"));
    assert!(!body.contains("stopPrice"));
}
```

- [ ] **Step 2: Run it to confirm it fails**

Run: `cargo test --test binance a_protective_order_is_an_algo_order`
Expected: FAIL — no `protective_body` in scope.

- [ ] **Step 3: Implement the body builder and the placement path**

`protective_body` rounds `trigger` down to `tick`, rejects a zero result, and renders `algoType=CONDITIONAL&symbol=..&side={SELL|BUY}&type={kind}&triggerPrice={t}&closePosition=true&workingType=MARK_PRICE&clientAlgoId={id}`. `place_protective` takes a client id, reads the tick from the existing `filters()` lookup (Task 7 replaces that lookup), and posts this body to `/fapi/v1/algoOrder`.

- [ ] **Step 4: Write the failing adoption test**

In `tests/binance.rs`:

```rust
#[test]
fn open_algo_orders_are_read_as_protection() {
    use autobees::exchange::binance::parse::parse_algo_orders;
    let value = json!([
        {"symbol":"ETHUSDT","orderType":"STOP_MARKET","algoStatus":"NEW","triggerPrice":"2700.0"},
        {"symbol":"ETHUSDT","orderType":"TAKE_PROFIT_MARKET","algoStatus":"NEW","triggerPrice":"2400.0"},
        {"symbol":"ETHUSDT","orderType":"STOP_MARKET","algoStatus":"CANCELLED","triggerPrice":"1.0"},
        {"symbol":"BTCUSDT","orderType":"LIMIT","algoStatus":"NEW","triggerPrice":"0"}
    ]);
    let orders = parse_algo_orders(&value).unwrap();
    assert_eq!(orders.len(), 2);
    assert_eq!(orders[0].stop_px, Decimal::from(2700));
}
```

- [ ] **Step 5: Implement `parse_algo_orders` and switch the reads**

Map `orderType` `STOP`/`STOP_MARKET` → `RestingKind::Stop`, `TAKE_PROFIT`/`TAKE_PROFIT_MARKET` → `TakeProfit`; skip rows whose `algoStatus` is not `NEW`/`PARTIALLY_FILLED`; parse `triggerPrice` as a string (falling back to a number) and skip a row whose trigger is missing, unparseable, or non-positive. `account()` calls `/fapi/v1/openAlgoOrders` instead of `/fapi/v1/openOrders`. Delete `parse_open_orders`.

Migrate the two inline tests at `src/exchange/binance/parse.rs:469-514`: `open_orders_keep_only_stops_and_take_profits` becomes `algo_orders_keep_only_stops_and_take_profits` with `orderType`/`triggerPrice`/`algoStatus` rows, and `the_account_carries_the_resting_protection_and_the_orphans` passes an `openAlgoOrders`-shaped array as its third argument. The tree does not compile until these are converted with the function.

- [ ] **Step 6: Write the failing sync test**

```rust
#[tokio::test]
async fn a_sync_cancels_then_places_both_legs() {
    let stub = common::venue::VenueStub::start(vec![]);
    let exec = /* as in Task 2 */;
    exec.sync_protection(
        "BTCUSDT", Side::Long, Decimal::from(10),
        Some(Decimal::from(90)), Some(Decimal::from(120)),
    ).await.unwrap();

    let requests = stub.requests();
    let cancel = requests.iter().position(|r| r.method == "DELETE" && r.path == "/fapi/v1/algoOpenOrders")
        .expect("cancel first");
    let first_post = requests.iter().position(|r| r.method == "POST" && r.path == "/fapi/v1/algoOrder")
        .expect("a leg was placed");
    assert!(cancel < first_post);
    let legs: Vec<_> = requests.iter().filter(|r| r.path == "/fapi/v1/algoOrder").collect();
    assert_eq!(legs.len(), 2);
    assert!(legs[0].body.contains("type=STOP_MARKET"));
    assert!(legs[1].body.contains("type=TAKE_PROFIT_MARKET"));
    assert_ne!(legs[0].body, legs[1].body);
}
```

- [ ] **Step 7: Implement the sync sequence (without escalation yet)**

`sync_protection`:
1. `DELETE /fapi/v1/algoOpenOrders?symbol={symbol}`, tolerating `-2011`.
2. Return `Ok(())` when `qty <= 0`.
3. Place the stop leg when `stop_px` is `Some`, then the take-profit leg when `take_profit_px` is `Some`, each with `clientAlgoId = abp{symbol[0..16]}{unix_ms}{S|T}`.
4. Update the module doc: one authority for protection, expressed as algo orders.

- [ ] **Step 8: Run**

Run: `cargo test --test binance --test live_executor`
Expected: PASS.

- [ ] **Step 9: Commit**

```bash
git add src/exchange/binance/executor.rs src/exchange/binance/parse.rs tests/binance.rs tests/live_executor.rs
git commit -m "feat(exchange): place and adopt protection as algo orders"
```
---

### Task 6: A failed stop never leaves a naked position

**Files:**
- Modify: `src/exchange/binance/executor.rs:512-544`
- Test: `tests/live_executor.rs`

**Interfaces:**
- Consumes: `place(OrderReq)` on `self`, `market_body`'s `reduce_only` path.

- [ ] **Step 1: Write the failing test**

```rust
#[tokio::test]
async fn a_stop_that_cannot_be_placed_flattens_the_position() {
    let stub = common::venue::VenueStub::start(vec![
        ("/fapi/v1/algoOrder", 400, serde_json::json!({"code": -1102, "msg": "bad"})),
        ("/fapi/v1/algoOrder", 400, serde_json::json!({"code": -1102, "msg": "bad"})),
        ("/fapi/v1/algoOrder", 400, serde_json::json!({"code": -1102, "msg": "bad"})),
    ]);
    let exec = /* as in Task 2 */;
    let err = exec.sync_protection(
        "BTCUSDT", Side::Long, Decimal::from(10), Some(Decimal::from(90)), None,
    ).await.unwrap_err();
    assert!(err.to_string().contains("stop"), "{err}");

    let close = stub.requests().into_iter()
        .filter(|r| r.method == "POST" && r.path == "/fapi/v1/order")
        .find(|r| r.body.contains("reduceOnly=true"))
        .expect("the position was closed");
    assert!(close.body.contains("quantity=10"));
}

#[tokio::test]
async fn a_take_profit_that_cannot_be_placed_does_not_close_the_position() {
    let stub = common::venue::VenueStub::start(vec![
        ("/fapi/v1/algoOrder", 200, serde_json::json!({"algoId": 1})),
        ("/fapi/v1/algoOrder", 400, serde_json::json!({"code": -1102})),
        ("/fapi/v1/algoOrder", 400, serde_json::json!({"code": -1102})),
        ("/fapi/v1/algoOrder", 400, serde_json::json!({"code": -1102})),
    ]);
    let exec = /* as in Task 2 */;
    exec.sync_protection(
        "BTCUSDT", Side::Long, Decimal::from(10),
        Some(Decimal::from(90)), Some(Decimal::from(120)),
    ).await.unwrap();
    assert!(!stub.requests().iter()
        .any(|r| r.path == "/fapi/v1/order" && r.body.contains("reduceOnly=true")));
}
```

- [ ] **Step 2: Run to confirm the first fails**

Run: `cargo test --test live_executor a_stop_that_cannot_be_placed_flattens_the_position`
Expected: FAIL — no `/fapi/v1/order` close is posted.

- [ ] **Step 3: Implement the retry and escalation**

Add `async fn place_leg(&self, symbol, side, kind, trigger, suffix) -> Result<(), ExchangeError>`, retrying three times on `429`, `418`, `5xx`, and `Transport`, using the existing `backoff(attempt)`. In `sync_protection`, if the stop leg still fails and `qty > 0`:

```rust
let close = OrderReq { symbol: symbol.into(), side: side.exit_side(), notional: qty * trigger_or_mark, qty, leverage: 1.0,
    client_order_id: Some(format!("abp{}{}X", &symbol[..symbol.len().min(16)], local_ms())),
    stop_px: None, take_profit_px: None, reduce_only: true };
let outcome = self.place(close).await;
return Err(ExchangeError::Other(match outcome {
    Ok(_) => format!("stop not placed for {symbol}; position closed reduce-only"),
    Err(err) => format!("stop not placed for {symbol}; reduce-only close also failed: {err}"),
}));
```

`trigger_or_mark` is the requested stop when present, otherwise a notional placeholder is acceptable because `qty` is the sizing unit (use `qty * stop` when present, `qty` otherwise). A failed take-profit leg logs a warning and returns `Ok(())`.

- [ ] **Step 4: Run**

Run: `cargo test --test live_executor`
Expected: PASS, including both new tests.

- [ ] **Step 5: Commit**

```bash
git add src/exchange/binance/executor.rs tests/live_executor.rs
git commit -m "fix(exchange): escalate a failed stop placement to a reduce-only close"
```

---

### Task 7: The lot size is never guessed

**Files:**
- Modify: `src/exchange/binance/executor.rs:43-105`, `src/exchange/binance/executor.rs:224-254`, `src/exchange/binance/executor.rs:345-369`, `src/exchange/binance/executor.rs:409-425`
- Modify: `src/exec/mod.rs:46-52`
- Test: `tests/live_executor.rs`, `tests/binance.rs`

**Interfaces:**
- Produces: `BinanceExecutor::with_limiter(base, key, secret, margin_mode, limiter, lot_sizes: HashMap<String, Decimal>) -> Self`.
- Produces: `fn lot_size(&self, symbol: &str) -> Result<Decimal, ExchangeError>`; `fn tick_size(&self, symbol: &str) -> Result<Decimal, ExchangeError>`.
- Consumes: the boot `lot_sizes` map already passed to `build_executor`.

- [ ] **Step 1: Write the failing test**

```rust
#[tokio::test]
async fn an_unknown_lot_size_refuses_the_order() {
    let stub = common::venue::VenueStub::start(vec![
        ("/fapi/v1/exchangeInfo", 500, serde_json::json!({"msg": "down"})),
    ]);
    let exec = BinanceExecutor::with_limiter(
        stub.base(), "key", "secret", "isolated",
        Arc::new(RateLimiter::unlimited()), std::collections::HashMap::new(),
    );
    let err = exec.place(entry_order()).await.unwrap_err();
    assert!(err.to_string().contains("lot"), "{err}");
    assert!(!stub.requests().iter().any(|r| r.path == "/fapi/v1/order"));
}
```

- [ ] **Step 2: Run to confirm it fails**

Run: `cargo test --test live_executor an_unknown_lot_size_refuses_the_order`
Expected: compile error — `with_limiter` takes five arguments.

- [ ] **Step 3: Implement the lookup order and remove the guesses**

`lot_size`: filter cache → boot map → `exchangeInfo` (populating both caches) → `Err("no lot size for {symbol}")`. `tick_size`: cache → `exchangeInfo` → `Err`. Concretely, `filters` becomes `async fn filters(&self, symbol: &str) -> Result<(Decimal, Decimal), ExchangeError>` (cache, then one `exchangeInfo` fetch, then error); `lot_size` checks the boot map before calling it; `tick_size` calls it directly. Delete the `Decimal::new(1, 3)` / `Decimal::new(1, 2)` fallbacks in `place` and `place_protective`. `build_executor` passes `lot_sizes` into `with_limiter`; `BinanceExecutor::new` passes an empty map. Update the doc comment on `build_executor` to say the map is both paper's rounding rule and live's offline fallback.

- [ ] **Step 4: Run**

Run: `cargo test --test live_executor --test binance --test live_switch`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add src/exchange/binance/executor.rs src/exec/mod.rs tests/live_executor.rs
git commit -m "fix(exchange): resolve lot size from instruments, never guess"
```

---

### Task 8: Verification sweep and demo checklist

**Files:**
- Modify: `docs/superpowers/specs/2026-11-04-live-executor-contract-design.md` (status line only)

- [ ] **Step 1: Run the whole suite and the linters**

```bash
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
```

Expected: formatted, no warnings, every test passes (the pre-change baseline was 213 tests).

- [ ] **Step 2: Check the live path by eye against the constraint list**

Read `src/exchange/binance/executor.rs` start to finish and confirm: no `quoteOrderQty`, no `stopPrice`, no `allOpenOrders`, no `openOrders`, no `0.001`/`0.01` fallback, no `prepare` on a reduction. Each is a grep:

```bash
grep -n "quoteOrderQty\|stopPrice\|allOpenOrders\|openOrders\|Decimal::new(1, 3)\|Decimal::new(1, 2)" src/exchange/binance/executor.rs
```

Expected: no match at all — `openAlgoOrders` does not contain the substring `openOrders`.

- [ ] **Step 3: Record the demo probe as the pre-flight gate**

Append to the design doc, under "Verification before the first real order", that the probe runs with `BINANCE_DEMO_API_BASE=https://demo-fapi.binance.com`, demo keys, `MODE=live`, and that a failure at any of the four steps stops the live rollout. Mark the document's status line `approved; implementation complete, demo probe pending`.

- [ ] **Step 4: Commit**

```bash
git add docs/superpowers/specs/2026-11-04-live-executor-contract-design.md
git commit -m "docs: gate live rollout on the demo contract probe"
```
