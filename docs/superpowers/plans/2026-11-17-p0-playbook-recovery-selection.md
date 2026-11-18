# P0 Live Playbook Recovery and Selection Fail-Open Close Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Repair the live playbook fork that left the Queen believing a removed 1% risk cap existed, then make selection fail closed where the current tape is most likely to leak a bad trade.

**Architecture:** Keep the playbook versions immutable. A one-time owner-approved sync creates the corrected live body as the next version; a read-only drift check makes any later database/tracked-copy divergence visible before it can reach a decision. Separately, make the venue universe a filtered USDT perpetual `COIN` set, and make shorts refused unless they are outside the squeeze zone or carry a confirmed completed-bar breakdown. Failures close risk instead of falling back to an unfiltered or stale candidate.

**Tech Stack:** Rust, rusqlite, Tokio, Binance USDⓈ-M public market API, `autobees::agent::{memory, levels, runtime}`, integration tests in `tests/`.

**Spec:** `docs/playbook/regime-review-2026-11-17.md`, with external tape caveats in `docs/playbook/market-conditions-2026-11-17.md`.

## Global Constraints

- Do not edit the live SQLite with direct `INSERT`, `UPDATE`, or `DELETE`; playbook writes go through `src/bin/playbook.rs`, which enforces validation, immutability, activation deactivation, audit rows, and tracked export.
- Live sync is an owner operation, not autonomous agent work. The executor may prepare commands and verify output; the human owner must approve the pause, the sync, and any activation.
- Playbook versions are immutable. A body change is a new version; the current active v11 must not be rewritten in place.
- The drift check is read-only. It reports mismatch and exits non-zero; it must not repair, activate, or rewrite a playbook.
- After activation, the live row and `docs/playbook/vN.md` must be byte-identical. Newline drift counts as drift.
- Selection changes fail closed. If Binance omits `underlyingType`, `status`, `quoteAsset`, or market volumes needed for the floor, that instrument is not eligible for the auto-watchlist ranking.
- The minimum 24h quote-volume floor for new selection is exactly `100_000_000` USDT. The filter is additive to the existing `TRADING` / `PERPETUAL` checks.
- The short gate is independent of `require_range_reading`. Even when the active playbook leaves that flag false, a short with no range reading or with `range_pos_1h < 0.25` is refused unless a confirmed completed-bar breakdown exists.
- A valid breakdown is the most recent completed 1h bar closing below the prior 20-bar low on at least 1.5× the configured 20-bar volume average. A wick does not qualify. A stale breakout does not qualify.
- Only new risk (`open` / `add`) is gated. Close, trim, and hold paths are unchanged.
- Honour the machine limit: `cargo test --jobs 2`, not parallel saturation.
- Preserve the unrelated dirty/untracked files: `src/agent/reconciler.rs`, `.teddy/`, `docs/ANALYSIS-2026-11-17-gate-audit.md`, `docs/superpowers/plans/2026-11-17-sense-the-board-first.md`, and the two regime-review documents.
- Do not touch the venue, credentials, live account, or `.env`.

## Review Focus

1. **Activation succeeds but the tracked copy is stale** → `playbook drift` exits non-zero and names the first differing bytes/hash; test `drift_reports_body_mismatch_without_writing`.
2. **Binance omits or changes the new eligibility metadata** → `exchange_info_fails_closed_on_missing_underlying_type` must reject the symbol rather than default it to crypto.
3. **Demo synthetic volume looks liquid while the instrument is not `COIN`/`TRADING`/USDT** → no unfiltered fallback may re-enter the auto-watchlist; test that an empty eligible set stays empty instead of falling back.
4. **Short gate lets in a reversal retest or a low-volume fakeout** → tests require the trigger to be the latest completed 1h bar, below the prior 20-bar low, on volume ≥ 1.5× the configured baseline.
5. **Code/paper gate drift opens or blocks risk inconsistently** → Task 5 adds the fixture-path regression in `tests/loop.rs` against the same short-risk validation path, and Task 7 runs `tests/gate` before hand-off.
6. **The active v11 is believed to be safe because the file was changed, not the DB** → the v12 owner sync and `playbook drift` are mandatory; reviewer must show the active body quote, not the tracked file alone.
7. **`require_range_reading` remains false while the market is the exact regime that file is wrong in** → Task 6 creates the owner-gated v13 fail-closed candidate; it does not activate without owner approval.
8. **Existing longs are over-blocked by the new short logic** → the new short gate is side-scoped; tests prove a qualified long is unaffected.

---

### Task 1: Isolate the code work and freeze the live baseline

**Files:**
- Read only: `.git`, `data/autobees.sqlite`, `docs/playbook/v11.md`, `src/bin/playbook.rs`
- Must not modify: `src/agent/reconciler.rs`, `.teddy/`, `.env`, `keys/`, `data/`
- Produces: a clean worktree for the code tasks and a read-only live-baseline fingerprint

**Interfaces:**
- Consumes: current `main` at the baseline commit and the uncommitted reconciler diff as user-owned state to avoid
- Produces: baseline facts later tasks cite: active version, DB body hash, tracked `v11.md` hash, worktree path, stress-free checkout state

- [ ] **Step 1: Record the dirty state before creating the worktree**

