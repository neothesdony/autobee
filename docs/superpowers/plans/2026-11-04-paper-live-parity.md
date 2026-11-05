# Paper/Live Parity Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Make the paper path run the same protective orders live runs — simulated on the venue seam — so a stop or take profit fires in paper exactly where it would fire live, make the live path notice a venue-side protection fill instead of waiting for the 300 s reconcile, and stop the dashboard from presenting an entry price as a live mark.

**Architecture:** The simulated venue is the only place paper gets its exits, because that is where live gets them. `Executor` gains `protection_fills`, the sim executor fires whatever leg the mark crossed at the observed mark with the venue's fee, and the live executor returns nothing because the real exchange fires server-side. Both paths then share one `apply_exit_fills(fills, origin)` so journal, calibration, ledger persist and thesis close cannot diverge. The side-based breach predicates move into `exchange::types` so the guard and the simulated venue cannot drift either. Paper also books funding at the venue's published settlement stamp, the live guard tick schedules a reconcile when a position is still held past a crossed level, protection sync verifies what actually rests, and the dashboard's position arithmetic moves into a tested pure function that refuses to invent a mark.

**Tech Stack:** Rust 2024 (tokio, rust_decimal, async-trait), SQLite via `agent::memory` `meta` keys, React 19 + TypeScript dashboard built with Vite, `node --test` for dashboard unit tests.

**Spec:** `docs/superpowers/specs/2026-11-04-paper-live-parity-design.md`

## Global Constraints

- `edition = "2024"`, `rust-version = "1.85"`; `clippy::all` and `clippy::pedantic` are warnings, so new code must be clean under `cargo clippy --all-targets`.
- The simulated venue exists only where `build_executor` builds `SimExecutor` (`DRY_RUN=true` or `mode != "live"`). Nothing in this plan may let real money reach `protection_fills` with fills in it.
- No SQLite schema change. Durable state goes in the existing `meta` table via `Memory::set_meta` / `Memory::meta`, namespaced `paper:...` or `live:...`.
- Do not change `SIM_FEE_BPS` default (4) or rewrite any existing paper ledger snapshot.
- Rust tests live in `tests/*.rs` (integration) or `#[cfg(test)]` beside the code; dashboard tests live in `dashboard/tests/*.test.mjs` and import `.ts` directly.
- Every commit is conventional and scoped to one task: `fix(agent): ...`, `fix(exec): ...`, `fix(exchange): ...`, `fix(dashboard): ...`.
- After each task: `cargo test --test <suite>` green, then `cargo test` before the commit that ends the task.
- Line numbers are indicative. Locate by the named function; the tree shifts under you.

## Review Focus

1. **A held symbol missing from `marks`** — a feed hiccup must not make equity look flat, must not fire a simulated order on a fabricated price, and must not render as `$0.00 unrealised`. Pinned by Task 2 (`protection_fills` skips an unpriced symbol) and Task 6 (`positionView` returns `null`).
2. **A book whose mark is past both legs** — possible only because the Queen's levels are not validated, so the venue must pick one leg deterministically: the stop. Pinned by Task 2's one-fill assertion.
3. **A negative funding rate on a short** — the short must be credited, not charged. Pinned by Task 3's `funding_payment` test with `rate < 0` on both sides.
4. **Settlement on a guard-tick boundary and a restart across a settlement** — charged exactly once in both cases. Pinned by Task 3's second-tick and persisted-marker tests.
5. **A live position past its take profit with the venue unreachable** — a reconcile must be scheduled and the account must not be marked as read. Pinned by Task 4's `reconcile_pending` and `venue_ok` assertions.
6. **A sync that rests the stop but not the take profit** — the alert must name the missing leg, and the verification must not tear down the leg that did rest. Pinned by Task 5's `protection_gap` test and the "no cancel on mismatch" assertion.

---

### Task 1: Paper fills at the price the mechanism decided on

**Files:**
- Modify: `src/exec/sim.rs:51-58`
- Test: `tests/parity.rs`

**Interfaces:**
- Consumes: `Ticker::stop_reference()` (`src/exchange/types.rs:74`), `MarketApi::ticker`.
- Produces: no new API; `SimExecutor::place` fills at `mark`, never at `last`.

- [ ] **Step 1: Write the failing test**

Add `use rust_decimal::Decimal;` to the top-level imports of `tests/parity.rs`, then append:

```rust
/// A feed whose mark and last disagree, so the fill price says which one the
/// executor read.
struct MarkOnlyMarket;

#[async_trait::async_trait]
impl autobees::exchange::types::MarketApi for MarkOnlyMarket {
    async fn ticker(
        &self,
        _symbol: &str,
    ) -> Result<autobees::exchange::types::Ticker, autobees::exchange::types::ExchangeError>
    {
        Ok(autobees::exchange::types::Ticker {
            last: Decimal::from(101),
            mark: Some(Decimal::from(100)),
        })
    }
    async fn candles(
        &self,
        _symbol: &str,
        _interval: &str,
        _limit: usize,
    ) -> Result<Vec<autobees::exchange::types::Candle>, autobees::exchange::types::ExchangeError>
    {
        Ok(Vec::new())
    }
    async fn instruments(
        &self,
    ) -> Result<Vec<autobees::exchange::types::Instrument>, autobees::exchange::types::ExchangeError>
    {
        Ok(Vec::new())
    }
    async fn funding(
        &self,
        _symbol: &str,
    ) -> Result<autobees::exchange::types::Funding, autobees::exchange::types::ExchangeError> {
        Err(autobees::exchange::types::ExchangeError::Other("not used".into()))
    }
    async fn open_interest(
        &self,
        _symbol: &str,
    ) -> Result<Decimal, autobees::exchange::types::ExchangeError> {
        Ok(Decimal::ZERO)
    }
}

/// The guard judges the mark, so the fill it books must land on the mark.
/// Filling at `last` books a price the decision never saw.
#[test]
fn paper_fills_at_the_mark_the_guard_judged() {
    use autobees::exchange::types::{OrderReq, Side};

    let exec = SimExecutor::new(HashMap::new()).with_market(Arc::new(MarkOnlyMarket));
    let fill = futures_executor_block_on(exec.place(OrderReq {
        symbol: "BTCUSDT".into(),
        side: Side::Long,
        notional: Decimal::from(1_000),
        client_order_id: None,
        reduce_qty: None,
        leverage: 5.0,
        stop_px: None,
        take_profit_px: None,
        reduce_only: false,
    }))
    .unwrap();

    assert_eq!(fill.price, Decimal::from(100), "the fill must land on the mark");
    assert_eq!(fill.qty, Decimal::from(10));
}
```

