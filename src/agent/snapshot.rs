//! The dashboard's read model, assembled from the engine's state.
//!
//! One job: build `Snapshot` from the ledger, marks, funding, memory, spend
//! and shadow window, and publish it on the bus. A projection, never a
//! source of truth — the ledger and the venue are. Nothing here decides
//! anything; if a field is wrong, the fix is here, not in the dashboard.

use std::sync::atomic::Ordering;

use rust_decimal::Decimal;
use rust_decimal::prelude::ToPrimitive;

use crate::agent::r#loop::QueenLoop;

pub async fn collect(q: &QueenLoop) {
    let headlines = match &q.news {
        Some(news) => news.headlines().await,
        None => Vec::new(),
    };
    let marks = q.marks.read().await.clone();
    let funding = q.funding.read().await.clone();
    let ledger = q.ledger.read().await;
    let equity = ledger.equity(&marks);
    let (shadow, shadow_version, shadow_decisions, shadow_max) = {
        let window = q.shadow.lock().await;
        window.as_ref().map_or_else(
            || {
                (
                    format!(
                        "idle · every {} trades · {} window",
                        q.cfg.evolve_trades, q.cfg.shadow_trades
                    ),
                    0,
                    0,
                    0,
                )
            },
            |w| {
                (
                    format!("shadow v{} · {}/{}", w.version, w.decisions, w.max),
                    w.version,
                    w.decisions,
                    w.max,
                )
            },
        )
    };
    let mut snap = q.snapshot.write().await;

    snap.agent_enabled = q.cfg.agent_enabled;
    snap.paused = q.paused.load(Ordering::Relaxed);
    snap.equity = equity;
    snap.free_margin = ledger.free_margin(&marks);
    snap.margin_used = ledger.margin_used;
    snap.positions = ledger.positions.values().cloned().collect();
    snap.marks = marks;
    snap.funding = funding;
    snap.review_min = q.cfg.review_secs / 60;
    snap.gate = q.memory.gate_summary(86_400).unwrap_or_default();
    snap.pnl = if snap.start_equity > Decimal::ZERO {
        equity - snap.start_equity
    } else {
        Decimal::ZERO
    };
    snap.pnl_pct = if snap.start_equity > Decimal::ZERO {
        (snap.pnl / snap.start_equity * Decimal::from(100))
            .to_f64()
            .unwrap_or(0.0)
    } else {
        0.0
    };

    let now = chrono::Utc::now().timestamp();
    snap.uptime_secs = u64::try_from((now - snap.started_at).max(0)).unwrap_or(0);
    snap.closed_trades = usize::try_from(q.memory.closed_count().unwrap_or(0)).unwrap_or(0);
    let (calibration_samples, calibration) = q.memory.calibration_summary().unwrap_or((0, 0.0));
    snap.calibration = calibration;
    snap.calibration_samples = calibration_samples;
    // The live number is what this run did; the pool is what it is judged
    // on. The board shows both so a live record that is still short cannot
    // hide the paper prior behind it — or take credit for it.
    snap.calibration_pool = q.memory.pooled_calibration().unwrap_or_default();
    snap.shadow = shadow;
    snap.shadow_version = shadow_version;
    snap.shadow_decisions = shadow_decisions;
    snap.shadow_max = shadow_max;
    snap.decisions = q.memory.decision_count().unwrap_or(0);
    snap.tool_calls = q.memory.tool_call_total().unwrap_or(0);
    snap.workers = q.memory.worker_count().unwrap_or(0);
    if let Ok(playbook) = q.memory.current_playbook() {
        snap.playbook_version = playbook.version;
        snap.playbook_reason = playbook.reason;
        snap.playbook_body = playbook.body;
    }
    snap.pending_playbook = q
        .memory
        .pending_playbook_review()
        .ok()
        .flatten()
        .map(|pending| crate::snapshot::PlaybookReviewView::from(&pending));
    if let Some(spend) = &q.spend {
        snap.spend_today = spend.spent();
        snap.spend_cap = spend.cap();
        snap.spend_tokens = spend.tokens();
        snap.spend_unpriced = spend.is_unpriced();
    }
    let last_review = q.last_review_at.load(Ordering::Relaxed);
    snap.last_cycle_at = (last_review > 0).then_some(last_review);
    // The ETA is for the scheduled review, not the last event-driven
    // cycle. Reading `last_review_at` here made the ETA slide forward on
    // every candle close while the review itself never ran.
    //
    // The runner floors the cadence at ten seconds, so the ETA uses the
    // same floor: a configured zero would otherwise report "paused" while
    // reviews still fired every ten seconds.
    let last_scheduled = q.last_scheduled_review_at.load(Ordering::Relaxed);
    let review_secs = q.cfg.review_secs.max(10);
    snap.next_review_at = if last_scheduled > 0 {
        Some(last_scheduled.saturating_add(i64::try_from(review_secs).unwrap_or(0)))
    } else {
        None
    };
    let market_at = q.market_updated_at.load(Ordering::Relaxed);
    snap.market_updated_at = (market_at > 0).then_some(market_at);
    let db_path = std::env::var("AUTOBEES_DB").unwrap_or_else(|_| "data/autobees.sqlite".into());
    snap.db_bytes = std::fs::metadata(db_path).map_or(0, |meta| meta.len());
    snap.recent_activity = q.memory.recent_journal(40, None).unwrap_or_default();
    // The veto card reads the code-level refusals: the evidence gate and
    // the venue rules. A Queen-level hold is her own judgement, not a
    // code veto, and is not counted here.
    snap.recent_rejects = q
        .memory
        .recent_journal_kinds(&["code_veto"], 6)
        .unwrap_or_default();
    snap.engine_defects = q
        .memory
        .recent_journal_kinds(&["engine_defect"], 4)
        .unwrap_or_default();
    snap.workers_recent = q.memory.recent_workers(12).unwrap_or_default();
    snap.tool_stats = q.memory.tool_stats(8).unwrap_or_default();
    snap.calibration_rows = q.memory.calibration_rows(8).unwrap_or_default();
    snap.recent_trades = q.memory.closed_trades(8).unwrap_or_default();
    snap.headlines = headlines.into_iter().take(8).collect();
    snap.theses = q.memory.open_theses().unwrap_or_default();
    snap.standing_thesis = q.memory.standing_thesis().unwrap_or_default();
    // The last thought is a Queen rationale, not the perception score
    // that arrives just before it. Prefer thinking, then a hold/reject.
    if let Ok(entries) = q.memory.recent_journal(8, None) {
        let entry = entries
            .iter()
            .find(|e| matches!(e.kind.as_str(), "thesis" | "lesson" | "thought"))
            .or_else(|| {
                entries
                    .iter()
                    .find(|e| matches!(e.kind.as_str(), "hold" | "code_veto"))
            });
        if let Some(entry) = entry {
            snap.last_thought = Some(entry.text.clone());
        }
    }

    // Keep one session's curve. A duplicate point is only added when the
    // equity moved or a minute passed, so repeated refreshes stay smooth.
    let push = snap
        .equity_curve
        .last()
        .is_none_or(|p| p.equity != equity || now.saturating_sub(p.ts) >= 60);
    if push {
        snap.equity_curve
            .push(crate::snapshot::EquityPoint { ts: now, equity });
        if snap.equity_curve.len() > 720 {
            snap.equity_curve.remove(0);
        }
    }

    let published = snap.clone();
    drop(snap);
    q.bus.publish(
        "snapshot",
        serde_json::to_value(published).unwrap_or_default(),
    );
}
