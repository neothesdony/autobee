export type RailId = "context" | "positions" | "thesis" | "thinking" | "staff";

export interface Layout {
  columns: number;
  widths: number[];
  rails: RailId[];
  heights: Record<string, number>;
}

export const RAIL_TITLES: Record<RailId, string> = {
  context: "Context",
  positions: "Positions",
  thesis: "Thesis",
  thinking: "Thinking",
  staff: "Staff & process"
};

export const DEFAULT_LAYOUT: Layout = {
  columns: 5,
  widths: [18, 22, 20, 20, 20],
  rails: ["context", "positions", "thesis", "thinking", "staff"],
  heights: {}
};

export function parseLayout(raw: string | null): Layout {
  if (!raw) return DEFAULT_LAYOUT;
  try {
    const value = JSON.parse(raw) as Partial<Layout>;
    if (!Array.isArray(value.widths) || value.widths.length !== 5) return DEFAULT_LAYOUT;
    if (!Array.isArray(value.rails) || value.rails.length !== 5) return DEFAULT_LAYOUT;
    return {
      ...DEFAULT_LAYOUT,
      ...value,
      widths: value.widths.map(Number),
      rails: value.rails as RailId[]
    };
  } catch {
    return DEFAULT_LAYOUT;
  }
}

export function loadLayout(): Layout {
  if (typeof window === "undefined") return DEFAULT_LAYOUT;
  return parseLayout(window.localStorage.getItem("autobees.rails.v1"));
}

export function saveLayout(layout: Layout): void {
  window.localStorage.setItem("autobees.rails.v1", JSON.stringify(layout));
}

export function loadCardHeights(): Record<string, number> {
  if (typeof window === "undefined") return {};
  try {
    return JSON.parse(window.localStorage.getItem("autobees.cards.v1") ?? "{}") as Record<string, number>;
  } catch {
    return {};
  }
}

export function saveCardHeights(heights: Record<string, number>): void {
  window.localStorage.setItem("autobees.cards.v1", JSON.stringify(heights));
}
