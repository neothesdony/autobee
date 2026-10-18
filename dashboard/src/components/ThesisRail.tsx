import type { FeedEvent } from "../useFeed";

export function ThesisRail({ events }: { events: FeedEvent[] }) {
  const theses = events.filter((e) => e.kind === "thesis").slice(0, 12);
  return (
    <div className="card">
      <h2>live thesis</h2>
      {theses.length === 0 ? (
        <p className="muted">no open thesis</p>
      ) : (
        <ul className="rows">
          {theses.map((e, i) => (
            <li key={i} className="stack">
              <span className="mono gold">{String(e.payload.coin ?? "—")}</span>
              <span>{String(e.payload.thesis ?? "")}</span>
            </li>
          ))}
        </ul>
      )}
    </div>
  );
}
