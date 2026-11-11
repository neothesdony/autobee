import { useEffect, useState } from "react";

export interface Position {
  symbol: string;
  side: "long" | "short";
  qty: string;
  entry: string;
  leverage: number;
  stop_px: string | null;
  take_profit_px: string | null;
}

export interface EquityPoint {
  ts: number;
  equity: string;
}

export interface JournalEntry {
  id: number;
  ts: number;
  kind: string;
  coin: string | null;
  text: string;
  tags: string;
  decision_id: number | null;
}

export interface ToolStat {
  tool: string;
  uses: number;
  hits: number;
}

export interface CalibrationRow {
  said: number;
  realised: number;
  brier: number;
}

export interface ClosedTrade {
  coin: string;
  edge_class: string;
  pnl: string;
  ts: number;
  /** A trims row realises PnL but leaves the position open. */
  partial?: boolean;
}

export interface Headline {
  title: string;
  ts: number;
}

export interface WorkerRow {
  name: string;
  question: string;
  tokens: number;
  cost: string;
  outcome: string;
  created: number;
}

export interface Thesis {
  id: number;
  coin: string;
  side: string;
  thesis: string;
  invalidation: string;
  edge_class: string;
  created: number;
  closed: boolean;
}

/**
 * The calibration record the Queen is judged on: this run's own samples plus
 * paper's, weighted. `live_*` is this run; `effective_*` is what decisions use.
 */
export interface CalibrationPool {
  live_samples: number;
  live_hits: number;
  live_brier: number;
  paper_samples: number;
  paper_hits: number;
  paper_brier: number;
  effective_samples: number;
  effective_hits: number;
  effective_brier: number;
}

export interface PlaybookReviewView {
  version: number;
  /** When the Queen proposed it. */
  created: number;
  /** The Queen's own reason for the edit. */
  reason: string;
  /** When the analyzer ran. */
  reviewed_at: number;
  model: string;
  verdict: "approve" | "reject" | "uncertain" | string;
  summary: string;
  added: string[];
  removed: string[];
  removed_guards: string[];
  findings: string[];
  tape_ts: number;
  status: string;
}

export interface GateSummary {
  proposed: number;
  range_veto: number;
  quorum_veto: number;
  exit_veto: number;
  missing_range: number;
  other_veto: number;
  window_secs: number;
}

export interface Snapshot {
  agent_enabled: boolean;
  /** Owner pause: no new decisions, the exit guard still runs. */
  paused: boolean;
  mode: string;
  dry_run: boolean;
  demo: boolean;
  provider: string;
  model: string;
  reasoning_effort: string;
  perception_provider: string;
  started_at: number;
  uptime_secs: number;
  equity: string;
  start_equity: string;
  pnl: string;
  pnl_pct: number;
  free_margin: string;
  margin_used: string;
  positions: Position[];
  marks: Record<string, string>;
  funding: Record<string, string>;
  last_thought: string | null;
  closed_trades: number;
  calibration: number;
  calibration_samples: number;
  /** The record the Queen is judged on: live plus paper's weighted prior. */
  calibration_pool?: CalibrationPool;
  shadow: string;
  shadow_version: number;
  shadow_decisions: number;
  shadow_max: number;
  decisions: number;
  tool_calls: number;
  workers: number;
  review_min: number;
  next_review_at: number | null;
  last_cycle_at: number | null;
  market_updated_at: number | null;
  playbook_version: number;
  playbook_reason: string;
  playbook_body: string;
  /** A Queen proposal awaiting the owner's Approve or Reject. */
  pending_playbook?: PlaybookReviewView | null;
  spend_today: string;
  spend_cap: string;
  spend_tokens: number;
  spend_unpriced: boolean;
  equity_curve: EquityPoint[];
  theses: Thesis[];
  /** What the evidence gate refused in the last 24h, and which reason bound. */
  gate?: GateSummary;
  standing_thesis: JournalEntry | null;
  recent_activity: JournalEntry[];
  recent_rejects: JournalEntry[];
  /** Faults the engine keeps repeating, diagnosed from its own vetoes. */
  engine_defects: JournalEntry[];
  workers_recent: WorkerRow[];
  tool_stats: ToolStat[];
  calibration_rows: CalibrationRow[];
  recent_trades: ClosedTrade[];
  headlines: Headline[];
  watchlist: string[];
  max_positions: number;
  trigger: string;
  fee_bps: string;
  db_bytes: number;
}

export interface FeedEvent {
  kind: string;
  payload: Record<string, unknown>;
  at: number;
}

const KINDS = [
  "thought",
  "thesis",
  "tool_call",
  "worker_spawned",
  "worker_memo",
  "playbook_change",
  "playbook_review",
  "code_veto",
  "engine_defect",
  "review_due"
];

export function useFeed(): {
  snapshot: Snapshot | null;
  events: FeedEvent[];
  connected: boolean;
} {
  const [snapshot, setSnapshot] = useState<Snapshot | null>(null);
  const [events, setEvents] = useState<FeedEvent[]>([]);
  const [connected, setConnected] = useState(false);

  useEffect(() => {
    let alive = true;
    fetch("/snapshot")
      .then((r) => r.json())
      .then((value: Snapshot) => {
        if (alive) setSnapshot(value);
      })
      .catch(() => undefined);

    const source = new EventSource("/events");
    source.onopen = () => setConnected(true);
    source.onerror = () => setConnected(false);

    const onSnapshot = (event: MessageEvent) => {
      if (!alive) return;
      try {
        setSnapshot(JSON.parse(event.data) as Snapshot);
      } catch {
        // a partial frame is not worth breaking the board over
      }
    };
    source.addEventListener("snapshot", onSnapshot as EventListener);

    const listeners = KINDS.map((kind) => {
      const handler = (event: MessageEvent) => {
        if (!alive) return;
        try {
          const payload = JSON.parse(event.data) as Record<string, unknown>;
          setEvents((prev) => [{ kind, payload, at: Date.now() }, ...prev].slice(0, 120));
        } catch {
          // ignore malformed model output
        }
      };
      source.addEventListener(kind, handler as EventListener);
      return { kind, handler };
    });

    return () => {
      alive = false;
      source.removeEventListener("snapshot", onSnapshot as EventListener);
      for (const { kind, handler } of listeners) {
        source.removeEventListener(kind, handler as EventListener);
      }
      source.close();
    };
  }, []);

  return { snapshot, events, connected };
}
