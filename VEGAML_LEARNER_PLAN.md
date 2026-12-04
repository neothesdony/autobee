# AutoBees → vegaml-learner wiring plan

## Goal

Every time AutoBees makes a gate decision via `HttpJudge.system_one()` → `POST /v1/systemone`, write a vegaml-format training row to `data/vegaml-learner/`. A nightly cron then runs `POST /v1/fit` on those rows and `POST /v1/save-calibration` to persist, so the laya-serve vegaml engine continuously learns from its own gate labels without gradient fine-tuning.

## What already exists

- `laya-serve` running as systemd user service on `0.0.0.0:8000`, engine=vegaml, model=`nandakishorm/vega-U`, device=cuda
- Calibration loaded from `/home/thesdony/AutoBees/data/vegaml-fit/` (129 rows, heads=["gate"], temperature 1.66, review threshold 0.837, precision 0.984)
- AutoBees Docker container calling `POST http://192.168.200.107:8000/v1/systemone` (1,790+ calls today, all 200 OK)
- `data/vegaml-learner/` exists but is empty — nothing is being written there yet
- `data/autobees.sqlite` `decisions` table has 5,024 rows but stores `actions`/`rationale` text, not vegaml-format `(state, questions, gold)` rows
- `data/decisions/YYYYMMDD.jsonl` has reviewed coins with natural-language `gate` rationale, not structured gold labels

## The gap

The vegaml `fit`/`calibrate` endpoints need rows shaped like:

```jsonl
{"state": "<market snapshot JSON>", "questions": {"gate": {"type": "choice", "instructions": "...", "criteria": {"opportunity": "...", "no_edge": "..."}}}, "gold": {"gate": "opportunity"}}
```

AutoBees currently logs gate decisions as free-text rationale, not structured gold labels. The `gold` label must be derived from the `ChoiceOutcome` label: `LONG`/`SHORT` → `"opportunity"`, `HOLD` → `"no_edge"`.

## Plan

### 1. Rust: write vegaml row at decision time

**File:** `/home/thesdony/AutoBees/src/agent/loop.rs`

In `QueenLoop::run_cycle()` (around line 1061), after `recommend_board()` returns recommendations, write one JSONL row per coin to `data/vegaml-learner/`.

Add to `LoopConfig`:
```rust
pub vegaml_learner_dir: Option<PathBuf>,
```

Add env var: `AGENT_VEGAML_LEARNER_DIR` (default: `data/vegaml-learner/` relative to cwd).

In `recommend_board()` or the cycle loop after it, for each `reading`:
- `state` = `direction_state.to_json()` (the `PerceptionState` JSON the judge read)
- `questions.gate` = the gate question object (type: "choice", instructions, criteria: {opportunity, no_edge})
- `gold.gate` = map `reading.label` → "opportunity" (LONG/SHORT) or "no_edge" (HOLD)

Append one JSON object per line to `{dir}/{YYYYMMDD}.jsonl`.

Only write when `reading` is `Some` (judge answered) — skip failed calls.

**Rationale:** Hook at the decision site, not in `HttpJudge` itself. The judge stays a pure transport; the loop owns side effects (journal + archive + vegaml row).

### 2. Rust: gate question definition

**File:** `/home/thesdony/AutoBees/src/agent/labels.rs`

Add a `gate_question()` helper mirroring `recommendation_question()`:

```rust
pub const GATE_INSTRUCTIONS: &str = "Is there a tradable edge for this coin over the next 60 minutes? Answer opportunity if price structure and flow agree on a side with a confirmed trigger; answer no_edge otherwise.";

pub const GATE_OPTIONS: [ChoiceOption<'static>; 2] = [
    ChoiceOption { label: "opportunity", description: "A tradable edge exists" },
    ChoiceOption { label: "no_edge", description: "No tradable edge" },
];

pub fn gate_question() -> serde_json::Value { ... }
```

The runtime currently sends `RECOMMENDATION_OPTIONS` (LONG/SHORT/HOLD) as the choice question. For vegaml training, we map:
- `LONG` → `opportunity`
- `SHORT` → `opportunity`  
- `HOLD` → `no_edge`

### 3. Config: new env var

**File:** `/home/thesdony/AutoBees/src/config.rs`

Add to `Config`:
```rust
pub agent_vegaml_learner_dir: String,
```

Parse:
```rust
agent_vegaml_learner_dir: get_or("AGENT_VEGAML_LEARNER_DIR", "data/vegaml-learner/"),
```

Add to `LoopConfig`:
```rust
pub vegaml_learner_dir: Option<PathBuf>,
```

Wire in `init()`:
```rust
vegaml_learner_dir: std::env::var("AGENT_VEGAML_LEARNER_DIR")
    .ok()
    .map(PathBuf::from),
```

### 4. Nightly cron: fit + save-calibration

The `/v1/fit` endpoint takes `rows` (JSON array) and `questions` inline — not a `path`. The cron script reads the JSONL files, assembles the rows array, POSTs to `/v1/fit`, then POSTs to `/v1/save-calibration`.

**File:** `/home/thesdony/AutoBees/scripts/vegaml-nightly.sh`

