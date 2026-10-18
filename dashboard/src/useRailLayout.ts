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

interface StoredLayout {
  rails: number[];
  cards: Array<number | null>;
}

function defaultLayout(count: number): StoredLayout {
  return {
    rails: Array.from({ length: count }, () => 1),
    cards: Array.from({ length: count }, () => null)
  };
}

function loadLayout(count: number): StoredLayout {
  const fallback = defaultLayout(count);
  if (typeof window === "undefined") return fallback;
  try {
    const raw = window.localStorage.getItem(STORAGE_KEY);
    if (!raw) return fallback;
    const parsed = JSON.parse(raw) as Partial<StoredLayout>;
    const rails =
      Array.isArray(parsed.rails) &&
      parsed.rails.length === count &&
      parsed.rails.every((n) => typeof n === "number" && Number.isFinite(n) && n > 0)
        ? parsed.rails
        : fallback.rails;
    const cards =
      Array.isArray(parsed.cards) &&
      parsed.cards.length === count &&
      parsed.cards.every(
        (n) => n === null || (typeof n === "number" && Number.isFinite(n) && n > 0)
      )
        ? parsed.cards.map((n) =>
            n === null ? null : Math.min(MAX_CARD_REM, Math.max(MIN_CARD_REM, n))
          )
        : fallback.cards;
    return { rails, cards };
  } catch {
    return fallback;
  }
}

function rootPx() {
  return parseFloat(getComputedStyle(document.documentElement).fontSize) || 16;
}

/**
 * Rail widths are stored as relative weights; card heights are rem values.
 * Widths use measured pixels when a drag starts, so the five rails keep their
 * current proportions and always fill the board.
 */
export function useRailLayout(count: number) {
  const [layout, setLayout] = useState<StoredLayout>(() => loadLayout(count));
  const [draggingRail, setDraggingRail] = useState<number | null>(null);
  const [draggingCard, setDraggingCard] = useState<number | null>(null);
  const railRefs = useRef<Array<HTMLDivElement | null>>([]);
  const refCallbacks = useRef<Array<(el: HTMLDivElement | null) => void>>([]);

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
      setDraggingRail(index);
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
        setDraggingRail(null);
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

  const startCardDrag = useCallback(
    (index: number, event: ReactPointerEvent<HTMLElement>) => {
      const target = event.target as HTMLElement;
      if (!target.closest(".card-grip")) return;
      const card = target.closest(".card") as HTMLElement | null;
      if (!card) return;

      event.preventDefault();
      event.stopPropagation();
      const root = rootPx();
      const startY = event.clientY;
      const startHeight = card.getBoundingClientRect().height / root;
      setDraggingCard(index);
      document.body.classList.add("resizing-y");

      const onMove = (move: PointerEvent) => {
        const nextHeight = Math.min(
          MAX_CARD_REM,
          Math.max(MIN_CARD_REM, startHeight + (move.clientY - startY) / root)
        );
        setLayout((prev) => {
          const cards = prev.cards.slice();
          cards[index] = Math.round(nextHeight * 100) / 100;
          return { ...prev, cards };
        });
      };

      const finish = () => {
        window.removeEventListener("pointermove", onMove);
        window.removeEventListener("pointerup", finish);
        window.removeEventListener("pointercancel", finish);
        document.body.classList.remove("resizing-y");
        setDraggingCard(null);
      };

      window.addEventListener("pointermove", onMove);
      window.addEventListener("pointerup", finish, { once: true });
      window.addEventListener("pointercancel", finish, { once: true });
    },
    []
  );

  const handleCardKeyDown = (index: number, event: ReactKeyboardEvent<HTMLElement>) => {
    const target = event.target as HTMLElement;
    if (!target.closest(".card-grip")) return;
    if (!["ArrowUp", "ArrowDown", "Home"].includes(event.key)) return;
    event.preventDefault();

    if (event.key === "Home") {
      setLayout((prev) => {
        const cards = prev.cards.slice();
        cards[index] = null;
        return { ...prev, cards };
      });
      return;
    }

    const card = target.closest(".card") as HTMLElement | null;
    const root = rootPx();
    const current =
      layout.cards[index] ?? (card ? card.getBoundingClientRect().height / root : 16);
    const nextHeight = Math.min(
      MAX_CARD_REM,
      Math.max(MIN_CARD_REM, current + (event.key === "ArrowDown" ? 1 : -1))
    );
    setLayout((prev) => {
      const cards = prev.cards.slice();
      cards[index] = Math.round(nextHeight * 100) / 100;
      return { ...prev, cards };
    });
  };

  const reset = useCallback(() => setLayout(defaultLayout(count)), [count]);

  const railStyle = (index: number): CSSProperties => {
    const style: Record<string, string | number> = {
      "--rail-weight": layout.rails[index]
    };
    if (layout.cards[index] !== null) {
      style["--card-h"] = `${layout.cards[index]}rem`;
    }
    return style as CSSProperties;
  };

  const isCustom =
    layout.rails.some((weight) => weight !== 1) ||
    layout.cards.some((height) => height !== null);

  return {
    cards: layout.cards,
    draggingCard,
    draggingRail,
    handleCardKeyDown,
    handleRailKeyDown,
    isCustom,
    railRef,
    railStyle,
    reset,
    startCardDrag,
    startRailDrag
  };
}
