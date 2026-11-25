#!/usr/bin/env python3
"""v27 measurement sweep — reproduces v26, then tests the v27 changes.

Run from the repo root:  python3 scripts/measure_v27_sweep.py

Data: cached Binance 1m klines at
data/research/strategy/*-1m-1794268800000-1795478400000.jsonl (2026-11-09..24).

Reproduction gate: floor 0.5% + 5m freshness + regime must print
31 trades / 35% win / +49.8R before any sweep is trusted.

The primitives are self-contained copies of the harness the v26 change doc
names (/tmp/v26_measure.py), so this script survives that file.
This is measurement code; it does not touch the engine.
"""
import glob
import json
import sys

FEE = 0.0015


def load(path):
    out = []
    with open(path) as fh:
        for line in fh:
            line = line.strip()
            if not line:
                continue
            c = json.loads(line)
            out.append((int(c["open_time"]), float(c["open"]), float(c["high"]),
                        float(c["low"]), float(c["close"])))
    out.sort()
    return out


def resample(bars, ms):
    out = []
    for t, o, h, l, c in bars:
        b = t - t % ms
        if out and out[-1][0] == b:
            out[-1][2] = max(out[-1][2], h)
            out[-1][3] = min(out[-1][3], l)
            out[-1][4] = c
        else:
            out.append([b, o, h, l, c])
    return out


def ema_series(vals, p):
    if len(vals) < p:
        return [None] * len(vals)
    k = 2 / (p + 1)
    e = sum(vals[:p]) / p
    out = [None] * (p - 1) + [e]
    for v in vals[p:]:
        e += (v - e) * k
        out.append(e)
    return out


def wilder_atr(bars, p=14):
    trs = []
    out = [None]
    for i in range(1, len(bars)):
        h, l, pc = bars[i][2], bars[i][3], bars[i - 1][4]
        trs.append(max(h - l, abs(h - pc), abs(l - pc)))
        if len(trs) == p:
            out.append(sum(trs) / p)
        elif len(trs) > p:
            out.append((out[-1] * (p - 1) + trs[-1]) / p)
        else:
            out.append(None)
    return out


def report(label, trades):
    if not trades:
        print(f"{label:32s} n=0")
        return
    rs = [x[2] for x in trades]
    wins = sum(1 for r in rs if r > 0)
    print(f"{label:32s} n={len(rs):3d} win={wins/len(rs)*100:4.0f}% "
          f"sumR={sum(rs):+6.1f} avgR={sum(rs)/len(rs):+.2f} "
          f"stops={sum(1 for x in trades if x[3]=='stop')} "
          f"targets={sum(1 for x in trades if x[3]=='target')}")

RR = 6.96
FLOOR = 0.005
LOWER_LOW_BARS = 40


def build(path):
    bars = load(path)
    b5 = resample(bars, 300_000)
    c5 = [b[4] for b in b5]
    f5, s5 = ema_series(c5, 10), ema_series(c5, 30)
    a5 = wilder_atr(b5, 14)
    b1h = resample(bars, 3_600_000)
    c1h = [b[4] for b in b1h]
    l1h = [b[3] for b in b1h]
    e1h = ema_series(c1h, 20)
    e50 = ema_series(c1h, 50)
    c1 = [b[4] for b in bars]
    f1, s1 = ema_series(c1, 10), ema_series(c1, 30)

    age1 = [None] * len(bars)
    side = [None] * len(bars)
    last = 0
    for i in range(1, len(bars)):
        if None in (f1[i], s1[i], f1[i - 1], s1[i - 1]):
            continue
        if (f1[i - 1] - s1[i - 1]) * (f1[i] - s1[i]) < 0:
            last = i
        age1[i] = i - last if last else None
        side[i] = 1 if f1[i] > s1[i] else -1

    age5 = [None] * len(b5)
    last5 = 0
    for i in range(1, len(b5)):
        if None in (f5[i], s5[i], f5[i - 1], s5[i - 1]):
            continue
        if (f5[i - 1] - s5[i - 1]) * (f5[i] - s5[i]) < 0:
            last5 = i
        age5[i] = i - last5 if last5 else None

    return dict(bars=bars, b5=b5, f5=f5, s5=s5, a5=a5, b1h=b1h, c1h=c1h,
                l1h=l1h, e1h=e1h, e50=e50, age1=age1, age5=age5, side=side)


def lower_low_streak(l1h, j):
    n = 0
    k = j
    while k >= 1 and j - k < LOWER_LOW_BARS and l1h[k] < l1h[k - 1]:
        n += 1
        k -= 1
    return n


