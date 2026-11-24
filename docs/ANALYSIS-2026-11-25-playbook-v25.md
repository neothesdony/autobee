# v25 in the current tape — 2026-11-25

Playbook v25, active since 2026-11-24 16:12 UTC (audit row 21, owner override, no review row). Market snapshot 2026-11-24 18:15 UTC from Binance USD-M futures, alternative.me, CoinGecko and published flow data. Returns are net of the cost model named in each table; the live path charges 5bp taker + 2bp slip per side.

## Bottom line

1. **The body no longer says what the exit is.** v24 said "Target 6.96R". v25 says "The target is fixed at entry" and never names the multiple, and it never names the ATR timeframe for the stop while also forbidding the 5m ATR in the same paragraph. The first live trade under v25 resolved both gaps the expensive way: a **1.94% stop (2×ATR(5m) + buffer) and a 1.78R target**, stopped out in 90 minutes for **−1.145R**. At 1.78R the break-even hit rate is 39%; the strategy's measured hit rate in this tape is 21–30%.
2. **The stop is inside the cost.** At live costs (5bp taker + 2bp slip, 15bp round trip) a 2×ATR(1m) stop pays **0.52–0.62R in fees alone** on BTC, ETH, XRP and SOL today. v25's floor ("one round trip, roughly 0.25%") under-costs the venue by roughly 2×: 0.25% of price is 25bp, and the engine charges 15bp plus funding per side trip.
3. **In the current tape the 1m stop loses; the 5m stop is the only variant that comes close to covering its costs.** 14 days, five coins, the written crossover with guard fills: 1m stop **−4.3%** (−14.8% at live costs), 2×ATR(5m) stop **+10.2%** (−3.2% at live costs), short-only with the 5m stop **+31.8%** (+24.1%). Only the short side survives the real fee schedule. The live book agrees: 37 trend trades since Nov 10, **−3.3R, −0.09R/trade**.
4. **The tape is a bear trend with violent squeezes, not a scalp.** BTC −8.2% on the week, −25% on the month, −52% from the ATH; 15.2% of the 66 most-liquid USDT pairs with 200+ daily bars are above their 200-day; median 30-day −27.7%; F&G 11 for 11 days; record November ETF outflows. A 1m cross is noise here. The only thing that paid in the measurement was holding a short through the bounce.
5. **The change shipped without the one check that catches this.** v24's review verdict is `reject`; it was activated over the rejection (audit rows 19–20, actor `owner`). v25 has no review row at all (audit row 21, "owner: no-close policy with distance floor"). The review is the only pre-flight that flags a guard removal, and the guard that was removed (the Queen's close) is the change v25 is built on.

## 1. What v25 changed, and what the engine did with it

The commit behind v25 removes `close` and `trim` from the Queen's action set (`AGENT_QUEEN_CLOSE=false`), adds a protection floor of `max(1×ATR(5m), 0.5% of mark)`, and turns on target enforcement (`AGENT_ENFORCE_TAKE_PROFIT=true`). The intent is sound: 19 discretionary exits summed −3.57R while the same trades held to their recorded levels summed +10.67R. But the body that ships with the change is incomplete in two places that decide P&L:

| body sentence | what the engine needs | what happened live |
|---|---|---|
| "Stop at 2×ATR(14) … do not … borrow the 5m ATR" | A named timeframe. The validator only refuses a stop inside the round trip; it does not pin the ATR. | ZEC short, entry 712.66, stop 726.50 = **1.94% = 2×ATR(5m) + buffer**, with the thesis citing "2x the 5m ATR14". |
| "The target is fixed at entry" (v24: "Target 6.96R") | A multiple, so the model cannot pick its own reward. | ZEC target 688 = **1.78R**. Break-even at that payoff is 39% wins after costs. |
| "Once the mark is 1×ATR in favor, move the stop to the nearest level the guard accepts on the protective side — below the mark and above entry for a long … A profit-side stop is refused." | One rule cannot both require a stop above entry and refuse a profit-side stop. The guard's floor is `max(1×ATR(5m), 0.5%)` from the mark and it only accepts a tightening | With a 0.256% stop, 1×ATR(1m) in favor (0.128%) is too early: the nearest admissible stop would be *wider* than the original and is refused. The first accepted move is at ≈+0.24% (≈1R) and can only sit at **break-even**; a lock above entry needs +0.5% (**≈2R**). |

