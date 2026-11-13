# Restart semantics differ by mode: paper restores its snapshot, live adopts the venue

Status: accepted. Recorded retrospectively on 2026-11-14, describing behaviour shipped earlier.

Context: an engine that dies mid-position must not come back believing something false. The two modes
have different sources of truth, so they restart differently.

Paper restores its ledger snapshot, but only when the saved starting cash matches the configured one;
otherwise it starts fresh, because a snapshot from a different account is not a book. Live restores
nothing locally: it reads positions, size, protection and wallet balance from the venue, and stays
refusing new risk until that reconcile succeeds. A live engine that cannot read its account refuses
to add exposure rather than assuming it is flat.

## Considered options

Restoring the local snapshot in live mode too, and treating the venue as a slow mirror of it. This was
rejected: the venue is the only party that actually knows what is filled, and a snapshot is exactly
the thing that goes stale while the process is dead.

## Consequences

Live boot can pause the engine indefinitely on an unreadable account. That is the intended failure —
no trading is better than trading an imagined book — and it is visible on the dashboard rather than in
a log line.
