# Staff Identities Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Give every worker on the dashboard's "the staff" card a stable character — a given name and a small animated avatar — derived deterministically from the worker's name.

**Architecture:** A pure function `identity(raw: string): Character` in `dashboard/src/staff.ts` normalises the raw worker name, maps the four channel slugs to hand-picked characters, and hashes everything else into a twelve-character pool. Sixteen Noto Animated Emoji sprites are fetched once by a committed script, downscaled to 48 px animated WebP, and vendored under `dashboard/public/staff/`. The card renders avatar + given name beside the existing raw name and brief. No Rust, database, or snapshot change.

**Tech Stack:** TypeScript, React 19, Vite 6, `node --test` (Node 26 type stripping — no test framework dependency), `ffmpeg` for sprite encoding.

**Spec:** `docs/superpowers/specs/2026-11-01-staff-identities-design.md`

> **Revised during execution.** After Task 3 the owner asked for every staffer to
> be a bee ("all is bee with a lot of variant"), so the Noto animated emoji cast
> in Tasks 1–2 was replaced with sixteen bee portraits — six carried over from
> `beebots`, ten generated with FLUX.2 klein on Cloudflare Workers AI. Sprite
> stems are now the character's given name, sprites are 128 px static WebP
> displayed at 28 px, and `scripts/staff-avatars.sh` replaces the Noto fetch.
> The ledger for this plan carries the full rationale.

## Global Constraints

- **Do not commit.** The owner commits; leave every change staged-or-dirty in the working tree. No `git commit`, `git push`, or history edits.
- No new runtime dependencies. No `@types/node` either — tests live in `dashboard/tests/*.mjs`, which `tsc` does not include (`include: ["src"]`).
- No Rust changes, no DB migration, no new snapshot field.
- Assets are serviced locally: nothing in `src/` may reference an external URL.
- Sprites: animated WebP, 48×48, 10 fps, quality 40, `dashboard/public/staff/<stem>.webp`.
- Identity is a pure function of the trimmed, lowercased worker name. Same name, same character, forever.
- The raw worker name stays visible in the row; the avatar and given name are additive.
- Avatar is decorative: `alt=""`, fixed-size box.

## Review Focus

The spec's silent inputs. These are the ones a person will actually hit; each has a test or a named check in the task that owns the code.

1. **An invented name that only differs by case or padding** (`" Flow "`, `"FLOW"`) — must render as the same staffer as the channel `flow`, not a stranger.
2. **An empty or whitespace-only worker name** — must still yield a stable character and a readable row, never `undefined` or a blank name.
3. **An 80-character invented name** — must not blow out the card layout or the display name; the given name is from a fixed list, and the raw name wraps in a bounded box.
4. **A sprite that fails to load** (offline, blocked, missing file after a bad rebuild) — the row must stay readable, because the given name is text and `alt=""` leaves no broken-image noise.
5. **The same worker appearing twice** (its `worker_spawned` row and its `worker_memo` row, or a live row plus a history row) — both must derive the identical character, so the pair reads as one hire.

---

### Task 1: Vendor the sprites

**Files:**
- Create: `dashboard/scripts/fetch-staff-avatars.sh`
- Create: `dashboard/public/staff/{chart-up,scales,owl,crystal-ball,hourglass,shark,bulb,lock,spider,bird,brain,ant,magnifier,bear,fox,robot}.webp`
- Create: `dashboard/public/staff/ATTRIBUTION.md`

**Interfaces:**
- Consumes: nothing.
- Produces: sixteen files at `dashboard/public/staff/<stem>.webp`, where `<stem>` is exactly the `sprite` value used by `identity()` in Task 2. Task 2's asset test reads this directory.

- [ ] **Step 1: Write the fetch script**

`dashboard/scripts/fetch-staff-avatars.sh`, executable, run from `dashboard/`:

```sh
#!/usr/bin/env bash
# Fetch Noto Animated Emoji and vendor them as small animated WebP sprites.
# Idempotent: re-running re-encodes over the same paths.
set -euo pipefail

out="public/staff"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
mkdir -p "$out"

# stem:codepoint
CAST="
chart-up:1f4c8
scales:2696
owl:1f989
crystal-ball:1f52e
hourglass:23f3
shark:1f9ad
bulb:1f4a1
lock:1f512
spider:1f577
bird:1f426
brain:1f9e0
ant:1f41c
magnifier:1f50e
bear:1f43c
fox:1f98a
robot:1f916
"

for row in $CAST; do
  stem="${row%%:*}"
  code="${row##*:}"
  url="https://fonts.gstatic.com/s/e/notoemoji/latest/${code}/512.gif"
  echo "fetching $stem ($code)"
  curl -fsSL -o "$tmp/$stem.gif" "$url"
  ffmpeg -v error -y -i "$tmp/$stem.gif" \
    -vf "fps=10,scale=48:48:flags=lanczos" \
    -loop 0 -c:v libwebp_anim -q:v 40 -an \
    "$out/$stem.webp"
done

echo "done: $(ls -1 "$out"/*.webp | wc -l) sprites in $out"
```

