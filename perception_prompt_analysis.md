# AGENT_PROVIDER Perception Prompt Accuracy Analysis

## Current Questions & Accuracy Issues

### 1. RECOMMENDATION_INSTRUCTIONS (labels.rs:72)
**Current:** `"Over the next 60 minutes (four completed 15m bars), will this coin's close be above its current mark?"`

**Issues:**
- "mark" is ambiguous — mid-price? entry? last trade?
- "will... close be above" implies binary yes/no, but model outputs probability
- No reference to the **tape state** (trend, volume, structure) in the question
- Horizon "60 min" is clear but "four completed 15m bars" is an implementation detail the model doesn't need
- Lacks explicit "forecast, not preference" framing

### 2. RECOMMENDATION_OPTIONS (labels.rs:79-92)
**Current descriptions:**
- LONG: "the close is more likely above the mark than below it over the next 60 minutes"
- SHORT: "the close is more likely below the mark than above it over the next 60 minutes"
- HOLD: "no clear direction over the next 60 minutes: the two outcomes are close"

**Issues:**
- "more likely above than below" = P > 0.5, but doesn't capture conviction
- HOLD description "two outcomes are close" is vague — close to what? 0.5/0.5? or 0.45/0.55?
- No explicit probability thresholds (e.g., LONG = P > 0.6, HOLD = 0.4 ≤ P ≤ 0.6)
- Descriptions mirror each other — no distinctive language for each

### 3. NEWS DIRECTION (perception.rs:256)
**Current:** `"What direction does the news in these headlines point for {coin}?"`

**Issues:**
- "direction" is ambiguous: price impact? sentiment? fundamental?
- No horizon specified (next 60 min? next day?)
- "point for {coin}" could mean "mentions the coin" vs "impacts the coin"
- 5 levels but no anchors for what "strongly" means

### 4. NEWS RELEVANCE (perception.rs:215)
**Current:** `"Which of these headlines is about {coin}?"`

**Issues:**
- "about" is ambiguous: mentions symbol? materially impacts? relevant to trader?
- No definition of "relevance" for trading decision

### 5. GUARD_INSTRUCTIONS (questions.rs:18)
**Current:** `"Does this sentence state a limit the engine enforces in code, rather than a discretionary guideline for the trader?"`

**Issues:**
- "limit the engine enforces in code" is abstract
- "discretionary guideline for the trader" assumes trader role (Queen is the engine)
- No examples of code-enforced vs discretionary

---

## Optimized Questions for Accuracy

### 1. RECOMMENDATION_INSTRUCTIONS (Revised)
```rust
pub const RECOMMENDATION_INSTRUCTIONS: &str = 
    "Forecast: over the next 4 completed 15m bars (60 minutes), \
     what is the probability this coin's close > current mid-price? \
     The state below contains 1h/15m/5m/1m structure, volume, and flow. \
     Answer is a calibrated probability, not a preference.";
```

**Why:**
- "Forecast" frames as prediction task
- "4 completed 15m bars" = precise horizon without "60 min" ambiguity
- "current mid-price" = unambiguous reference
- "calibrated probability, not a preference" = explicit instruction
- References state content so model knows what to use

### 2. RECOMMENDATION_OPTIONS (Revised)
```rust
pub const RECOMMENDATION_OPTIONS: [ChoiceOption<'static>; 3] = [
    ChoiceOption {
        label: "LONG",
        description: "P(close > mid) ≥ 0.60 — clear bullish edge over 60 min",
    },
    ChoiceOption {
        label: "SHORT",
        description: "P(close > mid) ≤ 0.40 — clear bearish edge over 60 min",
    },
    ChoiceOption {
        label: "HOLD",
        description: "0.40 < P(close > mid) < 0.60 — no tradable edge",
    },
];
```

**Why:**
- Explicit probability thresholds (0.60/0.40) = mutually exclusive + collectively exhaustive
- "clear bullish/bearish edge" = distinctive language
- "no tradable edge" for HOLD = actionable meaning
- Symmetric around 0.50 = no bias

