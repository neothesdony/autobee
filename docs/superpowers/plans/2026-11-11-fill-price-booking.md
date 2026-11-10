# Fill-Price Booking Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Make every fill either bookable at a venue-derived price or explicitly unbookable, so a filled order is never reported as a failed one.

**Architecture:** The executor resolves a fill's price through a fixed cascade that ends at the order's own trade rows (`/fapi/v1/userTrades`), then returns a dedicated `ExchangeError::FilledWithoutPrice` when every source is silent. The cycle matches that variant, forces a reconcile, journals an `unbooked_fill` row and alerts — and never writes a fill or a thesis it cannot price.

**Tech Stack:** Rust 2024, `rust_decimal`, `async_trait`, `axum` venue stub for integration tests, React/TypeScript dashboard.

**Spec:** `docs/superpowers/specs/2026-11-11-fill-price-booking-design.md`

## Global Constraints

- Edition 2024, `rust-version = "1.85"`, `unsafe_code = "warn"`.
- `cargo clippy --all-targets -- -D warnings` must be clean (clippy `all` and `pedantic` are warnings).
- `cargo test --all-targets` must pass; baseline is 586 passed / 49 suites at
  the time of writing (re-measure after the "Before the first task" commit and
  use that number in the final gate).
- Comments describe the logic and the venue fact behind it, not the change's history.
- Conventional commit messages, one commit per task.

## Before the first task

The working tree already carries uncommitted changes in `src/config.rs` and
`src/exchange/binance/executor.rs` (venue base-URL validation and transport
error text). Commit or stash them first, so Task 1's commit contains only the
fill-price change. The line numbers below refer to the working tree with those
changes applied.

## Review Focus

1. **A foreign `orderId` in the trade rows.** A venue that ignores the query parameter returns older orders; blending them would price this fill at another trade's price. Test: `parse_order_trades` with `orderId: 9` rows interleaved.
2. **A partial fill.** The trade rows can sum to a different quantity than the order reports. The order's quantity is authoritative; only the price is weighted. Test: `the_orders_quantity_wins_over_the_trade_rows` (order reports 6, rows sum 10), plus the zero-quantity case in Review Focus 3.
3. **`status: FILLED` with `executedQty: 0`.** A contradictory acknowledgement must be resolved from the order read and then the trade rows, not refused as "filled nothing". Test: `a_filled_ack_with_no_executed_quantity_is_priced_from_the_trades`.
4. **Commission in a non-quote asset.** It must stay in `fees.other` and never be silently dropped; the existing fee test and the new summary test both pin it.
5. **Normal-path cost.** A priced acknowledgement must not make an extra `/fapi/v1/userTrades` call. Test: `a_market_entry_is_a_quantity_order` asserts exactly one trade read (the commission one).

---

### Task 1: Resolve a fill's price from the order's trade rows

**Files:**
- Modify: `src/exchange/binance/parse.rs` (add `TradeSummary`, `parse_order_trades`; make `parse_user_trades_fee` delegate)
- Modify: `src/exchange/binance/executor.rs:399-435` (replace `recover_fill` with `resolve_fill`; add `order_trades`)
- Modify: `src/exchange/binance/executor.rs:632-641` (call the resolver, including when `status == "FILLED"` and `executedQty == 0`)
- Test: `src/exchange/binance/parse.rs` (`mod tests`, import list at line 492)
- Test: `tests/live_executor.rs` (after `a_filled_order_without_an_ack_price_is_read_back`, line 192)

**Interfaces:**
- Produces: `pub struct TradeSummary { pub qty: Decimal, pub notional: Decimal, pub fees: Fees }`
- Produces: `impl TradeSummary { pub fn average_price(&self) -> Option<Decimal> }`
- Produces: `pub fn parse_order_trades(value: &Value, order_id: Option<i64>, quote: &str) -> Result<TradeSummary, String>`
- Produces: `BinanceExecutor::resolve_fill(&self, symbol: &str, client_order_id: Option<&str>, ack: OrderFill) -> OrderFill` (private; best-effort, never errors)
- Produces: `BinanceExecutor::order_trades(&self, symbol: &str, order_id: i64) -> Result<TradeSummary, ExchangeError>` (private)
- `parse_user_trades_fee(&Value, &str) -> Result<Fees, String>` keeps its signature.

