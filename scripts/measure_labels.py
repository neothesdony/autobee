#!/usr/bin/env python3
"""Measure what the perception label predicted, absolute and versus BTC.

Read-only. Joins every `perception` answer in the live journal to 5m klines and
reports the signed forward return per label and horizon. A cycle is the
statistical unit: its ten coins are one decision, not ten, so every block
reports both the per-answer mean and the per-cycle mean.

The signed return and the excess over BTC answer different questions. A label
can lose money in absolute terms while picking the better of two coins, and a
long-only label can look flat while the market fell. Both numbers are printed
because the next decision -- keep the side, fix its one-sidedness, drop it --
depends on which one is positive.

Two blocks diagnose the number the card shows:

- **calibration** buckets P(label) by its predicted value and prints the
  realised hit rate and Brier score in each bucket. A useful confidence rises
  with the bucket; a flat or falling one is the inversion measured on
  2026-11-19, and the card withholds that number until it is fixed.
- **--by-regime** splits every horizon by BTC's prior 4h direction, so a
  falling-market beta and a bad coin selection are not read as the same thing.

Usage:
    python3 scripts/measure_labels.py                 # demo venue, 30-cycle gate
    python3 scripts/measure_labels.py --base mainnet
    python3 scripts/measure_labels.py --gate 40 --btc BTCUSDT
    python3 scripts/measure_labels.py --by-regime
"""
from __future__ import annotations

import argparse
import json
import os
import re
import sqlite3
import sys
import urllib.request
from collections import defaultdict
from dataclasses import dataclass

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
DB = os.path.join(ROOT, "data", "autobees.sqlite")

BASES = {
    "demo": "https://demo-fapi.binance.com",
    "mainnet": "https://fapi.binance.com",
}

BAR_MS = 300_000
HORIZONS = [(900, "15m"), (3600, "1h"), (14400, "4h")]
LABELS = ("LONG", "SHORT")
CONVICT = 0.80
# The number the card prints is P(label), the `conviction` field. The
# `confidence` field is the Choice's own entropy concentration and is a
# different quantity; the card does not show it.
BUCKETS = [(0.50, 0.60), (0.60, 0.70), (0.70, 0.80), (0.80, 0.90), (0.90, 1.01)]

ANSWER = re.compile(
    r"recommendation=(LONG|SHORT|HOLD) conviction=([0-9.]+) confidence=([0-9.]+)"
)


@dataclass(frozen=True)
class Answer:
    ts: int
    coin: str
    label: str
    conviction: float


@dataclass(frozen=True)
class Sample:
    """One answer's realised return at one horizon."""

    signed: float
    excess: float | None
    cycle: int
    label: str
    conviction: float


def resolve_base(value: str) -> str:
    if value in BASES:
        return BASES[value]
    if value.startswith(("http://", "https://")):
        return value.rstrip("/")
    raise SystemExit(f"unknown --base {value!r}: use demo, mainnet, or a URL")


def load_answers(db: str) -> list[Answer]:
    con = sqlite3.connect(f"file:{db}?mode=ro", uri=True, timeout=10)
    try:
        rows = con.execute(
            "SELECT ts, coin, text FROM queen_journal "
            "WHERE kind='perception' AND mode='live' AND coin IS NOT NULL"
        ).fetchall()
    finally:
        con.close()
    answers = []
    for ts, coin, text in rows:
        match = ANSWER.search(text or "")
        if match:
            answers.append(
                Answer(int(ts), coin, match.group(1), float(match.group(2)))
            )
    return answers


def klines(base: str, coin: str, start_ms: int) -> list[tuple[int, float]]:
    """(open_time, close) for 5m bars from `start_ms`, or [] on failure."""
    url = f"{base}/fapi/v1/klines?symbol={coin}&interval=5m&startTime={start_ms}&limit=1000"
    try:
        with urllib.request.urlopen(url, timeout=10) as response:
            raw = json.load(response)
        return [(int(bar[0]), float(bar[4])) for bar in raw]
    except (OSError, ValueError, TypeError, KeyError, IndexError) as err:
        print(f"skip {coin}: {err}", file=sys.stderr)
        return []


