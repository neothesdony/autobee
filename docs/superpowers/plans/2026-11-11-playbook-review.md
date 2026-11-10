# Playbook Review Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Every playbook the Queen proposes is analyzed against the active version and the live tape, then shown on the Queen card with Approve/Reject for the owner.

**Architecture:** A deterministic Rust diff plus a tape snapshot built from the same market data the tools use; one tool-free model completion turns those into a verdict and findings; a stored review feeds the snapshot; two bearer-token control routes activate or refuse the version. Nothing activates without the owner.

**Tech Stack:** Rust 2024 (axum, rusqlite, serde, tokio), React 19 + Vite dashboard, `node --test`.

**Spec:** `docs/superpowers/specs/2026-11-11-playbook-review-design.md`

## Global Constraints

- `edition = "2024"`, `rust-version = "1.85"`; `cargo clippy --all-targets -- -D warnings` and `cargo fmt --check` must pass.
- No new crates on either side.
- Every model-written string persisted to SQLite or the archive goes through `crate::redact::redact`.
- New snapshot fields carry `#[serde(default)]` so an old frame cannot fail to deserialize.
- Control routes refuse to work when `CONTROL_TOKEN` is unset (503) and require `Authorization: Bearer <token>` (401 otherwise).
- The review runs after `execute_actions`, never inside the model turn. It must not delay order placement or the exit guard; a timeout, transport failure or parse failure is `uncertain`, never `approve`.
- `PlaybookAnalyzer` is `#[async_trait]` so it stays object-safe behind `Arc<dyn PlaybookAnalyzer>`.
- This feature never auto-activates anything. The only new caller of `activate_playbook` is the owner's approve route; the CLI and the shadow promotion keep their existing calls, and the shadow path gains a refusal for rejected or non-newer versions.

## Review Focus

- **A proposal written mid-decision (the v8 case).** It must still be reviewed, and the diff must show the removed code guards. Pinned by `the_real_v8_flags_all_four_code_guards` and `the_real_v8_flags_the_duplicated_long_rule` (Task 2) and `a_review_names_the_guard_v8_removed` (Task 4).
- **Analyzer timeout, cap or transport failure.** The card must show `uncertain` with a reason, and the cycle must continue. Pinned by `a_failed_completion_is_not_an_approval` (Task 3), `a_capped_out_review_makes_no_model_call` and `a_review_that_never_answers_is_uncertain_within_the_deadline` (Task 4), and `a_missing_review_still_lets_the_owner_decide` (Task 5).
- **Stale actions.** Approving an already-active or older version, acting on a rejected or superseded review, or a newer proposal arriving. Pinned by `approving_an_active_or_older_version_is_conflict`, `approving_a_rejected_or_superseded_review_is_conflict` (Task 5) and `a_superseded_review_is_not_pending` (Task 1).
- **A rejected version coming back through the shadow window.** Pinned by `a_rejected_version_is_not_promoted_by_the_shadow` (Task 4).
- **Owner key wrong or missing.** The buttons must show an error, not silently no-op. Pinned by `a_rejected_key_reports_an_error` and `an_unreachable_server_is_an_error_not_a_throw` (Task 6).
- **Two proposals in quick succession.** Only the newest is actionable; the older becomes `superseded`, not lost. Pinned by `supersede_leaves_only_newest_pending` (Task 1).

---

### Task 1: Review storage and snapshot view

**Files:**
- Modify: `src/db.rs` (append the table to the `create_schema` batch)
- Modify: `src/agent/memory.rs` (row type + queries)
- Modify: `src/snapshot.rs` (view type + field)
- Test: `tests/memory.rs`