- [ ] **Step 1: Write the failing parser tests**

Add to `src/exchange/binance/parse.rs` in `mod tests`, and extend the `use super::{...}` list at line 492 with `Fees` and `parse_order_trades`:

```rust
    use super::{
        Fees, RestingKind, assemble_account, parse_account, parse_algo_orders, parse_dual_side,
        parse_funding_income, parse_order_fill, parse_order_trades, parse_position_risk,
        parse_quote_volumes, parse_user_trade, parse_user_trades_fee,
    };
```

```rust
#[test]
fn an_orders_trade_rows_price_the_fill_and_exclude_other_orders() {
    let value = json!([
        {"orderId": 7, "qty": "4", "price": "100",
         "commission": "0.02", "commissionAsset": "USDT"},
        {"orderId": 9, "qty": "100", "price": "50",
         "commission": "9", "commissionAsset": "USDT"},
        {"orderId": 7, "qty": "6", "price": "101",
         "commission": "0.03", "commissionAsset": "USDT"}
    ]);

    let summary = parse_order_trades(&value, Some(7), "USDT").unwrap();

    assert_eq!(summary.qty, Decimal::from(10));
    assert_eq!(summary.average_price(), Some(Decimal::new(1006, 1)));
    assert_eq!(summary.fees.quote, Decimal::new(5, 2));
    assert!(summary.fees.other.is_empty());
}

#[test]
fn an_empty_trade_list_has_no_average_price() {
    let summary = parse_order_trades(&json!([]), Some(7), "USDT").unwrap();

    assert_eq!(summary.qty, Decimal::ZERO);
    assert_eq!(summary.average_price(), None);
    assert_eq!(summary.fees, Fees::default());
}
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cargo test --lib parse::tests`
Expected: FAIL — the two new tests report `cannot find function parse_order_trades`; the rest of the module passes.

- [ ] **Step 3: Implement `TradeSummary` and `parse_order_trades`**

In `src/exchange/binance/parse.rs`, above `parse_user_trades_fee`:

```rust
/// One order's execution rows, aggregated for pricing and commission.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TradeSummary {
    /// Total base quantity across the rows that name a price.
    pub qty: Decimal,
    /// Sum of `price * qty` across those rows, in the quote asset.
    pub notional: Decimal,
    /// Commission charged, split by asset.
    pub fees: Fees,
}

impl TradeSummary {
    /// The quantity-weighted average price, when the rows can produce one.
    #[must_use]
    pub fn average_price(&self) -> Option<Decimal> {
        (!self.qty.is_zero() && self.notional > Decimal::ZERO)
            .then(|| self.notional / self.qty)
    }
}

/// `/fapi/v1/userTrades` → the order's executed quantity, notional and fees.
///
/// Rows are filtered by `orderId` when both the row and the caller name one:
/// the query parameter is the caller's request, not a guarantee from the
/// venue, and an unfiltered response would price this fill at another order's
/// trade. Rows without a quantity or price still contribute their commission,
/// because the commission fields are independent of the execution fields.
pub fn parse_order_trades(
    value: &Value,
    order_id: Option<i64>,
    quote: &str,
) -> Result<TradeSummary, String> {
    let rows = value.as_array().ok_or("userTrades: not an array")?;
    let mut summary = TradeSummary::default();
    for row in rows {
        let foreign = order_id
            .zip(row["orderId"].as_i64())
            .is_some_and(|(wanted, seen)| seen != wanted);
        if foreign {
            continue;
        }
        let amount = dec(&row["commission"]).unwrap_or(Decimal::ZERO);
        let asset = row["commissionAsset"].as_str().unwrap_or_default();
        if asset == quote {
            summary.fees.quote += amount;
        } else if !amount.is_zero() {
            summary.fees.other.push(format!("{amount} {asset}"));
        }
        let qty = dec(&row["qty"]).unwrap_or(Decimal::ZERO);
        let price = dec(&row["price"]).unwrap_or(Decimal::ZERO);
        if qty > Decimal::ZERO && price > Decimal::ZERO {
            summary.qty += qty;
            summary.notional += qty * price;
        }
    }
    Ok(summary)
}
```

