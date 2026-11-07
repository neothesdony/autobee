# AutoBees — fill fidelity and paper/live parity, 2026-11-07

**Scope:** the fill path (`src/exec/`, `src/exchange/`, `src/ledger.rs`, the execution and guard sections of `src/agent/loop.rs`), the reconciliation path, and the parity record in `data/`.
**Evidence base:** code at `53bfdb5` (clean tree, 3 untracked files), `cargo test` (460 passed / 0 failed / 44 suites), `cargo clippy --all-targets` (0 warnings), the running container `autobees-engine-1` (up 8 h, healthy, `MODE=paper`, `DRY_RUN=true`), `data/autobees.sqlite` (568 decisions, 19 trades, 11 theses, 18 calibration rows, 1 495 journal rows, 3 460 workers), the paper ledger snapshot in `meta:ledger:paper`, and `data/fills/*.jsonl`.
**Status:** diagnosis. No code changed, no execution.

---

## 1. The thing I own, stated as a testable claim

The desk's one result is: *the same signal produces the same fill live as in paper, and the ledger reconciles to the exchange.*

Both halves are measurable, and neither is currently measured:

| Claim | How it would be proven | What exists today |
|---|---|---|
| Same signal → same fill | Replay one `QueenIntent` through both executors and diff qty/price/fee | `tests/parity.rs` (3 tests) compares **quantity and lot rounding only**; price and fee are compared against constants, not against a live fill |
| Ledger reconciles to the exchange | A statement that re-derives cash and positions from the venue's own trade/income rows and diffs them to the local book, PASS/FAIL per symbol | `QueenLoop::reconcile` (`loop.rs:368-543`) **adopts** the venue book and journals a divergence string. It books no statement, computes no delta in cash, and only runs when `mode == "live"` |

Everything below follows from that gap.

## 2. What the fill path actually does

**Paper** (`src/exec/sim.rs`): `place()` reads a price, floors the quantity to the venue step, computes `fee = notional × SIM_FEE_BPS / 10_000`, and returns a fill. There is no slippage term, no spread, no partial fill, no funding, no liquidation. The price it reads is `self.marks` **or** a fresh `ticker().last` (`sim.rs:51-57`), and `build_executor` hands it an **empty** mark map (`exec/mod.rs:28`). So in the running engine every paper fill is priced from a new `last` read at fill time.

**Live** (`src/exchange/binance/executor.rs`): a `MARKET` order by base quantity (`market_body`, `executor.rs:772-797`, floored to the same lot step), an ambiguous outcome recovered by client id (`recover_order`, `executor.rs:333-352`), and the fee read back from `userTrades` (`order_fee`, `executor.rs:355-381`). Quantity parity is genuinely tight: both sides floor to the venue step and both trade the base quantity computed once at decision time.

**The one place paper and live deliberately disagree about *when* an exit happens:** live fires a venue-side conditional order (`closePosition=true`, `workingType=MARK_PRICE`, `executor.rs:744-764`) the moment the mark crosses the trigger. Paper has no venue, so the guard closes on its own tick at the observed mark via a `place()` call (`guard.rs:60-75`, `loop.rs:659-708`). The parity plan already specifies how to fix this (`protection_fills`); it is unbuilt (§5).

## 3. Measured state

Paper book, snapshot `meta:ledger:paper` (2026-11-06 23:17 UTC):

| Field | Value |
|---|---|
| start cash | 500 |
| cash | 502.3842141284 |
| margin used | 9.71250 |
| open | BNBUSDT short −0.07 @ 693.750, stop 699.6, TP 684.04 |
| equity (snapshot) | 502.3520141284 |
| unrealised at snapshot marks | −0.03220 |
| closed trades | 19, Σ pnl **2.0528** |
| expectancy | **+0.108 / trade** |
| mean hold | 4.08 h (max 9.93 h) on the 10 theses with a recorded close |
| mean fill notional (last active day) | **53.25 USDT**, max 89.62 |

Edge attribution across the 19 trades: mean-reversion +2.939 (n=5), trend +1.685 (n=10), microstructure −0.789 (n=2), funding −1.782 (n=2). Positive now, on 19 trades — still a sample, not a verdict.

