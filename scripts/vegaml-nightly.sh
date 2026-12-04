#!/bin/bash
set -euo pipefail

# Nightly vegaml learner fit + save-calibration.
#
# Reads all JSONL rows from $LEARNER_DIR, POSTs them to /v1/fit with the gate
# question, then POSTs /v1/save-calibration to persist. After a successful
# fit, moves processed rows to $LEARNER_DIR/processed/ so the next night only
# sees new data.

LEARNER_DIR="/home/thesdony/AutoBees/data/vegaml-learner"
FIT_DIR="/home/thesdony/AutoBees/data/vegaml-fit"
SERVER="http://127.0.0.1:8000"
LOG="${LOG:-/home/thesdony/AutoBees/logs/vegaml-nightly.log}"

mkdir -p "$(dirname "$LOG")"

log() { echo "$(date -Iseconds) $*" | tee -a "$LOG"; }

# Only run if there are learner rows
if [ -z "$(ls -A "$LEARNER_DIR" 2>/dev/null)" ]; then
    log "no new learner rows; skipping fit"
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
                try:
                    rows.append(json.loads(line))
                except json.JSONDecodeError:
                    pass
print(json.dumps(rows))
")

if [ -z "$ROWS_JSON" ] || [ "$ROWS_JSON" = "[]" ]; then
    log "no parseable rows; skipping fit"
    exit 0
fi

QUESTIONS='{"gate":{"type":"choice","instructions":"Is there a tradable edge for this coin over the next 60 minutes? Answer opportunity if price structure and flow agree on a side with a confirmed trigger; answer no_edge otherwise.","criteria":{"opportunity":"A tradable edge exists — structure and flow agree, trigger confirmed, worth opening new risk now.","no_edge":"No tradable edge — channels disagree or are too weak to trade, stay flat."}}}'

log "fitting on $(echo "$ROWS_JSON" | python3 -c 'import json,sys; print(len(json.load(sys.stdin)))') rows"

# Fit/calibrate on accumulated rows
HTTP_CODE=$(curl -sf -o /tmp/vegaml-fit-response.json -w "%{http_code}" \
    -X POST "$SERVER/v1/fit" \
    -H "Content-Type: application/json" \
    -d "{\"rows\": $ROWS_JSON, \"questions\": $QUESTIONS}" 2>>"$LOG")

if [ "$HTTP_CODE" != "200" ]; then
    log "fit failed: HTTP $HTTP_CODE $(cat /tmp/vegaml-fit-response.json 2>/dev/null)"
    exit 1
fi

log "fit ok: $(cat /tmp/vegaml-fit-response.json)"

# Persist calibration
HTTP_CODE=$(curl -sf -o /tmp/vegaml-save-response.json -w "%{http_code}" \
    -X POST "$SERVER/v1/save-calibration" \
    -H "Content-Type: application/json" \
    -d "{\"path\": \"$FIT_DIR\"}" 2>>"$LOG")

if [ "$HTTP_CODE" != "200" ]; then
    log "save-calibration failed: HTTP $HTTP_CODE $(cat /tmp/vegaml-save-response.json 2>/dev/null)"
    exit 1
fi

log "save-calibration ok: $(cat /tmp/vegaml-save-response.json)"

# Archive processed rows so next night only sees new data
mkdir -p "$LEARNER_DIR/processed"
moved=0
for f in "$LEARNER_DIR"/*.jsonl; do
    [ -e "$f" ] || continue
    mv "$f" "$LEARNER_DIR/processed/"
    moved=$((moved + 1))
done
log "archived $moved learner file(s) to processed/"

log "vegaml nightly fit complete"
