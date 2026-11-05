# Paper/Live Parity — Design

**Status:** approved for planning
**Date:** 2026-11-04
**Trigger:** a live check of the open ETHUSDT short showed the position still held ~$14 *through* its declared take profit, with the dashboard reading "live marks".

## Intent

Paper exists to predict live. Where the paper path and the venue path
disagree, the paper book is fiction, and every strategy conclusion drawn from
it — calibration, Brier score, the playbook evolution gate — is drawn from
fiction. The parity is therefore not cosmetic: it is the validity of the whole
measurement loop.

The same check exposed a live-side failure: a venue-side take-profit fill is
noticed only by the periodic reconcile (default 300 s), so the engine can show
a phantom position for up to five minutes. And the dashboard can silently
render a position's **entry** price in the mark slot when the mark is missing,
so "live marks" is not a guarantee.

## What the code does today (evidence)

| Area | Paper | Live |
|---|---|---|
| Stop | guard closes at `mark` on the guard tick (`src/agent/guard.rs:101`) | resting `STOP_MARKET` (`closePosition=true`, `MARK_PRICE`) **plus** the same guard |
| Take profit | **nothing** — guard is built stop-only (`src/agent/runtime.rs:391-393`), `with_take_profit` has no caller, `SimExecutor` has no resting orders | resting `TAKE_PROFIT_MARKET` (`src/exchange/binance/executor.rs:512-544`) |
| Fill price | `SimExecutor::mark` falls back to `t.last` (`src/exec/sim.rs:51-58`) while the guard judges `mark` | the venue's own fill |
| Funding | none — `Executor::funding_since` returns zero for paper (`src/exchange/types.rs:230-234`) | inside the venue wallet; reconciled and journalled, not double-booked (`src/agent/loop.rs:461-498`) |
| Protection sync | no-op (`src/agent/loop.rs:319-323`) | cancel-all-then-place, verified by nothing |
| Reconcile | returns `true` immediately (`src/agent/loop.rs:357-359`) | three auth calls every `AGENT_RECONCILE_SECS` (default 300) |

The observed consequence: paper short ETHUSDT entered 2254.99 with tp 2240 was
still open at mark 2226.40, +$0.31 unrealised, while the live venue would have
filled the take profit at 2240 for about +$0.16. The Queen kept repeating
"Approaching TP 2240" in `decisions` rows 291–292 after the level had broken,
because nothing in the engine was ever going to act on it.

## Goals

1. In paper, the venue's resting protective orders — `STOP_MARKET` **and**
   `TAKE_PROFIT_MARKET` — are simulated and fire the way they do live. The
   mechanism is the same one live uses; only the venue is simulated.
2. In paper, the price a fill lands on is the price the mechanism judged — the
   mark — not a different price from a second read of the feed.
3. In paper, funding is charged at the venue's settlement timestamp and rate,
   once per settlement, surviving restarts.
4. In live, a crossed protection level that the local book still holds forces
   a reconcile instead of waiting up to five minutes for the timer.
5. In live, a protection sync that failed to rest the stop or take profit is
   detected, journalled, alerted, and forces a reconcile.
6. The dashboard never presents the entry price as a mark, and never shows a
   $0.00 unrealised figure derived from a missing mark.

## Non-goals

- Modelling venue liquidation. It needs the maintenance-margin bracket, which
  `parse_brackets` does not read today, and a paper account that cannot be
  liquidated is a known simplification, not a bug introduced here.
- A slippage model. Paper fills at the observed mark; the venue fills at its
  own price. Both are "market at the time we looked".
- The venue's exact funding basis. Paper charges `rate × notional` at the
  observed mark (entry when no mark exists); the exchange charges on its own
  margin basis. Close, not identical, and the difference is small next to the
  drift of booking nothing at all.
- Splitting maker/taker fees. Every order this engine sends is `MARKET`; the
  flat `SIM_FEE_BPS` (default 4) stays as configured, and changing its default
  would rewrite the meaning of every historical paper trade.
- Changing `Ledger::equity` to report "unpriced" instead of zero unrealised.
  The current contract understates equity and free margin when a held symbol
  has no mark, which is the safe direction: it refuses new risk rather than
  granting it. The dashboard is where "no mark" becomes visible.
- Reworking the Queen's reasoning about take profit. Once the venue owns the
  exit deterministically, a stale "approaching TP" line has no execution
  consequence.

## Decisions

**D1 — paper runs the same protective orders, on a simulated venue.**
Live protection is two resting orders on the exchange. Paper must not invent a
second, different exit mechanism (a guard flag): the executor that stands in
for the venue is the thing that fires them. `Executor` gains
`protection_fills(&[ProtectionRequest], &marks) -> Vec<Fill>`: the sim
executor fires any leg the mark has crossed, at the observed mark, with the
same fee and the same reduce-only exit side as a live market fill; the live
executor returns nothing, because the real venue fires server-side and the
engine learns on the next account read (D4 covers that latency).
The request list is built from the ledger each tick, so the simulated venue
holds no state of its own and a restart cannot lose a resting leg.
This simulated venue exists only where `build_executor` builds the sim
executor — `DRY_RUN=true` or a non-`live` mode. Real money never runs this
code path.

**D1a — one implementation of "is this level crossed".**
`stop_breached` and `take_profit_reached` keep their `Position`-shaped API but
delegate to side-based predicates in `exchange::types`, and the sim venue calls
the same predicates. Two copies of the comparison is how paper and live drift
apart in the first place.

