# Playbook and Live Thesis: Evidence Repair and Operating Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Make the evidence path truthful again, make the news channel coin-specific, unblock the evolution gate, and put a first playbook and a declared flat thesis in front of the Queen.

**Architecture:** Four small Rust changes in the evidence path (`redact`, `news`, `evolution`, `loop`), one owner-seeded DB record, and one dashboard fallback. No schema change, no new crates, no change to `cadence_due`/`supersede_due` semantics.

**Tech Stack:** Rust 2024 (rustc 1.99, rust-version 1.85), rusqlite 0.32, axum, serde_json; React 19 + TypeScript dashboard; SQLite 3.51 (CLI); Docker Compose (`engine`, `web`).

**Spec:** `docs/2026-10-18-autonomous-agent-design.md` §8.8 (evolution) and §8.10 (dashboard), `docs/IMPLEMENTATION-STATUS.md` (honest limits). Evidence for the decisions below comes from the 2026-11-01 audit of `data/autobees.sqlite`, `data/decisions/20261101.jsonl`, and `data/traces/20261101-040147-128468.json` (recorded in the appendix).

## Global Constraints

- Rust edition 2024, rust-version 1.85; **no new dependencies**.
- Never print or copy values from `.env`. Edits add keys only.
- Do not change the semantics of `cadence_due` or `supersede_due`; `tests/evolution.rs` pins them. Add `evolution_due` on top.
- `queen_playbook` must end with **exactly one** `active = 1` row, `version = max + 1`.
- Take a SQLite backup before any direct DB write.
- The engine may be running during the seed: use `PRAGMA busy_timeout` and one transaction.
- Stage changes after each task; **commit only if the user asked** (global rule).
- Old truncated archive lines stay on disk; retention prunes them. Do not rewrite history.

## Review Focus

1. **Secret scrubbing vs. record integrity** — a real `KEY=value` secret inside a long JSON line must still become `***`, and the rest of that line must survive. A test covers both halves.
2. **Empty news is not bearish** — a coin with no named headlines returns `items: []` and `sentiment 0.0`; the quorum must treat it as no vote, never as another coin's reading.
3. **Proposal storms** — after the minimum is met, `cadence_due` is true for every closed count, so the new `||` gate proposes once per closed trade. The existing `last_evolved != closed` and shadow-idle guards keep it to one live window; the test asserts the gate, not the loop.
4. **Exactly one active playbook, one live stance** — the seed SQL deactivates every row before inserting (verify with a count query, not by eye); the dashboard fallback shows a flat thesis only while it is younger than 48h.
5. **Archive replay** — every new `data/equity/*.jsonl` line must parse as JSON; the redaction change must not alter valid JSON escaping.

---

### Task 1: Stop `redact()` from truncating archived records

**Files:**
- Modify: `src/redact.rs:17-34` (`redact`) and the `mod tests` block at the bottom
- Test: same file

**Interfaces:**
- Consumes: nothing
- Produces: `pub fn redact(input: &str) -> String` (unchanged signature). `redact_inline` unchanged.

- [ ] **Step 1: Write the failing tests**

Append to `src/redact.rs`'s test module:

```rust
#[test]
fn a_long_json_line_is_not_truncated_at_the_first_equals() {
    let line = r#"{"spend_tokens":553503,"recent_activity":[{"text":"opportunity=0.10 confidence=0.63 flags=[]"}],"equity":"497.09"}"#;
    let out = redact(line);
    assert_eq!(out, line, "a non-secret = must not cut the record");
    serde_json::from_str::<serde_json::Value>(&out).expect("the redacted line is still JSON");
}

#[test]
fn a_secret_inside_json_is_scrubbed_and_the_rest_survives() {
    let line = r#"{"note":"QUEEN_BINANCE_API_KEY=abc123 price=42","equity":"497.09"}"#;
    let out = redact(line);
    assert!(!out.contains("abc123"), "the secret is gone: {out}");
    assert!(out.contains(r#""equity":"497.09""#), "the record survives: {out}");
}
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cargo test redact`
Expected: `a_long_json_line_is_not_truncated_at_the_first_equals` FAILS (output ends at `"text":"opportunity=***`), the second may pass or fail.

- [ ] **Step 3: Remove the whole-line secret branch from `redact()`**

