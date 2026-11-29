# Playbook v15 analysis — the advisory-card doctrine and its drift

**Date:** 2026-11-19
**Scope:** the active Queen playbook (`docs/playbook/v15.md`), the code at
`a4b43b1`, the live record in `data/autobees.sqlite` since v15 activation,
the running image (`autobees-engine:local`, built 2026-11-19 18:51 +0700,
containers started 19:50 +0700; headers of every number below are UTC).
**Status:** findings and proposed decisions. No code or database was
changed by this analysis.

## Snapshot

| Property | Value |
|---|---|
| Active version | v15 (activated 2026-11-18 14:00:49) |
| Body hash | `131da9f0ac6ef6fb1d8e9eec5413fd4b17f0b542b330eda275335d9f5eff9a8d` — matches the audit row |
| Tracked copy | `docs/playbook/v15.md` is byte-identical to the DB body (drift clean) |
| Prose | 391 words (block-stripped) of 500; all five required sections present |
| Gate block | `selection.volume_bars: 20`, `selection.volume_ratio: 1.5` |
| Live since activation | 165 cycles (2026-11-18 14:02 → 2026-11-19 13:02): 164 holds, 1 act |
| Deep-loop turns | 7 of 165 cycles; 158 took the confirmed-all-HOLD fast path |
| The one act | SOLUSDT long, $500 notional, 5x, stop 72.70, confidence 0.94, edge trend |
| Outcome of the act | Closed by the venue during reconcile at 2026-11-18 22:48; pnl -1.96 USDT, -1.19R |
| Equity | 513.66 (peak 2848.64; the peak is the already-flagged stale high-water mark) |
| Calibration | pooled live mean Brier 0.3226 (15 samples, `data/metrics/daily-20261119.json`) |

## What v15 changed relative to v14

v14 was the text alignment of the contract-hardening tranche. v15 went
further: it removed the entry-gate framing entirely and declared the card
"advice" — the Queen may accept it, hold against it, or check it; a split
count is "too weak to size on, not a prohibition"; the mean-reversion short
veto became "pay for that history with smaller size or a wider stop"; the
hard "No funding-only entries" and the "Perception opportunity is the gate"
sentences were dropped; the 1.0R stop floor and the CALIBRATION clause were
restated. The intent matches the code direction of 2026-11-18 (prompt commit
`6494fb5`: "no volume multiple gates an entry"). The text shipped, the code
kept moving after it, and the body was never re-checked against that code.

## Enforcement matrix

| v15 claim | Enforcement |
|---|---|
| Five sections, 500-word cap, forbidden phrases | `playbook.rs:32-80` — holds (391 words) |
| Gate parameters | `levels.rs:166-238`; consumed by the reclaim reading only (`reclaim_confirmed`); `require_range_reading` is retired — accepted and ignored (`levels.rs:198-206`) |
| "Two agreeing channels, price structure and flow, are the edge" | CORE RULES 3-4 in `runtime.rs:293-315` — prompt-level; the code counts nothing |
| "One correlated position per direction (30d daily returns, \|rho\| >= 0.7)" | `correlation.rs`; `AGENT_CORRELATION_CAP` defaults true (`config.rs:384`), wired live (`runtime.rs:640`); refuse-on-unreadable. Enforced at open |
| "1.0R stop floor; a merely expensive stop is a warning you may accept" | `risk.rs:COST_RATIO_FLOOR = 1.0`; warning at `AGENT_COST_RATIO_MAX` (0.35, adaptive: ATR-scaled 0.35R–0.525R band) — matches the prose |
| Leverage 20x, margin fit, one position per coin, opposing side, USDT only | `validate.rs:236-310` and `execute.rs:269` — enforced |
| No stop widening after entry | `protection.rs:44-105` — enforced (not a percentage cap) |
| Universal filter: top-10 COIN/USDT perpetuals, TRADING, >= $100M turnover | `runtime.rs:is_tradeable_usdt_coin` — enforced |
| "Flow votes only on at least two coin-specific mentions whose sentiment matches the side" | Not code; the news tool reports per-coin mention counts (`tools.rs:717-758`, `rss_news.rs:190-246`) and the Queen reads them. Fine as prose, but see F2 |
| "The recommendation card is the whole sensed board … with Laya's side and the code's channel count" | Partly false. The card renders Laya's side and the readings, but no channel count exists anywhere: `recommend.rs::compact_line` prints coin, side, 1h/15m readings, class stats and cost — no flow, no vote count. No "all readings agree" string is ever emitted |
| "… or commission a worker to check it" | Dead capability. Workers were removed 2026-11-19 07:54 (`d7ff543`); the prompt's EVIDENCE block states "There is no staff to commission and no second model to ask" (`runtime.rs:347-352`) and `runtime.rs:755` asserts `spawn_worker` is absent |
| "Read the CALIBRATION block: when pooled Brier is above 0.25, size down" | Block exists in the pack; no code acts on it. Enforced nowhere |
| "Mean-reversion shorts are 0/4 for -1.38" | Record confirms 0/4 live SOL shorts, -0.456/-0.400/-0.196/-0.330 = -1.38 USDT. The label "-1.38" is unlabeled PnL, not R |
| "Average never / widen never" | Average: nothing; widen after entry: `protection.rs` enforces. Never average remains unenforced |