**Interfaces:**
- Consumes: nothing.
- Produces:
  - `pub struct PlaybookReview { pub version: i64, pub ts: i64, pub model: String, pub verdict: String, pub summary: String, pub diff: String, pub findings: String, pub tape_ts: i64, pub status: String }`
  - `Memory::save_playbook_review(&self, r: &PlaybookReview) -> rusqlite::Result<()>`
  - `Memory::playbook_review(&self, version: i64) -> rusqlite::Result<Option<PlaybookReview>>`
  - `Memory::pending_playbook_review(&self) -> rusqlite::Result<Option<PendingReview>>` where `pub struct PendingReview { pub row: PlaybookReview, pub created: i64, pub reason: String }`
  - `Memory::set_playbook_review_status(&self, version: i64, status: &str) -> rusqlite::Result<()>`
  - `Memory::supersede_playbook_reviews(&self, except: i64) -> rusqlite::Result<()>`
  - `Memory::unreviewed_playbook(&self) -> rusqlite::Result<Option<Playbook>>`
  - `Memory::record_playbook_rejection(&self, version: i64, actor: &str, reason: &str) -> rusqlite::Result<()>`
  - `snapshot::PlaybookReviewView { version, created, reason, reviewed_at, model, verdict, summary, added, removed, removed_guards, findings, tape_ts, status }` and `impl From<&PlaybookReview> for PlaybookReviewView`
  - `Snapshot::pending_playbook: Option<PlaybookReviewView>`

`reason` and `created` come from `queen_playbook`; `reviewed_at` and `tape_ts` come from the review row. `pending_playbook_review()` joins the two tables and returns `PendingReview` (row + created + reason); `PlaybookReviewView` is built from it.

- [x] **Step 1: Write the failing tests in `tests/memory.rs`**

```rust
#[test]
fn a_review_lands_and_reads_back() { /* save a row with verdict "reject"; assert fields round-trip */ }

#[test]
fn pending_review_is_only_newer_than_active() { /* active v7, reviews v6+v8 -> v8 */ }

#[test]
fn pending_review_carries_the_proposal_reason() { /* joined reason/created match queen_playbook v8 */ }

#[test]
fn unreviewed_playbook_ignores_reviewed_and_active_versions() { /* v8 reviewed, v9 not -> v9; active v7 skipped */ }

#[test]
fn supersede_leaves_only_newest_pending() { /* v8, v9 pending -> v9 pending, v8 superseded */ }

#[test]
fn a_rejection_writes_an_inactive_audit_row() { /* audit row version=8 active=0 actor="owner" */ }
```

- [x] **Step 2: Run to verify they fail**

Run: `cargo test --test memory a_review_lands_and_reads_back`
Expected: FAIL — no method `save_playbook_review`.

- [x] **Step 3: Implement**

Append to the schema batch:

```sql
CREATE TABLE IF NOT EXISTS queen_playbook_review (
  version  INTEGER PRIMARY KEY,
  ts       INTEGER NOT NULL,
  model    TEXT    NOT NULL,
  verdict  TEXT    NOT NULL,
  summary  TEXT    NOT NULL,
  diff     TEXT    NOT NULL,
  findings TEXT    NOT NULL,
  tape_ts  INTEGER NOT NULL,
  status   TEXT    NOT NULL
);
```

Queries:
- `pending_playbook_review`: `status='pending'` AND `version > (SELECT COALESCE(MAX(version),0) FROM queen_playbook WHERE active=1)` ORDER BY version DESC LIMIT 1, **joined to `queen_playbook`** for `created` and `reason`.
- `unreviewed_playbook`: `LEFT JOIN queen_playbook_review r ON r.version=p.version WHERE p.active=0 AND r.version IS NULL AND p.version > active_max`. Do **not** copy the `reason LIKE 'queen proposal%'` filter from `latest_inactive_queen_playbook`: v8's reason is free text.
- `supersede_playbook_reviews`: `UPDATE ... SET status='superseded' WHERE status='pending' AND version != ?1`.
- `record_playbook_rejection`: read the body, hash it, insert into `queen_playbook_audit` with `active=0`.

`PlaybookReviewView` conversion parses `diff` as a JSON object and `findings` as a JSON array; on a parse error it leaves the vectors empty rather than failing the snapshot. `reviewed_at` is the review row's `ts`.

- [x] **Step 4: Run the tests**

Run: `cargo test --test memory`
Expected: PASS.

- [x] **Step 5: Commit**

