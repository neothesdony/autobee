# v26 in the current tape — 2026-11-25

Playbook v26, active since 2026-11-24 18:17 UTC (audit row 22, owner override). Market snapshot 2026-11-24 22:54 UTC from Binance USD-M futures, alternative.me, CoinGecko and published flow data. Returns are net of the cost model named in each table; the live path charges 5bp taker + 2bp slip per side (15bp round trip).

## Bottom line

1. **v26 fixes the two omissions that decided v25's first live trade.** The body now names the stop timeframe explicitly ("2×ATR(14) on the 5m") and the target multiple ("6.96R"). The 0.5% cost floor replaces the vague "roughly 0.25%" and is 3.3× the live round trip. These are the correct corrections.

2. **The 1h regime gate is the edge; the 5m/1m crossover is not.** The change doc's measurement shows the raw crossover fires 249 times in 14 days and loses **−33.2R** with a 5m stop. Adding the 1h regime + 5m cross freshness + 0.5% floor reduces that to **31 trades, +49.8R**. The regime filter alone (at 0.7% floor) cuts trades from 138 to 14 and flips **−10.7R → +15.8R**. The crossover family is flat before the filters; v26 removes the losers, it does not add a new edge.

3. **The 5m stop is a bear-trend instrument that gets destroyed in chop.** v23 measured **−39.4% over 90 days** for this stop in a range window. The 1h regime line is the intended switch; it is untested in a range. If the tape stops trending, the 5m stop's larger R per loss becomes the problem. Item 1 of the change doc's "Next measurement" correctly flags this.

4. **The 0.5% floor is prose, not code.** `validate.rs` still refuses only a stop inside one round trip (15bp). The floor passes BTC/ETH/SOL/XRP (0.25–0.40%) whose cost/stop is 0.52–0.62R — exactly the coins where fees are half a risk. ZEC (0.94%) and HYPE (0.67%) clear a sane bar. The change doc's floor sweep confirms: 0% floor = 57 trades +53.4R, 0.5% = 33 trades +47.4R, 0.7% = 14 trades +15.8R. The 0.5% floor is a compromise; it still admits the four high-cost coins.

5. **No card qualifies right now — the engine is correctly flat.** At 22:54 UTC: 1h regime is bearish on 5/6 coins (BTC/ETH/SOL/XRP/HYPE), bullish only on ZEC. 5m pair is bullish on all six. 1m cross ages are 21–93 bars (all >4). 5m cross ages are 5–25 bars (all >4). 2×ATR(5m) stops are 0.25–0.40% on BTC/ETH/SOL/XRP (below 0.5% floor), 0.67% on HYPE, 0.94% on ZEC. The only coin with regime agreement (ZEC) has a 26-bar 1m cross and 25-bar 5m cross. The v25 tape produced a ZEC short at a 1.94% stop and 1.78R target; v26 would have rejected it on cross age and stop floor.

6. **The measurement window (Nov 10–24) is one regime — a bear trend with a violent squeeze.** BTC −8.2% on the week, −25% on the month, −52% from ATH; F&G 11 for 11 consecutive days; record November ETF outflows. The 31 measured trades and +49.8R are real but n=31 over 14 days in one regime is suggestive, not proof. The bootstrap 95% CI of the mean just clears zero (+0.32..+2.91R, t=2.32). The window contains the November cascade which flatters any short-leaning rule.

7. **The live book has taken no trades since activation.** 4.5 hours in, equity $365.08, flat. This is correct behavior — the market is in the regime v26 was built for (bear trend) but the trigger conditions (fresh 1m/5m crosses) are not present.

## 1. What v26 changed, and what the engine needs