## 4. Findings

### P0 — the paper fill model has no slippage, so paper is structurally optimistic

`SimExecutor::place` fills at the observed price with a flat 4 bps fee and nothing else (`sim.rs:71-113`). Live market orders pay spread plus impact, and a live stop pays both *plus* the distance the market travels between the mark crossing the trigger and the fill.

The sensitivity is not hypothetical. At the current mean fill notional of 53.25 USDT, each unmodelled basis point of slippage costs 0.005 USDT per fill. With ~2 fills per round trip:

| Unmodelled slippage per fill | Cost per round trip | Share of the 0.108 expectancy |
|---|---|---|
| 2 bps | 0.021 | 20 % |
| 5 bps | 0.053 | **49 %** |
| 10 bps | 0.107 | 99 % |

So the honest statement of the current paper result is: **+0.108/trade gross of any execution cost, which is indistinguishable from zero on 19 trades once 5 bps of real slippage is admitted.** The engine cannot currently tell the operator which of those rows is true, because the simulator has no slippage input to vary.

This is the single most important finding for this desk and it is not in the 2026-11-04 parity plan: that plan fixes *where* paper exits fire, not *at what price* it fills.

### P0 — nothing reconciles the ledger to the exchange; reconciliation is adoption, not a statement

`reconcile()` reads the account and **replaces** the local book with `Ledger::from_account` (`loop.rs:448-465`). It journals a prose note when the two disagreed (`loop.rs:468-479`), and it refuses new risk until the read succeeds. That is good safety behaviour, but it is not reconciliation:

- **No cash delta is computed.** The venue's `wallet` becomes `cash` wholesale (`ledger.rs:84`). If the venue's wallet and the engine's realised PnL disagreed by any amount — funding, a fee in another currency, a missed fill, a liquidation fee — the difference silently disappears into the new `cash`.
- **No per-trade comparison.** `userTrades` is called only to price a commission (`executor.rs:355`), `income` only for funding (`executor.rs:708`). Nothing walks the venue's own trade rows against `queen_trades`.
- **No artifact.** There is no daily reconciliation file, no PASS/FAIL, no alert on a mismatch. The desk rule "reconcile daily; an unreconciled day is P0" has no code behind it.
- **Paper is exempt** (`loop.rs:369-371` returns `true` immediately), so the paper ledger is never checked against anything, including its own fill history.

### P0 — the paper ledger's own invariant is already broken by 0.331 USDT, and no code can see it

From the snapshot: `cash 502.3842141284` against `start 500 + Σ trade PnL 2.0528 = 502.0528`. The difference is **+0.3314141284** (0.066 % of start).

That difference can only be one of: an exit whose cash delta never reached `queen_trades`, an entry fee that was never charged, or a snapshot restored against a trade table from a different moment. The code admits a mechanism for the last one: in the Queen's execution path the paper snapshot is persisted **before** the trade row is written (`loop.rs:1427-1436` saves the ledger, `loop.rs:1491` records the trade), so a restart or crash in between leaves cash ahead of the trade table permanently. The guard path does the opposite order (`loop.rs:708` then `loop.rs:742`) — two orderings, one invariant, no check.

I cannot currently prove *which* of the three happened, and that is the finding: **the data needed to answer it does not exist.** The fill archive (`data/fills/*.jsonl`) records `symbol, side, qty, price, leverage, ts` and **no fee** (`loop.rs:1542-1553`, `loop.rs:754-767`), so cash cannot be re-derived from fills even in principle. I checked the archive's completeness by replaying all 56 fills: it reconstructs five positions (BTCUSDT, BCHUSDT, BATUSDT, DASHUSDT, BNBUSDT) where the ledger holds one. The archive is not a replayable record of the book.

For a desk whose subject is fidelity, §4.2 and §4.3 are the same defect stated twice: **the ledger asserts, nothing verifies.**

### P1 — the parity plan that fixes the exit seam is 0 % executed

