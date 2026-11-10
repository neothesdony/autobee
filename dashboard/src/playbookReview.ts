import type { PlaybookReviewView } from "./useFeed";

const SUMMARY_MAX = 120;

export function verdictTone(verdict: string): "gold" | "red" | "violet" {
  if (verdict === "approve") return "gold";
  if (verdict === "reject") return "red";
  return "violet";
}

export function verdictLabel(verdict: string): string {
  if (verdict === "approve") return "approve";
  if (verdict === "reject") return "reject";
  return "uncertain";
}

/** How old the tape the analyzer read is. Zero means there was no tape. */
export function tapeAge(ts: number, now = Date.now()): string {
  if (!ts) return "no tape";
  const secs = Math.max(0, Math.floor(now / 1000) - ts);
  if (secs < 60) return `tape ${secs}s`;
  if (secs < 3600) return `tape ${Math.floor(secs / 60)}m`;
  if (secs < 86_400) return `tape ${Math.floor(secs / 3600)}h`;
  return `tape ${Math.floor(secs / 86_400)}d`;
}

/** One line for the Queen card: version, verdict, and what the review found. */
export function summarizeReview(view: PlaybookReviewView): string {
  const summary = (view.summary ?? "").trim();
  const clipped =
    summary.length > SUMMARY_MAX ? `${summary.slice(0, SUMMARY_MAX - 1)}…` : summary;
  return `v${view.version} · ${verdictLabel(view.verdict)}${clipped ? ` · ${clipped}` : ""}`;
}
