import { useState } from "react";

import type { CardDef } from "../cards";
import { control, readToken } from "../control";
import { ago, countdown, duration, modeLabel, modeTone, num, pct, plainPct, price, signedUsd, usd } from "../format";
import { summarizeReview, tapeAge, verdictLabel, verdictTone } from "../playbookReview";
import type { Snapshot } from "../useFeed";
import { EquityChart } from "./EquityChart";
import { Card, CardHead, Chip, Empty, Meter, Rows } from "./ui";

export const queenCards: CardDef[] = [
  { id: "queen.identity", title: "The Queen", render: ({ snapshot }) => <QueenCard snapshot={snapshot} /> },
  { id: "queen.equity", title: "Equity", render: ({ snapshot }) => <EquityCard snapshot={snapshot} /> },
  { id: "queen.positions", title: "Open positions", render: ({ snapshot }) => <PositionCard snapshot={snapshot} /> },
  { id: "queen.risk", title: "Risk", render: ({ snapshot }) => <RiskCard snapshot={snapshot} /> },
  { id: "queen.wake", title: "The clock", render: ({ snapshot }) => <WakeCard snapshot={snapshot} /> }
];

export function QueenHead() {
  return (
    <div className="col-head">
      <span className="col-mark book" aria-hidden />
      <span className="eyebrow">the queen</span>
      <span className="col-note">book &amp; risk</span>
    </div>
  );
}

function QueenCard({ snapshot }: { snapshot: Snapshot | null }) {
  const s = snapshot;
  const pending = s?.pending_playbook;
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [rejecting, setRejecting] = useState(false);
  const [reason, setReason] = useState("");

  async function decide(action: "approve" | "reject") {
    if (!pending) return;
    setBusy(true);
    setError("");
    const result = await control(
      `/control/playbook/${action}`,
      { version: pending.version, reason: action === "reject" ? reason : undefined },
      readToken()
    );
    setBusy(false);
    if (!result.ok) {
      setError(result.error ?? "the engine refused the decision");
      return;
    }
    setRejecting(false);
    setReason("");
  }

  return (
    <Card className="queen-card" tone="gold">
      <div className="queen-orb" aria-hidden>
        <img src="/queen.webp" alt="" />
      </div>
      <div className="queen-id">
        <span className="eyebrow text-gold">the sovereign</span>
        <h2 className="queen-name">The Queen</h2>
        <p className="queen-tag">process over PnL</p>
      </div>
      <div className="queen-state">
        <Chip tone={s?.agent_enabled ? "green" : "red"}>{s?.agent_enabled ? "agent on" : "agent off"}</Chip>
        <span className="dim num">up {duration(s?.uptime_secs ?? 0)}</span>
      </div>
      <div className="queen-chips">
        <Chip tone={modeTone(s?.mode, s?.dry_run, s?.demo) === "live" ? "red" : modeTone(s?.mode, s?.dry_run, s?.demo) === "demo" ? "violet" : "gold"}>
          {modeLabel(s?.mode, s?.dry_run, s?.demo)}
        </Chip>
        <Chip tone="violet">{s?.provider || "no brain"}</Chip>
        <Chip>{s?.model || "—"}</Chip>
        {s?.reasoning_effort ? <Chip>think {s.reasoning_effort}</Chip> : null}
        <Chip>playbook v{s?.playbook_version ?? 0}</Chip>
      </div>
      {pending ? (
        <div className="queen-review" aria-live="polite">
          <Chip tone={verdictTone(pending.verdict)}>
            v{pending.version} · {verdictLabel(pending.verdict)}
          </Chip>
          <span className="queen-review-sum" title={pending.reason || undefined}>
            {summarizeReview(pending)}
          </span>
          <span className="dim num">{tapeAge(pending.tape_ts)}</span>
          {rejecting ? (
            <span className="queen-review-reject">
              <input
                value={reason}
                onChange={(event) => setReason(event.target.value)}
                placeholder="why? (optional)"
                aria-label="reject reason"
              />
              <button type="button" onClick={() => void decide("reject")} disabled={busy}>
                Confirm reject
              </button>
              <button
                type="button"
                className="ghost"
                onClick={() => {
                  setRejecting(false);
                  setReason("");
                }}
                disabled={busy}
              >
                Cancel
              </button>
            </span>
          ) : (
            <>
              <button type="button" onClick={() => void decide("approve")} disabled={busy}>
                Approve
              </button>
              <button
                type="button"
                className="ghost"
                onClick={() => setRejecting(true)}
                disabled={busy}
              >
                Reject
              </button>
            </>
          )}
          {error ? <span className="queen-review-error">{error}</span> : null}
        </div>
      ) : null}
    </Card>
  );
}

function EquityCard({ snapshot }: { snapshot: Snapshot | null }) {
  const s = snapshot;
  const pnl = num(s?.pnl);
  return (
    <Card className="equity-card">
      <div className="equity-head">
        <div>
          <span className="eyebrow">equity</span>
          <div className="equity-value num">{usd(s?.equity)}</div>
          <div className={`equity-delta num ${pnl >= 0 ? "good" : "bad"}`}>
            {pnl >= 0 ? "▲" : "▼"} {signedUsd(pnl)} <span className="dim">({pct(s?.pnl_pct)})</span>
          </div>
        </div>
        <div className="equity-quick">
          <div>
            <span>start</span>
            <b>{usd(s?.start_equity, 0)}</b>
          </div>
          <div>
            <span>free collateral</span>
            <b>{usd(s?.free_margin)}</b>
          </div>
          <div>
            <span>margin used</span>
            <b>{usd(s?.margin_used)}</b>
          </div>
        </div>
      </div>
      <EquityChart curve={s?.equity_curve ?? []} baseline={num(s?.start_equity)} />
    </Card>
  );
}