`docs/superpowers/plans/2026-11-04-paper-live-parity.md`: **42 unchecked steps, 0 checked.** Its deliverables are absent from the tree — `protection_fills`, `protection_gap`, `reconcile_pending`, paper funding and the dashboard mark all return nothing under `grep`. It is committed (`bfbbe1d`) but never started.

The consequences today, in order of severity:

1. **Paper exits at the trigger price, live exits at the market.** Every paper stop is a zero-slippage exit by construction, which is the P0 above wearing a different hat.
2. **A live venue-side stop fill is invisible for up to 300 s** (`reconcile_secs` default, `loop.rs:127`). `guard_tick` does set `reconcile_due` when a crossed level produced no fill (`loop.rs:654-662`), so the window is usually short — but between the venue firing and the reconcile, the engine still believes it holds the position, keeps it in the position cap, and keeps judging its stop.
3. **`sync_protection` cancels every algo order and re-places** (`executor.rs:597-706`) with no read-back verification. A sync that rests the stop but fails to rest the take profit is only logged. With `allow_protection_widen=false` the cancel/replace churn is now rare (the no-op case was fixed in `379c50d`), but the unverified window remains.
4. **Paper books no funding at all** (`Executor::funding_since` defaults to zero, `types.rs:246-250`; `SimExecutor` does not override it). Quantified: mean hold 4.08 h ≈ 0.5 settlements × 0.01 % per 8 h on 53.25 USDT ≈ **0.0027 USDT per trade**, ~2.5 % of the measured expectancy. Latent at current size, material at 10× size — worth fixing for correctness, not for the PnL.

### P1 — the fee booked live may be understated

`order_fee` books only USDT-denominated commission and explicitly drops commission charged in another asset (`executor.rs:363-368`). A BNB-discounted account therefore books a smaller fee than the venue charged, and the difference is absorbed silently by the next reconcile. Paper charges a flat 4 bps in USDT. This is a real asymmetry in the one number the model is scored on (expectancy) and it is invisible in the archive because fills carry no fee.

### P2 — smaller, real

- **No liquidation model in paper.** At 5× leverage with the 10 %-equity-floor sizing (`61531c8`), a gap through the stop is a paper drawdown and a live liquidation with a fee. Nothing in the simulator can reproduce it.
- **`open` still requires no stop and no thesis.** `check_decision` (`validate.rs:50-85`) requires coin, side, positive size and confidence. Re-counted today: all **39** opens in the database carry both a stop and a thesis, so this is an unenforced rule, not an observed miss — but the parity question "would paper and live have exited at the same place" is unanswerable for a position opened without a stop.
- **Shadow replay is not a parity harness.** `evolution.rs` converts trims at `pos.entry` while live converts at the mark (`loop.rs:2652-2666`), and hard-codes `calibration_delta`/`selectivity_delta`. Anyone reading a shadow result as a parity result is misreading it.
- **Repo hygiene.** Two untracked plan files (`docs/superpowers/plans/2026-11-05-typesafe-integration{,-revised}.md`, 63 KB, differing) and a stray model-trace dump in the repo root (`par2.json`, a `chat.completion` from a qwen model). Neither belongs in the tree.

## 5. What is genuinely strong

Stated because the plan below must not disturb it:

- **Quantity parity is real.** Both executors trade the base quantity computed once at decision time, both floor to the venue step, and `market_body` never rounds up (`executor.rs:717-723`, `sim.rs:88-102`). The dust-position failure mode of notional orders is genuinely closed (`e6d85ad`, `b3d4953`).
- **Ambiguity is handled correctly.** A timeout is not a failure: the order is looked up by client id before the engine believes anything (`executor.rs:517-527`, `recover_order`), and a `5xx` is classified as ambiguous, never as a refusal (`executor.rs:222-227`).
- **The venue clock is measured, not assumed** (`ensure_time`, `executor.rs:120-132`), and a `-1021` drops the offset so the next call re-measures.
- **The guard is independent of the model** and refuses to act on stale marks (`loop.rs:642-650`). Paper and live judge a stop on the same price basis (`Ticker::stop_reference`, `types.rs:70-77`).
- **Reconcile refuses to overwrite a book that moved mid-flight** (`loop.rs:441-447`) and refuses new risk until a read succeeds. As *safety*, this is exactly right; it is only as *accounting* that it is thin.
- **460 tests green, clippy clean.** The suite covers guard, gate, parity, live-switch, ambiguity recovery and lot rounding.

