import { test } from "node:test";
import assert from "node:assert/strict";

import {
  summarizeReview,
  tapeAge,
  verdictLabel,
  verdictTone
} from "../src/playbookReview.ts";

function view(overrides = {}) {
  return {
    version: 8,
    created: 1_760_000_000,
    reason: "queen proposal at cadence",
    reviewed_at: 1_760_000_100,
    model: "stub",
    verdict: "reject",
    summary: "removes code-enforced guard: state the code's count",
    added: [],
    removed: [],
    removed_guards: [],
    findings: [],
    tape_ts: 0,
    status: "pending",
    ...overrides
  };
}

test("verdict tones are stable", () => {
  assert.equal(verdictTone("approve"), "gold");
  assert.equal(verdictTone("reject"), "red");
  assert.equal(verdictTone("uncertain"), "violet");
  assert.equal(verdictTone("something else"), "violet");
});

test("verdict labels are the pinned words", () => {
  assert.equal(verdictLabel("approve"), "approve");
  assert.equal(verdictLabel("reject"), "reject");
  assert.equal(verdictLabel("uncertain"), "uncertain");
});

test("tape age says never for zero", () => {
  assert.equal(tapeAge(0), "no tape");
});

test("tape age is coarse", () => {
  const now = 1_760_000_000_000;
  assert.equal(tapeAge(1_760_000_000 - 180, now), "tape 3m");
  assert.equal(tapeAge(1_760_000_000 - 7_200, now), "tape 2h");
});

test("a pending review is described in one line", () => {
  const line = summarizeReview(view());
  assert.equal(line, "v8 · reject · removes code-enforced guard: state the code's count");
});

test("a long summary is clipped at one line's worth", () => {
  const line = summarizeReview(view({ summary: "x".repeat(200) }));
  const [summary] = line.split(" · ").slice(2);
  assert.equal(summary.length, 120);
  assert.ok(summary.endsWith("…"));
  assert.ok(line.startsWith("v8 · reject · "));
});

test("a summary-less review still names the version and verdict", () => {
  assert.equal(summarizeReview(view({ summary: "" })), "v8 · reject");
});
