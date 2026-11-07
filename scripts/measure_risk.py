#!/usr/bin/env python3
"""Measure what a playbook risk rule actually did to the book.

Read-only. Joins each `open`/`add` intent in the decisions table to the fill it
produced, then reports risk-at-stop, notional, margin and leverage per entry,
split at the active playbook version's activation time. Also reports the
quorum-veto rate, closed-trade expectancy and model spend, so a sizing change
can be judged on adoption and on cost, not only on PnL.

Usage:
    python3 scripts/measure_risk.py                 # current split
    python3 scripts/measure_risk.py --rows          # per-entry table too
    python3 scripts/measure_risk.py --json          # machine-readable
    python3 scripts/measure_risk.py --since 1794020746
"""
from __future__ import annotations

import argparse
import glob
import json
import os
import sqlite3
import statistics
from dataclasses import dataclass, field
from datetime import datetime, timezone

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
DB = os.path.join(ROOT, "data", "autobees.sqlite")
FILLS = os.path.join(ROOT, "data", "fills")
EQUITY = os.path.join(ROOT, "data", "equity")

TARGET_RISK_PCT = 10.0  # the v4 line, for utilisation


@dataclass
class Entry:
    ts: int
    coin: str
    side: str
    qty: float
    price: float
    leverage: float
    stop: float | None
    requested: float | None
    risk_usd: float | None = None
    risk_pct: float | None = None
    notional: float = 0.0
    notional_pct: float | None = None
    margin_pct: float | None = None
    equity: float | None = None
    decision_id: int | None = None


@dataclass
class Period:
    name: str
    entries: list[Entry] = field(default_factory=list)
    vetoes: dict[str, int] = field(default_factory=dict)
    closed: list[float] = field(default_factory=list)
    decisions: int = 0
    open_intents: int = 0


def connect() -> sqlite3.Connection:
    con = sqlite3.connect(f"file:{DB}?mode=ro", uri=True, timeout=10)
    con.row_factory = sqlite3.Row
    return con


def active_cutover(con: sqlite3.Connection) -> tuple[int, int]:
    row = con.execute(
        "SELECT version, created FROM queen_playbook WHERE active=1 "
        "ORDER BY version DESC LIMIT 1"
    ).fetchone()
    return (row["version"], row["created"]) if row else (0, 0)


def load_fills() -> list[dict]:
    fills = []
    for path in sorted(glob.glob(os.path.join(FILLS, "*.jsonl"))):
        for line in open(path, encoding="utf-8"):
            rec = json.loads(line)
            rec["epoch"] = int(
                datetime.fromisoformat(rec["ts"]).timestamp()
            )
            fills.append(rec)
    fills.sort(key=lambda r: r["epoch"])
    return fills


def load_equity() -> list[tuple[int, float, float]]:
    """(ts, equity, margin_used) samples from the snapshot archive."""
    out = []
    for path in sorted(glob.glob(os.path.join(EQUITY, "*.jsonl"))):
        for line in open(path, encoding="utf-8"):
            try:
                snap = json.loads(line)
                ts = int(snap["started_at"]) + int(snap["uptime_secs"])
                out.append((ts, float(snap["equity"]), float(snap["margin_used"])))
            except (KeyError, ValueError, TypeError):
                continue
    out.sort()
    return out


def nearest(samples: list[tuple[int, float, float]], ts: int):
    """Closest sample within 10 minutes, else None."""
    if not samples:
        return None
    best = min(samples, key=lambda s: abs(s[0] - ts))
    return best if abs(best[0] - ts) <= 600 else None


def open_intents(con: sqlite3.Connection) -> list[dict]:
    rows = con.execute(
        "SELECT id, ts, actions FROM decisions WHERE actions LIKE '%\"open\"%' "
        "OR actions LIKE '%\"add\"%' ORDER BY id"
    ).fetchall()
    out = []
    for row in rows:
        try:
            actions = json.loads(row["actions"])
        except json.JSONDecodeError:
            continue
        for a in actions:
            if a.get("action") not in ("open", "add") or not a.get("coin"):
                continue
            out.append({
                "decision_id": row["id"],
                "ts": row["ts"],
                "coin": a["coin"],
                "side": a.get("side"),
                "size": _f(a.get("size_usd")),
                "leverage": _f(a.get("leverage")),
                "stop": _f(a.get("stop_px")),
                "action": a.get("action"),
            })
    return out


