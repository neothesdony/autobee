import { useEffect, useId, useMemo, useRef, useState } from "react";

import { num, pct, timeOf, usd } from "../format";
import type { EquityPoint } from "../useFeed";

const PAD = { top: 12, right: 56, bottom: 22, left: 4 };

export function EquityChart({
  curve,
  baseline
}: {
  curve: EquityPoint[];
  baseline: number;
}) {
  const ref = useRef<HTMLDivElement>(null);
  const [size, setSize] = useState({ w: 0, h: 0 });
  const [hover, setHover] = useState<number | null>(null);
  const rawId = useId();
  const gradientId = `eq-${rawId.replace(/[^a-zA-Z0-9_-]/g, "")}`;

  useEffect(() => {
    const el = ref.current;
    if (!el) return;
    const ro = new ResizeObserver(([entry]) => {
      if (entry) {
        rectRef.current = null;
        setSize({ w: entry.contentRect.width, h: entry.contentRect.height });
      }
    });
    ro.observe(el);
    return () => ro.disconnect();
  }, []);

  const g = useMemo(() => {
    if (size.w === 0 || size.h === 0) return null;
    const pts: Array<[number, number]> = curve.map((p) => [num(p.ts), num(p.equity)]);
    if (pts.length === 0) return null;
    if (pts.length === 1) {
      const only = pts[0];
      if (only) pts.unshift([only[0] - 3600, only[1]]);
    }

    const base = baseline > 0 ? baseline : (pts[0]?.[1] ?? 0);
    const t0 = pts[0]?.[0] ?? 0;
    const t1 = pts[pts.length - 1]?.[0] ?? 0;
    let lo = Math.min(base, ...pts.map((p) => p[1]));
    let hi = Math.max(base, ...pts.map((p) => p[1]));
    const flat = Math.abs(hi - lo) < 0.0001;
    const spread = Math.max(hi - lo, Math.abs(base) * 0.012, 0.01);
    lo -= spread * 0.35;
    hi += spread * 0.35;

    const iw = Math.max(0, size.w - PAD.left - PAD.right);
    const ih = Math.max(0, size.h - PAD.top - PAD.bottom);
    const x = (t: number) => PAD.left + (t1 === t0 ? iw : ((t - t0) / (t1 - t0)) * iw);
    const y = (v: number) => PAD.top + (1 - (v - lo) / (hi - lo)) * ih;
    const line = pts
      .map((p, i) => `${i === 0 ? "M" : "L"}${x(p[0]).toFixed(1)},${y(p[1]).toFixed(1)}`)
      .join("");
    const area = flat
      ? ""
      : `${line}L${x(t1).toFixed(1)},${(PAD.top + ih).toFixed(1)}L${x(t0).toFixed(1)},${(
          PAD.top + ih
        ).toFixed(1)}Z`;
    const ticks = [0.16, 0.5, 0.84]
      .map((f) => lo + (hi - lo) * f)
      .filter((v) => Math.abs(v - base) / (hi - lo) > 0.08);
    const last = pts[pts.length - 1];

    return { pts, x, y, line, area, ticks, t0, t1, ih, iw, base, last, flat };
  }, [curve, baseline, size]);

  // The read-out follows the pointer's frame, not every pointermove, and the
  // chart rect is measured once per entry instead of per event: a forced
  // layout on every mousemove is the expensive half of this handler. The hit
  // test is a binary search over the curve (sorted by time) rather than a
  // scan of up to 720 points.
  const geometryRef = useRef(g);
  geometryRef.current = g;
  const rectRef = useRef<DOMRect | null>(null);
  const frameRef = useRef(0);
  const pointerXRef = useRef(0);

  useEffect(
    () => () => {
      if (frameRef.current) cancelAnimationFrame(frameRef.current);
    },
    []
  );

  const measure = () => {
    rectRef.current = ref.current?.getBoundingClientRect() ?? null;
  };

  const onMove = (event: React.PointerEvent<HTMLDivElement>) => {
    if (!g) return;
    if (!rectRef.current) measure();
    pointerXRef.current = event.clientX - (rectRef.current?.left ?? 0);
    if (frameRef.current) return;
    frameRef.current = requestAnimationFrame(() => {
      frameRef.current = 0;
      const geometry = geometryRef.current;
      if (!geometry) return;
      const points = geometry.pts;
      const px = pointerXRef.current;
      let lo = 0;
      let hi = points.length - 1;
      while (hi - lo > 1) {
        const mid = (lo + hi) >> 1;
        if (geometry.x(points[mid][0]) < px) lo = mid;
        else hi = mid;
      }
      const best =
        Math.abs(geometry.x(points[lo][0]) - px) <= Math.abs(geometry.x(points[hi][0]) - px)
          ? lo
          : hi;
      setHover(best);
    });
  };

  const hp = g && hover !== null ? g.pts[hover] : null;
  const label = (v: number) =>
    g && g.base > 0 ? pct(((v - g.base) / g.base) * 100, 1) : usd(v, 0);

  return (
    <div
      className="chart"
      ref={ref}
      onPointerEnter={measure}
      onPointerMove={onMove}
      onPointerLeave={() => {
        rectRef.current = null;
        setHover(null);
      }}
    >
      {g && g.last ? (
        <svg
          width={size.w}
          height={size.h}
          role="img"
          aria-label={`Equity curve, now ${usd(g.last[1])}, start ${usd(g.base)}`}
        >
          <defs>
            <linearGradient id={gradientId} x1="0" x2="0" y1="0" y2="1">
              <stop offset="0%" stopColor="var(--gold)" stopOpacity="0.34" />
              <stop offset="70%" stopColor="var(--gold)" stopOpacity="0.06" />
              <stop offset="100%" stopColor="var(--gold)" stopOpacity="0" />
            </linearGradient>
          </defs>

          {g.ticks.map((v) => (
            <g key={v}>
              <line x1={PAD.left} x2={PAD.left + g.iw} y1={g.y(v)} y2={g.y(v)} className="gridline" />
              <text x={PAD.left + g.iw + 8} y={g.y(v)} className="axis" dominantBaseline="middle">
                {label(v)}
              </text>
            </g>
          ))}

          <line
            x1={PAD.left}
            x2={PAD.left + g.iw}
            y1={g.y(g.base)}
            y2={g.y(g.base)}
            className="baseline"
          />
          <text x={PAD.left + g.iw + 8} y={g.y(g.base)} className="axis" dominantBaseline="middle">
            start
          </text>

          {g.area ? <path d={g.area} fill={`url(#${gradientId})`} /> : null}
          <path d={g.line} fill="none" stroke="var(--gold)" strokeWidth={2.2} strokeLinejoin="round" strokeLinecap="round" />

          <circle cx={g.x(g.last[0])} cy={g.y(g.last[1])} r={4} fill="var(--gold)" stroke="var(--card)" strokeWidth={2} />

          <text x={PAD.left} y={PAD.top + g.ih + 16} className="axis">
            {timeOf(g.t0)}
          </text>
          <text x={PAD.left + g.iw} y={PAD.top + g.ih + 16} className="axis" textAnchor="end">
            {timeOf(g.t1)}
          </text>

          {hp ? (
            <g>
              <line x1={g.x(hp[0])} x2={g.x(hp[0])} y1={PAD.top} y2={PAD.top + g.ih} className="crosshair" />
              <circle cx={g.x(hp[0])} cy={g.y(hp[1])} r={5} fill="var(--gold)" stroke="var(--card)" strokeWidth={2} />
            </g>
          ) : null}
        </svg>
      ) : (
        <div className="chart-empty">collecting equity…</div>
      )}

      {g && g.last ? (
        <span
          className="chart-pulse"
          // The one-shot pulse replays on each new point, so the chart still
          // beats without holding the compositor at 60fps.
          key={g.last[0]}
          style={{ left: g.x(g.last[0]), top: g.y(g.last[1]) }}
          aria-hidden
        />
      ) : null}

      {g && hp ? (
        <div className="tooltip" style={{ left: Math.min(g.x(hp[0]) + 12, size.w - 166), top: 8 }}>
          <div className="tt-value num">
            {usd(hp[1])} <span className="dim">{label(hp[1])}</span>
          </div>
          <div className="tt-sub num">
            {new Date(hp[0] * 1000).toLocaleString([], {
              month: "short",
              day: "numeric",
              hour: "2-digit",
              minute: "2-digit"
            })}
          </div>
        </div>
      ) : null}
    </div>
  );
}
