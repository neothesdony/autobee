# AutoBees — Gate audit: why the quorum never fires, and what "winning" requires

**Scope:** read-only audit of the live gate's refusal behaviour, evidence quality, and trading outcomes. Data: `data/autobees.sqlite` (as of 2026-11-17, ~1775 cycles), `data/equity/*.jsonl`, branch `main` ahead of `origin/main` with a rustfmt-only `src/agent/reconciler.rs` diff. No code, config, or data was modified.

**Status:** findings only. Every recommendation in §5 requires explicit owner approval before implementation.

**Related:** `docs/superpowers/plans/2026-11-17-sense-the-board-first.md` (pending, separate concern), `docs/ANALYSIS-2026-11-02-evidence-loop.md` (prior loop analysis), `src/agent/sizing.rs` (gate), `src/agent/loop.rs` (memo producers).

---

## 1. Executive summary

The bot does not trade, and when it does, it loses. Neither fact is primarily a gate bug — and neither is fixed by loosening the gate.

1. **The quorum is structurally hard to reach.** Only price-structure votes reliably. Flow votes only with ≥2 coin-specific mentions and non-neutral sentiment; the 15m-reclaim channel fires only on a confirmed volume-backed reclaim. The bot correctly holds almost every cycle: live act rate is ~9.9% (107 of 1083 live cycles).
2. **The largest live refusal class is self-inflicted.** 27 of 50 live evidence vetoes are "short at the range extreme" — the Queen proposing exactly the trade the playbook forbids, then being refused by the range filter. The gate is not the thing stopping the bot; the Queen's short-side selection is.
3. **Trading edge is negative.** Excluding wallet adjustments, live PnL is **-6.21 USD over 16 closed trades** (trend: -7.43 over 11, 36% hit; mean-reversion -1.38 over 4, 0%). Paper: +7.59 over 29. Calibration is overconfident everywhere: live 3/12 (Brier ≈ 0.270), paper 11/27 (Brier ≈ 0.272).
4. **Equity is flat because deposits are flat-funded, not because trading wins.** The `wallet` adjustment rows (+444.63, -0.26, -0.42, +3.42, +78.24 ≈ +525.6) account for the balance; trading PnL inside that is negative.
5. **No position sizing or risk rule should be loosened.** The risk layer (margin, cost, risk-cap, below-min-notional vetoes) is doing its job — 40 of 111 `code_veto` journal entries are risk/cost/execution refusals, not evidence complaints.

"Win" is not currently measurable as a system property: the bot has 16 live trades with negative expectancy and overconfident stated confidence. The honest reading of the data is that the edge is unproven to negative, and the correct posture is fewer, better-chosen trades — not more.

## 2. What the data shows

### 2.1 Cycles and decisions

| Slice | Act | Hold | Act rate |
|---|---|---|---|
| Live | 107 | 976 | 9.9% |
| Paper | 39 | 653 | 5.6% |

Non-empty decision actions: live 188 / 958 decisions; paper 630 / 1058. (`hold` cycles with actions > 0: 476 actions logged under a hold outcome — semantics worth a look.)

### 2.2 Trades and PnL (excluding `wallet` adjustment rows)

| Mode | Trades | PnL | Hit rate |
|---|---|---|---|
| Live | 16 | **-6.21** | trend 4/11 (36%) |
| Paper | 29 | +7.59 | — |

Live by class: trend 11 → -7.43 (36% hit); mean-reversion 4 → -1.38 (0%); news 1 → +2.60 (n=1). The thesis table shows 2 open trend shorts at confidence 0.55 each — yet the equity snapshot shows zero open positions. Either the thesis rows are stale or closes are not being settled back to `queen_thesis`: investigate, do not assume.

### 2.3 Calibration

| Pool | Samples | Hits | Brier |
|---|---|---|---|
| Live | 12 | 3 (25%) | 0.270 |
| Paper | 27 | 11 (41%) | 0.272 |

