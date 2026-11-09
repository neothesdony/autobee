export const num = (value: unknown, fallback = 0): number => {
  const n = typeof value === "number" ? value : Number(value);
  return Number.isFinite(n) ? n : fallback;
};

// One formatter per digit count. Constructing an Intl.NumberFormat is not
// cheap, and the board formats dozens of values on every snapshot.
const numberFormats = new Map<number, Intl.NumberFormat>();
const nf = (digits: number) => {
  let format = numberFormats.get(digits);
  if (!format) {
    format = new Intl.NumberFormat("en-US", {
      minimumFractionDigits: digits,
      maximumFractionDigits: digits
    });
    numberFormats.set(digits, format);
  }
  return format;
};

export const usd = (value: unknown, digits = 2): string => {
  const n = num(value);
  return `${n < 0 ? "−" : ""}$${nf(digits).format(Math.abs(n))}`;
};

export const signedUsd = (value: unknown, digits = 2): string => {
  const n = num(value);
  return `${n >= 0 ? "+" : "−"}$${nf(digits).format(Math.abs(n))}`;
};

export const pct = (value: unknown, digits = 2): string => {
  const n = num(value);
  return `${n >= 0 ? "+" : "−"}${Math.abs(n).toFixed(digits)}%`;
};

export const plainPct = (value: unknown, digits = 1): string => `${num(value).toFixed(digits)}%`;

const compactFmt = new Intl.NumberFormat("en-US", {
  notation: "compact",
  maximumFractionDigits: 1
});

export const compact = (value: unknown): string => compactFmt.format(num(value));

export const price = (value: unknown): string => {
  const n = num(value);
  if (n === 0) return "0";
  if (n >= 1000) return nf(2).format(n);
  if (n >= 1) return nf(3).format(n);
  return nf(5).format(n);
};

export const ago = (tsSeconds: number | null | undefined, nowMs = Date.now()): string => {
  if (!tsSeconds) return "—";
  const secs = Math.max(0, Math.floor(nowMs / 1000) - tsSeconds);
  if (secs < 5) return "just now";
  if (secs < 60) return `${secs}s ago`;
  if (secs < 3600) return `${Math.floor(secs / 60)}m ago`;
  if (secs < 86_400) {
    return `${Math.floor(secs / 3600)}h ${Math.floor((secs % 3600) / 60)}m ago`;
  }
  return `${Math.floor(secs / 86_400)}d ago`;
};

export const duration = (secs: unknown): string => {
  const s = Math.max(0, Math.floor(num(secs)));
  if (s < 60) return `${s}s`;
  if (s < 3600) return `${Math.floor(s / 60)}m ${s % 60}s`;
  if (s < 86_400) return `${Math.floor(s / 3600)}h ${Math.floor((s % 3600) / 60)}m`;
  return `${Math.floor(s / 86_400)}d ${Math.floor((s % 86_400) / 3600)}h`;
};

export const countdown = (seconds: unknown): string => {
  const s = Math.max(0, Math.floor(num(seconds)));
  if (s < 60) return `${s}s`;
  return `${Math.ceil(s / 60)}m`;
};

export const bytes = (value: unknown): string => {
  const n = Math.max(0, num(value));
  if (n < 1024) return `${n} B`;
  if (n < 1024 ** 2) return `${(n / 1024).toFixed(1)} KB`;
  if (n < 1024 ** 3) return `${(n / 1024 ** 2).toFixed(1)} MB`;
  return `${(n / 1024 ** 3).toFixed(2)} GB`;
};

export const clock = (nowMs: number): string =>
  `${new Date(nowMs).toISOString().slice(11, 19)} UTC`;

export const timeOf = (tsSeconds: number): string =>
  new Date(tsSeconds * 1000).toLocaleTimeString([], {
    hour: "2-digit",
    minute: "2-digit"
  });

export const modeLabel = (
  mode: string | undefined,
  dry: boolean | undefined,
  demo: boolean | undefined
): string => {
  if (mode === "disabled") return "AGENT OFF";
  if (mode === "live" && !dry) return demo ? "DEMO" : "LIVE MONEY";
  if (mode === "demo") return "DEMO";
  return "PAPER";
};

export const modeTone = (
  mode: string | undefined,
  dry: boolean | undefined,
  demo: boolean | undefined
): "live" | "demo" | "paper" => {
  if (mode === "live" && !dry) return demo ? "demo" : "live";
  if (mode === "demo") return "demo";
  return "paper";
};
