use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use rust_decimal::Decimal;
use tokio::sync::Mutex;

use crate::agent::brain::SharedChat;
use crate::agent::brain::{Budget, ChatToolBrain, ChatTransport, HttpChat, Session};
use crate::agent::r#loop::{DecisionMaker, LoopConfig, QueenLoop};
use crate::agent::memory::Memory;
use crate::agent::perception::HttpJudge;
use crate::agent::playbook_review::{BrainAnalyzer, PlaybookAnalyzer};
use crate::agent::spend::SpendTracker;
use crate::agent::tools::{ToolCtx, ToolName};
use crate::agent::types::{Coverage, QueenDecision};
use crate::agent::validate::VenueView;
use crate::archive::Archive;
use crate::config::Config;
use crate::exchange::types::{Executor, Instrument, MarketApi};
use crate::market::rss_news::{NewsApi, RssNews};

pub struct AgentRuntime {
    pub queen: Arc<QueenLoop>,
}

pub fn boot_line() -> &'static str {
    "autobees boot — agent disabled"
}

/// Restore the paper ledger only when the saved snapshot belongs to the
/// configured starting cash. Live mode is intentionally not restored from
/// this local snapshot; it must reconcile with the venue first.
pub fn load_boot_ledger(
    memory: &crate::agent::memory::Memory,
    mode: &str,
    start_cash: rust_decimal::Decimal,
) -> crate::ledger::Ledger {
    let ledger = crate::ledger::Ledger {
        cash: start_cash,
        ..Default::default()
    };
    if mode != "paper" {
        return ledger;
    }
    match memory.load_ledger("paper") {
        Ok(Some(saved)) if saved.start_cash == start_cash => saved.ledger,
        Ok(_) => ledger,
        Err(err) => {
            tracing::warn!("paper ledger snapshot not loaded: {err}");
            ledger
        }
    }
}

/// What a live boot learned about the account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BootOutcome {
    /// The venue answered one-way and the book was adopted. The wallet is the
    /// opening equity the run measures from.
    Ready(Decimal),
    /// The venue answered and said no: hedge mode, a rejected key, a `4xx`.
    /// Retrying cannot change an account's configuration.
    Refused(String),
    /// The venue never answered. Nothing about the account is known — this is
    /// not a verdict, and it must not be reported as one.
    Unverified(String),
}

/// How long a live boot keeps asking the venue to verify the account. A boot
/// that races a network blip must not fail on it; a venue that is genuinely
/// unreachable leaves the answer to the reconcile loop, which retries for the
/// life of the process.
pub const BOOT_VERIFY_WINDOW: std::time::Duration = std::time::Duration::from_secs(90);

/// Verify the live account before any cycle is allowed to trade it.
///
/// Only the venue saying no is a verdict. A request that never arrived proves
/// nothing, so it is retried for `window` and then reported as `Unverified` —
/// the caller keeps the engine up and the reconcile loop re-runs the same
/// check until the venue answers. A single connect timeout at boot used to
/// pause live trading for the life of the process.
pub async fn verify_live_account(queen: &QueenLoop, window: std::time::Duration) -> BootOutcome {
    let deadline = tokio::time::Instant::now() + window;
    let mut attempt = 0_u32;
    loop {
        let failure = if let Err(err) = queen.exec.ensure_tradeable().await {
            classify_boot_failure(&err)
        } else if queen.reconcile().await {
            return BootOutcome::Ready(queen.ledger.read().await.cash);
        } else {
            // The book could not be read, or the reconciler's own gate refused
            // the account while it was reading. Ask which, so the answer is
            // not a guess about which one happened.
            match queen.exec.ensure_tradeable().await {
                Err(err) => classify_boot_failure(&err),
                Ok(()) => BootOutcome::Unverified("the venue book could not be read".into()),
            }
        };
        // Only a refusal is final. Everything that reaches the retry is an
        // unanswered request, so the last one is the honest report.
        if matches!(failure, BootOutcome::Refused(_)) {
            return failure;
        }
        tracing::warn!(attempt, reason = %describe(&failure), "live boot verification failed");
        attempt += 1;
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            return failure;
        }
        tokio::time::sleep(boot_retry_pause(attempt).min(remaining)).await;
    }
}

fn describe(outcome: &BootOutcome) -> String {
    match outcome {
        BootOutcome::Ready(wallet) => format!("ready ({wallet})"),
        BootOutcome::Refused(reason) | BootOutcome::Unverified(reason) => reason.clone(),
    }
}

fn classify_boot_failure(err: &crate::exchange::types::ExchangeError) -> BootOutcome {
    // A transient condition is not a verdict: the signer re-measures on
    // -1021, and a timeout or rate limit can clear on the next call.
    if err.is_transient() {
        BootOutcome::Unverified(err.to_string())
    } else {
        BootOutcome::Refused(err.to_string())
    }
}

/// Short, bounded waits: a blip clears in seconds, and a call that burns its
/// five-second connect timeout has already spent most of the gap.
fn boot_retry_pause(attempt: u32) -> std::time::Duration {
    let ms = 250_u64.saturating_mul(1_u64 << attempt.min(4));
    std::time::Duration::from_millis(ms.min(4_000))
}

struct HoldMaker;

#[async_trait]
impl DecisionMaker for HoldMaker {
    async fn decide(&self, _ctx: &ToolCtx<'_>) -> QueenDecision {
        QueenDecision::hold("no model configured")
    }
}

struct BrainMaker {
    brain: ChatToolBrain<SharedChat>,
    session: Mutex<Session>,
    budget: Budget,
    memory: Arc<Memory>,
    context_tokens: usize,
    /// The whole request budget, in tokens. The memory pack gets what the
    /// base prompt, tool schemas, and messages do not use.
    request_tokens: usize,
    spend: Arc<SpendTracker>,
    /// True when the engine is trading the venue for real. The leverage rule
    /// differs: live states the owner's 20x ceiling, paper models the same rule.
    live: bool,
    /// Whether the schema and rule 9 offer a close. `execute.rs` is the
    /// authority; this only keeps the prompt from asking for an action the
    /// engine will refuse.
    queen_close: bool,
}

