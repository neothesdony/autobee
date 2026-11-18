# Regime review — playbook v11 against the 2026-11-17 tape

**Scope.** Active playbook v11 (proposed 2026-11-13 04:33 UTC, owner-approved
2026-11-13 05:59 UTC, `queen_playbook.version = 11`, active), the gate code at
`b720a64` (+ uncommitted `reconciler.rs`), the live/paper record in
`data/autobees.sqlite`, and the 2026-11-17 market-live captures. External
tape sourced in `docs/playbook/market-conditions-2026-11-17.md` (annex).
Engine state: live mode, flat since the 2026-11-16 restart, equity $525.60,
zero positions.

**Verdict in one line.** The directional grammar of v11 is still correct for
this capitulation-bounce tape and the flat book is the right position — but the
playbook the Queen is actually reading is the **stale v11 body approved on
Nov 13, before commit `52b2744` removed the 1% risk cap the next day**. It
tells her the code enforces a guard that no longer exists — with a 0.27 Brier
calibration record.

---

## 0. The active playbook in memory is not the v11 in the repo

`docs/playbook/v11.md` was updated by `52b2744` to the post-change text.
`data/autobees.sqlite` (what `Memory::context_pack` feeds the Queen) still
holds the body stored at proposal time (2026-11-13 04:33). One sentence
differs, and it is the load-bearing one:

| | DB body (live) | `docs/playbook/v11.md` (repo) | code reality |
|---|---|---|---|
| `risk_model`, sentence 2 | "Risk at the stop **never exceeds 1% of equity; the code rejects anything above it.**" | "Risk at the stop **is the Queen's decision: the code prices the loss from entry to stop but does not cap it as a percentage of equity.**" | **repo text is true.** `validate.rs:309` — "risk is the Queen's decision, not a percentage the code enforces"; `runtime.rs` CORE RULE 2; `playbook_review.rs:454`; no `brier`- or percent-driven sizing anywhere in `src/`. |

Consequences, in order of blast radius:

1. **The Queen believes in a guard that was deleted.** CORE RULE 2 tells her
   there is none ("note the conflict in the rationale"), so she will note the
   conflict — but she will still read a confident, specific 1% claim at the
   top of her own playbook and at least some turns will anchor on it.
2. **"Size down when calibration shows overconfidence" is the only sizing
   discipline in either text, and it is prose.** Live Brier 0.270; pooled
   39 samples now score 0.271 (live 12 × 0.270, paper 27 × 0.272) — the
   live hit ~25% — overconfident on both slices — yet nothing scales risk
   down. There is no cap to hide behind and no rule that binds.
3. **The playbook contradicts CORE RULE 2 in memory, by the DB's own
   precedence rule.** The reviewer (`playbook_review.rs` CORE RULES 2–6)
   explicitly judges "the Queen owns the risk decision: the code does not cap
   the loss" — a v12 re-approval of the *repo* text would pass; the DB body
   as-is would not be produced by any current proposer.
4. **Every risk sentence written before Nov 13 is suspect.** The live text
   was carried over verbatim by cadence proposal; nobody diffed the DB body
   against the code change that landed the same week.

**Owner action needed: re-import the repo v11 body into
`queen_playbook.version = 11` (or approve a v12 with identical content).**
Until that happens, treat every live risk number the Queen produces as
unreviewed intent, not as a 1%-capped order.

---

## 1. The tape

External (sources in the annex; as of 2026-11-17 ~07:00 UTC unless noted):

