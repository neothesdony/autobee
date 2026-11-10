import { test } from "node:test";
import assert from "node:assert/strict";

import { TOKEN_KEY, control, readToken, writeToken } from "../src/control.ts";

function fakeStorage(initial = {}) {
  const map = new Map(Object.entries(initial));
  return {
    getItem: (key) => (map.has(key) ? map.get(key) : null),
    setItem: (key, value) => map.set(key, String(value)),
    removeItem: (key) => map.delete(key),
    clear: () => map.clear(),
    key: (index) => [...map.keys()][index] ?? null,
    get length() {
      return map.size;
    }
  };
}

const reply = (status, body) => async () => ({
  ok: status >= 200 && status < 300,
  status,
  text: async () => (typeof body === "string" ? body : JSON.stringify(body))
});

test("a rejected key reports an error", async () => {
  const result = await control("/control/playbook/approve", { version: 8 }, "wrong", reply(401, { error: "bad token" }));
  assert.deepEqual(result, { ok: false, error: "owner key rejected" });
});

test("a missing key never calls fetch", async () => {
  let calls = 0;
  const result = await control("/control/playbook/approve", { version: 8 }, "", async () => {
    calls += 1;
    return { ok: true, status: 200, json: async () => ({}) };
  });
  assert.deepEqual(result, { ok: false, error: "set the owner key" });
  assert.equal(calls, 0);
});

test("an unreachable server is an error, not a throw", async () => {
  const result = await control("/control/playbook/approve", { version: 8 }, "secret", async () => {
    throw new Error("ECONNREFUSED");
  });
  assert.deepEqual(result, { ok: false, error: "engine unreachable" });
});

test("a disabled control surface says so", async () => {
  const result = await control("/control/playbook/approve", { version: 8 }, "secret", reply(503, {}));
  assert.deepEqual(result, { ok: false, error: "control disabled: set CONTROL_TOKEN" });
});

test("a refusal body is shown when it carries one", async () => {
  const result = await control("/control/playbook/approve", { version: 8 }, "secret", reply(409, { error: "v8 was already rejected" }));
  assert.deepEqual(result, { ok: false, error: "v8 was already rejected" });
});

test("a plain-text refusal is shown as the engine wrote it", async () => {
  const result = await control("/control/playbook/approve", { version: 8 }, "secret", reply(409, "v9 is not a newer, inactive proposal"));
  assert.deepEqual(result, { ok: false, error: "v9 is not a newer, inactive proposal" });
});

test("the token round-trips through storage", () => {
  const storage = fakeStorage();
  writeToken("secret", storage);
  assert.equal(readToken(storage), "secret");
  assert.equal(storage.getItem(TOKEN_KEY), "secret");
  writeToken("", storage);
  assert.equal(readToken(storage), "");
});
