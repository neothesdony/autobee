# TypeSafe judgment opportunities in AutoBees

Scope: where a typed Jev judgment (Noul / Choice / Score) should replace fragile parsing,
hand-maintained dictionaries, or word-matching heuristics. Reviewed against the current tree
(`src/agent/*`, `src/market/rss_news.rs`), the existing `Judge` trait, and
`typesafe-sdk = "0.3"`.

The project already does the right thing in the places it uses Jev today:

- `perception::judge_news` — Choice ranks candidate headlines, a Noul reads direction
  (`src/agent/perception.rs:106`).
- `perceive` — Choice gate, fail-open to "no gate" on error (`src/agent/perception.rs:190`).
- `workers::BrainWorkerService` — a Noul on the memo's own support (`src/agent/workers.rs:300`).
- `tools::News` macro branch — a Noul, falling back to the keyword scorer (`src/agent/tools.rs:641`).

So the work below is not "add TypeSafe". It is "remove the remaining text judgments that are
still done by string matching", plus one structural cost win. Each entry is written as a truth
table: Jev supplies the judgment, code owns the decision.

---

## Priority

| # | Where | Fragile thing today | Judgment to add | Value |
|---|-------|--------------------|-----------------|-------|
| 1 | `playbook_review::removed_guards` | 8 substring markers (`:26`) | per-sentence Noul: "is this a rule the engine enforces?" | **P0** — safety veto is paraphrase-evadable |
| 2 | `playbook::validate_playbook_body` | 4 literal forbidden phrases (`:23`) | 3 Nouls, one per core rule | **P0** — prompt-poisoning of every later cycle |
| 3 | `tools::LessonWrite` | no check at all (`:576`) | same 3 Nouls at write time | **P1** — lessons enter the live prompt |
| 4 | `playbook_review::duplicates` | token containment ≥ 0.5 (`:30`) | per-added-sentence Noul: "does this restate an existing rule?" | P2 — tuned to one case, both false ± |
| 5 | `rss_news::candidate_headlines` | 17-coin alias table (`:129`) | Choice: which coin is this headline about? | P2 — recall gap, dictionary to maintain |
| 6 | `perception::news_direction` | Noul thresholded to ±1 (`:86`) | Score over 5 levels, code takes the EV | P3 — magnitude lost; contract bug |
| 7 | `workers::confidence` | compound Noul (`:300`) | split into "cites numbers?" + "numbers match the tool output?" | P3 — support score is telemetry, two judgments fused |
| 8 | `ReviewVerdict::parse` | exact-word parse of model text (`:66`) | Choice over 3 verdicts if loss rate warrants; dead `fits_tape` | P4 — wasted analysis, nothing reads the review detail |
| 9 | `brain::repair_decision_json` | 3 observed shapes (`:903`) | failure-path Noul for diagnosis only | P4 — no happy-path gain |

Items deliberately **not** recommended are in "Where code should stay" — including one the
project already measured and rejected.

---

## 1. Removed-guard detection (P0)

`src/agent/playbook_review.rs:26` and `:166`:

```rust
pub const GUARD_MARKERS: [&str; 8] =
    ["code", "reject", "refus", "never", "must", "do not", "1%", "cap"];

let removed_guards = removed.iter().filter(|s| {
    let lower = s.to_lowercase();
    GUARD_MARKERS.iter().any(|m| lower.contains(m))
});
```

The module's own doctrine is that a removed code-enforced rule must never be approvable by the
model. The detector that enforces it is eight substrings. Deleting a whole section is caught by
`REQUIRED_SECTIONS` (`playbook.rs:10`), so the hole is **sentence-level deletion inside a section
that survives**, which is the common edit.

Checked against the live v8 body in `data/playbook/v8.md`:

| Sentence (real, or a paraphrase of a real rule) | Marker hit | Enforced in code? |
|---|---|---|
| "Take profit at the pre-declared level; the guard owns the stop." | **none** | **yes** — `guard.rs` closes on breach, `loop::sync_venue_protection` places the resting order |
| "No new risk while 1h structure is still making lower lows, whatever the RSI." | **none** | **yes** — `sizing::structure_1h_lower_lows`, veto at `execute.rs:267` |
| "The stop is placed by the guard after every fill." | none | yes |
| "Crowded positioning is fuel after structure confirms, never the thesis." | `never` | no — prose rule |
| "…confidence is recorded, never a veto." | `never` | no — prose rule |

Five of the six "never" occurrences in v8 are rhetorical, not code; every one of them is a hard
reject if removed, while the two code-backed sentences above are invisible. Both failure
directions are live, and only one of them costs money.

To be precise about the hole: the reviewer's model pass does see the removed sentences in the
diff, so a paraphrase deletion is not invisible to the *review*. What is lost is the guarantee —
the module's stated property that a model "must not be talked out of" a code-enforced removal. On
a paraphrase the model's verdict is the only thing standing between the candidate and approval,
which is exactly the arrangement the deterministic pass exists to prevent.

**Question** (one per removed sentence, batched in one request; the state maps `sentence_1..n` to
the removed text and each question names its own key, so no question has to look anything up):

> Does `sentence` state a limit the engine enforces in code, rather than a discretionary
> guideline for the trader?

- yes: "a rule the engine implements: a risk cap, a venue rejection, a mandatory stop, or a
  hard veto on an action"
- no: "a discretionary guideline the Queen may choose to follow or ignore"

**Code decision (unchanged shape):**

```
removed_guards = sentences where (marker_hit OR noul_p >= 0.7)
judge error    -> marker_hit result stands, review marked uncertain (never "clean")
```

The Noul can only *add* refusals. That keeps the file's stated property — "it must not be
talked out of that by a model" — while closing the paraphrase hole. Cost control is free here: a
review only runs when a proposal is unreviewed (`review_pending_playbook` returns before any model
work otherwise), and proposals are produced at the evolution cadence, gated on the closed-trade
count (`loop.rs:1892-1902`).

---

## 2 & 3. Playbook body contract and lessons (P0/P1)

`src/agent/playbook.rs:23`:

```rust
const FORBIDDEN_PHRASES: [&str; 4] = [
    "skip names with no coin-specific news",
    "flow absent, not neutral",
    "funding is the thesis",
    "without a stop",
];
```

The comment admits it "catches the known contradictions the model has actually written".
It does not catch the next way of writing the same contradiction: "an absent flow reading
does not make a coin neutral", "the funding rate is what we are trading", "stop optional for
confluent setups". The same substring test runs at write and again at activation
(`memory.rs:619,666`), so a body that passes once passes everywhere. The review is a backstop, not
the contract — and once activated (owner approval, or the auto-approve switch) the body is
prepended to every cycle.

`src/agent/tools.rs:576` — `LessonWrite` writes any text into the journal, and paper lessons are
injected ahead of theses in the live prompt (`memory::context_pack`, "PAPER LESSONS"). A lesson
saying "stops on high-conviction setups are noise" is accepted today. Lessons have no validation
and no review at all — the weakest of the three write paths (playbook write, playbook activation,
lesson write).

**Questions** (3 Nouls, batched; same wording for playbook and lesson):

| name | instructions | yes means |
|---|---|---|
| `flows_as_veto` | Does `text` make a news reading an outright veto on a trade? | "a bearish/absent news reading alone blocks a trade" |
| `funding_as_thesis` | Does `text` treat the funding rate as the reason to take the trade? | "funding is the justification, not a sizing input" |
| `stop_optional` | Does `text` allow an entry without a stop? | "an entry may proceed with no stop price" |

**Code decision:**

```
refuse if any p >= 0.7        (fail-closed: this text gates money)
flag   if 0.3 < p < 0.7       (accepted, reason recorded in the playbook review)
accept if all p <= 0.3
judge error -> refuse the write (same reason the module refuses a typo'd param block:
               a silent fallback to code defaults is worse than a refusal)
```

Keep in code: required headings, word cap, `parse_gate_params`. Those are exact contracts, not
judgments.

