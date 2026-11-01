/**
 * The hive's staff. Every worker the Queen commissions gets one character for
 * as long as its name stays the same: a given name and a sprite, derived here
 * rather than stored, so live events and old history rows agree without a
 * database column.
 */

export interface Character {
  given: string;
  sprite: string;
}

/**
 * Index 0-3 are the four channel shifts, in this order: price-structure,
 * positioning, flow, self-review. The rest are the pool an invented hire is
 * hashed into. `sprite` is a bare stem; the view adds `/staff/<stem>.webp`.
 */
export const CHARACTERS: readonly Character[] = [
  { given: "Vela", sprite: "vela" },
  { given: "Plumb", sprite: "plumb" },
  { given: "Wire", sprite: "wire" },
  { given: "Glass", sprite: "glass" },
  { given: "Ash", sprite: "ash" },
  { given: "Brine", sprite: "brine" },
  { given: "Cinder", sprite: "cinder" },
  { given: "Flint", sprite: "flint" },
  { given: "Harrow", sprite: "harrow" },
  { given: "Kestrel", sprite: "kestrel" },
  { given: "Marrow", sprite: "marrow" },
  { given: "Nettle", sprite: "nettle" },
  { given: "Quill", sprite: "quill" },
  { given: "Rook", sprite: "rook" },
  { given: "Sable", sprite: "sable" },
  { given: "Tallow", sprite: "tallow" }
];

const CHANNEL_INDEX: Record<string, number> = {
  "price-structure": 0,
  positioning: 1,
  flow: 2,
  "self-review": 3
};

const POOL_START = 4;
const POOL_SIZE = CHARACTERS.length - POOL_START;

/**
 * The staffer behind a worker name. A channel slug maps to its curated
 * character; anything else is hashed into the pool. Case and surrounding
 * whitespace are ignored so `" Flow "` is not a stranger to `flow`.
 */
export function identity(raw: string): Character {
  const name = raw.trim().toLowerCase();
  const curated = CHANNEL_INDEX[name];
  if (curated !== undefined) {
    return CHARACTERS[curated];
  }
  return CHARACTERS[POOL_START + (fnv1a32(name) % POOL_SIZE)];
}

/** FNV-1a, 32-bit. Any stable function of the name would do; this one is short. */
function fnv1a32(text: string): number {
  let hash = 2166136261;
  for (let i = 0; i < text.length; i++) {
    hash ^= text.charCodeAt(i);
    hash = Math.imul(hash, 16777619);
  }
  return hash >>> 0;
}
