use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use rust_decimal::Decimal;
use tokio::sync::Mutex;

use crate::agent::brain::{Budget, ChatToolBrain, ChatTransport, HttpChat, Session};
use crate::agent::r#loop::{DecisionMaker, LoopConfig, QueenLoop};
use crate::agent::memory::Memory;
use crate::agent::perception::HttpJudge;
use crate::agent::spend::SpendTracker;
use crate::agent::tools::{ToolCtx, ToolName};
use crate::agent::types::QueenDecision;
use crate::agent::validate::VenueView;
use crate::agent::workers::{BrainWorkerService, SharedChat, WorkerMemo, WorkerPool};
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
}

#[async_trait]
impl DecisionMaker for BrainMaker {
    async fn decide(&self, ctx: &ToolCtx<'_>) -> QueenDecision {
        let pack = self.pack(ctx, 0);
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
        let pack = self.pack(ctx, 0);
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
        memos: &[WorkerMemo],
        cards: &[crate::agent::recommend::RecommendationCard],
    ) -> QueenDecision {
        let pack = self.pack(ctx, memos.len());
        let block = crate::agent::channels::memo_block(memos);
        let cards_block = cards_block(cards);
        let base = self.system_for(ctx);
        let mut sections = vec![base];
        if !pack.is_empty() {
            sections.push(format!("MEMORY:\n{pack}"));
        }
        if !block.is_empty() {
            sections.push(format!("MEMOS:\n{block}"));
        }
        if !cards_block.is_empty() {
            sections.push(cards_block.clone());
        }
        let system = sections.join("\n\n");
        tracing::debug!(
            target: crate::agent::brain::BRAIN_LOG_TARGET,
            prompt_kind = "decide_with",
            memos = memos.len(),
            cards = cards.len(),
            pack_chars = pack.chars().count(),
            memo_chars = block.chars().count(),
            card_chars = cards_block.chars().count(),
            system_chars = system.chars().count(),
            "brain prompt assembled"
        );
        self.run_with_system(ctx, system).await
    }

    async fn propose_playbook(&self, ctx: &ToolCtx<'_>) -> Option<String> {
        if self.spend.remaining() <= Decimal::ZERO {
            tracing::debug!(
                target: crate::agent::brain::BRAIN_LOG_TARGET,
                "brain playbook proposal skipped: daily spend cap"
            );
            return None;
        }
        let pack = self.pack(ctx, 0);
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
        system_prompt(self.live)
    }