def _f(value):
    try:
        return float(value) if value is not None else None
    except (TypeError, ValueError):
        return None


def join_entries(fills, equity):
    intents = open_intents(connect())
    entries = []
    used = set()
    for intent in intents:
        if intent["action"] != "open" or not intent["side"]:
            continue
        want = "long" if intent["side"] == "long" else "short"
        match = None
        for i, fill in enumerate(fills):
            if i in used:
                continue
            if "exit" in fill:
                continue
            if fill["symbol"] != intent["coin"] or fill["side"] != want:
                continue
            if intent["ts"] - 5 <= fill["epoch"] <= intent["ts"] + 900:
                match = (i, fill)
                break
        if not match:
            continue
        used.add(match[0])
        fill = match[1]
        entry = Entry(
            ts=fill["epoch"],
            coin=fill["symbol"],
            side=fill["side"],
            qty=float(fill["qty"]),
            price=float(fill["price"]),
            leverage=float(fill.get("leverage") or intent["leverage"] or 1.0),
            stop=intent["stop"],
            requested=intent["size"],
            decision_id=intent["decision_id"],
        )
        entry.notional = entry.qty * entry.price
        eq = nearest(equity, entry.ts)
        if eq:
            entry.equity = eq[1]
        else:
            entry.equity = 500.0
        if entry.stop and entry.stop > 0:
            entry.risk_usd = abs(entry.price - entry.stop) * entry.qty
            entry.risk_pct = entry.risk_usd / entry.equity * 100
        entry.notional_pct = entry.notional / entry.equity * 100
        entry.margin_pct = entry.notional / entry.leverage / entry.equity * 100
        entries.append(entry)
    entries.sort(key=lambda e: e.ts)
    return entries


def build_periods(con, cutover):
    equity = load_equity()
    fills = load_fills()
    entries = join_entries(fills, equity)
    before = Period("before")
    after = Period("after")

    for e in entries:
        (after if e.ts >= cutover else before).entries.append(e)

    for row in con.execute("SELECT ts, text FROM queen_journal WHERE kind='code_veto'"):
        p = after if row["ts"] >= cutover else before
        if "evidence veto" in row["text"]:
            key = "quorum"
        elif "below_min_notional" in row["text"]:
            key = "min_notional"
        elif "step size" in row["text"]:
            key = "lot_size"
        else:
            key = "other"
        p.vetoes[key] = p.vetoes.get(key, 0) + 1

    for row in con.execute(
        "SELECT ts, pnl FROM queen_trades WHERE partial=0"
    ):
        p = after if row["ts"] >= cutover else before
        p.closed.append(float(row["pnl"]))

    for row in con.execute("SELECT ts FROM decisions"):
        p = after if row["ts"] >= cutover else before
        p.decisions += 1

    # open intents per period: count intents, not decisions
    for intent in open_intents(con):
        p = after if intent["ts"] >= cutover else before
        p.open_intents += 1
    return before, after


def spend_by_day(con) -> dict[str, float]:
    out = {}
    for row in con.execute("SELECT key, value FROM meta WHERE key LIKE 'spend:%'"):
        try:
            out[row["key"].split(":", 1)[1]] = float(json.loads(row["value"])["cost"])
        except (KeyError, ValueError, json.JSONDecodeError):
            continue
    return out


def stats(period: Period) -> dict:
    risks = [e.risk_pct for e in period.entries if e.risk_pct is not None]
    notionals = [e.notional_pct for e in period.entries if e.notional_pct is not None]
    margins = [e.margin_pct for e in period.entries if e.margin_pct is not None]
    levs = [e.leverage for e in period.entries]
    return {
        "entries": len(period.entries),
        "decisions": period.decisions,
        "open_intents": period.open_intents,
        "risk_pct_median": statistics.median(risks) if risks else None,
        "risk_pct_mean": statistics.mean(risks) if risks else None,
        "risk_pct_max": max(risks) if risks else None,
        "risk_budget_used_pct": (
            statistics.median(risks) / TARGET_RISK_PCT * 100 if risks else None
        ),
        "notional_pct_median": statistics.median(notionals) if notionals else None,
        "notional_pct_max": max(notionals) if notionals else None,
        "margin_pct_median": statistics.median(margins) if margins else None,
        "margin_pct_max": max(margins) if margins else None,
        "leverage_median": statistics.median(levs) if levs else None,
        "vetoes": period.vetoes,
        "veto_rate_pct": (
            sum(period.vetoes.values()) / period.open_intents * 100
            if period.open_intents else None
        ),
        "closed_trades": len(period.closed),
        "net_pnl": round(sum(period.closed), 4) if period.closed else 0.0,
        "expectancy": (
            round(sum(period.closed) / len(period.closed), 4)
            if period.closed else None
        ),
        "win_rate_pct": (
            round(sum(1 for p in period.closed if p > 0) / len(period.closed) * 100, 1)
            if period.closed else None
        ),
    }