`redact()` becomes one line of work: split into lines, run `redact_inline` on each, rejoin with `\n`. Delete the `line.split_once('=')` branch. `redact_inline` already walks back to the token immediately before `=`, which is the correct key, and every existing test (`QUEEN_BINANCE_API_KEY=abc123`, prose mid-sentence, ordinary `size_usd=100`) still passes through it.

- [ ] **Step 4: Run the tests to verify they pass**

Run: `cargo test redact`
Expected: all `redact` tests pass, including the four existing ones.

- [ ] **Step 5: Stage**

```bash
git add src/redact.rs
```

---

### Task 2: Return only the coin's headlines from the news tool

**Files:**
- Modify: `src/agent/tools.rs:517-546` (`ToolName::News`, non-macro branch)
- Test: `tests/tools.rs` (append; `StubNews` has one BTC headline, `RealNews` has BTC + Ethereum)

**Interfaces:**
- Consumes: `crate::market::rss_news::candidate_headlines(items: &[Headline], symbol: &str) -> Vec<Headline>`
- Produces: the same `news` tool JSON, with `items` filtered for coin topics and the full list for `macro`.

- [ ] **Step 1: Write the failing tests**

Append to `tests/tools.rs`:

```rust
/// The brain must not receive every macro headline on a coin call: its
/// judgment provider only scored the titles that name the coin.
///
/// `RealNews` carries two headlines (BTC and Ethereum), so an unfiltered
/// payload is 2 and the filtered payload is 1. `StubNews` carries only BTC
/// and would pass either way — do not use it here.
#[tokio::test]
async fn news_returns_only_the_headlines_that_name_the_coin() {
    let memory = Memory::in_memory().unwrap();
    let ledger = Ledger::default();
    let marks = HashMap::new();
    let market = StubMarket;
    let news = RealNews;
    let mut ctx = ctx(&memory, &market, &ledger, &marks);
    ctx.news = Some(&news);

    let out = call_named("news", json!({"coin": "BTCUSDT"}), &ctx)
        .await
        .unwrap();
    let items = out.0["items"].as_array().unwrap();
    assert_eq!(items.len(), 1);
    assert!(items[0]["title"].as_str().unwrap().contains("BTC"));
}

#[tokio::test]
async fn a_coin_with_no_coverage_returns_no_headlines() {
    let memory = Memory::in_memory().unwrap();
    let ledger = Ledger::default();
    let marks = HashMap::new();
    let market = StubMarket;
    let news = RealNews;
    let mut ctx = ctx(&memory, &market, &ledger, &marks);
    ctx.news = Some(&news);

    let out = call_named("news", json!({"coin": "XMRUSDT"}), &ctx)
        .await
        .unwrap();
    assert!(out.0["items"].as_array().unwrap().is_empty());
    assert_eq!(out.0["reading"]["XMRUSDT"]["sentiment"].as_f64().unwrap(), 0.0);
}

#[tokio::test]
async fn the_macro_call_keeps_every_headline() {
    let memory = Memory::in_memory().unwrap();
    let ledger = Ledger::default();
    let marks = HashMap::new();
    let market = StubMarket;
    let news = RealNews;
    let mut ctx = ctx(&memory, &market, &ledger, &marks);
    ctx.news = Some(&news);

    let out = call_named("news", json!({}), &ctx).await.unwrap();
    assert_eq!(out.0["items"].as_array().unwrap().len(), 2);
}
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cargo test --test tools`
Expected before the change: `news_returns_only_the_headlines_that_name_the_coin` fails (`items.len()` is 2) and `a_coin_with_no_coverage_returns_no_headlines` fails (`items.len()` is 2, not 0).

- [ ] **Step 3: Hoist `candidate_headlines` and return it as `items`**

In the non-macro branch: compute `let candidates = crate::market::rss_news::candidate_headlines(&items, &topic);` **before** the `match ctx.judge`, use `&candidates` inside it, and change the final `json!` payload's `"items": &items` to `"items": &candidates`. Leave the macro branch and the `reading`/`sentiment`/`source` contract untouched.

- [ ] **Step 4: Run the tests to verify they pass**

Run: `cargo test --test tools`
Expected: 25 passed (22 existing + 3 new).

- [ ] **Step 5: Stage**

```bash
git add src/agent/tools.rs tests/tools.rs
```

---

### Task 3: Open the evolution path on cadence OR degradation

