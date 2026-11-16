# Exit authority is code-owned

Status: accepted. Recorded retrospectively on 2026-11-14, describing behaviour shipped earlier.

Context: a stop that is enforced by asking a model whether to honour it is not a stop. The guard
therefore closes stop-breached positions on its own, from marks it re-reads, with no decision in the
path; it refuses to act on stale marks rather than guess, and it keeps running during an owner pause,
which only stops new decisions.

Discretionary exits do belong to the Queen. The line is drawn at the breach: until the stop is hit,
exit is her judgement; once hit, it is arithmetic.

## Consequences

The model can never explain away a stop, and the guard can never be lobbied. The cost is two exit
paths to keep coherent — guard closes and Queen closes — which is why both book through the same
exit path rather than each writing the ledger themselves.

A reasonable-looking change to route guard exits through a decision should be treated as a
re-opening of this ADR, not a refactor.

## Amendment, 2026-11-16

Practice stopped matching the decision — silently. In production the runtime
built the `Guard` but only ever read `is_some()` from it; the stop-breach
close ran nowhere. Paper mode has no venue resting orders either, so stops
were enforced by nothing there. Live mode relied on the venue resting order
placed by protection sync as the sole enforcement — journal, bus event and an
alert on failure, with no local backstop.

The wiring is now real. One consolidated `agent::guard` implementation runs
on the guard cadence: it refuses a book the venue has not vouched for
(`venue_ok`), refuses to act on stale marks rather than guess, and books
through the same `Book` seam as every other exit (ADR-0006). Live mode: the
venue resting order is primary, the guard is the backstop for a
protection-sync failure. Paper mode: the guard is the only exit authority.

The no-op runner, the unused trait plumbing (`GuardRunner` /
`GuardContext` / `LedgerStore`) and the second, diverging implementation are
deleted. Tests drive `Guard` directly; there is no trait seam for a single
implementation. What code-owned means here is unchanged: the model still
cannot explain away a stop, and the guard still cannot be lobbied.