Replace the body of `parse_user_trades_fee` with the delegation, keeping its doc comment:

```rust
pub fn parse_user_trades_fee(value: &Value, quote: &str) -> Result<Fees, String> {
    parse_order_trades(value, None, quote).map(|summary| summary.fees)
}
```

- [ ] **Step 4: Run the parser tests**

Run: `cargo test --lib parse::tests`
Expected: PASS. Then run the pre-existing fee test: `cargo test --lib fees_come_from_the_trade_rows`
Expected: PASS — its rows carry no `qty`/`price` and must still sum the commission.

- [ ] **Step 5: Write the failing integration tests**

Add to `tests/live_executor.rs` after `a_filled_order_without_an_ack_price_is_read_back`:

```rust
/// Both the acknowledgement and the order read can omit a price. The trade
/// rows are the venue's own execution record, so they price the fill; the
/// same rows then supply the commission.
#[tokio::test]
async fn an_ack_and_a_read_without_a_price_are_priced_from_the_trade_rows() {
    let stub = VenueStub::start(vec![
        (
            "/fapi/v1/order",
            200,
            serde_json::json!({
                "orderId": 7, "status": "FILLED",
                "executedQty": "10", "price": "0.0000"
            }),
        ),
        (
            "/fapi/v1/userTrades",
            200,
            serde_json::json!([
                {"orderId": 7, "qty": "4", "price": "100",
                 "commission": "0.02", "commissionAsset": "USDT"},
                {"orderId": 7, "qty": "6", "price": "101",
                 "commission": "0.03", "commissionAsset": "USDT"}
            ]),
        ),
    ])
    .await;
    let exec = executor_for(&stub);

    let fill = exec.place(entry_order()).await.unwrap();

    assert_eq!(fill.qty, Decimal::from(10));
    assert_eq!(fill.price, Decimal::new(1006, 1));
    assert_eq!(fill.fee, Decimal::new(5, 2));
    let trades: Vec<_> = stub
        .requests()
        .into_iter()
        .filter(|r| r.path == "/fapi/v1/userTrades")
        .collect();
    assert_eq!(trades.len(), 2, "one price read, one commission read");
    assert!(
        trades[0].query.contains("orderId=7"),
        "{}",
        trades[0].query
    );
}

/// A failed order read is not a failed fill: the acknowledgement already said
/// the order filled, so the trade rows still price it.
#[tokio::test]
async fn a_failed_order_read_still_prices_the_fill_from_the_trades() {
    let stub = VenueStub::start(vec![
        (
            "/fapi/v1/order",
            200,
            serde_json::json!({
                "orderId": 7, "status": "FILLED",
                "executedQty": "10", "price": "0.0000"
            }),
        ),
        (
            "/fapi/v1/order",
            503,
            serde_json::json!({"msg": "unavailable"}),
        ),
        (
            "/fapi/v1/userTrades",
            200,
            serde_json::json!([
                {"orderId": 7, "qty": "10", "price": "100",
                 "commission": "0.04", "commissionAsset": "USDT"}
            ]),
        ),
    ])
    .await;
    let exec = executor_for(&stub);

    let fill = exec.place(entry_order()).await.unwrap();

    assert_eq!(fill.price, Decimal::from(100));
    let orders: Vec<_> = stub
        .requests()
        .into_iter()
        .filter(|r| r.path == "/fapi/v1/order")
        .collect();
    assert_eq!(orders.len(), 2, "one order, one failed read: {orders:?}");
    assert_eq!(orders[0].method, "POST");
    assert_eq!(orders[1].method, "GET");
}

/// The order's executed quantity is authoritative. The trade rows price the
/// fill; they do not resize it, or a stale row would book a position larger
/// than the order placed.
#[tokio::test]
async fn the_orders_quantity_wins_over_the_trade_rows() {
    let stub = VenueStub::start(vec![
        (
            "/fapi/v1/order",
            200,
            serde_json::json!({
                "orderId": 7, "status": "FILLED",
                "executedQty": "6", "price": "0.0000"
            }),
        ),
        (
            "/fapi/v1/userTrades",
            200,
            serde_json::json!([
                {"orderId": 7, "qty": "4", "price": "100",
                 "commission": "0.02", "commissionAsset": "USDT"},
                {"orderId": 7, "qty": "6", "price": "101",
                 "commission": "0.03", "commissionAsset": "USDT"}
            ]),
        ),
    ])
    .await;
    let exec = executor_for(&stub);

    let fill = exec.place(entry_order()).await.unwrap();

    assert_eq!(fill.qty, Decimal::from(6), "the order's quantity is used");
    assert_eq!(fill.price, Decimal::new(1006, 1), "the rows price it");
}

/// A `FILLED` acknowledgement with no executed quantity is still a fill. The
/// order read and, when that is also empty, the trade rows supply the number.
#[tokio::test]
async fn a_filled_ack_with_no_executed_quantity_is_priced_from_the_trades() {
    let stub = VenueStub::start(vec![
        (
            "/fapi/v1/order",
            200,
            serde_json::json!({
                "orderId": 7, "status": "FILLED",
                "executedQty": "0", "price": "0.0000"
            }),
        ),
        (
            "/fapi/v1/userTrades",
            200,
            serde_json::json!([
                {"orderId": 7, "qty": "10", "price": "100",
                 "commission": "0.04", "commissionAsset": "USDT"}
            ]),
        ),
    ])
    .await;
    let exec = executor_for(&stub);

    let fill = exec.place(entry_order()).await.unwrap();

    assert_eq!(fill.qty, Decimal::from(10));
    assert_eq!(fill.price, Decimal::from(100));
}
```

