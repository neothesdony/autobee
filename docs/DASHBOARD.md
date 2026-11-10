# Dashboard

The board is a single-screen control room for one Queen. It uses a global
status strip and **five rails**: Queen, Mind, Evidence, Market, and Ops.

## Rails

- **Queen** — identity, equity hero + curve, open positions, risk meters, review
  clock.
- **Mind** — live theses and invalidation, playbook, calibration.
- **Evidence** — activity stream, tool usage, worker history/memos, code vetoes.
  Worker rows carry a staff identity — a given name and a vendored bee
  portrait — derived from the worker name in `dashboard/src/staff.ts`, so a
  channel shift and a one-off hire are both recognisable at a glance.
- **Market** — marks, funding, news desk, market-data freshness.
- **Ops** — readiness, closed trades, system health, configuration.

The header carries mode/safety, equity and P&L, open risk, decisions and next
review, model spend, process readiness, live feed, UTC clock, and uptime. An
`owner key` control in the header stores `CONTROL_TOKEN` in the browser; the
control routes refuse every request without it.

## Pending playbook review

Every Queen proposal is analyzed against the active playbook and a tape of the
top names, and stays inactive until the owner decides. The Queen card grows a
strip under the chips: `v8 · reject`, the one-line reason, the tape age, and
`Approve` / `Reject`. Approve activates the version, exports `v8.md` and clears
the strip; Reject asks for an optional reason and writes an inactive audit row.
A wrong or missing owner key shows an error on the strip instead of doing
nothing. The Mind → Playbook card carries the full review: removed guards first,
then added and removed lines, the analyzer's findings, the model and the tape
age.

## Data

`/snapshot` returns the whole board state; the same JSON is published on the
`snapshot` SSE event after every cycle. Other SSE events (`thought`, `thesis`,
`tool_call`, `worker_spawned`, `worker_memo`, `code_veto`, `review_due`,
`playbook_change`, `playbook_review`) update the stream immediately.

### Journal kinds

The board reads the Queen's journal, so the kind of a row decides which card
shows it:

| kind | what it is | card |
|---|---|---|
| `thesis` | an edge was declared | Live thesis, Activity |
| `hold` | the Queen's own decision to stand aside | Activity |
| `code_veto` | the **code** refused: the evidence gate, the venue rules, the executor | Code vetoes, Activity |
| `guard` | a stop closed a position | Activity |
| `perception` | the judge's opportunity reading | Activity |

A `hold` is the Queen's judgement; a `code_veto` is the engine refusing her.
The "Code vetoes" card reads only `code_veto` rows, so it never claims the
code stopped something the Queen stopped herself.

The engine adds the dashboard fields in `src/snapshot.rs`:

- money: equity, start equity, P&L, P&L %, free margin, margin used
- positions + marks + funding
- decision/tool/worker counts, review clock, uptime
- spend today/cap/tokens
- playbook version/reason/body, and the pending review (view, verdict, diff)
- equity curve, open theses, recent journal activity, recent worker rows
- tool usage totals, calibration rows, recent closed trades, RSS headlines
- mode/provider/model/perception provider, watchlist, trigger, fee bps, DB size

## Build

```sh
cd dashboard
pnpm install
pnpm build          # tsc --noEmit && vite build
pnpm dev            # Vite dev server, proxies /snapshot and /events to :3000
```

The web image builds the dashboard into Caddy and proxies `/snapshot`,
`/events`, and `/health` to the engine.

## Type

The type is viewport-scaled like beebots, so a 4K screen is not stuck at
desktop-sized pixels:

```css
font-size: clamp(15px, min(calc(100vw / 110), calc(100vh / 62)), 34px);
```

Computed sizes:

| Viewport | Base | Equity | Counters | Eyebrows |
|---|---|---|---|---|
| 1920×1080 | 17.4px | 52px | 30.5px | 12.5px |
| 2560×1440 | 23.2px | 70px | 40.6px | 16.7px |
| 3840×2160 | 34px | 102px | 59.5px | 24.4px |
| 1440×1000 | 15px | 45px | 26px | 10.8px |

Body copy sits at 1rem; secondary rail text is 0.75–0.9rem. Everything is in
rem, so padding, card gaps, chart height, and controls scale with the text.

## Responsive

Five rails above 1500px, three rails from 1100–1500px, two from 700–1100px, and
one below 700px. Desktop rails scroll independently; narrower screens scroll the
page.

## Resizing

On the five-rail desktop layout, drag the thin divider between two rails to
change their widths. The rest of the board shares the leftover width, so the
five rails still fit the viewport. Focus a divider and use Left/Right to nudge
it.

Each card has a small bottom grip. Dragging it sets that card's height and
leaves every other card alone; the card body scrolls when its content is
taller. Focus a grip and use Up/Down to resize that card, or Home to restore
automatic height.

## Moving cards

Each card has a grip at its top centre. Drag it up or down to reorder the card
within its rail, or drop it on another rail to move it there. Rail headings stay
fixed. Press Escape during a drag to put the card back.

Focus a card's top grip and use Up/Down to reorder within the rail, or
Left/Right to move it to the adjacent rail. New cards are appended to their
default rail if a saved layout predates them.

Widths, card heights, and card order are saved in `localStorage` under
`autobees.rail-layout.v1`. A `reset layout` footer control restores the even
five-rail layout and the default card order. Below 1500px the responsive grid
ignores saved rail widths and card heights.