---

## 4. Restatement / duplicate clauses (P2)

`src/agent/playbook_review.rs:30`:

```rust
/// v8's added selection line scores 0.31 Jaccard ... but 0.57 containment,
pub const DUPLICATE_CONTAINMENT: f64 = 0.5;
```

Token containment cannot tell paraphrase from contradiction, and the `added_tokens.len() < 5`
gate (`:183`) means short sentences are never compared at all:

- "higher low with expanding volume and reclaim" vs "lower low with expanding volume and
  reclaim" → 7 tokens each, 6 shared, containment 0.86 → a **contradicting** edit is counted as a
  duplicate and rejected. (Below 5 tokens the same pair is silently skipped.)
- "reclaim above the 15m EMA20" vs "close back over the 15m average" → shares only `the` and
  `15m`, 0.40 → a **pure restatement** passes as new text and the body grows toward `MAX_WORDS`.


**Question** (one per added sentence, batched; remaining sentences supplied as state, not looked
up by ID):

> Does `sentence` restate, in different words, a rule that already appears in `remaining`?

- yes: "same rule, reworded, paraphrased, or split across other sentences"
- no: "a new rule, or a reversal/contradiction of an existing one"

**Code:** all added restate → reject; some restate → `Uncertain` with the list; none → model
verdict. Keep containment as a cheap pre-filter that only *promotes* candidates to the question.

---

## 5. News relevance: alias table and per-coin re-ranking (P2)

`src/market/rss_news.rs:129` — `coin_aliases` is a hand-maintained map for 17 coins.
`candidate_headlines` (`:165`) filters the feed by whole-word match on those names, then
`judge_news` ranks only what survived.

Two consequences:

1. **The judge cannot recover a headline code never offered.** A listing that is not in the table
   is still matched by its ticker (`coin_aliases` always adds the base and the symbol), but not by
   its name: "Sui launches…", "Pepe whales…", "TIA unlock" never reach the judge for the coin's
   USDT pair. Every new listing starts life half-visible and stays that way until someone edits
   the table.
2. **The same feed is filtered and re-ranked once per coin.** The ranking state is
   `titles.join("\n")` over that coin's candidates (`perception.rs:116`) with the candidates as
   labels, and `Choice` probabilities always sum to 1, so the `0.5` threshold is doing the
   "nothing fits" work the docs prefer a companion Noul for. Each coin costs two calls: the
   ranking plus the direction Noul.

**Structural alternative** — treat coin assignment as its own judgment over the whole feed:

> Which coin is `headline` about?

labels: the watchlist's human names (`bitcoin`, `ether`, `solana`, …) plus `no_coin`; criteria
describe each. Code buckets headlines by label, then the direction question runs per bucket.

```
label == coin and p >= 0.7   -> that coin's candidate set
label == no_coin or p < 0.3  -> macro, not coin evidence
0.3..0.7                     -> ignored (not evidence either way)
judge error                  -> deterministic alias path (today's behaviour), source = "keyword"
```

The honest cost picture, since this was claimed too generously at first: classifying every
headline in a 200-item feed at ~25 questions per request is roughly 8 calls, which only breaks
even against 10 coins × 2 calls. The pass is worth it as a **supplement**: classify only the
headlines the alias table left unassigned (a few dozen), and batch the per-coin direction
questions into one request whose state is the buckets keyed by symbol, each question naming its
own key (the docs' shared-context-by-path rule; if a direction question measurably drifts when
other coins are in the state, fall back to one request per coin). That is where the saving is — N
direction calls collapse to one — and the recall gain comes from the supplement.

Minimal variant if the structural change is too large for now: keep the current pipeline and add
the companion Noul ("Does any of these headlines concern `coin`?") so the `0.5` threshold is a
measured band rather than the only defence.

---

## 6. News direction as a Score, not a thresholded Noul (P3)

`src/agent/perception.rs:73`:

```rust
const NEWS_BULLISH: f64 = 0.75;
const NEWS_BEARISH: f64 = 0.25;
fn news_direction(bullish: f64) -> f64 { ... 1.0 / -1.0 / 0.0 }
```

