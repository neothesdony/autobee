# AutoBees

An autonomous trading engine on Binance in which a single model makes every trading decision and
code owns everything that could cost money if the model were wrong.

## Language

### Trading

**Position**:
The local book's holding in one symbol. Long is a positive quantity, short is negative.
_Avoid_: holding, exposure, bags

**Venue position**:
What the exchange reports: a positive quantity plus a side. Same holding as a position, opposite
sign convention.
_Avoid_: exchange position, real position

**Adoption**:
Importing the venue's report as truth, at boot or on reconcile. The local book is overwritten, never
merged.
_Avoid_: sync, import

**Ledger**:
The local book of cash, margin in use and positions. It is a cache of the venue, not the record.
_Avoid_: account, portfolio, balance

**Mode**:
Paper (simulated fills) or live (real orders). Every record is scoped to one mode; nothing crosses
between them except as an explicitly declared prior.
_Avoid_: environment, environment type

**Fill**:
A completed execution at a price, carrying its fee and the leverage it was taken at.
_Avoid_: execution, trade

**Notional**:
Size expressed in quote currency rather than base quantity. An order may be given as either.
_Avoid_: size, value, amount

**Book step**:
The application of one admitted action, or one stop breach, to the ledger: the fills it produces, the
cash it realises, and the protection the book now carries. The cycle and the shadow replay cross the
same seam, so a rule that changes what the book holds lives in `agent::book`.
_Avoid_: execution step, trade handling

**Stop**:
The price at which a position is closed to cap its loss. Every position has one from the moment it
opens.
_Avoid_: stop-loss, SL, protective order

**Bracket**:
The maximum leverage the venue permits on a symbol, from its leverage tiers. It caps, and never
raises, what the engine will use.
_Avoid_: bracket order, tier, margin band

**Action**:
One instruction from the Queen: open, add, trim or close. A reply that names none of them is a hold.
_Avoid_: order, command, instruction

**Thesis**:
The one-sentence reason a position is held, paired with the condition that would invalidate it. One
per symbol per mode, written when the position opens.
_Avoid_: rationale, idea, conviction

**Journal**:
The append-only narrative record of what the engine did and why, in kinds (perception, thesis, hold,
protection, code vetoes, lessons, and others).
_Avoid_: log, diary

**Calibration**:
Stated confidence set against realised outcome, scored at exit. It answers whether the Queen's
certainty was earned.
_Avoid_: accuracy, confidence, hit rate

**Brier score**:
The squared error between stated confidence and outcome, averaged over a pool. Lower is better; the
engine also blends in a weighted prior from paper.
_Avoid_: error rate, score

**Range position**:
The location of the latest completed close inside a rolling high-low range, normalized from 0 at the low to 1 at the high. Used for gate decisions, not as a prediction by itself.
_Avoid_: range score, market position, oversold flag

**Confirmed breakdown**:
The most recent completed 1h bar closes below the prior 20-bar low on volume at least the configured multiple of the baseline. A wick alone is not a confirmed breakdown.
_Avoid_: breakdown candle, breakdown confirmation, fakeout

**Risk**:
The cash lost if the stop is hit, for one position. It is a distance to the stop, not a feeling about
the trade.
_Avoid_: exposure, drawdown, volatility

**New risk**:
Any open or add. A trim, a close, or a tightened stop is never new risk.
_Avoid_: trade, entry

**R**:
Profit or loss divided by the risk that was taken at entry. A close at +2R earned twice what it
risked.
_Avoid_: multiple, RR

**Rejection**:
A refusal by code, never by the Queen. It carries a stable reason code and is journalled as a code
veto.
_Avoid_: block, failure, skip

**Veto summary**:
The count of rejections by reason, shown on the dashboard. A report, not a gate.
_Avoid_: gate summary, error count

**Paper lessons**:
Journal entries from the paper mode that are allowed to reach live. The only narrative a mode may
hand to the other.
_Avoid_: paper memory, carryover

**Readiness**:
An informational strip saying how much closed-trade, calibration and shadow evidence exists. It
informs a reader; it gates nothing.
_Avoid_: gate, checklist, health

**Guard**:
The code-owned exit authority. It closes a stop-breached position without any decision and outlives
an owner pause.
_Avoid_: risk manager, monitor, watchdog

### Agent architecture

**Queen**:
The single model that makes every trading decision. She opens and sizes positions, writes theses, and
never senses the market and never closes a position.
_Avoid_: brain, model, agent, trader, bot

**Worker**:
One bounded, read-only reasoning shift over a single question the Queen needs answered. It reports
evidence and holds no authority to act.
_Avoid_: bee, sub-agent, helper, tool

**Channel**:
One of four fixed lines of sensing: price structure, positioning, flow, self-review. Fixed means the
Queen does not invent new ones per cycle.
_Avoid_: sensor, feed, source