- [ ] **Step 2: Run test to verify it fails**

Run: `cargo test --test parity paper_fills_at_the_mark_the_guard_judged`
Expected: FAIL, `assertion left: 101, right: 100`.

- [ ] **Step 3: Implement the fill price**

In `src/exec/sim.rs`, replace `.map(|t| t.last)` with:

```rust
// The guard judges the mark, so the fill books the same price. Filling at
// `last` books a price the decision never saw and makes paper disagree with
// the venue, whose resting stops trigger on the mark.
market.ticker(symbol).await.ok().map(|t| t.stop_reference())
```

- [ ] **Step 4: Run tests to verify they pass**

Run: `cargo test --test parity`
Expected: PASS (the three existing parity tests plus the new one).

- [ ] **Step 5: Commit**

```bash
git add src/exec/sim.rs tests/parity.rs
git commit -m "fix(exec): fill paper orders at the mark the guard judged"
```

---

### Task 2: The simulated venue fires the resting protection

**Files:**
- Modify: `src/exchange/types.rs` (breach predicates, `ProtectionRequest`, `Executor::protection_fills`)
- Modify: `src/agent/guard.rs` (delegate to the predicates, drop the take-profit flag)
- Modify: `src/exec/sim.rs` (implement `protection_fills`)
- Modify: `src/agent/loop.rs` (extract `apply_exit_fills`, settle the venue before the guard)
- Test: `tests/parity.rs`, `tests/guard.rs`, `tests/loop.rs`

**Interfaces:**
- Consumes: `Fill`, `Side`, `Ticker::stop_reference`, `SimExecutor::fee_bps`/`lot_sizes`, `Memory::append_journal`, `Memory::closed_trades`.
- Produces:
  - `pub fn stop_hit(side: Side, stop: Decimal, mark: Decimal) -> bool` and `pub fn take_profit_hit(side: Side, take_profit: Decimal, mark: Decimal) -> bool` in `autobees::exchange::types`
  - `pub struct ProtectionRequest { symbol, side, qty, leverage, stop, take_profit }` in `autobees::exchange::types`
  - `Executor::protection_fills(&self, want: &[ProtectionRequest], marks: &HashMap<String, Decimal>) -> Vec<Fill>` (default: empty)
  - `QueenLoop::apply_exit_fills(&self, fills: Vec<Fill>, origin: &str) -> usize` (private)
  - `QueenLoop::protection_requests(&self) -> Vec<ProtectionRequest>` (private)

- [ ] **Step 1: Write the failing predicate and venue tests**

Append to `tests/parity.rs`:

```rust
/// The simulated venue is where paper's protection lives, because that is
/// where live's lives. A short at 2232 with tp 2240 has already reached it.
#[tokio::test]
async fn paper_venue_fires_the_take_profit_like_the_exchange() {
    use autobees::exchange::types::{ProtectionRequest, Side};

    let mark = Decimal::from(2_232);
    let marks = HashMap::from([("ETHUSDT".to_string(), mark)]);
    let exec = SimExecutor::new(marks.clone()).with_fee_bps(Decimal::from(4));
    let want = vec![ProtectionRequest {
        symbol: "ETHUSDT".into(),
        side: Side::Short,
        qty: Decimal::new(11, 3),
        leverage: 3.0,
        stop: Some(Decimal::from(2_280)),
        take_profit: Some(Decimal::from(2_240)),
    }];

    let fills = exec.protection_fills(&want, &marks).await;

    assert_eq!(fills.len(), 1, "the take profit is the only leg the mark crossed");
    assert_eq!(fills[0].side, Side::Long, "a short exits by buying");
    assert_eq!(fills[0].qty, Decimal::new(11, 3));
    assert_eq!(fills[0].price, mark, "a triggered order fills at the observed mark");
    assert!(fills[0].fee > Decimal::ZERO, "the venue charges the market fee");
}

/// The Queen's levels are not validated, so a pair can sit on the wrong side
/// of the mark. One leg must fire, and it must be the stop.
#[tokio::test]
async fn a_book_past_both_legs_fills_only_the_stop() {
    use autobees::exchange::types::{ProtectionRequest, Side};

    let mark = Decimal::from(2_235);
    let marks = HashMap::from([("ETHUSDT".to_string(), mark)]);
    let exec = SimExecutor::new(marks.clone());
    let want = vec![ProtectionRequest {
        symbol: "ETHUSDT".into(),
        side: Side::Short,
        qty: Decimal::new(11, 3),
        leverage: 3.0,
        // A short's stop is above the mark, its take profit below; these are
        // swapped, and the wrong-side pair must still produce one exit.
        stop: Some(Decimal::from(2_230)),
        take_profit: Some(Decimal::from(2_240)),
    }];

    let fills = exec.protection_fills(&want, &marks).await;
    assert_eq!(fills.len(), 1, "one position cannot produce two exits");
}

/// A venue executor must never produce simulated fills: the exchange fires
/// its own orders and the engine reads the result. This pins the trait
/// default so a future "helpful" live implementation cannot invent exits.
#[tokio::test]
async fn a_venue_executor_never_simulates_protection_fills() {
    use autobees::exchange::types::{
        ExchangeError, Executor, Fill, OrderReq, ProtectionRequest, Side,
    };

    struct VenueOnly;

    #[async_trait::async_trait]
    impl Executor for VenueOnly {
        fn has_venue(&self) -> bool {
            true
        }
        async fn place(&self, _req: OrderReq) -> Result<Fill, ExchangeError> {
            Err(ExchangeError::Other("unused".into()))
        }
    }

    let want = vec![ProtectionRequest {
        symbol: "ETHUSDT".into(),
        side: Side::Short,
        qty: Decimal::new(11, 3),
        leverage: 3.0,
        stop: Some(Decimal::from(2_280)),
        take_profit: Some(Decimal::from(2_240)),
    }];
    let marks = HashMap::from([("ETHUSDT".to_string(), Decimal::from(2_232))]);

    assert!(
        VenueOnly.protection_fills(&want, &marks).await.is_empty(),
        "a real venue fires server-side; simulating it here would double the exit"
    );
}

#[tokio::test]
async fn no_mark_means_no_simulated_fill() {
    use autobees::exchange::types::{ProtectionRequest, Side};

    let exec = SimExecutor::new(HashMap::new());
    let want = vec![ProtectionRequest {
        symbol: "ETHUSDT".into(),
        side: Side::Short,
        qty: Decimal::new(11, 3),
        leverage: 3.0,
        stop: Some(Decimal::from(2_280)),
        take_profit: Some(Decimal::from(2_240)),
    }];

    let fills = exec.protection_fills(&want, &HashMap::new()).await;
    assert!(fills.is_empty(), "a fabricated price must never fire an order");
}
```