```bash
git status --short
git branch --show-current
git rev-parse HEAD
```

Expected: current branch is `main`; `src/agent/reconciler.rs` is modified; the two regime-review docs and the two unrelated plans are untracked. Do not normalize, stage, or discard them.

- [ ] **Step 2: Create a branch worktree for the code tasks**

Use `superpowers:using-git-worktrees` first. The worktree must branch from current `HEAD`, not from the dirty working tree. The executor leaves the dirty files untouched in the original checkout.

Example:

```bash
git worktree add ../autobees-p0-sync-selection -b feat/p0-playbook-recovery HEAD
```

Expected: a new worktree on `feat/p0-playbook-recovery` whose `git status --short` is clean.

- [ ] **Step 3: Fingerprint the live v11 without writing**

Run in the original repository, not the worktree:

```bash
mkdir -p backups
sqlite3 data/autobees.sqlite ".backup 'backups/autobees-2026-11-17-pre-v12-sync.sqlite'"
sha256sum data/autobees.sqlite docs/playbook/v11.md
sqlite3 -readonly data/autobees.sqlite "SELECT version, active, reason, created FROM queen_playbook WHERE version = 11;"
sqlite3 -readonly data/autobees.sqlite "SELECT body FROM queen_playbook WHERE version = 11;" > /tmp/opencode/live-v11-body.md
diff -u docs/playbook/v11.md /tmp/opencode/live-v11-body.md
```

Expected: the diff prints exactly the `risk_model` sentence difference (and no newer unrelated difference). Record `sha256sum` output and the backup path. If the diff is different, stop and report; do not proceed to any live sync.

- [ ] **Step 4: Pause live new-risk decisions before any live activation**

Use the existing owner pause mechanism. Do not comment out risk checks, do not stop reconciliation, and do not delete the venue session. Verify afterwards that the dashboard or logs show the agent paused and zero positions are open.

Expected: `agent_enabled` remains irrelevant to the pause state; the engine is not taking new risk while the owner performs the sync. The existing flat book stays flat.

- [ ] **Step 5: Record the baseline note**

Write the SHA, backup path, and the short list of dirty files into the execution report or handoff notes. Do not create a commit. The recovery work starts in the worktree; `main` remains untouched until the code is reviewed.

---

### Task 2: Add a read-only playbook drift check

**Files:**
- Create: `src/agent/playbook_drift.rs`
- Modify: `src/agent/mod.rs`
- Modify: `src/bin/playbook.rs`
- Modify: `docs/DOCKER.md`
- Test: `tests/playbook_drift.rs`

**Interfaces:**
- Consumes: `autobees::agent::memory::{Memory, Playbook, current_playbook, export_playbook}`
- Produces: `PlaybookDrift`, `drift_report(active: &Playbook, export_dir: &Path) -> std::io::Result<PlaybookDrift>`, `Memory::current_playbook()` usage from the `playbook` CLI, and `playbook drift` exit codes

- [ ] **Step 1: Write the failing test for a fresh export matching the active row**

Add to `tests/playbook_drift.rs`:

```rust
#[test]
fn an_export_matches_the_active_row_after_activation() {
    let memory = Memory::in_memory().unwrap();
    let body = "## edge_thesis\nx\n## risk_model\nx\n## selection\nx\n## invalidation\nx\n## tool_preferences\nx\n";
    let dir = tempfile::tempdir().unwrap();
    memory
        .save_playbook_version(&autobees::agent::memory::Playbook {
            version: 12,
            body: body.to_string(),
            reason: "owner sync".into(),
            created: 0,
            active: true,
        })
        .unwrap();
    let report = autobees::agent::playbook_drift::drift_report(
        &memory.current_playbook().unwrap(),
        dir.path(),
    )
    .unwrap();
    assert!(report.matches);
    assert_eq!(report.version, 12);
    assert_ne!(report.db_sha256, "");
    assert_eq!(report.db_sha256, report.tracked_sha256);
}
```

- [ ] **Step 2: Run the new test and confirm it fails**

```bash
cargo test --jobs 2 --test playbook_drift an_export_matches_the_active_row_after_activation
```

Expected: FAIL with unresolved module `playbook_drift` or missing function `drift_report`.

- [ ] **Step 3: Implement the smallest useful drift report**

Create `src/agent/playbook_drift.rs` with:

```rust
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::agent::memory::Playbook;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlaybookDrift {
    pub version: i64,
    pub db_sha256: String,
    pub tracked_path: PathBuf,
    pub tracked_sha256: Option<String>,
    pub matches: bool,
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

pub fn tracked_path(dir: &Path, version: i64) -> PathBuf {
    dir.join(format!("v{version}.md"))
}

pub fn drift_report(active: &Playbook, export_dir: &Path) -> std::io::Result<PlaybookDrift> {
    let path = tracked_path(export_dir, active.version);
    let tracked = std::fs::read(&path).ok().map(|body| sha256_hex(&body));
    let db_sha256 = sha256_hex(active.body.as_bytes());
    Ok(PlaybookDrift {
        version: active.version,
        matches: tracked.as_deref() == Some(db_sha256.as_str()),
        db_sha256,
        tracked_path: path,
        tracked_sha256: tracked,
    })
}
```