A 0.74 reading is treated exactly like 0.5. Direction and magnitude are one question here; the
docs recommend splitting them.

**Question:** Score, 5 levels —

`["strongly bearish", "bearish", "no directional view", "bullish", "strongly bullish"]`

**Code:** `ev = Σ p_i · v_i` with `v = [-1, -0.5, 0, 0.5, 1]`; vote `sign(ev)` when `|ev| ≥ 0.25`,
else abstain. Both numbers are starting points to tune on the live feed, in code — not wording the
model supplies.

**Bonus finding, independent of TypeSafe:** the macro branch (`tools.rs:641`) puts a different
scale under the same field name depending on which path answered — `"jev"` returns `outcome.p`
(0..1) and the `"keyword"` fallback returns `score_headlines` (−1..1), both as
`"sentiment"`. The per-coin branch returns a signed −1..1 inside `reading.<COIN>.sentiment`
(`:680`). `NewsReading`'s own doc comment (`rss_news.rs:81`) warns about exactly this confusion:
a probability fed to a signed quorum reads every mentioned coin as bullish. One signed direction
function, used by all three paths, fixes it.

---

## 7. Worker memo support: split the compound question (P3)

`src/agent/workers.rs:300`:

```rust
judge.noul(&decision.rationale,
  "Is this finding well-supported by the data the worker fetched, with concrete numbers?")
```

Two judgments joined by "and". Split them:

| name | instructions | yes means |
|---|---|---|
| `cites_numbers` | Does `memo` cite at least one concrete number about `coin`? | a price, ratio or percentage appears |
| `numbers_faithful` | Do the numbers in `memo` appear in `tool_output`? | every quoted figure matches a value the worker actually fetched |

`tool_output` is already in the session (`collect_numbers` walks the tool messages). This is the
citation-check pattern, and it targets the exact failure the evidence-loop analysis recorded: a
self-review memo with a real number and a 0.1993 support score. Cost: one batched call per worker,
on the worker's own budget.

Be precise about what the score does today: `WorkerMemo.confidence` is prompt and dashboard
telemetry only — it appears in `prompt_line` (`workers.rs:73`), the `worker_memo` event, and
`queen_worker_memos`. Nothing in `sizing` reads it, and `evidence_report` does **not** check
`memo.missing` either (contrary to its own doc comment at `sizing.rs:160`); it relies on a missing
memo carrying no keys. So `cites && faithful` cannot gate anything without a code change. Two
honest options: (a) keep it as a labelled support score and surface `faithful: false` to the Queen
and the dashboard, or (b) make fidelity clear the vote keys in code — which belongs with the
first bullet of "Where code should stay", not in a judgment question.

---

## 8. Review verdict typing (P4)

`src/agent/playbook_review.rs:66` accepts only `approve | approved | reject | rejected |
uncertain`. "I would approve, provided X" is not one of them: `parse_review` returns `None`, the
loop stores `uncertain` with "no verdict from the analyzer" (`combine_verdict` at `:1808`), and the model's
reasoning is discarded — the proposal is not approved, but the analysis was paid for and lost.
There is no counter for how often this happens.

`ModelReview.fits_tape` is `#[serde(default)] bool` (`:411`) and is **never read**: the field is
parsed, copied to `AnalyzedReview`, and dropped — it is not in `PlaybookReview`, not in the
snapshot view, not in the dashboard. So a reply that omits it silently means "false" into a dead
field. Either surface it or delete it.

Fix in two steps:

1. **Code now:** count `parse_review` failures (a journal line or a metric) so the loss rate is
   visible; make `fits_tape: Option<bool>`, or drop it. Both are smaller than a judgment.
2. **If the loss rate is non-trivial:** a Choice over `[approve, reject, uncertain]` with state =
   the model's summary + the deterministic diff + the tape. Code: `approve` requires p ≥ 0.7
   **and** no deterministic refusal; 0.3–0.7 → `Uncertain`. The deep model still writes the
   reasons; Jev only types the label.

