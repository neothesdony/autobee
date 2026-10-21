import type { CardDef } from "../cards";
import { ago, bytes, compact, duration, modeLabel, num, plainPct, signedUsd, usd } from "../format";
import type { Snapshot } from "../useFeed";
import { Card, CardHead, Chip, Empty, Meter, Rows } from "./ui";

export const opsCards: CardDef[] = [
  { id: "ops.spend", title: "Model spend", render: ({ snapshot }) => <SpendCard snapshot={snapshot} /> },
  { id: "ops.readiness", title: "Readiness", render: ({ snapshot }) => <ReadinessCard snapshot={snapshot} /> },
  { id: "ops.trades", title: "Closed trades", render: ({ snapshot }) => <RecentTradesCard snapshot={snapshot} /> },
  {
    id: "ops.system",
    title: "System",
    render: ({ snapshot, connected }) => <SystemHealthCard snapshot={snapshot} connected={connected} />
  },
  { id: "ops.config", title: "Configuration", render: ({ snapshot }) => <ConfigCard snapshot={snapshot} /> }
];

export function OpsHead() {
  return (
    <div className="col-head">
      <span className="col-mark ops" aria-hidden />
      <span className="eyebrow">ops</span>
      <span className="col-note">money &amp; machinery</span>
    </div>
  );
}

function SpendCard({ snapshot }: { snapshot: Snapshot | null }) {
  const s = snapshot;
  const spend = num(s?.spend_today);
  const cap = num(s?.spend_cap);
  const tokens = num(s?.spend_tokens);
  // A cap with a missing token price cannot trip. Say so, rather than showing
  // a spend of zero next to a six-figure token count.
  const unpriced = s?.spend_unpriced === true;
  return (
    <Card className="spend-card">
      <CardHead
        eyebrow="model spend"
        value={unpriced ? "unpriced" : usd(spend, 3)}
        sub="today"
        tone={unpriced ? "red" : "teal"}
      />
      <Meter
        label="daily cap"
        value={spend}
        max={cap}
        text={
          unpriced
            ? "cap inert · token price unknown"
            : cap > 0
              ? `${usd(spend, 3)} / ${usd(cap, 0)}`
              : `${usd(spend, 3)} · no cap`
        }
        tone={unpriced ? "red" : "teal"}
      />
      <Rows
        items={[
          ["cap", cap > 0 ? usd(cap, 0) : "none"],
          ["tokens", compact(tokens)],
          ["provider", s?.provider || "—"],
          ["model", s?.model || "—"],
          ["reasoning", s?.reasoning_effort || "provider default"]
        ]}
      />
    </Card>
  );
}

function ReadinessCard({ snapshot }: { snapshot: Snapshot | null }) {
  const s = snapshot;
  // An empty calibration table reports a mean of 0, and 0 is also a perfect
  // Brier score, so the count has to travel with the number.
  const calSamples = s?.calibration_samples ?? 0;
  const brier = calSamples > 0 ? `${num(s?.calibration).toFixed(3)} (n=${calSamples})` : "— (n=0)";
  return (
    <Card className="readiness-card">
      <CardHead
        eyebrow="readiness"
        value={`${s?.closed_trades ?? 0}`}
        sub="closed trades"
        tone="gold"
      />
      <Rows
        items={[
          ["calibration", `Brier ${brier}`],
          ["shadow", s?.shadow || "—"],
          ["decisions", `${s?.decisions ?? 0}`],
          ["tool calls", `${s?.tool_calls ?? 0}`],
          ["workers", `${s?.workers ?? 0}`],
          ["margin used", plainPct((num(s?.margin_used) / Math.max(num(s?.equity), 1)) * 100)]
        ]}
      />
    </Card>
  );
}

function RecentTradesCard({ snapshot }: { snapshot: Snapshot | null }) {
  const trades = snapshot?.recent_trades ?? [];
  return (
    <Card className="trades-card">
      <CardHead
        eyebrow="closed trades"
        value={snapshot?.closed_trades ?? trades.length}
        sub="recent realised"
        tone="gold"
      />
      {trades.length === 0 ? (
        <Empty>
          <span className="dim">No closed trades yet.</span>
        </Empty>
      ) : (
        <div className="trades">
          {trades.map((trade, i) => {
            const pnl = num(trade.pnl);
            return (
              <div className="trade-row" key={`${trade.coin}-${trade.ts}-${i}`}>
                <span className="trade-coin">{trade.coin}</span>
                <Chip tone="violet">{trade.edge_class}</Chip>
                <span className="dim num">{ago(trade.ts)}</span>
                <span className={`num ${pnl >= 0 ? "good" : "bad"}`}>{signedUsd(pnl)}</span>
              </div>
            );
          })}
        </div>
      )}
    </Card>
  );
}

function SystemHealthCard({
  snapshot,
  connected
}: {
  snapshot: Snapshot | null;
  connected: boolean;
}) {
  const s = snapshot;
  return (
    <Card className="system-card">
      <CardHead
        eyebrow="system"
        value={connected ? "ok" : "degraded"}
        sub={`up ${duration(s?.uptime_secs ?? 0)}`}
        tone={connected ? "green" : "red"}
      />
      <Rows
        items={[
          ["feed", connected ? "live" : "reconnecting"],
          ["last cycle", ago(s?.last_cycle_at)],
          ["database", bytes(s?.db_bytes ?? 0)],
          ["agent", s?.agent_enabled ? "enabled" : "disabled"],
          ["mode", `${modeLabel(s?.mode, s?.dry_run)}${s?.dry_run ? " · dry" : ""}`],
          ["review", `${s?.review_min ?? 0}m`]
        ]}
      />
    </Card>
  );
}

function ConfigCard({ snapshot }: { snapshot: Snapshot | null }) {
  const s = snapshot;
  return (
    <Card className="config-card">
      <CardHead eyebrow="configuration" value={s?.trigger || "—"} sub="candle trigger" />
      <Rows
        items={[
          ["mode", modeLabel(s?.mode, s?.dry_run)],
          ["dry run", s?.dry_run ? "true" : "false"],
          ["max positions", `${s?.max_positions ?? 0}`],
          ["review", `${s?.review_min ?? 0}m`],
          ["sim fee", `${num(s?.fee_bps).toFixed(1)} bps`],
          ["perception", s?.perception_provider || "—"]
        ]}
      />
      <div className="watchlist">
        <span className="eyebrow">watchlist</span>
        <div className="watchlist-chips">
          {(s?.watchlist ?? []).map((symbol) => (
            <Chip key={symbol}>{symbol}</Chip>
          ))}
          {(s?.watchlist ?? []).length === 0 ? <span className="dim">—</span> : null}
        </div>
      </div>
    </Card>
  );
}