```bash
git add src/db.rs src/agent/memory.rs src/snapshot.rs tests/memory.rs
git commit -m "feat(playbook): store reviews and expose a pending view"
```

---

### Task 2: Deterministic diff and verdict

**Files:**
- Create: `src/agent/playbook_review.rs`
- Modify: `src/agent/mod.rs` (add `pub mod playbook_review;`)
- Test: `tests/playbook_review.rs`

**Interfaces:**
- Produces:
  - `pub struct PlaybookDiff { pub added: Vec<String>, pub removed: Vec<String>, pub removed_guards: Vec<String>, pub duplicates: Vec<String>, pub empty_change: bool }` (serde)
  - `pub fn diff_playbooks(active: &str, candidate: &str) -> PlaybookDiff`
  - `pub enum ReviewVerdict { Approve, Reject, Uncertain }` with `as_str()` and `parse(&str) -> Option<Self>`
  - `pub fn combine_verdict(diff: &PlaybookDiff, model: Option<ReviewVerdict>) -> (ReviewVerdict, String)`
  - `pub const GUARD_MARKERS: [&str; 8]` and `pub const DUPLICATE_CONTAINMENT: f64 = 0.5`

- [x] **Step 1: Write the failing tests with the real bodies**

Use `include_str!("../docs/playbook/v7.md")` and `include_str!("../data/playbook/v8.md")` — v8 is the first real input and must not be deleted. Add two small synthetic pairs for the pure cases.

```rust
#[test] fn the_real_v8_flags_all_four_code_guards()
#[test] fn the_real_v8_keeps_the_fifth_deletion_as_plain_removed_text()
#[test] fn the_real_v8_flags_the_duplicated_long_rule()
#[test] fn a_pure_reorder_is_not_a_material_change()
#[test] fn an_added_line_that_restates_an_existing_one_is_a_duplicate()
#[test] fn no_edit_is_empty_change()
#[test] fn a_removed_guard_forces_reject()
#[test] fn a_clean_additive_edit_uses_the_model_verdict()
#[test] fn a_missing_model_verdict_is_uncertain()
```

Assertions to pin: `removed_guards` contains the substrings `"state the code's count"`, `"entry above it is rejected"`, `"refuses the order"`, `"do not add to a trade"`; `removed` contains `"A thesis that needs a second channel"` but that sentence is **not** in `removed_guards`; `duplicates` has exactly one entry containing `"washed-out long counts only after"`; `added` has one entry containing the same phrase; `empty_change` is false.

- [x] **Step 2: Run to verify they fail**

Run: `cargo test --test playbook_review the_real_v8_flags_all_four_code_guards`
Expected: FAIL — module does not exist.

- [x] **Step 3: Implement**

- Split bodies into `## section` blocks, then sentences on `.`, `;`, newline; trim; drop `##` headings.
- Compare with whitespace-normalized lowercase text; output preserves the original sentence.
- Duplicates: token set of 2+ alphanumeric characters; `containment = |shared| / |added tokens|`; a duplicate needs `>= DUPLICATE_CONTAINMENT` against at least one sentence that remains, and the added sentence needs 5+ tokens. Do not use Jaccard: v8's added line scores 0.31 Jaccard but 0.57 containment against the `edge_thesis` long rule.
- `removed_guards` = removed sentences containing any `GUARD_MARKERS` (case-insensitive); four of v8's five deletions carry a marker.
- `combine_verdict` order: `empty_change` → reject; `removed_guards` non-empty → reject; every added sentence duplicated → reject; else model verdict or uncertain.

- [x] **Step 4: Run the tests**

Run: `cargo test --test playbook_review`
Expected: PASS.

- [x] **Step 5: Commit**

```bash
git add src/agent/playbook_review.rs src/agent/mod.rs tests/playbook_review.rs
git commit -m "feat(playbook): diff versions and combine a review verdict"
```

---

### Task 3: Tape builder and analyzer call

**Files:**
- Modify: `src/agent/playbook_review.rs` (tape, model review, trait, `BrainWorkerService` impl)
- Modify: `src/agent/workers.rs` (`complete`)
- Test: `tests/playbook_review.rs`