def price_at(bars: list[tuple[int, float]], at_ms: int) -> float | None:
    """Close of the last bar whose open is at or before `at_ms`."""
    low, high, best = 0, len(bars) - 1, None
    while low <= high:
        mid = (low + high) // 2
        if bars[mid][0] <= at_ms:
            best = mid
            low = mid + 1
        else:
            high = mid - 1
    return bars[best][1] if best is not None else None


def bp(value: float) -> str:
    return f"{value * 1e4:+.1f}bp"


def pct(value: float) -> str:
    return f"{value:.0%}"


def summarize(samples: list[Sample], indent: str = "") -> str:
    """One report line: per-answer means, then the same aggregated per cycle."""
    if not samples:
        return f"{indent}no complete windows"
    signed_vals = [s.signed for s in samples]
    excess_vals = [s.excess for s in samples if s.excess is not None]
    per_cycle_signed: dict[int, list[float]] = defaultdict(list)
    per_cycle_excess: dict[int, list[float]] = defaultdict(list)
    for sample in samples:
        per_cycle_signed[sample.cycle].append(sample.signed)
        if sample.excess is not None:
            per_cycle_excess[sample.cycle].append(sample.excess)
    cycle_signed = [sum(v) / len(v) for v in per_cycle_signed.values()]
    cycle_excess = [sum(v) / len(v) for v in per_cycle_excess.values()]

    parts = [
        f"{indent}answers={len(signed_vals)} cycles={len(cycle_signed)}",
        f"absolute={bp(sum(signed_vals) / len(signed_vals))}",
        f"cycle-absolute={bp(sum(cycle_signed) / len(cycle_signed))}",
    ]
    if excess_vals:
        parts += [
            f"excess={bp(sum(excess_vals) / len(excess_vals))}",
            f"cycle-excess={bp(sum(cycle_excess) / len(cycle_excess))}",
        ]
    else:
        parts += ["excess=n/a", "cycle-excess=n/a"]
    hit = sum(1 for v in signed_vals if v > 0) / len(signed_vals)
    cycle_hit = sum(1 for v in cycle_signed if v > 0) / len(cycle_signed)
    parts += [f"hit={pct(hit)}", f"cycle-hit={pct(cycle_hit)}"]
    return " ".join(parts)


def block(title: str, samples: list[Sample]) -> None:
    print(f"{title} {summarize(samples)}")


def calibration_block(name: str, samples: list[Sample]) -> None:
    """Predicted P(label) against realised hit rate, per bucket.

    A monotone rising hit rate is the signal a confidence number is worth
    showing. A flat or falling one is the inversion measured on 2026-11-19:
    the card was showing a probability that did not predict its own outcome.
    """
    print(f"{name} calibration (P(label) -> hit):")
    for low, high in BUCKETS:
        bucket = [s for s in samples if low <= s.conviction < high]
        if not bucket:
            continue
        hits = sum(1 for s in bucket if s.signed > 0) / len(bucket)
        mean_p = sum(s.conviction for s in bucket) / len(bucket)
        brier = sum((s.conviction - (1.0 if s.signed > 0 else 0.0)) ** 2 for s in bucket) / len(bucket)
        print(
            f"  {low:.2f}-{min(high, 1.0):.2f}: n={len(bucket):4d} "
            f"hit={pct(hits):>4} mean_p={mean_p:.2f} brier={brier:.3f}"
        )


