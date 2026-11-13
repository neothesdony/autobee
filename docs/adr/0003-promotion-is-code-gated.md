# Promotion is code-gated: the Queen proposes, code promotes

Status: accepted. Recorded retrospectively on 2026-11-14, describing behaviour shipped earlier.

Context: the Queen writes her own playbook, which makes self-modification the most dangerous loop in
the system. A candidate is therefore stored inactive, shadow-replayed on a cloned paper book, and
compared with the live version on the same window; only the promotion rule — which lives in code, not
in the playbook — can activate it. A candidate that would stop trading outright is refused, an owner
rejection is honoured, and every activation writes an audit row.

## Considered options

Letting the Queen activate a version directly when she judges it better. Rejected because the entity
being improved would also be the entity certifying the improvement, and because a thin sample would
read as evidence.

## Consequences

The loop can stall: a cadence that marks a proposal due does not by itself produce a promotable body.
That is acceptable — a stalled loop keeps the current behaviour, which is always a valid state.

## Amendment, 2026-11-14

Practice stopped matching the decision. Every activation in the audit trail — v7, v9, v10, v11 — carries
`actor: owner`, and one proposal (v8) was rejected without a reason. The gate has never promoted
anything, so the "code promotes" half of this ADR has never been exercised outside tests.

Owner approval is therefore **an override, not the mechanism**. Approving a proposal is a legitimate
refusal to wait for a window; it is not the normal route to activation. If the gate cannot act — because
a window is too thin, or because a candidate becomes active before its window closes — the answer is to
fix the window and the sample floor, not to keep approving by hand.

Concretely, this amendment commits to: a window is abandoned when its candidate becomes the active
playbook; a candidate needs a minimum number of trades, not merely one, before the expectancy
comparison means anything; and the gate is expected to promote at least once, so that we learn whether
it is too strict rather than assuming it is generous.