- [ ] **Step 2: Run it**

Run: `chmod +x scripts/fetch-staff-avatars.sh && ./scripts/fetch-staff-avatars.sh`
Expected: `done: 16 sprites in public/staff`

- [ ] **Step 3: Verify the sprites are animated and small enough**

Run: `for f in public/staff/*.webp; do echo "$(basename "$f") $(stat -c%s "$f") $(magick identify "$f" | wc -l)"; done`
Expected: sixteen lines; every frame count greater than 1; every size under 80000 bytes; the total (`du -ch public/staff/*.webp | tail -1`) under 700K.

- [ ] **Step 4: Write the attribution**

`dashboard/public/staff/ATTRIBUTION.md` — name the source, the licence, the exact transform, and the date. It must say the sprites are derived from Noto Animated Emoji (`https://fonts.gstatic.com/s/e/notoemoji/latest/`), licensed CC-BY 4.0, downscaled to 48 px / 10 fps animated WebP, and that regeneration is `scripts/fetch-staff-avatars.sh`.

---

### Task 2: The identity function

**Files:**
- Create: `dashboard/src/staff.ts`
- Create: `dashboard/tests/staff.test.mjs`
- Modify: `dashboard/package.json` (add a `test` script)

**Interfaces:**
- Consumes: `dashboard/public/staff/*.webp` from Task 1, by stem.
- Produces:
  - `export interface Character { given: string; sprite: string }`
  - `export const CHARACTERS: readonly Character[]` — exactly 16 entries; indices 0–3 are the channel staff in the order `price-structure`, `positioning`, `flow`, `self-review`.
  - `export function identity(raw: string): Character`

- [ ] **Step 1: Write the failing test**

`dashboard/tests/staff.test.mjs` (imports the `.ts` file directly; Node 26 strips the types):

```js
import { test } from "node:test";
import assert from "node:assert/strict";
import { existsSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { identity, CHARACTERS } from "../src/staff.ts";

const dir = fileURLToPath(new URL("../public/staff/", import.meta.url));

test("the four channel shifts are curated", () => {
  assert.equal(identity("price-structure").given, "Vela");
  assert.equal(identity("positioning").given, "Plumb");
  assert.equal(identity("flow").given, "Wire");
  assert.equal(identity("self-review").given, "Glass");
});

test("identity is deterministic", () => {
  const name = "btc-momentum-skeptic";
  assert.deepEqual(identity(name), identity(name));
});

test("case and padding do not create a stranger", () => {
  assert.deepEqual(identity(" Flow "), identity("flow"));
  assert.deepEqual(identity("PRICE-STRUCTURE"), identity("price-structure"));
});

test("an invented name joins the pool, never the curated four", () => {
  const pool = CHARACTERS.slice(4).map((c) => c.given);
  const curated = CHARACTERS.slice(0, 4).map((c) => c.given);
  const got = identity("some invented name");
  assert.ok(pool.includes(got.given), `${got.given} should be in the pool`);
  assert.ok(!curated.includes(got.given));
});

test("an empty name still gets a character", () => {
  const got = identity("");
  assert.ok(got.given.length > 0);
  assert.ok(got.sprite.length > 0);
});

test("the display name never echoes the raw name", () => {
  const long = "x".repeat(80);
  assert.ok(identity(long).given.length <= 8);
});

test("all sixteen characters are distinct", () => {
  assert.equal(CHARACTERS.length, 16);
  assert.equal(new Set(CHARACTERS.map((c) => c.sprite)).size, 16);
  assert.equal(new Set(CHARACTERS.map((c) => c.given)).size, 16);
});

test("every character has a vendored sprite on disk", () => {
  for (const c of CHARACTERS) {
    assert.ok(existsSync(`${dir}${c.sprite}.webp`), `missing sprite: ${c.sprite}.webp`);
  }
});
```

- [ ] **Step 2: Run it to verify it fails**

Run: `cd dashboard && node --test tests/`
Expected: FAIL — cannot find module `../src/staff.ts`.

- [ ] **Step 3: Implement `dashboard/src/staff.ts`**

FNV-1a over the normalised name picks the pool index; the curated slugs map by exact normalised match. Body is the implementer's, given these fixed values:

```ts
export interface Character { given: string; sprite: string }

// 0-3 are the four channel shifts, in this order:
// price-structure, positioning, flow, self-review.
export const CHARACTERS: readonly Character[] = [/* 16 entries, exact values below */];

const CHANNEL_INDEX: Record<string, number> = {
  "price-structure": 0,
  positioning: 1,
  flow: 2,
  "self-review": 3
};

export function identity(raw: string): Character { /* normalise, then curated-or-pool */ }
```