Add one assertion to the existing `a_market_entry_is_a_quantity_order`, after the `fill.fee` assertion:

```rust
    let trades = stub
        .requests()
        .into_iter()
        .filter(|r| r.path == "/fapi/v1/userTrades")
        .count();
    assert_eq!(trades, 1, "a priced ack must not read the trades");
```

- [ ] **Step 6: Run the integration tests to verify they fail**

Run: `cargo test --test live_executor`
Expected: the four new tests FAIL — the first and third with `order for BTCUSDT has no recoverable fill price`, the fourth with `order filled nothing (status FILLED)` (its `executedQty` is 0, so `place` refuses before recovery), the second with a transport error; `a_market_entry_is_a_quantity_order` PASSES.

- [ ] **Step 7: Implement `order_trades` and `resolve_fill`, and wire `place` to them**

In `src/exchange/binance/executor.rs`, replace the body of `recover_fill` with `resolve_fill` (keep the surrounding impl):

```rust
    /// Resolve a fill the acknowledgement could not price, best-effort.
    ///
    /// The acknowledgement already proved the order filled, so a failed read
    /// is not a reason to discard it. Try the order read, then the order's own
    /// trade rows, and return whatever price was learned. The caller decides
    /// what an unresolved fill means; this function never errors, so a
    /// transport failure on one source cannot hide a fill the next can price.
    ///
    /// Each read is bounded by `ORDER_TIMEOUT` and this runs under the
    /// execution lock, so the worst case is a bounded delay, not a hang.
    async fn resolve_fill(
        &self,
        symbol: &str,
        client_order_id: Option<&str>,
        mut ack: crate::exchange::binance::parse::OrderFill,
    ) -> crate::exchange::binance::parse::OrderFill {
        if ack.price > Decimal::ZERO {
            return ack;
        }
        let key = match (client_order_id, ack.order_id) {
            (Some(client_id), _) => Some(format!("origClientOrderId={client_id}")),
            (None, Some(order_id)) => Some(format!("orderId={order_id}")),
            (None, None) => None,
        };
        if let Some(key) = key {
            let read = self
                .read_order(symbol, &key)
                .await
                .and_then(|value| parse_order_fill(&value).map_err(ExchangeError::Other));
            match read {
                Ok(read) => {
                    if read.qty > Decimal::ZERO {
                        ack.qty = read.qty;
                    }
                    if !read.status.is_empty() {
                        ack.status = read.status;
                    }
                    if ack.order_id.is_none() {
                        ack.order_id = read.order_id;
                    }
                    if read.price > Decimal::ZERO {
                        ack.price = read.price;
                        tracing::warn!(
                            symbol,
                            order_id = ?ack.order_id,
                            price = %ack.price,
                            "recovered fill price from the order read"
                        );
                        return ack;
                    }
                }
                Err(err) => tracing::warn!(symbol, %err, "order read failed"),
            }
        }
        if let Some(order_id) = ack.order_id {
            match self.order_trades(symbol, order_id).await {
                Ok(trades) => {
                    if ack.qty <= Decimal::ZERO {
                        ack.qty = trades.qty;
                    }
                    if let Some(price) = trades.average_price() {
                        ack.price = price;
                        tracing::warn!(
                            symbol,
                            order_id,
                            price = %price,
                            "recovered fill price from the order's trade rows"
                        );
                    }
                }
                Err(err) => tracing::warn!(symbol, order_id, %err, "order trades unreadable"),
            }
        }
        ack
    }

    /// The trade rows the venue recorded for one order.
    async fn order_trades(
        &self,
        symbol: &str,
        order_id: i64,
    ) -> Result<crate::exchange::binance::parse::TradeSummary, ExchangeError> {
        let query = format!("symbol={symbol}&orderId={order_id}");
        let value = self
            .signed(SignedMethod::Get, "/fapi/v1/userTrades", &query)
            .await?;
        parse_order_trades(&value, Some(order_id), "USDT").map_err(ExchangeError::Other)
    }
```

