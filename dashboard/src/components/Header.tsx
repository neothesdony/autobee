import { useEffect, useState, type ReactNode } from "react";

import { clock, compact, countdown, duration, modeLabel, modeTone, num, pct, plainPct, signedUsd, usd } from "../format";
import { readToken, writeToken } from "../control";
import type { Snapshot } from "../useFeed";
import { Dot } from "./ui";

function Stat({
  label,
  value,
  sub,
  tone,
  hero
}: {
  label: string;
  value: string;
  sub: ReactNode;
  tone?: "good" | "bad" | "gold";
  hero?: boolean;
}) {
  return (
    <div className={`stat ${hero ? "stat-hero" : ""}`}>
      <span className="eyebrow">{label}</span>
      <span className={`stat-value num ${tone ?? ""}`}>{value}</span>
      <span className="stat-sub num">{sub}</span>
    </div>
  );
}

/**
 * The two time-reading leaves tick on their own, so a second passing no
 * longer re-renders the whole header (and every stat in it).
 */
function Clock() {
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    const timer = setInterval(() => setNow(Date.now()), 1000);
    return () => clearInterval(timer);
  }, []);
  return <div className="clock num">{clock(now)}</div>;
}

/**
 * The owner key the control buttons use. Stored in `localStorage`, never sent
 * anywhere except the engine's control routes. Missing key makes the buttons
 * fail loudly; the form is the only way to set it.
 */
function OwnerKey() {
  const [saved, setSaved] = useState(() => Boolean(readToken()));
  const [value, setValue] = useState("");
  return (
    <details className="owner-key">
      <summary className={saved ? "gold" : "dim"}>{saved ? "key set" : "owner key"}</summary>
      <form
        onSubmit={(event) => {
          event.preventDefault();
          const token = value.trim();
          if (!token) return;
          writeToken(token);
          setSaved(true);
          setValue("");
        }}
      >
        <input
          type="password"
          value={value}
          onChange={(event) => setValue(event.target.value)}
          placeholder="CONTROL_TOKEN"
          aria-label="owner key"
          autoComplete="off"
        />
        <button type="submit">Save</button>
        {saved ? (
          <button
            type="button"
            onClick={() => {
              writeToken("");
              setSaved(false);
            }}
          >
            Clear
          </button>
        ) : null}
      </form>
    </details>
  );
}

function ReviewCountdown({ target }: { target: number | null | undefined }) {  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    if (!target) return;
    const timer = setInterval(() => setNow(Date.now()), 1000);
    return () => clearInterval(timer);
  }, [target]);
  if (!target) return <>review paused</>;
  const remaining = target - Math.floor(now / 1000);
  return <>{remaining <= 0 ? "review due" : `review in ${countdown(remaining)}`}</>;
}

export function Header({
  snapshot,
  connected
}: {
  snapshot: Snapshot | null;
  connected: boolean;
}) {
  const s = snapshot;
  const pnl = num(s?.pnl);
  const equity = num(s?.equity);
  const margin = num(s?.margin_used);
  const marginPct = equity > 0 ? (margin / equity) * 100 : 0;
  const mode = modeTone(s?.mode, s?.dry_run, s?.demo);
  // An empty calibration table reports a mean of 0, and 0 is also a perfect
  // Brier score. The board must not claim the Queen is perfectly calibrated
  // when she has never been scored.
  const calSamples = s?.calibration_samples ?? 0;
  const brierText =
    calSamples > 0 ? `Brier ${num(s?.calibration).toFixed(3)} · n=${calSamples}` : "Brier — · n=0";
  // A cap with a missing token price cannot trip. The Model spend card used to
  // say so, so the header says it instead: a silently inert cap reads as
  // "spend is under control" when it is not enforcing anything. The token
  // count rides along, because a zero spend next to a six-figure token count
  // is the evidence that the cap is not holding.
  const spendUnpriced = s?.spend_unpriced === true;
  const spendText = spendUnpriced
    ? `cap inert · ${compact(s?.spend_tokens ?? 0)} tok`
    : `${s?.provider || "no brain"} · cap ${usd(s?.spend_cap, 0)}`;

  return (
    <header className="top">
      <div className="brand">
        <div className="crest" aria-hidden>
          <span>♛</span>
        </div>
        <div className="brand-copy">
          <h1 className="logo">autobees</h1>
          <div className="brand-sub">
            {s?.paused ? (
              <span className="mode mode-live" title="owner pause: the exit guard still runs">
                PAUSED
              </span>
            ) : (
              <span className={`mode mode-${mode}`}>{modeLabel(s?.mode, s?.dry_run, s?.demo)}</span>
            )}
            <span className="dim">the Queen · process over PnL</span>
          </div>
        </div>
      </div>

      <div className="stats" role="list">
        <div role="listitem">
          <Stat
            label="Equity"
            value={usd(equity)}
            sub={`${signedUsd(pnl)} · ${pct(s?.pnl_pct)}`}
            tone={pnl >= 0 ? "good" : "bad"}
            hero
          />
        </div>
        <div role="listitem">
          <Stat
            label="Open risk"
            value={`${s?.positions.length ?? 0}`}
            sub={`${plainPct(marginPct)} margin · ${usd(s?.margin_used, 0)}`}
          />
        </div>
        <div role="listitem">
          <Stat label="Decisions" value={`${s?.decisions ?? 0}`} sub={<ReviewCountdown target={s?.next_review_at} />} />
        </div>
        <div role="listitem">
          <Stat
            label="Model"
            value={spendUnpriced ? "unpriced" : usd(s?.spend_today, 3)}
            sub={spendText}
            tone={spendUnpriced ? "bad" : undefined}
          />
        </div>
        <div role="listitem">
          <Stat label="Process" value={`${s?.closed_trades ?? 0}`} sub={brierText} />
        </div>
      </div>

      <div className="top-right">
        <div className={`conn ${connected ? "on" : "off"}`}>
          <Dot on={connected} />
          <span>{connected ? "live feed" : "reconnecting"}</span>
        </div>
        <Clock />
        <div className="uptime dim num">up {duration(s?.uptime_secs ?? 0)}</div>
        <OwnerKey />
      </div>
    </header>
  );
}
