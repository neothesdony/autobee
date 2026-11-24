# Card Coverage Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Put the 1m/5m entry trigger on every recommendation card and make a flat-book hold name every card it decided against.

**Architecture:** The code computes the trigger in the existing structure pass and renders it on the card. `QueenDecision` gains a `reviewed` list; the loop refuses a flat-book, order-free hold once when a card is missing from it, re-asks with the missing coins named, then persists either way.

**Tech Stack:** Rust 2024, Tokio, rusqlite, serde_json, rust_decimal.

**Spec:** `docs/superpowers/specs/2026-11-24-card-coverage-design.md`

## Global Constraints

- Run tests with `cargo test --jobs 2` (the repo's 50% CPU/RAM rule).
- No new dependencies.
- `AGENT_MAX_STEPS=10` and `AGENT_TICK_SECS=300` stay unchanged.
- The gate never refuses an order and never fires on a held book.
- Completed bars only, on the cycle's `now_ms`.
- An unreadable reading is unknown (`?`), never zero and never a pass.

## Review Focus

- A hold with no `reviewed` field at all: the gate must fire once, not loop, and the per-turn spend check must still bind.
- A 1m fetch that fails while 5m succeeds: the card must show `?` on the failed side and keep the other side.
- An unknown action (`Action::Unknown`): not order-free, so no re-ask; the existing partition drops it.
- An `open`/`close` returned with an empty `reviewed`: never gated.
- A parser repair that drops `reviewed`: a compliant turn must not be re-asked because of the repair.

---

### Task 1: Trigger arithmetic

**Files:**
- Modify: `src/agent/tools.rs` (near `indicator_payload`, line 282)
- Test: `tests/tools.rs`

**Interfaces:**
- Produces: `#[derive(Debug, Clone, Copy, PartialEq)] pub struct Trigger { pub up: bool, pub cross_age: Option<usize>, pub atr_pct: Option<f64> }` and `pub fn trigger_from(candles: &[Candle], tf: &str, now_ms: i64) -> Option<Trigger>` in `autobees::agent::tools`.
- Consumes: `market::candles::completed_bars_with`, `market::indicators::{ema_path, cross_age, atr}`, `interval_ms(tf)`.

- [ ] **Step 1: Write the failing tests**

```rust
use autobees::agent::tools::trigger_from;

fn series(interval: &str, closes: &[f64], now_ms: i64) -> Vec<Candle> {
    let bar = match interval {
        "1m" => 60_000,
        "5m" => 300_000,
        _ => 900_000,
    };
    let n = closes.len() as i64;
    closes
        .iter()
        .enumerate()
        .map(|(i, c)| {
            let close = Decimal::from_f64_retain(*c).unwrap();
            Candle {
                open_time: now_ms - (n - i as i64) * bar,
                open: close,
                high: close + Decimal::ONE,
                low: close - Decimal::ONE,
                close,
                volume: Decimal::from(100),
                quote_volume: Decimal::ZERO,
                taker_buy_quote_volume: Decimal::ZERO,
            }
        })
        .collect()
}

#[test]
fn a_cross_in_the_window_is_read_on_completed_bars() {
    let now = 1_800_000_000_000;
    let mut closes: Vec<f64> = (0..20).map(|i| 100.0 - i as f64).collect();
    closes.extend((0..20).map(|i| 80.0 + i as f64));
    let trigger = trigger_from(&series("1m", &closes, now), "1m", now).expect("full series");
    assert!(trigger.up, "ema10 finishes above ema30");
    assert!(trigger.cross_age.is_some(), "the pair crossed inside the window");
    assert!(trigger.atr_pct.is_some_and(|pct| pct > 0.0));
}

#[test]
fn a_short_series_is_unknown() {
    let now = 1_800_000_000_000;
    let candles = series("1m", &[100.0; 20], now);
    assert_eq!(trigger_from(&candles, "1m", now), None);
}

#[test]
fn a_forming_bar_does_not_move_the_reading() {
    let now = 1_800_000_000_000;
    let mut candles = series("1m", &[100.0, 99.0, 98.0, 97.0, 96.0, 95.0, 94.0, 93.0, 92.0, 91.0,
                                      90.0, 89.0, 88.0, 87.0, 86.0, 85.0, 84.0, 83.0, 82.0, 81.0,
                                      80.0, 81.0, 82.0, 83.0, 84.0, 85.0, 86.0, 87.0, 88.0, 89.0,
                                      90.0, 91.0, 92.0, 93.0, 94.0, 95.0, 96.0, 97.0, 98.0, 99.0], now);
    let before = trigger_from(&candles, "1m", now).expect("reading");
    candles.push(Candle {
        open_time: now,
        open: Decimal::ONE,
        high: Decimal::ONE,
        low: Decimal::ONE,
        close: Decimal::ONE,
        volume: Decimal::ONE,
        quote_volume: Decimal::ZERO,
        taker_buy_quote_volume: Decimal::ZERO,
    });
    assert_eq!(trigger_from(&candles, "1m", now), Some(before));
}
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cargo test --jobs 2 --test tools trigger`
Expected: FAIL — `trigger_from` and `Trigger` do not exist.

- [ ] **Step 3: Implement `Trigger` and `trigger_from`**

`trigger_from` builds the completed closes, computes `ema_path(..., 10)` and `ema_path(..., 30)`, sets `up` from the last pair (`fast > slow`), `cross_age` from `cross_age(&fast, &slow)`, and `atr_pct` from `atr(&completed, 14) / last_close * 100` as `f64`. Return `None` when `interval_ms(tf)` is `None`, either EMA path is `None`, or there is no completed close.

- [ ] **Step 4: Run the tests to verify they pass**

Run: `cargo test --jobs 2 --test tools trigger`
Expected: PASS (3 tests).

- [ ] **Step 5: Commit**

```bash
git add src/agent/tools.rs tests/tools.rs
git commit -m "feat(tools): read the 1m/5m trigger from completed bars"
```

---

### Task 2: Card carries the trigger

**Files:**
- Modify: `src/agent/recommend.rs` (`Readings` 56-79, `build_card` 190-230, `compact_line` 346-373, helpers 286-300)
- Test: `tests/recommend.rs`

**Interfaces:**
- Consumes: a `Reading { name: "trigger", coin, numbers: {pair_1m, cross_age_1m, atr_1m_pct, pair_5m, cross_age_5m, atr_5m_pct}, .. }`.
- Produces: `Readings { pair_1m: Option<bool>, cross_age_1m: Option<f64>, atr_1m_pct: Option<f64>, pair_5m: Option<bool>, cross_age_5m: Option<f64>, atr_5m_pct: Option<f64>, .. }`.

- [ ] **Step 1: Write the failing test**

`tests/recommend.rs` already has `memo`, `tape`, `build_cards`, and `render`; use them.

```rust
#[test]
fn the_card_prints_the_trigger_it_was_given() {
    let readings = vec![memo(
        "trigger",
        "BTCUSDT",
        &[
            ("pair_1m", 1.0),
            ("cross_age_1m", 2.0),
            ("atr_1m_pct", 0.11),
            ("pair_5m", 1.0),
            ("cross_age_5m", 7.0),
            ("atr_5m_pct", 0.31),
        ],
    )];
    let card = build_cards(&[tape("BTCUSDT", 55.0, 0.5)], &readings, &[], &[], 0.35).remove(0);
    let line = render(std::slice::from_ref(&card));
    assert!(line.contains("1m up age 2 atr 0.11%"), "{line}");
    assert!(line.contains("5m up age 7 atr 0.31%"), "{line}");
}

#[test]
fn an_unread_trigger_renders_unknown() {
    let readings = vec![memo("trigger", "BTCUSDT", &[("pair_5m", 0.0)])];
    let card = build_cards(&[tape("BTCUSDT", 55.0, 0.5)], &readings, &[], &[], 0.35).remove(0);
    let line = render(std::slice::from_ref(&card));
    assert!(line.contains("1m ? age ? atr ?%"), "{line}");
    assert!(line.contains("5m down age ? atr ?%"), "{line}");
}
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cargo test --jobs 2 --test recommend trigger`
Expected: FAIL — no `pair_1m` field; the line has no trigger segment.

- [ ] **Step 3: Implement the fields and rendering**

Add the six `Option` fields to `Readings` (default `None`). In `build_card`, read each with `number(readings, coin, "trigger", "<key>")`, mapping `pair_*` with `> 0.0`. In `compact_line`, insert before the class summary:

```text
| 1m {} age {} atr {}% | 5m {} age {} atr {}%
```

using `pair_label(Option<bool>) -> &'static str` (`up`/`down`/`?`), `count` for ages, and `hundredths` for ATR.

- [ ] **Step 4: Run the tests to verify they pass**

Run: `cargo test --jobs 2 --test recommend`
Expected: PASS, including the existing card tests.

- [ ] **Step 5: Commit**

```bash
git add src/agent/recommend.rs tests/recommend.rs
git commit -m "feat(cards): carry the 1m/5m trigger on every card"
```

---

### Task 3: Structure pass fills the trigger for every coin

**Files:**
- Modify: `src/agent/loop.rs` (`structure_readings` 543-670)
- Test: `tests/loop.rs`

**Interfaces:**
- Consumes: `tools::trigger_from`.
- Produces: a `Reading` named `trigger` for every coin, pushed before any 1h or 15m `continue`.

- [ ] **Step 1: Write the failing test**

Add a `TriggerMarket` to `tests/loop.rs` that returns a 40-bar falling-then-rising series for every interval, spaced by that interval's bar length, ending one bar before `now`. Follow the `MarketApi` stub pattern of `StructureMarket` (tests/loop.rs:3961). Then:

```rust
#[tokio::test]
async fn the_card_carries_the_trigger_the_structure_pass_read() {
    let captured: Arc<Mutex<Vec<autobees::agent::recommend::RecommendationCard>>> =
        Arc::new(Mutex::new(Vec::new()));
    let queen = QueenLoop::new(
        Arc::new(Memory::in_memory().unwrap()),
        Arc::new(NoopExec),
        Box::new(CaptureCardsMaker { cards: captured.clone() }),
        LoopConfig {
            agent_enabled: true,
            watchlist: vec!["BTCUSDT".into()],
            ..LoopConfig::default()
        },
    )
    .with_market(Arc::new(TriggerMarket));
    let _ = queen.cycle(&StubVenue, Decimal::from(1_000)).await;
    let cards = captured.lock().unwrap();
    let btc = cards.iter().find(|c| c.coin == "BTCUSDT").expect("a card");
    assert_eq!(btc.readings.pair_1m, Some(true), "the fixture finishes rising");
    assert!(btc.readings.cross_age_1m.is_some(), "the fixture crossed");
    assert!(btc.readings.pair_5m.is_some());
}
```

Add a second test that reuses the same loop with `TriggerMarket { fail_1m: true }`,
whose `candles` returns `Err` for `"1m"` and the normal series otherwise:

```rust
#[tokio::test]
async fn an_unreadable_1m_leaves_the_5m_on_the_card() {
    let captured = Arc::new(Mutex::new(Vec::new()));
    // same QueenLoop as above, market = Arc::new(TriggerMarket { fail_1m: true })
    let _ = queen.cycle(&StubVenue, Decimal::from(1_000)).await;
    let cards = captured.lock().unwrap();
    let btc = cards.iter().find(|c| c.coin == "BTCUSDT").expect("a card");
    assert_eq!(btc.readings.pair_1m, None);
    assert!(btc.readings.pair_5m.is_some(), "the readable side stays");
    assert!(btc.readings.cross_age_5m.is_some());
}
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cargo test --jobs 2 --test loop trigger`
Expected: FAIL — `pair_1m` is `None`.

- [ ] **Step 3: Implement the trigger reading**

At the top of the per-coin loop in `structure_readings`, before the 1h fetch, call a new private `async fn trigger_reading(&self, coin: &str, now: i64) -> Reading` on `QueenLoop`. It fetches `("1m", 120)` and `("5m", 120)` with `tokio::join!`, calls `trigger_from` on each, and builds the reading with the six keys; a failed side contributes no keys and a findings string naming it. Push the reading, then continue with the existing 1h/15m work unchanged.

- [ ] **Step 4: Run the tests to verify they pass**

Run: `cargo test --jobs 2 --test loop`
Expected: PASS, including the existing structure tests.

- [ ] **Step 5: Commit**

```bash
git add src/agent/loop.rs tests/loop.rs
git commit -m "feat(loop): sense the 1m/5m trigger for every card"
```

---

### Task 4: `reviewed` on the decision

**Files:**
- Modify: `src/agent/types.rs:69-83`, `src/agent/validate.rs:26-46`, `src/agent/brain.rs:1225-1231`, `tests/e2e_agent.rs:59`
- Test: `tests/validate.rs`, and the existing `#[cfg(test)]` module in `src/agent/brain.rs:1409`

**Interfaces:**
- Produces: `QueenDecision { actions, reviewed: Vec<String>, rationale }`; `hold()` returns an empty `reviewed`; the schema validator and the JSON rebuild preserve it.

- [ ] **Step 1: Write the failing tests**

`tests/validate.rs`:

```rust
#[test]
fn validation_preserves_the_reviewed_list() {
    let value = serde_json::json!({
        "actions": [],
        "reviewed": ["BTCUSDT", "ETHUSDT"],
        "rationale": "board read"
    });
    let (decision, dropped) = autobees::agent::validate::schema_validate_with_drops(value).unwrap();
    assert!(dropped.is_empty());
    assert_eq!(decision.reviewed, ["BTCUSDT", "ETHUSDT"]);
}
```

In the existing `#[cfg(test)]` module in `src/agent/brain.rs`, test the private
rebuild path directly:

```rust
#[test]
fn the_rebuild_keeps_the_reviewed_list() {
    let malformed = r#"{"actions":[],"reviewed":["BTCUSDT"],"rationale":"x""#;
    let rebuilt = rebuild_decision_json(malformed).expect("the fields are all present");
    let decision = parse_candidate(&rebuilt).expect("valid after the rebuild");
    assert_eq!(decision.reviewed, ["BTCUSDT"]);
}
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cargo test --jobs 2 --test validate validation_preserves`
Expected: FAIL — no `reviewed` field.

- [ ] **Step 3: Implement the field and its preservation**

Add `#[serde(default)] pub reviewed: Vec<String>` to `QueenDecision`; set it to `Vec::new()` in `hold()` and in the two literals in `schema_validate_with_drops`; carry `decision.reviewed` into the returned decision. In `rebuild_decision_json`, append `"reviewed":{r}` from `field_value(content, "reviewed")` when present. Add `reviewed: Vec::new()` to `tests/e2e_agent.rs:59`.

- [ ] **Step 4: Run the tests to verify they pass**

Run: `cargo test --jobs 2 --test validate` and
`cargo test --jobs 2 --lib the_rebuild_keeps` and
`cargo test --jobs 2 --test e2e_agent`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add src/agent/types.rs src/agent/validate.rs src/agent/brain.rs tests/e2e_agent.rs tests/validate.rs
git commit -m "feat(agent): let a decision name the cards it read"
```

---

### Task 5: The flat-book coverage gate

**Files:**
- Modify: `src/agent/loop.rs` (trait 49-85, decide block 1064-1082, coverage log 1086-1093), `src/agent/runtime.rs` (`BrainMaker::decide_with` 117-143), `src/agent/types.rs` (`Coverage` 85-113)
- Test: `tests/loop.rs` (plus a unit test for the pure helper in `src/agent/loop.rs`)

**Interfaces:**
- Produces: `async fn decide_with_nudge(&self, ctx, cards, nudge: &str) -> QueenDecision` on `DecisionMaker` (default ignores the nudge); `pub(crate) fn missing_reviewed(reviewed: &[String], card_coins: &[String]) -> Vec<String>`; `pub(crate) fn coverage_nudge(decision: &QueenDecision, card_coins: &[String], flat: bool) -> Option<String>`; `Coverage { cards, coins, reviewed }`.
- The loop builds `let card_coins: Vec<String> = cards.iter().map(|c| c.coin.clone()).collect();` and passes that; the helper does not depend on the card type.

- [ ] **Step 1: Write the failing tests**

Unit test in `src/agent/loop.rs` (decisions built through serde so the test also
covers `Action::Unknown`):

```rust
#[test]
fn a_flat_hold_missing_a_card_gets_a_nudge_naming_it() {
    let cards = vec!["BTCUSDT".to_string(), "ETHUSDT".to_string()];
    let decision: QueenDecision =
        serde_json::from_str(r#"{"actions":[],"reviewed":["BTCUSDT"],"rationale":"x"}"#).unwrap();
    let nudge = coverage_nudge(&decision, &cards, true).expect("a shortfall");
    assert!(nudge.contains("ETHUSDT"));
    assert!(!nudge.contains("BTCUSDT"));
}

#[test]
fn an_order_an_unknown_action_or_a_held_book_is_never_nudged() {
    let cards = vec!["BTCUSDT".to_string(), "ETHUSDT".to_string()];
    let open: QueenDecision = serde_json::from_str(
        r#"{"actions":[{"action":"open","coin":"BTCUSDT"}],"reviewed":[],"rationale":"x"}"#,
    )
    .unwrap();
    assert!(coverage_nudge(&open, &cards, true).is_none());
    let unknown: QueenDecision = serde_json::from_str(
        r#"{"actions":[{"action":"wat","coin":"BTCUSDT"}],"reviewed":[],"rationale":"x"}"#,
    )
    .unwrap();
    assert!(coverage_nudge(&unknown, &cards, true).is_none());
    let hold: QueenDecision =
        serde_json::from_str(r#"{"actions":[],"reviewed":[],"rationale":"x"}"#).unwrap();
    assert!(coverage_nudge(&hold, &cards, false).is_none());
}
```

`tests/loop.rs`, a `NudgeMaker` whose observable state is `Arc` so the test can
read it after the maker moves into the loop:

```rust
struct NudgeMaker {
    decisions: Mutex<VecDeque<QueenDecision>>,
    nudges: Arc<Mutex<Vec<String>>>,
    decided: Arc<AtomicUsize>,
    nudged: Arc<AtomicUsize>,
}

#[async_trait]
impl DecisionMaker for NudgeMaker {
    async fn decide(&self, _ctx: &ToolCtx<'_>) -> QueenDecision {
        self.decided.fetch_add(1, Ordering::Relaxed);
        self.decisions.lock().unwrap().pop_front().expect("queued")
    }

    async fn decide_with(&self, _ctx: &ToolCtx<'_>, _cards: &[RecommendationCard]) -> QueenDecision {
        self.decided.fetch_add(1, Ordering::Relaxed);
        self.decisions.lock().unwrap().pop_front().expect("queued")
    }

    async fn decide_with_nudge(
        &self,
        _ctx: &ToolCtx<'_>,
        _cards: &[RecommendationCard],
        nudge: &str,
    ) -> QueenDecision {
        self.nudged.fetch_add(1, Ordering::Relaxed);
        self.nudges.lock().unwrap().push(nudge.to_string());
        self.decisions.lock().unwrap().pop_front().expect("queued")
    }
}
```

First test:

```rust
#[tokio::test]
async fn a_flat_hold_with_unread_cards_is_asked_once() {
    let nudges = Arc::new(Mutex::new(Vec::new()));
    let decided = Arc::new(AtomicUsize::new(0));
    let nudged = Arc::new(AtomicUsize::new(0));
    let maker = NudgeMaker {
        decisions: Mutex::new(VecDeque::from(vec![
            serde_json::from_str(r#"{"actions":[],"rationale":"x"}"#).unwrap(),
            serde_json::from_str(
                r#"{"actions":[],"reviewed":["BTCUSDT"],"rationale":"x"}"#,
            )
            .unwrap(),
        ])),
        nudges: nudges.clone(),
        decided: decided.clone(),
        nudged: nudged.clone(),
    };
    let queen = QueenLoop::new(
        Arc::new(Memory::in_memory().unwrap()),
        Arc::new(NoopExec),
        Box::new(maker),
        LoopConfig {
            agent_enabled: true,
            watchlist: vec!["BTCUSDT".into()],
            ..LoopConfig::default()
        },
    )
    // The gate needs a board; reuse the structure stub so a card exists.
    .with_market(Arc::new(StructureMarket {
        lower_lows: false,
        reclaim: false,
        breakdown: false,
        fail_15m: false,
    }));
    let _ = queen.cycle(&StubVenue, Decimal::from(1_000)).await;
    assert_eq!(decided.load(Ordering::Relaxed), 1);
    assert_eq!(nudged.load(Ordering::Relaxed), 1);
    let nudges = nudges.lock().unwrap();
    assert!(nudges[0].contains("BTCUSDT"), "{:?}", *nudges);
}
```

The other three use the same harness with different queues/books:

```rust
#[tokio::test]
async fn a_second_shortfall_persists_and_journals_coverage_gap() {
    // queue two holds with no reviewed; assert nudged == 1, decided == 1,
    // and one journal row with tags == "coverage"
}

#[tokio::test]
async fn an_open_with_unread_cards_is_not_asked_again() {
    // queue an open of BTCUSDT with reviewed absent; assert nudged == 0
}

#[tokio::test]
async fn a_held_book_is_not_asked_again() {
    // seed a position with the Position literal from
    // hold_updates_protection_without_ordering (tests/loop.rs:1496)
    // queue a hold with no reviewed; assert nudged == 0
}
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cargo test --jobs 2 --lib coverage_nudge`
Expected: FAIL — `coverage_nudge` does not exist.

- [ ] **Step 3: Implement the nudge, the gate, and the journal**

Add the trait method defaulting to `decide_with`. In `BrainMaker`, factor the system assembly into `fn system_with_cards(&self, ctx, cards, extra: Option<&str>) -> String` and have `decide_with` (extra `None`) and `decide_with_nudge` (extra `Some(nudge)`) call it. Declare `let mut retried_coverage = false;` before the round's decide block; inside it, call `decide_with`, then `coverage_nudge(&decision, &cards, !open_positions)`; if it returns `Some`, call `decide_with_nudge` once and set `retried_coverage = true`. After the block, set `coverage.reviewed = decision.reviewed.clone()` and log `reviewed` and the gap. If `retried_coverage` and the gap is non-empty, append a `hold` journal row with tags `coverage` and text `coverage-gap: unread=<coins>`; the decision proceeds. Add `reviewed: Vec::new()` to every `Coverage { .. }` literal in tests.

- [ ] **Step 4: Run the tests to verify they pass**

Run: `cargo test --jobs 2 --lib coverage_nudge` then `cargo test --jobs 2 --test loop`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add src/agent/loop.rs src/agent/runtime.rs src/agent/types.rs tests/loop.rs
git commit -m "feat(agent): ask once when a flat-book hold leaves a card unread"
```

---

### Task 6: Prompt contract

**Files:**
- Modify: `src/agent/runtime.rs` (SCHEMA 263-274, rule 7 326-329, prompt test 777-785)

**Interfaces:**
- Consumes: the `reviewed` schema from Task 4.
- Produces: a system prompt that names the card trigger and the `reviewed` obligation.

- [ ] **Step 1: Update the failing assertion first**

Change the prompt test to require the new contract:

```rust
assert!(system.contains("\"reviewed\""), "the schema names the reviewed list");
assert!(system.contains("Every card must be accounted for"), "{system}");
assert!(system.contains("the trigger is on the card"), "{system}");
```

- [ ] **Step 2: Run it to verify it fails**

Run: `cargo test --jobs 2 --lib the_system_prompt_demands_board_coverage_for_a_hold`
Expected: FAIL.

- [ ] **Step 3: Edit the prompt**

Add `"reviewed":["BTCUSDT"],` to the SCHEMA object and to the empty-actions example. Replace rule 7 with text that carries these exact clauses: "the trigger is on the card" (the 1m/5m EMA10/30 pair, cross age, ATR14 — do not spend a tool call); "Every card must be accounted for"; return `reviewed` naming every card coin, whether you open it or not; a flat-book hold that omits a card is refused once and asked again.

- [ ] **Step 4: Run it to verify it passes**

Run: `cargo test --jobs 2 --lib the_system_prompt_demands_board_coverage_for_a_hold`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add src/agent/runtime.rs
git commit -m "feat(prompt): require the reviewed list from the card trigger"
```

---

### Task 7: Whole-suite verification

**Files:** none (verification only).

- [ ] **Step 1: Run the full suite**

Run: `cargo test --jobs 2`
Expected: PASS, no new failures.

- [ ] **Step 2: Run the linter**

Run: `cargo clippy --jobs 2 --all-targets`
Expected: no new warnings from the changed files (the repo lints `clippy::all` and `pedantic` at `warn`).

- [ ] **Step 3: Commit any fixes**

```bash
git add -A
git commit -m "chore: address card-coverage review findings"
```

---

## Out of scope

- Playbook v21 `selection`: it still tells the Queen to call `indicators` at 1m/5m. That is an owner-approved playbook version, not this code change; rule 7 takes precedence until then.
- Dashboard surfacing beyond the `coverage-gap` journal row.
- Any change to the volume gate, sizing, stops, or the all-HOLD fast path.
