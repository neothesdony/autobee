# What QuantOrb does that AutoBees does not

Read of [QuantumOrb/QuantOrb](https://github.com/QuantumOrb/QuantOrb) — a Solana memecoin
holder scanner (109★, 2.1k open lines of JS/Python, no dependencies). Not the domain: the
*shape* of the thing. It is a verdict engine that a stranger can audit, sitting on a data
layer nobody can audit, and it is deliberately built so the audit ends at the verdict.

AutoBees is the same species with the opposite instinct: an autonomous trading agent whose
*judgment* is a model and whose *data* is closed to no one, but whose rules are spread
through a 3,091-line `loop.rs`, a config struct and a playbook prompt.

---

## 1. The repo, as built

| Layer | Lines | Open? |
|---|---:|---|
| `rules/` — score, flags, caps, operators, Guard, Shield | ~350 | yes |
| `chain/` — pump.fun + Solana account decoding | ~240 | yes |
| `market/` — which pool sets the price, N/A discipline | ~140 | yes |
| `bot/` — every message, Shield's rule | ~600 | yes |
| server, launch stream, scans, API, keys, DB | — | no |

Five parts, weighted 35/25/20/10/10, each linear between a "full" mark and a "zero" mark
(`rules/score.js`). On top of the arithmetic:

- **Red flags** force `DANGER` whatever the score: linked wallets that can drop price 50%,
  80% fresh wallets, 10% of float received rather than bought.
- **Caps** hold the best possible verdict at `RISKY` (59): a proven operator of 3+ wallets,
  one honest whale in thin liquidity, 3+ unread wallets, liquidity under $1k.
- **No score at all** when the data cannot discriminate: `TOO EARLY` (<10 holders),
  `TOO ESTABLISHED` (>30d, >$500k liquidity, >$10M cap).
- **Operators** (union-find): *proven* links merge wallets at 100%, *packs* — 3+ fresh
  wallets that entered together — count at **60%**, because a pack is behaviour, not proof.
- **Three-state checks**: `ok: true | false | null`. `null` is "not read yet", renders as
  `…`, and is *never* a pass. An explicitly unreadable answer ("0 launches for the creator
  of a launch") is also `null`, not a pass.
- **Examples are contracts**: twelve JSON inputs each carry the verdict the closed server
  actually produced, including the exact gate wording. Nine came from the server itself.
- **A CLI that prints the verdict in words**: `node rules/cli.js examples/site-example.json`.

The sell scenario is the tell for how carefully this was thought through: it prices the
joint dump (`1 − (R/(R+q))²`), appears only on `DANGER`, only above a 40% drop, and *never
changes the score* — "it is a scenario, not a forecast".

---

## 2. Six transfers, in order of value

### P1. Operators — correlated exposure as one bet ⭐ highest value

**Their rule.** Twenty holders collapse into a few operators. Proven links merge; packs are
discounted to 60% of their share when ranked and priced. The biggest operator's *joint* exit
is then priced through the pool, not each wallet separately.

**AutoBees today.** `docs/playbook/v7.md` instructs the Queen: *"One correlated long at a
time."* `grep -rn correlated src/` returns **nothing**. The only enforcement is a sentence in
a prompt to a language model. `risk_at_stop` prices one position at one stop; nothing prices
a book of five longs that are the same trade.

**Port.** A `risk::clusters()` pass over the open book:

```rust
// links between positions, strongest first
// proven → merges at 1.0 ; pack → counts at 0.6 (behaviour, not proof)
enum Link { SameCoin, SameSideSameEdge, Beta(f64), Pack(f64) }

struct Cluster {
    positions: Vec<String>,      // BTCUSDT, ETHUSDT, SOLUSDT
    weight: Decimal,             // Σ risk-at-stop × discount
    equity_at_stop: Decimal,     // joint loss if every stop fills
}
```

Links, in the order they should be trusted:

1. same coin (trivially one operator),
2. same `Side` and same `EdgeClass` — two `trend` longs are one directional bet,
3. `|ρ|` of the last 60×1h log returns ≥ 0.70 → proven; 0.40–0.70 → pack at 60%,
4. otherwise alone.

`BTC/ETH/SOL` at ρ≈0.85 is today's most common cluster and the one the playbook sentence is
aiming at. This converts prompt policy into a **code veto**, which is already the house
doctrine (`diagnose.rs`: *"a code veto is a refusal the CODE made"*).

Gate, not a score: `cluster.equity_at_stop > AGENT_MAX_CLUSTER_RISK_PCT` (default 3%, against
the 1% per-trade cap) → refuse new risk *in that cluster*, journal the reason, leave exits
alone. Exactly the "cap the position, not the intent" shape already in the loop.

### P2. A single rules surface with published numbers ⭐

**Theirs.** Every threshold in one file (`rules/limits.js`, ~20 numbers), every weight in
`rules/score.js`, every rule written out with its numbers in `docs/scoring.md`, and a test
that pins each one at its edge — `part('operator', 0.35) == 17.5`.

**Ours.** 29 `const` in `src/agent/`, more in `config.rs`, and the gates themselves inline in
`loop.rs` (`FILL_SKEW_MS`, the 1h-range short refusal, the stale-mark refusal…). The playbook
is the only place a reader can see the rules together, and it is prose.

**Port.** `docs/rules.md` — one table, one row per gate: name, threshold, config key, the test
that pins it, the verdict it produces. Then make `docs/rules.md` a build check rather than a
promise: a test that fails when a gate exists in code and no row exists in the doc.

Effort is a day. Value is that "why did it not take that trade" stops being an archaeology
exercise, and a new rule cannot land without a number, a name and a test.

### P3. Three-state checks, in words, in one object

**Theirs.** `{ k, name, ok, text, reason }`. `ok: null` renders `…`, adds `pending`, and
`verdict()` says `PASS so far` rather than `PASS`. The bot, the site and the token page all
render the same struct.

**Ours.** `record_code_veto(coin, reason)` writes a string to the journal; the dashboard's
"Code vetoes" card counts them. Good for *faults*, poor for *readiness*: there is no object
saying "the venue balance is unread, so new risk is pending".

**Port.** `agent/admissibility.rs`:

```rust
pub struct Check { pub k: &'static str, pub name: &'static str, pub ok: Option<bool>, pub text: String }
pub struct Admissibility { pub checks: Vec<Check>, pub pass: bool, pub pending: bool }
```

Compose it from what the loop already computes: feed freshness, venue account readable,
reconcile clean, evidence coverage, risk cap, cluster room, calibration brake. One struct for
the dashboard card, one for the journal, one for the prompt context.

**Do not copy their leniency.** QuantOrb lets `null` through because a scanner that refuses to
score is still useful. A trading engine that lets an unread venue balance through is how you
find out afterwards. Ours: `pending` blocks new risk, allows exits. That is stricter than
theirs and correct for us.

### P4. The exit-impact formula, and scenarios that never vote

**Theirs.** `drop = 1 − (R/(R+q))²`; selling the whole pool's depth is −75%. Used for the
biggest operator *and* the joint scenario, and the scenario is display-only by policy.

**Ours.** `cost_ratio` uses a **constant** `slip_bps`. A $2k position and a $200k position in
the same book pay the same assumed slippage. At a 1% equity cap on a small account that is
fine; the moment size grows it is a silent lie, and the comment in `risk.rs` already treats
slippage as a tunable rather than a measurement.

**Port.** Depth-aware slippage: `impact(notional, book_depth)` from the top-N levels already
available in the market feed, feeding `cost_ratio` instead of `slip_bps`. Then a display-only
`Scenario { joint_stop_drawdown, cluster, share_of_equity }` on the dashboard, explicitly
labelled as a scenario and forbidden from moving the risk cap. Same discipline as theirs:
"it never changes the score".

### P5. Examples as contracts

**Theirs.** `examples/*.json` + `expect`, where the expected verdict *includes the exact
wording*, and nine of twelve came out of the production server.

**Ours.** `tests/replay.rs` and `tests/parity.rs` prove determinism and paper/live parity.
Nothing pins *judgment*: there is no corpus that says "this book, this perception, this
equity → this veto".

**Port.** `tests/fixtures/decisions/` with one file per rule (stale mark, cluster over cap,
tight stop, degraded calibration, uncovered coin, unread venue) each carrying the expected
outcome and the expected reason *string*. Plus a binary that prints it in words, the way
`rules/cli.js` does — the operator's "explain that trade" command.

### P6. Refuse to judge when the data cannot discriminate

**Theirs.** `TOO EARLY` and `TOO ESTABLISHED` return no score. Not a low score: none.

**Ours.** `EvidenceReport` already distinguishes `covered` from `sensed` — an uncovered coin
is not a neutral one. The missing analogue is at the *market data* layer: a coin with eight
bars still produces an `ema`, an `rsi` and a `trend`, and those numbers vote.

**Port.** A distribution-stage gate: `bars < N`, or `ATR` collapsed to zero, or spread >
k×ATR → `state: "no verdict"`, no vote cast. The existing covered/sensed distinction is the
right shape; it just needs a data-sufficiency arm.

---

## 3. What not to port

- **The composite score as an authority.** Their score is the product; it can be a weighted
  sum because it never permits an action. Ours gates money. A 0–100 "book risk grade" is
  fine as a *display*; it must never average a veto into 59.
- **Their unread-is-fine stance** (see P3). Different failure cost.
- **Their domain constants.** 0.2% deep-read floor, $1k liquidity, 0.15 dev share: no
  meaning here.

---

## 4. Product lessons, if the goal is a product

1. **One promise, three answers.** "Who really holds it / what happens if they sell / what
   else can hurt you." AutoBees has no equivalent sentence; "an autonomous trading agent"
   is a mechanism, not a promise.
2. **Free tier as distribution, bot as the second surface.** The site explains; the bot
   alerts. AutoBees' dashboard is the only surface — alerts.rs exists but is a webhook.
3. **Publishing the rules is the marketing.** `quantumorb.app/#how` and `docs/scoring.md` are
   the trust asset. For a money-handling agent, "here is every gate and its number" is worth
   more than any backtest screenshot.
4. **Open a thin slice, close the operations.** They open exactly "what decides a verdict"
   and close "which RPC calls, in what order, under what budget". The line is drawn by
   *function*, not by embarrassment.
5. **An honest limits section.** Five bullets saying what the tool cannot see. AutoBees'
   equivalent would say: it sees fills, not intent; a cluster it has not learned is still one
   bet; a clean calibration record is not an edge.
6. **A roadmap with shipped items on it.** Cheap, and it makes the absent features legible.

---

## 5. Ranked backlog

| # | Item | Why | Effort | Touchpoints |
|---|---|---|---|---|
| 1 | Cluster/correlated-exposure gate (P1) | Prompt policy → code veto; the actual loss mode of a 5-long book | 2–3 d | `agent/risk.rs`, `agent/loop.rs`, `config.rs`, `tests/risk.rs` |
| 2 | `docs/rules.md` as a checked table (P2) | Makes every gate auditable; a new rule cannot land undocumented | 1 d | `docs/`, a test that diffs gates vs rows |
| 3 | `Admissibility` struct + dashboard card (P3) | One object for readiness; "pending" never silently passes | 1–2 d | `agent/admissibility.rs`, `server.rs`, `dashboard/` |
| 4 | Decision fixture corpus + explain CLI (P5) | Judgment regressions become visible; operator can ask why | 1–2 d | `tests/fixtures/decisions/`, `src/bin/` |
| 5 | Depth-aware slippage + display-only scenario (P4) | Removes a constant that is already wrong at size | 2 d | `agent/risk.rs`, `agent/execute.rs` |
| 6 | Data-sufficiency gate (P6) | Stops thin history from voting | 0.5 d | `agent/workers.rs`, `market/indicators.rs` |

Item 1 is the one that changes behaviour rather than documentation. Items 2, 3 and 5 are
mostly making existing behaviour legible, which for a system that spends money unattended is
not cosmetic.