#[async_trait]
impl DecisionMaker for BrainMaker {
    async fn decide(&self, ctx: &ToolCtx<'_>) -> QueenDecision {
        let pack = self.pack(ctx);
        let base = self.system_for(ctx);
        let system = if pack.is_empty() {
            base
        } else {
            format!("{base}\n\nMEMORY:\n{pack}")
        };
        tracing::debug!(
            target: crate::agent::brain::BRAIN_LOG_TARGET,
            prompt_kind = "decide",
            pack_chars = pack.chars().count(),
            system_chars = system.chars().count(),
            "brain prompt assembled"
        );
        self.run_with_system(ctx, system).await
    }

    async fn decide_under(&self, ctx: &ToolCtx<'_>, playbook: &str) -> QueenDecision {
        let pack = self.pack(ctx);
        let base = self.system_for(ctx);
        let system = format!(
            "{base}\n\nMEMORY:\n{pack}\n\nCANDIDATE PLAYBOOK (follow this instead of the active one):\n{playbook}"
        );
        tracing::debug!(
            target: crate::agent::brain::BRAIN_LOG_TARGET,
            prompt_kind = "decide_under",
            pack_chars = pack.chars().count(),
            playbook_chars = playbook.chars().count(),
            system_chars = system.chars().count(),
            "brain prompt assembled"
        );
        self.run_with_system(ctx, system).await
    }

    async fn decide_with(
        &self,
        ctx: &ToolCtx<'_>,
        cards: &[crate::agent::recommend::RecommendationCard],
    ) -> QueenDecision {
        let system = self.system_with_cards(ctx, cards, None);
        self.run_with_system(ctx, system).await
    }

    async fn decide_with_nudge(
        &self,
        ctx: &ToolCtx<'_>,
        cards: &[crate::agent::recommend::RecommendationCard],
        nudge: &str,
    ) -> Option<QueenDecision> {
        let system = self.system_with_cards(ctx, cards, Some(nudge));
        Some(self.run_with_system(ctx, system).await)
    }

    fn last_coverage(&self) -> Coverage {
        self.brain.last_coverage()
    }

    async fn propose_playbook(&self, ctx: &ToolCtx<'_>) -> Option<String> {
        if self.spend.remaining() <= Decimal::ZERO {
            tracing::debug!(
                target: crate::agent::brain::BRAIN_LOG_TARGET,
                "brain playbook proposal skipped: daily spend cap"
            );
            return None;
        }
        let pack = self.pack(ctx);
        let mut session = self.session.lock().await;
        session.system = format!("{PROPOSE_SYSTEM}\n\nMEMORY:\n{pack}");
        session.messages.clear();
        session.messages.push(crate::agent::brain::ChatMessage {
            role: "user".into(),
            content: Some("Propose the next playbook version now.".into()),
            ..Default::default()
        });
        tracing::debug!(
            target: crate::agent::brain::BRAIN_LOG_TARGET,
            prompt_kind = "propose_playbook",
            pack_chars = pack.chars().count(),
            system_chars = session.system.chars().count(),
            "brain playbook proposal request"
        );
        let body = self.brain.complete(&session).await;
        tracing::debug!(
            target: crate::agent::brain::BRAIN_LOG_TARGET,
            prompt_kind = "propose_playbook",
            response_chars = body.as_deref().map_or(0, |body| body.chars().count()),
            "brain playbook proposal response"
        );
        body
    }
}

impl BrainMaker {
    /// The system prompt for this cycle, with the size anchor taken from the
    /// book the engine is actually trading: the venue-reconciled ledger in
    /// live, the paper ledger in paper. It is the same number the `equity`
    /// tool returns, so the example never disagrees with the tool the prompt
    /// tells the model to call.
    fn system_for(&self, _ctx: &ToolCtx<'_>) -> String {
        system_prompt_with(self.live, self.queen_close)
    }

    /// The memory pack. The budget is what the whole request leaves after the
    /// base prompt, tool schemas, and a message allowance.
    /// The budget is what the whole request leaves after the base prompt,
    /// tool schemas, and a message allowance. Without `ctx` the pack could
    /// overflow the model context no matter how small `context_tokens` was.
    fn pack(&self, ctx: &ToolCtx<'_>) -> String {
        let base = self.system_for(ctx);
        let budget = pack_budget(
            self.request_tokens,
            base.chars().count(),
            self.brain.tool_tokens(),
        )
        .min(self.context_tokens);
        self.memory.context_pack(None, budget).unwrap_or_default()
    }

    /// The decision prompt: the rules, the memory pack, the board, and an
    /// optional correction. The nudge is the last section so it reads as the
    /// newest instruction.
    fn system_with_cards(
        &self,
        ctx: &ToolCtx<'_>,
        cards: &[crate::agent::recommend::RecommendationCard],
        extra: Option<&str>,
    ) -> String {
        let pack = self.pack(ctx);
        let cards_block = cards_block(cards);
        let base = self.system_for(ctx);
        let mut sections = vec![base];
        if !pack.is_empty() {
            sections.push(format!("MEMORY:\n{pack}"));
        }
        if !cards_block.is_empty() {
            sections.push(cards_block.clone());
        }
        if let Some(extra) = extra {
            sections.push(extra.to_string());
        }
        let system = sections.join("\n\n");
        tracing::debug!(
            target: crate::agent::brain::BRAIN_LOG_TARGET,
            prompt_kind = if extra.is_some() {
                "decide_with_nudge"
            } else {
                "decide_with"
            },
            cards = cards.len(),
            pack_chars = pack.chars().count(),
            card_chars = cards_block.chars().count(),
            system_chars = system.chars().count(),
            "brain prompt assembled"
        );
        system
    }

    async fn run_with_system(&self, ctx: &ToolCtx<'_>, system: String) -> QueenDecision {
        if self.spend.remaining() <= Decimal::ZERO {
            tracing::debug!(
                target: crate::agent::brain::BRAIN_LOG_TARGET,
                "brain decision skipped: daily spend cap"
            );
            return QueenDecision::hold(crate::agent::brain::DAILY_CAP_HOLD);
        }
        let mut session = self.session.lock().await;
        session.system = system;
        // Each cycle is a fresh turn. The system prompt carries the memory
        // pack; keeping old tool chatter would only grow the context.
        session.messages.clear();
        session.messages.push(crate::agent::brain::ChatMessage {
            role: "user".into(),
            content: Some(crate::agent::brain::WAKE.into()),
            ..Default::default()
        });
        tracing::debug!(
            target: crate::agent::brain::BRAIN_LOG_TARGET,
            model = %session.model,
            steps = self.budget.steps,
            system_chars = session.system.chars().count(),
            "brain decision start"
        );
        let decision = self.brain.run(&mut session, self.budget.clone(), ctx).await;
        tracing::debug!(
            target: crate::agent::brain::BRAIN_LOG_TARGET,
            model = %session.model,
            actions = decision.actions.len(),
            rationale = %crate::redact::redact(&decision.rationale),
            "brain decision end"
        );
        decision
    }
}