**Interfaces:**
- Consumes: `diff_playbooks`, `PlaybookDiff`, `ReviewVerdict`.
- Produces:
  - `pub struct TapeRow { pub coin: String, pub last: f64, pub rsi_1h: Option<f64>, pub vs_ema_1h_pct: Option<f64>, pub slope_1h_pct: Option<f64>, pub range_1h: Option<f64>, pub vs_ema_15m_pct: Option<f64>, pub higher_lows_15m: usize, pub volume_ratio_15m: f64, pub funding: Option<f64> }`
  - `pub async fn build_tape(market: &dyn crate::exchange::types::MarketApi, coins: &[String]) -> Vec<TapeRow>`
  - `pub fn tape_table(rows: &[TapeRow]) -> String`
  - `pub struct ModelReview { pub verdict: String, pub summary: String, pub fits_tape: bool, pub coins: Vec<String>, pub findings: Vec<String> }`
  - `pub fn parse_review(raw: &str) -> Option<ModelReview>`
  - `pub struct ReviewRequest { pub version: i64, pub candidate: String, pub active: String, pub diff: PlaybookDiff, pub tape: String }`
  - `pub struct AnalyzedReview { pub model: String, pub verdict: String, pub summary: String, pub fits_tape: bool, pub coins: Vec<String>, pub findings: Vec<String> }`
  - `#[async_trait] pub trait PlaybookAnalyzer: Send + Sync { async fn analyze(&self, request: &ReviewRequest) -> Option<AnalyzedReview>; }` — the attribute matters: a native `async fn` in a trait is not dyn-compatible and `Arc<dyn PlaybookAnalyzer>` would not compile.
  - `BrainWorkerService::complete(&self, system: &str, user: &str) -> Option<String>` (uses `ChatToolBrain::complete`, charges spend, no tools)

- [x] **Step 1: Write the failing tests**

```rust
#[test] fn tape_table_marks_missing_values()          // None -> "—", never a fabricated 0
#[test] fn parse_review_takes_a_fenced_object()
#[test] fn parse_review_takes_surrounding_prose()
#[test] fn garbage_is_not_a_review()
#[tokio::test] async fn build_tape_reads_both_timeframes_per_coin()
#[tokio::test] async fn a_failed_completion_is_not_an_approval()
```

`build_tape` test uses a local stub `MarketApi` returning fixed candles and asserts `higher_lows_15m == 3`, `volume_ratio_15m` is the last bar over the 10-bar mean, and a missing 1h feed yields `rsi_1h: None` rather than a panic.

`a_failed_completion_is_not_an_approval` uses a stub `ChatTransport` returning `Err("down")` and asserts `BrainWorkerService::complete(..).await.is_none()`.

- [x] **Step 2: Run to verify they fail**

Run: `cargo test --test playbook_review tape_table_marks_missing_values`
Expected: FAIL — no `tape_table`.

- [x] **Step 3: Implement**

- `build_tape`: fetch `1h` 100 and `15m` 50 per coin; on any fetch error, fill that side with `None`/`0`; compute with `crate::market::indicators::{ema, rsi, range_position}`; `higher_lows_15m` counts the trailing run of strictly rising completed-bar lows; `volume_ratio_15m` is the last completed bar over the 10-bar mean.
- `tape_table`: one line per row, `coin | 1h rsi | 1h vs ema | slope | range | 15m vs ema | hl run | vol x | funding | last`.
- `parse_review`: extract the first balanced `{…}` object, strip fences, `serde_json::from_str`; `None` on any failure.
- The analyzer prompt is a module constant. System text must say: you did not write this edit; you are not the Queen; you cannot fetch data; approve only when the change is material, improves the active text, and its triggers exist on this tape; reject when a code-enforced guard is removed, the change is only a restatement, or it contradicts core rules; otherwise uncertain. Answer only the pinned JSON.
- `impl PlaybookAnalyzer for BrainWorkerService`: `complete(REVIEW_SYSTEM, &user_prompt(request))`, then `parse_review`, filling `model: self.model.clone()`.