**Files:**
- Modify: `src/agent/evolution.rs` (append `evolution_due` after `supersede_due`)
- Modify: `src/agent/loop.rs:1612-1621` (the `if idle && …` condition)
- Modify: `.env` (add `AGENT_EVOLVE_MIN_TRADES=5`), `.env.example:117-121`, `docker-compose.yml:104-105`
- Test: `tests/evolution.rs`

**Interfaces:**
- Consumes: `cadence_due(closed: u64, every: usize, min_closed: u64) -> bool`, `supersede_due(brier: f64, threshold: f64, samples: i64, min_samples: i64) -> bool`
- Produces: `pub fn evolution_due(closed: u64, brier: f64, every: usize, min_closed: u64, threshold: f64, samples: i64, min_samples: i64) -> bool`

- [ ] **Step 1: Write the failing tests**

Append to `tests/evolution.rs`:

```rust
#[test]
fn evolution_opens_on_cadence_even_when_calibrated() {
    use autobees::agent::evolution::evolution_due;
    assert!(evolution_due(5, 0.10, 50, 5, 0.35, 7, 5));
}

#[test]
fn evolution_opens_on_degradation_before_the_cadence_minimum() {
    use autobees::agent::evolution::evolution_due;
    assert!(evolution_due(4, 0.40, 50, 5, 0.35, 5, 5));
}

#[test]
fn evolution_stays_shut_when_neither_trigger_fires() {
    use autobees::agent::evolution::evolution_due;
    assert!(!evolution_due(4, 0.10, 50, 5, 0.35, 7, 5));
}
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cargo test --test evolution evolution_`
Expected: FAIL with "no `evolution_due` in `autobees::agent::evolution`".

- [ ] **Step 3: Add `evolution_due` and use it in `maybe_evolve`**

In `src/agent/evolution.rs`, add a doc-commented `evolution_due` that returns `cadence_due(...) || supersede_due(...)`. In `src/agent/loop.rs`, replace the two separate `&&` conditions with one `evolution::evolution_due(closed, brier, self.cfg.evolve_trades, self.cfg.evolve_min_trades, self.cfg.supersede_brier, samples, self.cfg.supersede_min_samples)` call; keep `idle` and the `last_evolved != closed` guard.

- [ ] **Step 4: Set the minimum to 5**

Add `AGENT_EVOLVE_MIN_TRADES=5` to `.env`; change `.env.example`'s line to `5`; change the single `docker-compose.yml` fallback at line 105 to `${AGENT_EVOLVE_MIN_TRADES:-5}`. Do not touch `AGENT_EVOLVE_TRADES=50`.

- [ ] **Step 5: Run the tests to verify they pass**

Run: `cargo test --test evolution`
Expected: all pass (14 existing + 3 new).

- [ ] **Step 6: Stage**

```bash
git add src/agent/evolution.rs src/agent/loop.rs tests/evolution.rs .env.example docker-compose.yml
```

Do **not** stage `.env`.

---

### Task 4: Seed playbook v1 and declare the flat thesis

**Files:**
- Create: `data/playbook/v1.md` (body below; `data/` is the archive root)
- Modify: `data/autobees.sqlite` (`queen_playbook`, `queen_journal`)

**Interfaces:**
- Consumes: the schema in `src/db.rs` (`queen_playbook(version, body, reason, created, active)`, `queen_journal(ts, kind, coin, text, tags, decision_id)`)
- Produces: one active playbook v1, one `playbook_change` journal row, one `thesis` journal row

- [ ] **Step 1: Back up the database**

```bash
sqlite3 data/autobees.sqlite ".backup data/backups/autobees-pre-seed-$(date -u +%F).sqlite"
```

Expected: a new file appears; `ls -l data/backups` shows it.

- [ ] **Step 2: Write the playbook body**

Create `data/playbook/v1.md` with exactly:

```markdown
## edge_thesis
Fade confirmed extension, not anticipated reversal. The money is in a distribution that
has already printed a lower high (ETH short +1.49, JCT +0.33), not in buying an oversold
alt because funding is negative (BATS -2.58, ATOM -0.47, DASH -0.39). A crowded short is
fuel, not a signal. Funding is a sizing input, never the thesis.

## risk_model
Risk <= 1% of equity per trade. No funding-only entries. One correlated long at a time.
Stops sit at the structure level that invalidates the thesis, never a fixed percent.
Take profit at the pre-declared level; the guard owns the stop.

## selection
Top-10 by 24h quote volume. Open only with price structure plus one of positioning/flow
pointing the same way. No new risk while 1h structure is still making lower lows,
whatever the RSI. Skip names with no coin-specific news: flow absent, not neutral.

## invalidation
Write the level before entry. Exit on the structure break; never average or widen.
A thesis that needs a second channel to stay alive is already dead.

## tool_preferences
indicators on 15m/1h for structure (EMA20, higher/lower lows, RSI, volume); funding for
crowding; news only when the feed names the coin; calibration before sizing.
```