const PROPOSE_SYSTEM: &str = r"You maintain the Queen's trading playbook.
Return ONLY a Markdown playbook body, no prose before or after.
Start with the parameter block the code reads. Every key is required; keep the
current values unless the evidence moved them:
---
selection.volume_bars: <1..500>
selection.volume_ratio: <1..10>
---
Then: edge_thesis, risk_model, selection, invalidation, tool_preferences.
Keep the prose under 500 words; the block does not count.
The block is what the card and the code read from the next decision, so the
selection prose must agree with it. Change only what the journal and
calibration evidence supports.";

const SYSTEM_TEMPLATE: &str = r#"You are the Queen, an autonomous trader on Binance USDⓈ-M perpetuals.

OUTPUT
Return ONLY one valid JSON object when you are done. Tool calls may come first;
no prose, markdown, or text before or after the final object.
Empty actions are valid: {"actions":[],"reviewed":[{"coin":"BTCUSDT","gate":"1m cross age 12 > 4"},{"coin":"ETHUSDT","gate":"no 1m cross"}],"rationale":"..."}
`reviewed` carries one entry per coin in the RECOMMENDATION block — all of
them, not the ones you examined. `gate` is the single reading that decided
that coin: the cross age, the missing cross, the range floor, the flow.
Close every action object with } and add no trailing commas.

SCHEMA
{"actions":[{"action":"{{ACTIONS}}","coin":"BTCUSDT","side":"long|short",
"size_usd":"<notional>","leverage":5,"stop_px":"90","take_profit_px":null,
"edge_class":"funding|basis|microstructure|trend|mean-reversion|news|other",
"thesis":"one sentence naming the structure reading and the flow reading",
"invalidation":"one sentence","confidence":0.6,"evidence":[]}],
"reviewed":[{"coin":"BTCUSDT","gate":"1m cross age 12 > 4"}],"rationale":"..."}

PRECEDENCE
The CORE RULES are the contract. The PLAYBOOK in MEMORY may add selection or
tooling guidance, but it must not contradict CORE RULES 2-6. If it does, follow
the CORE RULES and note the conflict in the rationale.

CORE RULES
1. Use tools to read data; never invent an edge. If no clear edge exists, return
   empty actions and say why in rationale. When you read candles, the `market`
   tool's `stats` block is the code's completed-bar reading at this cycle's
   clock. Use those numbers; do not compute a volume ratio or a reclaim from
   the raw bars.
2. Call `equity` before any open or add. size_usd is the order's NOTIONAL, not
   the margin posted (margin = size_usd / leverage). You own the risk decision:
   the code does not cap the loss from entry to stop as a percentage of equity.
   Size from the stop and the edge; the binding limits are the free margin and
   the leverage ceiling in rule 11. There is no fixed percentage of equity to
   copy.
3. Quorum: price structure and flow, read by you. Price structure is on the
   card: trend, setup, reclaim, lower lows, range position, all computed by the
   code on completed bars. Flow is the `news` tool: the coin's sentiment and
   how many separate recent items name it. Both must agree with the side.
   Funding and open interest are telemetry: they inform the rationale but do
   not vote. Agreement is conviction, not a mechanical size multiplier: the
   code does not scale size by reading count.