- [x] **Step 4: Run the tests**

Run: `cargo test --test playbook_review`
Expected: PASS.

- [x] **Step 5: Commit**

```bash
git add src/agent/playbook_review.rs src/agent/workers.rs tests/playbook_review.rs
git commit -m "feat(playbook): build a tape and call a tool-free analyzer"
```

---

### Task 4: Review runner on the loop

**Files:**
- Modify: `src/agent/loop.rs` (`LoopConfig` fields, `reviewer` field + builder, `review_pending_playbook`, call sites, snapshot refresh)
- Modify: `src/agent/runtime.rs` (config from env, `with_reviewer`)
- Modify: `.env.example` (two keys)
- Test: `tests/playbook_review.rs`

**Interfaces:**
- Consumes: `unreviewed_playbook`, `save_playbook_review`, `supersede_playbook_reviews`, `PlaybookReview`, `diff_playbooks`, `combine_verdict`, `build_tape`, `tape_table`, `PlaybookAnalyzer`, `AnalyzedReview`, `PlaybookReviewView`.
- Produces:
  - `LoopConfig::playbook_review: bool` (default `true`), `LoopConfig::playbook_review_coins: usize` (default `10`)
  - `QueenLoop::with_reviewer(self, reviewer: Arc<dyn PlaybookAnalyzer>) -> Self`
  - `pub async fn QueenLoop::review_pending_playbook(&self) -> Option<i64>` — `pub` because the integration tests live in `tests/playbook_review.rs`

- [x] **Step 1: Write the failing tests with a stub analyzer**

```rust
struct StubAnalyzer(ModelReview);
#[async_trait] impl PlaybookAnalyzer for StubAnalyzer { /* returns AnalyzedReview with model "stub" */ }

#[tokio::test] async fn a_proposal_gets_one_review_and_one_event()
#[tokio::test] async fn a_review_names_the_guard_v8_removed()
#[tokio::test] async fn a_missing_analyzer_writes_nothing_and_does_not_retry()
#[tokio::test] async fn a_capped_out_review_makes_no_model_call()
#[tokio::test] async fn a_review_that_never_answers_is_uncertain_within_the_deadline()
#[tokio::test] async fn two_quick_proposals_leave_only_the_newest_pending()
#[tokio::test] async fn a_rejected_version_is_not_promoted_by_the_shadow()
#[tokio::test] async fn a_review_redacts_key_like_strings()
```

Pin: after one `review_pending_playbook()` on a v8-shaped candidate, `pending_playbook_review().version == 8`, `verdict == "reject"`, `summary` contains `"removes code-enforced guard"`, and the snapshot's `pending_playbook` is `Some` with a non-empty `reason`. With `playbook_review: false`, no analyzer, or a spend tracker at zero: no row and no analyzer call. A transport that sleeps forever must resolve to `uncertain` in under `WORKER_DEADLINE_MS`, not hang the test. `a_rejected_version_is_not_promoted_by_the_shadow` seeds a full shadow window whose candidate review is `rejected` and asserts no `activate_playbook` call and no new audit row.

- [x] **Step 2: Run to verify they fail**

Run: `cargo test --test playbook_review a_proposal_gets_one_review_and_one_event`
Expected: FAIL — no `review_pending_playbook`.

- [x] **Step 3: Implement**

- `review_pending_playbook`:
  1. return `None` when `!cfg.playbook_review`, when `reviewer` is `None` (no row, no retry loop), when `spend.remaining() <= 0` (write `uncertain` + `"analysis skipped: daily spend cap"`), or when there is no `unreviewed_playbook`;
  2. build the coin list: `market.instruments()` + `market.quote_volumes()` through `runtime::top_by_volume(..., n)`; fall back to `cfg.watchlist`, then `marks` keys;
  3. `build_tape(self.market.as_deref(), &coins).await` (empty tape when no market; `tape_ts = 0`);
  4. `diff_playbooks(&active.body, &candidate.body)`, then `tokio::time::timeout(Duration::from_millis(WORKER_DEADLINE_MS), reviewer.analyze(&req))`; a timeout or `None` is `uncertain`;
  5. `combine_verdict`, save the row (redacted `diff`/`findings` JSON), `supersede_playbook_reviews(version)`, publish `playbook_review`, refresh the snapshot.
