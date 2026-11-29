# Recommendation cards — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Make the code + Laya layer hand the Queen one accurate, per-coin recommendation — the canonical readings, the votes with the numbers behind them, the setup class's live record, and the trade geometry — and let the Queen choose, with no new entry veto.

**Architecture:** Three layers, each with one job. **Code** computes the readings once, on one window per fact, and builds a `RecommendationCard` per sensed coin. **Laya** (local, so one call per coin is cheap) answers a `choice` over `LONG / SHORT / HOLD` per coin, with the coin's state as input; its answer becomes the card's recommendation and conviction. **The Queen** receives the cards plus the raw memos and chooses what to trade — or whether to trade at all; she may hold against a card or commission a worker to challenge it. The only post-choice refusals are order-integrity checks (schema, venue, margin, leverage, stop side, no flip, correlation, guard) plus one absolute cost floor; the adaptive cost warning (base 0.35R, ATR-scaled) becomes `cost_warn`. Nothing in this plan refuses a trade for being a bad idea.

**Tech Stack:** Rust 2024, tokio, `rust_decimal`, `rusqlite`, the existing `Judge`/`QueenLoop` harness (`tests/loop.rs`, `tests/gate.rs`, `tests/cards.rs`).

**Spec:** `docs/adr/0007-perception-reads-structured-state.md` and `docs/adr/0008-judge-labels-are-closed-and-described.md` for the judge contract; `docs/ANALYSIS-2026-11-18-gate-a-b-short-geometry-stops.md` for the cost/ATR method; the two live fills in `data/fills/20261118.jsonl` for the regression shapes. The measurement record lives in `docs/ANALYSIS-2026-11-18-long-entry-reclaim.md` (created by Task 7).

## Global Constraints

- Test runs use `cargo test --jobs 2`; the workspace allows 50% CPU/RAM (`AGENTS.md`).
- Every task ends with `cargo clippy --all-targets -- -D warnings` and `cargo fmt --check` clean.
- A reading that cannot be computed stays `None`/`Unreadable`; it is never a zero and never permission to trade.
- **No entry veto is added.** The card is advisory. The Queen may open a coin whose card says `HOLD`; only the order-integrity layer can refuse it.
- **A card places no order.** `LONG`/`SHORT` on a card is advice; only a Queen action reaches execution. She may accept it, return `hold`/empty actions against it, or spawn a worker to check it. A cycle whose cards say `LONG` and whose Queen holds must produce zero orders.
- The `RECOMMENDATION` block replaces the current `EVIDENCE` tally (the tally moves inside the cards); it does not add a second opinion layer.
- Laya's vocabulary is exactly `LONG`, `SHORT`, `HOLD`, described. An out-of-vocabulary label is no judgement (`None`), per ADR 0008.
- The physical/cost layer stays, with the cost ratio demoted: hard refusal only when the stop is closer than one round trip; the adaptive cost_warn (base 0.35R, ATR-scaled: 0.35R–0.525R band) becomes the card warning.
- Conventional commits (`feat(agent): ...`, `feat(judge): ...`, `fix(range): ...`).

## Why this, and not another gate

Two live stops, both −1.12R, both lost on the **information** the Queen received, not on a missing veto:

| | XRPUSDT 07:22 UTC | SOLUSDT 09:53 UTC |
|---|---|---|
| fill / stop | short 0.99080 / 0.99500 | long 75.07 / 74.50 |
| code readings | 15m RSI 73.8, 1h RSI 77.9, volume 2.94×, reclaim 0 | 15m RSI 57.5, 1h RSI 68.5, volume 0.99×, reclaim 0, hl 1 |
| what the recommendation said | “price structure agrees with a short” (from `setup=-1` on 1h RSI) | “price structure: lower half of the range → bullish setup” (range 0.399 from 200 bars) |
| what the gate’s own reading said | 1h range 0.883, 15m volume 2.94× on a breakout | 1h range 0.830, reclaim not confirmed, 1h highs falling |
| outcome | stopped in 31 min, −$4.74 | stopped in 41 min, −$4.24 |

A card carrying both columns would have shown the Queen a 1/2 vote, a rejected reclaim, and a top-of-range bounce before she chose. That is the fix: the recommendation must agree with the tape and carry the numbers.

**Measured context the card must carry (not a promise of profit):** over 6 perps, 2023-11-01 → 2026-11-18, 641k 15m bars, next-open entry, 12bp round trip — `reclaim=1` nets +0.054% at 24h vs −0.016% for `reclaim=0`; top-of-range long nets +0.161% at 24h; `setup` variants all net negative; the live book is 5W/13L, −0.29R/trade. The card states the class record; it does not claim an edge.

## Review Focus