| metric | reading |
|---|---|
| BTC | ~$64.5k. Nov 9–16: ~$75.7k → below $65k (**−14% w/w**); **four-month low $61,946–$62,112 on Nov 15** (weakest since mid-July; −51% vs ATH $126,296); back to ~$65k Nov 16; **sixth straight weekly decline**; **closed below the 200-DMA (~$72,970) on Nov 12**, first since Aug 19; −10.45% vs 200-DMA on Nov 15 |
| ETH | ~$1,709 low Nov 15 (lowest since early July), ~$1,824 now; −19.5% w/w |
| SOL | ~$71–72 (was $80.6 Nov 13); −20.7% w/w; ~45% below the 12m high |
| breadth | 17.8% of futures coins above 200-DMA; 6.6% above 50-DMA; only **9 of 122 large caps rose** the week of Nov 9–13; ~70% of Binance alts below 200-DMA; **Altcoin Season Index 32/100; BTC dominance ~58.6–59.2%** |
| market cap | $2.40T (−5.83%, Nov 13); ≈$2.19–2.23T on Nov 17 (CMC $2.19T / dom 59.2%; DropsTab $2.21T / dom 58.93%); **$217B–$335B estimated wiped** across the week-to-Nov 14/16 window (source-dependent) |
| fear & greed | **10** (Nov 14/15–16), **12–13** (Nov 17); alternative.me: 32 last week, 53 last month; lowest readings in months, exact historical-low wording source-dependent |
| spot ETF flows | week Nov 9–13 **−$1.065B** (second straight >$1B week; prior week −$1.28B); seven sessions ≈ **−$1.91B**; IBIT **11 outflow days in a row ≈ −$2.35B** (~90% of Nov net withdrawals); Nov MTD ≈ **−$2.35B, worst month since June**; ETH ETFs −$398.9M on the week, **7th straight negative week** (≈−$2.42B since late Sep); HYPE & Solana ETF complexes each on a **6th straight outflow week**; ZCSH −$30.7M wk |
| macro trigger | **hot Oct CPI (Nov 10: +0.4% m/m vs +0.3% fcst; core +0.3%)** and **hot Oct PPI (Nov 13: +6.5% y/y, fastest since Nov 2022; core +0.5% m/m)**; **~88–93% odds of a 25bp Fed hike Dec 8–9** (funds 3.75–4.00%); **10y ≈ 5.15% (+30bp w/w)**; Waller warned a further ≥0.3% core print could mean 50bp; **Nvidia CEO resigned Nov 12** (CFO interim); Democrats won midterms (CLARITY Act odds sank); MSCI moved to remove Strategy (Nov 12); **Binance hack Oct 29 — $6.3–6.4B, DPRK TraderTraitor, ~$6.34B reimbursed, ~$4.7B net customer outflows** |
| liquidations / OI | Nov 13 ≈ $1.3–1.64B; **≈$2B in the 24h to early Nov 15 (312k traders wiped; Sat $1.8B of longs, worst since Feb); MTD long liquidations $7.6B**; BTC OI −20.5% over 14 days to $41.67B; **BTC below the STH realized price ($75,429) 5 straight days (STH underwater ~10%)** |
| Deribit | **$60,000 put ≈ $900M open interest** — traders paying for downside protection |
| relative strength | ZEC ~$918–924 (**−19.4% 7d** from ~$1,283; privacy round-trip; broke $1k Nov 10–11; NU7 live Nov 5; ZCG 50k-ZEC vote Nov 16–30; 30-day avg $1,164.55, 200-day avg $799.38; F&G 13); HYPE ~$66–70 (off ATH $97.96, −30%; corr vs BTC −0.06; **$1.32B underwater Hyperliquid BTC longs, avg $75,565**; 52-wk low $64.39 Nov 14); sectors: **DePIN the only green 30d sector (+1.79%)**; L1 −25%, RWA −30%, AI −8.4%, Meme −25%, Privacy −25% |
| funding (8h) | BTC +0.005% (flipped positive), ETH −0.0034% (−3.9%), SOL −0.0145% (**−16.0% ann, shorts crowded**), XRP −0.006% (−6.4%), ZEC ≈ flat, RARE −0.34…−0.53% (−370…−575% ann squeeze fuel) |
| news flow | macro-bearish; BTC feed dominated by ETF exodus ($2.35B month; Wells Fargo doubled IBIT to $2.35B; "banks piled in before the exodus"); ETH sentiment −1 at 12–14 mentions; BTC sentiment flipped to −1 at ~50 mentions on several cycles this week; Binance-hack/security scares still circulating |
| outlook | **Nvidia Q3 Nov 18; FOMC October minutes Nov 18 ("may be the main catalyst")**; RoboForex (Nov 16) base case: break of **62,490 → 60,400**; Derive.xyz: **$60k / July's $57,700** low; ETH 1,730 → 1,600; repair needs a daily close back above $65,747, then the $68–73k 200-week/200-DMA cluster; a weekly close below the 200-week SMA opens $60k |

