# Fill-price booking: design

## Problem

Binance order-placement acknowledgements can omit `avgPrice` and `cumQuote`.
On 2026-11-09 four of the eight live-mode opens filled and were then refused by
the executor as `order filled at no price (status FILLED)`. Each position was
later adopted by `reconcile`, so the fill entered the book from
`positionRisk` — with no entry thesis, no fills row and no calibration
attribution. The engine did not lose money; it lost the record of the trade.

Commit `d02e164` added `recover_fill`, which reads the order back when the
acknowledgement carries a quantity but no price. That covers the common shape
and is tested (`a_filled_order_without_an_ack_price_is_read_back`). Two shapes
remain uncovered:

1. the order read fails (transport, 5xx), so the known fill is discarded;
2. the order read succeeds and still carries no price (a venue that omits
   `avgPrice` from both responses).

In both cases `place()` returns a generic `ExchangeError::Other`, which the
cycle cannot tell apart from "the order was never placed". The only signal is
the error string, and the position waits for the next reconcile tick before it
is protected.

## Required behaviour

1. **Price resolution order for a filled order:**
   ack `avgPrice` → ack `price` → ack `cumQuote / executedQty` → order read
   (same three) → the order's `/fapi/v1/userTrades` rows, quantity-weighted.
2. **An unpriced fill is a distinct typed outcome**, not a generic failure:
   `ExchangeError::FilledWithoutPrice { symbol, qty, status }`.
3. **The cycle treats that outcome as "the venue may hold a position":** force
   a reconcile, journal kind `unbooked_fill`, alert, never book a fill, never
   write a thesis.
4. **The normal path makes no extra venue request.** A priced acknowledgement
   does not read the order and does not read the trades.
5. **Trade rows are filtered by `orderId`** when the row carries one, so a
   venue that ignores the query parameter cannot blend two orders.

## Non-goals

- No change to protection placement, the exit guard or `sync_protection`.
- No attribution rewrite for positions reconcile adopts (a follow-up: match an
  adopted position to the pending client order id).
- **Accepted residual:** an exit that fills unpriced and whose trade rows are
  also empty leaves its thesis row open. Reconcile adopts the flat book but
  `book_vanished` cannot price the exit, so no calibration sample is written;
  the cash delta is journalled as `unbooked_pnl`. Closing that thesis without
  inventing a price is a follow-up, not this change.
- No change to fee policy. The same trade rows supply the fee, as they already
  do in `order_fee`.

## Decisions

- **Quantity comes from the order**, not from the trade rows, whenever the
  order reports one. The trade-weighted price is used only for price. A market
  order that fills in pieces is booked at the quantity the order reports.
- **The trade rows are the last resort for price**, because they are the venue's
  own execution record and already power the commission read.
- **`parse_user_trades_fee` keeps its signature** and delegates to the new
  summary parser, so its callers and tests do not move.
- **Demo and mainnet share one path.** No venue special-casing: a venue that
  cannot price a fill produces the typed outcome, and the cycle reconciles.
- **Fees are accumulated for every matching trade row**, even one that carries
  no quantity or price, because the commission fields are independent of the
  execution fields.

## Acceptance

- `cargo test --all-targets` passes; the new tests are listed in the plan.
- `cargo clippy --all-targets -- -D warnings` is clean.
- `cd dashboard && pnpm build` is clean.
- Replaying the 2026-11-09 shape (ack without price, read without price) books
  the fill from the trade rows instead of emitting `exec_error`.