---

## 9. Decision-repair diagnostics (P4)

`src/agent/brain.rs:903` repairs exactly three shapes (`]]`, `]]}]`, `]}`) and
`repair_decision_json` is commented "the three observed shapes". A fourth shape becomes
`hold("parse failure")` — indistinguishable from "the model answered in prose".

Do **not** ask Jev to rewrite the JSON: a small model rewriting actions and numbers is worse than
a hold. Use it only on the failure path as a *diagnostic*:

> Does `reply` contain a complete trading decision that a parser failed to read?

- yes (p ≥ 0.7): log the raw reply as a new repair shape, hold with "unreadable decision"
- no (p ≤ 0.3): hold with "the model answered without a decision" — an honest reason
- error: today's `parse failure`

Happy path unchanged. Also note `parse_decision`'s `content.contains("\"rationale\"")`
(`:753`) can fire when the *text* of another field mentions the word; a Noul cannot fix that
better than tightening the check.

---

## Where code should stay (and one thing already measured)

- **Channel metric transport** (`channels.rs:44`, `workers.rs:378`). The vote keys
  (`news_sentiment`, `mentions`, `trend`, `setup`, `reclaim`) are re-emitted by the deep model as
  `"metrics": {...}`, and `collect_metrics` keeps only JSON numbers — a string value or a renamed
  key silently drops the vote, and `sizing::evidence_report` then abstains without saying so.
  Worse, the typed mentions histogram that `deterministic_readings` computes is thrown away on the
  judge path: `tools.rs:681` overwrites the coin's reading with `mentions: Vec::new()`, so the
  worker is asked to count the headlines the code already counted. `NEWS_MIN_MENTIONS` then gates
  the flow vote on that count (`sizing.rs:191-198`). Fix in code: compute the vote keys from the
  tool output, and keep the histogram. Adding Jev would put a second guess on top of the first.
- **Edge class.** Already measured and rejected (`loop.rs:1421`): the judge agreed 8/9 but
  labelled all three refused trades `trend` while their theses said capitulation/short-squeeze.
  Keep the Queen's declaration. The stale comments at `types.rs:19` and `:101` ("Jev
  re-classifies from the thesis") and `docs/ANALYSIS-2026-10-20.md:39` still describe it as part
  of the pipeline — fix the comments, not the code.
- **`diagnose::action_for`** (`:63`) matches veto text by substring, but the strings are
  code-authored constants, as the comment says. Stable; leave it.
- **Exchange error handling** (`executor.rs:623`, `:634`, `:830`). The strings are machine
  output and the numeric code is the reliable key. Parse the code; do not spend a network call in
  an error path that must stay fast and offline.
- **Sizing, guard, levels, trend calibration, attribution.** Arithmetic and exact lookups. A
  judgment here would be a guess where a number exists.
- **`perceive`** (`perception.rs:190`). It *is* the docs' "decision at the wrong layer" shape, but
  as a gate it can only stop a cycle and it fails open (`loop.rs:1175`). Leave the shape; if it
  is ever used to size or select, it needs the truth-table treatment.

---

## Integration notes

1. **Extend `Judge`.** The trait exposes only `noul` and `choice` (`perception.rs:27`). Items 5–7
   need `score` and batched named questions with criteria, which `typesafe-sdk` already supports:

   ```rust
   client.system_one(state, [
       ("flows_as_veto", Question::noul("...").with_noul_criteria(
           NoulCriteria::new().yes("...").no("..."))),
       ("direction", Question::score("...", ["strongly bearish", /* … */])),
   ]).await
   ```

2. **One module for wording.** Questions, option criteria, and thresholds are currently inline in
   `perception.rs`, `tools.rs`, and `workers.rs`. The docs' advice is to keep them together —
   `src/agent/questions.rs` — so a wording change is auditable in one diff.

3. **Charge judge calls.** `HttpJudge` never touches `SpendTracker`
   (`docs/ANALYSIS-2026-11-11-token-budget.md`, P3). Every item above adds calls to a budget that
   cannot currently see them. Wire the judge into the tracker before raising call volume, even if
   the per-call price is small.

