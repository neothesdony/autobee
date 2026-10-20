import type { CardDef } from "../cards";
import { ago, num } from "../format";
import type { FeedEvent, Snapshot } from "../useFeed";
import { Card, CardHead, Chip, Empty } from "./ui";

export const mindCards: CardDef[] = [
  {
    id: "mind.thought",
    title: "Last thought",
    render: ({ snapshot, events }) => <ThoughtCard snapshot={snapshot} events={events} />
  },
  { id: "mind.thesis", title: "Live thesis", render: ({ snapshot }) => <ThesisCard snapshot={snapshot} /> },
  { id: "mind.decisions", title: "Decision ledger", render: ({ snapshot }) => <DecisionCard snapshot={snapshot} /> },
  { id: "mind.playbook", title: "Playbook", render: ({ snapshot }) => <PlaybookCard snapshot={snapshot} /> },
  { id: "mind.calibration", title: "Calibration", render: ({ snapshot }) => <CalibrationCard snapshot={snapshot} /> }
];

export function MindHead() {
  return (
    <div className="col-head">
      <span className="col-mark mind" aria-hidden />
      <span className="eyebrow">the mind</span>
      <span className="col-note">reasoning &amp; edge</span>
    </div>
  );
}

function ThoughtCard({ snapshot, events }: { snapshot: Snapshot | null; events: FeedEvent[] }) {
  const live = events.find((e) => e.kind === "thought");
  const liveText = live ? String(live.payload.rationale ?? "") : "";
  const text = liveText || snapshot?.last_thought || "";
  const at = live ? Math.floor(live.at / 1000) : (snapshot?.last_cycle_at ?? null);

  return (
    <Card className="thought-card" tone="violet">
      <CardHead
        eyebrow="last thought"
        value={snapshot?.decisions ?? 0}
        sub={at ? ago(at) : "no wake yet"}
        tone="violet"
      />
      <div className="thought-quote" aria-hidden>
        “
      </div>
      <p className={`thought-text ${text ? "" : "dim"}`} tabIndex={0}>
        {text || "Waiting for the first wake. The Queen will speak before she risks anything."}
      </p>
      <div className="thought-foot">
        <Chip tone="violet">{snapshot?.provider || "no brain"}</Chip>
        <Chip>{snapshot?.model || "—"}</Chip>
        <span className="dim num">{snapshot?.perception_provider ?? "—"} perception</span>
      </div>
    </Card>
  );
}

function ThesisCard({ snapshot }: { snapshot: Snapshot | null }) {
  const theses = snapshot?.theses ?? [];
  return (
    <Card className="thesis-card">
      <CardHead eyebrow="live thesis" value={theses.length} sub="declared edges" tone="gold" />
      {theses.length === 0 ? (
        <Empty>
          <span className="empty-mark gold" aria-hidden>
            ◆
          </span>
          <span>No declared edge.</span>
          <span className="dim">The Queen holds until she can name where the money comes from.</span>
        </Empty>
      ) : (
        <div className="theses">
          {theses.map((t) => (
            <div className="thesis" key={t.id}>
              <div className="thesis-top">
                <span className="coin">{t.coin}</span>
                <Chip tone={t.side === "long" ? "green" : "red"}>{t.side}</Chip>
                <Chip tone="violet">{t.edge_class}</Chip>
                <span className="dim num thesis-age">{ago(t.created)}</span>
              </div>
              <p className="thesis-text">{t.thesis}</p>
              <div className="invalidation">
                <span className="eyebrow">invalidated if</span>
                <span>{t.invalidation}</span>
              </div>
            </div>
          ))}
        </div>
      )}
    </Card>
  );
}