Bucketed live: said 0.5–0.6 → realized 0.20 (10 samples); said 0.6–0.7 → realized 0.50 (2 samples). The Queen states ~0.5–0.6 regardless of outcome. Nothing in the data supports sizing up at current stated confidence.

### 2.4 The veto census (`queen_journal`, kind = `code_veto`, n = 111)

| Family | Live | Paper | Total | Note |
|---|---|---|---|---|
| range-extreme short (`range_pos_1h` at the low end) | 27 | 0 | 27 | Playbook's own short rule enforced. The Queen keeps proposing these. |
| no quorum ("fewer than two" / "no channel agreement") | 19 | 13 | 32 | Price-structure alone or news absent; the expected failure mode. |
| opposed by a voting channel | 4 | 3 | 7 | Working as designed. |
| channels conflict (both sides ≥2) | 0 | 4 | 4 | Rare; correct machinery. |
| coin not sensed this cycle | 0 | 1 | 1 | The exact failure the sense-the-board plan targets. |
| **Evidence vetoes, subtotal** | **50** | **21** | **71** | |
| non-evidence (margin / cost / risk / exec / bad_intent / below-min / unknown-symbol / protection) | — | — | 40 | Risk layer working as designed. |

Evidence-veto coins, most-hit first: BTCUSDT 15, XRPUSDT 9, SOLUSDT 8, ETHUSDT 7, BATUSDT 6, ZECUSDT 5, BCHUSDT 5, then a long tail. Evidence-veto journal texts seen: "fewer than two channels agree", "no channel agreement (setup reading)", "evidence opposes the side (trend reading)", "coin not sensed this cycle", "short at the range extreme (X.XX)".

### 2.5 Why the quorum is structurally hard

From `sizing.rs` (`CHANNEL_KEYS = [(flow, [news_sentiment]), (structure-15m, [reclaim])]`, `PRICE_STRUCTURE_KEYS = [trend, setup]`, `MIN_AGREEMENTS = 2`) and `loop.rs` (memo producers):

- **price-structure** votes whenever a structure memo exists — the only reliable vote.
- **flow** votes only when memo `mentions >= 2` **and** sentiment is non-neutral. In a 764-memo tail sample, `news_sentiment` appeared as parseable text in 1/764 lines; the gate consumes the numbers map, not the text, but the sparsity is structural: most cycles have no ≥2-mention coin-specific news, so flow abstains.
- **structure-15m** votes only on a confirmed 15m reclaim with volume expansion (inline producer in `loop.rs`) — rare by construction.
- **positioning** (funding/OI) is telemetry only and never votes.

Net: most cycles the bot has exactly one vote available; quorum needs two. This is a design property, not a bug — but it means the system, as tuned, can only act when news flow and price structure coincidentally align, which is rare, and exactly why every act decision is precious and must be high quality.

### 2.6 The range-extreme finding deserves emphasis

27 live vetoes were shorts proposed at `range_pos_1h` ≈ 0.01–0.18. These are falling-knife shorts the playbook explicitly forbids. The gate caught them all. The fix is not to weaken the gate; it is to stop the Queen proposing them (prompt/selection), or to surface `range_pos_1h` to her — which is precisely what the pending sense-the-board plan does by widening the EVIDENCE board. Both improvements are needed; neither alone addresses everything (see §5).

### 2.7 Data gaps (why offline replay was not possible)

`queen_worker_memos` persists `text`, `findings`, `confidence`, and the coin via the worker question, but **not** the `numbers` map the gate consumed. Text parse rates in a 764-memo sample were too low and too noisy to reconstruct votes. Consequences: no offline counterfactual of "what would the gate have said last week"; no per-channel contribution attribution over history; audits must be done live or with future persisted data.

