use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use rust_decimal::Decimal;
use tokio::sync::Mutex;

use crate::agent::brain::{Budget, ChatToolBrain, ChatTransport, HttpChat, Session};
use crate::agent::r#loop::{DecisionMaker, LoopConfig, QueenLoop};
use crate::agent::memory::{Memory, Playbook};
use crate::agent::perception::HttpJudge;
use crate::agent::spend::SpendTracker;
use crate::agent::tools::{ToolCtx, ToolName};
use crate::agent::types::QueenDecision;
use crate::agent::validate::VenueView;
use crate::agent::workers::{BrainWorkerService, SharedChat, WorkerMemo, WorkerPool};
use crate::archive::Archive;
use crate::config::Config;
use crate::exchange::types::{Executor, Instrument, MarketApi, is_usdt_pair};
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
    spend: Arc<SpendTracker>,
}

#[async_trait]
impl DecisionMaker for BrainMaker {
    async fn decide(&self, ctx: &ToolCtx<'_>) -> QueenDecision {
        let pack = self.pack(0);
        let system = if pack.is_empty() {
            SYSTEM.to_string()
        } else {
            format!("{SYSTEM}\n\nMEMORY:\n{pack}")
        };
        self.run_with_system(ctx, system).await
    }

    async fn decide_under(&self, ctx: &ToolCtx<'_>, playbook: &str) -> QueenDecision {
        let pack = self.pack(0);
        let system = format!(
            "{SYSTEM}\n\nMEMORY:\n{pack}\n\nCANDIDATE PLAYBOOK (follow this instead of the active one):\n{playbook}"
        );
        self.run_with_system(ctx, system).await
    }

    async fn decide_with(&self, ctx: &ToolCtx<'_>, memos: &[WorkerMemo]) -> QueenDecision {
        let pack = self.pack(memos.len());
        let block = crate::agent::channels::memo_block(memos);
        let evidence = crate::agent::channels::evidence_block(memos);
        let system = if pack.is_empty() && block.is_empty() && evidence.is_empty() {
            SYSTEM.to_string()
        } else if evidence.is_empty() {
            format!("{SYSTEM}\n\nMEMORY:\n{pack}\n\nMEMOS:\n{block}")
        } else {
            format!("{SYSTEM}\n\nMEMORY:\n{pack}\n\nMEMOS:\n{block}\n{evidence}")
        };
        self.run_with_system(ctx, system).await
    }

    async fn propose_playbook(&self, _ctx: &ToolCtx<'_>) -> Option<String> {
        if self.spend.remaining() <= Decimal::ZERO {
            return None;
        }
        let pack = self.pack(0);
        let mut session = self.session.lock().await;
        session.system = format!("{PROPOSE_SYSTEM}\n\nMEMORY:\n{pack}");
        session.messages.clear();
        session.messages.push(crate::agent::brain::ChatMessage {
            role: "user".into(),
            content: Some("Propose the next playbook version now.".into()),
            ..Default::default()
        });
        self.brain.complete(&session).await
    }
}

impl BrainMaker {
    /// The pack, minus the memos already rendered in this turn's `MEMOS:`
    /// block. Passing the current fan-out size keeps each memo in the prompt
    /// exactly once: `RECENT WORKER MEMOS` then holds the previous cycle's
    /// evidence, which is what the section was for.
    fn pack(&self, skip: usize) -> String {
        self.memory
            .context_pack(None, self.context_tokens, skip)
            .unwrap_or_default()
    }