### 3. NEWS DIRECTION (Revised)
```rust
// In perception.rs line 256
&format!(
    "These headlines are confirmed relevant to {coin}. \
     Over the next 60 minutes, what is the expected price impact? \
     Answer on the 5-level scale below.",
)
```

**Why:**
- "confirmed relevant" = pre-filters relevance
- "expected price impact" = unambiguous target
- "over the next 60 minutes" = same horizon as recommendation
- "5-level scale" = sets expectation

### 4. NEWS DIRECTION LEVELS (Revised)
```rust
pub const NEWS_DIRECTION_LEVELS: [&str; 5] = [
    "strongly bearish: clear negative catalyst, likely >2% adverse move",
    "bearish: negative tone, likely 0.5-2% adverse move",
    "neutral: mixed or no material info, likely <0.5% move",
    "bullish: positive tone, likely 0.5-2% favorable move",
    "strongly bullish: clear positive catalyst, likely >2% favorable move",
];
```

**Why:**
- Each level has concrete move-size anchor
- "catalyst" vs "tone" distinguishes signal strength
- "<0.5% move" for neutral = clear boundary

### 5. NEWS RELEVANCE (Revised)
```rust
// In perception.rs line 215
&format!(
    "Which headlines contain information that could materially impact {coin}'s \
     price over the next 60 minutes? Ignore generic mentions."
)
```

**Why:**
- "materially impact price" = trading relevance
- "over the next 60 minutes" = same horizon
- "ignore generic mentions" = excludes "BTC hits $X" without context

### 6. GUARD_INSTRUCTIONS (Revised)
```rust
const GUARD_INSTRUCTIONS: &str = 
    "Does this sentence state a rule the CODE enforces (rejects a trade, caps risk, \
     requires a stop, vetoes an action), rather than advice the QUEEN may follow or ignore? \
     Examples of code rules: 'stop < 0.5% is refused', 'max 2 positions', 'leverage ≤ 20x'. \
     Examples of guidelines: 'prefer higher volume', 'avoid choppy markets', 'size from stop'.";
```

**Why:**
- "CODE enforces" + "rejects/caps/requires/vetoes" = concrete verbs
- "QUEEN may follow or ignore" = correct agent role
- Concrete examples = few-shot for the model

---

## Test Validation Strategy

Before deploying, verify with `cargo test --lib perception` and `eval_judgments`:

1. **Recommendation calibration** — Run on `docs/eval/perception.json` cases, check Brier score
2. **News direction** — Test on known bearish/bullish headline sets
3. **Guard detection** — Test on playbook v27 sentences (known guards: "stop < 0.5% refused", "max 2 open")
4. **Option order invariance** — Verify both orders produce same label for clear states

---

## Implementation Order (Low Risk → High Impact)

| Priority | Change | Risk | Impact |
|----------|--------|------|--------|
| 1 | GUARD_INSTRUCTIONS | Low (only affects playbook review) | High — fixes false guard rejections |
| 2 | NEWS_DIRECTION_LEVELS + question | Low (news is auxiliary) | Medium — better flow votes |
| 3 | NEWS_RELEVANCE question | Low | Medium — cleaner relevance filter |
| 4 | RECOMMENDATION_OPTIONS descriptions | Medium (core signal) | High — clearer probability mapping |
| 5 | RECOMMENDATION_INSTRUCTIONS | Medium (core signal) | High — better forecast framing |

---

## Key Principle

**Optimize for the JUDGE's understanding, not token count.** The judge (Laya/Jev) is a System One model that:
- Reads descriptions as definitions of the labels
- Is sensitive to option order (hence dual-order averaging)
- Outputs calibrated probabilities that are scored against realized outcomes
- Has no context beyond the state + question + option descriptions

Every word in the instructions/descriptions should reduce ambiguity in what the label means in probability space.