Update the import at the top of `executor.rs` (lines 9-13) to include `parse_order_trades`:

```rust
use crate::exchange::binance::parse::{
    assemble_account, parse_brackets, parse_dual_side, parse_exchange_info, parse_funding_income,
    parse_leverage, parse_order_fill, parse_order_trades, parse_user_trade,
    parse_user_trades_fee,
};
```

In `place`, replace the recovery block:

```rust
        let order = parse_order_fill(&value).map_err(ExchangeError::Other)?;
        // A market-order acknowledgement can report the fill quantity without
        // a price, and can even report `FILLED` with no quantity. Either shape
        // is still a fill. Resolve it from the order read, then the trade rows,
        // before treating a real fill as an error and leaving the position
        // naked.
        let unresolved = order.price <= Decimal::ZERO
            && (order.qty > Decimal::ZERO || order.status == "FILLED");
        let order = if unresolved {
            self.resolve_fill(&req.symbol, req.client_order_id.as_deref(), order)
                .await
        } else {
            order
        };
```

Leave the existing `order.qty <= 0` and `order.price <= 0` checks unchanged; this task keeps the current "order filled at no price" error text.

- [ ] **Step 8: Run the integration tests again**

Run: `cargo test --test live_executor`
Expected: PASS — all four new tests plus the pre-existing suite.

- [ ] **Step 9: Run the full executor and parser suites**

Run: `cargo test --lib exchange::binance` and `cargo test --test live_executor`
Expected: PASS.

- [ ] **Step 10: Commit**

```bash
git add src/exchange/binance/parse.rs src/exchange/binance/executor.rs tests/live_executor.rs
git commit -m "fix(exchange): price a fill from the order's trade rows"
```

---

### Task 2: Make an unpriced fill a typed outcome the cycle reconciles

