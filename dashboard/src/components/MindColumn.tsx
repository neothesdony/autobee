import { useMemo } from "react";

import { ago, compact, num } from "../format";
import type { FeedEvent, JournalEntry, Snapshot } from "../useFeed";
import { Card, CardHead, Chip, Empty } from "./ui";

export function MindColumn({
  snapshot,
  events
}: {
  snapshot: Snapshot | null;
  events: FeedEvent[];
}) {
  return (
    <div className="col mind">
      <div className="col-head">
        <span className="col-mark mind" aria-hidden />
        <span className="eyebrow">the mind</span>
        <span className="col-note">reasoning &amp; evidence</span>
      </div>
      <ThoughtCard snapshot={snapshot} events={events} />
      <ThesisCard snapshot={snapshot} />
      <ActivityCard snapshot={snapshot} events={events} />
      <WorkersCard snapshot={snapshot} events={events} />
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
      <p className={`thought-text ${text ? "" : "dim"}`}>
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

interface ActivityRow {
  key: string;
  at: number;
  kind: string;
  text: string;
}

const ACTIVITY_META: Record<string, { glyph: string; label: string; tone: string }> = {
  hold: { glyph: "◦", label: "hold", tone: "muted" },
  thought: { glyph: "✦", label: "thought", tone: "gold" },
  thesis: { glyph: "◆", label: "thesis", tone: "gold" },
  validation_reject: { glyph: "✕", label: "rejected", tone: "red" },
  tool_call: { glyph: "⌘", label: "tool", tone: "violet" },
  worker_spawned: { glyph: "⚒", label: "worker", tone: "teal" },
  worker_memo: { glyph: "✎", label: "memo", tone: "teal" },
  review_due: { glyph: "◷", label: "review", tone: "muted" },
  playbook_change: { glyph: "▤", label: "playbook", tone: "violet" },
  perception: { glyph: "◉", label: "perception", tone: "violet" },
  lesson: { glyph: "✧", label: "lesson", tone: "teal" }
};

function liveText(event: FeedEvent): string {
  const p = event.payload;
  switch (event.kind) {
    case "thought":
      return String(p.rationale ?? "");
    case "thesis":
      return `${String(p.coin ?? "—")} · ${String(p.edge_class ?? "")} — ${String(p.thesis ?? "")}`;
    case "validation_reject":
      return `${String(p.coin ?? "—")} · ${String(p.reason ?? "")}`;
    case "tool_call":
      return `${String(p.tool ?? "tool")} ${p.ok ? "ok" : `failed${p.reason ? `: ${String(p.reason)}` : ""}`}`;
    case "worker_spawned":
      return `${String(p.name ?? "worker")} · ${String(p.question ?? "")}`;
    case "worker_memo":
      return `${String(p.name ?? "worker")} · ${String(p.findings ?? "")}`;
    case "playbook_change":
      return `playbook ${String(p.status ?? "change")}`;
    case "review_due":
      return "review due";
    default:
      return event.kind;
  }
}

function ActivityCard({
  snapshot,
  events
}: {
  snapshot: Snapshot | null;
  events: FeedEvent[];
}) {
  const rows = useMemo(() => {
    const live: ActivityRow[] = events
      .filter((e) => e.kind !== "snapshot")
      .map((e) => ({
        key: `e-${e.kind}-${e.at}-${liveText(e).slice(0, 24)}`,
        at: Math.floor(e.at / 1000),
        kind: e.kind,
        text: liveText(e)
      }));
    const history: ActivityRow[] = (snapshot?.recent_activity ?? []).map((j: JournalEntry) => ({
      key: `j-${j.id}`,
      at: j.ts,
      kind: j.kind,
      text: j.text
    }));
    const seen = new Set<string>();
    return [...live, ...history]
      .sort((a, b) => b.at - a.at)
      .filter((row) => {
        const key = `${row.kind}:${row.text}`;
        if (seen.has(key)) return false;
        seen.add(key);
        return true;
      })
      .slice(0, 26);
  }, [events, snapshot?.recent_activity]);

  return (
    <Card className="activity-card">
      <CardHead eyebrow="activity" value={rows.length} sub="newest first" tone="violet" />
      {rows.length === 0 ? (
        <Empty>
          <span className="dim">No activity yet. The first cycle writes here.</span>
        </Empty>
      ) : (
        <ol className="activity">
          {rows.map((row) => {
            const meta = ACTIVITY_META[row.kind] ?? { glyph: "·", label: row.kind, tone: "muted" };
            return (
              <li className={`activity-row tone-${meta.tone}`} key={row.key}>
                <span className={`activity-glyph text-${meta.tone}`} aria-hidden>
                  {meta.glyph}
                </span>
                <div className="activity-body">
                  <div className="activity-meta">
                    <span className={`activity-kind text-${meta.tone}`}>{meta.label}</span>
                    <span className="dim num">{ago(row.at)}</span>
                  </div>
                  <p className={row.kind === "hold" ? "dim" : ""}>{row.text}</p>
                </div>
              </li>
            );
          })}
        </ol>
      )}
    </Card>
  );
}

function WorkersCard({
  snapshot,
  events
}: {
  snapshot: Snapshot | null;
  events: FeedEvent[];
}) {
  const live = events
    .filter((e) => e.kind === "worker_spawned" || e.kind === "worker_memo")
    .slice(0, 8);
  const history = snapshot?.workers_recent ?? [];
  const count = snapshot?.workers ?? history.length;

  return (
    <Card className="workers-card">
      <CardHead eyebrow="the staff" value={count} sub="workers commissioned" tone="teal" />
      {live.length === 0 && history.length === 0 ? (
        <Empty>
          <span className="dim">No workers commissioned.</span>
          <span className="dim">The Queen can hire read-only researchers during a cycle.</span>
        </Empty>
      ) : live.length > 0 ? (
        <div className="workers">
          {live.map((e, i) => {
            const name = String(e.payload.name ?? "worker");
            const memo = e.kind === "worker_memo";
            const text = memo
              ? String(e.payload.findings ?? "")
              : String(e.payload.question ?? "");
            return (
              <div className="worker" key={`${e.kind}-${i}-${name}`}>
                <div className="worker-top">
                  <span className="worker-name">{name}</span>
                  <Chip tone={memo ? "teal" : "neutral"}>{memo ? "memo" : "spawned"}</Chip>
                </div>
                <p className="dim">{text}</p>
                {memo ? (
                  <span className="num dim">confidence {num(e.payload.confidence).toFixed(2)}</span>
                ) : null}
              </div>
            );
          })}
        </div>
      ) : (
        <div className="workers">
          {history.slice(0, 6).map((w, i) => (
            <div className="worker" key={`${w.created}-${i}-${w.name}`}>
              <div className="worker-top">
                <span className="worker-name">{w.name}</span>
                <span className="dim num">{ago(w.created)}</span>
              </div>
              <p className="dim">{w.question}</p>
              <div className="worker-foot">
                <Chip tone="teal">{w.outcome || "recorded"}</Chip>
                <span className="num dim">{compact(w.tokens)} tok</span>
              </div>
            </div>
          ))}
        </div>
      )}
    </Card>
  );
}
