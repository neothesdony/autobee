# Dashboard

The board is a single-screen control room for one Queen. It uses a global
status strip and **five rails**: Queen, Mind, Evidence, Market, and Ops.

## Rails

- **Queen** — identity, equity hero + curve, open positions, risk meters, review
  clock.
- **Mind** — last thought, live theses and invalidation, decision ledger,
  playbook, calibration.
- **Evidence** — activity stream, tool usage, worker history/memos, code vetoes.
- **Market** — marks, funding, news desk, market-data freshness.
- **Ops** — model spend, readiness, closed trades, system health, configuration.

The header carries mode/safety, equity and P&L, open risk, decisions and next
review, model spend, process readiness, live feed, UTC clock, and uptime.

## Data

`/snapshot` returns the whole board state; the same JSON is published on the
`snapshot` SSE event after every cycle. Other SSE events (`thought`, `thesis`,
`tool_call`, `worker_spawned`, `worker_memo`, `validation_reject`,
`review_due`, `playbook_change`) update the stream immediately.

The engine adds the dashboard fields in `src/snapshot.rs`:

- money: equity, start equity, P&L, P&L %, free margin, margin used
- positions + marks + funding
- decision/tool/worker counts, review clock, uptime
- spend today/cap/tokens
- playbook version/reason/body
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

The scale follows beebots at its 1920×1080 reference: **16px** base, **11.5px**
uppercase eyebrows, **24px** counters (**28px** for equity), **48px** equity
hero, and **14–17px** body copy. Secondary rail text stays at 12–14px.

## Responsive

Five rails above 1500px, three rails from 1100–1500px, two from 700–1100px, and
one below 700px. Desktop rails scroll independently; narrower screens scroll the
page.
