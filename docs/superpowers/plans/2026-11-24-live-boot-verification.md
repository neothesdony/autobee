# Live boot verification: a transport blip is not a verdict

**Goal:** A live boot that cannot reach the venue must not be reported — or remembered — as
"the account is not tradeable", and it must recover on its own once the venue answers.

**Evidence (from the log, not inferred):**

```
2026-11-24T12:37:16.693Z market request  /fapi/v1/exchangeInfo
2026-11-24T12:37:21.695Z WARN  exchangeInfo unavailable (exchange timeout: …)     ← 5.00s
2026-11-24T12:37:26.697Z market request  /fapi/v1/ticker/24hr
2026-11-24T12:37:31.698Z WARN  quote volumes unavailable (exchange timeout: …)    ← 5.00s
2026-11-24T12:37:31.698Z venue public request /fapi/v1/time
2026-11-24T12:37:36.700Z venue signed request  /fapi/v1/positionSide/dual
2026-11-24T12:37:41.704Z venue transport failure /fapi/v1/positionSide/dual        ← 5.00s
2026-11-24T12:37:41.704Z ERROR live account is not tradeable: exchange transport: …
2026-11-24T12:37:46.165Z venue signed response /fapi/v2/account status=200 OK
2026-11-24T12:37:46.825Z reconciler: venue account read wallet=371.85046442 positions=0
2026-11-24T12:38:40.161Z shutdown signal received
```

Every outbound connect failed for ~30s (each attempt burned exactly the 5s `connect_timeout`);
five seconds after the last failure the account read returned `200 OK` with `canTrade: true`.
The account was never in hedge mode. The failure is a network blip, and it cost the run.

**Why one blip stops trading:**

1. `main` (`src/main.rs:168-181`) calls `ensure_tradeable()` **once**, with no retry.
2. Any `Err` from it is printed as *"live account is not tradeable"* and sets `paused = true`
   for the life of the process. Nothing ever re-runs the check.
3. The same branch skips the boot reconcile, so `snapshot.start_equity` stays at
   `AUTOBEES_START_CASH` (500 in `.env`) while the wallet is 371.85 — a 25% drawdown the
   account never had, reported from the first cycle onward.
4. `POST /resume` clears the pause **without** re-running the check, so the operator's only
   remedy puts the engine back to trading with an unverified account mode.
5. The transport error text drops the reqwest cause chain, so the log cannot say *why*
   (connect timeout vs DNS vs TLS). `get_public` even classifies the same failure as
   `Timeout` while `signed` calls it `Transport`.

**Fix:**

- Boot verification retries for a bounded window and only a *refusal* (4xx / hedge mode) is a
  verdict. A venue that never answers produces `Unverified`, which is reported as such.
- The gate moves into `LiveReconciler::reconcile`, before `venue_ok` is set: the book is only
  trustworthy if the account is one-way, so the reconcile loop heals a degraded boot by itself
  and `/resume` can no longer skip the check.
- The first verified live reconcile adopts the wallet as `start_equity` (and as the peak when
  no peak was ever stored), so a deferred boot no longer measures from configured cash.
- Transport errors carry the cause chain, and a connect timeout is named a timeout.

**Seams under test:**

| Seam | Catches | Misses |
|------|---------|--------|
| `runtime::verify_live_account(&QueenLoop, window)` | a transient transport failure ending the boot; a hedge-mode refusal being retried | real network behaviour (stubbed executor) |
| `LiveReconciler::reconcile().venue_ok()` | trading on an account whose mode was never verified | whether the venue actually enforces one-way |
| `QueenLoop::reconcile()` → `snapshot.start_equity`/`peak_equity` | phantom drawdown after a deferred boot | dashboard rendering |

## Tasks

- [x] Task 1 — `verify_live_account` + `BootOutcome` with a bounded retry window
      (`src/agent/runtime.rs`, `BOOT_VERIFY_WINDOW = 90s`).
- [x] Task 2 — `main` reports `Ready` / `Refused` / `Unverified` truthfully; only `Refused`
      pauses. `Unverified` leaves new risk blocked by `venue_ok` and lets the loop heal.
- [x] Task 3 — `LiveReconciler` refuses `venue_ok` when `ensure_tradeable` fails; a transient
      failure keeps the last verdict, an unanswered first check earns none.
- [x] Task 4 — the first verified live reconcile adopts the venue baseline (`start_equity`, and
      the peak when it never came from the database, persisted).
- [x] Task 5 — transport error text carries the cause chain; a connect timeout is `Timeout`.

## What the log would say now

The same 30s outage at 12:37:

```
WARN  live boot verification failed attempt=0 reason="…positionSide/dual: …: client error (Connect): tcp connect error: Connection timed out"
WARN  live boot verification failed attempt=1 reason="…"
INFO  live account reconciled: wallet 371.85046442
```

and if the venue had stayed down for the full window:

```
WARN  live boot could not verify the account: …; new risk stays blocked
INFO  autobees listening on :3000
INFO  guard requested a reconcile / reconciler: venue account read … / venue_ok = true
```

## Tests

| Test | Guards |
|------|--------|
| `a_transport_blip_at_boot_does_not_end_live_verification` | retry across `Transport` + `Timeout` |
| `a_hedge_mode_account_is_a_refusal_not_a_retry` | a refusal is not retried |
| `a_venue_that_never_answers_is_unverified_not_untradeable` | bounded retries, then `Unverified` |
| `a_hedge_mode_account_never_earns_venue_ok` | runtime gate blocks new risk |
| `an_unanswered_first_gate_never_earns_venue_ok` | no verdict out of silence |
| `an_unanswered_gate_keeps_the_last_verdict` | a blip does not take the guard offline |
| `the_first_verified_live_reconcile_adopts_the_venue_baseline` | baseline + persisted peak |
| `adopting_the_baseline_keeps_a_stored_peak` | history is not reset |
| `the_venue_baseline_is_adopted_once` | later wallets are PnL |
| `a_transport_failure_carries_the_cause` | the message names the fault |