Append to `tests/guard.rs`:

```rust
/// The venue fires in paper now, so the guard is a stop-only backstop
/// everywhere and must not carry a second take-profit implementation.
#[test]
fn the_predicates_are_shared_with_the_venue() {
    use autobees::exchange::types::{stop_hit, take_profit_hit};

    assert!(stop_hit(Side::Short, Decimal::from(2_280), Decimal::from(2_281)));
    assert!(!stop_hit(Side::Short, Decimal::from(2_280), Decimal::from(2_279)));
    assert!(take_profit_hit(Side::Short, Decimal::from(2_240), Decimal::from(2_239)));
    assert!(!take_profit_hit(Side::Short, Decimal::from(2_240), Decimal::from(2_241)));
}
```

Append to `tests/loop.rs`:

```rust
/// The take profit must close through the venue path, not a guard special
/// case: same fill, same journal, same recorded trade.
#[tokio::test]
async fn paper_take_profit_closes_through_the_venue_path() {
    let marks = HashMap::from([("ETHUSDT".to_string(), Decimal::from(2_232))]);
    let memory = Arc::new(Memory::in_memory().unwrap());
    let exec = Arc::new(SimExecutor::new(marks.clone()));
    // `QueenLoop::new` installs no guard (`src/agent/loop.rs:220`), and
    // `guard_tick` returns 0 without one — the test would pass by not running.
    let queen = build(
        memory.clone(),
        Box::new(FakeMaker(QueenDecision::hold("idle"))),
        exec.clone(),
        true,
    )
    .with_guard(Guard::new(exec));

    {
        let mut ledger = queen.ledger.write().await;
        ledger.cash = Decimal::from(1_000);
        ledger.positions.insert(
            "ETHUSDT".into(),
            Position {
                symbol: "ETHUSDT".into(),
                side: Side::Short,
                qty: Decimal::new(-11, 3),
                entry: Decimal::from(2_254),
                leverage: 3.0,
                stop_px: Some(Decimal::from(2_280)),
                take_profit_px: Some(Decimal::from(2_240)),
            },
        );
        ledger.reindex_margin();
    }
    *queen.marks.write().await = marks;
    queen.note_marks_now();

    assert_eq!(queen.guard_tick().await, 1, "the venue closes one position");
    assert!(
        queen.ledger.read().await.positions.is_empty(),
        "the take profit must flatten the position, not leave dust"
    );
    assert_eq!(memory.closed_trades(5).unwrap().len(), 1, "the exit is a closed trade");
}
```

Add `use autobees::exec::SimExecutor;` to the top-level imports of
`tests/loop.rs` (`Guard` is already imported there at line 7).

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test --test parity paper_venue_fires_the_take_profit_like_the_exchange`
Run: `cargo test --test guard the_predicates_are_shared_with_the_venue`
Run: `cargo test --test loop paper_take_profit_closes_through_the_venue_path`
Expected: compile errors — `ProtectionRequest`, `protection_fills`, `stop_hit`, `take_profit_hit` do not exist.

- [ ] **Step 3: Move the predicates and add the request/fill surface**

In `src/exchange/types.rs`, beside `Ticker`:

```rust
/// Has the mark crossed a stop on this side? The venue triggers on the mark,
/// so this is the only comparison either path is allowed to use.
#[must_use]
pub fn stop_hit(side: Side, stop: Decimal, mark: Decimal) -> bool {
    match side {
        Side::Long => mark <= stop,
        Side::Short => mark >= stop,
    }
}

/// Has the mark reached a take profit on this side?
#[must_use]
pub fn take_profit_hit(side: Side, take_profit: Decimal, mark: Decimal) -> bool {
    match side {
        Side::Long => mark >= take_profit,
        Side::Short => mark <= take_profit,
    }
}

/// One position's protection, in the shape the venue needs to evaluate it.
#[derive(Debug, Clone, PartialEq)]
pub struct ProtectionRequest {
    pub symbol: String,
    pub side: Side,
    /// Always positive; the exit goes on the other side.
    pub qty: Decimal,
    pub leverage: f64,
    pub stop: Option<Decimal>,
    pub take_profit: Option<Decimal>,
}
```

On `Executor`, after `sync_protection`:

```rust
/// The fills the venue's resting protective orders would have produced at
/// these marks. A real exchange fires server-side and reports on the next
/// account read, so live returns nothing and reconciles instead. The paper
/// executor is the only implementation that fires here, which is the point:
/// paper's exits come from the same mechanism live's do.
///
/// An executor whose `has_venue()` is true MUST leave this at the default.
/// Returning fills there would close a position the exchange may also close.
async fn protection_fills(
    &self,
    _want: &[ProtectionRequest],
    _marks: &HashMap<String, Decimal>,
) -> Vec<Fill> {
    Vec::new()
}
```

- [ ] **Step 4: Implement the simulated venue**

In `src/exec/sim.rs`, inside `impl Executor for SimExecutor`, after `place`:

```rust
async fn protection_fills(
    &self,
    want: &[ProtectionRequest],
    marks: &HashMap<String, Decimal>,
) -> Vec<Fill> {
    let mut out = Vec::new();
    for req in want {
        if req.qty.is_zero() {
            continue;
        }
        let Some(mark) = marks.get(&req.symbol).copied() else {
            // No mark is not a flat market: firing on entry would invent a
            // fill the venue never made.
            continue;
        };
        if mark <= Decimal::ZERO {
            continue;
        }
        // The stop wins a stale book: a position cannot produce two exits,
        // and the conservative leg is the one that limits loss.
        let stopped = req.stop.is_some_and(|s| stop_hit(req.side, s, mark));
        let reached = req.take_profit.is_some_and(|t| take_profit_hit(req.side, t, mark));
        if !stopped && !reached {
            continue;
        }
        let notional = req.qty * mark;
        out.push(Fill {
            symbol: req.symbol.clone(),
            // `Side::exit_side` already exists on the type; do not add a
            // second copy of the inversion.
            side: req.side.exit_side(),
            qty: req.qty,
            price: mark,
            fee: notional * self.fee_bps / Decimal::from(10_000),
            leverage: req.leverage,
        });
    }
    out
}
```

Add `ProtectionRequest`, `stop_hit` and `take_profit_hit` to the
`use crate::exchange::types::{...}` import at the top of `src/exec/sim.rs`.

- [ ] **Step 5: Delegate the predicates and drop the guard's take-profit flag**

In `src/agent/guard.rs`, make `stop_breached` and `take_profit_reached` delegate:

```rust
pub fn stop_breached(pos: &Position, mark: Decimal) -> bool {
    let Some(stop) = pos.stop_px else {
        return false;
    };
    !pos.qty.is_zero() && crate::exchange::types::stop_hit(pos.side, stop, mark)
}
```

and the same shape for `take_profit_reached`. Delete `guard::exit_side` and make `close_order` call `pos.side.exit_side()` — `Side::exit_side` already exists (`src/exchange/types.rs:30`) and `close_order` is the only in-tree consumer. Remove the `take_profit: bool` field, `with_take_profit`, the `(self.take_profit && ...)` clause from `run`, and the `/// (`Guard::with_take_profit`)` line in the module doc (line 31); then delete the test `guard_take_profit_closes_only_when_enabled` from `tests/guard.rs` (it is the only caller).

