#!/usr/bin/env python3
"""Fit and calibrate the V2 gate head against Laya's /v1/fit.

One call, the whole sample. `/v1/fit` fits the heads and the temperature
together and holds a quarter of the rows out for the calibration; chunked
calls replace each other, so the last chunk is all you would keep.

`/v1/fit` has a 2 MiB request cap. Per-row question blocks are redundant
(the top-level `questions` applies to every row), so they are dropped and the
sample is trimmed deterministically to fit.

Usage:
  python3 fit_gate_v2.py --url http://127.0.0.1:8000 --limit 200
"""

import argparse
import json
import random
import sys
import time

import requests

MAX_BYTES = 2 * 1024 * 1024
SAFE_BYTES = int(MAX_BYTES * 0.96)


def estimate(payload):
    return len(json.dumps(payload, separators=(",", ":")).encode())


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--url", default="http://127.0.0.1:8000")
    ap.add_argument("--data", default="data/gate-v2-train.jsonl")
    ap.add_argument("--limit", type=int, default=0, help="0 = all rows that fit")
    ap.add_argument("--folds", type=int, default=5)
    ap.add_argument("--timeout", type=float, default=3600)
    ap.add_argument("--seed", type=int, default=13)
    ap.add_argument("--token", default="local")
    ap.add_argument("--max-bytes", type=int, default=SAFE_BYTES)
    args = ap.parse_args()

    rows = []
    with open(args.data) as fh:
        for line in fh:
            line = line.strip()
            if line:
                rows.append(json.loads(line))
    question = rows[0]["questions"]

    if args.limit and args.limit < len(rows):
        rows = random.Random(args.seed).sample(rows, args.limit)
    else:
        rows = random.Random(args.seed).sample(rows, len(rows))

    def body_for(sample):
        return {
            "rows": [
                {"state": r["state"], "gold": r["gold"]}
                for r in sample
            ],
            "questions": question,
            "folds": args.folds,
        }

    payload = body_for(rows)
    size = estimate(payload)
    while size > args.max_bytes and len(rows) > 20:
        # Trim 5% at a time until the body fits the cap.
        keep = int(len(rows) * 0.95)
        rows = rows[:keep]
        payload = body_for(rows)
        size = estimate(payload)
    print(f"fitting {len(rows)} rows, body {size} bytes, against {args.url} ...", file=sys.stderr)
    start = time.time()
    resp = requests.post(
        f"{args.url}/v1/fit",
        json=payload,
        headers={"Authorization": f"Bearer {args.token}", "Content-Type": "application/json"},
        timeout=args.timeout,
    )
    elapsed = time.time() - start
    print(f"status {resp.status_code} in {elapsed:.1f}s", file=sys.stderr)
    if resp.status_code != 200:
        print(resp.text[:2000], file=sys.stderr)
        return 1
    print(json.dumps(resp.json(), indent=2))
    return 0


if __name__ == "__main__":
    sys.exit(main())
