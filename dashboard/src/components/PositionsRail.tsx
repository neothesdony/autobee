import type { Position } from "../useFeed";

export function PositionsRail({ positions }: { positions: Position[] }) {
  return (
    <div className="card">
      <h2>open positions</h2>
      {positions.length === 0 ? (
        <p className="muted">flat — no risk on the book</p>
      ) : (
        <ul className="rows">
          {positions.map((p) => (
            <li key={p.symbol} className="row">
              <span className="mono">{p.symbol}</span>
              <span className={p.side === "long" ? "ok" : "bad"}>{p.side}</span>
              <span className="mono">{Number(p.qty).toFixed(4)}</span>
              <span className="mono muted">@ {Number(p.entry).toFixed(2)}</span>
              <span className="mono">{p.leverage}x</span>
              <span className="mono bad">
                {p.stop_px ? `stop ${Number(p.stop_px).toFixed(2)}` : "no stop"}
              </span>
            </li>
          ))}
        </ul>
      )}
    </div>
  );
}
