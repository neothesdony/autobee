# Symbol Validation for Read Tools Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Stop the agent from wasting tool calls (and Binance 400s) on invalid symbols such as `BTCUSMA`, `ETH`, `BTCUSD` by normalizing and validating the `coin` argument in the read tools before it reaches Binance, returning an actionable error the model can self-correct from.

**Architecture:** A small new module `src/agent/symbol.rs` owns normalization (trim + uppercase), edit-distance suggestion, and a `resolve_coin` helper used by the four read tools (`market`, `indicators`, `funding`, `open_interest`). `BinanceMarket` gains a short-TTL cache of the instrument list so validation does not add an `exchangeInfo` round-trip per tool call. Validation fails **open**: if the instrument list cannot be fetched, the normalized symbol passes through and Binance's own error surfaces as today. Validation failure returns `ToolErrorCode::BadArgs` with a "did you mean …?" message so the model sees an actionable error instead of an opaque `Internal`.

**Tech Stack:** Rust, tokio, rust_decimal, serde_json — existing workspace deps only; no new crates.

**Spec:** none — derived from incident review of `data/logs/autobees.log.2026-11-17` (see Review Focus). No spec document exists; the investigation findings in the report preceding this plan are the spec.

## Global Constraints

- No new external dependencies; keep `Cargo.toml` unchanged.
- `cargo test --jobs 2` (50% CPU cap, per repo AGENTS.md).
- Binance API: USDⓈ-M `/fapi/v1/exchangeInfo` is the source of truth for valid symbols; rate limiter is shared, so validation must not add a per-call REST hit in steady state.
- Do not change the order/executor path — `validate.rs` already guards it via `symbol_exists`.
- Do not change `News` (coin is a keyword hint, not a venue symbol), `JournalWrite`/`LessonWrite` (free text), or the `universe` tool.
- Follow existing error style: `ToolError::new(ToolErrorCode::BadArgs, msg)`; the model-facing message is the `msg` string.

## Review Focus