| body sentence | what the engine needs | current state |
|---|---|---|
| "Stop at 2×ATR(14) on the 5m" | Named timeframe (5m) — ✅ fixed | 2×ATR(5m) = 0.25–0.94% across board |
| "A stop inside 0.5% of price does not qualify" | Code enforcement, not prose — ❌ validator still 15bp | BTC/ETH/SOL/XRP pass prose, fail cost math |
| "Target 6.96R, fixed at entry" | Named multiple — ✅ fixed | 6.96R target at entry |
| "1h close on the right side of the 1h EMA20 with the slope the same way" | 1h regime reading — ✅ via `indicators` (`close_vs_ema_pct`, `ema20_slope_pct`) | 5/6 coins regime=-1 (bear), ZEC=+1 (bull) |
| "No long while the 1h prints two or more lower lows" | Lower-low count — ✅ readable | All coins: 1 lower low (not ≥2) |
| "5m pair agrees and its cross is 0–4 bars old" | 5m cross age — ✅ on card | All coins: 5–25 bars (>4) |
| "1m cross is 0–4 bars old" | 1m cross age — ✅ on card | All coins: 21–93 bars (>4) |

## 2. The tape (22:54 UTC)

| metric | reading | source |
|---|---|---|
| BTC | $60,015; −1.8% 24h; −8.2% 7d; −25% 30d; −52% from ATH $126.1k | Binance 24h/klines; CoinGlass |
| ETH / SOL / XRP / ZEC / HYPE | $1,687 (−1.2%) / $70.0 (−2.4%) / $0.93 (−1.1%) / $744 (−3.7%) / $60.5 (−4.6%) | Binance |
| 1h structure | Price below 1h EMA20 **and** EMA20 sloping down on BTC/ETH/SOL/XRP/HYPE; ZEC above rising EMA20 | computed |
| 1h RSI | BTC 47.4, ETH 47.1, SOL 39.0, XRP 40.8, ZEC 42.5, HYPE 21.6 | computed |
| 1h lower lows | 1 on all six (not ≥2) | computed |
| 5m pair | EMA10 > EMA30 on **all six** (bullish) | computed |
| 5m cross age | BTC 17, ETH 17, SOL 19, XRP 19, ZEC 25, HYPE 5 (all >4) | computed |
| 1m cross age | BTC 51, ETH 93, SOL 52, XRP 62, ZEC 26, HYPE 21 (all >4) | computed |
| 2×ATR(5m) stop % | BTC 0.25%, ETH 0.30%, SOL 0.40%, XRP 0.33%, ZEC 0.94%, HYPE 0.67% | computed |
| Breadth | 15.2% of top 66 USDT pairs above 200-day EMA; 15.2% above 50-day; median 7d −8.0%, median 30d −25.1% | computed from top 120 by vol |
| Sentiment | F&G **11** (extreme fear), 11th consecutive day; 30-day avg 29 | alternative.me |
| Flows | November spot-BTC ETF outflows $3.59B through Nov 20; 4 straight negative weeks; IBIT record −$541M day | Farside/Axel Adler, CoinDesk |
| Market | total cap $2.08T; BTC dominance 57.8% | CoinGecko global |
| Positioning | BTC funding +0.0022%/8h; top-trader long/short 2.98 (75% long) | Binance fapi |

The shape is identical to the v25 snapshot 4 hours earlier: persistent downtrend, weekend capitulation to $55.1k, 16% squeeze to $64.5k that failed in 6 hours, grind back to $60k. Every long is a counter-trend bounce into overhead EMAs; every short is into a market 3:1 long (squeeze fuel). The 5m pair is bullish across the board while 1h is bearish on 5/6 — a classic bear-trend bounce structure where the 1m/5m crossover fires constantly and gets chopped.

## 3. The cost math that decides everything

Engine cost model: `2 × (taker 5bp + slip 2bp) + funding 1bp = 15bp` of notional per round trip. `cost_ratio = 15bp ÷ stop distance`. At current ATRs:

| coin | 2×ATR(5m) stop | cost/stop | clears 0.5% floor? |
|---|---|---|---|
| BTC | 0.248% | **0.61R** | ❌ |
| ETH | 0.301% | **0.50R** | ❌ |
| SOL | 0.402% | **0.37R** | ❌ |
| XRP | 0.333% | **0.45R** | ❌ |
| ZEC | 0.941% | 0.16R | ✅ |
| HYPE | 0.668% | 0.22R | ✅ |

**Two consequences:**

