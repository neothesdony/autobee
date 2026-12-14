#!/usr/bin/env python3
"""v41 measurement sweep — the 15m reclaim gate and the cross freshness.

Run from the repo root:  python3 scripts/measure_v41_sweep.py

Data: cached Binance 1m klines at
data/research/strategy/*-1m-1794268800000-1795478400000.jsonl (2026-11-09..24),
the same sample the v27 change doc measured on.

This script answers one question: if v41 relaxes the 15m volume multiple and/or
the 1m/5m cross-age limit, what happens to R?

Model, deliberately the same shape as scripts/measure_v27_sweep.py:
  - 1m execution, 5m freshness, 1h regime
  - stop = 2 x ATR14(5m), target = 4R, floor 0.5% of price, 15bp round trip
  - one position at a time per symbol, stop wins ties
Added here: the v9/v40 15m long confirmation —
  close > EMA20(15m), trailing run of rising 15m lows >= 2,
  last completed 15m volume / mean of the 10 before >= volume multiple.

This is measurement code; it does not touch the engine.
"""
import glob
import json

FEE = 0.0015
RR = 4.0
FLOOR = 0.005
MAX_STOP = 1.0
LOWER_LOW_BARS = 40


def load(path):
    out = []
    with open(path) as fh:
        for line in fh:
            line = line.strip()
            if not line:
                continue
            c = json.loads(line)
            out.append((int(c["open_time"]), float(c["open"]), float(c["high"]),
                        float(c["low"]), float(c["close"]), float(c["volume"])))
    out.sort()
    return out


def resample(bars, ms):
    out = []
    for bar in bars:
        t, o, h, l, c = bar[0], bar[1], bar[2], bar[3], bar[4]
        v = bar[5] if len(bar) > 5 else 0.0
        b = t - t % ms
        if out and out[-1][0] == b:
            out[-1][2] = max(out[-1][2], h)
            out[-1][3] = min(out[-1][3], l)
            out[-1][4] = c
            out[-1][5] += v
        else:
            out.append([b, o, h, l, c, v])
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


def higher_low_run(bars):
    """Trailing run of strictly rising completed-bar lows, as the engine counts it."""
    out = [0] * len(bars)
    for i in range(1, len(bars)):
        out[i] = out[i - 1] + 1 if bars[i][3] > bars[i - 1][3] else 0
    return out


def volume_ratio(bars, baseline=10):
    out = [0.0] * len(bars)
    vols = [b[5] for b in bars]
    for i in range(baseline, len(bars)):
        mean = sum(vols[i - baseline:i]) / baseline
        out[i] = vols[i] / mean if mean > 0 else 0.0
    return out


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
    b15 = resample(bars, 900_000)
    c15 = [b[4] for b in b15]
    e15 = ema_series(c15, 20)
    hl15 = higher_low_run(b15)
    vr15 = volume_ratio(b15)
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
                l1h=l1h, e1h=e1h, age1=age1, age5=age5, side=side,
                b15=b15, c15=c15, e15=e15, hl15=hl15, vr15=vr15)


def report(label, trades):
    if not trades:
        print(f"{label:34s} n=  0")
        return trades
    rs = [x[2] for x in trades]
    wins = sum(1 for r in rs if r > 0)
    print(f"{label:34s} n={len(rs):3d} win={wins / len(rs) * 100:4.0f}% "
          f"sumR={sum(rs):+6.1f} avgR={sum(rs) / len(rs):+.2f}")
    return trades


def lower_low_streak(l1h, j):
    n = 0
    k = j
    while k >= 1 and j - k < LOWER_LOW_BARS and l1h[k] < l1h[k - 1]:
        n += 1
        k -= 1
    return n