The sixteen entries, verbatim and in order:

| index | given | sprite |
|---|---|---|
| 0 | Vela | chart-up |
| 1 | Plumb | scales |
| 2 | Wire | owl |
| 3 | Glass | crystal-ball |
| 4 | Ash | hourglass |
| 5 | Brine | shark |
| 6 | Cinder | bulb |
| 7 | Flint | lock |
| 8 | Harrow | spider |
| 9 | Kestrel | bird |
| 10 | Marrow | brain |
| 11 | Nettle | ant |
| 12 | Quill | magnifier |
| 13 | Rook | bear |
| 14 | Sable | fox |
| 15 | Tallow | robot |

Normalisation is `raw.trim().toLowerCase()`. The pool index is `4 + (fnv1a32(normalised) % 12)`; FNV-1a is the standard 32-bit: offset basis `2166136261`, prime `16777619`, XOR byte then multiply, `>>> 0` at the end. Curated matches win before hashing.

- [ ] **Step 4: Run the tests to verify they pass**

Run: `cd dashboard && node --test tests/`
Expected: PASS, 8 tests.

- [ ] **Step 5: Add the test script**

`dashboard/package.json` `scripts` gains `"test": "node --test tests/"`, and `pnpm test` runs the same 8 tests.

---

### Task 3: Render the staff as people

**Files:**
- Modify: `dashboard/src/components/EvidenceColumn.tsx` (`WorkersCard`, ~189–252)
- Modify: `dashboard/src/styles.css` (`/---------- evidence ----------` worker block, ~1324–1365)
- Modify: `docs/DASHBOARD.md` (Evidence rail line)

**Interfaces:**
- Consumes: `identity`, `Character` from `../staff` (Task 2).
- Produces: nothing other tasks import.

- [ ] **Step 1: Add the avatar markup to both render branches**

In `WorkersCard`, both the live branch and the history branch render the same identity block in `.worker-top`, before the raw name:

```tsx
const who = identity(w.name);           // history
const who = identity(name);             // live
...
<img className="worker-avatar" src={`/staff/${who.sprite}.webp`} alt="" />
<span className="worker-name">{who.given}</span>
<span className="worker-raw">{name}</span>
```

The existing `Chip` (spawned/memo) and the timestamp stay on the right. The existing brief paragraph and confidence/token foot are unchanged.

- [ ] **Step 2: Style it**

In `styles.css`, `.worker-top` becomes a row with `gap: 0.375rem` and the identity group left-aligned; `.worker-avatar` is `width: 24px; height: 24px; flex: 0 0 24px; image-rendering: auto;` with no border. `.worker-raw` gets the old dim treatment (`font-size: 0.6875rem`, `color: var(--text-2)`), `min-width: 0`, `overflow-wrap: anywhere` so an 80-character invented name wraps instead of pushing the chip off the card. `.worker-name` stays bold teal.

- [ ] **Step 3: Verify the build**

Run: `cd dashboard && pnpm build`
Expected: `tsc --noEmit` clean, vite build succeeds, and `ls dist/staff/*.webp | wc -l` prints 16.

- [ ] **Step 4: Verify in the browser**

Run: `pnpm dev`, open the board with a snapshot that has worker rows (or trigger a cycle). Check the five Review Focus lines by eye: a `Flow`-cased invented name matches the `flow` face; a long name wraps; the spawn and memo rows for one worker share one face; disabling images (DevTools → block `*/staff/*`) leaves every row readable; reload gives the same faces.

- [ ] **Step 5: One line of docs**

`docs/DASHBOARD.md`, Evidence rail bullet: note that worker rows carry a staff identity — a given name and a vendored animated avatar — derived from the worker name in `dashboard/src/staff.ts`.

---

## Self-Review

**Spec coverage:** goals → Tasks 2 (determinism, curated four, pool) and 3 (rendering, brief retained); non-goals and anti-goals → Task 3 Step 4 checks offline/blocked images and layout; constraint "no backend change" → no task touches `src/`; decision "sixteen characters / four curated / twelve pool" → Task 2 table and tests; "same shift, different coin" → falls out of `identity()` being name-only, pinned by the determinism test; "committed script" → Task 1.

**Step scan:** no step is a "handle edge cases" line; each names a file and an exact value or command. The FNV constants and the index table are given because the tests do not determine them; the function bodies are not written out.

**Type consistency:** `Character { given, sprite }`, `CHARACTERS`, and `identity` are used with the same names and shapes in Tasks 2 and 3. `sprite` is a bare stem everywhere; only the component adds `/staff/` and `.webp`.

**Review Focus wiring:** 1 → normalisation test; 2 → empty-name test; 3 → bounded-display-name test plus `overflow-wrap` in Task 3 Step 2; 4 → `alt=""` plus Task 3 Step 4's blocked-images check; 5 → determinism test plus Task 3 Step 4's paired-row check.