Register the module in `src/agent/mod.rs`:

```rust
pub mod playbook_drift;
```

Fix only the test imports and exact field names until Step 1 passes. Use the exact `Playbook` shape already carried by `Memory::current_playbook`.

- [ ] **Step 4: Run the test and confirm it passes**

```bash
cargo test --jobs 2 --test playbook_drift an_export_matches_the_active_row_after_activation
```

Expected: PASS.

- [ ] **Step 5: Add failing mismatch and missing-file tests**

```rust
#[test]
fn drift_reports_body_mismatch_without_writing() {
    let memory = Memory::in_memory().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let db_body = "## edge_thesis\nDB\n## risk_model\nx\n## selection\nx\n## invalidation\nx\n## tool_preferences\nx\n";
    std::fs::write(dir.path().join("v7.md"), "different").unwrap();
    memory.save_playbook_version(&autobees::agent::memory::Playbook {
        version: 7,
        body: db_body.into(),
        reason: "test".into(),
        created: 0,
        active: true,
    }).unwrap();
    let before = std::fs::read(dir.path().join("v7.md")).unwrap();
    let report = autobees::agent::playbook_drift::drift_report(
        &memory.current_playbook().unwrap(),
        dir.path(),
    ).unwrap();
    assert!(!report.matches);
    assert_eq!(std::fs::read(dir.path().join("v7.md")).unwrap(), before);
}

#[test]
fn missing_tracked_copy_is_mismatch_not_success() {
    let memory = Memory::in_memory().unwrap();
    let dir = tempfile::tempdir().unwrap();
    memory.save_playbook_version(&autobees::agent::memory::Playbook {
        version: 9,
        body: "## edge_thesis\nx\n## risk_model\nx\n## selection\nx\n## invalidation\nx\n## tool_preferences\nx\n".into(),
        reason: "test".into(),
        created: 0,
        active: true,
    }).unwrap();
    let report = autobees::agent::playbook_drift::drift_report(
        &memory.current_playbook().unwrap(),
        dir.path(),
    ).unwrap();
    assert!(!report.matches);
    assert_eq!(report.tracked_sha256, None);
}
```

- [ ] **Step 6: Run both tests**

```bash
cargo test --jobs 2 --test playbook_drift
```

Expected: all `playbook_drift` tests pass.

- [ ] **Step 7: Wire `playbook drift` into the owner CLI**

Modify `src/bin/playbook.rs` only in the CLI surface:

```rust
usage:
  playbook drift
```

In the command branch:

```rust
"drift" => {
    let memory = open_memory()?;
    let active = memory.current_playbook()?;
    let report = autobees::agent::playbook_drift::drift_report(&active, &export_dir())?;
    println!(
        "active=v{} match={} db_sha256={} tracked={} tracked_sha256={}",
        report.version,
        report.matches,
        report.db_sha256,
        report.tracked_path.display(),
        report.tracked_sha256.unwrap_or_else(|| "missing".to_string()),
    );
    Ok(if report.matches {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}
```

Do not add `--fix`. This command proves the fork exists; it does not launder the fork.

- [ ] **Step 8: Teach the drift command to operators**

Add to the playbook section of `docs/DOCKER.md`:

```markdown
## Playbook drift check

From the repository before restarting a long-running engine, run:

```sh
cargo run --quiet --bin playbook -- drift
```

A `match=false` result means the database body and `docs/playbook/vN.md` differ. Treat that as a failed deployment: pause live new risk, inspect the diff, and repair it through `playbook store` and `playbook activate`. Do not `UPDATE` `queen_playbook` directly and do not mark the release green.
```

- [ ] **Step 9: Run CLI and formatting checks**

```bash
cargo run --quiet --bin playbook -- drift || test $? -eq 1
cargo fmt --check
cargo test --jobs 2 --test playbook_drift
```

Expected: on an un-synced checkout, `drift` reports `active=v11 match=false` and exits 1. The tests pass.

- [ ] **Step 10: Commit**

```bash
git add src/agent/playbook_drift.rs src/agent/mod.rs src/bin/playbook.rs tests/playbook_drift.rs docs/DOCKER.md
git commit -m "feat(playbook): add read-only tracked drift check"
```

---

### Task 3: Owner-approved one-time sync of the active v11 body into v12

**Files:**
- Read: `docs/playbook/v11.md`
- Create through the CLI: `docs/playbook/v12.md`
- Backup: `backups/autobees-2026-11-17-pre-v12-sync.sqlite`
- Modify through the CLI/database: `data/autobees.sqlite` (owner action only)

**Interfaces:**
- Consumes: Task 2's `playbook validate`, `playbook store`, `playbook activate`, `playbook drift`
- Produces: a new active playbook version whose DB bytes and tracked file bytes are identical; an audit row with actor `owner`; no strategy rule changes other than the stale risk-model sentence

- [ ] **Step 1: Owner verifies v11 and the v12 candidate**

Run from the clean worktree, not the dirty checkout:

```bash
diff -u docs/playbook/v11.md /tmp/opencode/live-v11-body.md
cargo run --quiet --bin playbook -- validate docs/playbook/v11.md
```