function PositionCard({ snapshot }: { snapshot: Snapshot | null }) {
  const s = snapshot;
  const positions = [...(s?.positions ?? [])].sort((a, b) => a.symbol.localeCompare(b.symbol));

  return (
    <Card className="positions-card">
      <CardHead
        eyebrow="open positions"
        value={`${positions.length} / ${s?.max_positions ?? 0}`}
        sub={positions.length ? "live marks" : "flat"}
      />
      {positions.length === 0 ? (
        <Empty>
          <span className="empty-mark" aria-hidden>
            ◇
          </span>
          <span>Flat — no risk on the book.</span>
          <span className="dim">The Queen is waiting for an edge worth taking.</span>
        </Empty>
      ) : (
        <div className="positions">
          {positions.map((p) => {
            const mark = num(s?.marks[p.symbol], num(p.entry));
            const entry = num(p.entry);
            const qty = num(p.qty);
            const upnl = (mark - entry) * qty;
            const notional = Math.abs(qty) * mark;
            const stop = p.stop_px ? num(p.stop_px) : null;
            const take = p.take_profit_px ? num(p.take_profit_px) : null;
            return (
              <div className="position" key={p.symbol}>
                <div className="pos-top">
                  <span className={`side ${p.side}`}>
                    {p.side === "long" ? "▲ LONG" : "▼ SHORT"}
                  </span>
                  <span className="pos-symbol">{p.symbol}</span>
                  <span className="pos-lev num">{p.leverage.toFixed(p.leverage >= 10 ? 0 : 1)}×</span>
                  <span className="pos-size num">{usd(notional, 0)}</span>
                </div>
                <div className="pos-mid">
                  <span className={`pos-pnl num ${upnl >= 0 ? "good" : "bad"}`}>{signedUsd(upnl)}</span>
                  <span className="dim">unrealised</span>
                </div>
                <div className="pos-px num">
                  <span>
                    entry <b>{price(entry)}</b>
                  </span>
                  <span>
                    mark <b>{price(mark)}</b>
                  </span>
                  <span>
                    stop <b>{stop === null ? "—" : price(stop)}</b>
                  </span>
                  {take !== null ? (
                    <span>
                      tp <b>{price(take)}</b>
                    </span>
                  ) : null}
                </div>
              </div>
            );
          })}
        </div>
      )}
    </Card>
  );
}

function RiskCard({ snapshot }: { snapshot: Snapshot | null }) {
  const s = snapshot;
  const equity = num(s?.equity);
  const margin = num(s?.margin_used);
  const marginPct = equity > 0 ? (margin / equity) * 100 : 0;
  const positions = s?.positions.length ?? 0;
  const maxPositions = s?.max_positions ?? 0;
  const spend = num(s?.spend_today);
  const cap = num(s?.spend_cap);
  return (
    <Card className="risk-card">
      <CardHead eyebrow="risk" value={plainPct(marginPct)} sub="margin / equity" />
      <div className="meters">
        <Meter label="margin used" value={marginPct} max={100} text={plainPct(marginPct)} tone="gold" />
        <Meter
          label="position slots"
          value={positions}
          max={maxPositions}
          text={`${positions} / ${maxPositions || "—"}`}
          tone="violet"
        />
        <Meter
          label="model spend"
          value={spend}
          max={cap}
          text={
            s?.spend_unpriced
              ? `${usd(spend, 3)} · cap inert`
              : cap > 0
                ? `${usd(spend, 3)} / ${usd(cap, 0)}`
                : `${usd(spend, 3)} · no cap`
          }
          tone={s?.spend_unpriced ? "red" : "teal"}
          textTone={s?.spend_unpriced ? "bad" : undefined}
        />
      </div>
      <Rows
        items={[
          ["free collateral", usd(s?.free_margin)],
          ["margin used", usd(s?.margin_used)],
          ["max positions", `${maxPositions}`],
          ["review every", `${s?.review_min ?? 0}m`],
          [
            "gate 24h",
            `${s?.gate?.proposed ?? 0} proposed · ${s?.gate?.range_veto ?? 0} range · ${s?.gate?.quorum_veto ?? 0} quorum · ${s?.gate?.exit_veto ?? 0} exit · ${s?.gate?.missing_range ?? 0} no-range · ${s?.gate?.other_veto ?? 0} other`
          ]
        ]}
      />
    </Card>
  );
}

function WakeCard({ snapshot }: { snapshot: Snapshot | null }) {
  const s = snapshot;
  const now = Math.floor(Date.now() / 1000);
  const remaining = s?.next_review_at ? s.next_review_at - now : null;
  const total = (s?.review_min ?? 0) * 60;
  const elapsed = remaining !== null && total > 0 ? Math.min(total, Math.max(0, total - remaining)) : 0;

  return (
    <Card className="wake-card">
      <CardHead
        eyebrow="the clock"
        value={remaining === null ? "paused" : remaining <= 0 ? "due" : countdown(remaining)}
        sub={remaining === null ? "review paused" : "until next wake"}
      />
      <Meter
        label="review clock"
        value={elapsed}
        max={total}
        text={s?.last_cycle_at ? ago(s.last_cycle_at) : "never"}
        tone="violet"
      />
      <Rows
        items={[
          ["last wake", ago(s?.last_cycle_at)],
          ["decisions", `${s?.decisions ?? 0}`],
          ["tool calls", `${s?.tool_calls ?? 0}`],
          ["workers", `${s?.workers ?? 0}`]
        ]}
      />
    </Card>
  );
}