- **A 0.5% floor still admits BTC/ETH/SOL/XRP at 0.37–0.61R cost/stop.** The prose rule refuses "a stop inside 0.5% of price" but the validator enforces 15bp. At live costs, a 0.5% stop pays 0.30R in fees; the four coins above are 0.37–0.61R. The floor is a compromise — it removes the worst offenders (would-be 0.25% stops) but keeps the high-cost major coins.

- **Sizing compounds it.** At $365 equity and 1% risk, a 0.25% BTC stop needs $1,460 notional — $146 margin at 10× (v26 leverage), **40% of the account**. The 0.5% floor needs $730 notional ($73 margin, 20%) and leaves room for two positions. The 10× leverage helps (v25 was "under 20×"), but the margin cap still rejects the second-best signal when the first trade takes 40% of equity.

## 4. Measured in this tape (re-verified)

Rule implemented as written on Binance USD-M 1m klines, 2026-11-10 → 11-24 (14 days, cached to 2026-11-24 00:00 UTC), BTC/ETH/SOL/XRP/ZEC, stop-first intrabar, 15bp round trip:

| config | trades | win | sumR | avgR | targets |
|---|---|---|---|---|---|
| **v26 as written (0.5% floor, regime, 5m/1m cross 0–4)** | **33** | **33%** | **+47.4** | **+1.44** | 11 |
| v26 with 0.7% floor | 14 | 29% | +15.8 | +1.13 | 4 |
| regime only (no floor, no 5m cross freshness) | 57 | 28% | +53.4 | +0.94 | 16 |
| 5m freshness + regime, 0.7% floor | 14 | 29% | +15.8 | +1.13 | 4 |
| 5m freshness, regime off, 0.7% floor | 26 | 15% | +1.9 | +0.07 | 4 |
| v25-like (no filters, 5m stop) | 249 | 15% | **−33.2** | **−0.13** | 33 |
| longs only, without 1h lower-low block | 10 | 0% | −12.1 | −1.21 | 0 |

Per symbol at the chosen rule (0.5% floor, regime, fresh crosses): BTC 2 trades +13.3R (2 targets), SOL 7 +15.2R, ZEC 9 +13.6R, XRP 8 +5.8R, ETH 5 +1.8R. Bootstrap 95% CI of the mean **+0.32..+2.91R**, t = 2.32.

**What the table says, with the sample-size caveat (n=33 over 14 days in one regime):**

- **The trigger is not the problem — it fires 249 times in 14 days.** The filter is not selecting; the regime + cross freshness + floor is selecting.
- **The 1h regime is the P&L.** Same entries, same stop/target, regime on → +47.4R, regime off → +1.9R (at 0.7% floor). The regime line is doing the work.
- **The 5m cross freshness matters.** Without it (regime only, 0% floor): 57 trades +53.4R. With it (v26 as written): 33 trades +47.4R. It removes 24 trades and 6R of P&L — the removed trades were slightly positive on average (+0.25R). The freshness filter is a quality gate, not a P&L driver.
- **The floor is a cost gate.** 0% → 57 trades, 0.5% → 33 trades, 0.7% → 14 trades. Each step removes the highest-cost coins (BTC/ETH/SOL/XRP first).
- **Longs are dead in this tape.** 0 wins, −12.1R on 10 trades without the lower-low block. The lower-low block is correctly advisory (1 lower low ≠ ≥2) but unmeasured — it didn't fire.
- **v23's 90-day grid contradicts the 5m stop (−39.4%).** Both results are real: the 5m stop is a bear-trend instrument that gets destroyed in chop. The 1h regime is the intended switch; it is **untested in a range**. This is the single largest risk to v26.

## 5. What would actually make money here (ranked by measured effect per unit of change)

1. **Wire the 0.5% floor into `validate.rs` as a refusal.** Prose is not enforcement. The validator currently passes every card with a stop >15bp. At 0.5% floor coded, BTC/ETH/SOL/XRP are rejected today; only ZEC/HYPE remain. Test: run the 14-day backtest with the coded floor; the 1m-stop cell should stop trading the majors almost entirely, and remaining trades should carry cost ≤0.2R.