    /// The pack, minus the memos already rendered in this turn's `MEMOS:`
    /// block. Passing the current fan-out size keeps each memo in the prompt
    /// exactly once: `RECENT WORKER MEMOS` then holds the previous cycle's
    /// evidence, which is what the section was for.
    ///
    /// The budget is what the whole request leaves after the base prompt,
    /// tool schemas, and a message allowance. Without `ctx` the pack could
    /// overflow the model context no matter how small `context_tokens` was.
    fn pack(&self, ctx: &ToolCtx<'_>, skip: usize) -> String {
        let base = self.system_for(ctx);
        let budget = pack_budget(
            self.request_tokens,
            base.chars().count(),
            self.brain.tool_tokens(),
        )
        .min(self.context_tokens);
        self.memory
            .context_pack(None, budget, skip)
            .unwrap_or_default()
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
Empty actions are valid: {"actions":[],"rationale":"..."}
Close every action object with } and add no trailing commas.

SCHEMA
{"actions":[{"action":"open|add|trim|close|hold","coin":"BTCUSDT","side":"long|short",
"size_usd":"<notional>","leverage":5,"stop_px":"90","take_profit_px":null,
"edge_class":"funding|basis|microstructure|trend|mean-reversion|news|other",
"thesis":"one sentence naming the agreeing channels and the price-structure reading",
"invalidation":"one sentence","confidence":0.6,"evidence":[]}],"rationale":"..."}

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
3. Quorum: price structure and flow. Both must agree with the side. Positioning
   (funding and open interest) is telemetry: it informs sizing and the rationale
   but does not vote. Agreement is conviction, not a mechanical size multiplier:
   the code does not scale size by channel count.
4. Open only when both price structure and flow support the same side.
   A stop closer than one round-trip cost is refused: the loss at the stop is
   smaller than the fees, so pick a wider stop. A stop that is merely expensive
   (the card's `cost warn`) still trades — you own that judgement.
   - Price structure long: rising with intact higher lows, OR washed out,
     oversold or capitulating.
   - Price structure short: falling with intact lower highs, OR overbought or
     distributing.
   Name the agreeing channels and the exact price-structure reading you trade on
   in the thesis. The card's `reclaim 0` and its volume ratio are the code's
   reading at its own baseline, not an entry threshold: no volume multiple is
   required and nothing refuses a trade for a low one.
5. An opposing channel is opposition, not a veto: report it, never subtract it
   from an agreement. With two voting channels a split is not a quorum, so it
   reads as too weak, not as a refusal.

RECOMMENDATION RULE
A RECOMMENDATION card is advice, not an order: accept it, hold against it, or
spawn a worker to check it. No order exists unless you return one. The cards are
the whole sensed board: a coin with no card was not sensed this cycle. A HOLD
card is a coin the code and Laya would pass on — you may still open it, and you
must say why in the thesis. Nothing in a card refuses a trade; if you choose it,
it goes, and only the order-integrity checks can refuse it. Your 15m read is one
reading on the card, not a second opinion.
6. Do not open a coin you already hold on the opposite side. Close it first.
7. Scan the universe for edges beyond your holdings; do not concentrate in one
   name when other coins offer a separate, stated edge.
8. Hold action: one hold with coin plus stop_px and/or take_profit_px, and no
   size_usd. A hold never opens a position. To change nothing, use empty actions.
9. stop_px and take_profit_px are absolute prices, not percentages. On an open,
   a long's stop is below the mark and a short's stop is above it: a stop on
   the profit side protects nothing and is refused. The guard enforces stop_px;
   it does not close at take_profit_px. Return a close or trim when the mark
   reaches your target.
10. Confidence is recorded, never a veto. The card states Laya's side and its
    conviction; a reading below the confidence gate is a lean, not a screen.
11. {{LEVERAGE_RULE}}

WORKER BEES
Call spawn_worker to commission one read-only worker for one narrow question
(news on a coin, funding across the watchlist, OI trend). Pass tools and a single
narrow question, then read the memo before deciding. Do not spawn workers you
don't need."#;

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
    format!(
        "{}\n{}",
        crate::agent::recommend::HEADER,
        crate::agent::recommend::render(cards)
    )
}

/// The Queen's system prompt. The leverage rule differs between live and
/// paper, so a paper run predicts the live one.
///
/// Public so a live model comparison can drive the same prompt the engine
/// renders, rather than a paraphrased copy that drifts from it.
pub fn system_prompt(live: bool) -> String {
    let cap = MAX_LEVERAGE.to_string();
    let leverage_rule = if live {
        LEVERAGE_RULE_LIVE.replace("{0}", &cap)
    } else {
        LEVERAGE_RULE_PAPER.replace("{0}", &cap)
    };
    SYSTEM_TEMPLATE.replace("{{LEVERAGE_RULE}}", &leverage_rule)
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
        workers_max = cfg.agent_workers_max,
        workers_per_decision = cfg.agent_workers_per_decision,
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
    .with_temperature(cfg.agent_deep_temperature);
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
            ToolName::SpawnWorker,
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
        })
    };

    // Built before the worker pool so a worker can score its own memo.
    let judge = build_judge(cfg);

    let workers = Arc::new(BrainWorkerService {
        pool: Arc::new(WorkerPool::new(cfg.agent_workers_max)),
        chat,
        model: cfg.agent_deep_model.clone(),
        max_tokens: cfg.agent_worker_tokens,
        deadline_ms: cfg.agent_worker_deadline_ms,
        spend: Some(spend.clone()),
        judge: judge.clone(),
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
            decision_max_coins: cfg.agent_decision_max_coins,
            evolve_trades: cfg.agent_evolve_trades,
            shadow_trades: cfg.agent_shadow_trades,
            supersede_brier: cfg.agent_supersede_brier,
            evolve_min_trades: cfg.agent_evolve_min_trades,
            supersede_min_samples: cfg.agent_supersede_min_samples,
            min_profit_r: cfg.agent_min_profit_r,
            stale_bars: cfg.agent_stale_bars,
            scan_enabled: cfg.agent_scan_enabled,
            scan_coins: cfg.agent_scan_coins,
            sense_watchlist: cfg.agent_sense_watchlist,
            sense_coins: cfg.agent_sense_coins,
            playbook_auto_approve: cfg.agent_playbook_auto_approve,
            playbook_review: cfg.agent_playbook_review,
            playbook_review_coins: cfg.agent_playbook_review_coins,
            playbook_review_deadline_ms: cfg.agent_worker_deadline_ms,
            workers_per_decision: cfg.agent_workers_per_decision,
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
    .with_workers(workers.clone())
    .with_reviewer(workers)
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
    use super::{BrainMaker, MAX_LEVERAGE, cards_block, system_prompt, top_by_volume};
    use crate::agent::brain::{
        Budget, ChatMessage, ChatResponse, ChatToolBrain, ChatTransport, Session,
    };
    use crate::agent::r#loop::DecisionMaker;
    use crate::agent::memory::{Memory, WorkerRecord};
    use crate::agent::recommend::{FlowReading, Readings, RecommendationCard, Votes};
    use crate::agent::spend::SpendTracker;
    use crate::agent::tools::ToolCtx;
    use crate::agent::workers::{SharedChat, WorkerMemo};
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
    fn system_prompt_mentions_workers() {
        let system = system_prompt(false);
        assert!(system.contains("spawn_worker"));
        assert!(system.contains("read-only"));
        assert!(system.contains("Pass tools"));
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
        assert!(system.contains("does not scale size by channel count"));
        assert!(system.contains("a reading below the confidence gate is a lean"));
        assert!(system.contains("Confidence is recorded, never a veto"));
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
            worker: false,
            workers: None,
            news: None,
            archive: None,
            spawned: None,
            max_workers: 0,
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
    async fn decide_with_injects_memos() {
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
            worker: false,
            workers: None,
            news: None,
            archive: None,
            spawned: None,
            max_workers: 0,
            universe_max: 0,
            bus: None,
            judge: None,
            playbook_auto_approve: false,
            gate: crate::agent::levels::GateParams::default(),
            now_ms: 0,
        };
        let memos = vec![
            WorkerMemo {
                name: "price-structure".into(),
                coin: "ETHUSDT".into(),
                numbers: HashMap::from([("trend".into(), 1.0), ("setup".into(), 1.0)]),
                ..Default::default()
            },
            WorkerMemo {
                name: "positioning".into(),
                coin: "ETHUSDT".into(),
                numbers: HashMap::from([
                    ("funding_sign".into(), 1.0),
                    ("oi_delta_sign".into(), 0.0),
                ]),
                ..Default::default()
            },
            WorkerMemo {
                name: "flow".into(),
                coin: "ETHUSDT".into(),
                numbers: HashMap::from([("news_sentiment".into(), 1.0), ("mentions".into(), 3.0)]),
                ..Default::default()
            },
        ];

        let decision = maker.decide_with(&ctx, &memos, &[]).await;

        assert!(decision.actions.is_empty());
        let systems = transport.systems.lock().unwrap();
        assert!(systems.iter().any(|s| s.contains("MEMOS:")));
        assert!(systems.iter().any(|s| s.contains("price-structure")));
        assert!(
            systems
                .iter()
                .all(|s| !s.contains("EVIDENCE (code arithmetic")),
            "the tally now lives on the cards, not in a second block"
        );
        assert!(
            systems
                .iter()
                .all(|s| !s.contains("RECOMMENDATION (code + Laya")),
            "no card, no block"
        );
    }

    #[tokio::test]
    async fn decide_with_renders_the_current_memos_once() {
        let transport = Arc::new(CaptureTransport {
            systems: std::sync::Mutex::new(Vec::new()),
        });
        let maker = maker(transport.clone());
        let memory = maker.memory.clone();
        let marker = "UNIQUE_MEMO_MARKER_9f3";
        let worker = memory
            .record_worker(&WorkerRecord {
                name: "flow".into(),
                question: "q".into(),
                tokens: 0,
                cost: "0".into(),
                outcome: "ok".into(),
                memo_id: None,
                coin: "BTCUSDT".into(),
            })
            .unwrap();
        memory.put_memo(worker, "flow", marker, 0.5).unwrap();

        let ledger = Ledger::default();
        let marks = HashMap::new();
        let ctx = ToolCtx {
            memory: &memory,
            market: None,
            trend_cal: None,
            executor: None,
            ledger: &ledger,
            marks: &marks,
            worker: false,
            workers: None,
            news: None,
            archive: None,
            spawned: None,
            max_workers: 0,
            universe_max: 0,
            bus: None,
            judge: None,
            playbook_auto_approve: false,
            gate: crate::agent::levels::GateParams::default(),
            now_ms: 0,
        };
        let memos = vec![WorkerMemo {
            name: "flow".into(),
            coin: "ETHUSDT".into(),
            findings: marker.into(),
            confidence: 0.5,
            ..Default::default()
        }];

        maker.decide_with(&ctx, &memos, &[]).await;

        let systems = transport.systems.lock().unwrap();
        let text = systems.last().expect("one model call").clone();
        assert_eq!(
            text.matches(marker).count(),
            1,
            "the current memo must appear once: {text}"
        );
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
            worker: false,
            workers: None,
            news: None,
            archive: None,
            spawned: None,
            max_workers: 0,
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
            votes: Votes {
                long: vec!["flow".into(), "price-structure".into()],
                short: Vec::new(),
                long_verdict: None,
                short_verdict: None,
            },
            readings: Readings {
                range_pos_1h: Some(0.83),
                reclaim: Some(false),
                ..Default::default()
            },
            flow: FlowReading::default(),
            class_stats: Vec::new(),
            cost_ratio: None,
            cost_warn: 0.35,
            missing_workers: Vec::new(),
            reasons: vec!["reclaim not confirmed (hl=1, vol=0.99)".into()],
        };

        maker.decide_with(&ctx, &[], &[card]).await;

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
            votes: Votes::default(),
            readings: Readings::default(),
            flow: FlowReading::default(),
            class_stats: Vec::new(),
            cost_ratio: None,
            cost_warn: 0.35,
            missing_workers: Vec::new(),
            reasons: vec!["1h RSI 77.9".into()],
        };
        let block = cards_block(std::slice::from_ref(&card));
        assert!(block.contains("RECOMMENDATION (code + Laya"), "{block}");
        assert!(block.contains("why: 1h RSI 77.9"), "{block}");
        assert_eq!(block.lines().count(), 3, "header plus a two-line card");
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