- [ ] **Step 3: Insert the playbook and the two journal rows**

```bash
sqlite3 data/autobees.sqlite <<'SQL'
PRAGMA busy_timeout = 5000;
BEGIN IMMEDIATE;
UPDATE queen_playbook SET active = 0;
INSERT INTO queen_playbook (version, body, reason, created, active)
VALUES (
  (SELECT COALESCE(MAX(version), 0) + 1 FROM queen_playbook),
  CAST(readfile('data/playbook/v1.md') AS TEXT),
  'owner seed from 8 closed trades; frozen until a shadow-promoted v2',
  CAST(strftime('%s','now') AS INTEGER),
  1
);
INSERT INTO queen_journal (ts, kind, coin, text, tags, decision_id) VALUES
  (CAST(strftime('%s','now') AS INTEGER), 'playbook_change', NULL,
   'owner seed v1: 8 closed trades; active until a shadow-promoted v2 replaces it',
   'seed', NULL),
  (CAST(strftime('%s','now') AS INTEGER), 'thesis', NULL,
   'FLAT as of 2026-11-01 04:31Z, expires 2026-11-03 00:00Z. No position, no new risk until a second channel confirms. Long trigger: a negative-funding name (ZEC, LSK) prints a higher low on expanding volume and holds above the 15m EMA20; entering before that reclaim is the ATOM/DASH failure. Short trigger: an overbought name with positive funding (AIN, BTC) prints a 15m lower high or rejection. No funding-only entries: that class is the worst on the record.',
   'flat', NULL);
COMMIT;
SQL
```

- [ ] **Step 4: Verify exactly one active row**

```bash
sqlite3 -header -column data/autobees.sqlite \
  "SELECT version, active, reason, length(body) AS chars FROM queen_playbook ORDER BY version;" \
  "SELECT COUNT(*) AS active_rows FROM queen_playbook WHERE active = 1;"
```

Expected: one row, `version 1`, `active 1`, `chars > 400`; `active_rows = 1`. If the table had prior versions, the new row is `max + 1` and every older row is `0`.

- [ ] **Step 5: Confirm the Queen will see it**

Do not restart. On the next cycle, `context_pack` reads `current_playbook`; check the next trace:

```bash
grep -l "PLAYBOOK v1:" data/traces/$(date -u +%Y%m%d)-*.json | tail -1
```

Expected: a file name. If empty, wait one decision cycle and re-run.

- [ ] **Step 6: Stage**

```bash
git add data/playbook/v1.md
```

The DB is untracked/ignored; do not add it.

---

### Task 5: Show the standing thesis when no position is open

**Files:**
- Modify: `dashboard/src/components/MindColumn.tsx:23-50` (`ThesisCard`)

**Interfaces:**
- Consumes: `Snapshot["recent_activity"]` entries of shape `{ id, ts, kind, coin: string | null, text, tags, decision_id }`, and `Snapshot["theses"]`
- Produces: no API change; the component only chooses what to render

- [ ] **Step 1: Add the fallback in `ThesisCard`**

Before the `theses.length === 0` early branch, compute the standing thesis: the newest `recent_activity` entry where `e.kind === "thesis"` and `e.tags.includes("flat")` and `Date.now() / 1000 - e.ts < 172_800` (48h). When `theses` is empty and a fresh standing thesis exists, render one `div.thesis` with the `thesis-text` showing `standing.text`, an eyebrow `standing thesis`, and an age from `standing.ts`. Keep the current `Empty` block when there is neither an open position nor a fresh standing thesis. Do not invent a side chip for a flat thesis; omit the side chip.

The 48h bound matters: the journal `thesis` kind is also written when a position closes, and an expired flat declaration must not masquerade as a live edge forever.

- [ ] **Step 2: Type-check and build the dashboard**

Run: `pnpm -C dashboard build`
Expected: `tsc --noEmit` reports no errors and `vite build` writes `dashboard/dist`.

There is **no dashboard test harness** (`dashboard/package.json` has only `dev`/`build`/`preview`); the build is the gate.