- Call it at four points: after the guard task spawn in `run()`; at the end of `cycle_with` after `execute_actions` (not between `maybe_evolve` and execution); on the no-action hold return; and on the schema-refusal early return.
- `refresh_snapshot` sets `snap.pending_playbook` from `pending_playbook_review`.
- Shadow guard in `maybe_evolve`: before `activate_playbook(version, "queen", …)`, refuse when `version <= current` or when `memory.playbook_review(version)` is `rejected`; journal the skip and clear the window.
- `runtime.rs`: `playbook_review: env "AGENT_PLAYBOOK_REVIEW" != "false"`, `playbook_review_coins: env "AGENT_PLAYBOOK_REVIEW_COINS"` default 10; `queen = queen.with_reviewer(workers.clone())` using the same `Arc<BrainWorkerService>` already built.
- `.env.example`:

```
# Analyze each Queen playbook proposal before the owner decides.
AGENT_PLAYBOOK_REVIEW=true
# Names measured for the review tape.
AGENT_PLAYBOOK_REVIEW_COINS=10
```

- [x] **Step 4: Run the tests**

Run: `cargo test --test playbook_review && cargo test`
Expected: PASS.

- [x] **Step 5: Commit**

```bash
git add src/agent/loop.rs src/agent/runtime.rs .env.example tests/playbook_review.rs
git commit -m "feat(playbook): review proposals at boot and after evolution"
```

---

### Task 5: Approve and reject routes

**Files:**
- Modify: `src/server.rs` (`PlaybookControl`, three handlers, routes, tests)
- Modify: `src/main.rs` (wire `memory` + `cfg` export dir)
- Test: `src/server.rs` (`#[cfg(test)]` module)

**Interfaces:**
- Consumes: `Memory::activate_playbook`, `export_playbook`, `playbook_review`, `set_playbook_review_status`, `record_playbook_rejection`, `supersede_playbook_reviews`, `Memory::current_playbook`.
- Produces:
  - `#[derive(Clone)] pub struct PlaybookControl { pub memory: Arc<Memory>, pub export_dir: PathBuf }`
  - `AppState::playbooks: Option<PlaybookControl>`
  - `POST /control/playbook/approve` body `{"version":8}` → `{"active":8}`
  - `POST /control/playbook/reject` body `{"version":8,"reason":"..."}` → `{"rejected":8}`

- [x] **Step 1: Write the failing tests**

```rust
#[tokio::test] async fn approve_needs_the_token()
#[tokio::test] async fn approving_an_active_or_older_version_is_conflict()
#[tokio::test] async fn approving_a_rejected_or_superseded_review_is_conflict()
#[tokio::test] async fn approve_activates_exports_and_clears_the_board()
#[tokio::test] async fn reject_writes_an_inactive_audit_row_and_clears_the_board()
#[tokio::test] async fn a_missing_review_still_lets_the_owner_decide()
```

Pin: 401 without/with a wrong token; 503 when `Control` or `playbooks` is `None`; 409 for `version <= current`, and for a review whose status is `rejected` or `superseded`; a version with **no** review row is allowed. After approve, `current_playbook().version == 8`, the export dir contains `v8.md`, snapshot `pending_playbook` is `None`, and a `playbook_change` event was published. After reject, the audit row has `active=0`, `actor="owner"`, the given reason (or `"rejected without a reason"`), the snapshot is cleared, and both events were published.

- [x] **Step 2: Run to verify they fail**

Run: `cargo test --lib approve_needs_the_token`
Expected: FAIL — no `approve` handler.

- [x] **Step 3: Implement**