## Findings

**F1 (high) — v15 instructs the Queen to commission a removed capability.**
"Accept it, hold against it, or commission a worker to check it"
(`docs/playbook/v15.md:13`). The worker staff, the spawn tool, the memo
store and the fan-out were removed in `d7ff543` (2026-11-19), and the image
running since 12:50 UTC has none of them. This sentence reached the live
model verbatim on every cycle since activation. The validator cannot catch
it (its forbidden list covers news-veto/funding/stop phrasings only), and
the reviewer was never run on v15 (the review table stops at v11). The same
failure class as v13-F1: the playbook describes a world the code left
behind.

**F2 (high) — the reviewer is bound to a phantom card.** `CODE_CONTRACT`
(`playbook_review.rs:530-560`) tells the model-reviewer that "the code
counts the channel votes (flow with >= 2 coin-specific mentions,
structure-15m reclaim, price-structure setup) and reports them on the
card". Nothing on the card reports any such count, and no code counts one.
A reviewer that trusts this contract would approve a v15-like candidate
because it "matches the code". The authoritative contract and the playbook
prose drifted together; the only person who can catch the class is the
owner, which is why owner-gating is the current backstop — but the owner
read the four-sentence v14 diff, not a check of v15 against the running
code. Fix the contract to name the actual card fields (setup_code,
reclaim, higher_lows/lower_lows, range_pos_1h, RSI, volume ratio, ATR,
class stats, cost, Laya side) and re-review.

**F3 (high, behavioral) — the one act under v15 violated the clause the
playbook itself mandates.** The 2026-11-18 21:52 cycle opened SOLUSDT long
at $500 notional, 5x, confidence **0.94**, with 7 news_sentiment=+1 mentions.
Pooled live Brier at the time was ~0.32; the CALIBRATION clause says size
down above 0.25. The sizing was full, the outcome was Brier 0.88
(`queen_calibration` 2026-11-18 22:48: said=0.94, realised=0, brier=0.88),
and the venue closed the position ~56 minutes later. The stated-probability
signal the card deliberately withholds (`0.98 bucket → 20% hit rate at 1h`,
commit `d7ff543`) is the exact regime the Queen traded full-size. v15
authorizes the act; it does not excuse 0.94 stated against a 0.32-Brier
record — that is precisely what the CALIBRATION clause exists to refuse, and
nothing in the code refuses it.

**F4 (medium) — v15 shipped without its change record.** v14's activation
left `docs/playbook/change-2026-11-18-v14.md` with the hash diff, the
verification table and the deployment warning. v15 left only a commit
message (`fc74722`) and the DB audit row. Reconstruction of what changed
and why required the audit table, the commit log and this analysis; the
record is not in the repo. The deployment warning attached to v14 was not
re-checked for v15, and the skew arrived within 30 minutes in the form of
`6494fb5`.