def verdict(before: dict, after: dict) -> str:
    if after["entries"] < 3:
        return (f"not measurable yet: {after['entries']} entry/entries since the "
                f"change; need at least 3")
    if not before["risk_pct_median"]:
        return "no baseline risk to compare against"
    ratio = after["risk_pct_median"] / before["risk_pct_median"]
    if ratio >= 2.0:
        return f"adopted: median risk at stop {ratio:.1f}x the baseline"
    if ratio >= 1.5:
        return f"partially adopted: median risk at stop {ratio:.1f}x the baseline"
    return f"inert: median risk at stop {ratio:.1f}x the baseline"


def fmt(v, suffix="%", digits=2):
    if v is None:
        return "—"
    return f"{v:.{digits}f}{suffix}"


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--since", type=int, default=None,
                    help="epoch seconds for the split (default: active playbook created)")
    ap.add_argument("--rows", action="store_true", help="print every matched entry")
    ap.add_argument("--json", action="store_true", help="machine-readable output")
    args = ap.parse_args()

    con = connect()
    version, cutover = active_cutover(con)
    if args.since:
        cutover = args.since
    before_p, after_p = build_periods(con, cutover)
    before, after = stats(before_p), stats(after_p)
    spend = spend_by_day(con)

    if args.json:
        print(json.dumps({
            "playbook_version": version,
            "cutover": cutover,
            "cutover_local": datetime.fromtimestamp(cutover).isoformat(),
            "before": before,
            "after": after,
            "spend_by_day": spend,
            "verdict": verdict(before, after),
        }, indent=2))
        return

    print(f"playbook v{version} active since "
          f"{datetime.fromtimestamp(cutover).strftime('%Y-%m-%d %H:%M:%S')}")
    print(f"split at epoch {cutover}\n")

    for name, s in (("BEFORE", before), ("AFTER", after)):
        print(f"{name}  ({s['decisions']} decisions, {s['open_intents']} open intents)")
        print(f"  entries                 {s['entries']}")
        print(f"  risk at stop            median {fmt(s['risk_pct_median'])}   "
              f"mean {fmt(s['risk_pct_mean'])}   max {fmt(s['risk_pct_max'])}")
        print(f"  budget used (of {TARGET_RISK_PCT:.0f}%)     "
              f"{fmt(s['risk_budget_used_pct'])}")
        print(f"  notional / equity       median {fmt(s['notional_pct_median'])}   "
              f"max {fmt(s['notional_pct_max'])}")
        print(f"  margin / equity         median {fmt(s['margin_pct_median'])}   "
              f"max {fmt(s['margin_pct_max'])}")
        print(f"  leverage                median {fmt(s['leverage_median'], 'x', 1)}")
        print(f"  vetoes                  {s['vetoes'] or '{}'}  "
              f"({fmt(s['veto_rate_pct'])} of open intents)")
        expectancy = "—" if s["expectancy"] is None else f"{s['expectancy']:+.4f}"
        print(f"  closed trades           {s['closed_trades']}   "
              f"net {s['net_pnl']:+.4f}   expectancy {expectancy}"
              f"   win {fmt(s['win_rate_pct'])}")
        print()

    if args.rows:
        print("ENTRIES (post-cutover last)")
        for p, label in ((before_p, "before"), (after_p, "after")):
            for e in p.entries:
                print(f"  {label:6} {datetime.fromtimestamp(e.ts):%m-%d %H:%M} "
                      f"{e.coin:12} {e.side:5} lev={e.leverage:<4.1f} "
                      f"req={fmt(e.requested, '', 2):>8} notional={e.notional:8.2f} "
                      f"risk={fmt(e.risk_pct):>7} margin={fmt(e.margin_pct):>6}")
        print()

    print(f"model spend recorded: "
          f"{', '.join(f'{d}=${c:.2f}' for d, c in sorted(spend.items()))}")
    print(f"\nverdict: {verdict(before, after)}")


if __name__ == "__main__":
    main()