- A coin whose **15m feed is missing or short**: the card says `reclaim: unknown`, the recommendation says `HOLD` or is absent, and the Queen can still choose — no crash, no invented confirmation.
- A coin with **no closed trades** in its class: the card says `no closed <class> trades`, not a zero win rate.
- A **`HOLD` card and a Queen who disagrees**: the order must still reach the venue if the order-integrity checks pass.
- A **`LONG`/`SHORT` card and a Queen who holds, or who opposes it**: zero orders. The card is advice; the Queen's action is the only action.
- A **Queen who commissions a worker** to challenge a card before deciding: the worker's memo reaches the prompt, and a following `hold` still places nothing.
- **Paper vs live**: the class stats must come from the same mode as the trade being decided; never pool the two silently.
- A **cheap stop** (cost ratio 0.8): allowed, with `cost 0.80R` on the card; only a stop inside one round trip is refused.
- **Laya returns something else** (`KEEP`, `Long`, `no_edge`): no judgement, card carries the code votes only, the Queen decides.
- **The prompt budget**: one card per sensed coin, capped by `AGENT_PERCEPTION_COINS` (default 6); `HOLD` is one compact line, `LONG`/`SHORT` is two; do not truncate a card mid-line.

---

## File Structure

| File | Responsibility |
|---|---|
| `src/market/indicators.rs` | `RANGE_POSITION_BARS = 50`; `COST_RATIO_FLOOR` lives in `agent/risk.rs` |
| `src/agent/playbook_review.rs` | `TapeRow` gains `rsi_15m`, `atr_15m_pct`, `volume_ratio_bars`; `build_tape` uses the one window |
| `src/agent/tools.rs` | both tool payloads slice the 1h range to 50 and report the width |
| `src/agent/scan.rs` | same window for the board scan |
| `src/agent/metrics.rs` | `ClassStat` (the book's per-class record) |
| `src/agent/memory.rs` | `class_stats(mode)` query over `queen_trades` |
| `src/agent/recommend.rs` | **new**: `RecommendationCard`, `Recommendation`, `build_cards`, `render` |
| `src/agent/labels.rs` | `RecommendationLabel::{Long, Short, Hold}`, described options, the new question |
| `src/agent/perception.rs` | `perceive_coin` returning `recommend::Recommendation`, `is_hold` |
| `src/agent/perception_state.rs` | `for_coin` view for the per-coin judge call |
| `src/agent/loop.rs` | per-coin recommendation, fast path on all-HOLD, cards to the Queen |
| `src/agent/execute.rs` | remove the post-choice evidence vetoes; keep venue, correlation, and the integrity checks |
| `src/agent/runtime.rs` | `BrainMaker::decide_with(..., cards)` renders `RECOMMENDATION` |
| `src/agent/validate.rs` | cost refusal only past the one-round-trip floor |
| `src/bin/export_perception.rs` | the question and probes follow the new labels |
| `tests/recommend.rs` | **new**: card and renderer tests |
| `tests/loop.rs` | prompt, no-veto, and fast-path tests |
| `docs/adr/0009-judge-recommends-queen-chooses.md` | the decision record |
| `docs/ANALYSIS-2026-11-18-long-entry-reclaim.md` | the measurements the card carries |

---

### Task 1: One reading, one window

**Files:**
- Modify: `src/market/indicators.rs:200`
- Modify: `src/agent/playbook_review.rs:279-290` and `:356-410`
- Modify: `src/agent/tools.rs:392`, `:428`, `:490-575`, `:604`
- Modify: `src/agent/loop.rs:553`
- Modify: `src/agent/scan.rs:82`
- Test: `src/agent/tools.rs` test module; `tests/playbook_review.rs`

**Interfaces:**
- Produces: `market::indicators::RANGE_POSITION_BARS: usize = 50`; `TapeRow { rsi_15m: Option<f64>, atr_15m_pct: Option<f64>, volume_ratio_bars: usize, .. }`; `indicator_payload(...)["range_position_bars"]`; `market_payload(...)["stats"]["range_position_bars"]`.

- [x] **Step 1: Write the failing tests**

In `src/agent/tools.rs` tests:

```rust
#[test]
fn every_range_reading_uses_the_gate_window() {
    let candles = walk(200, 0.006, 3);
    let ind = indicator_payload(&candles, Some(&candles), None, "1h");
    let mkt = market_payload("BTCUSDT", "1h", 20, &candles, 10_000_000, &GateParams::default());
    let expected = crate::market::indicators::range_position(&candles[150..]).expect("a range");
    assert_eq!(ind["range_position"], json!(expected.to_string()));
    assert_eq!(ind["range_position_bars"], json!(50));
    assert_eq!(mkt["stats"]["range_pos"], json!(expected.to_f64().expect("finite")));
    assert_eq!(mkt["stats"]["range_position_bars"], json!(50));
    assert_eq!(mkt["bars"].as_array().map(Vec::len), Some(20));
}
```

In `tests/playbook_review.rs`, add a tape test asserting `rows[0].rsi_15m.is_some()`, `rows[0].atr_15m_pct.is_some()`, and `rows[0].volume_ratio_bars == 10`.

- [x] **Step 2: Run them to verify they fail**

Run: `cargo test --jobs 2 --lib every_range_reading_uses_the_gate_window` → FAIL (no width field, 200-bar value).
Run: `cargo test --jobs 2 --test playbook_review` → FAIL to compile (the new fields do not exist).

- [x] **Step 3: Implement**

Add `RANGE_POSITION_BARS` to `indicators.rs`; slice `indicator_payload` and `market_payload`'s `range_pos` to it; fetch `n.max(RANGE_POSITION_BARS)` 1h bars in `ToolName::Market` and keep the displayed `bars` at `n`; insert `range_position_bars` in both payloads; use the constant in `loop.rs`, `scan.rs`, `playbook_review.rs`.

In `TapeRow`, add `rsi_15m`, `atr_15m_pct`, `volume_ratio_bars`. In `build_tape`, compute `rsi_15m` from the 15m closes (`market::indicators::rsi(&closes_15m, 14)`), `atr_15m_pct` from the completed 15m candles (`atr / last_close * 100`), and set `volume_ratio_bars = 10` (the baseline `volume_ratio` already uses). Update the `TapeRow` literal at `tests/playbook_review.rs:356` with the three new fields.

- [x] **Step 4: Run the tests**

Run: `cargo test --jobs 2 --lib every_range_reading_uses_the_gate_window` → PASS.
Run: `cargo test --jobs 2 --test playbook_review --test tools --test levels --test scan --test channels` → PASS.

- [x] **Step 5: Commit**

```bash
git add src/market/indicators.rs src/agent/playbook_review.rs src/agent/tools.rs src/agent/loop.rs src/agent/scan.rs tests/playbook_review.rs
git commit -m "fix(range): one 50-bar window for every 1h range reading"
```

---

### Task 2: The book's record per setup class

**Files:**
- Modify: `src/agent/metrics.rs` (type)
- Modify: `src/agent/memory.rs:1527` (query beside `record_trade`)
- Test: `tests/memory.rs`

**Interfaces:**
- Produces: `metrics::ClassStat { edge_class: String, n: u32, wins: u32, avg_r: Option<f64>, net: Decimal }`; `Memory::class_stats(&self) -> rusqlite::Result<Vec<ClassStat>>` for the memory's own `mode`.

- [x] **Step 1: Write the failing test**

In `tests/memory.rs`:

```rust
#[test]
fn class_stats_summarise_the_books_own_mode() {
    let memory = Memory::in_memory().unwrap();
    memory.record_trade("SOLUSDT", "trend", Decimal::from(-4), Some(Decimal::from(-1))).unwrap();
    memory.record_trade("BTCUSDT", "trend", Decimal::from(9), Some(Decimal::from(2))).unwrap();
    memory.record_trade("XRPUSDT", "news", Decimal::from(-5), Some(Decimal::from(-1))).unwrap();
    let stats = memory.class_stats().unwrap();
    let trend = stats.iter().find(|s| s.edge_class == "trend").expect("trend row");
    assert_eq!((trend.n, trend.wins), (2, 1));
    assert!((trend.avg_r.unwrap() - 0.5).abs() < 1e-9);
    assert_eq!(trend.net, Decimal::from(5));
    let news = stats.iter().find(|s| s.edge_class == "news").expect("news row");
    assert_eq!((news.n, news.wins), (1, 0));
}

#[test]
fn class_stats_do_not_pool_paper_and_live() {
    let paper = Memory::in_memory_with_mode("paper").unwrap();
    let live = Memory::in_memory_with_mode("live").unwrap();
    paper.record_trade("SOLUSDT", "trend", Decimal::from(-4), Some(Decimal::from(-1))).unwrap();
    live.record_trade("BTCUSDT", "trend", Decimal::from(9), Some(Decimal::from(2))).unwrap();
    assert_eq!(paper.class_stats().unwrap()[0].net, Decimal::from(-4));
    assert_eq!(live.class_stats().unwrap()[0].net, Decimal::from(9));
}
```

- [x] **Step 2: Run it to verify it fails**

Run: `cargo test --jobs 2 --test memory class_stats_` → FAIL to compile.

- [x] **Step 3: Implement**

`class_stats` runs one grouped query over `queen_trades` filtered by `self.mode` and `coin <> 'wallet'`, returning `COUNT(*)`, the win count, `AVG(r_multiple)`, and `SUM(pnl)`; `avg_r` is `None` when every row is null. Sort by `edge_class`.

- [x] **Step 4: Run it**

Run: `cargo test --jobs 2 --test memory` → PASS.

- [x] **Step 5: Commit**

```bash
git add src/agent/metrics.rs src/agent/memory.rs tests/memory.rs
git commit -m "feat(memory): summarise the book by setup class"
```

---

### Task 3: The recommendation card

**Files:**
- Create: `src/agent/recommend.rs`
- Modify: `src/agent/mod.rs` (module registration)
- Test: `tests/recommend.rs`

**Interfaces:**
- Consumes: `TapeRow`, `[WorkerMemo]`, `[ClassStat]`, `sizing::evidence_report`, the `structure-15m`/`structure-1h` memo numbers.
- Produces: `Recommendation { coin: String, side: Option<Side>, conviction: f64, label: String, answer_confidence: f64, confidence: f64, flags: Vec<String> }` (Task 4 fills it from Laya; empty `&[]` means “code only”); `RecommendationCard`; `build_cards(tape: &[TapeRow], memos: &[WorkerMemo], stats: &[ClassStat], recs: &[Recommendation], cost_warn: f64) -> Vec<RecommendationCard>`; `render(cards: &[RecommendationCard]) -> String`.

- [x] **Step 1: Write the failing tests**

In `tests/recommend.rs`, add the fixture helper and the four tests:

```rust
fn tape(coin: &str, rsi_1h: f64, range: f64) -> TapeRow {
    TapeRow {
        coin: coin.into(), last: 75.0,
        rsi_1h: Some(rsi_1h), vs_ema_1h_pct: Some(0.3), slope_1h_pct: Some(0.1),
        range_1h: Some(range), vs_ema_15m_pct: Some(0.1),
        higher_lows_15m: 1, volume_ratio_15m: 0.99, volume_ratio_bars: 10,
        rsi_15m: Some(57.5), atr_15m_pct: Some(0.45), funding: Some(-0.0001),
    }
}
fn stat(class: &str, n: u32, wins: u32, avg_r: f64) -> ClassStat {
    ClassStat { edge_class: class.into(), n, wins, avg_r: Some(avg_r), net: Decimal::ZERO }
}
fn rec(coin: &str, side: Option<Side>, conviction: f64) -> Recommendation {
    Recommendation { coin: coin.into(), side, conviction, label: "x".into(),
                     answer_confidence: conviction, confidence: conviction, flags: vec![] }
}
fn sol_card() -> RecommendationCard {
    // memos: price-structure setup=1, flow +1 (3 mentions),
    // structure-15m reclaim=0 vol 0.99 hl 1, structure-1h range 0.8296
    build_cards(&[tape("SOLUSDT", 68.5, 0.8296)], &sol_memos(), &[stat("trend", 12, 4, -0.40)],
                &[rec("SOLUSDT", None, 0.51)]).remove(0)
}
fn xrp_card() -> RecommendationCard {
    // memos: price-structure setup=-1, flow -1 (17 mentions),
    // structure-1h range 0.8831, 15m volume 2.94
    build_cards(&[tape("XRPUSDT", 77.9, 0.8831)], &xrp_memos(), &[stat("news", 2, 1, -0.08)],
                &[rec("XRPUSDT", Some(Side::Short), 0.72)]).remove(0)
}

#[test]
fn the_sol_card_exposes_the_unsupported_setup_vote_and_the_rejected_reclaim() {
    let card = sol_card();
    assert_eq!(card.side, None);
    assert_eq!(card.votes.long, vec!["flow", "price-structure"]);
    assert_eq!(card.readings.setup_code, Some(0.0));
    assert_eq!(card.readings.setup_worker, Some(1.0));
    assert!(card.reasons.iter().any(|r| r.contains("worker setup +1 not supported by the code")), "{:?}", card.reasons);
    assert!(card.reasons.iter().any(|r| r.contains("reclaim not confirmed")), "{:?}", card.reasons);
    let line = render(std::slice::from_ref(&card));
    assert!(line.contains("range 0.83"), "{line}");
    assert!(line.contains("reclaim 0"), "{line}");
    assert!(line.contains("setup w1/c0"), "{line}");
}

#[test]
fn the_xrp_card_names_the_overbought_short_and_the_breakout() {
    let card = xrp_card();
    assert_eq!(card.side, Some(Side::Short));
    assert_eq!(card.votes.short, vec!["flow", "price-structure"]);
    assert_eq!(card.readings.setup_code, Some(-1.0));
    assert!(card.reasons.iter().any(|r| r.contains("1h RSI 77.9")), "{:?}", card.reasons);
    let line = render(std::slice::from_ref(&card));
    assert!(line.contains("range 0.88"), "{line}");
    assert!(line.contains("vol 2.94"), "{line}");
}

#[test]
fn a_missing_15m_reading_is_unknown_not_confirmed() {
    let card = card_without_15m();
    assert_eq!(card.readings.reclaim, None);
    assert!(!card.reasons.iter().any(|r| r.contains("reclaim not confirmed")), "{:?}", card.reasons);
    assert!(render(std::slice::from_ref(&card)).contains("reclaim ?"));
}

#[test]
fn an_unseen_class_is_named_not_zeroed() {
    let card = card_with_no_class_stats();
    assert!(card.class_stats.is_empty());
    let line = render(std::slice::from_ref(&card));
    assert!(line.contains("no closed"), "{line}");
}

#[test]
fn a_hold_card_is_one_line_and_a_side_card_is_two() {
    let hold = card_with_no_class_stats(); // side: None
    assert_eq!(render(std::slice::from_ref(&hold)).lines().count(), 1);
    let side = card_with_side(Side::Long); // side: Some(Long)
    assert_eq!(render(std::slice::from_ref(&side)).lines().count(), 2);
}
```

- [x] **Step 2: Run them to verify they fail**

Run: `cargo test --jobs 2 --test recommend` → FAIL to compile.

- [x] **Step 3: Implement**

`RecommendationCard` carries: `coin`; `side: Option<Side>` and `conviction: f64` (from `recs`, `None` when absent); `votes` (long/short names + `Verdict`); `readings` (last, rsi_1h, range_pos_1h, slope_1h_pct, lower_lows_1h, breakdown_1h, rsi_15m, reclaim, higher_lows_15m, volume_ratio_15m + its baseline, atr_15m_pct, funding, `setup_code`, `setup_worker`); `flow` (sentiment, mentions); `class_stats`; `cost_ratio: Option<f64>`; `reasons: Vec<String>`.

`setup_code` is computed here from the canonical readings: `+1` when `rsi_1h <= 30 || range_pos_1h <= 0.20`, `-1` when `rsi_1h >= 70 || range_pos_1h >= 0.90`, else `0`. It is **display only** in this plan; `evidence_report` still counts the worker's `setup` vote, and the card flags a disagreement instead of silently rewriting the quorum.

`build_cards` joins one `TapeRow` to the memos for that coin and one `Recommendation` by coin, takes the votes from `sizing::evidence_report`, takes `reclaim`/`volume_ratio` from the `structure-15m` memo and `lower_lows`/`breakdown_confirmed` from `structure-1h`, and appends one reason per material reading: `"reclaim not confirmed (hl=1, vol=0.99)"`, `"worker setup +1 not supported by the code (rsi 68.5, range 0.83)"`, `"1h RSI 77.9"` when the code setup is short, `"cost 0.80R of the stop"` when `cost_ratio > cost_warn`, `"no closed <class> trades"` when the class has `n=0`. Do not add a reason for a reading that agrees.

`render` writes a full two-line card for `LONG`/`SHORT` and one compact line for `HOLD`, so the whole board fits. A `HOLD` line carries the side, conviction, votes, the two key readings, the class summary and the cost; a side card adds a `why:` line with its reasons (or `why: all readings agree on this side` when there are none).

```
- BTCUSDT | Laya LONG 0.64 | votes long=[flow, price-structure] 2/2 short=[] | 1h rsi 71.2 range 0.62/50 slope +0.2 lower_lows 0 | 15m rsi 74.1 hl 2 vol 1.70/10 reclaim 1 setup w1/c1 atr 0.44% | flow +1/3 | trend n=12 w=4 avgR -0.40 net -11.68 | cost 0.21R
  why: reclaim 1 (hl 2, vol 1.70); 1h range 0.62
- SOLUSDT | Laya HOLD 0.51 | votes long=[flow, price-structure] 2/2 short=[] | 1h rsi 68.5 range 0.83/50 slope +0.1 lower_lows 0 | 15m rsi 57.5 hl 1 vol 0.99/10 reclaim 0 setup w1/c0 atr 0.45% | trend n=12 w=4 avgR -0.40 | cost 0.17R
```

- [x] **Step 4: Run the tests**

Run: `cargo test --jobs 2 --test recommend` → PASS.

- [x] **Step 5: Commit**

```bash
git add src/agent/recommend.rs src/agent/mod.rs tests/recommend.rs
git commit -m "feat(agent): build a recommendation card per coin"
```

---

### Task 4: Laya recommends a side per coin

**Files:**
- Modify: `src/agent/labels.rs:9-71`, `:103`
- Modify: `src/agent/perception.rs:84-110`, `:274-340`
- Modify: `src/agent/perception_state.rs` (`for_coin`)
- Modify: `src/agent/loop.rs:881-1000` (replace the single gate with per-coin recommendations)
- Modify: `src/bin/export_perception.rs:307`
- Test: `tests/perception.rs` (or the existing perception test module), `tests/loop.rs`

**Interfaces:**
- Consumes: `Judge::choice(state, instructions, options)`; `PerceptionState::for_coin(coin) -> PerceptionState`; `recommend::Recommendation` (defined in Task 3).
- Produces: `labels::RecommendationLabel::{Long, Short, Hold}` (wire strings `LONG`, `SHORT`, `HOLD`); `perceive_coin(judge, state, gate) -> Option<recommend::Recommendation>`; `recommend::Recommendation::is_hold(gate) -> bool`.

- [x] **Step 1: Write the failing tests**

In the perception tests, using the existing `FakeJudge` and `ChoiceOutcome`:

```rust
fn judge_saying(label: &str) -> FakeJudge {
    FakeJudge {
        choice: Some(ChoiceOutcome {
            label: label.into(),
            confidence: 0.8,
            probabilities: HashMap::from([(label.into(), 0.8)]),
        }),
        ..Default::default()
    }
}

#[test]
fn the_judge_is_asked_for_a_side_not_an_opportunity() {
    let q = labels::perception_question();
    let criteria = q["criteria"].as_object().expect("criteria");
    assert_eq!(criteria.len(), 3);
    for label in ["LONG", "SHORT", "HOLD"] {
        assert!(criteria.contains_key(label), "{label} missing");
        assert!(criteria[label].as_str().is_some_and(|d| !d.is_empty()), "labels must be described");
    }
}

#[tokio::test]
async fn a_side_per_coin_reaches_the_card() {
    // `state` is the existing one-coin fixture; for_coin keeps only its row.
    let state = state().for_coin("XRPUSDT");
    let rec = perceive_coin(&judge_saying("SHORT"), &state, 0.6).await.expect("a reading");
    assert_eq!(rec.side, Some(Side::Short));
    assert!(!rec.is_hold(0.6));
}

#[tokio::test]
async fn an_unknown_label_is_no_judgement() {
    let state = state().for_coin("XRPUSDT");
    assert!(perceive_coin(&judge_saying("KEEP"), &state, 0.6).await.is_none());
}
```

In `tests/loop.rs`, add `a_hold_card_does_not_veto_the_queens_open`: a mixed shortlist where BTCUSDT's card is `HOLD` and another coin's is `LONG` (so the cycle reaches the deep loop); the fake Queen opens BTCUSDT, which passes the order-integrity checks, and the order lands. `HOLD` is advice about a coin, not a per-trade veto.

- [x] **Step 2: Run them to verify they fail**

Run: `cargo test --jobs 2 --test perception` → FAIL (no `LONG`/`SHORT`/`HOLD`).
Run: `cargo test --jobs 2 --test loop a_hold_card` → FAIL.

- [x] **Step 3: Implement**

Rewrite `labels.rs`: three described options — `LONG` (“the state favours a long now”), `SHORT` (“the state favours a short now”), `HOLD` (“no side has an edge worth new risk now”). Instructions: “Which side, if any, does this state favour right now?” `perception_question()` follows the table.

Rewrite `Perception` into `recommend::Recommendation`: `coin` from the state's single tape row, `side: Option<Side>` (`None` for HOLD), `conviction` = the answer probability, plus `label`, `answer_confidence`, `confidence`, `flags`. `is_hold` is `label == Hold && answer_confidence >= gate`.

Add `PerceptionState::for_coin(coin)`: same account and news, `marks` filtered to the coin, `tape` filtered to the coin's row. Test it.

In `loop.rs`, replace the single `perceive`/`veto` pair with:
1. `perceive_state(&marks)` builds the tape for the sensed set (the `perception_coins` cap, default 6).
2. For **every coin in `state.tape`** call `perceive_coin` on `state.for_coin(coin)`. Laya is local; the call is cheap, so the recommendation set is the whole sensed board (bound the calls with the same small concurrency used by the workers, not with a shorter list).
3. Journal one line per coin (`recommendation=long conviction=0.62`).
4. The fast path fires only when **every sensed coin** is `HOLD` (confirm those in the reversed option order, as today), no positions are open, and this is not a scheduled review.

The scan shortlist (`AGENT_SCAN_COINS`, default 3) still decides which coins get the **paid LLM worker fan-out**, not which coins get a recommendation.

Keep the archive's `state` record; extend `perception_record` with a `recommendations` array.

Update `export_perception.rs` to read the three labels and to state that the threshold must be re-tuned (ADR 0008).

- [x] **Step 4: Run the tests**

Run: `cargo test --jobs 2 --test perception --test loop --test gate` → PASS.

- [x] **Step 5: Commit**

```bash
git add src/agent/labels.rs src/agent/perception.rs src/agent/perception_state.rs src/agent/loop.rs src/bin/export_perception.rs tests/perception.rs tests/loop.rs
git commit -m "feat(judge): recommend LONG, SHORT or HOLD per coin"
```

---

### Task 5: The Queen sees the cards

**Files:**
- Modify: `src/agent/loop.rs:45-58` (trait), `:1050-1160` (call site)
- Modify: `src/agent/runtime.rs:116-145` (`BrainMaker`), `system_prompt` (the advice line)
- Modify: `src/agent/runtime.rs:967-1095` (the `decide_with` tests)
- Modify: `tests/loop.rs:4973` (the test implementor)
- Test: `src/agent/runtime.rs` test module; `tests/loop.rs`; `tests/prompt.rs`

**Interfaces:**
- Consumes: `recommend::build_cards`, `recommend::render`.
- Produces: `DecisionMaker::decide_with(&self, ctx: &ToolCtx<'_>, memos: &[WorkerMemo], cards: &[recommend::RecommendationCard]) -> QueenDecision`; the prompt block `RECOMMENDATION (code + Laya; advice only — accept, hold, or check with a worker):`; one `system_prompt` line making the advice contract explicit.

- [x] **Step 1: Write the failing tests**

In `src/agent/runtime.rs`'s test module, extend `decide_with_renders_the_current_memos_once` (line ~1040): build one `RecommendationCard` with `coin: "BTCUSDT"`, `side: None`, `readings.range_pos_1h: Some(0.83)`, `readings.reclaim: Some(false)`, `votes.long: vec!["flow", "price-structure"]`, pass it as `&[card]` to `maker.decide_with(&ctx, &memos, &cards)`, and assert the captured system text contains `RECOMMENDATION (code + Laya` once, `range 0.83`, `reclaim 0`, and no longer contains `EVIDENCE (code arithmetic`.

In `tests/prompt.rs`:

```rust
#[test]
fn the_prompt_says_a_recommendation_is_advice() {
    let p = system_prompt(false);
    assert!(p.contains("advice, not an order"), "{p}");
    assert!(p.contains("hold against it"), "{p}");
    assert!(p.contains("spawn a worker to check it"), "{p}");
}
```

In `tests/loop.rs`, add a capture maker (same shape as `CaptureMemosMaker`) and two cases:

```rust
#[tokio::test]
async fn a_long_card_with_a_holding_queen_places_no_order() {
    let memory = Arc::new(Memory::in_memory().unwrap());
    let exec = Arc::new(RecordingExec {
        orders: Mutex::new(Vec::new()),
        decisions_at_call: Mutex::new(Vec::new()),
        memory: memory.clone(),
        price: Decimal::from(100),
    });
    // The cards say LONG for BTCUSDT; the Queen is not convinced.
    let queen = build(
        memory.clone(),
        Box::new(FakeMaker(QueenDecision::hold("recommendation not convincing"))),
        exec.clone(),
        true,
    )
    .with_workers(Arc::new(MissingRangeWorkers))
    .with_market(Arc::new(StructureMarket {
        lower_lows: false, reclaim: true, breakdown: false, fail_15m: false,
    }));
    queen.cycle(&StubVenue, Decimal::from(1_000)).await;
    assert!(exec.orders.lock().unwrap().is_empty(), "a recommendation is not an order");
}

#[tokio::test]
async fn the_queen_receives_the_card_with_the_canonical_numbers() {
    let captured = Arc::new(Mutex::new(Vec::new()));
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
    .with_market(Arc::new(StructureMarket {
        lower_lows: false, reclaim: false, breakdown: false, fail_15m: false,
    }));
    let _ = queen.cycle(&StubVenue, Decimal::from(1_000)).await;
    let cards = captured.lock().unwrap();
    let btc = cards.iter().find(|(coin, _)| coin == "BTCUSDT").expect("a card for the watched coin");
    assert_eq!(btc.1, None, "no judge in this test, so the card carries no side");
}
```

- [x] **Step 2: Run them to verify they fail**

Run: `cargo test --jobs 2 --lib decide_with_renders_the_current_memos_once` → FAIL to compile (no `cards` argument).
Run: `cargo test --jobs 2 --test loop the_queen_receives_the_card` → FAIL to compile.

- [x] **Step 3: Implement**

Extend the trait and the default (`cards` unused). `BrainMaker::decide_with` renders `memos` then `recommend::render(cards)`; drop `evidence_block`. In `loop.rs`, build the cards after the memos (`build_cards(&tape, &memos, &stats, &recs, cost_warn)`) and pass them to `decide_with`.

Add one line to `system_prompt` (in CORE RULES, beside the “no clear edge” rule): “A RECOMMENDATION card is advice, not an order: accept it, hold against it, or spawn a worker to check it. No order exists unless you return one.” The card block’s own header is `RECOMMENDATION (code + Laya; advice only — accept, hold, or check with a worker):`. Nothing in the execution path reads a card: the Queen’s actions go straight to the order-integrity checks.

- [x] **Step 4: Run the tests**

Run: `cargo test --jobs 2 --test loop --test prompt --test cards` → PASS.
Run: `cargo test --jobs 2 --lib decide_with` → PASS.

- [x] **Step 5: Commit**

```bash
git add src/agent/loop.rs src/agent/runtime.rs tests/loop.rs tests/prompt.rs
git commit -m "feat(agent): hand the Queen advisory cards she may hold against"
```

---

### Task 6: The execution path stops refusing on evidence

**Files:**
- Modify: `src/agent/execute.rs:276-484` (the Open/Add evidence block)
- Modify: `tests/loop.rs` (the veto tests become “advised, then the Queen's open lands”)
- Modify: `tests/range_gate.rs` (the range veto test moves to a card assertion)
- Test: the same files

**Interfaces:**
- Consumes: `physical_validate` (unchanged), `sizing::evidence_report` (still used to build the card, no longer to refuse), `QueenLoop::record_code_veto` (kept for venue/correlation refusals only).
- Produces: `execute_actions` refuses an Open/Add only for `venue_ok`, the correlation cap, and the order-integrity checks in `physical_validate`; the evidence readings reach the card, never a `continue`.

- [x] **Step 1: Write the failing tests**

For each evidence class, a Queen's open that the old code refused must now land if the integrity checks pass, and the card must carry the warning:

```rust
#[tokio::test]
async fn a_failed_reclaim_advises_but_does_not_refuse_the_queens_open() {
    // StructureMarket: 15m reclaim=0, 1h lower_lows=false; flow +1, setup +1.
    // The card says reclaim 0; the Queen opens; the order must land.
    let (queen, exec) = queen_with(StructureMarket { lower_lows: false, reclaim: false, .. });
    queen.cycle(&StubVenue, Decimal::from(1_000)).await;
    assert_eq!(exec.orders.lock().unwrap().len(), 1, "the card advises; the Queen's action executes");
    assert!(!journal_texts(&memory).iter().any(|t| t.contains("15m reclaim not confirmed")));
}

#[tokio::test]
async fn a_1h_lower_low_advises_but_does_not_refuse_the_queens_open() { /* lower_lows: true, reclaim: true */ }

#[tokio::test]
async fn a_fade_short_advises_but_does_not_refuse_the_queens_short() { /* short intent, rsi>=70, rising EMA */ }

#[tokio::test]
async fn a_too_weak_quorum_advises_but_does_not_refuse_the_queens_open() { /* one long vote only */ }
```

- [x] **Step 2: Run them to verify they fail**

Run: `cargo test --jobs 2 --test loop advises_but_does_not_refuse` → FAIL — each order is refused by `continue` before execution.

- [x] **Step 3: Implement**

In `execute.rs`, inside `if matches!(intent.action, Action::Open | Action::Add)`, delete the four evidence blocks — the 1h lower-low veto, `sizing::short_location_veto`, `short_fade_veto`, and the `evidence_report`/`verdict` block (including the missing-range veto). Keep:
- the `venue_ok` refusal (an unreconciled book is not a market opinion),
- the correlation cap (owner risk limit, config),
- the on-demand mark, and everything `physical_validate` already owns.

Remove the now-pointless on-demand `structure_memos` refresh in that block: the cards are built before the prompt, and a coin the Queen names that was never sensed has no card to refresh for. `record_code_veto` stays for “venue book not reconciled” and “correlated with open”.

- [x] **Step 4: Run the affected suites**

Run: `cargo test --jobs 2 --test loop --test range_gate --test gate --test cards`
Expected: the rewritten tests pass; the old veto assertions no longer exist. Move any assertion worth keeping to `tests/recommend.rs` (the card says it) rather than deleting the coverage.

- [x] **Step 5: Commit**

```bash
git add src/agent/execute.rs tests/loop.rs tests/range_gate.rs
git commit -m "feat(agent): the Queen's action is not refused for being a bad idea"
```

---

### Task 7: Cost warning, floor, and the record

**Files:**
- Modify: `src/agent/risk.rs` (floor constant)
- Modify: `src/agent/validate.rs:327-341` and its test module
- Create: `docs/adr/0009-judge-recommends-queen-chooses.md`
- Create: `docs/ANALYSIS-2026-11-18-long-entry-reclaim.md`

**Interfaces:**
- Produces: `risk::COST_RATIO_FLOOR: f64 = 1.0`; the 0.35 gate value becomes the card's `cost_warn`.

- [x] **Step 1: Write the failing tests**

In the `#[cfg(test)] mod tests` of `src/agent/validate.rs`, using the existing `intent(stop)`, `ctx(max)`, `Venue`, and `Margin` helpers:

```rust
#[test]
fn a_cheap_stop_is_admitted_at_the_floor() {
    // 0.25% stop against 15bp round trip = 0.60 ratio: above the old 0.35,
    // below the one-round-trip floor.
    let out = physical_validate(
        intent(Decimal::from(99_750)),
        &Venue,
        0,
        8,
        &Margin,
        &ctx(Decimal::new(35, 2)),
    );
    assert!(out.is_ok(), "0.60 must be a warning, not a refusal: {out:?}");
}

#[test]
fn a_stop_inside_one_round_trip_is_refused() {
    // 0.10% stop against 15bp: the loss at the stop is smaller than the cost.
    let err = physical_validate(
        intent(Decimal::from(99_900)),
        &Venue,
        0,
        8,
        &Margin,
        &ctx(Decimal::new(35, 2)),
    );
    assert_eq!(err.unwrap_err(), RejectReason::CostTooHigh);
}
```

- [x] **Step 2: Run them to verify they fail**

Run: `cargo test --jobs 2 --lib a_cheap_stop_is_admitted_at_the_floor` → FAIL (0.60 > 0.35 is refused today).
Run: `cargo test --jobs 2 --lib a_stop_inside_one_round_trip_is_refused` → currently passes; keep it as the guard for the new floor.

- [x] **Step 3: Implement**

`validate.rs` compares `cost_ratio` to `risk::COST_RATIO_FLOOR` (1.0) instead of `risk.cost_ratio_max`. The old `a_tight_stop_is_rejected_for_cost` fixture (`intent(99_750)`) is replaced by the two tests above. Pass `self.cfg.cost_ratio_max` to `build_cards` as `cost_warn` so the card still says `cost 0.80R`.

Write ADR 0009: context (both losses had a recommendation that contradicted the tape), decision (cards + per-coin LONG/SHORT/HOLD + the Queen chooses, may hold against a card, or commission a worker to check it; a card places nothing; order-integrity only), consequences (Laya is local, so one call per sensed coin is cheap; the paid fan-out stays at `AGENT_SCAN_COINS`; archive label change; re-tune the gate; the cost ratio is now advice).

Write the analysis note with the two live cases, the window table (50/200/`n`/200/100), the `reclaim` measurements, and the R3 refutation.

- [x] **Step 4: Run the suite and the lints**

Run: `cargo test --jobs 2`, `cargo clippy --all-targets -- -D warnings`, `cargo fmt --check`.

- [x] **Step 5: Commit**

```bash
git add src/agent/risk.rs src/agent/validate.rs docs/adr/0009-judge-recommends-queen-chooses.md docs/ANALYSIS-2026-11-18-long-entry-reclaim.md
git commit -m "feat(risk): cost ratio warns; only an unpayable stop is refused"
```

---

## Verification

Replay the live shapes end to end with the fake judge and the recorded tapes:

- SOLUSDT: the card shows `range 0.83`, `reclaim 0`, `votes long=[flow, price-structure] 2/2`, `Laya HOLD` on one compact line; the reason `worker setup +1 not supported by the code` is on `card.reasons` (a HOLD line stays one line). The Queen can still open it and the order lands if the integrity checks pass. If she holds, zero orders — and the journal records the hold.
- XRPUSDT: the card shows `range 0.88`, `vol 2.94`, `votes short=[flow, price-structure] 2/2`, `Laya SHORT` on a two-line card with its `why:` line; nothing in the card refuses the Queen's decision.
- A `LONG` card with a Queen who returns `hold`, or who spawns a worker to challenge it and then holds: zero orders.

The card informs the choice; the Queen's action is the only action; the order-integrity layer is the only refusal.

## Deferred (not this plan)

- The ATR stop placement from the 11-18 note (`B1`–`B4`).
- Any change to the guard's stop management.
- Re-tuning the perception threshold after the label change — run `eval_judgments` on states archived after Task 4 before trusting `AGENT_PERCEPTION_GATE`.
- Live rollout: paper first, minimum 100 closed trades, compare the card's class stats with realised outcomes.