## 6. Open questions for the owner

1. **What is the acceptable cost of a fill?** The plan below introduces `SIM_SLIPPAGE_BPS`. A default of 0 keeps the current paper PnL; 5 bps halves expectancy on today's data. Choosing the number is an owner decision, not mine, and it changes whether the current strategy is above or below water.
2. **Is the desk's result "paper predicts live" or "paper and live agree on quantity and mechanism"?** If it is the first, slippage and funding belong in the simulator and every parity claim needs a fill-level diff. If it is the second, the paper PnL should stop being read as a forecast at all, and the dashboard should say so.
3. **Which account is the reconciliation reference — demo or production?** `binance_demo_api_base` is honoured (`exec/mod.rs:44-47`) and the live path has never run (`mode=paper`, `DRY_RUN=true`, zero live fills). The first live run should be the first reconciliation, with the statement built before it, not after.
4. **Where does the daily statement live** — a file under `data/recon/`, a dashboard card, or both? I propose both, with the file as the record and the card as the view.

## 7. Verification pass (the double-check step)

Every number above was re-derived rather than remembered. What changed on the second pass:

- **The `cash` vs Σ PnL delta.** First pass assumed it was fees. Fees are *subtracted* from cash, so fees can only make cash **lower** than `start + Σ PnL`; the observed direction (higher by 0.331) rules fees out. The finding was rewritten around the three mechanisms that can produce it, and around the fact that the data to distinguish them is not recorded.
- **"Paper fills at the mark".** The parity plan's Task 1 asserts this; the code does the opposite (`sim.rs:51-57` resolves to `t.last`, and the mark map is empty at `exec/mod.rs:28`). The plan is describing the intended fix, not the current state. Corrected in §2.
- **"Reconcile proves the ledger".** It does not; it adopts. Corrected in §4.2, and the safety value of adoption is credited in §5 so the plan does not delete it.
- **Funding cost.** First written as "a material latent gap". Computed against the recorded mean hold of 4.08 h and the actual fill notional: ≈0.0027 USDT/trade (2.5 % of expectancy). Downgraded to latent, and the arithmetic corrected on the second pass (the first draft was off by 10×).
- **The fill archive.** First assumed complete and fee-bearing. It has no `fee` field and replaying it reconstructs four positions the ledger does not hold. Rewritten as a P0 sub-finding rather than a convenience.
- **`cargo test`.** 460 passed / 0 failed across 44 suites (counted from the suite lines, not eyeballed). `cargo clippy --all-targets` → 0 warnings.

## Appendix — where to look

| Concern | File:lines |
|---|---|
| Paper fill model | `src/exec/sim.rs:51-113` |
| Executor construction (empty marks) | `src/exec/mod.rs:21-55` |
| Live order body, lot floor | `src/exchange/binance/executor.rs:717-797` |
| Ambiguity recovery | `src/exchange/binance/executor.rs:333-352, 517-527` |
| Venue commission | `src/exchange/binance/executor.rs:355-381` |
| Protection sync | `src/exchange/binance/executor.rs:597-706` |
| Funding (live only) | `src/exchange/binance/executor.rs:708-714` |
| Executor trait, parity surface | `src/exchange/types.rs:203-250` |
| Ledger cash/realised rules | `src/ledger.rs:64-106, 152-217` |
| Reconcile (adoption) | `src/agent/loop.rs:368-543` |
| Guard exit + trade recording | `src/agent/loop.rs:627-787` |
| Queen exit + non-atomic persist | `src/agent/loop.rs:1427-1499` |
| Fill archive (no fee) | `src/agent/loop.rs:1542-1553` |
| Protection policy (landed) | `src/agent/protection.rs` |
| Unbuilt parity plan | `docs/superpowers/plans/2026-11-04-paper-live-parity.md` |
