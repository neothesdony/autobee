import {
  useCallback,
  useEffect,
  useRef,
  useState,
  type CSSProperties,
  type KeyboardEvent as ReactKeyboardEvent,
  type PointerEvent as ReactPointerEvent
} from "react";

const STORAGE_KEY = "autobees.rail-layout.v1";
const MIN_RAIL_REM = 12;
const MIN_CARD_REM = 7;
const MAX_CARD_REM = 60;

export interface RailSpec {
  id: string;
  cards: string[];
}

interface StoredLayout {
  rails: number[];
  heights: Record<string, number>;
  order: string[][];
}

interface LegacyLayout extends Partial<StoredLayout> {
  cards?: unknown;
}

function defaultLayout(rails: RailSpec[]): StoredLayout {
  return {
    rails: rails.map(() => 1),
    heights: {},
    order: rails.map((rail) => rail.cards.slice())
  };
}

function clampCardHeight(value: number) {
  return Math.min(MAX_CARD_REM, Math.max(MIN_CARD_REM, value));
}

function normalizeHeights(
  raw: unknown,
  order: string[][],
  legacy: unknown
): Record<string, number> {
  const known = new Set(order.flat());
  const heights: Record<string, number> = {};

  if (raw && typeof raw === "object" && !Array.isArray(raw)) {
    for (const [id, value] of Object.entries(raw)) {
      if (!known.has(id) || typeof value !== "number" || !Number.isFinite(value)) continue;
      heights[id] = clampCardHeight(value);
    }
    return heights;
  }

  // Layouts saved before per-card heights stored one height per rail.
  if (Array.isArray(legacy)) {
    order.forEach((ids, railIndex) => {
      const value = legacy[railIndex];
      if (typeof value !== "number" || !Number.isFinite(value)) return;
      ids.forEach((id) => {
        heights[id] = clampCardHeight(value);
      });
    });
  }

  return heights;
}

function normalizeOrder(raw: unknown, rails: RailSpec[]): string[][] {
  const defaults = rails.map((rail) => rail.cards);
  const known = new Set(defaults.flat());
  const seen = new Set<string>();
  const order = defaults.map(() => [] as string[]);

  if (Array.isArray(raw) && raw.length === rails.length) {
    raw.forEach((list, railIndex) => {
      if (!Array.isArray(list)) return;
      for (const id of list) {
        if (typeof id !== "string" || !known.has(id) || seen.has(id)) continue;
        seen.add(id);
        order[railIndex].push(id);
      }
    });
  }

  defaults.forEach((ids, railIndex) => {
    ids.forEach((id) => {
      if (seen.has(id)) return;
      seen.add(id);
      order[railIndex].push(id);
    });
  });

  return order;
}

function loadLayout(rails: RailSpec[]): StoredLayout {
  const fallback = defaultLayout(rails);
  if (typeof window === "undefined") return fallback;
  try {
    const raw = window.localStorage.getItem(STORAGE_KEY);
    if (!raw) return fallback;
    const parsed = JSON.parse(raw) as LegacyLayout;
    const count = rails.length;
    const widths =
      Array.isArray(parsed.rails) &&
      parsed.rails.length === count &&
      parsed.rails.every((n) => typeof n === "number" && Number.isFinite(n) && n > 0)
        ? parsed.rails
        : fallback.rails;
    const order = normalizeOrder(parsed.order, rails);
    const heights = normalizeHeights(parsed.heights, order, parsed.cards);
    return { rails: widths, heights, order };
  } catch {
    return fallback;
  }
}

function rootPx() {
  return parseFloat(getComputedStyle(document.documentElement).fontSize) || 16;
}

/**
 * Rail widths are stored as relative weights; card heights are rem values keyed
 * by card id. Widths use measured pixels when a drag starts, so the five rails
 * keep their current proportions and always fill the board. Card order is stored
 * per rail.
 */