Expected: validator prints `docs/playbook/v11.md: valid`. The only intended semantic difference from the live DB is:

```text
Risk at the stop is the Queen's decision: the code prices the loss from entry to stop but does not cap it as a percentage of equity.
```

- [ ] **Step 2: Owner stores v12 without activating**

```bash
cargo run --quiet --bin playbook -- store docs/playbook/v11.md \
  --reason "owner: sync repo body after 52b2744 removed code-enforced risk cap"
```

Expected: `stored v12`. If the command prints a version other than 12, stop and re-plan; do not activate with an unexpected version number.

- [ ] **Step 3: Owner activates v12**

```bash
cargo run --quiet --bin playbook -- activate 12 \
  --reason "owner: sync Queen-owned risk sizing after 52b2744; no strategy change"
```

Expected: `activated v12` and `docs/playbook/v12.md` exists. If any command fails, the live engine remains paused and v11 remains active; do not use direct SQLite.

- [ ] **Step 4: Verify the live body, not the tracked file**

```bash
sqlite3 -readonly data/autobees.sqlite "SELECT version, active, body_sha256 FROM queen_playbook WHERE version IN (11, 12) ORDER BY version;"
mkdir -p /tmp/opencode
sqlite3 -readonly data/autobees.sqlite "SELECT body FROM queen_playbook WHERE version = 12;" > /tmp/opencode/live-v12-body.md
diff -u docs/playbook/v12.md /tmp/opencode/live-v12-body.md
cargo run --quiet --bin playbook -- drift
```

Expected: active v12, tracked file equals DB body, and `drift` exits 0.

- [ ] **Step 5: Verify the article's load-bearing sentence is now present in active memory**

```bash
sqlite3 -readonly data/autobees.sqlite "SELECT body FROM queen_playbook WHERE active=1;" | grep -F "the code prices the loss from entry to stop but does not cap it as a percentage of equity"
sqlite3 -readonly data/autobees.sqlite "SELECT kind, coin, substr(text, 1, 80) FROM queen_journal WHERE kind='playbook_change' ORDER BY ts DESC LIMIT 3;"
```

Expected: the active body contains the Queen-owned risk sentence; a `playbook_change` row from `owner` activation is present.

- [ ] **Step 6: Commit only the tracked export**

```bash
git add docs/playbook/v12.md
git commit -m "playbook: sync tracked v12 with live DB"
```

Do not add `data/autobees.sqlite*` to Git. The database record is an owner artifact, not a source-controlled fixture.

---

### Task 4: Filter the selection universe before ranking

**Files:**
- Modify: `src/exchange/types.rs`
- Modify: `src/exchange/binance/parse.rs`
- Modify: `src/agent/runtime.rs`
- Modify: `src/agent/tools.rs`
- Modify: test constructors in `src/agent/tools.rs`, `src/agent/runtime.rs`, `tests/tools.rs`, `tests/deep_model_compare_live.rs`
- Test: `tests/binance.rs`, `tests/tools.rs`, `src/agent/runtime.rs`

**Interfaces:**
- Consumes: `BinanceMarket::fetch_instruments()`, `parse_exchange_info()`, `runtime::top_by_volume(instruments, volumes, n)`, `Universe` tool fallback
- Produces: `is_coin_perp(&Instrument) -> bool`, `Instrument.underlying_type`, `Instrument.status`, `Instrument.quote_asset`, and a top-N ranking that cannot return TradFi perps, non-USDT perps, non-COIN underlyings, below-floor volume names, or unknown-metadata names

- [ ] **Step 1: Write failing parser tests for eligibility metadata**

Add to `tests/binance.rs`:

```rust
#[test]
fn exchange_info_filters_non_coin_and_non_usdt_instruments() {
    let value = serde_json::json!([
        {"symbol":"BTCUSDT","status":"TRADING","contractType":"PERPETUAL","baseAsset":"BTC","quoteAsset":"USDT","underlyingType":"COIN",
         "filters":[{"filterType":"MIN_NOTIONAL","notional":"5"},{"filterType":"LOT_SIZE","stepSize":"0.001"},{"filterType":"PRICE_FILTER","tickSize":"0.01"}]},
        {"symbol":"NVDAUSDT","status":"TRADING","contractType":"PERPETUAL","baseAsset":"NVDA","quoteAsset":"USDT","underlyingType":"EQUITY",
         "filters":[{"filterType":"MIN_NOTIONAL","notional":"5"},{"filterType":"LOT_SIZE","stepSize":"0.001"},{"filterType":"PRICE_FILTER","tickSize":"0.01"}]},
        {"symbol":"BTCFDUSD","status":"TRADING","contractType":"PERPETUAL","baseAsset":"BTC","quoteAsset":"FDUSD","underlyingType":"COIN",
         "filters":[{"filterType":"MIN_NOTIONAL","notional":"5"},{"filterType":"LOT_SIZE","stepSize":"0.001"},{"filterType":"PRICE_FILTER","tickSize":"0.01"}]},
        {"symbol":"SETTLEUSDT","status":"SETTLING","contractType":"PERPETUAL","baseAsset":"SETTLE","quoteAsset":"USDT","underlyingType":"COIN",
         "filters":[{"filterType":"MIN_NOTIONAL","notional":"5"},{"filterType":"LOT_SIZE","stepSize":"0.001"},{"filterType":"PRICE_FILTER","tickSize":"0.01"}]}
    ]);
    let instruments = parse_exchange_info(&value).unwrap();
    assert_eq!(instruments.len(), 1);
    assert_eq!(instruments[0].symbol, "BTCUSDT");
    assert_eq!(instruments[0].underlying_type, "COIN");
    assert_eq!(instruments[0].quote_asset, "USDT");
    assert_eq!(instruments[0].status, "TRADING");
}

#[test]
fn exchange_info_fails_closed_on_missing_underlying_type() {
    let value = serde_json::json!([
        {"symbol":"ABCUSDT","status":"TRADING","contractType":"PERPETUAL","quoteAsset":"USDT",
         "filters":[{"filterType":"MIN_NOTIONAL","notional":"5"},{"filterType":"LOT_SIZE","stepSize":"0.001"},{"filterType":"PRICE_FILTER","tickSize":"0.01"}]}
    ]);
    assert!(parse_exchange_info(&value).unwrap().is_empty());
}
```