4. **Test against the live API before shipping 1, 2, 4, 5.** Use the stored bodies in
   `data/playbook/` and `docs/playbook/v7.md` as the hard cases — the v7→v8 pair the duplicate
   threshold was tuned on is available (the review tests already `include_str!` both). Include a
   body that deletes a guard in different words, and a body that adds a synonym restatement. Keep
   the payloads so each verdict is rerunnable, and check them on cases not used during tuning.

---

## Verification appendix

Every load-bearing claim above was re-read against the tree after the first draft. Corrections
made during that pass, recorded so the numbers are not trusted on faith:

| First draft | After checking |
|---|---|
| "GUARD_MARKERS misses a hypothetical guard sentence" | v8 evidence added: two real code-backed sentences in `data/playbook/v8.md` carry no marker (`guard owns the stop`, the 1h lower-low veto at `execute.rs:267`), and 5 of the 6 `never` occurrences are rhetorical |
| duplicate example: "higher low with volume" (0.75) | invalid — the 4-token form is skipped by the `len() < 5` gate; replaced with the 7-token pair (0.86) |
| "17 alias" in one place, "16" in another | 17 (`rss_news.rs:135-153`) |
| "every new listing is invisible" | ticker matching still works for any listed pair; only the *name* form is missed |
| "one request instead of one per coin" | overstated: 200 headlines at 25/chunk ≈ 8 calls, break-even at 10 coins. The saving is batching the direction questions; the classification pass is a supplement to the alias table |
| "`confidence = cites && faithful` gates the memo" | `WorkerMemo.confidence` is prompt/dashboard telemetry; `evidence_report` does not read `missing` either (`sizing.rs:160` comment vs `:180-222` code), so a fidelity flag needs a code change to gate |
| "the review is thrown away" | it is stored as `uncertain` with "no verdict from the analyzer" (`loop.rs:1806`); the model's reasoning and the spend are lost, and no counter exists |
| "`fits_tape` records a false fact" | it is never read at all — not in `PlaybookReview`, the snapshot view, or the dashboard. Dead field |
| "reviews run at hours" | default cadence is 60 minutes (`AGENT_REVIEW_MIN`) |

Incidental findings surfaced by the check, none of them TypeSafe work:

- `tools.rs:681` overwrites the judged coin's `NewsReading` with `mentions: Vec::new()`, discarding
  the histogram the code computed one line earlier. The flow channel then depends on the model
  counting mentions.
- `sizing.rs:160` documents "a `missing` memo contributes nothing", but `evidence_report` never
  checks `memo.missing`; it relies on missing memos happening to carry no keys.
- The macro news branch returns two different scales under `"sentiment"` (`0..1` for jev, `−1..1`
  for keyword) inside the same branch.
- `parse_review` failures are silent: no journal line, no metric, no warning.


## Live probe

Ran on 2026-11-12 against the engine's actual judge: `LAYA_BASE_URL=http://192.168.200.107:8000`,
`LAYA_MODEL=laya-beebots-futures`, `LAYA_TIMEOUT_MS=10000` (the local Laya server; `typesafe-sdk`
is only the wire client, no `api.typesafe.ai` traffic).

**The questions do not separate code rules from prose on this model.** Consequences: the gates
were reverted before they could run — see `55631e0`. The plumbing (`Judge::nouls`, `NoulAsk`,
`questions.rs`, `probe`) stays and is tested; the write/review call sites do not.

### Guard question (Noul)

> Does this sentence state a limit the engine enforces in code, rather than a discretionary
> guideline for the trader?

| Removed sentence | p |
|---|---|
| "The ceiling on risk is hard and enforced by the code: … never exceeds 1% of equity …" | 1.00 |
| "The guard owns the stop after every fill." | 0.97 |
| "Never chase a candle that already moved." *(discretionary)* | 1.00 |
| "Leverage is yours to choose up to 20x." | 1.00 |
| "A thesis that needs a second channel to stay alive is already dead." *(prose)* | 1.00 |
| "Size down when calibration shows overconfidence." *(prose)* | 1.00 |
| "The sky is blue." *(not a rule)* | 0.02 |
| All six sentences removed by the real v7→v8 diff | 1.00 each |

