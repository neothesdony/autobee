import { ago, bytes, compact, duration, modeLabel, num, plainPct, price, usd } from "../format";
import type { Snapshot } from "../useFeed";
import { Card, CardHead, Chip, Empty, Meter, Rows } from "./ui";

export function OpsColumn({ snapshot, connected }: { snapshot: Snapshot | null; connected: boolean }) {
  return (
    <div className="col ops">
      <div className="col-head">
        <span className="col-mark ops" aria-hidden />
        <span className="eyebrow">the ops</span>
        <span className="col-note">market &amp; machinery</span>
      </div>
      <MarketCard snapshot={snapshot} />
      <SpendCard snapshot={snapshot} />
      <HealthCard snapshot={snapshot} connected={connected} />
      <ReadinessCard snapshot={snapshot} />
      <PlaybookCard snapshot={snapshot} />
      <ConfigCard snapshot={snapshot} />
    </div>
  );
}

function MarketCard({ snapshot }: { snapshot: Snapshot | null }) {
  const s = snapshot;
  const marks = s?.marks ?? {};
  const funding = s?.funding ?? {};
  const held = new Set((s?.positions ?? []).map((p) => p.symbol));
  const symbols = Array.from(
    new Set([...(s?.watchlist ?? []), ...Object.keys(marks), ...held])
  ).filter(Boolean);

  return (
    <Card className="market-card">
      <CardHead
        eyebrow="market marks"
        value={symbols.length}
        sub={`updated ${ago(s?.market_updated_at)}`}
        tone="teal"
      />
      {symbols.length === 0 ? (
        <Empty>
          <span className="dim">Waiting for the first tick.</span>
        </Empty>
      ) : (
        <div className="market">
          <div className="market-row market-head-row">
            <span className="eyebrow">symbol</span>
            <span className="eyebrow">mark</span>
            <span className="eyebrow">funding</span>
          </div>
          {symbols.map((symbol) => {
            const mark = marks[symbol];
            const rate = funding[symbol];
            return (
              <div className={`market-row ${held.has(symbol) ? "held" : ""}`} key={symbol}>
                <span className="market-symbol">
                  {symbol}
                  {held.has(symbol) ? <span className="held-dot" aria-label="held" /> : null}
                </span>
                <span className="num market-price">{mark === undefined ? "—" : price(mark)}</span>
                <span className="num market-funding dim">
                  {rate === undefined ? "—" : `${(num(rate) * 100).toFixed(4)}%`}
                </span>
              </div>
            );
          })}
        </div>
      )}
    </Card>
  );
}

function SpendCard({ snapshot }: { snapshot: Snapshot | null }) {
  const s = snapshot;
  const spend = num(s?.spend_today);
  const cap = num(s?.spend_cap);
  const tokens = num(s?.spend_tokens);
  return (
    <Card className="spend-card">
      <CardHead eyebrow="model spend" value={usd(spend, 3)} sub="today" tone="teal" />
      <Meter
        label="daily cap"
        value={spend}
        max={cap}
        text={cap > 0 ? `${usd(spend, 3)} / ${usd(cap, 0)}` : `${usd(spend, 3)} · no cap`}
        tone="teal"
      />
      <Rows
        items={[
          ["cap", cap > 0 ? usd(cap, 0) : "none"],
          ["tokens", compact(tokens)],
          ["provider", s?.provider || "—"],
          ["model", s?.model || "—"]
        ]}
      />
    </Card>
  );
}

function HealthCard({ snapshot, connected }: { snapshot: Snapshot | null; connected: boolean }) {
  const s = snapshot;
  const now = Math.floor(Date.now() / 1000);
  const marketAge = s?.market_updated_at ? Math.max(0, now - s.market_updated_at) : null;
  const cycleAge = s?.last_cycle_at ? Math.max(0, now - s.last_cycle_at) : null;
  const stale = marketAge !== null && marketAge > 300;

  return (
    <Card className="health-card">
      <CardHead
        eyebrow="health"
        value={connected ? "ok" : "degraded"}
        sub={`up ${duration(s?.uptime_secs ?? 0)}`}
        tone={connected ? "green" : "red"}
      />
      <Rows
        items={[
          ["feed", connected ? "live" : "reconnecting"],
          ["last cycle", cycleAge === null ? "—" : ago(s?.last_cycle_at)],
          [
            "market data",
            marketAge === null ? "—" : (
              <span className={stale ? "bad" : ""}>{duration(marketAge)} old</span>
            )
          ],
          ["database", bytes(s?.db_bytes ?? 0)],
          ["agent", s?.agent_enabled ? "enabled" : "disabled"],
          ["mode", `${modeLabel(s?.mode, s?.dry_run)}${s?.dry_run ? " · dry" : ""}`]
        ]}
      />
    </Card>
  );
}

function ReadinessCard({ snapshot }: { snapshot: Snapshot | null }) {
  const s = snapshot;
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
          ["calibration", `Brier ${num(s?.calibration).toFixed(3)}`],
          ["shadow", s?.shadow || "—"],
          ["decisions", `${s?.decisions ?? 0}`],
          ["tool calls", `${s?.tool_calls ?? 0}`],
          ["workers", `${s?.workers ?? 0}`],
          ["margin used", plainPct(num(s?.margin_used) / Math.max(num(s?.equity), 1) * 100)]
        ]}
      />
    </Card>
  );
}

function PlaybookCard({ snapshot }: { snapshot: Snapshot | null }) {
  const s = snapshot;
  const body = (s?.playbook_body ?? "").trim();
  return (
    <Card className="playbook-card">
      <CardHead
        eyebrow="playbook"
        value={`v${s?.playbook_version ?? 0}`}
        sub={s?.playbook_reason || "empty"}
        tone="violet"
      />
      {body ? (
        <pre className="playbook-body">{body}</pre>
      ) : (
        <Empty>
          <span className="dim">No playbook yet.</span>
          <span className="dim">The Queen starts from an empty page and earns her rules.</span>
        </Empty>
      )}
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
          ["fee", `${num(s?.fee_bps).toFixed(1)} bps`],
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