**F5 (medium) — deployment skew is now structural, not incidental.** v14
warned the running image would not contain the new code until a rebuild;
v15 repeated it. Between activation (2026-11-18 14:00) and the rebuild
including `d7ff543`/`6794dbb`/`5fb655c`/`a4b43b1` (image `da1c6011e0e2`,
containers started 2026-11-19 12:50), the prose and the running engine
disagreed about workers, Laya's side semantics and the reclaim opposition
handling. Verifiable in the journal: holds produced before the rebuild keep
citing "volume ratio … below the required 1.5" as a veto (e.g. 2026-11-18
22:12–23:49); the first holds from the rebuilt image (2026-11-19 13:02)
cite the Core Rule 3 quorum instead. The bookkeeping fix exists — the
Dockerfile builds from source and the compose mounts `./docs/playbook` —
but the activation procedure does not include a "image built after the
commit that activated the version, verified via container start time" step.

**F6 (medium) — the mean-reversion sentence is a strategy change smuggled
into an entry-gate tranche, and it contradicts two other sentences.** "Pay
for that history with smaller size or a wider stop" (v14: "that geometry is
a veto, not a discount") — the record behind the number is unchanged (0/4,
all SOL shorts, -1.38 USDT total). "Or a wider stop" contradicts "Stops sit
at the structure level that invalidates the thesis, never a fixed percent"
(risk_model) and sits awkwardly against invalidation's "never average or
widen" (a wider entry is not a widened stop, but the text now offers both
directions in one line). The discount was never re-argued on new evidence;
it was relaxed in the same edit that removed the entry gates. If the owner
wants the rule relaxed, it should say "smaller size" only; if the evidence
changed, v16 should quote it.

**F7 (low) — the gate block retunes the reclaim baseline, and the text
hides that.** `volume_bars: 20` (default 10) feeds the 15m reclaim
computation the card reports; `volume_ratio: 1.5` is its confirmation
threshold. The prose elsewhere says no volume multiple is an entry threshold
and the prompt says the same. A reader of the block alone (the model sees
the block excluded from the pack, but the reviewer and the owner see it in
the body) will read it as an entry gate. One sentence in `tool_preferences`
would pin it: "The parameter block sets the code's reclaim-reading baseline;
nothing refuses a trade on it."

**F8 (low) — "A split count …" and "the code's channel count" promise a
number that does not exist.** There is no count on the card or in the code.
The phrase should be "a split board" or dropped. Same class as F2: the
playbook, the reviewer contract and the journal all talk about a vote
count; none is produced.

**F9 (observation) — the calibration clause is the load-bearing sentence,
and it is decorative.** Live record across v14+v15: 13 trend trades net
-13.64, 2 news trades net -2.14, 4 mean-reversion trades net -1.38 — every
live edge class negative; pooled Brier 0.3226; mean expectancy -1.05R. The
playbook says size down above 0.25 Brier and never add to a decayed edge;
no code sizes down, no attribution retires a class, and the one act of the
tranche took full size at 0.94 confidence. Until this clause either gains
a mechanical consequence (a confidence/Brier cap in sizing, or automatic
class retirement via `AGENT_EVOLVE_TRADES`) or is deleted, the text is
self-exoneration, not risk management.

**F10 (observation) — the fast path is doing its job, which is why nothing
trades.** 158 of 165 cycles took the confirmed-all-HOLD fast path; the
journal since activation is unanimous "no two-channel agreement / Laya HOLD".
v15's softening changed nothing about the cadence: the Queen still cannot
find an edge, and the one edge she found lost -1.19R. The open question
is not whether the playbook permits the trade — it does — it is whether the
edge exists at all. The playbook cannot fix signal scarcity; it can only
decide how honestly the absence is reported. v15's "the card is advice" is
the right doctrine for that.

## Decisions (proposed; owner-gated)

- **D1 — store and activate v16 as a purge, not a strategy change.** Remove
  the worker reference ("check it with a tool", the wording the card header
  already uses); replace "the code's channel count" with the actual card
  fields; label -1.38 as USDT summed over the four live SOL shorts; delete
  "or a wider stop"; add the reclaim-baseline sentence; keep the 1.0R floor,
  the CALIBRATION clause, the correlation sentence (it matches
  `correlation.rs`), and the two-channel definition.