- [ ] **Step 2: Run test to confirm failure**

```bash
cargo test --jobs 2 --test binance exchange_info_filters_non_coin_and_non_usdt_instruments exchange_info_fails_closed_on_missing_underlying_type
```

Expected: FAIL because `Instrument` has no eligibility metadata fields and the parser does not require `underlyingType`/`quoteAsset`.

- [ ] **Step 3: Add the metadata fields and fail-closed parse**

In `src/exchange/types.rs`, extend `Instrument`:

```rust
pub struct Instrument {
    pub symbol: String,
    pub min_notional: Decimal,
    pub lot_size: Decimal,
    pub tick_size: Decimal,
    pub underlying_type: String,
    pub status: String,
    pub quote_asset: String,
}
```

In `src/exchange/binance/parse.rs`, require:

```rust
let underlying_type = symbol["underlyingType"].as_str()?;
if underlying_type != "COIN" {
    continue;
}
let quote_asset = symbol["quoteAsset"].as_str()?;
if quote_asset != "USDT" {
    continue;
}
let status = symbol["status"].as_str()?;
if status != "TRADING" {
    continue;
}
```

Keep the existing `PERPETUAL`, `MIN_NOTIONAL`, `LOT_SIZE`, and `PRICE_FILTER` checks. Missing metadata means `continue`, not a guess.

- [ ] **Step 4: Update all test constructors**

Update every literal `Instrument { ... }` in `src/exchange/types.rs`, `src/exchange/binance/parse.rs`, `src/agent/runtime.rs`, `src/agent/tools.rs`, `tests/tools.rs`, `tests/deep_model_compare_live.rs` to include:

```rust
underlying_type: "COIN".to_string(),
status: "TRADING".to_string(),
quote_asset: "USDT".to_string(),
```

- [ ] **Step 5: Filter the 24h-volume ranking**

In `src/agent/runtime.rs`, add:

```rust
pub const MIN_QUOTE_VOLUME_USDT: rust_decimal::Decimal = rust_decimal::Decimal::new(100_000_000, 0);

#[must_use]
pub fn is_coin_perp(instrument: &Instrument) -> bool {
    instrument.status == "TRADING"
        && instrument.underlying_type == "COIN"
        && instrument.quote_asset == "USDT"
}
```

Change `top_by_volume` so candidates must pass `is_coin_perp` and have a known `volumes.get(&instrument.symbol)` strictly greater than or equal to `MIN_QUOTE_VOLUME_USDT`. Keep descending quote-volume ordering and the symbol tie-break. Do not add a fallback for empty or unknown volumes; the auto-watchlist falls back to the configured watchlist in its existing failure branch, not to an unfiltered venue-wide ranking.

- [ ] **Step 6: Fix the `Universe` tool fallback**

In `src/agent/tools.rs`, replace the current `instruments.retain(is_usdt_pair(...))` with eligibility metadata before any volume ranking:

```rust
instruments.retain(crate::agent::runtime::is_coin_perp);
```

Remove `is_usdt_pair` from the `src/agent/tools.rs` import only if it has no other use in that file; leave `validate.rs` and other callers untouched.

When volumes are missing, keep the existing `truncate` behavior on the already-filtered `COIN`/`USDT`/`TRADING` set; do not restore TradFi or settlement symbols by falling back to raw `exchangeInfo` order.

- [ ] **Step 7: Run focused tests**

```bash
cargo test --jobs 2 --test binance exchange_info_filters_non_coin_and_non_usdt_instruments exchange_info_fails_closed_on_missing_underlying_type
cargo test --jobs 2 --lib top_by_volume tools::tests::
cargo test --jobs 2 --test tools universe
```

Fix test compile errors only by updating the eligibility metadata; do not relax assertions to let an ineligible instrument through.

- [ ] **Step 8: Add low-volume and unfiltered-fallback regression tests**

Add to the unit-test module in `src/agent/runtime.rs`:

```rust
#[test]
fn top_by_volume_filters_by_metadata_and_volume_floor() {
    let instruments = vec![
        Instrument {
            symbol: "BTCUSDT".into(),
            underlying_type: "COIN".into(),
            status: "TRADING".into(),
            quote_asset: "USDT".into(),
            ..instrument("BTCUSDT")
        },
        Instrument {
            symbol: "NVDAUSDT".into(),
            underlying_type: "EQUITY".into(),
            status: "TRADING".into(),
            quote_asset: "USDT".into(),
            ..instrument("NVDAUSDT")
        },
        Instrument {
            symbol: "LOWUSDT".into(),
            underlying_type: "COIN".into(),
            status: "TRADING".into(),
            quote_asset: "USDT".into(),
            ..instrument("LOWUSDT")
        },
    ];
    let volumes = HashMap::from([
        ("BTCUSDT".to_string(), Decimal::new(150_000_000, 0)),
        ("NVDAUSDT".to_string(), Decimal::new(150_000_000, 0)),
        ("LOWUSDT".to_string(), Decimal::new(99_999_999, 0)),
    ]);
    assert_eq!(
        top_by_volume(&instruments, &volumes, 10),
        vec!["BTCUSDT".to_string()]
    );
}
```

- [ ] **Step 9: Run full selection-focused suite and commit**

```bash
cargo test --jobs 2 --test binance
cargo test --jobs 2 --test tools
cargo test --jobs 2 --lib
cargo fmt --check
git add src/exchange/types.rs src/exchange/binance/parse.rs src/agent/runtime.rs src/agent/tools.rs tests/tools.rs tests/deep_model_compare_live.rs
git commit -m "feat(selection): rank only coin USDT perpetual universe"
```

Expected: TradFi/equity perps, settlement/pending markets, non-USDT pairs, below-floor instruments, and missing-metadata instruments are absent from auto-selection and the `Universe` tool’s eligible set.

---

### Task 5: Refuse oversold shorts unless a confirmed breakdown is printed

**Files:**
- Modify: `src/agent/levels.rs`
- Modify: `src/agent/loop.rs`
- Modify: `src/agent/execute.rs`
- Modify: `src/agent/sizing.rs`
- Test: `tests/levels.rs`
- Test: `tests/sizing.rs`
- Test: `tests/loop.rs`

**Interfaces:**
- Consumes: `WorkerMemo.numbers["range_pos_1h"]`, `WorkerMemo.numbers["breakdown_confirmed"]`, `GateParams.volume_bars`, `GateParams.volume_ratio`
- Produces: `PRIOR_LOW_BARS`, `V9_SHORT_FLOOR`, `prior_low(completed, prior_low_bars) -> Option<Decimal>`, `breakdown_confirmed(completed, params) -> bool`, `short_location_veto(memos, coin) -> Option<ShortLocationVeto>`

- [ ] **Step 1: Write failing levels tests for the breakdown formula**

Add to `tests/levels.rs` with explicit fixture bars:

```rust
#[test]
fn breakdown_confirmed_requires_close_below_prior_20_bar_low_on_volume() {
    let mut completed = breakdown_bars(24, 100.0, 90.0, 1_000.0);
    completed.last_mut().unwrap().low = Decimal::from(88);
    completed.last_mut().unwrap().close = Decimal::from(89);
    completed.last_mut().unwrap().volume = Decimal::from(1_600);
    let params = GateParams {
        volume_bars: 20,
        volume_ratio: 1.5,
        require_range_reading: false,
    };
    assert!(breakdown_confirmed(&completed, &params));
}

#[test]
fn breakdown_confirmed_rejects_a_stale_or_low_volume_breakdown() {
    let params = GateParams {
        volume_bars: 20,
        volume_ratio: 1.5,
        require_range_reading: false,
    };
    let completed = breakdown_bars(24, 100.0, 90.0, 1_000.0);
    assert!(!breakdown_confirmed(&completed, &params));
    let wick_only = with_wick_break_only(completed);
    assert!(!breakdown_confirmed(&wick_only, &params));
}
```

Define `breakdown_bars(count, prior_high, prior_low, breakout_volume)` in the test as a helper that creates strictly completed bars with strictly falling closes. The trigger bar must be the newest bar passed to the helper.

- [ ] **Step 2: Run the levels test and confirm failure**

```bash
cargo test --jobs 2 --test levels breakdown_confirmed_requires_close_below_prior_20_bar_low_on_volume
```

Expected: FAIL with missing `breakdown_confirmed`.

- [ ] **Step 3: Implement the breakdown helper in `levels.rs`**

Add:

```rust
pub const PRIOR_LOW_BARS: usize = 20;
pub const V9_SHORT_FLOOR: f64 = 0.25;

#[must_use]
pub fn prior_low(completed: &[Candle], bars: usize) -> Option<Decimal> {
    let prior = completed.strip_suffix(completed.last()?)?;
    if prior.len() < bars {
        return None;
    }
    prior[prior.len() - bars..]
        .iter()
        .map(|bar| bar.low)
        .min()
}

#[must_use]
pub fn breakdown_confirmed(completed: &[Candle], params: &GateParams) -> bool {
    let Some(trigger) = completed.last() else {
        return false;
    };
    let Some(floor) = prior_low(completed, PRIOR_LOW_BARS) else {
        return false;
    };
    trigger.close < floor && crate::agent::playbook_review::volume_ratio_with(completed, params.volume_bars) >= params.volume_ratio
}
```