Internal (from the 2026-11-17 market-live capture):

| coin | last | 1h RSI | vs EMA20 1h | 15m volR | range_pos_1h | funding |
|---|---|---|---|---|---|---|
| BTC | 64,523 | 42.6 | −0.44% | 1.42 | 0.31 (perception) / 0.19 (100-bar recompute) | +0.00002 |
| ETH | 1,825 | 48.3 | +0.14% | 0.85 | 0.41 | +0.00003 |
| SOL | 72.61 | 67.6 | +0.98% | 1.09 | 0.35 | −0.00013 |
| HYPE | 69.73 | 65.5 | +1.38% | 0.62 | 0.63 | −0.00001 |
| ZEC | 918 | 62.0 | +1.49% | 0.82 | 0.61 | +0.00003 |
| EVAA | 3.935 | **81.8** | **+15.36%** | **2.95** | **0.99** | +0.00006 |

**What that means.** Capitulation-and-bounce inside an unresolved, macro-driven
downtrend: BTC closed below its 200-DMA for the first time since Aug 19, it
sits ~10% under both the 200-DMA and the $75,429 STH realized price, the
market has seen a sixth straight weekly decline, extreme fear (F&G 10–13),
an ETF exodus of $2.35B month-to-date, ~$7.6B of long liquidations
month-to-date ($1.9–2.0B over the Nov 14–15 weekend, worst Saturday since
Feb), a Fed-hike repricing to ~90% for December, and Deribit's $60k put at
~$900M OI. The capitulation has *already happened* (RSI < 20 over the
weekend, BTC OI −20.5% over 14 days — Deribit/Glassnode liquidation zones
cluster at $59.5–63k). Only two geometries are any good from here: (a) a
confirmed 1h breakdown continuation below ~$62.5k on 1.5× volume, (b) a 15m
reclaim at reduced size. Chase-shorts at range_pos ≈ 0.2–0.35 are coin flips
against a squeeze (negative SOL/ETH/XRP funding; F&G 10) — and chase-*longs*
into the bounce are fighting a 200-DMA loss with FOMC minutes two days away.
The engine agrees — flat — and its own calibration (0.27 Brier) argues it
shouldn't take either side without the second channel.

**The volume leaderboard is still not the crypto market.** The local top of
the radar is EVAA (+38%, RSI 81.8, funding +69% ann), ASTER (+12%), RARE
(+11.4% on −370% ann funding), BLESS, LIT. No code filter exists —
`underlyingType`/`status` appear nowhere in `src/` — so "top-10 by 24h quote
volume" routes the Queen into Alpha-listing small caps and, in demo, TradFi
perps. The playbook's `Top-10 by 24h quote volume` is the rule being fed the
bad data.

---

## 2. Section-by-section — v11 (DB body)

| section | fit today | finding |
|---|---|---|
| `edge_thesis` | right, two blind spots | "Fade confirmed extension" is exactly right after a four-month low: no chasing strength (EVAA), no shorting into support without a printed break. Blind spots: (a) the crowded side now is *shorts* (SOL −16% ann) and nothing translates that into asymmetry; (b) "Two agreeing channels suffice" ignores that for a short `structure-15m` never votes — a split 1v1 short "quorum" is one vote plus a headline. |
| `risk_model` | **false premise** | The DB text claims the code enforces 1%-of-equity risk at the stop. It does not (`52b2744`; `validate.rs:309`). "Size down when calibration shows overconfidence" is the only surviving discipline and it is prose. Leverage ≤ 20x and free-margin fit are the only hard bounds. *(The repo text — "the Queen's decision…" — is accurate; the live memory is not. See §0.)* |
| `selection` | **stale, fail-open** | "Top-10 by 24h quote volume" feeds small caps/Alpha names; no coin-only/liquidity filter in code. The short-side location rule (no short under range_pos_1h 0.25 without breakdown confirmation) has **no code path**: `levels.rs` parses `short_floor`-class keys and ignores them; and `require_range_reading: false` in v11's block means a missing range reading fails **open**. Only live short guard: the stop itself. |
| `invalidation` | right principle, same ATR gap | "Exit on structure break; never average or widen" — correct. ATR floor from the Nov-13 P1 list never adopted: at 3–5% daily ATR a 15m noise stop is still reachable. "Collapsed volume… invalidation even before the stop" is good and concrete. |
| `tool_preferences` | consistent but weak | "News only when the feed names the coin" — the feed names BTC on every macro headline; BTC printed sentiment −1 at ~50 mentions several cycles this week, so `flow` can corroborate a BTC short with zero coin-specific catalyst. Funding non-voting is right. Calibration before sizing is prose. |

