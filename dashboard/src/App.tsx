import { Fragment } from "react";

import { EvidenceColumn } from "./components/EvidenceColumn";
import { Header } from "./components/Header";
import { MarketColumn } from "./components/MarketColumn";
import { MindColumn } from "./components/MindColumn";
import { OpsColumn } from "./components/OpsColumn";
import { QueenColumn } from "./components/QueenColumn";
import { ago } from "./format";
import { useFeed } from "./useFeed";
import { useRailLayout } from "./useRailLayout";

const RAIL_NAMES = ["Queen", "Mind", "Evidence", "Market", "Ops"];

export default function App() {
  const { snapshot, events, connected } = useFeed();
  const layout = useRailLayout(RAIL_NAMES.length);

  const columns = [
    <QueenColumn snapshot={snapshot} />,
    <MindColumn snapshot={snapshot} events={events} />,
    <EvidenceColumn snapshot={snapshot} events={events} />,
    <MarketColumn snapshot={snapshot} connected={connected} />,
    <OpsColumn snapshot={snapshot} connected={connected} />
  ];

  return (
    <div className="app">
      <div className="ambient" aria-hidden />
      <Header snapshot={snapshot} connected={connected} />
      <main className="board">
        {columns.map((column, index) => (
          <Fragment key={RAIL_NAMES[index]}>
            <div
              className="rail"
              ref={layout.railRef(index)}
              style={layout.railStyle(index)}
              data-sized={layout.cards[index] !== null ? "true" : undefined}
              onPointerDown={(event) => layout.startCardDrag(index, event)}
              onKeyDown={(event) => layout.handleCardKeyDown(index, event)}
            >
              {column}
            </div>
            {index < columns.length - 1 ? (
              <div
                className={`rail-handle ${layout.draggingRail === index ? "active" : ""}`}
                role="separator"
                aria-orientation="vertical"
                aria-label={`Resize ${RAIL_NAMES[index]} and ${RAIL_NAMES[index + 1]} rails`}
                title="Drag to resize. Arrow keys nudge."
                tabIndex={0}
                onPointerDown={(event) => layout.startRailDrag(index, event)}
                onKeyDown={(event) => layout.handleRailKeyDown(index, event)}
              />
            ) : null}
          </Fragment>
        ))}
      </main>
      <footer className="foot">
        <span className="gold">paper by default</span>
        <span className="dim">live needs four acks</span>
        <span className="dim">process over PnL</span>
        {layout.isCustom ? (
          <button type="button" className="reset-layout" onClick={layout.reset}>
            reset layout
          </button>
        ) : null}
        <span className="dim num foot-right">last cycle {ago(snapshot?.last_cycle_at)}</span>
      </footer>
    </div>
  );
}
