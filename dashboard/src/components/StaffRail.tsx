import type { FeedEvent } from "../useFeed";

export function StaffRail({ events }: { events: FeedEvent[] }) {
  const staff = events
    .filter((e) => e.kind === "worker_spawned" || e.kind === "worker_memo")
    .slice(0, 12);
  return (
    <div className="card">
      <h2>the staff</h2>
      {staff.length === 0 ? (
        <p className="muted">no workers commissioned</p>
      ) : (
        <ul className="rows">
          {staff.map((e, i) => (
            <li key={i} className="stack">
              <span className="mono gold">
                {String(e.payload.name ?? "worker")} · {e.kind === "worker_spawned" ? "spawned" : "memo"}
              </span>
              <span className="muted">{String(e.payload.question ?? e.payload.findings ?? "")}</span>
            </li>
          ))}
        </ul>
      )}
    </div>
  );
}
