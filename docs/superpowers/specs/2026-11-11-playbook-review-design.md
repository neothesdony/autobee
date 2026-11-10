# Playbook Review — Design

**Status:** implemented. The owner still decides; the analyzer only advises.

## Intent

Every playbook the Queen proposes is currently stored inactive and then forgotten.
v8 is the proof: written mid-decision at 09:06:50 on 2026-11-09, never evaluated,
still sitting in `queen_playbook`. The owner has no surface to accept or refuse it,
and no independent reading of what the edit actually does.

This adds three things:

1. **A review runner.** As soon as a proposal is stored, a read-only analyzer
   compares it with the active playbook and the current tape, and records a
   verdict with findings.
2. **A decision surface on the Queen card.** `v8 pending`, the verdict, the
   one-line reason, and `Approve` / `Reject`.
3. **An audit trail.** Approve activates the version and exports the tracked
   copy; Reject writes a refusal row. Both are attributed to `owner`.

The owner makes the decision. Nothing activates itself.

## Goals

- Every inactive proposal newer than the active playbook gets exactly one stored review.
- The review names, in plain text, what the edit adds and what it removes.
- A removed code-enforced guard is always visible, even if the model likes the rest.
- The review is grounded in numbers the code fetched (1h/15m indicators, funding)
  for the top-N names at review time, not in the Queen's own narrative.
- Approve and Reject are one click, authenticated by the existing `CONTROL_TOKEN`.
- A failed or slow analysis never blocks order placement or the exit guard, and never
  reads as approval.

## Non-goals

- No auto-activation, no probation, no timer-based rollback.
- No replacement for the shadow A/B window; that path is unchanged.
- No editing the candidate body from the dashboard.
- No re-analysis button in v1. The analysis carries `tape_ts`; if the tape has moved,
  reject and let the Queen propose again.
- No approval from chat or the CLI beyond the existing `playbook activate`.

## Anti-goals

- A proposal governing trades before the owner presses Approve.
- An analyzer failure rendering as `approve`, or as a blank card.
- A diff that hides a real edit because a sentence moved or was reordered.
- Buttons that silently do nothing when the owner key is wrong.
- A rejected version coming back through the shadow window.

## Approaches considered

**A. Pending gate (chosen).** Proposal stays inactive; review runs; the card offers
Approve/Reject. The Queen keeps trading the active version until the owner acts.
Trade-off: no immediate effect from a good proposal — acceptable, proposals are
rare and the owner is the decision-maker.

**B. Live then ratify.** Activate on write, review against the tape it already
governs, Approve keeps it, Reject reverts. Rejected because it hands a mid-decision
proposal live authority for as long as the owner is away, and needs a rollback
state machine (previous version, revert export, in-flight orders under two bodies).

**C. Hybrid probation.** Auto-activate only when the analyzer finds no removed guard
and a trigger that fires today, with a 2-hour window. Rejected: still auto-activation,
plus a timer, for a problem the owner can solve with one click.

## How it works

### Trigger

`QueenLoop` reviews at three points, all after the money path has run:

- at `run()` start, after the guard task is spawned, for any unreviewed proposal
  (this picks up v8 on the first boot);
- at the end of `cycle_with`, after `execute_actions`, so a proposal written by the
  `playbook_write` tool is reviewed in the same cycle it was booked;
- on the no-action hold return and on the schema-refusal early return, so a proposal
  written by a turn that placed no orders is still picked up in the same cycle.

One review at a time. If a newer proposal appears mid-review, the next cycle reviews
it and the older pending review is marked `superseded`. When no analyzer is wired
(tests, or a runtime without one), the method returns without writing a row and
without retrying forever.

### Deterministic pass (Rust, no tokens)

`diff_playbooks(active, candidate)` splits both bodies into sections and sentences
and returns:

- `added`, `removed` — sentence-level, whitespace-normalized, order-insensitive;
- `removed_guards` — removed sentences carrying one of the eight guard markers
  (`code`, `reject`, `refus`, `never`, `must`, `do not`, `1%`, `cap`). v8 produces
  four: the "state the code's count" clause, *"an entry above it is rejected"*,
  *"the venue refuses the order"*, and *"do not add to a trade whose edge has
  decayed"*. Its fifth deletion (*"A thesis that needs a second channel to stay
  alive is already dead"*) carries no marker and lands in plain `removed`;
- `duplicates` — added sentences whose **containment** against a sentence that
  remains is ≥ 0.5: `|shared tokens| / |added tokens|`, tokens 2+ alphanumerics
  (so `15m` and `ema20` count). Jaccard is wrong here: v8's added selection line
  scores 0.31 Jaccard but 0.57 containment against the `edge_thesis` long rule.
  An added sentence shorter than 5 tokens is never a duplicate;
- `empty_change` — nothing added and nothing removed.

### Tape (Rust, one fetch per name)

For the top `AGENT_PLAYBOOK_REVIEW_COINS` (default 10) by 24h quote volume, fetch
100×1h and 50×15m candles and compute, with the existing `indicators` module:

`1h rsi14 · 1h close vs EMA20 % · 1h EMA20 slope % · 1h range position ·
15m close vs EMA20 % · run of consecutive higher 15m lows · last 15m volume ÷
10-bar average · funding · last price`

Rendered as one compact table. `tape_ts` is the fetch time.

### Model pass (one plain completion, no tools)