- **D2 — fix `CODE_CONTRACT` before v16 is reviewed.** Replace the
  channel-count sentence with the actual card contract; then run v16 through
  the playbook reviewer and require `code_claims_match: true` and
  `fits_tape: true` before activation. Do not activate v16 on owner eyes
  alone a second time.
- **D3 — activation procedure gains a build step.** Any playbook write that
  changes doctrine is activated only after (a) the image is rebuilt from the
  commit that carries the matching code, (b) the container start time is
  checked against the activation time, (c) the tracked copy hash is verified
  against the audit row, (d) a one-page change record lands in
  `docs/playbook/` the way v14's did.
- **D4 — the calibration clause gets a consequence or a retirement.** Owner
  decision between: (a) a code cap that refuses opens sized above the
  CALIBRATION-block conviction ceiling when pooled Brier > 0.25; (b) the
  attribution loop actually retiring `trend` (13 net-negative live trades
  qualify today) via `AGENT_EVOLVE_TRADES`; or (c) explicit acceptance that
  the clause is advisory and the record is the risk model. (c) should also
  say the clause is advisory in the body, or it is noise.
- **D5 — keep the mean-reversion short veto.** The record argues against
  the discount, not for it. If the owner wants it re-litigated, v16 should
  carry the evidence both ways; mean-reversion shorts should not open at
  full size on the strength of a relaxed sentence.

## Non-goals

- Re-litigating the card-advice architecture itself; the direction is right.
- A percentage-of-equity risk cap; leverage/margin/stop-side/cost-floor/
  correlation remain the hard bounds.
- Retraining, retuning Laya, or changing the perception gate.

## Status

- **2026-11-19 — D1 drafted and activated.** `docs/playbook/v16.md`
  (441 words, validator `valid`): drops the worker reference, the phantom
  "channel count", and the "wider stop" alternative; restores the
  mean-reversion veto with the -1.38 figure labeled as USDT; adds the
  reclaim-baseline and advisory-calibration sentences. v16 is **active**
  (audit row 11, drift `match=true`); see
  `docs/playbook/change-2026-11-19-v16.md` for the full record, including
  the owner override of the stored `reject` review.
- **2026-11-19 — D2 drafted; D2's review gate resolved by owner override.**
  `CODE_CONTRACT` in `playbook_review.rs` and `REVIEW_SYSTEM` rule 3 describe
  the actual card (fields listed; no vote count computed or printed; no
  worker staff exists). The v16 review ran under the fixed image and read
  `reject` deterministically (removed-guard veto on the two reworded
  false-claim sentences); the owner activated anyway. The reworded-guard
  exemption is designed, not implemented.
- **D3 — done.** Engine image rebuilt from `373e182` (built 2026-11-19
  20:21 +0700) and restarted before store/activation; venue reconciled
  clean (0 positions). Change record exists; tracked copy hash verified
  against the audit row.
- **D4 — resolved as advisory.** The clause states it is not enforced;
  attribution retirement was not wired.
- **D5 — kept the veto.** Over the analyzer's recorded objection.
- Commits: `373e182` (reviewer contract fix), `e60981d` (drafts),
  later activation-record commit.

## Acceptance criteria

1. `docs/playbook/v16.md` contains no reference to workers, memos, spawn
   tools, or a "channel count"; `grep -i 'worker\|count' docs/playbook/v16.md`
   returns nothing actionable.
2. `CODE_CONTRACT` describes the actual card fields; a reviewer run on v16
   returns `code_claims_match=true` and `fits_tape=true`.
3. The change record `docs/playbook/change-2026-11-19-v16.md` exists with
   hashes, the build/start verification, and the diff.
4. The image running at activation is newer than the commit that carries
   v16; the activation audit row and the container start are ordered.
5. `validate_playbook_body(v16)` passes; drift reports `match=true`.
6. The mean-reversion sentence names a size reduction, not a wider stop.
7. The calibration clause either has a named enforcement hook (setting or
   attribution retirement) or states it is advisory.
8. `cargo test --jobs 2` passes on the tranche that carries v16.
