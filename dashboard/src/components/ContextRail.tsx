import type { Snapshot } from "../useFeed";

export function ContextRail({
  snapshot,
  connected
}: {
  snapshot: Snapshot | null;
  connected: boolean;
}) {
  const equity = snapshot ? Number(snapshot.equity) : 0;
  const free = snapshot ? Number(snapshot.free_margin) : 0;
  const used = snapshot ? Number(snapshot.margin_used) : 0;
  return (
    <div className="card">
      <h2>context</h2>
      <dl className="kv">
        <dt>equity</dt>
        <dd className="mono">{equity.toFixed(2)}</dd>
        <dt>free collateral</dt>
        <dd className="mono">{free.toFixed(2)}</dd>
        <dt>margin used</dt>
        <dd className="mono">{used.toFixed(2)}</dd>
        <dt>agent</dt>
        <dd className={snapshot?.agent_enabled ? "ok" : "muted"}>
          {snapshot?.agent_enabled ? "enabled" : "disabled"}
        </dd>
        <dt>feed</dt>
        <dd className={connected ? "ok" : "bad"}>{connected ? "live" : "offline"}</dd>
      </dl>
      <div className="marks">
        {Object.entries(snapshot?.marks ?? {}).map(([symbol, mark]) => (
          <span key={symbol} className="tag mono">
            {symbol} {Number(mark).toFixed(2)}
          </span>
        ))}
      </div>
    </div>
  );
}