- [ ] **Step 6: Route both fill sources through one applier**

In `src/agent/loop.rs`, extract the existing per-fill block (lines 630-750, from the `for fill in fills` loop through `closed += 1`) into:

```rust
/// Apply exit fills and book them identically, whoever produced them: the
/// simulated venue in paper, the venue's own report in live, or the stop
/// backstop. `origin` is what the journal and the archive record. Returns the
/// number of fills actually applied.
async fn apply_exit_fills(&self, fills: Vec<Fill>, origin: &str) -> usize
```

Three things must survive the move, because losing any of them makes a
venue fill book twice or book a phantom:

- the `continue` when the position is already gone,
- the `continue` when `fill.qty.is_zero()`,
- the `continue` when `fill.qty > pos.qty.abs()`,
- and the count must be incremented only where it is today (one per applied
  fill, after the book has been written).

There are **three** `"guard"` literals in that block, not two: the calibration
archive `exit` field, the fills archive `exit` field, and the
`append_journal` kind. All three become `origin`. The stale-mark journal at
line ~611 stays `"guard"`: it is a guard observation, not an exit.

Then replace the top of `guard_tick` so the venue path runs even when no
guard is installed (the venue owns protection; the guard is the backstop):

```rust
let marks = self.marks.read().await.clone();
let ledger = self.ledger.read().await.clone();
if !ledger.positions.is_empty() && self.marks_are_stale() {
    // ... unchanged stale warning + return 0
}
self.stale_warned.store(false, Ordering::Relaxed);

let want = self.protection_requests().await;
let venue_fills = self.exec.protection_fills(&want, &marks).await;
let closed = self.apply_exit_fills(venue_fills, "venue").await;

let Some(guard) = &self.guard else {
    return closed;
};

// The guard runs on the book the venue just changed, so a leg the venue
// fired is not closed a second time.
let ledger = self.ledger.read().await.clone();
let fills = guard.run(&ledger, &marks).await;
// ... the existing `triggered` rule + `triggered && fills.is_empty() &&
//     self.exec.has_venue()` reconcile scheduling ...
closed + self.apply_exit_fills(fills, "guard").await
```

with:

```rust
async fn protection_requests(&self) -> Vec<ProtectionRequest> {
    self.ledger
        .read()
        .await
        .positions
        .values()
        .map(|p| ProtectionRequest {
            symbol: p.symbol.clone(),
            side: p.side,
            qty: p.qty.abs(),
            leverage: p.leverage,
            stop: p.stop_px,
            take_profit: p.take_profit_px,
        })
        .collect()
}
```

Keep the existing `triggered && fills.is_empty() && self.exec.has_venue()` reconcile rule after the guard run, using the guard's fills only.

- [ ] **Step 7: Run tests to verify they pass**

Run: `cargo test --test parity`
Run: `cargo test --test guard`
Run: `cargo test --test loop paper_take_profit_closes_through_the_venue_path`
Expected: PASS.

Run: `cargo test`
Expected: PASS.

- [ ] **Step 8: Update the honest-limits line and commit**

In `docs/IMPLEMENTATION-STATUS.md`, under "Honest limits":

```
- **Take profit** is a resting `TAKE_PROFIT_MARKET` live and the same order simulated on the paper venue (`Executor::protection_fills`); both fire on the mark. The guard is stop-only everywhere, as a backstop.
```

```bash
git add src/exchange/types.rs src/exec/sim.rs src/agent/guard.rs src/agent/loop.rs \
        tests/parity.rs tests/guard.rs tests/loop.rs docs/IMPLEMENTATION-STATUS.md
git commit -m "fix(exec): fire paper protection from the simulated venue like the exchange"
```

---

### Task 3: Paper books funding at the venue's settlement stamp

**Files:**
- Modify: `src/exchange/types.rs:56-59` (`Funding`), `src/exchange/binance/parse.rs:82-90` (`parse_funding`)
- Modify: `src/agent/loop.rs` (funding map, accrual, call site), `src/ledger.rs` (payment math)
- Modify: `tests/loop.rs:233`, `tests/brain.rs:42`, `tests/brain_unknown_action.rs:26`, `tests/tools.rs:126`, `tests/tools.rs:257` (`Funding` constructors)
- Test: `tests/loop.rs`

**Interfaces:**
- Consumes: `Memory::meta` / `set_meta`, `Ledger { cash, positions }`, `Position { side, qty }`, `LoopConfig::mode`.
- Produces:
  - `Funding { rate: Decimal, next_time_ms: i64 }`
  - `pub fn funding_payment(side: Side, qty: Decimal, mark: Decimal, rate: Decimal) -> Decimal` (positive = cash leaves the account) in `autobees::ledger`
  - `pub funding_next: Arc<RwLock<HashMap<String, i64>>>` on `QueenLoop`
  - `pub async fn accrue_paper_funding(&self, now_ms: i64) -> usize` on `QueenLoop`

- [ ] **Step 1: Write the failing tests**

Append to `tests/loop.rs`:

```rust
/// A long pays a positive rate, a short is paid it; a negative rate inverts
/// both. Getting the sign wrong doubles the cost instead of modelling it.
#[test]
fn funding_payment_signs_by_side() {
    use autobees::ledger::funding_payment;

    let qty = Decimal::from(2);
    let mark = Decimal::from(100);
    let rate = Decimal::new(1, 3); // 0.001

    // 2 * 100 * 0.001 = 0.2
    assert_eq!(funding_payment(Side::Long, qty, mark, rate), Decimal::new(2, 1));
    assert_eq!(funding_payment(Side::Short, qty, mark, rate), Decimal::new(-2, 1));

    // A negative rate pays the long and charges the short.
    let negative = Decimal::new(-1, 3);
    assert_eq!(funding_payment(Side::Long, qty, mark, negative), Decimal::new(-2, 1));
    assert_eq!(funding_payment(Side::Short, qty, mark, negative), Decimal::new(2, 1));
}

