import type { FeedEvent, Snapshot } from "../useFeed";

export function ThinkingRail({
  snapshot,
  events
}: {
  snapshot: Snapshot | null;
  events: FeedEvent[];
}) {
  const thoughts = events.filter((e) => e.kind === "thought").slice(0, 8);
  const rejects = events.filter((e) => e.kind === "validation_reject").slice(0, 8);
  return (
    <div className="card">
      <h2>reasoning</h2>
      <p className="thought">{snapshot?.last_thought ?? "waiting for the first wake"}</p>
      <ul className="rows">
        {thoughts.map((e, i) => (
          <li key={i} className="stack">
            <span className="muted mono">thought</span>
            <span>{String(e.payload.rationale ?? "")}</span>
          </li>
        ))}
        {rejects.map((e, i) => (
          <li key={`r${i}`} className="stack">
            <span className="bad mono">reject {String(e.payload.reason ?? "")}</span>
            <span className="muted">{String(e.payload.coin ?? "—")}</span>
          </li>
        ))}
      </ul>
    </div>
  );
}
