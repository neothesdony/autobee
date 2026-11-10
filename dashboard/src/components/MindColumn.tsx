import type { CardDef } from "../cards";
import { ago, num } from "../format";
import { tapeAge, verdictLabel, verdictTone } from "../playbookReview";
import type { Snapshot } from "../useFeed";
import { Card, CardHead, Chip, Empty } from "./ui";

export const mindCards: CardDef[] = [
  { id: "mind.thesis", title: "Live thesis", render: ({ snapshot }) => <ThesisCard snapshot={snapshot} /> },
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

function ThesisCard({ snapshot }: { snapshot: Snapshot | null }) {
  const theses = snapshot?.theses ?? [];
  const now = Date.now() / 1000;
  // A flat declaration is a thesis too. The snapshot carries the newest one
  // independently of the capped activity feed, so it survives the journal
  // scrolling. After 48h it is stale and the card falls back to "no declared
  // edge".
  const standing = snapshot?.standing_thesis;
  const fresh = standing !== null && standing !== undefined && now - standing.ts < 172_800;
  const live = fresh ? standing : null;
  return (
    <Card className="thesis-card">
      <CardHead
        eyebrow="live thesis"
        value={theses.length > 0 ? theses.length : live ? "flat" : 0}
        sub={theses.length > 0 ? "declared edges" : live ? "standing thesis" : "declared edges"}
        tone="gold"
      />
      {theses.length === 0 ? (
        live ? (
          <div className="theses">
            <div className="thesis">
              <div className="thesis-top">
                <span className="eyebrow">standing thesis</span>
                <span className="dim num thesis-age">{ago(live.ts)}</span>
              </div>
              <p className="thesis-text">{live.text}</p>
            </div>
          </div>
        ) : (
          <Empty>
            <span className="empty-mark gold" aria-hidden>
              ◆
            </span>
            <span>No declared edge.</span>
            <span className="dim">The Queen holds until she can name where the money comes from.</span>
          </Empty>
        )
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

function PlaybookCard({ snapshot }: { snapshot: Snapshot | null }) {
  const body = (snapshot?.playbook_body ?? "").trim();
  const shadowVersion = snapshot?.shadow_version ?? 0;
  const review = snapshot?.pending_playbook;
  return (
    <Card className="playbook-card" tone="violet">
      <CardHead
        eyebrow="playbook"
        value={`v${snapshot?.playbook_version ?? 0}`}
        sub={snapshot?.playbook_reason || "empty"}
        tone="violet"
      />
      {review ? (
        <div className="playbook-review">
          <div className="playbook-review-head">
            <Chip tone={verdictTone(review.verdict)}>
              pending v{review.version} · {verdictLabel(review.verdict)}
            </Chip>
            <span className="dim num">{tapeAge(review.tape_ts)}</span>
            <span className="dim num">{review.model}</span>
          </div>
          <p className="playbook-review-sum">{review.summary}</p>
          {review.removed_guards.length > 0 ? (
            <div className="playbook-review-guards">
              <span className="eyebrow">guards removed</span>
              {review.removed_guards.map((line) => (
                <span className="review-minus" key={line}>
                  − {line}
                </span>
              ))}
            </div>
          ) : null}
          {review.added.length > 0 ? (
            <div className="playbook-review-edit">
              {review.added.map((line) => (
                <span className="review-plus" key={line}>
                  + {line}
                </span>
              ))}
            </div>
          ) : null}
          {review.removed.length > 0 ? (
            <div className="playbook-review-edit">
              {review.removed.map((line) => (
                <span className="review-minus" key={line}>
                  − {line}
                </span>
              ))}
            </div>
          ) : null}
          {review.findings.length > 0 ? (
            <ul className="playbook-review-findings">
              {review.findings.map((finding) => (
                <li key={finding}>{finding}</li>
              ))}
            </ul>
          ) : null}
        </div>
      ) : null}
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
  const liveSamples = snapshot?.calibration_samples ?? rows.length;
  const liveMean = num(snapshot?.calibration);
  // The Queen is scored on the pooled record: this run's samples plus paper's
  // weighted prior. The table below stays the live record, so the two numbers
  // cannot hide behind each other.
  const pool = snapshot?.calibration_pool;
  const pooled = (pool?.paper_samples ?? 0) > 0;
  const samples = pooled ? (pool?.effective_samples ?? 0) : liveSamples;
  const mean = pooled ? (pool?.effective_brier ?? 0) : liveMean;
  // An empty calibration table reports a mean of 0, and 0 is also a perfect
  // Brier score. Printing "0.000" with no samples would claim the Queen is
  // perfectly calibrated when she has never been scored. Show a dash until
  // there is something to be wrong about.
  const scored = samples > 0;
  const sub = pooled
    ? `${samples.toFixed(1)} effective · live ${pool?.live_samples ?? 0} + paper ${pool?.paper_samples ?? 0}`
    : scored
      ? `${samples} scored entries`
      : "no samples yet";
  return (
    <Card className="calibration-card">
      <CardHead
        eyebrow="calibration"
        value={scored ? mean.toFixed(3) : "—"}
        sub={sub}
        tone="gold"
      />
      {pooled && (
        <span className="dim">
          Scored on live and paper; the rows below are the live record.
        </span>
      )}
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