/// Paper had no funding at all, so a held alt with 0.12%/8h drifted from live
/// by more than the edge. It must book the settlement once, at the venue's
/// stamp, and survive a restart without charging twice.
#[tokio::test]
async fn paper_funding_charges_once_per_settlement() {
    let memory = Arc::new(Memory::in_memory().unwrap());
    let queen = build(
        memory.clone(),
        Box::new(FakeMaker(QueenDecision::hold("idle"))),
        Arc::new(NoopExec),
        true,
    );

    {
        let mut ledger = queen.ledger.write().await;
        ledger.cash = Decimal::from(1_000);
        ledger.positions.insert(
            "ETHUSDT".into(),
            Position {
                symbol: "ETHUSDT".into(),
                side: Side::Short,
                qty: Decimal::new(-1, 1),
                entry: Decimal::from(2_000),
                leverage: 3.0,
                stop_px: None,
                take_profit_px: None,
            },
        );
        ledger.reindex_margin();
    }
    queen.marks.write().await.insert("ETHUSDT".into(), Decimal::from(2_000));
    queen.funding.write().await.insert("ETHUSDT".into(), Decimal::new(1, 3));
    queen.funding_next.write().await.insert("ETHUSDT".into(), 1_000);

    // Before the stamp: nothing.
    assert_eq!(queen.accrue_paper_funding(999).await, 0);
    assert_eq!(queen.ledger.read().await.cash, Decimal::from(1_000));

    // At the stamp: a short is paid 0.1 * 2000 * 0.001 = 0.2.
    assert_eq!(queen.accrue_paper_funding(1_000).await, 1);
    assert_eq!(queen.ledger.read().await.cash, Decimal::new(1_0002, 1));

    // A second tick at the same stamp must not charge again.
    assert_eq!(queen.accrue_paper_funding(1_050).await, 0);
    assert_eq!(queen.ledger.read().await.cash, Decimal::new(1_0002, 1));

    // The marker is persisted so a restart cannot re-book it.
    let booked = memory.meta("paper:funding_booked").unwrap().unwrap();
    assert!(booked.contains("ETHUSDT"));
}
```

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test --test loop funding_payment_signs_by_side paper_funding_charges_once_per_settlement`
Expected: compile errors — `funding_payment` and `funding_next` do not exist.

- [ ] **Step 3: Implement the type, the math, and the accrual**

`src/exchange/types.rs`:

```rust
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct Funding {
    pub rate: Decimal,
    /// The venue's next settlement stamp, ms since epoch. `0` when unknown.
    pub next_time_ms: i64,
}
```

`src/exchange/binance/parse.rs` in `parse_funding`:

```rust
let next_time_ms = value["nextFundingTime"].as_i64().unwrap_or(0);
Ok(Funding { rate, next_time_ms })
```

`src/ledger.rs`:

```rust
/// Funding for one settlement, positive when the account pays it. A long pays
/// a positive rate and a short receives it; a negative rate inverts both.
#[must_use]
pub fn funding_payment(side: Side, qty: Decimal, mark: Decimal, rate: Decimal) -> Decimal {
    let notional = qty.abs() * mark;
    let sign = match side {
        Side::Long => Decimal::ONE,
        Side::Short => -Decimal::ONE,
    };
    rate * notional * sign
}
```

`src/agent/loop.rs` (add `funding_payment` to the existing `use crate::ledger::{...}` import):

- Add the field beside `funding` (line ~145):
  ```rust
  /// Each symbol's next funding settlement stamp, ms since epoch.
  pub funding_next: Arc<RwLock<HashMap<String, i64>>>,
  ```
  and initialise it where `funding` is initialised (`Arc::new(RwLock::new(HashMap::new()))`).

- Where the loop stores the fetched rate (`src/agent/loop.rs:2304-2309`), also store the stamp:
  ```rust
  self.funding_next
      .write()
      .await
      .insert(symbol.clone(), funding.next_time_ms);
  ```

- Add the accrual, called from `guard_tick` (Step 4):

```rust
/// Book paper funding at the venue's settlement stamp, once per stamp.
///
/// Live funding arrives inside the wallet balance, so the venue books it and
/// reconcile only reports it. Paper has no wallet, so without this the book
/// keeps a cost the live account would have paid. The booked stamp is
/// persisted so a restart neither double-charges nor skips a settlement.
pub async fn accrue_paper_funding(&self, now_ms: i64) -> usize {
    if self.cfg.mode == "live" {
        return 0;
    }
    let rates = self.funding.read().await.clone();
    let next = self.funding_next.read().await.clone();
    let marks = self.marks.read().await.clone();
    let mut booked: HashMap<String, i64> = self
        .memory
        .meta("paper:funding_booked")
        .ok()
        .flatten()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default();
    // Collect the payments under the lock, then journal and persist outside
    // it: the ledger lock must not span a database write.
    let mut charged: Vec<(String, Decimal, i64)> = Vec::new();
    {
        let mut ledger = self.ledger.write().await;
        // Copy the held book out first: the cash mutation needs `&mut ledger`,
        // which cannot coexist with a live borrow of `ledger.positions`.
        let held: Vec<(String, Side, Decimal, Decimal)> = ledger
            .positions
            .values()
            .map(|p| (p.symbol.clone(), p.side, p.qty, p.entry))
            .collect();
        for (symbol, side, qty, entry) in held {
            let (Some(rate), Some(&stamp)) = (rates.get(&symbol), next.get(&symbol)) else {
                continue;
            };
            if stamp <= 0 || now_ms < stamp || booked.get(&symbol).is_some_and(|&b| b >= stamp) {
                continue;
            }
            // A symbol with no mark is priced at entry: charging on a fabricated
            // zero would invent a payment the venue never made.
            let mark = marks.get(&symbol).copied().unwrap_or(entry);
            let payment = funding_payment(side, qty, mark, *rate);
            ledger.cash -= payment;
            booked.insert(symbol.clone(), stamp);
            charged.push((symbol, payment, stamp));
        }
    }
    for (symbol, payment, stamp) in &charged {
        let _ = self.memory.append_journal(
            "funding",
            Some(symbol.as_str()),
            &format!("paper funding {payment} USDT at {stamp}"),
            "",
            None,
        );
    }
    if !charged.is_empty() {
        let _ = self.memory.set_meta(
            "paper:funding_booked",
            &serde_json::to_string(&booked).unwrap_or_default(),
        );
        let ledger = self.ledger.read().await.clone();
        let _ = self.memory.save_ledger("paper", self.cfg.start_cash, &ledger);
        if let Some(archive) = &self.archive {
            archive.append_daily(
                "funding",
                &serde_json::json!({ "ts": chrono::Utc::now().to_rfc3339(), "booked": booked }),
            );
        }
    }
    charged.len()
}
```