function DecisionCard({ snapshot }: { snapshot: Snapshot | null }) {
  const seen = new Set<string>();
  const rows = (snapshot?.recent_decisions ?? [])
    .filter((j) => {
      const key = `${j.kind}:${j.text}`;
      if (seen.has(key)) return false;
      seen.add(key);
      return true;
    })
    .slice(0, 5);

  // An open thesis is spelled out in full on the Live thesis card, so the
  // ledger says only WHICH edge was declared. A thesis that has since closed
  // is off that card, so the ledger keeps the full text — the reasoning
  // must not vanish from the board when the trade ends.
  const openCoins = new Set((snapshot?.theses ?? []).map((t) => t.coin));

  return (
    <Card className="decision-card" tone="gold">
      <CardHead
        eyebrow="decision ledger"
        value={snapshot?.decisions ?? 0}
        sub="last five"
        tone="gold"
      />
      {rows.length === 0 ? (
        <Empty>
          <span className="dim">No decisions recorded yet.</span>
        </Empty>
      ) : (
        <div className="decisions">
          {rows.map((j) => {
            const tone =
              j.kind === "code_veto" ? "red" : j.kind === "hold" ? "neutral" : "gold";
            const label = j.kind === "code_veto" ? "veto" : j.kind;
            const onThesisCard = j.kind === "thesis" && openCoins.has(j.coin ?? "");
            const text = onThesisCard ? "edge declared" : j.text;
            return (
              <div className="decision-row" key={j.id}>
                <div className="decision-top">
                  <Chip tone={tone}>{label}</Chip>
                  <span className="dim num">{ago(j.ts)}</span>
                </div>
                <p>
                  {j.coin ? <span className="coin">{j.coin}</span> : null}
                  {j.coin ? " · " : ""}
                  {text}
                </p>
              </div>
            );
          })}
        </div>
      )}
    </Card>
  );
}

function PlaybookCard({ snapshot }: { snapshot: Snapshot | null }) {
  const body = (snapshot?.playbook_body ?? "").trim();
  const shadowVersion = snapshot?.shadow_version ?? 0;
  return (
    <Card className="playbook-card" tone="violet">
      <CardHead
        eyebrow="playbook"
        value={`v${snapshot?.playbook_version ?? 0}`}
        sub={snapshot?.playbook_reason || "empty"}
        tone="violet"
      />
      {shadowVersion > 0 ? (
        <div className="playbook-shadow">
          <Chip tone="violet">shadow v{shadowVersion}</Chip>
          <span className="dim num">
            {snapshot?.shadow_decisions ?? 0}/{snapshot?.shadow_max ?? 0}
          </span>
        </div>
      ) : null}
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

function CalibrationCard({ snapshot }: { snapshot: Snapshot | null }) {
  const rows = snapshot?.calibration_rows ?? [];
  const samples = snapshot?.calibration_samples ?? rows.length;
  const mean = num(snapshot?.calibration);
  // An empty calibration table reports a mean of 0, and 0 is also a perfect
  // Brier score. Printing "0.000" with no samples would claim the Queen is
  // perfectly calibrated when she has never been scored. Show a dash until
  // there is something to be wrong about.
  const scored = samples > 0;
  return (
    <Card className="calibration-card">
      <CardHead
        eyebrow="calibration"
        value={scored ? mean.toFixed(3) : "—"}
        sub={scored ? `${samples} scored entries` : "no samples yet"}
        tone="gold"
      />
      {rows.length === 0 ? (
        <Empty>
          <span className="dim">No calibration samples yet.</span>
          <span className="dim">Said vs realised appears after closed trades.</span>
        </Empty>
      ) : (
        <div className="calibration">
          {rows.map((row, i) => (
            <div className="cal-row" key={i}>
              <div className="cal-track" aria-hidden>
                <span
                  className="cal-said"
                  style={{ width: `${Math.min(100, Math.max(0, row.said * 100))}%` }}
                />
                <span
                  className="cal-real"
                  style={{ width: `${Math.min(100, Math.max(0, row.realised * 100))}%` }}
                />
              </div>
              <span className="num cal-values">
                {Math.round(row.said * 100)}% → {Math.round(row.realised * 100)}%
              </span>
              <span className={`num ${row.brier <= 0.25 ? "good" : "bad"}`}>
                {row.brier.toFixed(3)}
              </span>
            </div>
          ))}
        </div>
      )}
    </Card>
  );
}