export function useRailLayout(rails: RailSpec[]) {
  const [layout, setLayout] = useState<StoredLayout>(() => loadLayout(rails));
  const [resizingRail, setResizingRail] = useState<number | null>(null);
  const [movingCard, setMovingCard] = useState<string | null>(null);
  const railRefs = useRef<Array<HTMLDivElement | null>>([]);
  const refCallbacks = useRef<Array<(el: HTMLDivElement | null) => void>>([]);
  const layoutRef = useRef(layout);
  layoutRef.current = layout;

  const count = rails.length;

  if (refCallbacks.current.length !== count) {
    refCallbacks.current = Array.from({ length: count }, (_, index) => (el) => {
      railRefs.current[index] = el;
    });
  }

  useEffect(() => {
    const id = window.setTimeout(() => {
      try {
        window.localStorage.setItem(STORAGE_KEY, JSON.stringify(layout));
      } catch {
        // Storage can be disabled; resizing still works for this session.
      }
    }, 150);
    return () => window.clearTimeout(id);
  }, [layout]);

  const railRef = (index: number) => refCallbacks.current[index];

  const currentWidths = () =>
    railRefs.current.map((rail) => rail?.getBoundingClientRect().width ?? 0);

  const startRailDrag = useCallback(
    (index: number, event: ReactPointerEvent<HTMLElement>) => {
      if (index < 0 || index >= count - 1) return;
      const widths = currentWidths();
      const pair = widths[index] + widths[index + 1];
      const min = MIN_RAIL_REM * rootPx();
      if (widths[index] <= 0 || widths[index + 1] <= 0 || pair < min * 2) return;

      event.preventDefault();
      const startX = event.clientX;
      const startWidths = widths;
      setResizingRail(index);
      document.body.classList.add("resizing-x");

      const onMove = (move: PointerEvent) => {
        const left = Math.min(
          pair - min,
          Math.max(min, startWidths[index] + move.clientX - startX)
        );
        const next = startWidths.slice();
        next[index] = left;
        next[index + 1] = pair - left;
        setLayout((prev) => ({ ...prev, rails: next }));
      };

      const finish = () => {
        window.removeEventListener("pointermove", onMove);
        window.removeEventListener("pointerup", finish);
        window.removeEventListener("pointercancel", finish);
        document.body.classList.remove("resizing-x");
        setResizingRail(null);
      };

      window.addEventListener("pointermove", onMove);
      window.addEventListener("pointerup", finish, { once: true });
      window.addEventListener("pointercancel", finish, { once: true });
    },
    [count]
  );

  const nudgeRail = useCallback(
    (index: number, direction: -1 | 1) => {
      const widths = currentWidths();
      const pair = widths[index] + widths[index + 1];
      const min = MIN_RAIL_REM * rootPx();
      if (widths[index] <= 0 || widths[index + 1] <= 0 || pair < min * 2) return;
      const left = Math.min(
        pair - min,
        Math.max(min, widths[index] + direction * rootPx())
      );
      const next = widths.slice();
      next[index] = left;
      next[index + 1] = pair - left;
      setLayout((prev) => ({ ...prev, rails: next }));
    },
    []
  );

  const handleRailKeyDown = (index: number, event: ReactKeyboardEvent<HTMLElement>) => {
    if (event.key === "ArrowLeft") {
      event.preventDefault();
      nudgeRail(index, -1);
    } else if (event.key === "ArrowRight") {
      event.preventDefault();
      nudgeRail(index, 1);
    }
  };

  const startCardResize = useCallback((event: ReactPointerEvent<HTMLElement>) => {
    const target = event.target as HTMLElement;
    if (!target.closest(".card-grip")) return;
    const slot = target.closest(".card-slot") as HTMLElement | null;
    const card = target.closest(".card") as HTMLElement | null;
    const cardId = slot?.dataset.cardId;
    if (!card || !cardId) return;

    event.preventDefault();
    event.stopPropagation();
    const root = rootPx();
    const startY = event.clientY;
    const startHeight = card.getBoundingClientRect().height / root;
    document.body.classList.add("resizing-y");

    const onMove = (move: PointerEvent) => {
      const nextHeight = clampCardHeight(startHeight + (move.clientY - startY) / root);
      setLayout((prev) => ({
        ...prev,
        heights: { ...prev.heights, [cardId]: Math.round(nextHeight * 100) / 100 }
      }));
    };

    const finish = () => {
      window.removeEventListener("pointermove", onMove);
      window.removeEventListener("pointerup", finish);
      window.removeEventListener("pointercancel", finish);
      document.body.classList.remove("resizing-y");
    };

    window.addEventListener("pointermove", onMove);
    window.addEventListener("pointerup", finish, { once: true });
    window.addEventListener("pointercancel", finish, { once: true });
  }, []);

  const handleCardResizeKeyDown = (event: ReactKeyboardEvent<HTMLElement>) => {
    const target = event.target as HTMLElement;
    if (!target.closest(".card-grip")) return;
    if (!["ArrowUp", "ArrowDown", "Home"].includes(event.key)) return;
    event.preventDefault();

    const slot = target.closest(".card-slot") as HTMLElement | null;
    const card = target.closest(".card") as HTMLElement | null;
    const cardId = slot?.dataset.cardId;
    if (!cardId) return;

    if (event.key === "Home") {
      setLayout((prev) => {
        const heights = { ...prev.heights };
        delete heights[cardId];
        return { ...prev, heights };
      });
      return;
    }

    const root = rootPx();
    const current =
      layout.heights[cardId] ?? (card ? card.getBoundingClientRect().height / root : 16);
    const nextHeight = clampCardHeight(current + (event.key === "ArrowDown" ? 1 : -1));
    setLayout((prev) => ({
      ...prev,
      heights: { ...prev.heights, [cardId]: Math.round(nextHeight * 100) / 100 }
    }));
  };

  const startCardMove = useCallback((event: ReactPointerEvent<HTMLElement>) => {
    const handle = (event.target as HTMLElement).closest(".card-drag") as HTMLElement | null;
    const slot = handle?.closest(".card-slot") as HTMLElement | null;
    const cardId = slot?.dataset.cardId;
    if (!handle || !slot || !cardId) return;

    event.preventDefault();
    event.stopPropagation();
    handle.focus({ preventScroll: true });

    const startOrder = layoutRef.current.order.map((list) => list.slice());
    setMovingCard(cardId);
    document.body.classList.add("moving-card");

    const locate = (x: number, y: number): { rail: number; index: number } | null => {
      const element = document.elementFromPoint(x, y);
      const rail = element?.closest(".rail") as HTMLElement | null;
      if (!rail || rail.dataset.railIndex === undefined) return null;
      const railIndex = Number(rail.dataset.railIndex);
      const slots = Array.from(rail.querySelectorAll<HTMLElement>(".card-slot")).filter(
        (node) => node.dataset.cardId !== cardId
      );
      let index = slots.length;
      for (let i = 0; i < slots.length; i += 1) {
        const rect = slots[i].getBoundingClientRect();
        if (y < rect.top + rect.height / 2) {
          index = i;
          break;
        }
      }
      return { rail: railIndex, index };
    };

    const onMove = (move: PointerEvent) => {
      const spot = locate(move.clientX, move.clientY);
      if (!spot) return;
      setLayout((prev) => {
        const fromRail = prev.order.findIndex((list) => list.includes(cardId));
        if (fromRail < 0) return prev;
        const fromIndex = prev.order[fromRail].indexOf(cardId);
        if (fromRail === spot.rail && fromIndex === spot.index) return prev;
        const order = prev.order.map((list) => list.slice());
        order[fromRail].splice(fromIndex, 1);
        order[spot.rail].splice(Math.min(spot.index, order[spot.rail].length), 0, cardId);
        return { ...prev, order };
      });
    };

    const onKey = (key: KeyboardEvent) => {
      if (key.key !== "Escape") return;
      setLayout((prev) => ({ ...prev, order: startOrder }));
      finish();
    };

    const finish = () => {
      window.removeEventListener("pointermove", onMove);
      window.removeEventListener("pointerup", finish);
      window.removeEventListener("pointercancel", finish);
      window.removeEventListener("keydown", onKey);
      document.body.classList.remove("moving-card");
      setMovingCard(null);
    };

    window.addEventListener("pointermove", onMove);
    window.addEventListener("pointerup", finish, { once: true });
    window.addEventListener("pointercancel", finish, { once: true });
    window.addEventListener("keydown", onKey);
  }, []);

  const handleCardMoveKeyDown = useCallback((event: ReactKeyboardEvent<HTMLElement>) => {
    const handle = (event.target as HTMLElement).closest(".card-drag");
    const slot = handle?.closest(".card-slot") as HTMLElement | null;
    const cardId = slot?.dataset.cardId;
    if (!cardId) return;
    if (!["ArrowUp", "ArrowDown", "ArrowLeft", "ArrowRight"].includes(event.key)) return;
    event.preventDefault();

    setLayout((prev) => {
      const fromRail = prev.order.findIndex((list) => list.includes(cardId));
      if (fromRail < 0) return prev;
      const fromIndex = prev.order[fromRail].indexOf(cardId);
      const order = prev.order.map((list) => list.slice());

      if (event.key === "ArrowUp" || event.key === "ArrowDown") {
        const to = Math.min(
          order[fromRail].length - 1,
          Math.max(0, fromIndex + (event.key === "ArrowDown" ? 1 : -1))
        );
        if (to === fromIndex) return prev;
        order[fromRail].splice(fromIndex, 1);
        order[fromRail].splice(to, 0, cardId);
      } else {
        const toRail = fromRail + (event.key === "ArrowRight" ? 1 : -1);
        if (toRail < 0 || toRail >= order.length) return prev;
        order[fromRail].splice(fromIndex, 1);
        order[toRail].splice(Math.min(fromIndex, order[toRail].length), 0, cardId);
      }

      return { ...prev, order };
    });

    // A cross-rail move remounts the card, so put keyboard focus back on it.
    window.requestAnimationFrame(() => {
      const next = document.querySelector<HTMLElement>(
        `.card-slot[data-card-id="${CSS.escape(cardId)}"] .card-drag`
      );
      next?.focus({ preventScroll: true });
    });
  }, []);

  const defaults = rails.map((rail) => rail.cards);
  const reset = useCallback(() => setLayout(defaultLayout(rails)), [rails]);

  const railStyle = (index: number): CSSProperties =>
    ({ "--rail-weight": layout.rails[index] }) as CSSProperties;

  const cardStyle = (cardId: string): CSSProperties | undefined => {
    const height = layout.heights[cardId];
    return height === undefined ? undefined : ({ "--card-h": `${height}rem` } as CSSProperties);
  };

  const orderCustom = layout.order.some((list, railIndex) => {
    const def = defaults[railIndex] ?? [];
    return list.length !== def.length || list.some((id, i) => id !== def[i]);
  });

  const isCustom =
    layout.rails.some((weight) => weight !== 1) ||
    Object.keys(layout.heights).length > 0 ||
    orderCustom;

  return {
    cardStyle,
    handleCardMoveKeyDown,
    handleCardResizeKeyDown,
    handleRailKeyDown,
    heights: layout.heights,
    isCustom,
    movingCard,
    order: layout.order,
    railRef,
    railStyle,
    resizingRail,
    reset,
    startCardMove,
    startCardResize,
    startRailDrag
  };
}
