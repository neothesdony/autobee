use std::sync::Arc;

use async_trait::async_trait;
use tokio::sync::Mutex;

use crate::agent::brain::{Budget, ChatToolBrain, HttpChat, Session};
use crate::agent::r#loop::{DecisionMaker, LoopConfig, QueenLoop};
use crate::agent::memory::Memory;
use crate::agent::tools::{ToolCtx, ToolName};
use crate::agent::types::QueenDecision;
use crate::config::Config;
use crate::exchange::types::Executor;

pub struct AgentRuntime {
    pub queen: Arc<QueenLoop>,
}

pub fn boot_line() -> &'static str {
    "autobees boot — agent disabled"
}

struct HoldMaker;

#[async_trait]
impl DecisionMaker for HoldMaker {
    async fn decide(&self, _ctx: &ToolCtx<'_>) -> QueenDecision {
        QueenDecision::hold("no model configured")
    }
}

struct BrainMaker {
    brain: ChatToolBrain<HttpChat>,
    session: Mutex<Session>,
    budget: Budget,
}

#[async_trait]
impl DecisionMaker for BrainMaker {
    async fn decide(&self, ctx: &ToolCtx<'_>) -> QueenDecision {
        let mut session = self.session.lock().await;
        self.brain.run(&mut session, self.budget.clone(), ctx).await
    }
}

const SYSTEM: &str = r#"You are the Queen, an autonomous trader on Binance USDⓈ-M perpetuals.
Return a final JSON decision:
{"actions":[{"action":"open|add|trim|close|hold","coin":"BTCUSDT","side":"long|short",
"size_usd":"100","leverage":5,"stop_px":"90","take_profit_px":null,
"edge_class":"funding|basis|microstructure|trend|mean-reversion|news|other",
"thesis":"one sentence","invalidation":"one sentence","confidence":0.6,"evidence":[]}],"rationale":"..."}
Use tools to read data. If you cannot state an edge, return {"actions":[],"rationale":"why not"}.
Never invent a declared edge. Size from account equity."#;

/// Construct the Queen only when enabled. The disabled path initialises none
/// of this and boots with the reference line.
pub fn init(cfg: &Config, memory: Arc<Memory>, exec: Arc<dyn Executor>) -> Option<AgentRuntime> {
    if !cfg.agent_enabled {
        return None;
    }

    let maker: Box<dyn DecisionMaker> = if cfg.agent_deep_provider == "none" {
        Box::new(HoldMaker)
    } else {
        let chat = HttpChat::new(cfg.deep_api_base.clone(), cfg.deep_api_key.clone());
        let tools = vec![
            ToolName::Market,
            ToolName::Funding,
            ToolName::OpenInterest,
            ToolName::Universe,
            ToolName::Positions,
            ToolName::Equity,
            ToolName::History,
            ToolName::JournalWrite,
            ToolName::LessonWrite,
            ToolName::Order,
        ];
        Box::new(BrainMaker {
            brain: ChatToolBrain::new(chat, tools),
            session: Mutex::new(Session {
                model: cfg.agent_deep_model.clone(),
                system: SYSTEM.to_string(),
                messages: Vec::new(),
            }),
            budget: Budget {
                steps: cfg.agent_max_steps,
                usd: cfg.agent_daily_usd_cap,
            },
        })
    };

    let queen = QueenLoop::new(
        memory,
        exec,
        maker,
        LoopConfig {
            agent_enabled: cfg.agent_enabled,
            max_positions: cfg.agent_max_positions,
        },
    );
    Some(AgentRuntime {
        queen: Arc::new(queen),
    })
}
