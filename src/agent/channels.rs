//! The hive's sensing shifts. One worker per evidence channel, each with a
//! fixed read-only tool subset and a required `metrics` object in its final
//! JSON. `evidence_report` (sizing) combines the numbers; this module only
//! defines the shifts.

use crate::agent::sizing::{self, Verdict};
use crate::agent::tools::{ToolCtx, ToolName};
use crate::agent::workers::{WorkerMemo, WorkerService, WorkerSpec, announce_spawn, record_memo};
use crate::exchange::types::Side;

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
                 Return {{\"actions\":[],\"rationale\":\"<numbers used>\",\
                 \"metrics\":{{\"trend\":1,\"setup\":1,\"range_pos_1h\":0.09}}}}. \
                 trend: 1 up, 0 flat, -1 down, from the 1h trend reading's \
                 velocity_z and 1h ema20_slope_pct (if the trend object is null, \
                 use ema20_slope_pct alone). setup: 1 washed out/oversold/ \
                 capitulating (long entry), 0 neither, -1 overbought/ \
                 distributing/breaking down (short entry), from rsi14 and \
                 range_position on the requested timeframe. range_pos_1h: the 1h \
                 range_position, 0 at the range low, 1 at the range high. The \
                 readings differ: a falling price can still be a bullish setup."
            ),
            Self::Positioning => format!(
                "Assess {coin} positioning with funding and open_interest. \
                 Telemetry only: it informs sizing and the rationale but does \
                 not vote in the channel quorum. \
                 Return {{\"actions\":[],\"rationale\":\"<numbers used>\",\
                 \"metrics\":{{\"funding_sign\":1,\"oi_delta_sign\":1}}}}; each sign \
                 is 1 positive/rising, 0 flat, -1 negative/falling."
            ),
            Self::Flow => format!(
                "Scan recent news for {coin}. Return \
                 {{\"actions\":[],\"rationale\":\"<headlines and numbers>\",\
                 \"metrics\":{{\"news_sentiment\":1,\"mentions\":2}}}}. \
                 news_sentiment: 1 bullish, 0 neutral, -1 bearish for {coin}: your \
                 judgment over the headlines the tool returned. \
                 mentions: use the count the news tool reports for {coin}; it counts \
                 the separate recent items that name the coin by ticker or by name. \
                 Do not recount them yourself and do not report zero when the tool \
                 reports a count."
            ),
            Self::SelfReview => "Review the calibration record only. Return \
                 {\"actions\":[],\"rationale\":\"<Brier, sample count, hit rate, \
                 over/under-confidence>\",\"metrics\":{\"samples\":12.1,\"mean_brier\":0.278,\"calibration_ok\":1}}, \
                 where calibration_ok is 1 when recent calls are well calibrated, \
                 else 0. The record is the live one pooled with paper's weighted \
                 prior; live-only figures sit beside it and buckets are split \
                 live/paper. Do not restate trade rationales or journal \
                 conclusions; report the calibration numbers only."
                .to_string(),
        }
    }

    pub fn tools(self) -> Vec<ToolName> {
        match self {
            Self::PriceStructure => vec![ToolName::Market, ToolName::Indicators],
            Self::Positioning => vec![ToolName::Funding, ToolName::OpenInterest],
            Self::Flow => vec![ToolName::News],
            Self::SelfReview => vec![ToolName::Calibration],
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
    vec![Channel::PriceStructure, Channel::Positioning, Channel::Flow]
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
    tracing::debug!(
        target: crate::agent::brain::BRAIN_LOG_TARGET,
        specs = specs.len(),
        max_workers,
        shifts = ?specs
            .iter()
            .map(|spec| format!("{}:{}", spec.name, spec.coin))
            .collect::<Vec<_>>(),
        "worker fan-out"
    );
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
    for memo in &memos {
        tracing::debug!(
            target: crate::agent::brain::BRAIN_LOG_TARGET,
            memo = %crate::redact::redact(memo.prompt_line().trim_end()),
            "worker memo"
        );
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
    let mut out = String::new();
    for memo in memos {
        out.push_str(&memo.prompt_line());
    }
    out
}

fn verdict_label(verdict: Verdict) -> &'static str {
    match verdict {
        Verdict::Allow => "Allow",
        Verdict::TooWeak => "TooWeak",
        Verdict::OpposesSide => "OpposesSide",
    }
}

/// Prompt block with the code's own arithmetic for every coin in `memos`.
/// The code gate still runs `verdict` itself; this is visibility, not a
/// second gate.
#[allow(clippy::format_push_string)]
#[must_use]
pub fn evidence_block(memos: &[WorkerMemo]) -> String {
    let mut coins: Vec<&str> = Vec::new();
    for memo in memos {
        if memo.coin.is_empty() || coins.contains(&memo.coin.as_str()) {
            continue;
        }
        coins.push(memo.coin.as_str());
    }
    if coins.is_empty() {
        return String::new();
    }

    let mut out = String::from("EVIDENCE (code arithmetic; an opposing channel is not a veto):\n");
    for coin in coins {
        let report = sizing::evidence_report(coin, memos);
        let long = verdict_label(sizing::verdict(&report, Side::Long));
        let short = verdict_label(sizing::verdict(&report, Side::Short));
        out.push_str(&format!(
            "- {coin}: long=[{}] short=[{}] | long={long} short={short}\n",
            report.long_votes.join(", "),
            report.short_votes.join(", "),
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_price_question_names_the_numbers_it_needs() {
        let q = Channel::PriceStructure.question("BTCUSDT");
        for needle in ["velocity_z", "ema20_slope_pct", "range_position", "1h"] {
            assert!(q.contains(needle), "question must name {needle}");
        }
        assert!(q.contains("\"trend\"") && q.contains("\"setup\""));
        assert!(
            q.contains("trend object is null"),
            "the null-trend fallback must survive the gate"
        );
    }

    #[test]
    fn the_flow_question_points_at_the_tool_count() {
        let q = Channel::Flow.question("BTCUSDT");
        assert!(q.contains("\"news_sentiment\""), "{q}");
        assert!(q.contains("\"mentions\""), "{q}");
        assert!(q.contains("the news tool reports"), "{q}");
        assert!(q.contains("BTCUSDT"), "{q}");
    }
}
