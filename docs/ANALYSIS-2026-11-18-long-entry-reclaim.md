# AutoBees — the 2026-11-18 losses, the range windows, and the long-entry evidence

**Scope:** read-only measurement note behind ADR 0009. It records what the two live stops of 2026-11-18
actually read, the window each layer used for the same 1h range, and the measurements that decided which
entry refusals were dropped. No strategy rule is proposed here; the implementation is ADR 0009.

**Data:** Binance USDⓈ-M 15m and 1h klines for six perpetuals, 2023-11-01 → 2026-11-18, 641k 15m bars,
next-open entry, 12bp round-trip cost. The live cases are `data/fills/20261118.jsonl` and the archived
perception/market records of the same day.

---

## 1. The two stops

| | XRPUSDT 07:22 UTC | SOLUSDT 09:53 UTC |
|---|---|---|
| fill / stop | short 0.99080 / 0.99500 | long 75.07 / 74.50 |
| life | 31 min | 41 min |
| result | −$4.74 (−1.12R) | −$4.24 (−1.12R) |
| 15m RSI at entry | 73.8 | 57.5 |
| 1h RSI at entry | 77.9 | 68.5 |
| 15m volume ratio | 2.94× | 0.99× |
| 15m reclaim | 0 | 0 |
| 1h range, gate window (50 bars) | 0.8831 | 0.8296 |
| 1h range, 200 bars | ≈0.40–0.46 | 0.3992 |
| code `setup` the worker voted on | −1 (1h RSI ≥ 70) | +1 (200-bar range 0.399) |
| what the Queen saw | “price structure agrees with a short” | “lower half of the range → bullish setup” |

Both trades were short into expanding strength at the top of the 50-bar range, and long into the top of it
with an unconfirmed 15m reclaim. The recommendation was derived from a different reading of the same
series than the one the gate printed. A card carrying both columns would have shown a 1/2 vote, a rejected
reclaim and a top-of-range bounce before the Queen chose. That is the defect ADR 0009 fixes.

## 2. One window per fact

The same 1h series was being read over five different windows:

| layer | bars | why it was that length |
|---|---|---|
| gate / `structure_memos` | 50 | the window the short-location floor was fitted on |
| `indicators` tool | 200 | the trend filter's calibration history |
| `market` tool stats | whatever `n` the model asked for | the caller's display budget |
| `scan` | 200 | the scan's other readings need 20 bars of RSI plus a run |
| `playbook_review` tape | 100 | the review tape's history |

On the 2026-11-18 SOLUSDT series the same number was 0.8296 over 50 bars and 0.3992 over 200. That is not a
rounding difference: it is the difference between “top of the range” and “lower half of the range”, and it
decided the direction of the recommendation. `RANGE_POSITION_BARS = 50` is now the single window for every
1h range reading, and the tool payloads report the width they used (`range_position_bars`). The `market`
tool may still *display* `n` bars; the range it reports is the gate's.

## 3. What the entry evidence actually supports

**`reclaim` (15m higher lows + close above EMA20 + volume).** Over the full sample, `reclaim = 1` nets
**+0.054% at 24h** against **−0.016%** for `reclaim = 0`. It is the only long-side reading in the set that
clears zero after the 12bp round trip. It is a small edge, and the live sample is too thin to confirm it, but
it is not a reason to refuse longs — it is the one long confirmation worth carrying on the card.

**Top-of-range long.** Longs entered in the top of the 50-bar range net **+0.161% at 24h**. The range ceiling
(R3) proposed refusing exactly these. Measured, it would have cut the best long bucket, so it was rejected
and is not implemented.

**`setup` as a side signal.** Every variant — the worker's `setup`, the code's, and their agreement — nets
negative at 24h. `setup` is useful as a description of where price sits; it is not an entry signal. It stays
on the card as a reading and as a vote the quorum already counts, and the card now flags when the worker's
`setup` and the code's disagree.

**Long reclaim veto (R1).** Refusing a long unless `reclaim = 1` would have removed about 95% of long entries,
including the best-measured bucket. Rejected.

**The live book.** 5 wins / 13 losses, −0.29R per trade. No entry gate in the measured set turns that
positive. The card improves what the Queen knows; it does not manufacture an edge, and the ADR says so.

## 4. Consequence for the stop

The adaptive cost warning (base 0.35R, ATR-scaled) refuses a stop whose loss was less than about 2.9× the round trip. Measured against the
15m ATR, the XRP stop was 0.93× ATR and the SOL stop about 0.9× ATR: both payable, both refused by nothing,
both hit. Stop width is not what failed these trades (§2 of the short-geometry note). The cost ratio is now a
card warning (`cost_warn`, adaptive ATR-scaled), and `cost 0.80R of the stop` once a stop is priced; only a stop inside one
round trip is refused, because there the loss at the stop is smaller than the fees.

## 5. Reproduction

The measurement harness is outside the repo (`/tmp/opencode/`): it reads the archived klines, computes each
reading on completed bars only, enters at the next open, deducts 12bp, and reports the 24h mean by bucket.
The `reclaim` definition is `agent::levels::reclaim_reading`; the range window is
`market::indicators::RANGE_POSITION_BARS`.
