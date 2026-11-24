# A panicked cycle is restarted in-process

Status: accepted. Recorded 2026-11-24, after the engine exited 101 in live.

Context: on 2026-11-24T13:13:05Z the cycle task panicked in `redact_inline` on a multi-byte
delimiter. Tokio contained the panic to that task, and then `main` killed the process anyway:
its `select!` polled the finished `JoinHandle`, and the graceful-stop path polled the same handle
again, which panics with "JoinHandle polled after completion". Docker's `restart: always` rebuilt
the engine from zero — a fresh boot, a venue reconcile, and a lost cycle — for a bug in one string.

`restart: always` is not a supervisor. It cannot tell a panic from a deploy, it loses the process
(snapshot state, log handle, connection pool), and it hides the frequency of the failure.

Decision: `supervise` owns the cycle. It spawns `run`, catches the `JoinError`, logs the panic
payload, and restarts after a backoff that starts at 1s, doubles to 60s, and resets after a run
that lasted a minute. Shutdown cancels the supervisor and aborts the cycle; it does not wait for a
model call to time out. `main` polls each handle once.

A child task of the cycle — today the exit guard — must not outlive it. `run` spawns the guard
through `AbortOnDrop`, so a panic unwinds the guard with the cycle that owned it. Two guards on
one book would each be willing to close the same position.

## Consequences

A panic costs one cycle and one backoff pause, and the board stays up. The engine's uptime no
longer tells you whether it has been panicking; the log line `the agent loop panicked; restarting
it` does, so a panic loop must be alerted on, not waited for.

Restarting a cycle re-adopts the venue book at the top of `run`, so a panic mid-order cannot leave
the local book believing in a position the venue does not hold. The reverse — a fill the panicked
cycle never journaled — is also settled there: the reconcile reads the venue, and divergence is
reported rather than assumed away.

This does not make panics acceptable. A panic is still a bug, and the log line is still an alert.
A change that routes a cycle failure through a process exit should be treated as re-opening this
ADR.