**D1b — the guard stays stop-only everywhere.**
With the simulated venue firing both legs, `Guard::with_take_profit` loses its
last caller and is removed, along with its test. The guard remains what live
already relies on: the synchronous backstop for the stop when the venue path
produced nothing. Protection exits reach the journal, calibration, ledger
persist and thesis close through the same fill-application path either way —
that code moves into `apply_exit_fills(fills, origin)` and both callers use it.

**D2 — paper fills at the price the mechanism decided on.**
`SimExecutor::mark` and `Ticker::stop_reference()` must agree. The guard's
`stop_reference` is `mark.unwrap_or(last)`; the executor must use the same
function, not `last`. Otherwise the recorded fill price and the decision price
are two different reads of the feed.

**D3 — funding is booked at the settlement stamp the venue publishes.**
`premiumIndex.nextFundingTime` is parsed into `Funding.next_time_ms`. Paper
books `rate × notional × side_sign` (cost) into `cash` when the clock passes
that stamp, once per stamp, recording the booking in
`meta["paper:funding_booked"]` as `{symbol: ts_ms}` so a restart cannot charge
twice or skip a settlement. Mark used for notional: the current mark, falling
back to entry when the feed has no mark for that symbol.

**D4 — a crossed protection level on a still-held live position is a
reconcile trigger.**
`guard_tick` already sets `reconcile_due` when a stop is breached and the
guard produced no fill. Extend the predicate to `take_profit_reached` as well.
In live the venue owns the exit and `protection_fills` returns nothing, so the
predicate fires and the reconcile adopts the venue's flat book. In paper the
simulated venue has already filled the leg, so the position is gone and no
reconcile is scheduled.

**D5 — protection is verified, not assumed.**
`Executor` gains `resting_protection(symbol) -> Protection { stop, take_profit }`
(default: both `None`, i.e. "no venue to check"). After every `sync_protection`
the loop reads it back: expected protection (from the ledger position) versus
actual. A mismatch journals `protection`, alerts, and sets `reconcile_due`.
This is a read of one endpoint per sync, not a second account sweep.

The guarantee is bounded and must be stated that way: the verification cancels
nothing, so a leg that did rest keeps protecting; but the *next* sync cancels
all of the symbol's orders before re-placing both, so a persistently failing
leg is a repeating alert, not a state the verifier repairs. Presence is what
is compared — the venue rounds to its tick, and a rounded level is still a
level.

**D6 — a missing mark is shown as missing.**
`positionView()` moves the arithmetic out of the component so it can be
tested: `mark`, `unrealised`, and `notional` are `null` when the symbol is not
in `marks`. The card renders `—` and a "no mark" note rather than substituting
entry, which reads as a real $0.00 P&L.

## Constraints

- Rust edition 2024, `rust-version = "1.85"`, `clippy::all` + `clippy::pedantic` at warn.
- No SQLite schema change. New durable state goes in `meta` under a namespaced key.
- Paper history is not rewritten: `SIM_FEE_BPS` default and existing ledger
  snapshots stay valid; `Funding` gains a field, and every constructor is
  updated mechanically.
- A paper book restored from `meta["ledger:paper"]` must fund-charge only from
  the settlement stamps it has not already booked.
- The live path must never place an order from the dashboard or from a check
  routine; D4/D5 only read the venue and schedule a reconcile.

## Review focus (inputs the spec implies, tests must pin)

1. A held symbol absent from `marks` — a simulated protective order must not
   fire on a fabricated price, and the dashboard must not present the position
   as flat. Engine-side `Ledger::equity` keeps its current contract (an
   unpriced position contributes no unrealised), which understates equity and
   free margin; that is the conservative direction and is listed under the
   limits rather than changed here.
2. A stale book whose mark is past **both** legs — exactly one fill, the stop.
3. A negative funding rate on a short — the short is credited, the long is
   credited, and neither is charged twice.
4. A settlement stamp landing exactly on a guard tick, and a restart across a
   settlement — charged once in both cases.
5. A live position past its take profit with the venue unreachable — a
   reconcile is scheduled and the account is not marked as read.
6. A sync that rests the stop but fails to rest the take profit — the alert
   names the missing leg and the placed stop is not cancelled by the retry.

## Files this touches

- `src/exchange/types.rs` — `Funding.next_time_ms`, `ProtectionRequest`, `Executor::protection_fills`, `Executor::resting_protection`, `Protection`, the side-based breach predicates (D1, D1a, D3, D5)
- `src/exec/sim.rs` — fill price, simulated protective orders (D1, D2)
- `src/agent/guard.rs` — delegates the predicates, drops the take-profit flag (D1a, D1b)
- `src/agent/runtime.rs` — guard construction drops the take-profit argument (D1b)
- `src/exchange/binance/parse.rs` — `nextFundingTime`, `parse_protection` (D3, D5)
- `src/exchange/binance/executor.rs` — `resting_protection` impl (D5)
- `src/ledger.rs` — `funding_payment` (D3)
- `src/agent/loop.rs` — `apply_exit_fills` extraction, simulated-venue settlement, funding accrual, funding timestamps, reconcile predicate, protection verification (D1, D3, D4, D5)
- `dashboard/src/positions.ts`, `dashboard/src/components/QueenColumn.tsx` (D6)
- `docs/IMPLEMENTATION-STATUS.md` — the "honest limits" entries that stop being true