1. **Just-listed symbol missing from a cached instrument list** — a symbol valid at Binance but absent from our ≤5 min stale cache would be wrongly rejected. Mitigate: TTL ≤ 5 min, fail-open on fetch error, and the rejection message says the symbol was not found in the cached exchange list (not that it doesn't exist). Add a test showing the verifier is only as fresh as the cache, and document the behavior in the error text.
2. **Case/whitespace variants from the model** (`"btcusdt"`, `" BTCUSDT\n"`) — must normalize, not reject. Test in Task 1.
3. **Prefix suggestions** (`"ETH"` → `ETHUSDT`, distance 4 > any edit threshold) — covered by the prefix rule, not Levenshtein; must be tested separately from the typo case (`"BTCUSMA"` → `BTCUSDT`).
4. **Cache poisoning across tests** — the cache lives inside `BinanceMarket`, which tests never construct with real network; mock markets in tool tests return `Err` from `instruments()` and must exercise the fail-open path, not panic or block.
5. **`1000PEPEUSDT`-style symbols with digits** — normalization and prefix matching must accept `[A-Z0-9]`, not `[A-Z]+` only. Test explicitly.

---

## File Structure

- Create: `src/agent/symbol.rs` — `normalize_symbol`, `levenshtein`, `suggest_symbol`, `resolve_coin` (async, takes `Option<&dyn MarketApi>`), plus unit tests.
- Modify: `src/agent/mod.rs` — declare `pub mod symbol;` (check current contents; add alongside `pub mod tools;`).
- Modify: `src/exchange/binance/public.rs` — add `instruments_cache: tokio::sync::Mutex<Option<(std::time::Instant, Vec<Instrument>)>>` to `BinanceMarket`; `instruments()` consults it (TTL 300 s); `fetch_instruments()` stays the always-fresh path and also refreshes the cache.
- Modify: `src/agent/tools.rs` — replace raw `let coin = str_arg(&args, "coin")?;` with `let coin = crate::agent::symbol::resolve_coin(ctx.market, &str_arg(&args, "coin")?).await?;` in **four** arms: `Market`, `Indicators`, `Funding`, `OpenInterest`.
- Test: unit tests inline in `src/agent/symbol.rs` (`#[cfg(test)] mod tests`) and new tool-level tests in `src/agent/tools.rs` tests module.

---

### Task 1: `symbol` module — normalize, distance, suggest

**Files:**
- Create: `src/agent/symbol.rs`
- Modify: `src/agent/mod.rs` (add `pub mod symbol;`)

**Interfaces:**
- Produces: `pub fn normalize_symbol(raw: &str) -> String` — trims, uppercases, strips internal whitespace.
- Produces: `pub(crate) fn levenshtein(a: &str, b: &str) -> usize`
- Produces: `pub fn suggest_symbol(input: &str, candidates: &[String]) -> Option<String>` — Levenshtein distance ≤ 2 against `input`, OR `candidate.starts_with(input)` when `input.len() >= 3` (covers `ETH`→`ETHUSDT`); ties broken by shorter candidate then alphabetical; returns `None` when nothing matches.

- [ ] **Step 1: Write the failing tests**

```rust
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_trims_and_uppercases() {
        assert_eq!(normalize_symbol("  btcusdt\n"), "BTCUSDT");
        assert_eq!(normalize_symbol("BTCUSMA"), "BTCUSMA");
        assert_eq!(normalize_symbol("1000pepeusdt"), "1000PEPEUSDT");
    }

    #[test]
    fn levenshtein_basics() {
        assert_eq!(levenshtein("BTCUSMA", "BTCUSDT"), 2);
        assert_eq!(levenshtein("ETH", "ETHUSDT"), 4);
        assert_eq!(levenshtein("", ""), 0);
    }

    #[test]
    fn suggests_typo_within_distance_two() {
        let c = vec!["BTCUSDT".to_string(), "ETHUSDT".to_string()];
        assert_eq!(suggest_symbol("BTCUSMA", &c).as_deref(), Some("BTCUSDT"));
        assert_eq!(suggest_symbol("BTCUSD", &c).as_deref(), Some("BTCUSDT"));
    }

    #[test]
    fn suggests_prefix_for_short_inputs() {
        let c = vec!["BTCUSDT".to_string(), "ETHUSDT".to_string()];
        assert_eq!(suggest_symbol("ETH", &c).as_deref(), Some("ETHUSDT"));
        assert_eq!(suggest_symbol("ASTER", &vec!["ASTERUSDT".to_string()]).as_deref(), Some("ASTERUSDT"));
    }

    #[test]
    fn no_suggestion_when_nothing_close() {
        let c = vec!["BTCUSDT".to_string()];
        assert_eq!(suggest_symbol("ZZZZZ", &c), None);
        assert_eq!(suggest_symbol("AB", &c), None); // prefix shorter than 3 chars
    }
}
```

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test --jobs 2 agent::symbol`
Expected: FAIL — module/functions not found.

- [ ] **Step 3: Implement `src/agent/symbol.rs`**

```rust
//! Symbol normalization and "did you mean" suggestion for exchange tools.

pub fn normalize_symbol(raw: &str) -> String {
    raw.split_whitespace().collect::<String>().to_uppercase()
}

pub(crate) fn levenshtein(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.iter().enumerate() {
        let mut cur = vec![i + 1];
        for (j, cb) in b.iter().enumerate() {
            cur.push((prev[j] + 1).min(cur[j] + 1).min(prev[j] + usize::from(ca != cb)));
        }
        prev = cur;
    }
    prev[b.len()]
}

pub fn suggest_symbol(input: &str, candidates: &[String]) -> Option<String> {
    let mut best: Option<(&String, usize)> = None;
    for c in candidates {
        let dist = levenshtein(input, c);
        let prefix = input.len() >= 3 && c.starts_with(input);
        let score = if prefix { 0 } else { dist };
        if (prefix || dist <= 2) && best.map_or(true, |(b, s)| score < s || (score == s && c.len() < b.len())) {
            best = Some((c, score));
        }
    }
    best.map(|(c, _)| c.clone())
}
```

- [ ] **Step 4: Run tests to verify they pass**

Run: `cargo test --jobs 2 agent::symbol`
Expected: 5 passed.

- [ ] **Step 5: Commit**

```bash
git add src/agent/symbol.rs src/agent/mod.rs
git commit -m "feat(tools): add symbol normalization and suggestion helper"
```

---

### Task 2: Short-TTL instruments cache in `BinanceMarket`

**Files:**
- Modify: `src/exchange/binance/public.rs:25-48` (struct + constructors), `:98-101` (`fetch_instruments`), and the `MarketApi::instruments()` impl at `:136-138`

**Interfaces:**
- Consumes: existing `fetch_instruments(&self) -> Result<Vec<Instrument>, ExchangeError>` (always-fresh path, e.g. startup in `main.rs`).
- Produces: `MarketApi::instruments()` now serves a ≤300 s cached snapshot; on fetch error with an expired/absent cache, returns the error (callers already handle `Err`).

- [ ] **Step 1: Add the cache field and TTL constant**

In `pub struct BinanceMarket`, add:

```rust
    /// exchangeInfo is ~1 MB; tool-layer symbol validation needs the list on
    /// every call, so serve it from a short-lived cache instead.
    instruments_cache: tokio::sync::Mutex<Option<std::time::Instant>>,
    // cache payload stored alongside in a tuple:
```

Implementation note: store `Option<(std::time::Instant, Vec<Instrument>)>` in one `tokio::sync::Mutex`. Initialize to `None` in both `new` and `with_limiter`. TTL constant: `const INSTRUMENTS_TTL: Duration = Duration::from_secs(300);`

- [ ] **Step 2: Route both `fetch_instruments` and `MarketApi::instruments` through the cache**

`MarketApi::instruments()` becomes: check cache; if fresh, clone and return; else fetch, store, return. `fetch_instruments()` stays the raw always-fresh fetch (used by `main.rs` at startup) but also refreshes the cache on success. Keep cloning cheap enough (Vec<Instrument> of ~1k small structs, fine at this call rate).

- [ ] **Step 3: Build and run existing tests**

Run: `cargo test --jobs 2 --test binance`
Expected: PASS (existing `parse_open_interest` etc. unaffected; no network in tests).

- [ ] **Step 4: Commit**

```bash
git add src/exchange/binance/public.rs
git commit -m "perf(binance): cache exchangeInfo instruments for 5 minutes"
```

---

### Task 3: `resolve_coin` + wire the four read tools

**Files:**
- Modify: `src/agent/symbol.rs` (add `resolve_coin`)
- Modify: `src/agent/tools.rs` (four call sites: `Market` ~line 489, `Indicators` ~line 606, `Funding` ~line 508, `OpenInterest` ~line 522)

**Interfaces:**
- Produces: `pub async fn resolve_coin(market: Option<&dyn crate::exchange::types::MarketApi>, raw: &str) -> Result<String, crate::agent::tools::ToolError>`
  Behavior:
  1. `let coin = normalize_symbol(raw);` — empty → `BadArgs("coin must not be empty")`.
  2. If `market` is `None`, return `Ok(coin)` (mock-less contexts unchanged).
  3. `match market.instruments().await`:
     - `Ok(list)`: if any `i.symbol == coin` → `Ok(coin)`; else `BadArgs(format!("unknown symbol \"{coin}\"{}", suggestion))` where `suggestion` is `; did you mean \"{s}\"?` when `suggest_symbol` returns `Some(s)`, else `; call the universe tool to list valid symbols`.
     - `Err(_)`: log `tracing::warn!(%coin, "instrument list unavailable; passing symbol through unvalidated")` and return `Ok(coin)` (fail-open, preserves today's behavior when exchangeInfo is down).

- [ ] **Step 1: Write failing tool-level tests in `src/agent/tools.rs` `mod tests`**

Extend the existing test `MarketApi` mock so `instruments()` returns
`Ok(vec![instrument("BTCUSDT"), instrument("ETHUSDT"), instrument("1000PEPEUSDT")])` (add an `instrument` helper mirroring `tests/loop.rs`). Tests:

```rust
#[tokio::test]
async fn funding_normalizes_case_and_whitespace() {
    // args {"coin": " ethusdt "} → mock funding sees "ETHUSDT"; assert Ok
}
#[tokio::test]
async fn funding_unknown_symbol_suggests_closest() {
    // {"coin": "BTCUSMA"} → Err(BadArgs), message contains "BTCUSDT"
}
#[tokio::test]
async fn open_interest_prefix_suggestion() {
    // {"coin": "ETH"} → Err(BadArgs), message contains "ETHUSDT"
}
#[tokio::test]
async fn instruments_unavailable_fails_open() {
    // mock instruments() = Err(..); {"coin": "WHATEVERUSDT"} → reaches funding() (assert via mock flag/Ok path)
}
#[tokio::test]
async fn market_tool_rejects_unknown_before_candles() {
    // mock records whether candles() was called; assert it was NOT called and Err(BadArgs) returned
}
```

(Use the existing test harness pattern in `src/agent/tools.rs` tests — see `MockMarket`-style mocks already present; match their idiom rather than introducing a new style.)

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test --jobs 2 agent::tools`
Expected: new tests FAIL (no `resolve_coin` yet / validation absent).

- [ ] **Step 3: Implement `resolve_coin` in `src/agent/symbol.rs` and swap the four call sites**

Each site changes from
`let coin = str_arg(&args, "coin")?;`
to
`let coin = crate::agent::symbol::resolve_coin(ctx.market, &str_arg(&args, "coin")?).await?;`

`ToolCtx` already holds `market: Option<&'a dyn MarketApi>`, so no signature changes elsewhere.

- [ ] **Step 4: Run the full tools test suite**

Run: `cargo test --jobs 2 agent::tools`
Expected: PASS. Then `cargo test --jobs 2` for the whole workspace.
Expected: PASS (existing tests use mocks returning `Err`/empty instruments — they exercise the fail-open path; if any existing test asserts on an exact error string containing `"exchange error"` for a bogus symbol, update it to expect `BadArgs` and note the change in the commit message).

- [ ] **Step 5: Commit**

```bash
git add src/agent/symbol.rs src/agent/tools.rs
git commit -m "fix(tools): validate coin symbols against venue list before hitting Binance

read tools (market/indicators/funding/open_interest) now normalize the
coin arg and reject unknown symbols with a suggestion instead of passing
them to the venue and surfacing a raw 400/-1121 as Internal."
```

---

### Task 4: Verify end-to-end and check logs

**Files:** none (verification only)

- [ ] **Step 1: Build**

Run: `cargo build --jobs 2`
Expected: clean build, no new warnings.

- [ ] **Step 2: Full test suite**

Run: `cargo test --jobs 2`
Expected: all green (compare failure count to baseline `main` if anything is red — do not fix unrelated failures here).

- [ ] **Step 3: Live smoke (optional, requires network + running instance)**

Restart the agent per the usual deploy path, then watch `data/logs/autobees.log.<date>` for `tool failed` lines with `Invalid symbol` over the next cycles. Expected: zero occurrences; any model typo now logs `BadArgs ... did you mean` instead of `exchange error ... 400`.

- [ ] **Step 4: Commit any doc touch-ups**

If `AGENTS.md` or `docs/` documents tool behavior, add one line describing the validation. Otherwise skip.
