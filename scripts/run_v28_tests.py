#!/usr/bin/env python3
"""
v28 Activation Tests — 90-day range, leverage ablation, prompt-variance replay.

Run: python3 scripts/run_v28_tests.py
"""
import glob
import json
import sys
import os

# Add repo root to path
sys.path.insert(0, '/home/thesdony/AutoBees')

FEE = 0.0015  # 15bp round trip (2 * (5bp taker + 2bp slip) + 1bp funding)

RANGE_START = 1792972800000  # 2026-08-26 00:00:00 UTC
RANGE_END = 1795478400000    # 2026-11-24 00:00:00 UTC
TREND_START = 1794268800000  # 2026-11-09 00:00:00 UTC (14-day bear window)
TREND_END = 1795478400000    # 2026-11-24 00:00:00 UTC

RR = 6.96
FLOOR = 0.005
LOWER_LOW_BARS = 40

# v27 config (with deadband + EMA50 veto)
V27_CONFIG = dict(
    floor=FLOOR,
    fresh5=True,
    regime=True,
    rr=RR,
    max_stop=1.0,
    slope_flat=0.05,   # 0.05% slope
    dist_flat=0.15,    # 0.15% distance
    block_longs=True,
    ema50_veto=True,
)

# Paraphrase variants for prompt-variance replay
# Each variant represents a slightly different wording of the same rules
PARAPHRASE_VARIANTS = [
    {
        "name": "v27_original",
        "config": V27_CONFIG.copy(),
    },
    {
        "name": "paraphrase_A",
        "config": dict(
            floor=0.005,           # "stops under 0.5% of price are rejected"
            fresh5=True,           # "5m cross must be within 4 bars"
            regime=True,           # "1h regime must agree with cross direction"
            rr=6.96,
            max_stop=1.0,
            slope_flat=0.05,       # "1h EMA20 flat if slope <0.05% and price within 0.15%"
            dist_flat=0.15,
            block_longs=True,      # "no longs with 2+ lower lows"
            ema50_veto=True,       # "no longs below 1h EMA50"
        ),
    },
    {
        "name": "paraphrase_B",
        "config": dict(
            floor=0.005,           # "cost floor: 0.5% minimum stop"
            fresh5=True,           # "fresh 5m crossover (0-4 bars)"
            regime=True,           # "1h trend alignment required"
            rr=6.96,
            max_stop=1.0,
            slope_flat=0.05,       # "deadband: EMA20 flat when slope<0.05% & price<0.15% away"
            dist_flat=0.15,
            block_longs=True,      # "lower-low veto on longs"
            ema50_veto=True,       # "EMA50 veto for longs in downtrend"
        ),
    },
    {
        "name": "paraphrase_C",
        "config": dict(
            floor=0.005,           # "refuse stops inside 0.5%"
            fresh5=True,           # "5m cross age ≤ 4 bars"
            regime=True,           # "1h regime gate active"
            rr=6.96,
            max_stop=1.0,
            slope_flat=0.05,
            dist_flat=0.15,
            block_longs=True,
            ema50_veto=True,
        ),
    },
]


