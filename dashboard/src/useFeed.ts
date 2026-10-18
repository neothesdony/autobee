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

export interface Snapshot {
  agent_enabled: boolean;
  equity: string;
  free_margin: string;
  margin_used: string;
  positions: Position[];
  marks: Record<string, string>;
  last_thought: string | null;
  closed_trades: number;
  calibration: number;
  shadow: string;
}

export interface FeedEvent {
  kind: string;
  payload: Record<string, unknown>;
}

const KINDS = [
  "thought",
  "thesis",
  "tool_call",
  "worker_spawned",
  "worker_memo",
  "playbook_change",
  "validation_reject",
  "review_due"
];

export function useFeed(): { snapshot: Snapshot | null; events: FeedEvent[]; connected: boolean } {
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

    const listeners = KINDS.map((kind) => {
      const handler = (event: MessageEvent) => {
        try {
          const payload = JSON.parse(event.data) as Record<string, unknown>;
          setEvents((prev) => [{ kind, payload }, ...prev].slice(0, 80));
        } catch {
          // ignore malformed model output
        }
      };
      source.addEventListener(kind, handler as EventListener);
      return { kind, handler };
    });

    return () => {
      alive = false;
      for (const { kind, handler } of listeners) {
        source.removeEventListener(kind, handler as EventListener);
      }
      source.close();
    };
  }, []);

  return { snapshot, events, connected };
}