**Memo**:
A worker's output, carried into a decision as evidence. Memos are attributed: the engine knows which
channel spoke and how strongly.
_Avoid_: report, result, finding

**Scan**:
The shortlist of symbols worth sensing this cycle, before any deliberation happens.
_Avoid_: screen, watchlist, filter

**Cycle**:
One think turn: perceive, decide, validate, record, execute.
_Avoid_: iteration, tick, loop

**Tick**:
The scheduler's periodic check of whether a cycle is due. Most ticks end without a cycle.
_Avoid_: cycle, wake

**Trigger**:
A market or clock condition that makes a cycle due: candle close, an ATR-sized move, stop proximity,
a funding flip, material news, or the review timer.
_Avoid_: signal, event, wake

**Perception**:
One single-shot judgement of whether there is an opportunity at all, taken before any deliberation.
It reads a structured snapshot — account, marks, structure, funding and headlines — never a
formatted map.
_Avoid_: sensing, screening, sentiment

**Perception gate**:
The `no_edge` label's own probability threshold. A veto stands only when the same judge answers
`no_edge` above the gate twice, over two encodings of the same question (the state's lists reversed and
the option order swapped); a failure or a disagreement
reaches the deep loop. The only gate that can prevent the Queen from being asked.
_Avoid_: gate, filter

**Option label**:
The string a `choice` question offers and the model returns verbatim, paired with the description
the model reads. The table is code-owned (`agent::labels`); a label the table does not know is no
judgement, never an answer.
_Avoid_: class, tag, category, option name

**Decision**:
The Queen's output for one cycle: an ordered list of actions plus her rationale. Recorded before
anything executes, and an empty list is a legitimate decision.
_Avoid_: response, answer, output

**Snapshot**:
The dashboard's read model: equity, positions, marks, gate and veto
summaries, calibration and recent activity. A projection assembled from the
book and the journal for a reader; it is never a source of truth.
_Avoid_: status, state, board state

**Hold**:
A recorded decision to act on nothing. Not to be confused with a pause, a perception-gate skip, or an
engine hold, none of which are decisions.
_Avoid_: no-op, idle, skip

**Pause**:
An owner-initiated stop on new decisions. Positions keep their protection while it lasts.
_Avoid_: halt, kill switch

**Perception-gate skip**:
A tick that never reached the Queen because perception found no opportunity. A skip needs a confirmed
reading.
_Avoid_: skip, hold, filtered cycle

**Engine hold**:
A cycle that produced no decision because transport or the spend budget failed. An absence, not a
judgement.
_Avoid_: error, failed decision

**Context pack**:
The bounded bundle of playbook, lessons, open theses, calibration, recent memos, edge attribution and
journal that the Queen is handed when a cycle starts.
_Avoid_: memory, prompt, context window

**Memory**:
The persistent store the context pack is assembled from, alongside the journal and thesis tables.
_Avoid_: database, state

**Playbook**:
The versioned process document the Queen follows: a fixed section set, a word limit, and a
machine-readable gate-number block. A version is immutable once written.
_Avoid_: prompt, policy, config, strategy

**Candidate**:
An inactive playbook version, written by the Queen and awaiting promotion.
_Avoid_: draft, proposal, suggestion

**Inconclusive**:
A forward window that filled without enough candidate trades to judge. It is discarded, not rejected:
it says nothing about the candidate either way.
_Avoid_: failed, rejected, neutral

**Gate numbers**:
The selection thresholds carried inside the active playbook. The Queen reads them, and cannot change
them mid-cycle.
_Avoid_: gate, params, thresholds, filters

**Shadow run**:
A replay of intended actions against a cloned paper book, with no exchange contact. It answers "what
would this candidate have done".
_Avoid_: backtest, simulation, paper trade

**Forward window**:
A live comparison in which the active playbook's intents and the candidate's are recorded on the same
marks. Its length counts decisions, not trades, so a full window is not automatically a sample.
_Avoid_: A/B test, experiment, backtest

**Evolution**:
The loop that proposes a playbook version, shadows it, and promotes it when it beats the active one.
_Avoid_: learning, training, self-improvement, tuning

**Supersedure**:
A proposal forced by measured degradation rather than by the evolution cadence.
_Avoid_: replacement, drift, rotation

**Promotion**:
The code-gated activation of a candidate after it clears the promotion rule. The Queen may propose;
only code promotes.
_Avoid_: activation, deployment, approval

**Reconcile**:
Bringing the local book into agreement with the venue. Live refuses new risk until one succeeds.
_Avoid_: sync, refresh

**Venue**:
The exchange as trading counterparty, and the source of truth for balances and positions.
_Avoid_: exchange, broker, platform

**Physical validation**:
The stage that checks an action against venue reality: position caps, available margin, permitted
leverage, and a stop on the losing side.
_Avoid_: risk check, preflight

**Schema validation**:
The stage that drops malformed intents and unknown actions before anything else looks at them.
_Avoid_: parsing, sanitising
