# System One over LM Studio — Provider Option Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Make `AGENT_PROVIDER=lmstudio` a fourth, first-class perception judge backed by the LM Studio System One endpoint, with its own host, model and timeout.

**Architecture:** `Config` gains four `LMSTUDIO_*` fields parsed in `from_env`. `agent::runtime::init` gains one match arm that builds the existing `HttpJudge` from those fields. No judge, wire, or response code changes — the endpoint already answers the TypeSafe contract.

**Tech Stack:** Rust 2024, `typesafe-sdk` 0.3 (uncompressed bodies, `default-features = false`), `tokio` tests.

**Spec:** `docs/superpowers/specs/2026-11-05-systemone-lmstudio-provider-design.md`

## Global Constraints

- Rust edition 2024, `rust-version = "1.85"`; `[lints.clippy] all + pedantic = warn`, `[lints.rust] unsafe_code = warn`.
- Code default host `http://127.0.0.1:1234`; deployment host `http://192.168.200.123:1234` lives only in `.env` / `.env.example`.
- Default model `laya-beebots-futures`; default timeout `10_000` ms.
- `AGENT_PROVIDER` default stays `laya`. No existing provider's defaults, arm, or behaviour changes.
- `192.168.200.123` must not appear anywhere under `src/`.

## Review Focus

- `AGENT_PROVIDER=lmstudio` with **no** `LMSTUDIO_*` set: must boot on the portable defaults, not panic or yield `None`. → Task 1 test `lmstudio_defaults_are_portable`.
- `LMSTUDIO_TIMEOUT_MS=soon`: boot must fail with a `ConfigError` naming the key. → Task 1 test `a_bad_lmstudio_timeout_is_refused`.
- `LMSTUDIO_TIMEOUT_MS=0`: parses, then `HttpJudge` clamps to 100 ms; every call times out and perception fails closed. Accepted behaviour, documented in the field comment, not rejected. → Task 1 code step.
- A model the box refuses (`jev-style-qwen3.5-2b-decision`): per-call error, `perceive` returns `None`, engine keeps running. No new code; proven by the live test using the configured model and by the spec's probe table.
- Endpoint down at boot: `HttpJudge::new` does no I/O, so construction succeeds and failures stay per-call (fail-closed). → Task 1 test `an_unreachable_host_still_builds_a_judge`.

---

### Task 1: Config block and parsing

**Files:**
- Modify: `src/config.rs` (struct `Config` around lines 155-170; `from_env` initializer around lines 313-323)
- Test: `tests/lmstudio_provider.rs` (create)

**Interfaces:**
- Consumes: nothing new.
- Produces: `Config::{lmstudio_base_url: String, lmstudio_model: String, lmstudio_timeout_ms: u64, lmstudio_api_key: Option<String>}`.

- [ ] **Step 1: Write the failing tests**

`tests/lmstudio_provider.rs`:

```rust
#![allow(unsafe_code)]

use std::env;
use std::sync::Mutex;

use autobees::agent::perception::{HttpJudge, Judge};
use autobees::config::Config;

static ENV: Mutex<()> = Mutex::new(());

fn set(key: &str, value: &str) {
    unsafe { env::set_var(key, value) };
}

fn unset(key: &str) {
    unsafe { env::remove_var(key) };
}

fn clear() {
    for key in [
        "MODE",
        "DRY_RUN",
        "LIVE_ACK",
        "AGENT_LIVE_ACK",
        "AGENT_PROVIDER",
        "LMSTUDIO_BASE_URL",
        "LMSTUDIO_MODEL",
        "LMSTUDIO_TIMEOUT_MS",
        "LMSTUDIO_API_KEY",
    ] {
        unset(key);
    }
}

#[test]
fn lmstudio_defaults_are_portable() {
    let _guard = ENV.lock().unwrap();
    clear();

    let cfg = Config::from_env().unwrap();

    assert_eq!(cfg.lmstudio_base_url, "http://127.0.0.1:1234");
    assert_eq!(cfg.lmstudio_model, "laya-beebots-futures");
    assert_eq!(cfg.lmstudio_timeout_ms, 10_000);
    assert!(cfg.lmstudio_api_key.is_none());
    assert_eq!(cfg.agent_provider, "laya", "the default provider must not move");
}

#[test]
fn lmstudio_reads_its_own_block() {
    let _guard = ENV.lock().unwrap();
    clear();
    set("LMSTUDIO_BASE_URL", "http://192.168.200.123:1234");
    set("LMSTUDIO_MODEL", "laya-beebots-futures");
    set("LMSTUDIO_TIMEOUT_MS", "30000");
    set("LMSTUDIO_API_KEY", "local-key");

    let cfg = Config::from_env().unwrap();

    assert_eq!(cfg.lmstudio_base_url, "http://192.168.200.123:1234");
    assert_eq!(cfg.lmstudio_model, "laya-beebots-futures");
    assert_eq!(cfg.lmstudio_timeout_ms, 30_000);
    assert_eq!(cfg.lmstudio_api_key.as_deref(), Some("local-key"));
}

#[test]
fn a_bad_lmstudio_timeout_is_refused() {
    let _guard = ENV.lock().unwrap();
    clear();
    set("LMSTUDIO_TIMEOUT_MS", "soon");

    let message = Config::from_env().unwrap_err().to_string();

    assert!(message.contains("LMSTUDIO_TIMEOUT_MS"), "{message}");
}

#[test]
fn an_unreachable_host_still_builds_a_judge() {
    // Construction performs no I/O; a dead endpoint is a per-call failure
    // that `perceive` turns into NO JUDGEMENT, never a boot failure.
    let judge = HttpJudge::new("http://127.0.0.1:1", None, "laya-beebots-futures", 1_000).unwrap();
    let as_trait: &dyn Judge = &judge;
    let _ = as_trait;
}
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cargo test --test lmstudio_provider`
Expected: compile error, `no field lmstudio_base_url on type Config` (and the three siblings).

- [ ] **Step 3: Add the fields and their parsing**

In `src/config.rs`, after `pub agent_provider_timeout_ms: u64,` (line 168) add:

```rust
    /// Base URL of an LM Studio server hosting a System One model. The SDK
    /// appends `/v1/systemone`; do not include it here.
    pub lmstudio_base_url: String,
    /// The model the endpoint answers the System One route with. This server
    /// rejects every model but the one it was started with, so the value is
    /// part of the deployment, not a hint.
    pub lmstudio_model: String,
    /// Per-call timeout. A 0 is clamped to 100 ms by the judge, so every call
    /// fails closed; set a real value for a 2-4B local model.
    pub lmstudio_timeout_ms: u64,
    /// Sent as a bearer token. Blank is the SDK's harmless `local` placeholder,
    /// which is what a Local server that checks nothing expects.
    pub lmstudio_api_key: Option<String>,
```

In the `Ok(Self { .. })` initializer, after `agent_provider_timeout_ms: parse_or("AGENT_PROVIDER_TIMEOUT_MS", 2_000)?,` add:

```rust
            lmstudio_base_url: get_or("LMSTUDIO_BASE_URL", "http://127.0.0.1:1234"),
            lmstudio_model: get_or("LMSTUDIO_MODEL", "laya-beebots-futures"),
            lmstudio_timeout_ms: parse_or("LMSTUDIO_TIMEOUT_MS", 10_000)?,
            lmstudio_api_key: get("LMSTUDIO_API_KEY"),
```

- [ ] **Step 4: Run the tests to verify they pass**

Run: `cargo test --test lmstudio_provider`
Expected: 4 passed.

- [ ] **Step 5: Commit**

```bash
git add src/config.rs tests/lmstudio_provider.rs
git commit -m "feat(config): add the lmstudio System One provider block"
```

---

### Task 2: Provider arm, docs, and the live check

**Files:**
- Modify: `src/agent/runtime.rs:351-384` (the `judge` match)
- Modify: `.env.example:29-52` (the perception block) and `AGENT_PROVIDER` comment
- Modify: `.env` (same block, with the deployment host)
- Test: `tests/lmstudio_live.rs` (create)

**Interfaces:**
- Consumes: `Config::lmstudio_base_url`, `lmstudio_model`, `lmstudio_timeout_ms`, `lmstudio_api_key` from Task 1.
- Produces: `AGENT_PROVIDER` accepts `lmstudio` and `systemone-lmstudio`; both build `Arc<dyn Judge>` from `HttpJudge`.