4. Open only when both price structure and flow support the same side.
   A stop closer than one round-trip cost is refused: the loss at the stop is
   smaller than the fees, so pick a wider stop. A stop that is merely expensive
   (the card's `cost warn`) still trades — you own that judgement.
   - Price structure long: rising with intact higher lows, OR washed out,
     oversold or capitulating.
   - Price structure short: falling with intact lower highs, OR overbought or
     distributing.
   Name the structure reading and the flow reading you trade on in the thesis.
   The card's `reclaim 0` and its volume ratio are the code's reading at its
   own baseline, not an entry threshold: no volume multiple is required and
   nothing refuses a trade for a low one.
5. An opposing reading is opposition, not a veto: report it, never subtract it
   from an agreement. A split is not a quorum, so it reads as too weak, not as
   a refusal.

RECOMMENDATION RULE
A RECOMMENDATION card is advice, not an order: accept it, hold against it, or
check it with a tool before you decide. No order exists unless you return one.
The cards are the whole sensed board: a coin with no card was not sensed this
cycle. A HOLD card is a coin the code and Laya would pass on — you may still
open it, and you must say why in the thesis. Nothing in a card refuses a trade;
if you choose it, it goes, and only the order-integrity checks can refuse it.
Your 15m read is one
reading on the card, not a second opinion.
6. Do not open a coin you already hold on the opposite side: an opposing
   open would flip the position and clear its protection, so it is refused.
7. Scan the board before holding: the trigger is on the card (the 1m/5m
   EMA10/30 pair, its cross age, and ATR14), so do not spend a tool call to
   read it. Every card must be accounted for: `reviewed` carries one entry per
   card coin — `coin` plus `gate`, the reading that decided it, one clause —
   whether you open the coin or not. Do not concentrate in one name when
   other coins offer a separate, stated edge. A conclusion drawn from one coin is not a reading of the book;
   a flat-book hold that omits a card is refused once and asked again.
8. Hold action: one hold with coin plus stop_px and/or take_profit_px, and no
   size_usd. A hold never opens a position. To change nothing, use empty actions.
9. stop_px and take_profit_px are absolute prices, not percentages. On an open,
   a long's stop is below the mark and a short's stop is above it: a stop on
   the profit side protects nothing and is refused. {{EXIT_RULE}}
10. Confidence is recorded, never a veto. The card states Laya's direction
    over the next hour only when both option orders named it; when they
    disagree or the lead is thin the card says HOLD. Its probability is
    withheld until it is calibrated against realised outcomes: on the record
    so far a higher stated probability predicted a *lower* hit rate, so the
    label is a direction, not a measured edge. A direction that disagrees with
    the code's readings is a lean, not a screen.
11. {{LEVERAGE_RULE}}

EVIDENCE
There is no staff to commission and no second model to ask. Every reading is
either on the card or one tool call away: candles and indicators, funding, open
interest, news, the universe, the book, the journal and the calibration record.
If you need a number the card does not carry, fetch it yourself before you
decide. A question you cannot answer from the data is a reason to hold, not a
reason to guess."#;

// The owner's leverage ceiling lives in `validate`: the venue bracket can
// allow more, but the engine never asks the Queen to reason about that
// headroom. Live is capped at 20x, and paper models the same rule so a paper
// run predicts live.
use crate::agent::validate::MAX_LEVERAGE;

const LEVERAGE_RULE_LIVE: &str = "Leverage: in live your maximum is {0}x, and you may use it only when \
    confidence is high. Scale down as confidence falls. {0}x is the ceiling — never exceed it, whatever \
    the venue's bracket allows. Leverage sets the margin posted, not the risk: the stop defines the loss.";

const LEVERAGE_RULE_PAPER: &str = "Leverage: the live ceiling is {0}x when confidence is high; model \
    that rule here and never propose more than {0}x. Leverage sets the margin posted, not the risk: the \
    stop defines the loss.";

/// The memory-pack budget in tokens: the request budget minus the base
/// prompt (at ~4 chars per token), the tool schemas, and an allowance for the
/// messages the turn will add. Floored so the pack still carries something.
pub fn pack_budget(request_tokens: usize, base_chars: usize, tool_tokens: usize) -> usize {
    let reserved = base_chars / 4 + tool_tokens + 256;
    request_tokens.saturating_sub(reserved).max(512)
}

/// The recommendation block: the header plus one card per sensed coin.
fn cards_block(cards: &[crate::agent::recommend::RecommendationCard]) -> String {
    if cards.is_empty() {
        return String::new();
    }
    // The board ends with the explicit list the answer must name. The rule is
    // stated in CORE RULES too, but a smaller model copies the nearest example
    // instead of following prose two paragraphs up: with the list only in the
    // schema example it answered `reviewed: ["BTCUSDT"]` for a ten-coin board.
    let coins: Vec<&str> = cards.iter().map(|c| c.coin.as_str()).collect();
    format!(
        "{}\n{}\n\n`reviewed` must carry one entry per coin above — all of them, `coin` plus\nthe `gate` that decided it: {}.",
        crate::agent::recommend::HEADER,
        crate::agent::recommend::render(cards),
        coins.join(", ")
    )
}

/// Rule 9's tail, per exit policy. The two strings are the whole behavioural
/// difference between "the Queen may close" and "the stop and the target own
/// the exit"; the rule is enforced in `execute.rs`, not by this text.
const EXIT_RULE_QUEEN: &str = "The guard enforces stop_px; it does not close at \
take_profit_px. Return a close or trim when the mark reaches your target.";

const EXIT_RULE_STRUCTURAL: &str = "The guard enforces stop_px and take_profit_px. You \
cannot close or trim: the stop and the target own the exit. A hold may move those two \
levels only, never inside the distance floor the engine enforces.";

/// The Queen's system prompt. The leverage rule differs between live and
/// paper, so a paper run predicts the live one.
///
/// Public so a live model comparison can drive the same prompt the engine
/// renders, rather than a paraphrased copy that drifts from it.
pub fn system_prompt(live: bool) -> String {
    system_prompt_with(live, true)
}

/// The prompt for a configured exit policy. `queen_close` false removes the
/// close and trim actions from the schema and states that the stop and target
/// own the exit; `execute.rs` refuses them either way the flag is set.
pub fn system_prompt_with(live: bool, queen_close: bool) -> String {
    let cap = MAX_LEVERAGE.to_string();
    let leverage_rule = if live {
        LEVERAGE_RULE_LIVE.replace("{0}", &cap)
    } else {
        LEVERAGE_RULE_PAPER.replace("{0}", &cap)
    };
    let actions = if queen_close {
        "open|add|trim|close|hold"
    } else {
        "open|add|hold"
    };
    let exit_rule = if queen_close {
        EXIT_RULE_QUEEN
    } else {
        EXIT_RULE_STRUCTURAL
    };
    SYSTEM_TEMPLATE
        .replace("{{LEVERAGE_RULE}}", &leverage_rule)
        .replace("{{ACTIONS}}", actions)
        .replace("{{EXIT_RULE}}", exit_rule)
}

pub const MIN_QUOTE_VOLUME_USDT: u64 = 100_000_000;

/// Minimum 24h quote volume required for an instrument to enter the automatic universe.
pub fn min_quote_volume_usdt() -> Decimal {
    Decimal::from(MIN_QUOTE_VOLUME_USDT)
}

/// A Binance USDⓈ-M perpetual eligible for automatic selection.
#[must_use]
pub fn is_tradeable_usdt_coin(instrument: &Instrument) -> bool {
    instrument.status == "TRADING"
        && instrument.underlying_type == "COIN"
        && instrument.quote_asset == "USDT"
}

/// Top `n` tradeable symbols by 24h quote volume (descending, symbol tie-break).
/// Only COIN-underlying USDT perpetuals over the liquidity floor are eligible.
#[allow(clippy::implicit_hasher)]
pub fn top_by_volume(
    instruments: &[Instrument],
    volumes: &HashMap<String, Decimal>,
    n: usize,
) -> Vec<String> {
    if n == 0 {
        return Vec::new();
    }
    let mut ranked: Vec<(&Instrument, Decimal)> = instruments
        .iter()
        .filter(|instrument| is_tradeable_usdt_coin(instrument))
        .filter_map(|instrument| {
            volumes
                .get(&instrument.symbol)
                .filter(|volume| **volume >= min_quote_volume_usdt())
                .map(|volume| (instrument, *volume))
        })
        .collect();
    ranked.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.symbol.cmp(&b.0.symbol)));
    ranked
        .into_iter()
        .take(n)
        .map(|(instrument, _)| instrument.symbol.clone())
        .collect()
}

/// Surface a Queen playbook proposal left inactive by a restart. Queen
/// proposals always shadow; this boot check never activates one.
fn auto_approve_pending_playbook(memory: &Memory, _archive: Option<&Archive>) {
    // Queen proposals always shadow. This function is kept as the boot-time
    // check that surfaces a proposal left inactive by a restart.
    if let Ok(Some(candidate)) = memory.latest_inactive_queen_playbook() {
        tracing::warn!(
            version = candidate.version,
            "queen playbook proposal left inactive for shadow review"
        );
    }
}