Separate bookkeeping gaps:
- `decisions` rows with non-empty actions (188 live) exceed live act cycles (107) — semantics unclear; naïve counting inflates act counts.
- 2 theses marked open (trend shorts, 0.55 confidence) with zero positions in the equity snapshot.
- `hold` cycles recorded 476 actions — actions logged under a hold outcome.

## 3. What this does *not* show

- No evidence the strategy is profitable. n=16 live trades, negative expectancy, overconfident stated confidence.
- No evidence the gate is broken. Every observed refusal class maps to a designed control working.
- No evidence that loosening quorum, lowering `NEWS_MIN_MENTIONS`, or weakening the range filter would help; each would increase trade frequency into a negative edge.
- No way to score the 27 vetoed shorts retroactively (numbers not persisted) — but 0/27 is the prior anyone should adopt absent evidence.

## 4. Interpretation

AutoBees today is a well-instrumented no-trade machine with a small, unprofitable sample of forced trades. The gate is doing its job; the Queen's proposal quality and the evidence supply are the binding constraints; the data layer cannot yet answer "what would have happened" questions. "Trade and win" reduces to three concrete problems, in order:

1. **Proposal quality** — the Queen proposes forbidden trades (27 range-extreme shorts). Fix selection, not the gate.
2. **Evidence supply** — one reliable voting channel; flow abstains almost always. Either give flow a denser signal (or a second independent channel), or accept rarity and make rarity profitable via sizing/selection.
3. **Observability** — persist memo numbers so audits, replays, and calibration attribution become possible.

## 5. Recommendations (require owner approval; none applied)

**R1 — Ship the pending sense-the-board plan** (`docs/superpowers/plans/2026-11-17-sense-the-board-first.md`) as scoped, including `range_pos_1h` in PROMPT_KEYS. It fixes the unsensed-coin class and the EVIDENCE visibility gap. It will not, by itself, create quorum most cycles — set expectations accordingly.

**R2 — Persist memo `numbers`** (one JSON column on `queen_worker_memos`, or a side table). Smallest change with the largest audit leverage. Unblocks replay, per-channel contribution analysis, and calibration attribution.

**R3 — Stop the range-extreme short leak at the proposal layer.** Either hard-block shorts with low `range_pos_1h` in the Queen's validation path (mirroring the gate, but earlier and cheaper), or add the playbook line to the EVIDENCE/prompt contract so she stops proposing them. Prefer the explicit validator; prompts drift.

**R4 — Do not touch quorum, `NEWS_MIN_MENTIONS`, sizing caps, or the range filter** without a persisted-data study showing they bind incorrectly. Current evidence points the other way.

**R5 — Re-baseline calibration reporting** (ex-adjustments PnL, per-class hit rate, stated-vs-realized curve) into the dashboard or a weekly report, so "winning" is measured on trading, not deposits.

**R6 — Reconcile the 2 phantom open theses** against the venue; close them in the book if flat. (Likely a bookkeeping bug in the close path, not risk.)

**R7 — Define "win" before more engineering:** e.g., ≥30 live trades, hit rate ≥ 50%, Brier < 0.25, profit factor > 1.0, ex-adjustments. Gate further strategy work on that definition.

**R8 — Governance:** keep the rustfmt-only `reconciler.rs` diff out of this audit; keep the pending plan uncommitted until you decide on A/B scope.

## 6. Reproduction

All figures above are regenerable with read-only queries against `data/autobees.sqlite` (mode=ro) and `data/equity/20261117.jsonl`:
- cycles/decisions/trades/calibration splits: `queen_cycles`, `decisions`, `queen_trades` (exclude `edge_class='adjustment'`), `queen_calibration`;
- veto census: `queen_journal` where `kind='code_veto'`, classified by regex over `text` (range-extreme / fewer-than-two / opposes / conflict / sensed);
- worker population and memo parse rates: `queen_workers` join `queen_worker_memos`, 764-row tail, `key=value` regex.

No writes were made to the database, the repo, or the venue. The only artifact produced is this file.