**Enforced by code today:** 2-vote quorum (`flow` = news ≥2 coin-specific
mentions); 1h lower-low veto on longs; 15m reclaim for longs (≥2 higher
lows + close > EMA20 + volume ≥ 1.5× over the 20-bar baseline); stop required
and on the losing side of the mark (enlarged-book check); stop must sit
~≥4× round-trip cost away; leverage ≤ 20x; free margin; one position per
coin. **Not enforced:** any percentage risk cap (removed), the short-side
range floor/chase ceiling/breakdown confirmation, "one correlated long at a
time" (and correlated shorts uncapped), "never average or widen",
calibration-scaled sizing, a filtered universe, `SETTLING`/Alpha exclusion,
any stand-down regime.

---

## 3. The live record since v11 approval (Nov 13–17)

- **Flat.** Zero positions since the Nov 16 restart; no live opens since the
  Nov 13 09:36 XRP close (−1.63, trend) and the Nov 13 06:15 BTC close
  (−1.25, trend). Equity $525.60, composed entirely of wallet adjustments
  (+444.63 Nov 14, +78.24 Nov 16); net trading P&L **−6.21 over 16 live
  trades** (trend −7.43/11, 36% hit; mean-reversion −1.38/4, 0%;
  news +2.60/1). Paper +7.59 over 29 — live/paper gap is the story.
- **Calibration unchanged and hostile.** Live samples 12, mean Brier 0.270
  (3/12 realised); paper samples 27, mean Brier 0.272 (11/27); pooled
  39 samples now score **0.271** — the v11 body’s "pooled Brier 0.273" was
  accurate at proposal time and is not true today, but it was never honest
  as a sizing rule. v11's "size down" clause is unenforced — and the live
  body adds the fiction that the code caps risk at 1%, which nothing checks.
- **Drawdown metric is internally consistent but not comparable across
  resets.** `daily-20261117.json` shows `drawdown.peak 2848.64` and
  `drawdown.current 2323.04`; `525.60 + 2323.04 = 2848.64`, so the arithmetic
  is right. The problem is the persisted `metrics:peak_equity:live` in the
  `meta` table is carried from the prior wallet/reset, not from this account's
  current deposit-funded equity — it is not a 81.6% live drawdown users can
  read against present performance. Do not trade, size, or claim failure from
  it.
- **Gate, this week.** Live act rate 9.9% (107/1083 cycles). The 27 "short at
  the range extreme" vetoes are historical (pre-removal build, Nov 10–12): the
  largest single refusal class remains the Queen proposing the exact class
  the playbook forbids — v11 inherited the forbiddance as prose only.
- **v11 did fix** the dead-parameter block: its keys
  (`volume_bars: 20`, `volume_ratio: 1.5`, `require_range_reading: false`)
  all parse. It did **not** adopt the Nov-13 P1 recommendations
  (`require_range_reading: true`, regime stand-down, ATR floor) — and it
  predates `52b2744`'s risk-model rewrite in the DB copy. The drift recurred,
  one level up.

---

## 4. Failure modes in this tape

1. **Sizing against a ghost guard.** Queen reads "code rejects >1% at the
   stop", sizes at 10% expecting refusal, no refusal comes, EVAA prints an
   −8% wick against the level, the book loses a month of  deposits in one
   trade. This is §0 made flesh; it is the cheapest imaginable blow-up
   because it needs zero market direction.
2. **Short the flush low, get squeezed.** The Nov 15 four-month low
   ($61,946–$62,112) printed on extreme fear with negative SOL/ETH/XRP/RARE
   funding — the textbook squeeze wick. v11's prose forbids shorts here
   (range_pos < 0.25); code permits them; only the 1%-of-equity *belief*
   (see §0) stands in the way — and it is fiction. The 15m reclaim path to a
   long is equally fragile: BTC 15m volR 1.42, one higher low — not yet valid
   — and FOMC minutes in 48h can vaporise either side.