/// The perception judge `AGENT_PROVIDER` selects.
///
/// `None` is a real configuration: `none`, an unknown name, or a hosted
/// provider whose key is missing. The engine then runs without perception and
/// fails closed. It is separate from [`init`] so the provider table can be
/// checked without building a whole Queen.
pub fn build_judge(cfg: &Config) -> Option<Arc<dyn crate::agent::perception::Judge>> {
    match cfg.agent_provider.as_str() {
        "laya" => HttpJudge::new(
            cfg.laya_base_url.clone(),
            None,
            cfg.laya_model.clone(),
            cfg.laya_timeout_ms,
        )
        .ok()
        .map(|j| Arc::new(j) as Arc<dyn crate::agent::perception::Judge>),
        "typesafe" | "jev" | "jev-server" => cfg.typesafe_api_key.as_ref().and_then(|key| {
            HttpJudge::new(
                cfg.typesafe_api_base.clone(),
                Some(key.clone()),
                cfg.jev_model.clone(),
                cfg.jev_timeout_ms,
            )
            .ok()
            .map(|j| Arc::new(j) as Arc<dyn crate::agent::perception::Judge>)
        }),
        "lmstudio" | "systemone-lmstudio" => HttpJudge::new(
            cfg.lmstudio_base_url.clone(),
            cfg.lmstudio_api_key.clone(),
            cfg.lmstudio_model.clone(),
            cfg.lmstudio_timeout_ms,
        )
        .ok()
        .map(|j| Arc::new(j) as Arc<dyn crate::agent::perception::Judge>),
        "other" => cfg.agent_provider_base_url.as_ref().and_then(|base| {
            HttpJudge::new(
                base.clone(),
                cfg.agent_provider_api_key.clone(),
                cfg.agent_provider_model
                    .clone()
                    .unwrap_or_else(|| "default".into()),
                cfg.agent_provider_timeout_ms,
            )
            .ok()
            .map(|j| Arc::new(j) as Arc<dyn crate::agent::perception::Judge>)
        }),
        _ => None,
    }
}

/// Construct the Queen only when enabled. The disabled path initialises none
/// of this and boots with the reference line.
#[allow(clippy::needless_pass_by_value)]
pub fn init(
    cfg: &Config,
    memory: Arc<Memory>,
    exec: Arc<dyn Executor>,
    market: Option<Arc<dyn MarketApi>>,
    venue: Option<Arc<dyn VenueView>>,
    archive: Option<Arc<Archive>>,
    watchlist: Vec<String>,
) -> Option<AgentRuntime> {
    if !cfg.agent_enabled {
        return None;
    }

    tracing::debug!(
        mode = %cfg.mode,
        deep_provider = %cfg.agent_deep_provider,
        deep_model = %cfg.agent_deep_model,
        reasoning_effort = cfg.reasoning_effort.wire_value().unwrap_or("provider default"),
        temperature = cfg.agent_deep_temperature,
        max_steps = cfg.agent_max_steps,
        context_tokens = cfg.agent_context_tokens,
        max_positions = cfg.agent_max_positions,
        watchlist = ?watchlist,
        "agent runtime configuration"
    );

    let spend = Arc::new(
        SpendTracker::new(
            cfg.agent_daily_usd_cap,
            cfg.agent_usd_per_mtok_in,
            cfg.agent_usd_per_mtok_out,
        )
        .with_persistence(memory.clone()),
    );
    if spend.is_unpriced() {
        // A cap that cannot be priced is not a cap. Say so at boot rather
        // than letting the dashboard show a spend of zero next to a
        // six-figure token count.
        tracing::warn!(
            "daily spend cap is inert: AGENT_USD_PER_MTOK_IN={} AGENT_USD_PER_MTOK_OUT={} (one side is unpriced); set both to your provider's rates to enforce AGENT_DAILY_USD_CAP",
            cfg.agent_usd_per_mtok_in,
            cfg.agent_usd_per_mtok_out
        );
    }

    let mut chat = HttpChat::new(
        cfg.deep_api_base.clone(),
        cfg.deep_api_key.clone(),
        cfg.deep_timeout_ms,
    )
    .with_reasoning_effort(cfg.reasoning_effort)
    .with_temperature(cfg.agent_deep_temperature)
    .with_max_output_tokens(cfg.agent_max_output_tokens);
    if cfg.agent_trace {
        if let Some(archive) = &archive {
            chat = chat.with_trace(archive.clone());
        }
    }
    let chat: Arc<dyn ChatTransport> = Arc::new(chat);

    let maker: Box<dyn DecisionMaker> = if cfg.agent_deep_provider == "none" {
        Box::new(HoldMaker)
    } else {
        let tools = vec![
            ToolName::Market,
            ToolName::Indicators,
            ToolName::Funding,
            ToolName::OpenInterest,
            ToolName::News,
            ToolName::Universe,
            ToolName::Positions,
            ToolName::Equity,
            ToolName::History,
            ToolName::Calibration,
            ToolName::JournalWrite,
            ToolName::LessonWrite,
            ToolName::PlaybookWrite,
            // Orders are deliberately not a model tool. The Queen's actions
            // go through check_decision + physical_validate before execution;
            // a direct order tool would bypass that gate.
        ];
        Box::new(BrainMaker {
            brain: ChatToolBrain::new(SharedChat(chat.clone()), tools).with_spend(spend.clone()),
            session: Mutex::new(Session {
                model: cfg.agent_deep_model.clone(),
                // Rendered from the book on every decision; this is only the
                // pre-decision placeholder.
                system: String::new(),
                messages: Vec::new(),
            }),
            budget: Budget {
                steps: cfg.agent_max_steps,
            },
            memory: memory.clone(),
            context_tokens: cfg.agent_context_tokens,
            request_tokens: cfg.agent_request_tokens,
            spend: spend.clone(),
            live: cfg.mode == "live",
            queen_close: cfg.agent_queen_close,
        })
    };

    // Built before the reviewer so the review and the gate read one judge.
    let judge = build_judge(cfg);

    // The model half of the playbook review. It is not a decision-maker: it
    // reads a proposal against the tape and never places or refuses a trade.
    let reviewer: Arc<dyn PlaybookAnalyzer> = Arc::new(BrainAnalyzer {
        chat: chat.clone(),
        model: cfg.agent_deep_model.clone(),
        spend: Some(spend.clone()),
    });

    if cfg.agent_playbook_auto_approve {
        auto_approve_pending_playbook(&memory, archive.as_deref());
    }

    let guard = cfg.agent_enabled.then(|| {
        crate::agent::guard::Guard::new(exec.clone())
            .with_take_profit(cfg.agent_enforce_take_profit)
    });
    let trend_cal = Arc::new(crate::market::trend_cal::TrendCalCache::new());
    let mut queen = QueenLoop::new(
        memory,
        exec,
        maker,
        LoopConfig {
            agent_enabled: cfg.agent_enabled,
            max_positions: cfg.agent_max_positions,
            correlation_cap: cfg.agent_correlation_cap,
            short_fade_veto: cfg.agent_short_fade_veto,
            cost_ratio_max: cfg.agent_cost_ratio_max,
            taker_bps: cfg.agent_taker_bps,
            slip_bps: cfg.agent_slip_bps,
            funding_bps: cfg.agent_funding_bps,
            review_secs: cfg.agent_review_min * 60,
            tick_secs: cfg.agent_tick_secs,
            trigger_candle: cfg.agent_trigger_candle.clone(),
            move_atr: cfg.agent_move_atr,
            stop_proximity_atr: cfg.agent_stop_proximity_atr,
            protection_max_mark_age_secs: cfg.agent_protection_max_mark_age_secs,
            allow_protection_widen: cfg.agent_allow_protection_widen,
            evolve_trades: cfg.agent_evolve_trades,
            shadow_trades: cfg.agent_shadow_trades,
            supersede_brier: cfg.agent_supersede_brier,
            evolve_min_trades: cfg.agent_evolve_min_trades,
            supersede_min_samples: cfg.agent_supersede_min_samples,
            min_profit_r: cfg.agent_min_profit_r,
            stale_bars: cfg.agent_stale_bars,
            queen_close: cfg.agent_queen_close,
            protect_min_atr: cfg.agent_protect_min_atr,
            protect_min_pct: cfg.agent_protect_min_pct,
            playbook_auto_approve: cfg.agent_playbook_auto_approve,
            playbook_review: cfg.agent_playbook_review,
            playbook_review_coins: cfg.agent_playbook_review_coins,
            playbook_review_deadline_ms: cfg.agent_playbook_review_deadline_ms,
            watchlist,
            universe_max: cfg.agent_universe_max,
            mode: cfg.mode.clone(),
            venue: if cfg.binance_demo_api_base.is_some() {
                "demo".into()
            } else {
                "mainnet".into()
            },
            start_cash: cfg.start_cash,
            playbook_export_dir: std::env::var("PLAYBOOK_EXPORT_DIR").map_or_else(
                |_| std::path::PathBuf::from("docs/playbook"),
                std::path::PathBuf::from,
            ),
            sim_fee_bps: cfg.sim_fee_bps,
            sim_slip_bps: cfg.sim_slip_bps,
            perception_gate: cfg.agent_perception_gate,
            perception_coins: cfg.agent_perception_coins,
            perception_headlines: cfg.agent_perception_headlines,
            reconcile_secs: cfg.agent_reconcile_secs,
        },
    )
    .with_reviewer(reviewer)
    .with_spend(spend.clone())
    .with_trend_cal(trend_cal);

    if let Some(guard) = guard {
        queen = queen.with_guard(guard);
    }

    if let Some(market) = market {
        queen = queen.with_market(market);
    }
    if cfg.news_rss_enabled {
        let news: Arc<dyn NewsApi> = Arc::new(RssNews::new(
            cfg.news_rss_feeds.clone(),
            cfg.news_rss_ttl_minutes,
            24,
        ));
        queen = queen.with_news(news);
    }

    if let Some(judge) = judge {
        queen = queen.with_judge(judge);
    }
    if let Some(venue) = venue {
        queen = queen.with_venue(venue);
    }
    if let Some(archive) = archive {
        queen = queen.with_archive(archive);
    }

    Some(AgentRuntime {
        queen: Arc::new(queen),
    })
}