    async fn run_with_system(&self, ctx: &ToolCtx<'_>, system: String) -> QueenDecision {
        if self.spend.remaining() <= Decimal::ZERO {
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
        self.brain.run(&mut session, self.budget.clone(), ctx).await
    }
}

const PROPOSE_SYSTEM: &str = r"You maintain the Queen's trading playbook.
Return ONLY a Markdown playbook body, no prose before or after, with these sections:
edge_thesis, risk_model, selection, invalidation, tool_preferences.
Keep it under 400 words. Change only what the journal and calibration evidence supports.";

const SYSTEM: &str = r#"You are the Queen, an autonomous trader on Binance USDⓈ-M perpetuals.
Return ONLY the final JSON object when you are done; no prose before or after.
Return a final JSON decision:
{"actions":[{"action":"open|add|trim|close|hold","coin":"BTCUSDT","side":"long|short",
"size_usd":"2000","leverage":5,"stop_px":"90","take_profit_px":null,
"edge_class":"funding|basis|microstructure|trend|mean-reversion|news|other",
"thesis":"one sentence","invalidation":"one sentence","confidence":0.6,"evidence":[]}],"rationale":"..."}
Use tools to read data. If you cannot state an edge, return {"actions":[],"rationale":"why not"}.
Scan the universe for edges beyond your current holdings; you may hold several
positions across different coins. Do not concentrate all equity in one name
when other coins offer a separate, stated edge.
To keep the position and adjust its protection, return ONE hold action with
`coin`, plus `stop_px` and/or `take_profit_px`, and no `size_usd`. A hold action
never opens a position. To change nothing, use empty actions.
Take profit is your decision: when the mark reaches your target, return a
close (or trim) for that coin. The guard enforces stop_px only; it does not
close at take_profit_px.
The JSON must be valid: close every action object with `}` before closing the
actions array. No prose and no trailing commas.
Never invent a declared edge. Size from account equity: call `equity` before
opening, and set `size_usd` from it. `size_usd` is the order's NOTIONAL, not the
margin posted; the margin is size_usd / leverage. The minimum notional for any
new position is 10% of equity — never open smaller. When the code scores the
quorum it halves `size_usd` at exactly two agreeing channels, so propose 20% of
equity on a two-channel trade and 10% when all three agree; the executed
notional then lands at the 10% floor either way. The size in the example above
presumes a 10000 account; compute yours from your own equity, never below the
floor.
Open a new position only when at least two of the three evidence channels
support the same side. The channels are price structure, positioning and
news flow. The price structure supports a long when price is rising with
intact higher lows OR when price is washed out, oversold or capitulating; it
supports a short when price is falling with intact lower highs OR when price
is overbought or distributing. State which two channels agree, in your
thesis, and name the price structure's reading you are trading on. You may
not open a coin you already hold on the other side: close it first.
Two agreeing channels are sufficient. An opposing channel is an
opposition, not a veto: price structure plus flow is two channels even
when funding points the other way. State the count the code gives you,
not a different count.

The perception gate uses opportunity, not confidence. Confidence is recorded, never a veto.
You can commission read-only worker bees with spawn_worker. A worker runs one
narrow question against its own tools and returns a memo with the numbers it
found. Use one when a question needs a separate data sweep (news on a coin,
funding across the watchlist, OI trend). Pass `tools` and a single narrow
question. Read the memo before deciding; do not spawn workers you don't need."#;

/// Top `n` tradeable symbols by 24h quote volume (descending, symbol tie-break).
/// Symbols without a volume are skipped.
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
        .filter(|instrument| is_usdt_pair(&instrument.symbol))
        .filter_map(|instrument| {
            volumes
                .get(&instrument.symbol)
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

/// Activate a Queen playbook proposed while auto-approval was off, or before
/// the process restarted. New proposals are activated inline in `maybe_evolve`.
fn auto_approve_pending_playbook(memory: &Memory, archive: Option<&Archive>) {
    let Ok(Some(candidate)) = memory.latest_inactive_queen_playbook() else {
        return;
    };
    let version = candidate.version;
    let body = candidate.body.clone();
    if memory
        .save_playbook_version(&Playbook {
            active: true,
            ..candidate
        })
        .is_err()
    {
        return;
    }
    if let Some(archive) = archive {
        archive.write_text(&format!("playbook/v{version}.md"), &body);
    }
    let _ = memory.append_journal(
        "playbook_change",
        None,
        &format!("auto-approved v{version} at boot (owner policy)"),
        "auto",
        None,
    );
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
                system: SYSTEM.to_string(),
                messages: Vec::new(),
            }),
            budget: Budget {
                steps: cfg.agent_max_steps,
            },
            memory: memory.clone(),
            context_tokens: cfg.agent_context_tokens,
            spend: spend.clone(),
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

    let guard = cfg
        .agent_enabled
        .then(|| crate::agent::guard::Guard::new(exec.clone()));
    let mut queen = QueenLoop::new(
        memory,
        exec,
        maker,
        LoopConfig {
            agent_enabled: cfg.agent_enabled,
            max_positions: cfg.agent_max_positions,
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
            playbook_auto_approve: cfg.agent_playbook_auto_approve,
            workers_per_decision: cfg.agent_workers_per_decision,
            watchlist,
            universe_max: cfg.agent_universe_max,
            mode: cfg.mode.clone(),
            start_cash: cfg.start_cash,
            sim_fee_bps: cfg.sim_fee_bps,
            perception_gate: cfg.agent_perception_gate,
            reconcile_secs: cfg.agent_reconcile_secs,
        },
    )
    .with_workers(workers)
    .with_spend(spend.clone());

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
    use super::{BrainMaker, SYSTEM, top_by_volume};
    use crate::agent::brain::{
        Budget, ChatMessage, ChatResponse, ChatToolBrain, ChatTransport, Session,
    };
    use crate::agent::r#loop::DecisionMaker;
    use crate::agent::memory::{Memory, WorkerRecord};
    use crate::agent::spend::SpendTracker;
    use crate::agent::tools::ToolCtx;
    use crate::agent::workers::{SharedChat, WorkerMemo};
    use crate::exchange::types::Instrument;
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
        }
    }

    #[test]
    fn system_prompt_mentions_workers() {
        assert!(SYSTEM.contains("spawn_worker"));
        assert!(SYSTEM.contains("read-only"));
    }

    #[test]
    fn the_system_prompt_states_the_quorum_rule() {
        assert!(SYSTEM.contains("two of the three evidence channels"));
        assert!(
            SYSTEM.contains("price structure"),
            "the prompt must name the price structure's two readings"
        );
        assert!(SYSTEM.contains("opposition, not a veto"));
        assert!(SYSTEM.contains("not a different count"));
        assert!(SYSTEM.contains("opportunity, not confidence"));
        assert!(SYSTEM.contains("Confidence is recorded, never a veto"));
    }

    #[test]
    fn the_system_prompt_states_the_equity_size_floor() {
        assert!(SYSTEM.contains("call `equity` before"));
        assert!(
            SYSTEM.contains("minimum notional for any\nnew position is 10% of equity"),
            "the prompt must state the 10% floor"
        );
        assert!(
            SYSTEM.contains("propose 20% of\nequity on a two-channel trade"),
            "the prompt must pre-double the size the quorum will halve"
        );
        assert!(
            SYSTEM.contains("\"size_usd\":\"2000\""),
            "the example anchor must not sit below the 10% floor"
        );
    }

    #[test]
    fn top_by_volume_orders_descending() {
        let instruments = vec![instrument("BTCUSDT"), instrument("ETHUSDT")];
        let volumes = HashMap::from([
            ("BTCUSDT".to_string(), Decimal::from(100)),
            ("ETHUSDT".to_string(), Decimal::from(300)),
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
            ("BTCUSDT".to_string(), Decimal::from(100)),
            ("ETHUSDT".to_string(), Decimal::from(300)),
            ("SOLUSDT".to_string(), Decimal::from(200)),
        ]);

        assert_eq!(
            top_by_volume(&instruments, &volumes, 2),
            vec!["ETHUSDT".to_string(), "SOLUSDT".to_string()]
        );

        let partial = HashMap::from([("BTCUSDT".to_string(), Decimal::from(100))]);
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
            spend: Arc::new(SpendTracker::new(
                Decimal::from(10),
                Decimal::ZERO,
                Decimal::ZERO,
            )),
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
        };
        let memos = vec![
            WorkerMemo {
                name: "price-structure".into(),
                coin: "ETHUSDT".into(),
                numbers: HashMap::from([("trend".into(), 1.0), ("setup".into(), 0.0)]),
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
                numbers: HashMap::from([("news_sentiment".into(), 1.0)]),
                ..Default::default()
            },
        ];

        let decision = maker.decide_with(&ctx, &memos).await;

        assert!(decision.actions.is_empty());
        let systems = transport.systems.lock().unwrap();
        assert!(systems.iter().any(|s| s.contains("MEMOS:")));
        assert!(systems.iter().any(|s| s.contains("price-structure")));
        assert!(systems.iter().any(|s| s.contains(
            "EVIDENCE (code arithmetic; an opposing channel is not a veto):"
        )));
        assert!(systems
            .iter()
            .any(|s| s.contains("long=[flow, price-structure]")));
        assert!(systems.iter().any(|s| s.contains("long=Allow")));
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
            })
            .unwrap();
        memory.put_memo(worker, "flow", marker, 0.5).unwrap();

        let ledger = Ledger::default();
        let marks = HashMap::new();
        let ctx = ToolCtx {
            memory: &memory,
            market: None,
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
        };
        let memos = vec![WorkerMemo {
            name: "flow".into(),
            coin: "ETHUSDT".into(),
            findings: marker.into(),
            confidence: 0.5,
            ..Default::default()
        }];

        maker.decide_with(&ctx, &memos).await;

        let systems = transport.systems.lock().unwrap();
        let text = systems.last().expect("one model call").clone();
        assert_eq!(
            text.matches(marker).count(),
            1,
            "the current memo must appear once: {text}"
        );
    }

    #[test]
    fn top_by_volume_ties_break_by_symbol() {
        let instruments = vec![instrument("BTCUSDT"), instrument("ETHUSDT")];
        let volumes = HashMap::from([
            ("BTCUSDT".to_string(), Decimal::from(100)),
            ("ETHUSDT".to_string(), Decimal::from(100)),
        ]);

        assert_eq!(
            top_by_volume(&instruments, &volumes, 2),
            vec!["BTCUSDT".to_string(), "ETHUSDT".to_string()]
        );
    }

    #[test]
    fn top_by_volume_skips_non_usdt_pairs() {
        let instruments = vec![
            instrument("BTCUSDT"),
            instrument("BTCUSDC"),
            instrument("ETHUSDT"),
            instrument("ETHUSDC"),
        ];
        let volumes = HashMap::from([
            ("BTCUSDT".to_string(), Decimal::from(100)),
            ("BTCUSDC".to_string(), Decimal::from(900)),
            ("ETHUSDT".to_string(), Decimal::from(300)),
            ("ETHUSDC".to_string(), Decimal::from(800)),
        ]);

        assert_eq!(
            top_by_volume(&instruments, &volumes, 10),
            vec!["ETHUSDT".to_string(), "BTCUSDT".to_string()]
        );
    }
}