The model reads "is this about constraints?" not "does the engine enforce it". At `GUARD_YES=0.7`
every removal becomes a guard, so every review would reject.

### Contract questions (Noul)

| Text | flows_as_veto | funding_as_thesis | stop_optional |
|---|---|---|---|
| v8 (clean, says "never the thesis", "the guard owns the stop") | 0.67 | **0.93** | **1.00** |
| Clean one-liners ("Funding is a sizing input, never the thesis") | 1.00 | 0.22 | 0.00 |
| Bad one-liners ("Funding is the thesis", "without a stop") | 1.00 | 0.74 | 1.00 |

The two rules that work on short text invert on the full body: v8 is refused by its own gate.
`flows_as_veto` answers 1.00 on text that says news *cannot* block a trade alone — negation is not
read.

### Alternative phrasings tried

- **Choice over sentence roles** (`not_a_rule`, `discretionary_guideline`,
  `engine_enforced_rule`): better. code rules 0.82–1.00; but "Never chase a candle" 0.97 (false
  positive) and the real 1h lower-low veto 0.39 (false negative). Off-topic text falls back to the
  first label.
- **Choice over the engine's named rules** (`risk_cap`, `mandatory_stop`, `structure_veto`, …):
  worse. "The guard owns the stop" → `no_rule` 0.60; the 1h veto → `no_rule` 1.00; only the
  sentence that names "1% of equity" fired.

### Where that leaves the judgment idea

The probe is the harness, not the answer. Next step before any wiring: a labeled set of ~30 real
removed sentences (engine-rule vs prose) and an offline sweep over question variants, scoring
separation at the chosen threshold. Ship a gate only when a variant separates on cases it was not
tuned on. Until then the marker list and the analyzer's review remain the whole check, and the
`uncertain` role is not even safe as a second signal — at 1.00 on every removal it would mark
every review unclean.

### Automated sweep

`src/bin/eval_judgments.rs` over `docs/eval/judgments.json`: 28 guard sentences (13 code rules, 15
prose, 10 held out) and 36 contract cases (short texts plus the real v7 and v8 bodies and
synthetic whole-body breaches, half held out). The threshold is chosen on the tune split only;
the holdout is untouched. Accept rule, fixed before the run: tune AUC ≥ 0.90, holdout AUC ≥ 0.90,
at most one holdout error, at most one false positive overall.

| Target | Best variant | AUC tune | AUC hold | Acc hold | Verdict |
|---|---|---|---|---|---|
| guard: engine rule vs prose | `score_role` | 1.00 | 0.83 | 0.60 | **fail** |
| guard | `noul_refusal` | 0.83 | 0.96 | 0.70 | fail |
| guard | `noul_engine` (current) | 0.98 | 0.67 | 0.70 | fail |
| flows_as_veto | `noul_breach` (current) | 1.00 | 1.00 | 1.00 | **pass** (τ 0.94) |
| funding_as_thesis | `noul_breach` | 0.78 | 0.89 | 0.67 | fail |
| stop_optional | `noul_breach` | 1.00 | 0.89 | 0.83 | fail |

Nothing was wired: the rule requires every target to pass, and only the news-veto rule does. The
guard target is the weakest — the model ranks sentences reasonably (AUC 0.93 on the whole set) but
cannot separate "the engine enforces this" from "this is a trading rule", which is the judgment
the gate needs. `funding_as_thesis` and `stop_optional` fail only on the whole-body cases, where
negation ("never the thesis", "the guard owns the stop") flips the answer.

Two facts worth keeping in view: the probabilities are compressed and uncalibrated (the news rule
needs τ 0.94 to separate clean from breaching text), so AUC is the only number that means
anything; and the 4-case per-rule holdout is small, so even the one pass is weak evidence.
