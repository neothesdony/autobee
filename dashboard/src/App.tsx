import { Fragment, useEffect, useRef, useState } from "react";
import type { MouseEvent } from "react";

import { ContextRail } from "./components/ContextRail";
import { EdgeThesis, type EdgeThesisValue } from "./components/EdgeThesis";
import { PositionsRail } from "./components/PositionsRail";
import { StaffRail } from "./components/StaffRail";
import { ThesisRail } from "./components/ThesisRail";
import { ThinkingRail } from "./components/ThinkingRail";
import { loadLayout, saveLayout, type Layout, type RailId } from "./layout";
import { useFeed, type FeedEvent, type Snapshot } from "./useFeed";

const FALLBACK_THESIS: EdgeThesisValue = {
  claim: "No declared edge yet — the Queen holds until she can say where the money comes from.",
  edgeClass: "unset",
  evidence: 0,
  decay: "—"
};

function thesisFrom(events: FeedEvent[]): EdgeThesisValue {
  const change = events.find((e) => e.kind === "playbook_change");
  if (!change) return FALLBACK_THESIS;
  return {
    claim: String(change.payload.claim ?? FALLBACK_THESIS.claim),
    edgeClass: String(change.payload.edge_class ?? "unset"),
    evidence: Number(change.payload.evidence ?? 0),
    decay: String(change.payload.decay ?? "—")
  };
}

function renderRail(rail: RailId, snapshot: Snapshot | null, events: FeedEvent[], connected: boolean) {
  switch (rail) {
    case "context":
      return <ContextRail snapshot={snapshot} connected={connected} />;
    case "positions":
      return <PositionsRail positions={snapshot?.positions ?? []} />;
    case "thesis":
      return <ThesisRail events={events} />;
    case "thinking":
      return <ThinkingRail snapshot={snapshot} events={events} />;
    case "staff":
      return <StaffRail events={events} />;
  }
}

export default function App() {
  const { snapshot, events, connected } = useFeed();
  const [layout, setLayout] = useState<Layout>(() => loadLayout());
  const drag = useRef<{ index: number; startX: number; widths: number[] } | null>(null);

  useEffect(() => saveLayout(layout), [layout]);

  function startDrag(index: number, event: MouseEvent<HTMLDivElement>) {
    event.preventDefault();
    drag.current = { index, startX: event.clientX, widths: [...layout.widths] };

    const onMove = (move: globalThis.MouseEvent) => {
      const current = drag.current;
      if (!current) return;
      const dx = ((move.clientX - current.startX) / window.innerWidth) * 100;
      const next = [...current.widths];
      next[current.index] = Math.max(8, current.widths[current.index] + dx);
      next[current.index + 1] = Math.max(8, current.widths[current.index + 1] - dx);
      setLayout((value) => ({ ...value, widths: next }));
    };
    const onUp = () => {
      drag.current = null;
      window.removeEventListener("mousemove", onMove);
      window.removeEventListener("mouseup", onUp);
    };
    window.addEventListener("mousemove", onMove);
    window.addEventListener("mouseup", onUp);
  }

  const thoughts = events.filter((e) => e.kind === "thought").length;

  return (
    <div className="app">
      <header className="topbar">
        <div className="brand">
          <span className="queen">♛</span>
          <span className="title">autobees</span>
          <span className="subtitle">the Queen · process over PnL</span>
        </div>
        <div className="status">
          <span className={connected ? "ok" : "bad"}>{connected ? "sse live" : "sse offline"}</span>
          <span className="muted mono">{thoughts} thoughts</span>
        </div>
      </header>

      <EdgeThesis thesis={thesisFrom(events)} />

      <main className="rails">
        {layout.rails.map((rail, index) => (
          <Fragment key={rail}>
            <div className="rail" style={{ width: `${layout.widths[index]}%` }}>
              {renderRail(rail, snapshot, events, connected)}
            </div>
            {index < layout.rails.length - 1 && (
              <div className="gutter" onMouseDown={(event) => startDrag(index, event)} />
            )}
          </Fragment>
        ))}
      </main>

      <footer className="readiness">
        <span className="gold">readiness</span>
        <span className="muted">closed trades {snapshot?.closed_trades ?? 0}</span>
        <span className="muted">
          calibration {snapshot ? snapshot.calibration.toFixed(3) : "—"}
        </span>
        <span className="muted">shadow {snapshot?.shadow ?? "—"}</span>
        <span className="muted">paper by default · live needs four acks</span>
      </footer>
    </div>
  );
}
