# Dashboard

The board is a single-screen control room for one Queen, not a leaderboard for
three bees. It has a global status strip and three lenses: **Book**, **Mind**,
and **Ops**.

## Layout

- **Header** — mode/safety, equity and P&L, open risk, decision count and next
  review, model spend, process readiness, live feed, UTC clock, uptime.
- **Book** — Queen identity, equity hero + curve, open positions with live
  marks and stop/TP, risk meters, review clock.
- **Mind** — last thought, declared theses and invalidation, activity stream,
  worker history/memos.
- **Ops** — market marks and funding, model spend, health, readiness,
  playbook, configuration.

## Data

`/snapshot` returns the whole board state; the same JSON is published on the
`snapshot` SSE event after every cycle. Other SSE events (`thought`, `thesis`,
`tool_call`, `worker_spawned`, `worker_memo`, `validation_reject`,
`review_trigger`, `playbook_change`) update the stream immediately.

The engine adds the dashboard fields in `src/snapshot.rs`:

- money: equity, start equity, P&L, P&L %, free margin, margin used
- positions + marks + funding
- decision/tool/worker counts, review clock, uptime
- spend today/cap/tokens
- playbook version/reason/body
- equity curve, open theses, recent journal activity, recent worker rows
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

## Responsive

Three columns above 1280px, two columns plus a full-width Ops strip between
980px and 1280px, and one column below 680px. The desktop columns scroll
independently; smaller screens scroll the page.