Use the existing `completed_bars` helpers as needed; do not invent a parallel bar order.

- [ ] **Step 4: Extend `structure_memos` to emit the reading and the breakout bit**

In `src/agent/loop.rs`, compute the completed 1h range position and breakdown confirmation from the same `hourly` vector already fetched:

```rust
let range = crate::market::indicators::range_position(&hourly)
    .and_then(|r| r.to_f64());
let breakdown = levels::breakdown_confirmed(&hourly, gate);
let mut numbers = HashMap::from([("lower_lows".to_string(), lower as f64)]);
if let Some(range) = range {
    numbers.insert("range_pos_1h".into(), range);
}
numbers.insert("breakdown_confirmed".into(), if breakdown { 1.0 } else { 0.0 });
```

Always emit a `structure-1h` memo, even when the lower-low count is zero. Preserve the existing `lower_lows` veto behaviour and the `unknown` memo for the fetch-failure path. Unknown / failed fetch sets `breakdown_confirmed = 0.0` and omits `range_pos_1h`.

- [ ] **Step 5: Implement `short_location_veto` in `sizing.rs`**

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShortLocationVeto {
    AllowedAboveFloor,
    ConfirmedBreakdown,
    MissingRange,
    ShortAtRangeExtreme,
}

#[must_use]
pub fn short_location_veto(memos: &[WorkerMemo], coin: &str) -> ShortLocationVeto {
    match range_reading(coin, memos) {
        Some(pos) if pos >= crate::agent::levels::V9_SHORT_FLOOR => ShortLocationVeto::AllowedAboveFloor,
        Some(_) => memos.iter().any(|m| m.coin == coin && m.name == "structure-1h" && m.numbers.get("breakdown_confirmed").copied() == Some(1.0))
            .then_some(ShortLocationVeto::ConfirmedBreakdown)
            .unwrap_or(ShortLocationVeto::ShortAtRangeExtreme),
        None => ShortLocationVeto::MissingRange,
    }
}
```

Export the enum and the function from `sizing` only if `execute.rs` cannot call them through its current import pattern; otherwise keep visibility module-local.

- [ ] **Step 6: Wire the gate into new short risk only**

In `src/agent/execute.rs`, inside the `Action::Open | Action::Add` block and after the existing 1h-lower-low long veto, add:

```rust
if intent.side == Some(Side::Short) {
    match sizing::short_location_veto(memos, &coin) {
        sizing::ShortLocationVeto::AllowedAboveFloor
        | sizing::ShortLocationVeto::ConfirmedBreakdown => {}
        sizing::ShortLocationVeto::MissingRange => {
            self.record_code_veto(&coin, "evidence veto: short requires a 1h range reading", decision_id);
            continue;
        }
        sizing::ShortLocationVeto::ShortAtRangeExtreme => {
            let pos = sizing::range_reading(memos, &coin).unwrap_or(0.0);
            self.record_code_veto(&coin, &format!("evidence veto: short at the range extreme ({pos:.2})"), decision_id);
            continue;
        }
    }
}
```

The existing `gate.require_range_reading` check remains as-is; this new rule is the minimum short location gate even when the owner leaves the flag false.

- [ ] **Step 7: Add integration test for the live path**

Add to `tests/loop.rs`, reusing the fake market currently around lines 4590–4860 that scripts 1h and 15m candles:

```rust
#[tokio::test(flavor = "current_thread")]
async fn a_short_under_the_floor_without_confirmed_breakdown_is_vetoed() {
    let harness = Harness::new().with_low_range_1h_candles(...);
    let out = harness.run_decision_with_actions(vec![open_short(100)]).await.unwrap();
    assert!(out
        .journal
        .iter()
        .any(|row| row.kind == "code_veto" && row.text.contains("short at the range extreme")));
    assert!(out.orders.is_empty());
}
```

Use a confirmed-breakdown variant of the same fixture to assert the short is not vetoed for location and proceeds to the normal quorum/cost/margin checks.

- [ ] **Step 8: Run gate tests**

```bash
cargo test --jobs 2 --test levels breakdown_confirmed
cargo test --jobs 2 --test sizing short_location_veto
cargo test --jobs 2 --test loop a_short_under_the_floor_without_confirmed_breakdown_is_vetoed
cargo test --jobs 2 --test gate
```

Expected: the new short is refused below `0.25` unless a confirmed completed-bar breakdown exists, while qualified longs and non-location refusals are unchanged.

- [ ] **Step 9: Commit**

```bash
git add src/agent/levels.rs src/agent/loop.rs src/agent/execute.rs src/agent/sizing.rs tests/levels.rs tests/sizing.rs tests/loop.rs
git commit -m "feat(gate): refuse oversold shorts without confirmed breakdown"
```

---

### Task 6: Owner-gated v13: fail closed on range readings

**Files:**
- Read: `docs/playbook/v12.md` produced by Task 3
- Create: `/tmp/opencode/v13-body.md` (temporary) and `docs/playbook/v13.md` through activation export
- Modify through CLI only: `data/autobees.sqlite`

**Interfaces:**
- Consumes: v12 sync from Task 3, drift check from Task 2, owner pause from Task 1
- Produces: active v13 whose gate block is byte-identical to v12 except `selection.require_range_reading: true`

- [ ] **Step 1: Prepare the v13 body without changing prose**

```bash
mkdir -p /tmp/opencode
python3 - <<'PY'
from pathlib import Path
src = Path("docs/playbook/v12.md").read_text()
old = "selection.require_range_reading: false"
new = "selection.require_range_reading: true"
assert src.count(old) == 1, f"expected exactly one flag, got {src.count(old)}"
Path("/tmp/opencode/v13-body.md").write_text(src.replace(old, new))
PY
cargo run --quiet --bin playbook -- validate /tmp/opencode/v13-body.md
```

Expected: `valid`. If the block format changed since Task 3, stop; do not guess.

- [ ] **Step 2: Owner review gate**

Present to the owner:

```bash
diff -u docs/playbook/v12.md /tmp/opencode/v13-body.md
```

Expected diff: one flag only. The owner must explicitly approve activating v13. If rejected, mark this task skipped and record that the short gate remains the only protection for missing range readings.

- [ ] **Step 3: Store and activate v13**

```bash
cargo run --quiet --bin playbook -- store /tmp/opencode/v13-body.md \
  --reason "owner: require range reading for new risk"
