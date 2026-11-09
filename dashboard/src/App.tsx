import { Fragment, type ReactNode } from "react";

import type { CardDef } from "./cards";
import { EvidenceHead, evidenceCards } from "./components/EvidenceColumn";
import { Header } from "./components/Header";
import { MarketHead, marketCards } from "./components/MarketColumn";
import { MindHead, mindCards } from "./components/MindColumn";
import { OpsHead, opsCards } from "./components/OpsColumn";
import { QueenHead, queenCards } from "./components/QueenColumn";
import { ago, modeLabel } from "./format";
import { useFeed } from "./useFeed";
import { useRailLayout } from "./useRailLayout";

interface Rail {
  id: string;
  name: string;
  className: string;
  head: ReactNode;
  cards: CardDef[];
}

const RAILS: Rail[] = [
  { id: "queen", name: "Queen", className: "book", head: <QueenHead />, cards: queenCards },
  { id: "mind", name: "Mind", className: "mind", head: <MindHead />, cards: mindCards },
  {
    id: "evidence",
    name: "Evidence",
    className: "evidence",
    head: <EvidenceHead />,
    cards: evidenceCards
  },
  { id: "market", name: "Market", className: "market", head: <MarketHead />, cards: marketCards },
  { id: "ops", name: "Ops", className: "ops", head: <OpsHead />, cards: opsCards }
];

const CARD_INDEX = new Map<string, CardDef>(
  RAILS.flatMap((rail) => rail.cards.map((card): [string, CardDef] => [card.id, card]))
);

const RAIL_SPECS = RAILS.map((rail) => ({
  id: rail.id,
  cards: rail.cards.map((card) => card.id)
}));

export default function App() {
  const { snapshot, events, connected } = useFeed();
  const layout = useRailLayout(RAIL_SPECS);

  return (
    <div className="app">
      <span className="ambient-dots" aria-hidden />
      <div className="ambient" aria-hidden />
      <Header snapshot={snapshot} connected={connected} />
      <main className="board">
        {RAILS.map((rail, index) => (
          <Fragment key={rail.id}>
            <div
              className="rail"
              data-rail-index={index}
              ref={layout.railRef(index)}
              style={layout.railStyle(index)}
              onPointerDown={(event) => layout.startCardResize(event)}
              onKeyDown={(event) => layout.handleCardResizeKeyDown(event)}
            >
              <div className={`col ${rail.className}`}>
                {rail.head}
                {(layout.order[index] ?? []).map((cardId) => {
                  const card = CARD_INDEX.get(cardId);
                  if (!card) return null;
                  return (
                    <div
                      className={`card-slot ${layout.movingCard === cardId ? "dragging" : ""}`}
                      data-card-id={cardId}
                      data-sized={layout.heights[cardId] !== undefined ? "true" : undefined}
                      style={layout.cardStyle(cardId)}
                      key={cardId}
                    >
                      <button
                        type="button"
                        className="card-drag"
                        aria-label={`Move ${card.title}. Up and down reorder; left and right change rail.`}
                        title="Drag to move. Arrow keys reorder; left/right changes rail."
                        onPointerDown={layout.startCardMove}
                        onKeyDown={layout.handleCardMoveKeyDown}
                      />
                      {card.render({ snapshot, events, connected })}
                    </div>
                  );
                })}
              </div>
            </div>
            {index < RAILS.length - 1 ? (
              <div
                className={`rail-handle ${layout.resizingRail === index ? "active" : ""}`}
                role="separator"
                aria-orientation="vertical"
                aria-label={`Resize ${RAILS[index].name} and ${RAILS[index + 1].name} rails`}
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
        <span className="gold">{modeLabel(snapshot?.mode, snapshot?.dry_run, snapshot?.demo)}</span>
        <span className="dim">{snapshot?.demo ? "Binance demo venue" : "process over PnL"}</span>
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