#[cfg(test)]
mod tests {
    use super::{
        BrainMaker, MAX_LEVERAGE, cards_block, system_prompt, system_prompt_with, top_by_volume,
    };
    use crate::agent::brain::SharedChat;
    use crate::agent::brain::{
        Budget, ChatMessage, ChatResponse, ChatToolBrain, ChatTransport, Session,
    };
    use crate::agent::r#loop::DecisionMaker;
    use crate::agent::memory::Memory;
    use crate::agent::recommend::{Readings, RecommendationCard};
    use crate::agent::spend::SpendTracker;
    use crate::agent::tools::ToolCtx;
    use crate::exchange::types::{Instrument, Side};
    use crate::ledger::Ledger;
    use rust_decimal::Decimal;
    use std::collections::HashMap;
    use std::sync::Arc;
    use tokio::sync::Mutex;

    fn instrument(symbol: &str) -> Instrument {
        Instrument {
            symbol: symbol.into(),
            min_notional: Decimal::from(5),
            lot_size: Decimal::new(1, 3),
            tick_size: Decimal::new(1, 2),
            underlying_type: "COIN".to_string(),
            status: "TRADING".to_string(),
            quote_asset: "USDT".to_string(),
        }
    }

    #[test]
    fn system_prompt_says_there_is_no_staff() {
        let system = system_prompt(false);
        assert!(system.contains("no staff to commission"));
        assert!(!system.contains("spawn_worker"));
        assert!(system.contains("fetch it yourself"));
    }

    #[test]
    fn the_system_prompt_states_the_quorum_rule() {
        let system = system_prompt(false);
        assert!(system.contains("both price structure and flow support the same side"));
        assert!(system.contains("one round-trip cost"));
        assert!(
            system.contains("price structure"),
            "the prompt must name the price structure's two readings"
        );
        assert!(system.contains("opposition, not a veto"));
        assert!(system.contains("telemetry"));
        assert!(system.contains("does not scale size by reading count"));
        assert!(system.contains("is a lean, not a screen"));
        assert!(system.contains("Confidence is recorded, never a veto"));
    }