```bash
#!/bin/bash
set -euo pipefail

LEARNER_DIR="/home/thesdony/AutoBees/data/vegaml-learner"
FIT_DIR="/home/thesdony/AutoBees/data/vegaml-fit"
SERVER="http://127.0.0.1:8000"
LOG="/home/thesdony/AutoBees/logs/vegaml-nightly.log"

# Only run if there are learner rows
if [ -z "$(ls -A "$LEARNER_DIR" 2>/dev/null)" ]; then
    echo "$(date -Iseconds) no new learner rows; skipping fit" >> "$LOG"
    exit 0
fi

# Assemble all JSONL rows into a JSON array
ROWS_JSON=$(python3 -c "
import json, glob, sys
rows = []
for f in sorted(glob.glob('$LEARNER_DIR/*.jsonl')):
    with open(f) as fh:
        for line in fh:
            line = line.strip()
            if line:
                rows.append(json.loads(line))
print(json.dumps(rows))
")

if [ -z "$ROWS_JSON" ] || [ "$ROWS_JSON" = "[]" ]; then
    echo "$(date -Iseconds) no parseable rows; skipping fit" >> "$LOG"
    exit 0
fi

QUESTIONS='{"gate":{"type":"choice","instructions":"Is there a tradable edge for this coin over the next 60 minutes? Answer opportunity if price structure and flow agree on a side with a confirmed trigger; answer no_edge otherwise.","criteria":{"opportunity":"A tradable edge exists","no_edge":"No tradable edge"}}}'

# Fit/calibrate on accumulated rows
HTTP_CODE=$(curl -sf -o /tmp/vegaml-fit-response.json -w "%{http_code}" \
    -X POST "$SERVER/v1/fit" \
    -H "Content-Type: application/json" \
    -d "{\"rows\": $ROWS_JSON, \"questions\": $QUESTIONS}")

if [ "$HTTP_CODE" != "200" ]; then
    echo "$(date -Iseconds) fit failed: HTTP $HTTP_CODE $(cat /tmp/vegaml-fit-response.json)" >> "$LOG"
    exit 1
fi

echo "$(date -Iseconds) fit ok: $(cat /tmp/vegaml-fit-response.json)" >> "$LOG"

# Persist calibration
HTTP_CODE=$(curl -sf -o /tmp/vegaml-save-response.json -w "%{http_code}" \
    -X POST "$SERVER/v1/save-calibration" \
    -H "Content-Type: application/json" \
    -d "{\"path\": \"$FIT_DIR\"}")

if [ "$HTTP_CODE" != "200" ]; then
    echo "$(date -Iseconds) save-calibration failed: HTTP $HTTP_CODE $(cat /tmp/vegaml-save-response.json)" >> "$LOG"
    exit 1
fi

echo "$(date -Iseconds) save-calibration ok: $(cat /tmp/vegaml-save-response.json)" >> "$LOG"

# Archive processed rows so next night only sees new data
mkdir -p "$LEARNER_DIR/processed"
mv "$LEARNER_DIR"/*.jsonl "$LEARNER_DIR/processed/" 2>/dev/null || true

echo "$(date -Iseconds) vegaml nightly fit complete" >> "$LOG"
```

**Cron entry** (user crontab, run as the AutoBees user):
```
0 2 * * * /home/thesdony/AutoBees/scripts/vegaml-nightly.sh
```

### 5. File format (JSONL)

One file per day: `data/vegaml-learner/YYYYMMDD.jsonl`

```jsonl
{"state":"{\"account\":{...},\"marks\":{...},\"tape\":[...],\"news\":[...]}","questions":{"gate":{"type":"choice","instructions":"...","criteria":{"opportunity":"A tradable edge exists","no_edge":"No tradable edge"}}},"gold":{"gate":"opportunity"}}
{"state":"...","questions":{"gate":{"type":"choice","instructions":"...","criteria":{"opportunity":"...","no_edge":"..."}}},"gold":{"gate":"no_edge"}}
```

### 6. Verification steps

1. Build AutoBees with the changes: `cargo build --release`
2. Run AutoBees with `AGENT_VEGAML_LEARNER_DIR=data/vegaml-learner/`
3. Confirm rows appear in `data/vegaml-learner/YYYYMMDD.jsonl` after cycles with gate decisions
4. Test fit endpoint manually:
   ```bash
   curl -sf -X POST http://127.0.0.1:8000/v1/fit \
       -H "Content-Type: application/json" \
       -d '{"rows": [{"state": "...", "questions": {"gate": {...}}, "gold": {"gate": "opportunity"}}], "questions": {"gate": {"type": "choice", "instructions": "...", "criteria": {"opportunity": "...", "no_edge": "..."}}}}'
   ```
5. Confirm `/health` reports `calibration: true` after fit
6. Set up nightly cron

## Notes

- The `fit` endpoint holds out a quarter of rows internally for calibration — never calibrate on training rows (docs: calibrating on own rows rails temperature to floor, confidence to 1.000)
- Minimum rows: `VegaAgent::min_rows(questions)` — 5 per option of widest question + quarter held out, never fewer than 10. For a 2-way gate question: ≥10 rows, ideally ≥20
- Don't fit more often than daily; overfitting to recent noise degrades the review band
- Existing 129-row baseline at `data/vegaml-fit/` stays as the starting calibration; nightly fits augment it from `data/vegaml-learner/`
- After fit, processed rows are moved to `data/vegaml-learner/processed/` to avoid re-fitting on identical rows
