# The shadow replay books by the live rules

Status: accepted. Decided 2026-11-14, amending behaviour shipped earlier.

Context: the shadow window decides whether a candidate playbook is promoted. Both sides are replayed
from `ShadowWindow`'s recorded intents and per-decision marks, and the gate compares their expectancy
and drawdown (ADR-0005). The replay claimed in its own doc comment to follow the live rules, and it
did not: it never armed a position's protective levels, so a stop could not fire; it sized a trim at
the entry price where the live path sizes at the mark; it started from a flat book, so the close of a
position the engine was already holding was skipped; and it priced fills with its own arithmetic
rather than the paper executor's.

The consequence is not a rounding error. A book with no stop has unbounded loss per trade, so its
drawdown and its expectancy describe an engine that does not exist — and that book was the evidence
for promoting a new playbook.

## Decision

The rules that decide what an action does to the book live in one module, `agent::book`, and both
paths cross it: the cycle, and the shadow replay. Book step is the glossary's word for one such
application.

- A position is armed with the levels its order carries, as the cycle arms it.
- A stop is sampled at each decision's marks, before that decision's intents are applied, and booked
  through the guard's own predicate and close order. The window samples drawdown on the same
  decisions, so a finer stop path would be more precise than the metric it feeds.
- A trim is sized at the mark.
- The exit floor is book mechanics. A position with no thesis is still held to it; unknown age means
  no stale escape.
- Both books start from the ledger the engine holds when the window opens.
- Every booked fill counts as a trade; expectancy is net of the same fee and slippage the paper path
  pays, at the venue's step size.
- Admission is not replayed. A recorded intent has already passed the quorum and the venue's limits,
  and the window does not carry the memos to re-run them.
- The window carries a fidelity stamp. A window recorded under older rules is refused and cleared
  with a journal row, never evaluated across two rule sets.

The gate itself is untouched: same thresholds, same tolerance.

## Consequences

Expect some candidates that would have promoted under the old replay to be discarded now, and expect
the first post-change window to look worse than the last pre-change one. That is the measurement
becoming honest, not the strategy degrading; the two must not be compared.

The replay is still a model. It has no memos, no funding, and one mark map per decision, so a stop
that gaps between decisions is booked at the next decision's mark. Those limits are the module's
documented interface, not accidents to be rediscovered.

A future rule that changes what the book holds belongs in `agent::book`. A rule that only changes
what the engine is willing to attempt belongs in admission. Putting one in the other is how the two
paths diverged in the first place.