- One helper `fn playbook_guard(state, headers) -> Result<&PlaybookControl, (StatusCode, String)>` that runs `authorized` and checks `state.playbooks`.
- Shared stale-action guard on both routes: 404 when the version is absent; 409 when `version <= current`, or when the review status is `rejected` or `superseded`. A version with no review row is allowed.
- Approve: `activate_playbook(v, "owner", "owner approved after review")`; `export_playbook(v, &body, &export_dir)` (log a warning on I/O failure, do not roll back the activation); `set_playbook_review_status(v, "approved")` when a row exists; `supersede_playbook_reviews(v)`; clear `snapshot.pending_playbook`; publish `playbook_change` and `snapshot`.
- Reject: `record_playbook_rejection(v, "owner", reason.unwrap_or("rejected without a reason"))`; `set_playbook_review_status(v, "rejected")` when a row exists; clear the snapshot when it was that version; publish both events.
- `main.rs`: update **both** `AppState` constructors — the primary one and `serve_disabled` (`main.rs:291`). Primary: `playbooks: Some(PlaybookControl { memory: runtime.queen.memory.clone(), export_dir: runtime.queen.cfg.playbook_export_dir.clone() })`; disabled: `playbooks: None`.

- [x] **Step 4: Run the tests**

Run: `cargo test --lib server::tests`
Expected: PASS.

- [x] **Step 5: Commit**

```bash
git add src/server.rs src/main.rs
git commit -m "feat(server): owner approve and reject routes for playbook reviews"
```

---

### Task 6: Dashboard data, owner key, and request helper

**Files:**
- Modify: `dashboard/src/useFeed.ts` (view type, snapshot field, `playbook_review` kind)
- Create: `dashboard/src/control.ts`
- Create: `dashboard/src/playbookReview.ts`
- Modify: `dashboard/src/components/Header.tsx` (owner key control)
- Modify: `dashboard/vite.config.ts` (proxy `/control`)
- Test: `dashboard/tests/control.test.mjs`, `dashboard/tests/playbookReview.test.mjs`

**Interfaces:**
- Produces:
  - `PlaybookReviewView` TS type mirroring the Rust view.
  - `control(path: string, body: unknown, token: string, fetcher?: typeof fetch): Promise<{ ok: boolean; error?: string }>`
  - `readToken(storage?: Storage): string`, `writeToken(token: string, storage?: Storage): void`, `TOKEN_KEY = "autobees.control.token"`
  - `verdictTone(v: string): "gold" | "red" | "violet"`, `verdictLabel(v: string): string`, `tapeAge(ts: number, now?: number): string`

- [x] **Step 1: Write the failing tests**

```js
test("a rejected key reports an error")        // fetch 401 -> {ok:false, error:"owner key rejected"}
test("a missing key never calls fetch")        // token "" -> error "set the owner key"
test("an unreachable server is an error, not a throw") // fetch rejects -> {ok:false, error:"engine unreachable"}
test("the token round-trips through storage")  // Map-backed fake Storage
test("verdict tones are stable")               // approve gold, reject red, uncertain violet
test("tape age says never for zero")           // 0 -> "no tape"
```

- [x] **Step 2: Run to verify they fail**

Run: `cd dashboard && npm test`
Expected: FAIL — cannot import `../src/control.ts`.

- [x] **Step 3: Implement**

- `control.ts` posts JSON with `Authorization: Bearer <token>` and maps 401 → `"owner key rejected"`, 503 → `"control disabled: set CONTROL_TOKEN"`, a rejected `fetch` → `"engine unreachable"`, otherwise the response body's `error` or a generic failure.
- `Header.tsx`: a `<details>` control labelled `owner key` with a `type="password"` input and a `Save` button; shows `key set` when present. No modal.
- `useFeed.ts`: add the type, the field (`pending_playbook?: PlaybookReviewView | null`), and `"playbook_review"` to `KINDS`.
- `vite.config.ts`: add `"/control": "http://localhost:3000"` beside the existing proxies, or the buttons 404 in `npm run dev`.

- [x] **Step 4: Run the tests**

Run: `cd dashboard && npm test && npm run build`
Expected: PASS and a clean build.

- [x] **Step 5: Commit**