def run(symbol, st, volume=1.5, age1_max=4, age5_max=4, regime=True):
    bars, b5, f5, s5, a5 = st["bars"], st["b5"], st["f5"], st["s5"], st["a5"]
    b1h, c1h, l1h, e1h = st["b1h"], st["c1h"], st["l1h"], st["e1h"]
    age1, age5, side = st["age1"], st["age5"], st["side"]
    b15, c15, e15 = st["b15"], st["c15"], st["e15"]
    hl15, vr15 = st["hl15"], st["vr15"]

    trades = []
    pos = None
    j5 = j1h = j15 = 0
    for i, (t, _o, h, l, c, _v) in enumerate(bars):
        while j5 + 1 < len(b5) and b5[j5 + 1][0] + 300_000 <= t:
            j5 += 1
        while j1h + 1 < len(b1h) and b1h[j1h + 1][0] + 3_600_000 <= t:
            j1h += 1
        while j15 + 1 < len(b15) and b15[j15 + 1][0] + 900_000 <= t:
            j15 += 1

        if pos:
            sd, en, stp, tp = pos
            hit_stop = l <= stp if sd > 0 else h >= stp
            hit_tp = h >= tp if sd > 0 else l <= tp
            if hit_stop or hit_tp:
                px = stp if hit_stop else tp
                r = sd * (px - en) / abs(en - stp) - FEE / (abs(en - stp) / en)
                trades.append((symbol, sd, r, "stop" if hit_stop else "target"))
                pos = None

        if pos or age1[i] is None or age1[i] > age1_max:
            continue
        if f5[j5] is None or s5[j5] is None:
            continue
        pair = 1 if f5[j5] > s5[j5] else -1
        if side[i] != pair:
            continue
        if age5[j5] is None or age5[j5] > age5_max:
            continue

        if regime:
            if j1h == 0 or e1h[j1h] is None or e1h[j1h - 1] is None or e1h[j1h - 1] == 0:
                continue
            reg = 1 if (c1h[j1h] > e1h[j1h] and e1h[j1h] > e1h[j1h - 1]) else (
                -1 if (c1h[j1h] < e1h[j1h] and e1h[j1h] < e1h[j1h - 1]) else 0)
            if reg != side[i]:
                continue

        if side[i] > 0:
            # The v40 long confirmation, on the last COMPLETED 15m bar.
            if j15 < 1 or e15[j15 - 1] is None:
                continue
            if not (c15[j15 - 1] > e15[j15 - 1]):
                continue
            if hl15[j15 - 1] < 2:
                continue
            if vr15[j15 - 1] < volume:
                continue
            if lower_low_streak(l1h, j1h) >= 2:
                continue

        atr = a5[j5]
        if atr is None or atr <= 0:
            continue
        stop_dist = 2 * atr
        frac = stop_dist / c
        if frac < FLOOR or frac > MAX_STOP:
            continue
        pos = (side[i], c, c - side[i] * stop_dist, c + side[i] * stop_dist * RR)

    if pos:
        sd, en, stp, _tp = pos
        r = sd * (bars[-1][4] - en) / abs(en - stp) - FEE / (abs(en - stp) / en)
        trades.append((symbol, sd, r, "end"))
    return trades


def sweep(states, label, **kw):
    all_t = []
    for sym, st in states.items():
        all_t += run(sym, st, **kw)
    return report(label, all_t)


if __name__ == "__main__":
    paths = sorted(glob.glob("data/research/strategy/*-1m-1794268800000-1795478400000.jsonl"))
    states = {p.split("/")[-1].split("-")[0]: build(p) for p in paths}
    print(f"symbols: {sorted(states)}  sample: 2026-11-09..24\n")

    print("== baseline: what the engine does now (vol 1.5, age 4/4) ==")
    sweep(states, "v40 baseline")

    print("\n== 1. volume multiple (cross 4/4 otherwise) ==")
    for v in (1.5, 1.45, 1.4, 1.35, 1.3, 1.25, 1.2, 1.1, 1.0):
        sweep(states, f"vol>={v:.2f}", volume=v)

    print("\n== 2. cross freshness (vol 1.5 otherwise) ==")
    for a in (4, 5, 6, 8, 10):
        sweep(states, f"1m/5m age<={a}", age1_max=a, age5_max=a)

    print("\n== 3. asymmetric freshness (vol 1.5 otherwise) ==")
    for a1, a5m in ((6, 4), (4, 6), (6, 8), (8, 8)):
        sweep(states, f"1m<={a1} 5m<={a5m}", age1_max=a1, age5_max=a5m)

    print("\n== 4. the two candidate drafts ==")
    sweep(states, "v41-A vol 1.4 age 4/4", volume=1.4)
    sweep(states, "v41-B vol 1.2 age 4/6", volume=1.2, age1_max=4, age5_max=6)
    sweep(states, "v41-C vol 1.5 age 4/6", age5_max=6)

    print("\n== 5. per symbol at baseline vs the loosest draft ==")
    for sym, st in states.items():
        report(f"baseline {sym}", run(sym, st))
        report(f"v41-B   {sym}", run(sym, st, volume=1.2, age1_max=4, age5_max=6))