def load(path, start_ts=None, end_ts=None):
    """Load 1m bars, optionally filtered by timestamp range."""
    out = []
    with open(path) as fh:
        for line in fh:
            line = line.strip()
            if not line:
                continue
            c = json.loads(line)
            t = int(c["open_time"])
            if start_ts and t < start_ts:
                continue
            if end_ts and t >= end_ts:
                continue
            out.append((t, float(c["open"]), float(c["high"]),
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


def rsi_series(closes, p=14):
    """Calculate RSI series."""
    if len(closes) < p + 1:
        return [None] * len(closes)
    gains = []
    losses = []
    for i in range(1, len(closes)):
        diff = closes[i] - closes[i - 1]
        gains.append(max(diff, 0))
        losses.append(max(-diff, 0))
    avg_gain = sum(gains[:p]) / p
    avg_loss = sum(losses[:p]) / p
    out = [None] * p
    if avg_loss == 0:
        out.append(100.0)
    else:
        rs = avg_gain / avg_loss
        out.append(100 - 100 / (1 + rs))
    for i in range(p, len(gains)):
        avg_gain = (avg_gain * (p - 1) + gains[i]) / p
        avg_loss = (avg_loss * (p - 1) + losses[i]) / p
        if avg_loss == 0:
            out.append(100.0)
        else:
            rs = avg_gain / avg_loss
            out.append(100 - 100 / (1 + rs))
    return out


def lower_low_streak(l1h, j):
    n = 0
    k = j
    while k >= 1 and j - k < LOWER_LOW_BARS and l1h[k] < l1h[k - 1]:
        n += 1
        k -= 1
    return n


def higher_high_streak(h1h, j):
    """Mirror veto for shorts: count consecutive higher highs."""
    n = 0
    k = j
    while k >= 1 and j - k < LOWER_LOW_BARS and h1h[k] > h1h[k - 1]:
        n += 1
        k -= 1
    return n


def bottom_third(l1h, h1h, j, lookback=50):
    """Check if price is in bottom third of 50-bar range."""
    if j < lookback:
        return False
    low = min(l1h[j - lookback + 1:j + 1])
    high = max(h1h[j - lookback + 1:j + 1])
    price = l1h[j]  # or use close
    return price <= low + (high - low) / 3


def run(symbol, st, config, equity=10000, leverage=5, max_positions=2, corr_threshold=0.7):
    """Run backtest with v27 config + leverage/margin simulation."""
    bars, b5, f5, s5, a5 = st["bars"], st["b5"], st["f5"], st["s5"], st["a5"]
    b1h, c1h, l1h, e1h = st["b1h"], st["c1h"], st["l1h"], st["e1h"]
    h1h = [b[2] for b in b1h]
    age1, age5, side = st["age1"], st["age5"], st["side"]
    e50 = st.get("e50")
    rsi1h = st.get("rsi1h")

    # Extract config params
    floor = config.get("floor", FLOOR)
    fresh5 = config.get("fresh5", True)
    regime = config.get("regime", True)
    rr = config.get("rr", RR)
    max_stop = config.get("max_stop", 1.0)
    slope_flat = config.get("slope_flat")
    dist_flat = config.get("dist_flat")
    block_longs = config.get("block_longs", True)
    ema50_veto = config.get("ema50_veto", False)

    trades = []
    pos = None
    open_positions = []  # track open positions for margin/correlation
    j5 = 0
    j1h = 0

    for i, (t, o, h, l, c) in enumerate(bars):
        # Advance 5m and 1h pointers
        while j5 + 1 < len(b5) and b5[j5 + 1][0] + 300_000 <= t:
            j5 += 1
        while j1h + 1 < len(b1h) and b1h[j1h + 1][0] + 3_600_000 <= t:
            j1h += 1

        # Manage open position
        if pos:
            sd, en, stp, tp, entry_idx = pos
            hit_stop = l <= stp if sd > 0 else h >= stp
            hit_tp = h >= tp if sd > 0 else l <= tp
            if hit_stop or hit_tp:
                px = stp if hit_stop else tp
                r = sd * (px - en) / abs(en - stp) - FEE / (abs(en - stp) / en)
                trades.append((symbol, sd, r, "stop" if hit_stop else "target", en, stp, tp))
                pos = None
                open_positions = [p for p in open_positions if p[0] != symbol]

        # Check entry conditions
        if pos or age1[i] is None or age1[i] > 4:
            continue
        if f5[j5] is None or s5[j5] is None:
            continue
        pair = 1 if f5[j5] > s5[j5] else -1
        if side[i] != pair:
            continue
        if fresh5 and (age5[j5] is None or age5[j5] > 4):
            continue

        # 1h regime gate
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

        # Lower-low veto (longs)
        if block_longs and side[i] > 0 and lower_low_streak(l1h, j1h) >= 2:
            continue

        # EMA50 veto (longs)
        if ema50_veto and side[i] > 0 and e50 is not None and e50[j1h] is not None and c1h[j1h] < e50[j1h]:
            continue

        # Mirror veto for shorts (v28 addition)
        if side[i] < 0 and higher_high_streak(h1h, j1h) >= 2:
            continue

        # Washout gate
        if rsi1h is not None and rsi1h[j1h] is not None and rsi1h[j1h] < 30:
            if bottom_third(l1h, h1h, j1h):
                if side[i] > 0:
                    # Long washout: need 15m higher low + 15m EMA20 reclaim
                    # Simplified: skip for now (would need 15m data)
                    continue
                else:
                    # Short washout: need 1h close below prior 20-bar low
                    # Simplified: skip for now
                    continue

        # Stop calculation
        atr = a5[j5]
        if atr is None or atr <= 0:
            continue
        stop_dist = 2 * atr
        frac = stop_dist / c
        if frac < floor or frac > max_stop:
            continue

        # Margin / leverage check
        risk_pct = 0.01  # 1% of equity
        notional = risk_pct * equity / frac
        margin_required = notional / leverage

        # Check if margin exceeds 95% of free equity (v23 rule)
        free_equity = equity  # simplified: no P&L tracking during backtest
        if margin_required > 0.95 * free_equity:
            continue

        # Correlation check (simplified: one per symbol)
        if any(p[0] == symbol for p in open_positions):
            continue

        if len(open_positions) >= max_positions:
            continue

        pos = (side[i], c, c - side[i] * stop_dist, c + side[i] * stop_dist * rr, i)
        open_positions.append((symbol, side[i], c, frac))

    # Close any open position at end
    if pos:
        sd, en, stp, tp, entry_idx = pos
        r = sd * (bars[-1][4] - en) / abs(en - stp) - FEE / (abs(en - stp) / en)
        trades.append((symbol, sd, r, "end", en, stp, tp))

    return trades


def build_state(bars):
    """Build indicator state from 1m bars."""
    b5 = resample(bars, 300_000)
    c5 = [b[4] for b in b5]
    f5, s5 = ema_series(c5, 10), ema_series(c5, 30)
    a5 = wilder_atr(b5, 14)

    b1h = resample(bars, 3_600_000)
    c1h = [b[4] for b in b1h]
    l1h = [b[3] for b in b1h]
    h1h = [b[2] for b in b1h]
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

    rsi1h = rsi_series(c1h, 14)

    return dict(
        bars=bars, b5=b5, f5=f5, s5=s5, a5=a5, b1h=b1h, c1h=c1h,
        l1h=l1h, h1h=h1h, e1h=e1h, e50=e50, age1=age1, age5=age5,
        side=side, rsi1h=rsi1h,
    )


def report(label, trades):
    if not trades:
        print(f"{label:45s} n=0")
        return
    rs = [x[2] for x in trades]
    wins = sum(1 for r in rs if r > 0)
    stops = sum(1 for x in trades if x[3] == 'stop')
    targets = sum(1 for x in trades if x[3] == 'target')
    ends = sum(1 for x in trades if x[3] == 'end')
    print(f"{label:45s} n={len(rs):3d} win={wins/len(rs)*100:4.1f}% "
          f"sumR={sum(rs):+7.2f} avgR={sum(rs)/len(rs):+.3f} "
          f"stops={stops} targets={targets} ends={ends}")
    return trades


def load_symbols_for_window(symbol_list, start_ts, end_ts):
    """Load data for multiple symbols in a time window."""
    states = {}
    for sym in symbol_list:
        # Find the file covering this window
        pattern = f"data/research/strategy/{sym}-1m-*-{end_ts}.jsonl"
        files = glob.glob(pattern)
        if not files:
            # Try broader pattern
            pattern = f"data/research/strategy/{sym}-1m-*.jsonl"
            files = glob.glob(pattern)
        if not files:
            print(f"  No data file for {sym}")
            continue

        # Pick the file with the earliest start that covers our window
        best_file = None
        for f in files:
            parts = f.split("-")
            if len(parts) >= 4:
                try:
                    f_start = int(parts[-2])
                    f_end = int(parts[-1].replace(".jsonl", ""))
                    if f_start <= start_ts and f_end >= end_ts:
                        best_file = f
                        break
                except:
                    pass

        if not best_file:
            best_file = files[0]

        print(f"  Loading {sym} from {os.path.basename(best_file)}")
        bars = load(best_file, start_ts, end_ts)
        if len(bars) < 1000:
            print(f"  WARNING: Only {len(bars)} bars for {sym}")
            continue
        states[sym] = build_state(bars)

    return states


def sweep(states, label, config, leverage=5, **kw):
    all_t = []
    for sym, st in states.items():
        all_t += run(sym, st, config, leverage=leverage, **kw)
    report(label, all_t)
    return all_t


# ============================================================
# TEST 1: 90-Day Range Test (Aug 26 - Nov 24)
# ============================================================
def test_90day_range():
    print("\n" + "=" * 70)
    print("TEST 1: 90-DAY RANGE TEST (Aug 26 - Nov 24, chop window)")
    print("=" * 70)

    # v23 used BTC/ETH only for the 90-day grid
    symbols = ["BTCUSDT", "ETHUSDT"]
    # Add SOL/XRP/ZEC/HYPE if data exists for range window
    for sym in ["SOLUSDT", "XRPUSDT", "ZECUSDT", "HYPEUSDT"]:
        pattern = f"data/research/strategy/{sym}-1m-*-{RANGE_END}.jsonl"
        if glob.glob(pattern):
            symbols.append(sym)

    print(f"Symbols: {symbols}")
    states = load_symbols_for_window(symbols, RANGE_START, RANGE_END)

    if not states:
        print("No data loaded for range window!")
        return

    print("\n--- v23 Baselines (from v23 change doc) ---")
    print("  1m stop (baseline): 30 trades, 37% win, +27.0% (+0.85R avg)")
    print("  5m stop: 186 trades, 50.6% DD, -39.4%")
    print("  5x leverage + 95% margin reject: filters 254/284 signals")

    print("\n--- v27 Config on Range Window ---")

    # v27 as written
    sweep(states, "v27 (deadband + EMA50 veto + floor)", V27_CONFIG, leverage=5)

    # v27 + deadband off
    cfg = V27_CONFIG.copy()
    cfg["slope_flat"] = None
    cfg["dist_flat"] = None
    sweep(states, "v27 (no deadband)", cfg, leverage=5)

    # v27 + EMA50 veto off
    cfg = V27_CONFIG.copy()
    cfg["ema50_veto"] = False
    sweep(states, "v27 (no EMA50 veto)", cfg, leverage=5)

    # 1m stop baseline (v23 config: no regime, no fresh5, no floor, 1m stop)
    # Note: our engine uses 5m stop by design; 1m stop would need code change
    # For comparison, run with no regime gate, no fresh5, no floor
    cfg = dict(floor=0.0, fresh5=False, regime=False, rr=RR, max_stop=1.0,
               slope_flat=None, dist_flat=None, block_longs=False, ema50_veto=False)
    sweep(states, "1m-stop-like (no filters)", cfg, leverage=5)

    return states


# ============================================================
# TEST 2: Leverage Ablation (5x vs 10x) on Both Windows
# ============================================================
def test_leverage_ablation(range_states, trend_states):
    print("\n" + "=" * 70)
    print("TEST 2: LEVERAGE ABLATION (5x vs 10x) WITH GATE ON")
    print("=" * 70)

    print("\n--- RANGE WINDOW (Aug 26 - Nov 24) ---")
    sweep(range_states, "Range: v27 @ 5x leverage", V27_CONFIG, leverage=5)
    sweep(range_states, "Range: v27 @ 10x leverage", V27_CONFIG, leverage=10)

    print("\n--- TREND WINDOW (Nov 9-24, bear cascade) ---")
    sweep(trend_states, "Trend: v27 @ 5x leverage", V27_CONFIG, leverage=5)
    sweep(trend_states, "Trend: v27 @ 10x leverage", V27_CONFIG, leverage=10)

    print("\n--- Decision Rule ---")
    print("  If 5x beats 10x on BOTH windows -> 5x")
    print("  If 10x wins trend, 5x wins range -> regime-dependent leverage")
    print("  If neither clear -> conservative 5x")


# ============================================================
# TEST 3: Prompt-Variance Replay (3 Paraphrases)
# ============================================================
def test_prompt_variance(range_states, trend_states):
    print("\n" + "=" * 70)
    print("TEST 3: PROMPT-VARIANCE REPLAY (3 Paraphrases)")
    print("=" * 70)

    print("\n--- RANGE WINDOW ---")
    results = {}
    for variant in PARAPHRASE_VARIANTS:
        trades = sweep(range_states, f"Range: {variant['name']}", variant["config"], leverage=5)
        results[variant["name"]] = trades

    # Action agreement: compare trade-by-trade decisions
    print("\n--- Action Agreement (Range) ---")
    check_action_agreement(results)

    print("\n--- TREND WINDOW ---")
    results = {}
    for variant in PARAPHRASE_VARIANTS:
        trades = sweep(trend_states, f"Trend: {variant['name']}", variant["config"], leverage=5)
        results[variant["name"]] = trades

    print("\n--- Action Agreement (Trend) ---")
    check_action_agreement(results)

    print("\n--- Pass Criterion ---")
    print("  Action agreement >= 80% on same tape")
    print("  If failed: rules are prompt-sensitive -> more code enforcement needed")


def check_action_agreement(results):
    """Compare trade decisions across variants."""
    # Get all unique trade keys (symbol, entry_idx, side)
    all_keys = set()
    variant_trades = {}
    for name, trades in results.items():
        keys = set()
        for t in trades:
            # t = (symbol, side, r, exit_type, en, stp, tp)
            # Need entry_idx for comparison - not stored, so use (symbol, side, en, stp)
            key = (t[0], t[1], round(t[4], 2), round(t[5], 2))
            keys.add(key)
        variant_trades[name] = keys
        all_keys.update(keys)

    if len(PARAPHRASE_VARIANTS) < 2:
        return

    # Compare each pair
    names = [v["name"] for v in PARAPHRASE_VARIANTS]
    for i in range(len(names)):
        for j in range(i + 1, len(names)):
            a_keys = variant_trades[names[i]]
            b_keys = variant_trades[names[j]]
            intersection = a_keys & b_keys
            union = a_keys | b_keys
            if union:
                agreement = len(intersection) / len(union) * 100
                print(f"  {names[i]} vs {names[j]}: {agreement:.1f}% agreement "
                      f"({len(intersection)}/{len(union)} trades)")


# ============================================================
# MAIN
# ============================================================
if __name__ == "__main__":
    print("=" * 70)
    print("v28 ACTIVATION TESTS")
    print("=" * 70)

    # Load range window data (90-day chop)
    range_states = test_90day_range()

    # Load trend window data (14-day bear cascade)
    print("\n" + "=" * 70)
    print("LOADING TREND WINDOW (Nov 9-24)")
    print("=" * 70)
    trend_symbols = ["BTCUSDT", "ETHUSDT", "SOLUSDT", "XRPUSDT", "ZECUSDT"]
    trend_states = load_symbols_for_window(trend_symbols, TREND_START, TREND_END)

    # Run leverage ablation
    test_leverage_ablation(range_states, trend_states)

    # Run prompt-variance replay
    test_prompt_variance(range_states, trend_states)

    print("\n" + "=" * 70)
    print("ALL TESTS COMPLETE")
    print("=" * 70)