`BrainWorkerService` gains `complete(system, user)` — the same `ChatToolBrain::complete`
path the playbook proposer already uses. The loop wraps the analyzer call in the
worker deadline (`tokio::time::timeout(WORKER_DEADLINE_MS)`) and checks
`spend.remaining()` first; a capped-out review writes `uncertain` with
`summary = "analysis skipped: daily spend cap"` and makes no model call. The prompt
carries: the candidate body, the active body, the deterministic diff, the tape
table, and CORE RULES 2–6. It returns:

```json
{"verdict":"approve|reject|uncertain","summary":"one sentence",
 "fits_tape":true,"coins":["BNBUSDT"],
 "findings":["...","..."]}
```

Parsed leniently (fenced JSON, leading prose, trailing prose tolerated). A parse
failure or a transport failure is `None`, never a default approve.

### Verdict combination (deterministic)

```
empty_change                          -> reject    "no material change"
removed_guards not empty              -> reject    "removes code-enforced guard: <first>"
all added sentences are duplicates    -> reject    "new text duplicates existing clauses"
otherwise                             -> model verdict, or uncertain when None
```

The model's own findings are stored either way, so a `reject` shows the model's
reasoning even when the deterministic rule overrode it.

### Storage

```sql
CREATE TABLE IF NOT EXISTS queen_playbook_review (
  version  INTEGER PRIMARY KEY,
  ts       INTEGER NOT NULL,
  model    TEXT    NOT NULL,
  verdict  TEXT    NOT NULL,   -- approve | reject | uncertain
  summary  TEXT    NOT NULL,
  diff     TEXT    NOT NULL,   -- JSON PlaybookDiff
  findings TEXT    NOT NULL,   -- JSON Vec<String>
  tape_ts  INTEGER NOT NULL,
  status   TEXT    NOT NULL    -- pending | approved | rejected | superseded
);
```

One row per version. `unreviewed_playbook()` returns the newest inactive version
above the active one with no row. It deliberately does **not** filter on
`reason LIKE 'queen proposal%'` (the existing `latest_inactive_queen_playbook`
does): v8's reason is free text and must still be picked up.

The card's `reason` and `created` come from `queen_playbook`, not from the review
row: `pending_playbook_review()` joins the two tables so the view can show what the
Queen wrote and when, beside the review's own `ts`.

### Shadow interaction

The shadow A/B path also calls `activate_playbook` (`loop.rs:1653`). The review
feature must not fight it:

- before promoting, `maybe_evolve` refuses when the version's review is `rejected`,
  or when `version <= current` (an owner approval mid-window makes the window
  self-comparing);
- when the owner approves a version that is currently shadowing, the next promotion
  is refused by the `version <= current` rule and the window is dropped.

### Owner decision

Both routes require `version` to be inactive **and newer than the active version**,
and refuse (409) when its review status is `rejected` or `superseded`. A version with
no review row is still actionable — the analysis is advice, and a failed review must
not trap a proposal.

- `POST /control/playbook/approve {"version":8}` →
  `activate_playbook(8, "owner", "owner approved after review")`,
  `export_playbook`, status `approved`, older pendings `superseded`.
- `POST /control/playbook/reject {"version":8,"reason":"..."}` →
  audit row `(version, sha, actor "owner", active 0, reason)`, status `rejected`.
  An absent reason stores `"rejected without a reason"`.

Both reuse `authorized()` (`CONTROL_TOKEN` bearer, route disabled without a token).
Both mutate the snapshot (`pending_playbook = None`) and publish `snapshot` +
`playbook_change`, so the board updates without waiting for the next cycle.

### Dashboard

- Snapshot gains `pending_playbook: PlaybookReviewView | null` with typed
  `added / removed / removed_guards / findings`, `verdict`, `summary`, `tape_ts`,
  `reviewed_at`, and the proposal's `created` / `reason`.
- **Queen card:** a strip under the chips — `v8 pending`, verdict chip
  (gold/violet/red), summary, `tape 3m`, `Approve`, `Reject`. Inline error line;
  buttons disable while in flight.
- **Mind → Playbook card:** the full review — removed lines struck through,
  added lines marked, findings list, model, tape age. The active body stays below.
- **Owner key:** a small key control in the header stores `CONTROL_TOKEN` in
  `localStorage` under `autobees.control.token`; the buttons use it. Missing or
  wrong key fails loudly ("owner key rejected").
- New SSE kind `playbook_review`.
- The Vite dev proxy must forward `/control` alongside `/snapshot`, `/events`
  and `/health`, or the buttons 404 in `npm run dev`.

## Constraints

- Rust 2024, `rust-version = "1.85"`; clippy `-D warnings`; no new dependencies.
- The server keeps its rule: control routes flip state, never touch the money path.
  Activating a playbook and writing the audit row is SQLite + file I/O only.
- `activate_playbook` is called by the owner's approve route, the CLI, and the
  shadow promotion. This feature adds only the first; it never weakens the others.
- Reviews respect the worker deadline (`tokio::time::timeout`) and pre-check the
  daily spend cap; a capped-out review makes no model call and stores `uncertain`
  with `summary = "analysis skipped: daily spend cap"`.
- Every persisted model string goes through `redact`, as the journal already does.
- Analysis runs after `execute_actions`; it must not delay order placement or the
  exit guard.

## What is left to the builder

- Exact prompt wording for the review, within the pinned JSON contract.
- Table and chip styling inside the existing token system.
- Whether the strip expands in place or links to the Mind card (either is fine;
  the Mind card carries the detail either way).