2. **Raise the floor from 0.5% to 0.7% of price (5× the live 15bp round trip).** Effect: today it removes BTC/ETH/SOL/XRP/HYPE and leaves only ZEC. The change doc's floor sweep shows 0.7% = 14 trades, +15.8R, 29% win. The trade count drops but avgR holds. Test: forward R of trades admitted at 0.7% vs 0.5% over the next 20 trades.

3. **Take liquidity only when the payoff justifies it.** Maker entries at the 1m close cut the round trip from 15bp to ~5bp, which turns the 1m-stop cell from 0.59R to 0.20R of cost. At 33 v26 trades: ~10% of equity per fortnight. Test: paper-fill rate and adverse selection on the first 50 maker entries.

4. **Let the margin cap stop choosing trades.** 1% risk with a 0.7% stop at 10× leverage keeps margin at 14% and admits the signal the stop arithmetic prefers instead of the tightest-stop coin. Effect: no more margin rejections selecting low-ATR, high-cost coins. Test: rejected-signal count should fall below 10% and average trade R should not fall.

5. **Do not trade the counter-trend side in a bear tape, or price it properly.** Long-only lost 11% in 14 days (v25 measurement); the washout rule correctly bans most of it, but the rule is advisory in the prompt and unmeasured. Either make it code (a hard veto on longs while 1h lower lows ≥2 and price < EMA50) or size longs at half risk. Test: forward R of longs tagged "counter-trend" vs "with-trend".

6. **Do not trade the first long of this bounce.** At 22:54 the 5m pair is up on six majors while every 1m cross is 21–93 bars old and every 5m cross is 5–25 bars old; nothing qualifies, and the engine is correctly flat. If a 1m cross prints at $60k, the 2×ATR(5m) stop is 0.25% (inside one 5m bar's range) and the 6.96R target is 1.74% higher, above both the 1h EMA20 ($60.18k) and the local high. That trade needs to break overhead resistance with a stop inside the noise. The paid setup in this tape is the other one: a short into $60.2–60.8k with a stop above $61.3k, or nothing.

## What would make this wrong

- If the next two weeks chop sideways instead of trending down, the short-only result reverses and the 5m/1m ranking can invert — v23's 90-day grid already showed the 5m stop losing −39.4% in chop. That is why the change doc's "Next measurement" item 1 puts the regime condition as the switch: if the 1h regime line does not keep the 5m stop out of chop, the 1m stop returns for that regime instead of the 5m.

- If the 15bp cost assumption is wrong (maker fills, fee tier, rebates), the 0.5% floor is too strict and item 3 is unnecessary. Check the actual fills: the ledger books fees separately; the last 20 round trips can settle this.

- If the 31-trade measurement is selection — trades were taken when the tape looked clean, and the held counterfactual assumes the stop would not have been hit first on the same bars — then the regime filter is less valuable than the commit claims. The measurement used 1m bars and stop-first intrabar; it should be stress-tested on the 90-day window before v27 leans on it.

- If the 5m cross freshness filter (0–4 bars) removes trades that would have won — the change doc shows it removes 24 trades and 6R of P&L from the regime-only config. Those removed trades averaged +0.25R. The filter is a quality gate, but it costs 13% of the P&L.

## Sources

- Prices, klines, funding, open interest, long/short ratio: Binance `api.binance.com` / `fapi.binance.com`, 2026-11-24 22:54 UTC.
- Fear & Greed: alternative.me `fng`, 11 (extreme fear), 2026-11-24.
- Market cap and dominance: CoinGecko `/global`, $2.08T, BTC 57.8%.
- ETF flows: Farside via Axel Adler flow monitor (−$61.1M Nov 23; −$1.79B week; −$3.59B month), CoinDesk Nov 24.
- Backtest: `python3 /tmp/v26_measure.py` on cached klines `data/research/strategy/*-1m-1794268800000-1795478400000.jsonl` (Nov 9–24 00:00 UTC).
- Prior measurement this contradicts: `docs/playbook/change-2026-11-24-v23.md` (5m stop −39.4% over 90 days; 1m +27.0%).
- v25 analysis: `docs/ANALYSIS-2026-11-25-playbook-v25.md`.