**Files:**
- Modify: `src/exchange/types.rs:170-193` (`ExchangeError`)
- Modify: `src/exchange/binance/executor.rs:566-584` (add `FilledWithoutPrice` arms to `retryable` and `duplicate_client_id`)
- Modify: `src/exchange/binance/executor.rs` (return the variant from `place`)
- Modify: `src/agent/execute.rs:691-737` (match the variant before the generic error branch)
- Modify: `dashboard/src/components/EvidenceColumn.tsx:46-58` and `:60-88`
- Test: `tests/live_executor.rs` (new test after Task 1's)
- Test: `tests/loop.rs` (after `a_refused_venue_protection_is_journaled_not_hidden`)

**Interfaces:**
- Consumes: `place()` returning `Err(ExchangeError::FilledWithoutPrice { symbol, qty, status })`.
- Produces: journal kind `"unbooked_fill"`; bus event `"unbooked_fill"` with `{coin, reason}`.

- [ ] **Step 1: Add the variant and the two exhaustive-match arms**

In `src/exchange/types.rs`, add to `ExchangeError` after `Transport`:

```rust
    /// The order filled, but no source could price it. This is not a rejected
    /// order: the position may exist at the venue, so the caller must re-read
    /// the account before doing anything else.
    #[error("order for {symbol} filled {qty} but the venue reported no price (status {status})")]
    FilledWithoutPrice {
        symbol: String,
        qty: Decimal,
        status: String,
    },
```

Two exhaustive matches over `ExchangeError` in `src/exchange/binance/executor.rs`
(`retryable` at 568 and `duplicate_client_id` at 578) have no wildcard and stop
compiling when the variant lands. Add the same arm to both. This outcome cannot
reach the algo-leg path, and it is fully known, so it is never retryable:

```rust
        // A fully-known fill outcome never comes from the algo-leg path.
        ExchangeError::FilledWithoutPrice { .. } => false,
```

- [ ] **Step 2: Verify the tree compiles**

Run: `cargo build --all-targets`
Expected: PASS.

- [ ] **Step 3: Write the failing executor test**

Add to `tests/live_executor.rs`:

```rust
/// The last resort is the order's trade rows. When even they are empty, the
/// fill is unbookable and must be reported as such: a fill is not a rejection.
#[tokio::test]
async fn a_fill_no_source_can_price_is_a_typed_outcome() {
    let stub = VenueStub::start(vec![
        (
            "/fapi/v1/order",
            200,
            serde_json::json!({
                "orderId": 7, "status": "FILLED",
                "executedQty": "10", "price": "0.0000"
            }),
        ),
        ("/fapi/v1/userTrades", 200, serde_json::json!([])),
    ])
    .await;
    let exec = executor_for(&stub);

    let err = exec.place(entry_order()).await.unwrap_err();

    match err {
        ExchangeError::FilledWithoutPrice {
            symbol,
            qty,
            status,
        } => {
            assert_eq!(symbol, "BTCUSDT");
            assert_eq!(qty, Decimal::from(10));
            assert_eq!(status, "FILLED");
        }
        other => panic!("expected FilledWithoutPrice, got {other:?}"),
    }
}
```

Add `ExchangeError` to the `tests/live_executor.rs` import from `autobees::exchange::types` (line 14).

- [ ] **Step 4: Run the test to verify it fails**

Run: `cargo test --test live_executor a_fill_no_source_can_price`
Expected: FAIL — `place` still returns `Other("order filled at no price (status FILLED)")`, so the match arm panics.

- [ ] **Step 5: Return the variant from `place`**

In `executor.rs::place`, replace the price check:

```rust
        if order.price <= Decimal::ZERO {
            return Err(ExchangeError::FilledWithoutPrice {
                symbol: req.symbol,
                qty: order.qty,
                status: order.status,
            });
        }
```

- [ ] **Step 6: Run the test to verify it passes**

Run: `cargo test --test live_executor a_fill_no_source_can_price`
Expected: PASS.

- [ ] **Step 7: Write the failing loop test**

Add to `tests/loop.rs` after `a_refused_venue_protection_is_journaled_not_hidden`. It uses the existing `build`, `FakeMaker`, `open`, and `StubVenue` helpers.

```rust
/// A fill the venue cannot price is not a placement failure. The book must not
/// pretend the position does not exist: reconcile is forced, the outcome is
/// journalled under its own kind, and no thesis is written for an entry that
/// was never booked.
struct UnpricedFillExec {
    orders: Mutex<Vec<OrderReq>>,
}

#[async_trait]
impl Executor for UnpricedFillExec {
    async fn place(&self, req: OrderReq) -> Result<Fill, ExchangeError> {
        self.orders.lock().unwrap().push(req.clone());
        Err(ExchangeError::FilledWithoutPrice {
            symbol: req.symbol,
            qty: req.qty,
            status: "FILLED".into(),
        })
    }
}

#[tokio::test]
async fn an_unpriced_fill_is_not_booked_and_is_journalled_as_unbooked() {
    let memory = Arc::new(Memory::in_memory().unwrap());
    let exec = Arc::new(UnpricedFillExec {
        orders: Mutex::new(Vec::new()),
    });
    let queen = build(
        memory.clone(),
        Box::new(FakeMaker(QueenDecision {
            actions: vec![open(50)],
            rationale: "open".into(),
        })),
        exec.clone(),
        true,
    );

    queen.cycle(&StubVenue, Decimal::from(1_000)).await;

    assert_eq!(exec.orders.lock().unwrap().len(), 1, "one order was sent");
    assert!(
        queen.ledger.read().await.positions.is_empty(),
        "an unpriced fill must not enter the book"
    );
    assert!(
        memory.open_theses().unwrap().is_empty(),
        "no thesis without a booked entry"
    );
    let rows = memory.recent_journal_kinds(&["unbooked_fill"], 5).unwrap();
    assert_eq!(rows.len(), 1, "the outcome has its own kind: {rows:?}");
    assert!(rows[0].text.contains("no price"), "{}", rows[0].text);
    assert!(rows[0].text.contains("FILLED"), "{}", rows[0].text);
    let vetoes = memory.recent_journal_kinds(&["code_veto"], 5).unwrap();
    assert!(
        !vetoes.iter().any(|e| e.text.contains("exec_error")),
        "a filled order is not a placement failure: {vetoes:?}"
    );
}
```

- [ ] **Step 8: Run the test to verify it fails**

Run: `cargo test --test loop an_unpriced_fill_is_not_booked`
Expected: FAIL — no `unbooked_fill` row; the engine writes `code_veto: exec_error: ...`.

- [ ] **Step 9: Handle the variant in the cycle**

In `src/agent/execute.rs`, add the imports:

```rust
use crate::alerts;
use crate::exchange::types::ExchangeError;
```

Immediately before the existing `Err(err) => {` arm at line 691, add:

```rust
                        // The venue filled but no source could price it. The
                        // local book is not the truth yet, so this is neither a
                        // failed order nor a bookable fill: force a reconcile,
                        // say so under its own kind, and write no thesis.
                        Err(err @ ExchangeError::FilledWithoutPrice { .. }) => {
                            self.reconcile_due.store(true, Ordering::Relaxed);
                            let text = err.to_string();
                            tracing::warn!(
                                cycle = round,
                                index,
                                coin = ?clamped.coin,
                                %text,
                                "order filled without a price"
                            );
                            if let Some(coin) = clamped.coin.as_deref() {
                                let _ = self.memory.append_journal(
                                    "unbooked_fill",
                                    Some(coin),
                                    &text,
                                    "",
                                    decision_id,
                                );
                            }
                            self.bus.publish(
                                "unbooked_fill",
                                serde_json::json!({
                                    "coin": &clamped.coin,
                                    "reason": &text,
                                }),
                            );
                            alerts::send(format!("autobees: {text}"));
                            if let Some(archive) = &self.archive {
                                archive.append_daily(
                                    "rejections",
                                    &serde_json::json!({
                                        "kind": "unbooked_fill",
                                        "coin": &clamped.coin,
                                        "reason": &text,
                                    }),
                                );
                            }
                        }
```

- [ ] **Step 10: Run the test to verify it passes**

Run: `cargo test --test loop an_unpriced_fill_is_not_booked`
Expected: PASS.

- [ ] **Step 11: Make the new kind legible on the board**

In `dashboard/src/components/EvidenceColumn.tsx`, add to `ACTIVITY_META`:

```ts
  unbooked_fill: { glyph: "!", label: "unbooked", tone: "red" },
```

and add a case to `liveText` before the default:

```ts
    case "unbooked_fill":
      return `${String(p.coin ?? "—")} · ${String(p.reason ?? "")}`;
```

- [ ] **Step 12: Verify the whole gate**

Run:
```
cargo test --all-targets
cargo clippy --all-targets -- -D warnings
cd dashboard && pnpm build
```
Expected: all tests pass — the baseline recorded after the pre-task commit plus the eight new tests (594 at the time of writing) — clippy clean, dashboard build clean.

- [ ] **Step 13: Commit**

```bash
git add src/exchange/types.rs src/exchange/binance/executor.rs src/agent/execute.rs tests/live_executor.rs tests/loop.rs dashboard/src/components/EvidenceColumn.tsx
git commit -m "fix(loop): an unpriced fill forces a reconcile instead of a silent failure"
```