3. **Knife-catch long via 15m reclaim.** BTC 15m volR 1.42, one higher low —
   not a valid reclaim. The danger is the next bar: if the 15m flips with
   volume expansion, the gate opens a counter-trend long into a tape −14%
   w/w — at whatever size she believes is "code-capped".
4. **Trade the contaminated universe.** EVAA at RSI 81.8 / range_pos 0.99 /
   funding +0.06%/8h with 4 higher lows is *exactly* the setup "fade
   confirmed extension" describes — and exactly the trade whose stop distance
   cannot be filled cleanly at this account size. ASTER (+12%, range_pos
   0.41) is milder; RARE (−0.5%/8h funding) is squeeze fuel for any short the
   quorum manufactures there.
5. **Macro-news quorum short on oversold majors.** BTC sentiment −1 at ~50
   mentions several cycles this week; ETH −1 at 12–14. Price-structure
   falling + news negative = short quorum with no coin-specific catalyst, at
   range_pos under 0.35. The range floor that used to veto this was deleted;
   the prose floor is unenforced.
6. **Correlated-short stack.** "One correlated long at a time" is asymmetric
   and prose; BTC/ETH/SOL are 0.76–0.93 correlated. Three short quorums = 3×
   the intended factor risk. No code cap.
7. **Post-capitulation bounce shorting = adverse selection.** Relief rallies
   at F&G ~10 with ETF outflows still running ($2.35B month) survive on
   dip-buying headlines (cf. Twenty One Capital). The weekend cascade already
   happened (RSI < 20, OI −20.5%/14d); shorting the bounce from here is
   entering *after* the squeeze risk peaked, but with FOMC minutes (Nov 18)
   and a 200-DMA one-day loss, a -10% continuation is equally live — hence
   stand-down, not conviction. The MR-short veto is right; do not let the
   "fade confirmed extension" grammar override it on either side.
8. **Governance repeat.** The review gate approved v11 with a fail-open
   `require_range_reading: false` and a DB/repo fork nobody caught. It
   checks removed guards and duplicates, not regime fit and not
   doc/DB/code consistency.

---

## 5. Recommended changes

Ordered by expected value. Nothing here activates itself; P0 items require
owner approval per repo convention.

### P0 — code/data (prose cannot fix these)

0. **Sync the live playbook body.** Re-import `docs/playbook/v11.md` (risk-
   model sentence) into `queen_playbook.version = 11`, or approve a v12 with
   byte-identical body + unchanged block. Until then, every live decision is
   taken on a false risk premise. *(This is not an analysis item; it is a
   live-correctness item.)*
1. **Universe filter.** `underlyingType == COIN`, `status == TRADING`,
   exclude `SETTLING`/`PENDING_TRADING`/Alpha names; ≥$100M real 24h quote
   volume (static high-liquidity fallback list acceptable). This is the
   difference between "top-10 of crypto" and "top-10 of Binance USDⓈ-M
   incl. TradFi perps and small-cap lottery tickets".
2. **Hard short-side location gate.** Re-introduce the breakdown-confirmed
   short floor (completed 1h close < prior 20-bar low on ≥1.5× volume, or
   range_pos_1h ≥ 0.25). Fail closed when the reading is missing.
3. **Calibration-scaled risk.** 0.25% while pooled Brier > 0.25; 0.5% at
   ≤ 0.25; 1% only at ≤ 0.22 with ≥20 live samples. After `52b2744` there is
   no percentage guard left to lean on — if the owner wants *any* numeric
   discipline, it must be explicit in code or in a playbook the code can
   parse.
4. **Symmetric correlation cap.** At most two positions in the same direction
   when pairwise 30d correlation ≥ 0.7; count them as one risk unit.
5. **Reset or rename the stale live high-water mark** across wallet/account
   resets, so `drawdown.current` remains a measurement of this book rather
   than the prior one. (`metrics:peak_equity:live` in `meta` must not be
   silently rewritten without the owner deciding the new floor.)