Update the five `Funding { rate }` constructors in `tests/loop.rs`, `tests/brain.rs`, `tests/brain_unknown_action.rs`, `tests/tools.rs` (two sites) to `Funding { rate, next_time_ms: 0 }`.

- [ ] **Step 4: Call it from the guard tick**

At the top of `guard_tick` (`src/agent/loop.rs:601`), before the stale-mark early return, so funding settles even when the feed is quiet:

```rust
let now_ms = chrono::Utc::now().timestamp_millis();
self.accrue_paper_funding(now_ms).await;
```

- [ ] **Step 5: Run tests to verify they pass**

Run: `cargo test --test loop funding_payment_signs_by_side paper_funding_charges_once_per_settlement`
Expected: PASS.

Then: `cargo test`
Expected: PASS (the five updated `Funding` constructors compile; no other suite changes behaviour).

- [ ] **Step 6: Update the honest-limits line and commit**

In `docs/IMPLEMENTATION-STATUS.md`, extend the `**Funding**` bullet:

```
Paper books the same payment at `premiumIndex.nextFundingTime`, once per stamp, with the booked stamp persisted in `meta["paper:funding_booked"]`; live keeps taking it from the wallet balance.
```

```bash
git add src/exchange/types.rs src/exchange/binance/parse.rs src/ledger.rs src/agent/loop.rs \
        tests/loop.rs tests/brain.rs tests/brain_unknown_action.rs tests/tools.rs \
        docs/IMPLEMENTATION-STATUS.md
git commit -m "fix(agent): book paper funding at the venue settlement stamp"
```

---

### Task 4: A crossed protection level on a live position forces a reconcile

**Files:**
- Modify: `src/agent/loop.rs:617-629` (`guard_tick`), `src/agent/loop.rs:165-175` (accessor)
- Test: `tests/loop.rs`

**Interfaces:**
- Consumes: `guard::stop_breached`, `guard::take_profit_reached`, `Executor::has_venue`, `reconcile_due` (private field at `src/agent/loop.rs:172`).
- Produces: `pub fn reconcile_pending(&self) -> bool` on `QueenLoop`.

- [ ] **Step 1: Write the failing test**

Append to `tests/loop.rs`:

```rust
struct VenueExec;

#[async_trait]
impl Executor for VenueExec {
    fn has_venue(&self) -> bool {
        true
    }
    async fn place(&self, _req: OrderReq) -> Result<Fill, ExchangeError> {
        Err(ExchangeError::Other("the venue already closed it".into()))
    }
}

/// Live leaves take profit to the venue's resting order. When the mark is
/// through that level and the local book still holds the position, the venue
/// has almost certainly filled it — waiting out the 300 s reconcile shows a
/// phantom position and a stale equity for five minutes.
#[tokio::test]
async fn live_reconciles_when_a_protection_level_is_crossed() {
    let memory = Arc::new(Memory::in_memory().unwrap());
    let exec = Arc::new(VenueExec);
    let queen = QueenLoop::new(
        memory,
        exec.clone(),
        Box::new(FakeMaker(QueenDecision::hold("idle"))),
        LoopConfig {
            agent_enabled: true,
            mode: "live".into(),
            ..LoopConfig::default()
        },
    )
    // Without a guard, `guard_tick` returns before the reconcile rule runs.
    .with_guard(Guard::new(exec));

    {
        let mut ledger = queen.ledger.write().await;
        ledger.positions.insert(
            "ETHUSDT".into(),
            Position {
                symbol: "ETHUSDT".into(),
                side: Side::Short,
                qty: Decimal::new(-1, 1),
                entry: Decimal::from(2_254),
                leverage: 3.0,
                stop_px: Some(Decimal::from(2_280)),
                take_profit_px: Some(Decimal::from(2_240)),
            },
        );
    }
    queen.marks.write().await.insert("ETHUSDT".into(), Decimal::from(2_226));
    queen.note_marks_now();

    queen.guard_tick().await;

    assert!(
        queen.reconcile_pending(),
        "a live position past its take profit must schedule a reconcile, not wait for the timer"
    );
    assert!(
        !queen.venue_ok.load(std::sync::atomic::Ordering::Relaxed),
        "a scheduled reconcile is not a read account: new risk stays refused"
    );
}
```

- [ ] **Step 2: Run test to verify it fails**

Run: `cargo test --test loop live_reconciles_when_a_protection_level_is_crossed`
Expected: compile error, `reconcile_pending` not found.

- [ ] **Step 3: Implement the predicate and the accessor**

In `src/agent/loop.rs`, beside `venue_ok`:

```rust
/// True when a reconcile has been scheduled by the guard or a failed sync.
#[must_use]
pub fn reconcile_pending(&self) -> bool {
    self.reconcile_due.load(Ordering::Relaxed)
}
```

Replace the `breached` block in `guard_tick` with:

```rust
// A protection level that the local book has crossed, with no fill from the
// guard, means the venue may already have acted: live leaves take profit to
// its resting order, and a stop can fire on the venue between two ticks.
// Both are reasons to re-read the account rather than wait for the timer.
let triggered = ledger
    .positions
    .values()
    .any(|position| marks.get(&position.symbol).is_some_and(|mark| {
        crate::agent::guard::stop_breached(position, *mark)
            || crate::agent::guard::take_profit_reached(position, *mark)
    }));
if triggered && fills.is_empty() && self.exec.has_venue() {
    self.reconcile_due.store(true, Ordering::Relaxed);
}
```

Note the `fills` here is the guard's own result, not the venue's: in live `protection_fills` is empty, so the guard's empty result plus a crossed level is the signal.

- [ ] **Step 4: Run tests to verify they pass**

Run: `cargo test --test loop live_reconciles_when_a_protection_level_is_crossed`
Expected: PASS.

Run: `cargo test --test loop`
Expected: PASS, including the stop-breach tests (a stop breach still closes in paper through the venue and still schedules a reconcile in live).

- [ ] **Step 5: Commit**

