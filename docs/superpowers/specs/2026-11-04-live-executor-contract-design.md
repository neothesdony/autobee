# Live Executor Contract — Design

**Status:** approved; implementation complete 2026-11-04 (commits 9584dfd..), demo probe pending
**Date:** 2026-11-04
**Supersedes:** nothing. The paper/live parity design
(`2026-11-04-paper-live-parity-design.md`) is untouched and remains a separate
job; its protection fixtures assume the contract this document replaces and
must be updated when it is executed.

## Intent

AutoBees' live mode is not usable against the current Binance USDⓈ-M API. Two
calls it depends on no longer exist in the form it sends them, and both are on
the money path:

1. `POST /fapi/v1/order` for entries carries `quoteOrderQty`. The current
   request body has no such parameter, and a `MARKET` order's mandatory
   parameter is `quantity`. Every live open and add fails `-1102`.
2. Protective orders are sent to `POST /fapi/v1/order` with `stopPrice`,
   `closePosition` and `workingType`. Conditional orders now live on
   `POST /fapi/v1/algoOrder` (`algoType=CONDITIONAL`, `triggerPrice`,
   `clientAlgoId`), are read from `GET /fapi/v1/openAlgoOrders`, and are
   cancelled through `DELETE /fapi/v1/algoOpenOrders` / `DELETE
   /fapi/v1/algoOrder`. A position held live therefore has no resting stop and
   no resting take profit: the only protection is the in-process guard, which
   is absent exactly when the process is down.

The purpose of this work is not "more safety features". It is to make live mode
tell the venue the truth: the size it wants, and the protection it claims to
have. Everything else here exists because the two contract fixes cannot be
made safely on top of the current exit path.

## Goals

1. An `open` or `add` places one real `MARKET` order whose unit is an exact
   base quantity, and `paper` fills the same quantity.
2. A held position always has a venue-side stop, expressed as a conditional
   algo order, readable back after a restart. Take profit is placed the same
   way and is best-effort.
3. A `close` or `trim` never calls `marginType` or `leverage`.
4. An order whose outcome is unknown (timeout, transport error, `5xx`) is
   resolved by looking the order up, not assumed to have failed.
5. A protection sync that cannot place the stop does not leave the position
   naked: it escalates to a reduce-only market close and alerts.
6. A quantity is never derived from a guessed lot size.

## Non-goals

- Weight-aware rate limiting (`openOrders`/`openAlgoOrders` are heavy reads).
- Funding-history pagination, and the `live:funding_since` stamp advancing
  after a failed read.
- Atomicity across the three account reads in `reconcile`.
- Refusing a demo base on a live build; the `BINANCE_DEMO_API_BASE` footgun
  stays for now.
- Paper simulating protective orders. The parity design owns that, and it
  should be built on the algo-order shape produced here.
- Any notional, leverage, or position-count ceiling. Their absence is a
  deliberate product decision.

## Constraints

- Binance USDⓈ-M, one-way mode, isolated margin only. No new venue.
- Current documented contract (fetched 2026-11-04):
  - `POST /fapi/v1/order` body: `symbol, side, type, timestamp, positionSide,
    timeInForce, reduceOnly, quantity, price, newClientOrderId,
    newOrderRespType, priceMatch, selfTradePreventionMode, goodTillDate,
    recvWindow`. `MARKET` requires `quantity`.
  - `POST /fapi/v1/algoOrder` body: `algoType (CONDITIONAL), symbol, side, type,
    positionSide, timeInForce, quantity, price, triggerPrice, workingType,
    priceMatch, closePosition, priceProtect, reduceOnly, activatePrice,
    callbackRate, clientAlgoId, newOrderRespType, selfTradePreventionMode,
    goodTillDate, recvWindow`. `closePosition=true` forbids `quantity` and
    `reduceOnly`.
  - `GET /fapi/v1/openAlgoOrders` returns `algoId, clientAlgoId, orderType,
    algoStatus, triggerPrice, closePosition, workingType, quantity, ...`.
  - Client ids (`newClientOrderId`, `clientAlgoId`) must match
    `^[\.A-Z\:/a-z0-9_-]{1,36}$`.
- Rust 1.85 / edition 2024, `clippy::pedantic` clean, `cargo fmt --check`.
- No new crate dependencies; `axum`, `tokio`, `serde_json` are already present
  and are what the test venue uses.
- The four-ack live gate, the one-way-mode check, and the reconcile-before-risk
  rule are unchanged.

## Approaches

**Sizing: caller-computed quantity (chosen) vs executor-side sizing.** The
executor could fetch a mark and divide the notional. That prices the order at a
different moment than the decision and than paper, which is the divergence the
parity work exists to remove. Instead the loop, which already holds the marks
and the venue rules, computes one exact base quantity; both executors trade
that number. `notional` stays as the record of intent and the margin basis.

**Protection: full migration to algo orders (chosen) vs dual-path with a legacy
fallback.** A fallback doubles the place/cancel/read matrix and keeps a second
source of truth for "what protects this position". The engine is the only
writer of protection, so it can migrate outright; the demo probe in Task 6's
preconditions is the only check that this is right.

**Failure policy: cancel → place stop → place take profit → escalate (chosen)
vs place-then-cancel.** Placing first requires knowing whether the venue
accepts two close-all stops on one symbol, which the docs do not state and the
engine does not need to depend on. Cancel-first is deterministic; the naked
window is one round trip; the escalation bounds the tail risk.

## Decisions

**D1 — `OrderReq::qty: Decimal` replaces `OrderReq::reduce_qty`.**
The order carries the exact base quantity to trade, for entries and reductions
alike. `Option` is gone: every order that reaches an executor has a quantity.
`notional` remains, for margin accounting, the ledger fill record, and the
pre-trade checks that already use it.