6. **Playbook-vs-code consistency check in the reviewer.** On every proposal,
   extract every sentence that claims a code behaviour ("the code rejects…")
   and verify it still matches `src/`, or strip/rewrite the sentence. This
   one check would have caught §0.

### P1 — playbook text (v12 candidate)

7. `require_range_reading: true`. Fail closed. (v11 chose false — the
   single highest-value one-token change.)
8. **Regime stand-down clause.** "When ≥70% of the top-50 board is below its
   1h EMA20 and median range_pos_1h < 0.20, or the F&G index < 15, no new
   risk: no shorts except a confirmed breakdown on 1.5× volume, no longs
   except a 15m reclaim with ≥1.5× volume, and all size at half."
9. **ATR floor on stops** — `max(structure, 0.75 × ATR14(1h))`; exit on a
   completed 1h close through the level (not a 15m wick) unless volume ≥ 2×.
10. **Replace "Top-10 by 24h quote volume"** with a filtered coin-only
    liquid universe; state the filter and the floor in the body.
11. **News channel precision.** "Flow votes only when the feed carries ≥2
    coin-specific mentions *with |sentiment| > 0, excluding zero-mention
    sentinels*; macro selloff headlines do not corroborate a short on an
    oversold coin."

### P2 — governance and ops

12. **Reviewer prompt: regime appropriateness.** "Name the market regime
    this body assumes; state whether the last 4 weeks of tape match; reject
    on mismatch."
13. **Doc/DB sync in the release process.** `docs/playbook/vN.md` must carry
    the same body the engine loads; add a CI or startup check comparing
    `queen_playbook.body` to the doc file (hash in the commit trailer).
14. **Stand-down cadence.** After N hours without a quorum, drop perception
    and worker cadence (~$0.15/day and thousands of worker calls for zero
    fills is boredom, not diligence).
15. **Wire or delete `taker_flow`** (`src/agent/flow.rs`): a flow channel
    independent of news would make this week's quorums meaningful; leaving it
    unwired keeps the "second channel" a headline-reading habit.

### Keep

The structure-first grammar (fade confirmed extension, never anticipate), no
averaging, one position per coin, the two-channel minimum, the 1h lower-low
veto on longs, the MR-short veto, the `min_profit_r` close guard, the
flat-book standing. Those kept a $525 account alive through a multi-hundred-
billion-dollar market wipeout.

---

## 6. What to do *now*, before the next session

1. **Re-import the repo v11 risk-model sentence into the live DB** (or
   approve the sync v12). Do this before any other decision — it is a
   five-minute fix for a live false premise.
2. **Leave the book flat through the two catalysts on the calendar:**
   **Nvidia Q3 (Nov 18)** and the **October FOMC minutes (Nov 18)** — the
   latter is RoboForex's flagged "main catalyst". Nearest price events:
   **$62,490** (RoboForex break level → 60,400 target), the **$61,946–62,112
   four-month low**, then **Deribit's $60k put wall (~$900M OI)** and **$57.7k
   (July low)** below; **$65,747** (daily-close repair) and the
   **$68–73k 200-week/200-DMA cluster** above. Neither side is tradable for
   this engine on this tape: valid shorts require a completed 1h close below
   the prior 20-bar low on 1.5× volume; valid longs require a 15m reclaim
   (2 higher lows, close > EMA20, ≥1.5× volume) at reduced size. Nothing in
   v11 as loaded authorises more than that — and after `52b2744`, sizing is
   the Queen's call, so the *only* binding discipline is the one the
   playbook/prompt gives her. Make it explicit.
3. Do not re-prompt toward aggression. The change that alters the next
   decision is §5.0 + §5.2 + §5.3, not a pep talk. If a v12 is proposed, §5
   items 7, 8, 10 are its body; item 2 is the code behind it; neither waits
   for the next trade.

---

*Inputs: `data/autobees.sqlite` (read-only, 2026-11-17 ~07:00 UTC),
`data/market-live/*-20261117.jsonl`, `data/metrics/daily-20261117.json`,
`data/equity/20261117.jsonl`, HEAD `b720a64`, commit `52b2744` (risk-model
change), external tape per `docs/playbook/market-conditions-2026-11-17.md`.*
