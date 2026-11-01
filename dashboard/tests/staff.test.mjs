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