**D2 — `to_order` is fallible.** It resolves the mark, computes
`floor(notional / mark / lot) * lot`, and returns `Err("...")` when the mark is
missing, the quantity rounds to zero, or the rounded notional is under the
venue's `min_notional`. The caller records a code veto with that reason. A
zero-quantity order never reaches the venue.

**D3 — `SimExecutor` uses `req.qty` and does not re-derive it.** Its own lot
rounding stays as an assertion of the venue rule, not as the sizing path.

**D4 — Market entries use `quantity`, never `quoteOrderQty`.** The live
executor rounds defensively to the lot size and rejects a zero result.

**D5 — Protection is an algo order with `closePosition=true`.**
`triggerPrice` is rounded to the tick; `workingType=MARK_PRICE`; `clientAlgoId`
is `abp{symbol[0..16]}{unix_ms}{S|T}`, which fits the 36-character rule and is
unique because every sync holds the execution lock.

**D6 — `account()` reads `/fapi/v1/openAlgoOrders` for protection.** The
`openOrders` read stays for nothing else — it is removed, and
`parse_open_orders` is replaced by `parse_algo_orders`, which reads
`triggerPrice` and maps `orderType` to stop/take-profit. Rows that are not
protective, or whose `algoStatus` is not open, are ignored.

**D7 — Cancellation is `DELETE /fapi/v1/algoOpenOrders?symbol=`.** `-2011` (no
orders) is success. `allOpenOrders` is no longer called; it does not cover
algo orders, and cancelling a symbol's non-protective orders is not this
engine's business.

**D8 — The sync sequence is cancel, stop, take profit, escalate.**
Each leg retries up to three times on `429`, `418`, `5xx`, and transport
failures, with the existing 150/400 ms backoff. If the stop leg is still not
resting after its retries and the position has a quantity, the executor places
a reduce-only `MARKET` close for the full quantity (with a client id) and
returns an error that names the escalation. A failed take-profit leg alerts and
returns `Ok`; a position with a stop and no take profit is an acceptable state.

**D9 — Ambiguity is a typed outcome.**
`ExchangeError::Transport(String)` joins `Timeout`. `signed()` returns
`Transport` for a `reqwest` failure and for a `5xx` response, and `Other` only
for a `4xx` body. `place` recovers (order lookup by client id) for `Timeout`
and `Transport`. A `4xx` is the venue refusing, not an unknown outcome.

**D10 — Every order has a client id.** `close_order` takes one, so guard
closes and `flatten_all` become recoverable. The guard mints
`abg{symbol[0..16]}{unix_ms}`. `to_order` keeps its client-id parameter through
the fallible rewrite; the id is the key `recover_order` looks up, so dropping it
while restructuring the signature would silently remove recovery from the entry
path.

**D11 — `prepare` runs only for non-reductions.** A close or trim must not
change the position's leverage, and must not spend three signed calls inside
the execution lock on the way to an exit.

**D12 — The lot size comes from the boot instrument map, then `exchangeInfo`,
then an error.** `build_executor` already receives `lot_sizes`; the live
executor keeps them as a fallback. The `0.001` guess is deleted. Tick size has
no boot fallback and is read from `exchangeInfo` as today.

## Files

- `src/exchange/types.rs` — `OrderReq.qty`, `ExchangeError::Transport`,
  `is_ambiguous`.
- `src/exchange/binance/executor.rs` — market body by quantity; algo placement,
  cancel, escalation; lot-size lookup; prepare guard; recovery.
- `src/exchange/binance/parse.rs` — `parse_algo_orders`; remove
  `parse_open_orders`.
- `src/agent/loop.rs` — `to_order` fallible and quantity-based; call site veto;
  flatten client id.
- `src/agent/guard.rs` — `close_order(pos, mark, client_id)`.
- `src/exec/sim.rs` — fill `req.qty`.
- `src/exec/mod.rs` — pass the boot lot map into `BinanceExecutor`.
- Tests: `tests/venue_stub.rs` (new harness), `tests/live_executor.rs` (new),
  `tests/binance.rs`, `tests/parity.rs`, `tests/guard.rs`, `tests/loop.rs`.

## Risks carried, not fixed

- The protection sync is cancel-then-place. A process that dies between the
  two leaves the position unprotected until the next boot reconcile adopts it
  and re-syncs; the escalation only covers a live process. The alternative
  (place-then-cancel) depends on the venue accepting two close-all stops on one
  symbol, which the docs do not state. If the demo probe shows duplicates are
  accepted, switch the order and delete this note.
- Protection placement costs a tick-size lookup and a cancel before every
  sync, so a venue outage degrades to the escalation above rather than to
  "keep the old stop". That is the price of never trusting a stale close-all
  order.

## Verification before the first real order

The probe runs with `MODE=live`, `DRY_RUN=false`, demo keys, and
`BINANCE_DEMO_API_BASE=https://demo-fapi.binance.com`. It runs in this order,
and a failure at any step stops the live rollout rather than being worked
around:

1. a `MARKET` order by `quantity` is accepted and its `executedQty` matches;
2. a `STOP_MARKET` algo order is accepted and appears in
   `GET /fapi/v1/openAlgoOrders` with the same `clientAlgoId`;
3. a second `sync_protection` for the same symbol leaves exactly one stop and
   one take profit resting;
4. `DELETE /fapi/v1/algoOpenOrders?symbol=` removes them, and
   `openAlgoOrders` is empty afterwards.

A demo account cannot manufacture a `5xx` or a dropped connection, so id
recovery is proved by `tests/live_executor.rs`, not by the probe.

## Left to the builder

Exact log and journal wording; the body of the HTTP helpers; whether the stub
venue returns `Value` or raw JSON strings.