    #[test]
    fn the_system_prompt_demands_board_coverage_for_a_hold() {
        let system = system_prompt(false);
        assert!(
            system.contains("\"reviewed\""),
            "the schema names the reviewed list: {system}"
        );
        assert!(
            system.contains("Every card must be accounted for"),
            "the prompt must require every card: {system}"
        );
        assert!(
            system.contains("the trigger is on the card"),
            "the prompt must point at the card trigger: {system}"
        );
        assert!(
            system.contains("conclusion drawn from one coin is not a reading of the book"),
            "the prompt must say why one coin is not the book: {system}"
        );
    }

    #[test]
    fn the_system_prompt_leaves_sizing_to_the_queen() {
        let system = system_prompt(false);
        assert!(system.contains("Call `equity` before"));
        assert!(
            system.contains("loss from entry to stop"),
            "the prompt must size from the stop"
        );
        assert!(
            system.contains("You own the risk decision"),
            "the prompt must leave the risk decision to the Queen"
        );
        assert!(
            !system.contains("% of equity"),
            "the prompt must not state a percentage cap: {system}"
        );
    }

    #[test]
    fn the_system_prompt_keeps_tool_calls_before_the_final_json() {
        let system = system_prompt(false);
        assert!(system.contains("when you are done"));
        assert!(system.contains("Tool calls may come first"));
    }

    #[test]
    fn the_system_prompt_states_the_guard_asymmetry() {
        let system = system_prompt(false);
        assert!(system.contains("stop_px and take_profit_px are absolute prices"));
        assert!(system.contains("enforces stop_px"));
        assert!(system.contains("does not close at take_profit_px"));
    }

    /// The schema and rule 9 follow the configured exit policy. The text is
    /// only the announcement; `execute.rs` refuses either intent.
    #[test]
    fn the_no_close_prompt_drops_the_exit_actions() {
        let system = system_prompt_with(false, false);
        assert!(system.contains("\"action\":\"open|add|hold\""));
        assert!(!system.contains("trim|close"));
        assert!(system.contains("cannot close or trim"));
        assert!(!system.contains("Return a close or trim"));
        let old = system_prompt_with(false, true);
        assert!(old.contains("open|add|trim|close|hold"));
        assert!(old.contains("Return a close or trim"));
    }

    /// A stop is a price, and the side it sits on is a rule the model must be
    /// told. The gate refuses the other side, but the refusal is not fed back
    /// to the model, so an unstated rule is a rule the Queen learns only by
    /// losing a cycle.
    #[test]
    fn the_prompt_states_which_side_a_stop_sits_on() {
        let system = system_prompt(false);
        assert!(
            system.contains("a long's stop is below the mark"),
            "{system}"
        );
        assert!(system.contains("a short's stop is above it"), "{system}");
    }

    #[test]
    fn the_live_prompt_caps_leverage_at_20x() {
        let system = system_prompt(true);
        assert_eq!(MAX_LEVERAGE, 20);
        assert!(
            system.contains("in live your maximum is 20x"),
            "the live prompt must name the 20x ceiling: {system}"
        );
        assert!(system.contains("confidence is high"));
        assert!(
            system.contains("never exceed it, whatever"),
            "the venue bracket must not read as the ceiling"
        );
    }

    #[test]
    fn the_paper_prompt_models_the_live_leverage_ceiling() {
        let system = system_prompt(false);
        assert!(system.contains("the live ceiling is 20x"));
        assert!(system.contains("never propose more than 20x"));
        assert!(
            !system.contains("in live your maximum is 20x"),
            "the paper prompt must not claim the engine is live"
        );
    }

    #[test]
    fn the_prompt_has_no_equity_size_anchor() {
        let system = system_prompt(false);
        assert!(system.contains("\"size_usd\":\"<notional>\""));
        assert!(
            system.contains("no fixed percentage of equity"),
            "the prompt must not hand the Queen a percentage anchor"
        );
    }

    #[test]
    fn the_rendered_prompt_has_no_placeholders_left() {
        let system = system_prompt(false);
        assert!(!system.contains("{{"), "every placeholder must be filled");
    }

    #[test]
    fn top_by_volume_orders_descending() {
        let instruments = vec![instrument("BTCUSDT"), instrument("ETHUSDT")];
        let volumes = HashMap::from([
            ("BTCUSDT".to_string(), Decimal::new(150_000_000, 0)),
            ("ETHUSDT".to_string(), Decimal::new(300_000_000, 0)),
        ]);

        assert_eq!(
            top_by_volume(&instruments, &volumes, 2),
            vec!["ETHUSDT".to_string(), "BTCUSDT".to_string()]
        );
    }

    #[test]
    fn top_by_volume_respects_limit_and_skips_unknowns() {
        let instruments = vec![
            instrument("BTCUSDT"),
            instrument("ETHUSDT"),
            instrument("SOLUSDT"),
        ];
        let volumes = HashMap::from([
            ("BTCUSDT".to_string(), Decimal::new(150_000_000, 0)),
            ("ETHUSDT".to_string(), Decimal::new(300_000_000, 0)),
            ("SOLUSDT".to_string(), Decimal::new(200_000_000, 0)),
        ]);

        assert_eq!(
            top_by_volume(&instruments, &volumes, 2),
            vec!["ETHUSDT".to_string(), "SOLUSDT".to_string()]
        );

        let partial = HashMap::from([("BTCUSDT".to_string(), Decimal::new(150_000_000, 0))]);
        assert_eq!(
            top_by_volume(&instruments, &partial, 5),
            vec!["BTCUSDT".to_string()]
        );
    }

    struct CaptureTransport {
        systems: std::sync::Mutex<Vec<String>>,
    }

    #[async_trait::async_trait]
    impl ChatTransport for CaptureTransport {
        async fn complete(
            &self,
            _model: &str,
            messages: &[ChatMessage],
            _tools: &[serde_json::Value],
        ) -> Result<ChatResponse, String> {
            self.systems.lock().unwrap().push(
                messages
                    .first()
                    .and_then(|m| m.content.clone())
                    .unwrap_or_default(),
            );
            Ok(ChatResponse {
                content: Some(r#"{"actions":[],"rationale":"ok"}"#.into()),
                ..Default::default()
            })
        }
    }

    fn maker(transport: Arc<CaptureTransport>) -> BrainMaker {
        let memory = Arc::new(Memory::in_memory().unwrap());
        BrainMaker {
            brain: ChatToolBrain::new(SharedChat(transport), Vec::new()),
            session: Mutex::new(Session {
                model: "test".into(),
                system: String::new(),
                messages: Vec::new(),
            }),
            budget: Budget { steps: 1 },
            memory,
            context_tokens: 4000,
            request_tokens: 8000,
            spend: Arc::new(SpendTracker::new(
                Decimal::from(10),
                Decimal::ZERO,
                Decimal::ZERO,
            )),
            live: false,
            queen_close: true,
        }
    }

