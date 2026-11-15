# Flow vote: corrected input — design

**Status:** proposed, awaiting approval
**Date:** 2026-11-15
**Supersedes:** nothing

## Intent

The flow channel is the only second vote the quorum can reach on most cycles, and
it has voted in 31 of 1,526 coin rows since 2026-11-14. The cause is not the
market: on the judged news path the tool tells the worker
`"mentions": []` (`src/agent/tools.rs:677`) while returning 82 coin-named
headlines, the worker reports `mentions: 0`, and `evidence_report` drops the
channel (`src/agent/sizing.rs:194-203`). The worker's judgment stays the vote;
the input it judges from stops contradicting itself.

## Goals

- The news tool reports the coin's real mention count, and the judged reading
  keeps its histogram instead of blanking it.
- The count is a datum the code already holds; a model swap or a bad count
  cannot silence the channel.
- The worker's own `news_sentiment` remains the flow vote.
- No change to the quorum arithmetic, `MIN_AGREEMENTS`, or which channels vote.

## Non-goals

- Not switching the flow vote to the Laya judge.
- No code-computed short-side channel, no scan/coverage change, no
  perception-gate change.
- No new worker calls; the daily cap stays where it is.

## Anti-goals

- Flow voting on a headline that names no coin.
- A model swap silently changing the vote supply (the 2026-11-14 gpt-oss switch
  is exactly that failure).
- A count only the model knows.

## Constraints

- The feed is external and noisy; `candidate_headlines` is deliberately
  recall-tuned.
- The worker is a fresh model with no memory: it can only use what the tool
  returns.

## Approaches

1. **Correct the tool only.** Fill `mentions` from the deterministic histogram
   and let the worker's count stand. Smallest change, but the vote supply still
   depends on the model reading the number correctly — gpt-oss was the model
   that reported 0 from a correct 82.
2. **Correct the tool and make the count code-owned; the sentiment stays the
   worker's.** Chosen.
3. **Move count and direction to Laya.** Rejected: Laya's relevance threshold is
   `0.5` over a `Choice` distribution across all candidates
   (`src/agent/perception.rs:132,200-209`); with 82 options almost nothing
   clears it, so `relevant.len()` is 0 or 1 and cannot serve as a count. It also
   abstains in its 0.25–0.75 band about half the time.

## Design

1. **Tool** (`src/agent/tools.rs`, per-coin news arm): capture the deterministic
   mention histogram for the coin before the judge override, use it in the
   judged `NewsReading` (no `Vec::new()`), and add a top-level `mentions` scalar
   equal to the histogram sum so `collect_numbers` carries it into the memo.
2. **Merge** (`src/agent/workers.rs`, after `collect_metrics`): keep the tool
   scalar for `mentions` as the source of truth; the worker's metrics may not
   overwrite it. *My call:* the count is bookkeeping the code already has, not a
   judgment; the judgment is the sentiment.
3. **Question** (`src/agent/channels.rs`, `Channel::Flow`): state that the tool
   already reports the mention count and that it should be used; define a
   mention as a title naming the coin by ticker or by name; the worker's own
   sentiment over those titles is the vote.

## Consequences

With a correct count the mention floor is satisfied whenever the feed names the
coin, so flow votes on the worker's direction — 118 of 158 Nov 15 reads were
bearish. Expect the quorum to fire on both sides again, and expect the next
binding constraints to be the short side's missing code channel and the
one-coin rotation. If flow proves regime-driven, the lever is a stricter
candidate rule in `src/market/rss_news.rs` (exclude multi-coin listicles), not
the count.

## What is left to the builder

- Whether the scalar is named `mentions` (the key `evidence_report` reads) or
  something else, as long as the memo ends with that key.
- Test placement: the judged-histogram case belongs beside the news tool tests;
  the merge guard beside `collect_numbers`; the vote itself is already pinned in
  `tests/sizing.rs`.
