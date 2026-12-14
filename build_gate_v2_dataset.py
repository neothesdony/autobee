#!/usr/bin/env python3
"""Build a correctly-labelled V2 gate dataset.

The V1 `perception-train.jsonl` labels rows by *whether a fill happened*
(LONG vs HOLD), which is not a price-direction label. Mapping HOLD to DOWN
taught the 2-way gate a fantasy: DOWN was 87% of the data and meant "the
engine did not trade", not "price fell". This script instead labels each
archived board tick per coin with what price actually did over the next
60 minutes, and emits the exact per-coin direction state the runtime sends.
"""

import argparse
import datetime as dt
import glob
import json
import sys
from collections import Counter

HORIZON = dt.timedelta(minutes=60)
MIN_GAP = dt.timedelta(minutes=52)
MAX_GAP = dt.timedelta(minutes=85)


def parse_records(patterns):
    recs = []
    for pat in patterns:
        for path in sorted(glob.glob(pat)):
            with open(path) as fh:
                for line in fh:
                    line = line.strip()
                    if not line:
                        continue
                    try:
                        rec = json.loads(line)
                    except json.JSONDecodeError:
                        continue
                    if not rec.get("state") or rec.get("vetoed") is True:
                        continue
                    try:
                        state = json.loads(rec["state"])
                        ts = dt.datetime.fromisoformat(rec["ts"])
                    except (json.JSONDecodeError, ValueError, TypeError):
                        continue
                    recs.append((ts, state))
    recs.sort(key=lambda pair: pair[0])
    return recs


def load_candle_closes(patterns):
    """(day, coin, open_time_ms) -> close, from the appended candle snapshots."""
    closes = {}
    for pat in patterns:
        for path in sorted(glob.glob(pat)):
            day = path.rsplit("candles-", 1)[1][:8]
            with open(path) as fh:
                for line in fh:
                    line = line.strip()
                    if not line:
                        continue
                    try:
                        rec = json.loads(line)
                    except json.JSONDecodeError:
                        continue
                    coin = rec.get("coin")
                    for candle in rec.get("candles", []):
                        try:
                            closes[(day, coin, int(candle["open_time"]))] = float(candle["close"])
                        except (KeyError, ValueError, TypeError):
                            continue
    return closes


def candle_label(closes, ts, coin, price):
    """UP/DOWN from the close of the 4th completed 15m bar after the last one closed at `ts`."""
    day = ts.strftime("%Y%m%d")
    times = sorted(ot for (d, c, ot) in closes if d == day and c == coin)
    if not times:
        return None
    t_ms = int(ts.timestamp() * 1000)
    completed = [ot for ot in times if ot + 15 * 60 * 1000 <= t_ms]
    if not completed:
        return None
    later = [ot for ot in times if ot > completed[-1]]
    if len(later) < 4:
        return None
    close = closes.get((day, coin, later[3]))
    if close is None or close == price:
        return None
    return "UP" if close > price else "DOWN"


def direction_state(state, coin):
    """Mirror PerceptionState::for_direction: one coin, no book."""
    row = next((r for r in state.get("tape", []) if r.get("coin") == coin), None)
    if row is None or coin not in state.get("marks", {}):
        return None, None
    news = [h for h in state.get("news", []) if coin.lower() in h.lower()][:3]
    out = {
        "marks": {coin: state["marks"][coin]},
        "tape": [row],
        "news": news,
    }
    price = float(state["marks"][coin])
    return out, price


def future_record(recs, i, t):
    """The archived board closest to t+60m, inside the acceptance window."""
    target = t + HORIZON
    best = None
    best_err = None
    for j in range(i + 1, len(recs)):
        gap = recs[j][0] - t
        if gap > MAX_GAP:
            break
        if gap < MIN_GAP:
            continue
        err = abs((recs[j][0] - target).total_seconds())
        if best_err is None or err < best_err:
            best, best_err = recs[j], err
    return best


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--out", default="data/gate-v2-train.jsonl")
    ap.add_argument("--horizon-min", type=int, default=60)
    ap.add_argument("--dedupe", action="store_true", default=True)
    ap.add_argument("--no-dedupe", dest="dedupe", action="store_false")
    ap.add_argument("--min-spacing-min", type=int, default=60,
                    help="minimum minutes between accepted board ticks (0 = every tick)")
    ap.add_argument("--label-source", choices=["future", "candle"], default="candle")
    args = ap.parse_args()

    recs = parse_records([
        "data/market-live/perception-*.jsonl",
        "data/market-paper/perception-*.jsonl",
    ])
    print(f"archived board ticks with state: {len(recs)}", file=sys.stderr)
    closes = load_candle_closes(["data/market-live/candles-*.jsonl"]) \
        if args.label_source == "candle" else {}

    question = {
        "gate_v2": {
            "type": "choice",
            "instructions": (
                "Forecast: over the next 4 completed 15m bars (60 minutes), "
                "which way does this coin close move relative to the current "
                "mid-price? The state contains 1h/15m/5m/1m structure, volume, "
                "and flow."
            ),
            "criteria": {
                "UP": {"description": "close > mid-price"},
                "DOWN": {"description": "close < mid-price"},
            },
        }
    }

    rows = []
    seen = set()
    counts = Counter()
    matched = 0
    last_accepted = None
    spacing = dt.timedelta(minutes=args.min_spacing_min)
    for i, (ts, state) in enumerate(recs):
        if spacing and last_accepted is not None and ts - last_accepted < spacing:
            counts["spacing_skip"] += 1
            continue
        fut = future_record(recs, i, ts)
        if fut is None and not closes:
            counts["no_future_tick"] += 1
            continue
        matched += 1
        last_accepted = ts
        fut_marks = fut[1].get("marks", {}) if fut else {}
        for tape_row in state.get("tape", []):
            coin = tape_row["coin"]
            if coin not in fut_marks and not closes:
                counts["coin_missing_future_mark"] += 1
                continue
            dstate, price = direction_state(state, coin)
            if dstate is None:
                counts["coin_missing_state"] += 1
                continue
            label = None
            if closes:
                label = candle_label(closes, ts, coin, price)
                if label is None:
                    counts["candle_unavailable"] += 1
            if label is None:
                if coin not in fut_marks:
                    counts["coin_missing_future_mark"] += 1
                    continue
                future_price = float(fut_marks[coin])
                if future_price == price:
                    counts["flat"] += 1
                    continue
                label = "UP" if future_price > price else "DOWN"
            state_str = json.dumps(dstate, separators=(",", ":"), ensure_ascii=False)
            if args.dedupe:
                if state_str in seen:
                    counts["duplicate_state"] += 1
                    continue
                seen.add(state_str)
            rows.append({
                "state": state_str,
                "ts": ts.isoformat(),
                "questions": question,
                "gold": {"gate_v2": label},
            })
            counts[label] += 1

    with open(args.out, "w") as fh:
        for row in rows:
            fh.write(json.dumps(row, ensure_ascii=False) + "\n")

    print(f"wrote {len(rows)} rows to {args.out}", file=sys.stderr)
    print(f"matched ticks: {matched}", file=sys.stderr)
    print(f"label mix: {dict(counts)}", file=sys.stderr)


if __name__ == "__main__":
    main()