def run(symbol, st, floor=FLOOR, fresh5=True, regime=True, rr=RR,
        max_stop=1.0, slope_flat=None, dist_flat=None, block_longs=True,
        ema50_veto=False):
    bars, b5, f5, s5, a5 = st["bars"], st["b5"], st["f5"], st["s5"], st["a5"]
    b1h, c1h, l1h, e1h = st["b1h"], st["c1h"], st["l1h"], st["e1h"]
    age1, age5, side = st["age1"], st["age5"], st["side"]
    e50 = st.get("e50")

    trades = []
    pos = None
    j5 = 0
    j1h = 0
    for i, (t, o, h, l, c) in enumerate(bars):
        while j5 + 1 < len(b5) and b5[j5 + 1][0] + 300_000 <= t:
            j5 += 1
        while j1h + 1 < len(b1h) and b1h[j1h + 1][0] + 3_600_000 <= t:
            j1h += 1

        if pos:
            sd, en, stp, tp = pos
            hit_stop = l <= stp if sd > 0 else h >= stp
            hit_tp = h >= tp if sd > 0 else l <= tp
            if hit_stop or hit_tp:
                px = stp if hit_stop else tp
                r = sd * (px - en) / abs(en - stp) - FEE / (abs(en - stp) / en)
                trades.append((symbol, sd, r, "stop" if hit_stop else "target"))
                pos = None

        if pos or age1[i] is None or age1[i] > 4:
            continue
        if f5[j5] is None or s5[j5] is None:
            continue
        pair = 1 if f5[j5] > s5[j5] else -1
        if side[i] != pair:
            continue
        if fresh5 and (age5[j5] is None or age5[j5] > 4):
            continue

        if regime:
            if j1h == 0 or e1h[j1h] is None or e1h[j1h - 1] is None or e1h[j1h - 1] == 0:
                continue
            slope_pct = (e1h[j1h] - e1h[j1h - 1]) / e1h[j1h - 1] * 100.0
            dist_pct = (c1h[j1h] - e1h[j1h]) / e1h[j1h] * 100.0
            if slope_flat is not None and abs(slope_pct) < slope_flat and abs(dist_pct) < dist_flat:
                continue
            reg = 1 if (c1h[j1h] > e1h[j1h] and e1h[j1h] > e1h[j1h - 1]) else (
                -1 if (c1h[j1h] < e1h[j1h] and e1h[j1h] < e1h[j1h - 1]) else 0)
            if reg != side[i]:
                continue

        if block_longs and side[i] > 0 and lower_low_streak(l1h, j1h) >= 2:
            continue
        if ema50_veto and side[i] > 0 and e50 is not None and e50[j1h] is not None and c1h[j1h] < e50[j1h]:
            continue

        atr = a5[j5]
        if atr is None or atr <= 0:
            continue
        stop_dist = 2 * atr
        frac = stop_dist / c
        if frac < floor or frac > max_stop:
            continue
        pos = (side[i], c, c - side[i] * stop_dist, c + side[i] * stop_dist * rr)

    if pos:
        sd, en, stp, tp = pos
        r = sd * (bars[-1][4] - en) / abs(en - stp) - FEE / (abs(en - stp) / en)
        trades.append((symbol, sd, r, "end"))
    return trades


def sweep(states, label, **kw):
    all_t = []
    for sym, st in states.items():
        all_t += run(sym, st, **kw)
    report(label, all_t)
    return all_t


if __name__ == "__main__":
    paths = sorted(glob.glob("data/research/strategy/*-1m-1794268800000-1795478400000.jsonl"))
    states = {p.split("/")[-1].split("-")[0]: build(p) for p in paths}
    print(f"symbols: {sorted(states)}\n")

    print("== reproduction gate ==")
    base = sweep(states, "floor .5 + fresh5 + regime", )
    sweep(states, "floor .7 + fresh5 + regime", floor=0.007)
    sweep(states, "floor .5, no fresh5", fresh5=False)
    sweep(states, "fresh5, no regime, floor .7", regime=False, floor=0.007)
    sweep(states, "no LL block", block_longs=False)

    print("\n== 1. flat-1h-EMA deadband (baseline otherwise) ==")
    for slope in (0.00, 0.02, 0.05, 0.10):
        for dist in (0.00, 0.15, 0.25, 0.50):
            sweep(states, f"flat s<{slope:.2f}% d<{dist:.2f}%",
                  slope_flat=slope, dist_flat=dist)

    print("\n== 2. stop ceiling ==")
    for ceil in (0.50, 0.60, 0.75, 1.00):
        sweep(states, f"stop <= {ceil:.2f}%", max_stop=ceil)

    print("\n== 3. target multiple ==")
    for rr in (2.0, 3.0, 4.0, 5.0, 6.96):
        sweep(states, f"rr={rr}", rr=rr)

    print("\n== 4. per-symbol at baseline ==")
    for sym, st in states.items():
        sweep({sym: st}, f"v26 {sym}")