cargo run --quiet --bin playbook -- activate 13 \
  --reason "owner: fail closed on missing range reading"
cargo run --quiet --bin playbook -- drift
```

Expected: `stored v13`, `activated v13`, and `drift` exits 0. If CLI creates a version other than 13, stop and restart the version plan; do not activate blindly.

- [ ] **Step 4: Verify live behavior without opening risk**

```bash
sqlite3 -readonly data/autobees.sqlite "SELECT version, active FROM queen_playbook WHERE active=1;"
sqlite3 -readonly data/autobees.sqlite "SELECT text FROM queen_journal WHERE kind='playbook_change' ORDER BY rowid DESC LIMIT 2;"
```

Expected: active v13. No order, intent, or venue call is required. The engine may resume risk decisions after the owner unpauses it.

- [ ] **Step 5: Commit the tracked export**

```bash
git add docs/playbook/v13.md
git commit -m "playbook: sync tracked v13 fail-closed range reading"
```

---

### Task 7: Final verification sweep and handoff record

**Files:**
- Modify: `docs/DOCKER.md` if and only if it documents playbook operations without the new drift command
- Create: `docs/playbook/recovery-2026-11-17.md`
- Do not modify historical docs under `docs/superpowers/plans/2026-11-17-sense-the-board-first.md` or the user’s uncommitted gate audit/report files

**Interfaces:**
- Consumes: Task 2 `drift`, Task 3 v12 sync, Task 4 universe filter, Task 5 short gate, Task 6 v13 candidate
- Produces: a short recovery log with hashes, command outputs, tests, and the owner’s explicit acceptance or deferral of v13

- [ ] **Step 1: Run the full acceptance set from the worktree**

```bash
git diff --check
cargo fmt --check
cargo test --jobs 2 --test playbook_drift
cargo test --jobs 2 --test binance
cargo test --jobs 2 --test tools
cargo test --jobs 2 --test levels
cargo test --jobs 2 --test sizing
cargo test --jobs 2 --test gate
cargo test --jobs 2 --test loop
cargo test --jobs 2 --lib
```

Expected: zero failures. If `--test loop` exceeds the local resource budget, run targeted tests instead and record exactly which tests were skipped and why.

- [ ] **Step 2: Re-run the live drift proof after any activation**

```bash
cargo run --quiet --bin playbook -- drift
diff -u docs/playbook/v12.md <(sqlite3 -readonly data/autobees.sqlite "SELECT body FROM queen_playbook WHERE version=12;")
```

Expected: `match=true`; if Task 6 activated v13, compare v13 instead.

- [ ] **Step 3: Create the recovery record**

`docs/playbook/recovery-2026-11-17.md` must contain:

```markdown
# 2026-11-17 P0 recovery

- Baseline: commit SHA, active playbook version before sync, DB SHA, tracked v11 SHA.
- Backup: relative backup path.
- Sync result: stored/activated versions and the two SHA pairs.
- Universe filter: ineligible instruments observed and excluded.
- Short gate: exact command producing `short at the range extreme`.
- Tests: command lines and pass/fail counts.
- Owner decisions: v12 activation and v13 activate/defer.
- Open items: stale `metrics:peak_equity:live`, correlation cap, calibration-scaled sizing, and drawdown reset remain separately unapproved.
```

- [ ] **Step 4: Commit the record**

```bash
git add docs/playbook/recovery-2026-11-17.md docs/DOCKER.md
git commit -m "docs(playbook): record 2026-11-17 P0 recovery"
```

- [ ] **Step 5: Final review checklist**

Before hand-off, the reviewer must state:

1. which active body the Queen read before the sync;
2. which active body the Queen reads after the sync;
3. which source actually blocks an oversold short now;
4. which instrument types are excluded from auto-selection;
5. whether v13 was activated or explicitly deferred;
6. what remains unapproved.