```bash
git add src/agent/loop.rs tests/loop.rs
git commit -m "fix(agent): reconcile when a live position crosses its take profit"
```

---

### Task 5: Live protection is verified after every sync

**Files:**
- Modify: `src/exchange/types.rs` (add `Protection`, `Executor::resting_protection`)
- Modify: `src/exchange/binance/parse.rs` (add `parse_protection`)
- Modify: `src/exchange/binance/executor.rs` (implement `resting_protection`)
- Modify: `src/agent/loop.rs:319-346` (`sync_venue_protection`)
- Test: `src/exchange/binance/parse.rs` (`#[cfg(test)]`), `tests/loop.rs`

**Interfaces:**
- Consumes: `parse_open_orders` (`src/exchange/binance/parse.rs:245`), `RestingKind`, `signed(SignedMethod::Get, "/fapi/v1/openOrders", ...)`.
- Produces:
  - `pub struct Protection { pub stop: Option<Decimal>, pub take_profit: Option<Decimal> }`
  - `Executor::resting_protection(&self, symbol: &str) -> Result<Protection, ExchangeError>` (default `Ok(Protection::default())`)
  - `pub fn protection_gap(want: Protection, got: Protection) -> Option<String>` in `autobees::agent::loop`

- [ ] **Step 1: Write the failing tests**

In `src/exchange/binance/parse.rs` `#[cfg(test)]`, add:

```rust
#[test]
fn protection_reads_both_legs_from_open_orders() {
    let rows = serde_json::json!([
        { "symbol": "ETHUSDT", "type": "STOP_MARKET", "stopPrice": "2280" },
        { "symbol": "ETHUSDT", "type": "TAKE_PROFIT_MARKET", "stopPrice": "2240" },
        { "symbol": "BTCUSDT", "type": "STOP_MARKET", "stopPrice": "70000" }
    ]);

    let eth = parse_protection(&rows, "ETHUSDT").unwrap();
    assert_eq!(eth.stop, Some(Decimal::from(2_280)));
    assert_eq!(eth.take_profit, Some(Decimal::from(2_240)));

    let btc = parse_protection(&rows, "BTCUSDT").unwrap();
    assert_eq!(btc.stop, Some(Decimal::from(70_000)));
    assert_eq!(btc.take_profit, None, "a leg that is not resting is not protection");
}
```

In `tests/loop.rs`, add:

```rust
/// A sync that placed the stop but not the take profit leaves the position
/// half-protected. Presence is what is checked: the venue rounds the price to
/// its tick, and a rounded level is still a level.
#[test]
fn protection_gap_names_the_missing_leg() {
    use autobees::agent::r#loop::protection_gap;
    use autobees::exchange::types::Protection;

    let want = Protection {
        stop: Some(Decimal::from(2_280)),
        take_profit: Some(Decimal::from(2_240)),
    };

    assert_eq!(protection_gap(want, want), None);

    let half = Protection {
        stop: Some(Decimal::from(2_280)),
        take_profit: None,
    };
    let gap = protection_gap(want, half).expect("a missing take profit is a gap");
    assert!(gap.contains("take profit"), "the alert must name the leg: {gap}");

    let bare = Protection::default();
    let gap = protection_gap(want, bare).unwrap();
    assert!(gap.contains("stop") && gap.contains("take profit"));
}
```

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test --test loop protection_gap_names_the_missing_leg`
Run: `cargo test --lib binance`
Expected: compile errors, `protection_gap`, `Protection`, `parse_protection` not found.

- [ ] **Step 3: Implement the type, the parse, and the executor read**

`src/exchange/types.rs`:

```rust
/// What actually rests on the venue for one symbol. `None` is "not resting",
/// which is a protection gap, not a decision to trade unprotected.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Protection {
    pub stop: Option<Decimal>,
    pub take_profit: Option<Decimal>,
}
```

and on `Executor`:

```rust
/// What the venue says is resting for this symbol. Paper rests nothing, so
/// the default is empty and callers must only verify when a venue exists.
async fn resting_protection(&self, _symbol: &str) -> Result<Protection, ExchangeError> {
    Ok(Protection::default())
}
```

`src/exchange/binance/parse.rs`:

```rust
/// The protective legs resting for one symbol, from `/fapi/v1/openOrders`.
pub fn parse_protection(value: &Value, symbol: &str) -> Result<Protection, String> {
    let resting = parse_open_orders(value)?;
    Ok(Protection {
        stop: resting
            .iter()
            .find(|o| o.symbol == symbol && o.kind == RestingKind::Stop)
            .map(|o| o.stop_px),
        take_profit: resting
            .iter()
            .find(|o| o.symbol == symbol && o.kind == RestingKind::TakeProfit)
            .map(|o| o.stop_px),
    })
}
```

`src/exchange/binance/executor.rs`, inside `impl Executor for BinanceExecutor`:

```rust
async fn resting_protection(&self, symbol: &str) -> Result<Protection, ExchangeError> {
    let query = format!("symbol={symbol}");
    let value = self
        .signed(SignedMethod::Get, "/fapi/v1/openOrders", &query)
        .await?;
    parse_protection(&value, symbol).map_err(ExchangeError::Other)
}
```

(Add `parse_protection` and `Protection` to the existing imports at the top of the file.)

- [ ] **Step 4: Implement the verification in `sync_venue_protection`**

In `src/agent/loop.rs` (add `Protection` to the `use crate::exchange::types::{...}` import), add beside the other free functions:

```rust
/// The legs the venue is missing, or `None` when both are resting.
#[must_use]
pub fn protection_gap(want: Protection, got: Protection) -> Option<String> {
    let mut missing = Vec::new();
    if want.stop.is_some() && got.stop.is_none() {
        missing.push("stop");
    }
    if want.take_profit.is_some() && got.take_profit.is_none() {
        missing.push("take profit");
    }
    (!missing.is_empty()).then(|| format!("not resting: {}", missing.join(" and ")))
}
```

In `sync_venue_protection`, after the successful `sync_protection` call:

```rust
if qty.is_zero() {
    return;
}
let want = Protection { stop, take_profit };
match self.exec.resting_protection(symbol).await {
    Ok(got) => {
        if let Some(gap) = protection_gap(want, got) {
            let text = format!("{symbol}: protection {gap} after sync");
            let _ = self.memory.append_journal("protection", Some(symbol), &text, "", None);
            alerts::send(format!("autobees: {text}"));
            self.reconcile_due.store(true, Ordering::Relaxed);
        }
    }
    Err(err) => tracing::warn!("protection not readable for {symbol}: {err}"),
}
```

Nothing in this path cancels an order. Be precise about what that buys: a
failed take-profit leg leaves the stop resting, and the next sync cancels and
re-places both legs (that is how `sync_protection` works at
`src/exchange/binance/executor.rs:516-526`). So the guarantee is "the
verification never removes protection", not "the stop outlives every later
sync". The alert is what makes the gap visible before the next sync hides it.

- [ ] **Step 5: Run tests to verify they pass**

Run: `cargo test --test loop protection_gap_names_the_missing_leg`
Run: `cargo test --lib binance`
Expected: PASS.

- [ ] **Step 6: Update the honest-limits line and commit**

In `docs/IMPLEMENTATION-STATUS.md`, under "Honest limits":

```
- **Protection is verified** after every sync with `openOrders`: a leg that did not rest is journalled, alerted, and forces a reconcile. The verification itself cancels nothing, so the leg that did rest keeps protecting until the next sync re-places both.
```

```bash
git add src/exchange/types.rs src/exchange/binance/parse.rs src/exchange/binance/executor.rs \
        src/agent/loop.rs tests/loop.rs docs/IMPLEMENTATION-STATUS.md