    #[tokio::test]
    async fn decide_under_injects_candidate_playbook() {
        let transport = Arc::new(CaptureTransport {
            systems: std::sync::Mutex::new(Vec::new()),
        });
        let maker = maker(transport.clone());
        let memory = maker.memory.clone();
        let ledger = Ledger::default();
        let marks = HashMap::new();
        let ctx = ToolCtx {
            memory: &memory,
            market: None,
            trend_cal: None,
            executor: None,
            ledger: &ledger,
            marks: &marks,
            news: None,
            archive: None,
            universe_max: 0,
            bus: None,
            judge: None,
            playbook_auto_approve: false,
            gate: crate::agent::levels::GateParams::default(),
            now_ms: 0,
        };

        let decision = maker.decide_under(&ctx, "CANDIDATE BODY").await;

        assert!(decision.actions.is_empty());
        let systems = transport.systems.lock().unwrap();
        assert!(systems.iter().any(|s| s.contains("CANDIDATE BODY")));
    }

    #[tokio::test]
    async fn decide_with_renders_the_board_once() {
        let transport = Arc::new(CaptureTransport {
            systems: std::sync::Mutex::new(Vec::new()),
        });
        let maker = maker(transport.clone());
        let memory = maker.memory.clone();
        let ledger = Ledger::default();
        let marks = std::collections::HashMap::new();
        let ctx = ToolCtx {
            memory: &memory,
            market: None,
            trend_cal: None,
            executor: None,
            ledger: &ledger,
            marks: &marks,
            news: None,
            archive: None,
            universe_max: 0,
            bus: None,
            judge: None,
            playbook_auto_approve: false,
            gate: crate::agent::levels::GateParams::default(),
            now_ms: 0,
        };
        let card = RecommendationCard {
            coin: "BTCUSDT".into(),
            side: None,
            label: Some("HOLD".into()),
            conviction: 0.51,
            readings: Readings {
                range_pos_1h: Some(0.83),
                reclaim: Some(false),
                ..Default::default()
            },
            class_stats: Vec::new(),
            cost_ratio: None,
            cost_warn: 0.35,
            reasons: vec!["reclaim not confirmed (hl=1, vol=0.99)".into()],
        };

        maker.decide_with(&ctx, &[card]).await;

        let systems = transport.systems.lock().unwrap();
        let text = systems.last().expect("one model call").clone();
        assert_eq!(
            text.matches("RECOMMENDATION (code + Laya").count(),
            1,
            "exactly one recommendation block: {text}"
        );
        assert!(text.contains("range 0.83"), "{text}");
        assert!(text.contains("reclaim 0"), "{text}");
        assert!(
            !text.contains("EVIDENCE (code arithmetic"),
            "the tally moved inside the cards: {text}"
        );
    }

    #[test]
    fn a_card_side_gets_a_why_line_the_queen_can_read() {
        let card = RecommendationCard {
            coin: "XRPUSDT".into(),
            side: Some(Side::Short),
            label: Some("SHORT".into()),
            conviction: 0.72,
            readings: Readings::default(),
            class_stats: Vec::new(),
            cost_ratio: None,
            cost_warn: 0.35,
            reasons: vec!["1h RSI 77.9".into()],
        };
        let block = cards_block(std::slice::from_ref(&card));
        assert!(block.contains("RECOMMENDATION (code + Laya"), "{block}");
        assert!(block.contains("why: 1h RSI 77.9"), "{block}");
        assert_eq!(
            block.lines().count(),
            6,
            "header, two-line card, blank line, wrapped coverage line"
        );
        assert!(block.contains("must carry one entry per coin above"), "{block}");
        assert!(block.contains("XRPUSDT"), "{block}");
    }

    #[test]
    fn top_by_volume_ties_break_by_symbol() {
        let instruments = vec![instrument("BTCUSDT"), instrument("ETHUSDT")];
        let volumes = HashMap::from([
            ("BTCUSDT".to_string(), Decimal::new(150_000_000, 0)),
            ("ETHUSDT".to_string(), Decimal::new(150_000_000, 0)),
        ]);

        assert_eq!(
            top_by_volume(&instruments, &volumes, 2),
            vec!["BTCUSDT".to_string(), "ETHUSDT".to_string()]
        );
    }

    #[test]
    fn top_by_volume_filters_by_metadata_and_volume_floor() {
        let mut coin = instrument("BTCUSDT");
        let equity = Instrument {
            underlying_type: "EQUITY".to_string(),
            ..instrument("NVDAUSDT")
        };
        let thin = instrument("LOWUSDT");
        coin.status = "TRADING".into();
        let instruments = vec![coin, equity, thin];
        let volumes = HashMap::from([
            ("BTCUSDT".to_string(), Decimal::new(150_000_000, 0)),
            ("NVDAUSDT".to_string(), Decimal::new(150_000_000, 0)),
            ("LOWUSDT".to_string(), Decimal::new(99_999_999, 0)),
        ]);

        assert_eq!(
            top_by_volume(&instruments, &volumes, 10),
            vec!["BTCUSDT".to_string()]
        );
    }

    #[test]
    fn top_by_volume_skips_non_usdt_pairs() {
        let stablecoin_pair = |symbol: &str| Instrument {
            quote_asset: "USDC".to_string(),
            ..instrument(symbol)
        };
        let instruments = vec![
            instrument("BTCUSDT"),
            stablecoin_pair("BTCUSDC"),
            instrument("ETHUSDT"),
            stablecoin_pair("ETHUSDC"),
        ];
        let volumes = HashMap::from([
            ("BTCUSDT".to_string(), Decimal::new(150_000_000, 0)),
            ("BTCUSDC".to_string(), Decimal::new(900_000_000, 0)),
            ("ETHUSDT".to_string(), Decimal::new(300_000_000, 0)),
            ("ETHUSDC".to_string(), Decimal::new(800_000_000, 0)),
        ]);

        assert_eq!(
            top_by_volume(&instruments, &volumes, 10),
            vec!["ETHUSDT".to_string(), "BTCUSDT".to_string()]
        );
    }
}