- [ ] **Step 3: Rebuild and restart the web image**

```bash
docker compose build web
docker compose up -d web
```

Expected: `docker compose ps web` shows `Up`.

- [ ] **Step 4: Verify the card**

Open the dashboard and confirm the Mind column shows the standing FLAT thesis instead of "No declared edge." If the card is still empty, check that the journal row exists (`SELECT kind, substr(text,1,60) FROM queen_journal WHERE kind='thesis' ORDER BY id DESC LIMIT 1;`).

- [ ] **Step 5: Stage**

```bash
git add dashboard/src/components/MindColumn.tsx
```

---

### Task 6: Build, restart, and verify end to end

**Files:** none (verification only)

**Interfaces:**
- Consumes: everything above
- Produces: a running engine on the new binary, a healthy snapshot, parseable archives

- [ ] **Step 1: Run the full Rust suite**

Run: `cargo test`
Expected: 0 failed. Record the pass count.

- [ ] **Step 2: Rebuild and restart the engine**

```bash
docker compose build engine
docker compose up -d engine
docker inspect -f '{{.State.Health.Status}}' autobees-engine-1
```

Expected: `healthy` within ~60s.

- [ ] **Step 3: Confirm the snapshot carries the playbook and the flat state**

```bash
curl -fsS http://localhost/snapshot | grep -o '"playbook_version":[0-9]*'
curl -fsS http://localhost/snapshot | grep -o '"theses":\[[^]]*\]'
```

(If `WEB_HTTP_PORT` is set, use that port instead of 80.) Expected: `"playbook_version":1`; `"theses":[]` unless a position opened before you checked.

- [ ] **Step 4: Confirm new archive lines parse**

After the next decision or snapshot write, check the **last** line (older lines predate the fix and may stay truncated):

```bash
python3 - <<'PY'
import json, glob
f = sorted(glob.glob("data/equity/*.jsonl"))[-1]
line = [l for l in open(f) if l.strip()][-1]
json.loads(line)
print("ok", f)
PY
```

Expected: `ok <file>`. Old lines written before Task 1 remain truncated; retention prunes them.

- [ ] **Step 5: Confirm the news payload shrank**

Wait for a trace written after the restart, then count `items` in the coin news results:

```bash
python3 - <<'PY'
import json, glob
f = sorted(glob.glob("data/traces/*.json"))[-1]
d = json.load(open(f))
for m in d["messages"]:
    c = m.get("content") or ""
    if m["role"] == "tool" and '"reading"' in c:
        o = json.loads(c)
        print(o["topic"], "items", len(o.get("items", [])), "source", o.get("source"))
PY
```

Expected: per-coin topics show only titles naming that coin (often 0 for alts), macro stays large. If every topic still shows 266, the trace predates the restart — wait one cycle.

- [ ] **Step 6: Stage nothing**

Verification only.

---

## Appendix: evidence the plan is built on

- `queen_playbook`: 0 rows; `playbook_write` tool: 0 uses.
- 8 closed trades, 3 wins, trade PnL sum −3.47, equity $497.09 (−2.91, −0.58%).
- Edge expectation: funding −0.891 (n=2), mean-reversion −0.176 (n=3), trend −0.387 (n=3).
- Calibration: 7 samples, mean Brier 0.292; 3/7 correct at ~0.60 stated.
- Evolution gate: `cadence_due(8, 50, 10) = false`; `supersede_due(0.292, 0.35, 7, 5) = false`; both ANDed in `loop.rs:1612`.
- Decision 20261101-0401 trace: 63 messages, ~112k tokens; 6 news results, 187 KB, 266 identical items each; system prompt 251 KB.
- `data/equity/20261025.jsonl`: all 22 lines end in `"text":"opportunity=***` — truncated by the `redact()` prefix rule matching `spend_tokens`.

## Follow-up, not in this plan

- Expect a proposal immediately after the restart: with 8 closed trades and `AGENT_EVOLVE_MIN_TRADES=5`, the cadence is already due. That is intended — v1 stays active while the candidate (v2) shadow-tests for `AGENT_SHADOW_TRADES` (25) decisions; code promotes or discards it.
- Let two trades close, then review whether the v1 rules held; the v2 proposal will carry those trades as evidence.
- Re-point `AGENT_REVIEW_MIN` / perception gate only after measuring how often `opportunity` leads to a trade.
- Do not add live capital on an 8-trade sample.