- [ ] **Step 1: Write the failing live test**

`tests/lmstudio_live.rs`:

```rust
//! A live check that the LM Studio System One endpoint answers both question
//! types the judge sends. Ignored by default; it needs the box reachable.
//!
//! ```sh
//! set -a; . ./.env; set +a
//! cargo test --test lmstudio_live -- --ignored
//! ```

use autobees::agent::perception::{HttpJudge, Judge};

#[tokio::test]
#[ignore = "calls the live lmstudio System One endpoint"]
async fn the_endpoint_answers_both_question_types() {
    let base = std::env::var("LMSTUDIO_BASE_URL")
        .unwrap_or_else(|_| "http://127.0.0.1:1234".to_string());
    let model = std::env::var("LMSTUDIO_MODEL")
        .unwrap_or_else(|_| "laya-beebots-futures".to_string());
    let judge = HttpJudge::new(base, None, model, 120_000).expect("judge builds");

    let noul = judge
        .noul(
            "BTC up 3% today on strong ETF inflows.",
            "Is the news in these headlines bullish for BTCUSDT?",
        )
        .await
        .expect("noul answers");
    assert!((0.0..=1.0).contains(&noul.p), "p={}", noul.p);

    let choice = judge
        .choice(
            "BTC up 3% today on strong ETF inflows.",
            "Is there a tradable opportunity right now, or is there no edge?",
            &["opportunity", "no_edge"],
        )
        .await
        .expect("choice answers");
    assert!(
        choice.probabilities.contains_key("opportunity"),
        "{:?}",
        choice.probabilities
    );
    assert!((0.0..=1.0).contains(&choice.confidence));
}
```

- [ ] **Step 2: Run it to verify the code path is currently unproven**

Run: `cargo test --test lmstudio_live -- --ignored`
Expected: this compiles today and PASSES (the judge needs no change). Record the result; the test's job is to keep the endpoint honest, not to drive new code.

- [ ] **Step 3: Add the provider arm**

In `src/agent/runtime.rs`, inside the `judge` match, after the `"typesafe" | "jev" | "jev-server"` arm and before `"other"`, add:

```rust
        "lmstudio" | "systemone-lmstudio" => HttpJudge::new(
            cfg.lmstudio_base_url.clone(),
            cfg.lmstudio_api_key.clone(),
            cfg.lmstudio_model.clone(),
            cfg.lmstudio_timeout_ms,
        )
        .ok()
        .map(|j| Arc::new(j) as Arc<dyn crate::agent::perception::Judge>),
```

- [ ] **Step 4: Document the option**

In `.env.example`, extend the `AGENT_PROVIDER` choice list with:

```
#   lmstudio  LM Studio hosting a System One model at LMSTUDIO_BASE_URL
```

and after the `jev / typesafe` block, before `# other`, add:

```
# lmstudio (System One served by LM Studio; same /v1/systemone wire).
# Only the model the server was started with answers the route; another name
# comes back invalidModelIdentifier and perception fails closed.
# Docker: http://host.docker.internal:1234 would be this machine; a LAN address
# works as-is.
LMSTUDIO_BASE_URL=http://127.0.0.1:1234
LMSTUDIO_MODEL=laya-beebots-futures
# A 2-4B local model needs more than the 2 s a hosted judge gets.
LMSTUDIO_TIMEOUT_MS=10000
# LMSTUDIO_API_KEY=
```

In `.env`, the same four lines (uncommented, so switching is one line) with
`LMSTUDIO_BASE_URL=http://192.168.200.123:1234`.

- [ ] **Step 5: Verify the whole thing**

Run: `cargo test --test lmstudio_provider`
Expected: 4 passed.

Run: `cargo test --test lmstudio_live -- --ignored`
Expected: 1 passed against `192.168.200.123:1234` once `.env` is sourced.

Run: `cargo clippy --all-targets`
Expected: no new warnings.

Run: `cargo build`
Expected: success.

- [ ] **Step 6: Commit**

```bash
git add src/agent/runtime.rs tests/lmstudio_live.rs .env.example .env
git commit -m "feat(agent): select the lmstudio System One judge with AGENT_PROVIDER"
```