def measure(answers: list[Answer], cache: dict[str, list[tuple[int, float]]], btc: list[tuple[int, float]]):
    """Group every answer's complete-window returns by horizon."""
    measured: dict[str, list[Sample]] = {name: [] for _, name in HORIZONS}
    last_close_ms = btc[-1][0] + BAR_MS if btc else 0
    for answer in answers:
        if answer.label not in LABELS:
            continue
        bars = cache.get(answer.coin) or []
        if not bars:
            continue
        entry = price_at(bars, answer.ts * 1000)
        if entry is None or entry <= 0:
            continue
        btc_entry = price_at(btc, answer.ts * 1000) if btc else None
        sign = 1.0 if answer.label == "LONG" else -1.0
        for secs, name in HORIZONS:
            target = (answer.ts + secs) * 1000
            if bars[-1][0] + BAR_MS < target:
                continue
            if btc and (last_close_ms < target or btc_entry is None or btc_entry <= 0):
                continue
            exit_px = price_at(bars, target)
            if exit_px is None:
                continue
            signed_ret = sign * (exit_px / entry - 1.0)
            excess = None
            if btc:
                btc_exit = price_at(btc, target)
                if btc_exit is not None:
                    excess = signed_ret - sign * (btc_exit / btc_entry - 1.0)
            measured[name].append(
                Sample(signed_ret, excess, answer.ts, answer.label, answer.conviction)
            )
    return measured


def btc_regime(btc: list[tuple[int, float]], ts: int) -> str | None:
    """`up`/`down` for BTC's 4h return ending at `ts`, or None if unreadable."""
    now = price_at(btc, ts * 1000)
    prior = price_at(btc, (ts - 14_400) * 1000)
    if now is None or prior is None or prior <= 0:
        return None
    return "up" if now >= prior else "down"


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--db", default=DB, help="journal database (read-only)")
    parser.add_argument(
        "--base", default="demo", help="demo, mainnet, or an absolute API base"
    )
    parser.add_argument("--btc", default="BTCUSDT", help="benchmark symbol")
    parser.add_argument("--gate", type=int, default=30, help="1h cycles needed")
    parser.add_argument(
        "--by-regime",
        action="store_true",
        help="split each horizon by BTC's prior 4h direction",
    )
    args = parser.parse_args()

    db = os.path.abspath(args.db)
    base = resolve_base(args.base)
    gate = max(args.gate, 1)

    answers = load_answers(db)
    labels = {
        label: sum(1 for a in answers if a.label == label)
        for label in (*LABELS, "HOLD")
    }
    print(
        f"db={db} base={base} answers={len(answers)} "
        f"cycles={len({a.ts for a in answers})} labels={labels}"
    )
    if not answers:
        print(f"gate: 1h cycles=0/{gate}")
        return 2

    start_ms = (min(a.ts for a in answers) - 3600) * 1000
    cache = {coin: klines(base, coin, start_ms) for coin in sorted({a.coin for a in answers} | {args.btc})}
    btc = cache.get(args.btc) or []
    if not btc:
        print(f"no benchmark bars for {args.btc}; excess is not measured", file=sys.stderr)

    measured = measure(answers, cache, btc)
    for _secs, name in HORIZONS:
        samples = measured[name]
        block(name, samples)
        for label in LABELS:
            block(f"  {name} {label}", [s for s in samples if s.label == label])
        block(
            f"{name} conviction>={CONVICT:.2f}",
            [s for s in samples if s.conviction >= CONVICT],
        )
        block(
            f"{name} conviction<{CONVICT:.2f}",
            [s for s in samples if s.conviction < CONVICT],
        )
        calibration_block(name, samples)
        print()

    if args.by_regime:
        for _secs, name in HORIZONS:
            if name not in ("1h", "4h"):
                continue
            for regime in ("up", "down"):
                block(
                    f"{name} btc-4h-{regime}",
                    [
                        s
                        for s in measured[name]
                        if btc_regime(btc, s.cycle) == regime
                    ],
                )
        print()

    ready = len({s.cycle for s in measured["1h"]})
    print(f"gate: 1h cycles={ready}/{gate}")
    return 0 if ready >= gate else 2


if __name__ == "__main__":
    raise SystemExit(main())