```bash
git add dashboard/src/useFeed.ts dashboard/src/control.ts dashboard/src/playbookReview.ts dashboard/src/components/Header.tsx dashboard/tests
git commit -m "feat(dashboard): review types, owner key, and control requests"
```

---

### Task 7: Queen card strip, Mind detail, and docs

**Files:**
- Modify: `dashboard/src/components/QueenColumn.tsx` (pending strip in `QueenCard`)
- Modify: `dashboard/src/components/MindColumn.tsx` (review detail in `PlaybookCard`)
- Modify: `dashboard/src/styles.css`
- Modify: `docs/DASHBOARD.md`
- Test: `dashboard/tests/playbookReview.test.mjs` (extend)

**Interfaces:**
- Consumes: `PlaybookReviewView`, `control`, `readToken`, `verdictTone`, `verdictLabel`, `tapeAge`.

- [x] **Step 1: Write the failing test**

```js
test("a pending review is described in one line")  // summarizeReview(view) -> "v8 · reject · removes code-enforced guard: …"
```

Add `summarizeReview(view: PlaybookReviewView): string` to `playbookReview.ts` and assert it truncates the summary at 120 chars.

- [x] **Step 2: Run to verify it fails**

Run: `cd dashboard && npm test`
Expected: FAIL — no `summarizeReview`.

- [x] **Step 3: Implement**

- `QueenCard`: when `snapshot.pending_playbook` exists, render under the chips:

```tsx
<div className="queen-review">
  <Chip tone={verdictTone(r.verdict)}>v{r.version} · {verdictLabel(r.verdict)}</Chip>
  <span className="queen-review-sum">{summarizeReview(r)}</span>
  <span className="dim num">{tapeAge(r.tape_ts)}</span>
  <button onClick={approve} disabled={busy}>Approve</button>
  <button onClick={reject} disabled={busy} className="ghost">Reject</button>
</div>
```

`approve` calls `control("/control/playbook/approve", { version }, readToken())`; on `ok` the SSE frame clears the strip. `reject` prompts for an optional reason via the same strip (a one-line input revealed on click). Errors render in `.queen-review-error`; a 409 from a stale version shows `version already decided` and refetches `/snapshot`. Buttons are real `<button>` elements with the existing focus styles; the result line carries `aria-live="polite"`.
- `PlaybookCard`: show the review above the body — verdict chip, summary, findings, tape age, model; added lines marked `+`, removed lines marked `−`, `removed_guards` called out first.
- CSS: `.queen-review` inline-flex, wrap, gap 8px; buttons reuse the existing button styles; no new colors beyond the token palette.
- `docs/DASHBOARD.md`: one paragraph describing the strip and the two decisions.

- [x] **Step 4: Run the tests and build**

Run: `cd dashboard && npm test && npm run build`
Expected: PASS.

- [x] **Step 5: Commit**

```bash
git add dashboard/src/components/QueenColumn.tsx dashboard/src/components/MindColumn.tsx dashboard/src/styles.css docs/DASHBOARD.md dashboard/tests
git commit -m "feat(dashboard): show pending playbook review with approve and reject"
```

---

## Self-Review Notes

- Spec coverage: storage (T1), deterministic checks and verdict (T2), tape + model pass (T3), runner and boot review (T4), owner routes (T5), data plumbing and owner key (T6), card + detail + docs (T7). No spec section is untasked; re-analysis is an explicit non-goal.
- Type consistency: `PlaybookReview` (row), `PendingReview` (row + playbook created/reason), and `PlaybookReviewView` (snapshot) are deliberately distinct; the view is what the dashboard mirrors. `AnalyzedReview` is what the analyzer returns before combination.
- The v8 artifact is the first real input: on the first boot after Task 4, `unreviewed_playbook()` returns version 8 and the review must show four removed guards plus one plain deletion. Do not delete `data/playbook/v8.md`.
- Places a builder must not "simplify": the `#[async_trait]` attribute on `PlaybookAnalyzer`; the containment-based duplicate check; the four call sites for the review; the `version <= current` and `rejected` guards before shadow promotion.