git commit -m "fix(exchange): verify the protective legs actually rest after a sync"
```

---

### Task 6: The dashboard never shows an entry price as the mark

**Files:**
- Create: `dashboard/src/positions.ts`
- Create: `dashboard/tests/positions.test.mjs`
- Modify: `dashboard/src/components/QueenColumn.tsx:87-153`

**Interfaces:**
- Consumes: `Position` from `dashboard/src/useFeed.ts:3-11`.
- Produces: `positionView(p: PositionLike, marks: Record<string, string>) -> { mark: number | null; unrealised: number | null; notional: number | null }`.

- [ ] **Step 1: Write the failing test**

`dashboard/tests/positions.test.mjs`:

```js
import { test } from "node:test";
import assert from "node:assert/strict";
import { positionView } from "../src/positions.ts";

const short = {
  symbol: "ETHUSDT",
  side: "short",
  qty: "-0.011",
  entry: "2254.99",
  leverage: 3,
  stop_px: "2280",
  take_profit_px: "2240"
};

test("a live mark prices the position", () => {
  const view = positionView(short, { ETHUSDT: "2232.49" });
  assert.equal(view.mark, 2232.49);
  assert.ok(Math.abs(view.unrealised - 0.2475) < 1e-9);
  assert.ok(Math.abs(view.notional - 24.55739) < 1e-9);
});

test("a missing mark is missing, not the entry price", () => {
  const view = positionView(short, {});
  assert.equal(view.mark, null);
  assert.equal(view.unrealised, null);
  assert.equal(view.notional, null);
});

test("a zero price is not a mark", () => {
  const view = positionView(short, { ETHUSDT: "0" });
  assert.equal(view.mark, null);
});
```

- [ ] **Step 2: Run test to verify it fails**

Run: `cd dashboard && pnpm test`
Expected: FAIL, cannot find module `../src/positions.ts`.

- [ ] **Step 3: Implement the pure view**

`dashboard/src/positions.ts`. It imports nothing so `node --test` can load it
directly: node strips the types but resolves ESM specifiers literally, so a
bare `"./format"` import would fail here.

```ts
export interface PositionLike {
  symbol: string;
  side: "long" | "short";
  qty: string;
  entry: string;
  leverage: number;
  stop_px: string | null;
  take_profit_px: string | null;
}

export interface PositionView {
  mark: number | null;
  unrealised: number | null;
  notional: number | null;
}

const num = (value: unknown): number => {
  const n = typeof value === "number" ? value : Number(value);
  return Number.isFinite(n) ? n : 0;
};

/**
 * The position's live numbers. A symbol with no mark is unknown, not flat:
 * substituting entry would render "$0.00 unrealised" for a position that is
 * actually moving, which reads as a live figure.
 */
export function positionView(p: PositionLike, marks: Record<string, string>): PositionView {
  const raw = marks[p.symbol];
  const mark = raw === undefined ? null : num(raw);
  if (mark === null || mark === 0 || !Number.isFinite(mark)) {
    return { mark: null, unrealised: null, notional: null };
  }
  const qty = num(p.qty);
  return {
    mark,
    unrealised: (mark - num(p.entry)) * qty,
    notional: Math.abs(qty) * mark
  };
}
```

`PositionLike` is structurally identical to `Position` in `useFeed.ts`, so the
component passes a `Position` without a cast.

- [ ] **Step 4: Use it in the card**

In `dashboard/src/components/QueenColumn.tsx`, replace lines 109-115 with:

```tsx
const view = positionView(p, s?.marks ?? {});
const mark = view.mark;
const upnl = view.unrealised;
const notional = view.notional;
const stop = p.stop_px ? num(p.stop_px) : null;
const take = p.take_profit_px ? num(p.take_profit_px) : null;
```

and render the unknowns as `—`. The class expression must be null-guarded
first: `upnl >= 0` on `number | null` no longer type-checks, and `tsc` runs in
`pnpm build`.

```tsx
<span className="pos-size num">{notional === null ? "—" : usd(notional, 0)}</span>

<span className={`pos-pnl num ${upnl === null ? "" : upnl >= 0 ? "good" : "bad"}`}>
  {upnl === null ? "—" : signedUsd(upnl)}
</span>
<span className="dim">{upnl === null ? "no mark" : "unrealised"}</span>

{/* ... */}
mark <b>{mark === null ? "—" : price(mark)}</b>
```

Add the import at the top of the file: `import { positionView } from "../positions";`

- [ ] **Step 5: Run tests and build**

Run: `cd dashboard && pnpm test`
Expected: PASS (the three new tests plus the existing staff tests).

Run: `cd dashboard && pnpm build`
Expected: `tsc --noEmit` clean, Vite build written to `dist/`.

- [ ] **Step 6: Commit**

```bash
git add dashboard/src/positions.ts dashboard/tests/positions.test.mjs dashboard/src/components/QueenColumn.tsx
git commit -m "fix(dashboard): show a missing mark as missing, never as the entry"
```

---

## Final verification

- [ ] `cargo test` — all suites green.
- [ ] `cargo clippy --all-targets` — no new warnings.
- [ ] `cd dashboard && pnpm test && pnpm build` — green.
- [ ] Restart the paper engine and confirm the open ETHUSDT short closes at its take profit on the first tick after 2240 is crossed, with a `venue` journal row (not `guard`) and one recorded trade.
- [ ] Confirm a live engine never produces a `venue` journal row: `protection_fills` is empty there, and the exit is adopted by reconcile.
