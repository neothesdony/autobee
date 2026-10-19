import type { ReactNode } from "react";

import type { FeedEvent, Snapshot } from "./useFeed";

export interface CardContext {
  snapshot: Snapshot | null;
  events: FeedEvent[];
  connected: boolean;
}

export interface CardDef {
  id: string;
  title: string;
  render: (context: CardContext) => ReactNode;
}
