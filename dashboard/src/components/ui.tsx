import type { ReactNode } from "react";

type Tone = "gold" | "violet" | "teal" | "green" | "red" | "neutral";

export function Card({
  children,
  className = "",
  tone
}: {
  children: ReactNode;
  className?: string;
  tone?: Tone;
}) {
  return (
    <section className={`card ${tone ? `tone-${tone}` : ""} ${className}`.trim()}>
      <div className="card-body">{children}</div>
      <button
        type="button"
        className="card-grip"
        aria-label="Resize cards in this rail. Drag, or use arrow keys."
        title="Drag to resize every card in this rail. Home restores auto height."
      />
    </section>
  );
}

export function CardHead({
  eyebrow,
  value,
  sub,
  tone
}: {
  eyebrow: string;
  value?: ReactNode;
  sub?: ReactNode;
  tone?: Tone;
}) {
  return (
    <div className="card-head">
      <div className="card-title">
        <span className={`eyebrow ${tone ? `text-${tone}` : ""}`}>{eyebrow}</span>
        {sub ? <span className="card-sub">{sub}</span> : null}
      </div>
      {value !== undefined && value !== null ? <span className="card-value num">{value}</span> : null}
    </div>
  );
}

export function Chip({
  children,
  tone = "neutral",
  className = ""
}: {
  children: ReactNode;
  tone?: Tone;
  className?: string;
}) {
  return <span className={`chip chip-${tone} ${className}`.trim()}>{children}</span>;
}

export function Meter({
  label,
  value,
  max,
  text,
  tone = "gold",
  textTone
}: {
  label: string;
  value: number;
  max: number;
  text: string;
  tone?: "gold" | "violet" | "teal" | "green" | "red";
  /** Colors the read-out too. `tone` alone paints only the fill bar, so a
   *  meter that must flag a fault (an inert cap, say) needs the text to
   *  carry the warning. */
  textTone?: "good" | "bad";
}) {
  const frac = max > 0 ? Math.min(1, Math.max(0, value / max)) : 0;
  const level = frac >= 0.95 ? "full" : frac >= 0.75 ? "warn" : "";
  return (
    <div className="meter">
      <div className="meter-head">
        <span>{label}</span>
        <span className={`num ${textTone ?? ""}`}>{text}</span>
      </div>
      <div className="meter-track">
        <div
          className={`meter-fill tone-bg-${tone} ${level}`}
          style={{ width: `${Math.max(frac > 0 ? 2 : 0, frac * 100)}%` }}
        />
      </div>
    </div>
  );
}

export function Empty({ children }: { children: ReactNode }) {
  return <div className="empty">{children}</div>;
}

export function Rows({
  items
}: {
  items: Array<[ReactNode, ReactNode]>;
}) {
  return (
    <dl className="kv">
      {items.map(([label, value], i) => (
        <div className="kv-row" key={i}>
          <dt>{label}</dt>
          <dd className="num">{value}</dd>
        </div>
      ))}
    </dl>
  );
}

export function Dot({ on, tone = "green" }: { on: boolean; tone?: "green" | "red" | "gold" }) {
  return <span className={`dot ${on ? "on" : "off"} dot-${tone}`} aria-hidden />;
}
