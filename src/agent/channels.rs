//! The hive's sensing shifts. One worker per evidence channel, each with a
//! fixed read-only tool subset and a required `metrics` object in its final
//! JSON. `evidence_report` (sizing) combines the numbers; this module only
//! defines the shifts.

use crate::agent::tools::{ToolCtx, ToolName};
use crate::agent::workers::{WorkerMemo, WorkerService, WorkerSpec, announce_spawn, record_memo};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Channel {
    PriceStructure,
    Positioning,
    Flow,
    SelfReview,
}

impl Channel {
    pub fn name(self) -> &'static str {
        match self {
            Self::PriceStructure => "price-structure",
            Self::Positioning => "positioning",
            Self::Flow => "flow",
            Self::SelfReview => "self-review",
        }
    }

    pub fn question(self, coin: &str) -> String {
        match self {
            Self::PriceStructure => format!(
                "Assess {coin} price structure with market and indicators. \
                 Return {{\"actions\":[],\"rationale\":\"<numbers you used>\",\
                 \"metrics\":{{\"trend\":1,\"setup\":1}}}} where trend is 1 (up), \
                 0 (flat), or -1 (down), judged from EMA20 slope, close vs \
                 EMA20, and recent higher or lower lows; and setup is 1 \
                 (washed out, oversold, capitulating — a good entry for a \
                 long), 0 (neither), or -1 (overbought, distributing, \
                 breaking down — a good entry for a short), judged from RSI14 \
                 and where price sits in its recent range. The two readings \
                 differ: a falling price can still be a bullish setup."
            ),
            Self::Positioning => format!(
                "Assess {coin} positioning with funding and open_interest. \
                 Return {{\"actions\":[],\"rationale\":\"<numbers you used>\",\
                 \"metrics\":{{\"funding_sign\":1,\"oi_delta_sign\":1}}}} where \
                 each sign is 1 (positive or rising), 0 (flat), or -1 (negative \
                 or falling)."
            ),
            Self::Flow => format!(
                "Scan recent news for {coin}. Return \
                 {{\"actions\":[],\"rationale\":\"<headlines and numbers>\",\
                 \"metrics\":{{\"news_sentiment\":1}}}} where news_sentiment is \
                 1 (bullish), 0 (neutral), or -1 (bearish) for {coin}."
            ),
            Self::SelfReview => {
                "Review recent decisions and calibration. Return \
                 {\"actions\":[],\"rationale\":\"<what the record shows>\",\
                 \"metrics\":{\"calibration_ok\":1}} where calibration_ok is 1 \
                 when recent calls are well calibrated, else 0."
                    .to_string()
            }
        }
    }

    pub fn tools(self) -> Vec<ToolName> {
        match self {
            Self::PriceStructure => vec![ToolName::Market, ToolName::Indicators],
            Self::Positioning => vec![ToolName::Funding, ToolName::OpenInterest],
            Self::Flow => vec![ToolName::News],
            Self::SelfReview => vec![ToolName::History, ToolName::Calibration],
        }
    }
}

/// A worker shift for one channel. Zero budget/deadline means "use the
/// service defaults" (`AGENT_WORKER_TOKENS`, `AGENT_WORKER_DEADLINE_MS`).
pub fn spec_for(channel: Channel, coin: &str) -> WorkerSpec {
    WorkerSpec {
        name: channel.name().to_string(),
        question: channel.question(coin),
        tools: channel.tools(),
        budget_tokens: 0,
        deadline_ms: 0,
        coin: coin.to_string(),
    }
}

/// The per-coin shifts. `SelfReview` runs once per decision, not per symbol.
pub fn coin_channels() -> Vec<Channel> {
    vec![
        Channel::PriceStructure,
        Channel::Positioning,
        Channel::Flow,
    ]
}

/// Run the shifts with bounded concurrency. Every spec is run (in chunks of at
/// most `max_workers`); a `missing` memo is returned like any other. `max_workers
/// == 0` disables sensing for the cycle.
pub async fn collect(
    service: &dyn WorkerService,
    specs: &[WorkerSpec],
    max_workers: usize,
    ctx: &ToolCtx<'_>,
) -> Vec<WorkerMemo> {
    if max_workers == 0 || specs.is_empty() {
        return Vec::new();
    }
    let mut memos = Vec::with_capacity(specs.len());
    // `join_chunk` handles up to four futures, so chunk at four even when the
    // configured concurrency is higher.
    for chunk in specs.chunks(max_workers.min(4)) {
        for spec in chunk {
            announce_spawn(ctx, spec);
        }
        let chunk_memos = join_chunk(service, chunk, ctx).await;
        for (spec, memo) in chunk.iter().zip(&chunk_memos) {
            record_memo(ctx, spec, memo);
        }
        memos.extend(chunk_memos);
    }
    memos
}

async fn join_chunk(
    service: &dyn WorkerService,
    specs: &[WorkerSpec],
    ctx: &ToolCtx<'_>,
) -> Vec<WorkerMemo> {
    match specs.len() {
        1 => vec![service.spawn(specs[0].clone(), ctx).await],
        2 => {
            let (first, second) = tokio::join!(
                service.spawn(specs[0].clone(), ctx),
                service.spawn(specs[1].clone(), ctx),
            );
            vec![first, second]
        }
        3 => {
            let (first, second, third) = tokio::join!(
                service.spawn(specs[0].clone(), ctx),
                service.spawn(specs[1].clone(), ctx),
                service.spawn(specs[2].clone(), ctx),
            );
            vec![first, second, third]
        }
        _ => {
            let (first, second, third, fourth) = tokio::join!(
                service.spawn(specs[0].clone(), ctx),
                service.spawn(specs[1].clone(), ctx),
                service.spawn(specs[2].clone(), ctx),
                service.spawn(specs[3].clone(), ctx),
            );
            vec![first, second, third, fourth]
        }
    }
}

/// Render collected memos for the Queen's system prompt.
pub fn memo_block(memos: &[WorkerMemo]) -> String {
    use std::fmt::Write as _;

    let mut out = String::new();
    for memo in memos {
        let status = if memo.missing { " [missing]" } else { "" };
        let _ = writeln!(out, "- {}{}: {}", memo.name, status, memo.findings);
    }
    out
}
