import { useMemo } from "react";

import type { CardDef } from "../cards";
import { ago, compact, num } from "../format";
import { identity } from "../staff";
import type { FeedEvent, JournalEntry, Snapshot } from "../useFeed";
import { Card, CardHead, Chip, Empty } from "./ui";

export const evidenceCards: CardDef[] = [
  {
    id: "evidence.activity",
    title: "Activity",
    render: ({ snapshot, events }) => <ActivityCard snapshot={snapshot} events={events} />
  },
  { id: "evidence.tools", title: "Tool usage", render: ({ snapshot }) => <ToolUsageCard snapshot={snapshot} /> },
  {
    id: "evidence.workers",
    title: "Workers",
    render: ({ snapshot, events }) => <WorkersCard snapshot={snapshot} events={events} />
  },
  { id: "evidence.rejects", title: "Code vetoes", render: ({ snapshot }) => <RejectsCard snapshot={snapshot} /> },
  {
    id: "evidence.defects",
    title: "Self-diagnosis",
    render: ({ snapshot }) => <DefectsCard snapshot={snapshot} />
  }
];

export function EvidenceHead() {
  return (
    <div className="col-head">
      <span className="col-mark evidence" aria-hidden />
      <span className="eyebrow">evidence</span>
      <span className="col-note">what the Queen touched</span>
    </div>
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
  code_veto: { glyph: "✕", label: "veto", tone: "red" },
  tool_call: { glyph: "⌘", label: "tool", tone: "violet" },
  worker_spawned: { glyph: "⚒", label: "worker", tone: "teal" },
  worker_memo: { glyph: "✎", label: "memo", tone: "teal" },
  review_due: { glyph: "◷", label: "review", tone: "muted" },
  playbook_change: { glyph: "▤", label: "playbook", tone: "violet" },
  perception: { glyph: "◉", label: "perception", tone: "violet" },
  lesson: { glyph: "✧", label: "lesson", tone: "teal" },
  unbooked_fill: { glyph: "!", label: "unbooked", tone: "red" }
};

function liveText(event: FeedEvent): string {
  const p = event.payload;
  switch (event.kind) {
    case "thought":
      return String(p.rationale ?? "");
    case "thesis":
      return `${String(p.coin ?? "—")} · ${String(p.edge_class ?? "")} — ${String(p.thesis ?? "")}`;
    case "code_veto":
      return `${String(p.coin ?? "—")} · ${String(p.reason ?? "")}`;
    case "unbooked_fill":
      return `${String(p.coin ?? "—")} · ${String(p.reason ?? "")}`;
    case "tool_call":
      return `${String(p.tool ?? "tool")} ${p.ok ? "ok" : `failed${p.reason ? `: ${String(p.reason)}` : ""}`}`;
    case "worker_spawned":
      return `${String(p.name ?? "worker")} · ${String(p.question ?? "")}`;
    case "worker_memo":
      return `${String(p.name ?? "worker")} · ${String(p.findings ?? "")}`;
    case "playbook_change":
      return `playbook ${String(p.status ?? "change")}${
        p.version === undefined ? "" : ` v${String(p.version)}`
      }`;
    case "perception":
      return `opportunity ${num(p.opportunity).toFixed(2)} · confidence ${num(
        p.confidence
      ).toFixed(2)}`;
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

function ToolUsageCard({ snapshot }: { snapshot: Snapshot | null }) {
  const stats = snapshot?.tool_stats ?? [];
  const maxUses = Math.max(1, ...stats.map((s) => s.uses));
  return (
    <Card className="tools-card">
      <CardHead
        eyebrow="tool usage"
        value={snapshot?.tool_calls ?? 0}
        sub="total calls"
        tone="teal"
      />
      {stats.length === 0 ? (
        <Empty>
          <span className="dim">No tool calls yet.</span>
        </Empty>
      ) : (
        <div className="tools">
          {stats.map((s) => {
            const rate = s.uses > 0 ? s.hits / s.uses : 0;
            return (
              <div className="tool-row" key={s.tool}>
                <div className="tool-top">
                  <span className="tool-name">{s.tool}</span>
                  <span className="dim num">
                    {s.uses} calls · {Math.round(rate * 100)}%
                  </span>
                </div>
                <div className="tool-track">
                  <span style={{ width: `${Math.max(2, (s.uses / maxUses) * 100)}%` }} />
                </div>
              </div>
            );
          })}
        </div>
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
            const who = identity(name);
            const memo = e.kind === "worker_memo";
            const text = memo
              ? String(e.payload.findings ?? "")
              : String(e.payload.question ?? "");
            return (
              <div className="worker" key={`${e.kind}-${i}-${name}`}>
                <div className="worker-top">
                  <div className="worker-id">
                    <img className="worker-avatar" src={`/staff/${who.sprite}.webp`} alt="" />
                    <span className="worker-name">{who.given}</span>
                    <span className="worker-raw">{name}</span>
                  </div>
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
          {history.slice(0, 6).map((w, i) => {
            const who = identity(w.name);
            return (
              <div className="worker" key={`${w.created}-${i}-${w.name}`}>
                <div className="worker-top">
                  <div className="worker-id">
                    <img className="worker-avatar" src={`/staff/${who.sprite}.webp`} alt="" />
                    <span className="worker-name">{who.given}</span>
                    <span className="worker-raw">{w.name}</span>
                  </div>
                  <span className="dim num">{ago(w.created)}</span>
                </div>
                <p className="dim">{w.question}</p>
                <div className="worker-foot">
                  <Chip tone="teal">{w.outcome || "recorded"}</Chip>
                  <span className="num dim">{compact(w.tokens)} tok</span>
                </div>
              </div>
            );
          })}
        </div>
      )}
    </Card>
  );
}

function RejectsCard({ snapshot }: { snapshot: Snapshot | null }) {  const rows = snapshot?.recent_rejects ?? [];
  return (
    <Card className="rejects-card">
      <CardHead eyebrow="code vetoes" value={rows.length} sub="refused by code" tone="red" />
      {rows.length === 0 ? (
        <Empty>
          <span className="dim">No code vetoes. The code has refused nothing.</span>
        </Empty>
      ) : (
        <div className="rejects">
          {rows.map((j) => (
            <div className="reject-row" key={j.id}>
              <div className="reject-top">
                <span className="coin">{j.coin ?? "—"}</span>
                <span className="dim num">{ago(j.ts)}</span>
              </div>
              <p>{j.text}</p>
            </div>
          ))}
        </div>
      )}
    </Card>
  );
}

/**
 * The engine's own defect record. A code veto is a normal no; the same veto
 * repeated every cycle is a mechanism that is broken. The row is what the
 * engine thinks its owner should look at first.
 */
function DefectsCard({ snapshot }: { snapshot: Snapshot | null }) {
  const rows = snapshot?.engine_defects ?? [];
  return (
    <Card className="rejects-card">
      <CardHead
        eyebrow="self-diagnosis"
        value={rows.length}
        sub="repeated by the engine"
        tone="red"
      />
      {rows.length === 0 ? (
        <Empty>
          <span className="dim">No repeated faults. The engine is not stuck.</span>
        </Empty>
      ) : (
        <div className="rejects">
          {rows.map((j) => (
            <div className="reject-row" key={j.id}>
              <div className="reject-top">
                <span className="coin">engine</span>
                <span className="dim num">{ago(j.ts)}</span>
              </div>
              <p>{j.text}</p>
            </div>
          ))}
        </div>
      )}
    </Card>
  );
}