The last row is arithmetic, not opinion. With a 0.256% BTC stop, a stop at the mark minus 0.5% is the same distance from the mark as the original stop until the trade is 0.256% up, so nothing tightens before ≈1R; and because the new stop must stay 0.5% below the mark, it cannot sit above entry until the trade is 0.5% up ≈2R. In a tape where the median trade lives 20 minutes and the 5m ATR is 0.34%, that is the whole trade: full risk through any round trip, protection only at break-even, profit lock only after the move is already a winner.

## 2. The tape

| metric | reading | source |
|---|---|---|
| BTC | $60,138; −2.2% 24h; −8.2% 7d; −25% 30d; −52% from ATH $126.1k | Binance 24h/klines; CoinGlass |
| ETH / SOL / XRP / ZEC / HYPE | $1,684 (−3.2%) / $69.6 (−5.3%) / $0.925 (−3.1%) / $724 (−11.4%) / $61.0 (−6.7%) | Binance |
| 1h structure | price below 1h EMA20 **and** EMA50 on all six; 1h RSI 33–48; 20-bar range position 20–42% | computed |
| 5m / 1m trigger | 5m EMA10/30 pair **up** on BTC/ETH/SOL/XRP/ZEC (ages 2–7 bars); 1m cross age 60/60/12/62/6 → **no card qualifies now** | computed |
| Breadth | 15.2% of the 66 most-liquid USDT pairs with 200+ daily bars above the 200-day; 12.1% above the 50-day; median 7d −8.1%, median 30d −27.7%; 18.2% positive on the week | computed from the top 120 Binance pairs by 24h quote volume |
| Sentiment | F&G **11** (extreme fear), 11th consecutive day; 30-day average 29 | alternative.me |
| Flows | November spot-BTC ETF outflows $3.59B through Nov 20 (−$4.71B per CoinDesk's Nov 24 tally); 4 straight negative weeks; IBIT record −$541M day | Farside/Axel Adler, CoinDesk |
| Market | total cap $2.09T; BTC dominance 58.0% | CoinGecko global |
| Positioning | BTC funding +0.008%/8h (≈9% annualised); top-trader long/short account ratio **3.0** (75% long) | Binance fapi |
| Macro | Dec 25bp hike near fully priced; DXY above 104 | The Block, CoinDesk |

The shape matters more than the levels: a persistent downtrend, a weekend capitulation to $55.1k, a 16% squeeze to $64.5k on the Nvidia headline that failed inside six hours, then a grind back to $60k. Every long is a counter-trend bounce into overhead EMAs; every short is into a market that has already fallen 25% in a month and is 3:1 long, i.e. squeeze fuel. This is the tape where a 1m momentum trigger produces the maximum number of low-quality entries.

## 3. The cost math that decides everything

Engine cost model: `2 × (taker 5bp + slip 2bp) + funding 1bp = 15bp` of notional per round trip. `cost_ratio = 15bp ÷ stop distance`. At current ATRs:

| coin | 2×ATR(1m) stop | cost/stop | 2×ATR(5m) stop | cost/stop |
|---|---|---|---|---|
| BTC | 0.256% | **0.59R** | 0.683% | 0.22R |
| ETH | 0.242% | **0.62R** | 0.660% | 0.23R |
| XRP | 0.246% | **0.61R** | 0.651% | 0.23R |
| SOL | 0.287% | **0.52R** | 0.800% | 0.19R |
| ZEC | 0.735% | 0.20R | 1.427% | 0.11R |
| HYPE | 0.389% | 0.39R | 1.145% | 0.13R |

Two consequences:

- **A 1m stop starts every trade about half a risk down.** After that cost the 6.96R target needs 20% wins; the 1.78R target the live trade used needs 39%.
- **v25's cost floor is 3–5× too permissive for this venue.** The body refuses only a stop *inside* one round trip and prices that round trip at "roughly 0.25%". At the engine's actual 15bp, a 0.25% stop already pays 0.6R in cost; a stop equal to the true round trip would pay 1.0R. Today the rule passes every card with a 0.25–0.4% stop — exactly the four coins where fees are half a risk — and only ZEC (0.20R) and HYPE (0.39R) clear a sane bar.

Sizing compounds it. At $365 equity and 1% risk, a 0.256% BTC stop needs $1,430 notional — $286 of margin at 5×, or **78% of the account**. That is one position, and the margin cap then rejects the second-best signal. The 5m stop needs $535 notional ($107 margin, 29%) and leaves room for three. In the 14-day test the 1m-stop config rejected 54 of 101 signals on margin; the 5m config rejected 1. The tight stop is not selecting quality; it is selecting the coins with the smallest ATR and the worst cost ratio.

## 4. Measured in this tape

Repo backtest (`target/release/strategy`, Binance USD-M 1m klines, 2026-11-10 → 11-24, BTC/ETH/SOL/XRP/ZEC, guard breakeven, 6.96R unless stated, $370 start):

| config | trades | win | return (8bp sim) | est. at 15bp live | max DD |
|---|---|---|---|---|---|
| 1m ATR stop, 6.96R (v23/v25 as written) | 47 | 21% | −4.3% | **−14.8%** | 18.9% |
| 1m ATR stop, 2R | 47 | 40% | −2.4% | −12.5% | 6.5% |
| 2×ATR(5m) stop, 6.96R | 93 | 30% | +10.2% | **−3.2%** | 8.1% |
| 2×ATR(5m) stop, 2R | 94 | 33% | −13.5% | −26.0% | 15.1% |
| 2×ATR(5m), short only | 47 | 40% | +31.8% | **+24.1%** | 5.8% |
| 2×ATR(5m), long only | 40 | 20% | −11.2% | −16.0% | 16.6% |

Live-cost method: the sim charges 4bp per side (8bp round trip); the live path charges 5bp taker + 2bp slip per side (15bp). Re-pricing every fill at 15bp adds `7bp × Σ notional`: +$38.7 on the 1m book, +$49.7 on the 5m book, +$28.5 on the short-only book. Fees then consume **26–48% of every risked dollar** on the trades that were taken.

What the table says, with the sample-size caveat that 14 days is one regime and n=47–94:

- **The trigger is not the problem.** 101 signals in 14 days means the crossover fires constantly; the filter is not selecting.
- **The stop timeframe is the P&L.** Same entries, same target, 1m → −4.3%, 5m → +10.2%. The 1m stop is inside the noise and inside the cost.
- **The side is the other half.** Longs lost 11%, shorts made 32% — but that is the market's direction, not skill, and it is exactly the trade the washout rule forbids without a completed 1h breakdown.
- **Widening the stop without widening the target does not work.** 5m + 2R is the worst cell (−13.5%): it pays the wider stop's bigger R and caps the payoff that justified it.
- **v23's 90-day grid said the opposite about the 5m stop** (−39.4%). Both results are real: the 5m stop is a bear-trend instrument that gets destroyed in chop. That is an argument for a regime switch, not for a fixed rule.

The live record since Nov 10: 37 trend trades, 10 wins, **−3.3R total, −0.11R average**, every edge class negative or flat (mean-reversion −0.42R on 6, news −0.16R on 2). The `adjustment` rows net +$361, but that is not trading edge: three wallet moves carry it (+$444.63 Nov 14, +$80.98 Nov 16, −$158.36 Nov 20), and the remaining 34 rows are −$5.8 of funding and borrow. The trade book's own P&L over the period is **−$2.60** before those adjustments; the wallet is **$365.08** now.

## 5. What would actually make money here

Ranked by measured effect per unit of change, with the falsification test for each:

1. **Put the exit back in the body, with a number.** Write "target 6.96R" (or 3R) and "stop 2×ATR(5m)" or "2×ATR(1m)", and add the regime line: 5m ATR while 1h EMA20 < EMA50 and price below both; 1m ATR only when 2×ATR(1m) ≥ 0.7% of price. Effect: removes the two degrees of freedom that produced a 1.94%/1.78R trade with a 39% break-even. Test: every open's stop distance and target R are journalled; compare the distribution before and after.
2. **Raise the cost floor from 0.25% to 0.7% of price** (5× the live 15bp round trip). Effect: today it removes BTC/ETH/XRP/SOL from the board and leaves ZEC/HYPE. Test: run the 14-day backtest with the floor; the 1m-stop cell should stop trading almost entirely, and the remaining trades should carry cost ≤0.2R.
3. **Take liquidity only when the payoff justifies it.** Maker entries at the 1m close cut the round trip from 15bp to ~5bp, which turns the 1m-stop cell from 0.59R to 0.20R of cost. Effect at 47 trades: ~10% of equity per fortnight. Test: paper-fill rate and adverse selection on the first 50 maker entries.
4. **Let the margin cap stop choosing trades.** 1% risk with a 0.7% stop at 10–20× leverage keeps margin at 5–15% and admits the signal the stop arithmetic prefers instead of the tightest-stop coin. Effect: no more 54-of-101 rejections selecting low-ATR, high-cost coins. Test: rejected-signal count should fall below 10% and average trade R should not fall.
5. **Stop trading the counter-trend side in a bear tape, or price it properly.** Long-only lost 11% in 14 days; the washout rule correctly bans most of it, but the rule is advisory in the prompt and unmeasured (v23 names this as open item 2). Either make it code (a hard veto on longs while 1h lower lows ≥2 and price < EMA50) or delete it and size longs at half risk. Test: forward R of longs tagged "counter-trend" vs "with-trend".
6. **Do not trade the first long of this bounce.** At 18:15 the 5m pair is up on five majors while every 1m cross is 6–62 bars old; nothing qualifies, and the engine is correctly flat. If a 1m cross prints at $60.1k, the 2×ATR(1m) stop is 0.26% (inside one 5m bar's range) and the 6.96R target is 1.78% higher, above both the 1h EMA20 ($60.39k) and EMA50 ($60.69k). That trade needs to break two overhead averages with a stop inside the noise. The paid setup in this tape is the other one: a short into $60.4–60.8k with a stop above $61.3k, or nothing.

## What would make this wrong

- If the next two weeks chop sideways instead of trending down, the short-only result reverses and the 5m/1m ranking can invert — v23's 90-day grid already showed the 1m stop winning in the earlier window. That is why item 1 puts the regime condition in the body instead of picking a winner for all seasons.
- If the 15bp cost assumption is wrong (maker fills, fee tier, rebates), item 2's 0.7% floor is too strict and item 3 is unnecessary. Check the actual fills: the ledger books fees separately; the last 20 round trips can settle this.
- If the 19-exit counterfactual (+10.67R held vs −3.57R taken) is selection — trades were exited when the tape looked dead, and the held counterfactual assumes the stop would not have been hit first on the same bars — then the no-close policy is less valuable than the commit claims. The counterfactual used 15m coverage and no intrabar path; it should be re-run on 1m bars before v26 leans on it.

## Sources

- Prices, klines, funding, open interest, long/short ratio: Binance `api.binance.com` / `fapi.binance.com`, 2026-11-24 18:15 UTC.
- Fear & Greed: alternative.me `fng`, 11 (extreme fear), 2026-11-24.
- Market cap and dominance: CoinGecko `/global`, $2.089T, BTC 58.0%.
- ETF flows: Farside via Axel Adler flow monitor (−$61.1M Nov 23; −$1.79B week; −$3.59B month), CoinDesk Nov 24 (November total $4.71B), The Block Nov 24.
- Price context and the failed Nvidia rally: The Block, "Bitcoin slips back toward $60,000 as Jensen Huang's Nvidia return rally fizzles", 2026-11-24; CoinDesk live updates, 2026-11-24.
- Backtest: `./target/release/strategy --days 14 --symbols BTCUSDT,ETHUSDT,SOLUSDT,XRPUSDT,ZECUSDT --be-mode guard` and variants; trade logs in `/tmp/v25-*.json`.
- Prior measurement that this contradicts: `docs/playbook/change-2026-11-24-v23.md` (5m stop −39.4% over 90 days; 1m +27.0%).
