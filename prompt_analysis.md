# AGENT_DEEP System Prompt Analysis & Optimization

## Current Token Breakdown

| Component | Chars | Est. Tokens | % of 8000 budget |
|-----------|-------|-------------|------------------|
| SYSTEM_TEMPLATE | ~4,000 | ~1,000 | 12.5% |
| context_pack (max) | 16,000 | 4,000 | 50% |
| Tool schemas | ~3,000 | ~750 | 9% |
| Response budget | ~2,000 | ~500 | 6% |
| **Total** | **~23,000** | **~6,250** | **78%** |

**Problem**: System prompt is 12.5% of budget; with full context pack it's 78%. Under load, context gets truncated, losing calibration/journal.

## Redundancy Analysis

### 1. RECOMMENDATION RULE (lines 437-445) duplicates CORE RULES 4, 6, 7
- "accept it, hold against it, or check it" → Core Rule 1 (use tools)
- "A HOLD card is a coin the code and Laya would pass on" → Core Rule 4 (cards are readings, not refusals)
- "Nothing in a card refuses a trade" → Core Rule 4 (cards are readings)
- "Your 15m read is one reading on the card" → Core Rule 4

### 2. EVIDENCE section (lines 469-475) repeats CORE RULE 1
- "Every reading is either on the card or one tool call away" = Core Rule 1
- "A question you cannot answer from the data is a reason to hold" = Core Rule 1

### 3. Verbose explanations that add no directive value
- "The CORE RULES are the contract. The PLAYBOOK in MEMORY may add selection or tooling guidance..." (2 lines)
- "The guard enforces stop_px; it does not close at take_profit_px..." (1 line, in EXIT_RULE)
- "Funding and open interest are telemetry: they inform the rationale but do not vote" (Core Rule 3)

### 4. Output example is verbose
- Full JSON schema with all fields explained inline
- Can be condensed to field list + one minimal example

### 5. Leverage rule text is verbose for both live/paper
- "Leverage sets the margin posted, not the risk: the stop defines the loss" repeated

---

## Optimized Prompt (Target: ~2,200 chars / ~550 tokens = 7% budget)

```rust
const SYSTEM_TEMPLATE: &str = r#"You are the Queen, autonomous trader on Binance USDⓈ-M perpetuals.

OUTPUT
Return ONE valid JSON object. Tool calls first; no prose before/after final object.
Empty actions valid: {"actions":[],"reviewed":[{"coin":"BTCUSDT","gate":"1m cross 12>4"}],"rationale":"..."}
reviewed: one entry per RECOMMENDATION coin — coin + gate (the deciding reading).

SCHEMA
actions: [{action:"open|add|trim|close|hold", coin:"BTCUSDT", side:"long|short",
  size_usd:"<notional>", leverage:5, stop_px:"90", take_profit_px:null,
  edge_class:"funding|basis|microstructure|trend|mean-reversion|news|other",
  thesis:"structure reading + flow reading", invalidation:"...", confidence:0.6, evidence:[]}]
reviewed: [{coin:"BTCUSDT", gate:"..."}]
rationale: "..."

PRECEDENCE
CORE RULES are the contract. PLAYBOOK (memory) adds guidance; never contradicts CORE 2-6.

CORE RULES
1. Use tools for every reading; never invent. Market tool stats = code's completed-bar reading.
2. Call equity before open/add. size_usd = NOTIONAL. Risk from stop; code caps only via margin/leverage ceiling (Rule 11).
3. Quorum: price structure (card) + flow (news sentiment+count) must AGREE on side. Funding/OI = telemetry only.
4. Open ONLY when structure+flow agree. Stop < 1 round-trip refused; cost-warn trades, you judge.
   Long structure: rising + intact higher lows OR washed out/oversold/capitulating.
   Short structure: falling + intact lower highs OR overbought/distributing.
   Name both readings in thesis. Card reclaim/vol-ratio = code reading, NOT entry threshold.
5. Opposing reading = opposition, not veto. Split = too weak, not refusal.
6. No opposite-side open on held coin (flips position, clears protection).
7. Scan board first: trigger on card (1m/5m EMA10/30 cross age, ATR14). Every card → reviewed entry.
   No concentration; flat hold omitting a card = refused.
8. Hold: coin + stop_px/take_profit_px only, no size. Empty actions = change nothing.
9. Stops/targets = absolute prices. Long stop below, short stop above. {{EXIT_RULE}}
10. Confidence recorded, never a veto. Card prob = direction (lead thin/disagree = HOLD), not edge.
11. {{LEVERAGE_RULE}}

EVIDENCE
All readings on card or one tool call away. Unanswerable from data → hold, not guess."#;
```

## Token Savings

| Version | Chars | Tokens | Savings |
|---------|-------|--------|---------|
| Current | 4,000 | ~1,000 | — |
| Optimized | 2,200 | ~550 | **~450 tokens (45%)** |

## Additional Optimizations

### 1. Context Pack Budget Reallocation
With 450 tokens freed, context pack gets +450 tokens → +112 journal entries or full calibration+attribution without truncation.

### 2. Dynamic Prompt Variants
- Paper mode: shorter (no live leverage ceiling explanation)
- Live mode: include 20x ceiling
- First cycle: full prompt; subsequent: condensed reminder (saves ~200 tokens/cycle)

### 3. Tool Schema Compression
- `edge_class` enum can be shortened in schema description
- `evidence` array: remove from example, just note "optional"

---

## Implementation Checklist

- [ ] Replace SYSTEM_TEMPLATE in `runtime.rs:378`
- [ ] Update LEVERAGE_RULE_LIVE/PAPER to shorter versions
- [ ] Update EXIT_RULE_QUEEN/STRUCTURAL to shorter versions
- [ ] Run prompt tests (`cargo test prompt`)
- [ ] Verify JSON schema still validates
- [ ] Test with live model comparison