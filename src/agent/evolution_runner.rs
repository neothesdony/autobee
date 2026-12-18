//! Evolution Runner: orchestrates the full playbook evolution loop.
//!
//! Propose → Shadow Replay → Promotion Gate → BrainAnalyzer Review → Activate.
//!
//! The runner is the CLI- and automation-facing half of the loop the engine
//! also runs in-cycle. The shadow window is the engine's recorded decision
//! history (one entry per decision for the live and the candidate body); a
//! window that exists and is newer than the active playbook is the one this
//! runner judges. When no judgeable window exists the runner proposes the next
//! candidate and starts a window, so the engine can fill it over its next
//! cycles.

use std::env;
use std::path::Path;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use crate::agent::brain::ChatTransport;
pub use crate::agent::evolution::{
    PromoMetrics, PromoteDecision, ShadowResult, ShadowWindow, build_promo_metrics, promote,
    supersede_due,
};
use crate::agent::memory::{Memory, Playbook, export_playbook};
use crate::agent::playbook::validate_playbook_body;
use crate::agent::playbook_review::{
    BrainAnalyzer, PlaybookAnalyzer, ReviewRequest, TapeRow, build_tape, combine_verdict,
    diff_playbooks, tape_table,
};
use crate::agent::regime::{Regime, RegimeDwell, regime_vote, try_regime_flip};
use crate::agent::spend::SpendTracker;
use crate::exchange::types::MarketApi;

/// The fraction of account equity a candidate may draw down before the gate
/// refuses it. Matches `evolution::promote`.
const DRAWDOWN_TOLERANCE: Decimal = Decimal::from_parts(25, 0, 0, false, 2);

/// System prompt for a model-written candidate. The body contract is repeated
/// here because the model does not see `playbook.rs`.
const PROPOSE_SYSTEM: &str = r"You maintain the Queen's trading playbook. Rewrite the active playbook so it
answers the trigger, keeping its edge thesis honest and its rules consistent
with the code contract. Answer with the complete playbook body and nothing
else. Keep exactly these five sections: `## edge_thesis`, `## risk_model`,
`## selection`, `## invalidation`, `## tool_preferences`. Keep the parameter
block at the top unchanged. Stay under 500 words. Never write that a missing
stop, a news veto, or funding-as-the-thesis is acceptable.";

/// Configuration for the evolution loop.
#[derive(Debug, Clone)]
pub struct EvolutionConfig {
    /// Trades per shadow window (AGENT_SHADOW_TRADES)
    pub shadow_trades: usize,
    /// Days per shadow window (documentation only; the window is trade-bounded)
    pub shadow_days: u64,
    /// Minimum candidate trades (AGENT_EVOLVE_MIN_TRADES)
    pub evolve_min_trades: u64,
    /// Expectancy improvement the report calls for (0.05R)
    pub expectancy_threshold: f64,
    /// Drawdown buffer the report calls for (2% of the live book)
    pub drawdown_buffer: f64,
    /// Supersedure Brier threshold
    pub supersede_brier: f64,
    /// Supersedure minimum samples
    pub supersede_min_samples: i64,
    /// Review deadline in milliseconds
    pub review_deadline_ms: u64,
    /// Coins to sense for tape
    pub perception_coins: usize,
    /// Starting cash for a flat shadow book
    pub start_cash: Decimal,
    /// Simulated fee bps
    pub sim_fee_bps: Decimal,
    /// Simulated slippage bps
    pub sim_slip_bps: Decimal,
    /// Profit floor the cycle runs with (0 disables it)
    pub min_profit_r: f64,
    /// Held hours after which the profit floor stops applying
    pub stale_hours: u64,
    /// Playbook export directory
    pub playbook_export_dir: String,
    /// Watchlist for the tape
    pub watchlist: Vec<String>,
    /// Storage mode, so the seeded book is the one this mode trades
    pub mode: String,
}

impl Default for EvolutionConfig {
    fn default() -> Self {
        Self {
            shadow_trades: 25,
            shadow_days: 7,
            evolve_min_trades: 10,
            expectancy_threshold: 0.05,
            drawdown_buffer: 0.02,
            supersede_brier: 0.35,
            supersede_min_samples: 5,
            review_deadline_ms: 60_000,
            perception_coins: 6,
            start_cash: Decimal::from(10_000),
            sim_fee_bps: Decimal::from(7),
            sim_slip_bps: Decimal::from(2),
            min_profit_r: 0.0,
            stale_hours: 8,
            playbook_export_dir: "docs/playbook".into(),
            watchlist: vec![
                "BTCUSDT".into(),
                "ETHUSDT".into(),
                "SOLUSDT".into(),
                "XRPUSDT".into(),
                "BNBUSDT".into(),
            ],
            mode: "paper".into(),
        }
    }
}

impl EvolutionConfig {
    /// Build the runner's config from the engine config, so env overrides the
    /// automation already uses are the ones the loop runs with.
    #[must_use]
    pub fn from_config(cfg: &crate::config::Config) -> Self {
        let export_dir =
            std::env::var("PLAYBOOK_EXPORT_DIR").unwrap_or_else(|_| "docs/playbook".into());
        Self {
            shadow_trades: cfg.agent_shadow_trades,
            shadow_days: 7,
            evolve_min_trades: cfg.agent_evolve_min_trades,
            supersede_brier: cfg.agent_supersede_brier,
            supersede_min_samples: cfg.agent_supersede_min_samples,
            review_deadline_ms: cfg.agent_playbook_review_deadline_ms,
            perception_coins: cfg.agent_perception_coins,
            start_cash: cfg.start_cash,
            sim_fee_bps: cfg.sim_fee_bps,
            sim_slip_bps: cfg.sim_slip_bps,
            min_profit_r: cfg.agent_min_profit_r,
            stale_hours: cfg.agent_stale_bars,
            playbook_export_dir: export_dir,
            watchlist: cfg.watchlist(),
            mode: cfg.mode.clone(),
            ..Self::default()
        }
    }
}

/// Result of evaluating the active playbook against the tape.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EvaluationResult {
    pub regime_ok: bool,
    /// Whether the active body still satisfies the playbook contract. A body
    /// that no longer validates is itself a reason to evolve.
    pub body_valid: bool,
    pub triggers: Triggers,
    pub tape_summary: String,
    pub rationale: String,
}

/// Six invalidation triggers.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[allow(clippy::struct_excessive_bools)]
pub struct Triggers {
    pub reclaim_3majors: bool,      // T1: 15m reclaim on ≥3 majors
    pub funding_under_5pct: bool,   // T2: BTC funding < 5% sustained 48h
    pub etf_positive_5d: bool,      // T3: ETF flows positive 5+ days
    pub correlation_over_08: bool,  // T4: Correlation threshold > 0.8
    pub cost_drift_over_20bp: bool, // T5: Cost model drift > 20bp
    pub range_test_degraded: bool,  // T6: Range test degrades (< -25%)
}

impl Triggers {
    #[must_use]
    pub fn any(&self) -> bool {
        self.reclaim_3majors
            || self.funding_under_5pct
            || self.etf_positive_5d
            || self.correlation_over_08
            || self.cost_drift_over_20bp
            || self.range_test_degraded
    }
}

/// Shadow replay metrics.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ShadowMetrics {
    pub version: u32,
    pub trades: usize,
    pub pnl: Decimal,
    pub max_drawdown: Decimal,
    pub expectancy: Decimal,
    /// Share of declared edge classes that closed net positive. A class with
    /// no reducing fill is not a win or a loss yet.
    pub win_rate: f64,
    /// The pooled calibration score behind the supersedure check.
    pub brier: f64,
}

/// Promotion gate result.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[allow(clippy::struct_excessive_bools)]
pub struct PromotionResult {
    pub expectancy_pass: bool,
    pub drawdown_pass: bool,
    pub min_trades_pass: bool,
    pub supersedure_pass: bool,
    pub promoted: bool,
    pub live: ShadowMetrics,
    pub candidate: ShadowMetrics,
    /// The inputs `evolution::promote` consumed. Not part of the audit JSON.
    #[serde(skip)]
    pub promo: PromoMetrics,
}

/// BrainAnalyzer review result.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReviewResult {
    pub verdict: String, // approve/reject/uncertain
    pub fits_tape: bool,
    pub code_claims_match: bool,
    pub summary: String,
    pub findings: Vec<String>,
}

/// Full evolution result.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EvolutionResult {
    pub step: String,
    pub decision: String, // HOLD|NEW_VERSION|SHADOW_STARTED|REJECT|UNCERTAIN
    pub version: i64,
    pub candidate_version: Option<i64>,
    pub tape_summary: String,
    pub triggers: Triggers,
    pub evaluation: Option<EvaluationResult>,
    pub shadow_metrics: Option<PromotionResult>,
    pub promotion: Option<PromotionResult>,
    pub review: Option<ReviewResult>,
    pub rationale: String,
    pub new_playbook_path: Option<String>,
}

/// Main evolution runner.
pub struct EvolutionRunner {
    pub memory: Arc<Memory>,
    pub market: Arc<dyn MarketApi>,
    pub config: EvolutionConfig,
    pub brain: Option<BrainAnalyzer>,
}

impl EvolutionRunner {
    pub fn new(
        memory: Arc<Memory>,
        market: Arc<dyn MarketApi>,
        config: EvolutionConfig,
        chat: Option<Arc<dyn ChatTransport>>,
        spend: Option<Arc<SpendTracker>>,
        model: Option<String>,
    ) -> Self {
        let brain = chat.map(|c| BrainAnalyzer {
            chat: c,
            model: model.unwrap_or_else(|| "qwen2.5:7b".into()),
            spend,
        });
        Self {
            memory,
            market,
            config,
            brain,
        }
    }

    /// Run the full evolution loop.
    pub async fn run(&self, force_trigger: Option<&str>) -> Result<EvolutionResult, String> {
        let tape = self.build_tape().await;
        let active = self
            .memory
            .current_playbook()
            .map_err(|e| format!("no active playbook: {e}"))?;
        let version = active.version;
        let evaluation = Self::evaluate_playbook(&active.body, &tape);

        // Regime flip: when the regime vote has held for the configured dwell
        // window, auto-activate the matching stored body. Runs every cycle so
        // a downtrend deadlock cannot outlive its own invalidation clause.
        if env::var("AGENT_REGIME_FLIP").unwrap_or_else(|_| "true".to_string()) == "true" {
            let now_ms = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_millis() as i64);
            let (vote, _bear_count, _total) = regime_vote(&tape);
            let mut dwell = RegimeDwell::new(vote, now_ms);
            if let Some((regime_str, entered_at, confirmed_at)) =
                self.memory.regime_state().unwrap_or_default()
            {
                let regime = match regime_str.as_str() {
                    "bear" => Regime::Bear,
                    _ => Regime::Bull,
                };
                dwell = RegimeDwell {
                    regime,
                    entered_at,
                    confirmed_at,
                    dwell_hours: 24,
                };
            }
            if let Ok(Some(v)) = try_regime_flip(&self.memory, &mut dwell, now_ms, vote, &active) {
                return Ok(EvolutionResult {
                    step: "REGIME_FLIP".into(),
                    decision: "NEW_VERSION".into(),
                    version: active.version,
                    candidate_version: Some(v),
                    tape_summary: evaluation.tape_summary.clone(),
                    triggers: evaluation.triggers.clone(),
                    evaluation: Some(evaluation.clone()),
                    shadow_metrics: None,
                    promotion: None,
                    review: None,
                    rationale: format!("regime flipped to {vote}; activated v{v}"),
                    new_playbook_path: None,
                });
            }
        }

        // A recorded window is the real A/B evidence. Judge the newest one that
        // is still newer than the active playbook and was recorded under the
        // rules the replay uses now.
        if let Some(window) = self.memory.load_shadow() {
            if window.is_current_fidelity() && window.version > version {
                if window.decisions > 0 {
                    return self.judge_window(window, &active, &tape).await;
                }
                // The engine fills the window over its next cycles. Proposing
                // again here would supersede an unfinished A/B with a second
                // candidate and lose the evidence.
                return Ok(EvolutionResult {
                    step: "SHADOW".into(),
                    decision: "SHADOW_PENDING".into(),
                    version,
                    candidate_version: Some(window.version),
                    tape_summary: evaluation.tape_summary.clone(),
                    triggers: evaluation.triggers.clone(),
                    evaluation: Some(evaluation.clone()),
                    shadow_metrics: None,
                    promotion: None,
                    review: None,
                    rationale: format!(
                        "candidate v{} is still collecting shadow decisions ({}/{})",
                        window.version, window.decisions, window.max
                    ),
                    new_playbook_path: None,
                });
            }
        }

        let triggered = force_trigger.is_some()
            || !evaluation.body_valid
            || evaluation.triggers.any()
            || !evaluation.regime_ok;
        if !triggered {
            return Ok(EvolutionResult {
                step: "EVALUATE".into(),
                decision: "HOLD".into(),
                version,
                candidate_version: None,
                tape_summary: evaluation.tape_summary.clone(),
                triggers: evaluation.triggers.clone(),
                evaluation: Some(evaluation.clone()),
                shadow_metrics: None,
                promotion: None,
                review: None,
                rationale: evaluation.rationale.clone(),
                new_playbook_path: None,
            });
        }

        let trigger_reason = force_trigger.unwrap_or("invalidation trigger");
        let candidate_body = self
            .propose_body(&active.body, &evaluation, trigger_reason)
            .await?;
        validate_playbook_body(&candidate_body)
            .map_err(|reasons| format!("candidate validation failed: {}", reasons.join("; ")))?;
        let candidate_version = self.store_candidate(&candidate_body, trigger_reason)?;
        self.start_shadow_window(candidate_version, &candidate_body)?;

        Ok(EvolutionResult {
            step: "SHADOW".into(),
            decision: "SHADOW_STARTED".into(),
            version,
            candidate_version: Some(candidate_version),
            tape_summary: evaluation.tape_summary.clone(),
            triggers: evaluation.triggers.clone(),
            evaluation: Some(evaluation.clone()),
            shadow_metrics: None,
            promotion: None,
            review: None,
            rationale: format!(
                "Candidate v{candidate_version} stored; shadow window started with {} decisions needed",
                self.config.shadow_trades
            ),
            new_playbook_path: None,
        })
    }

    /// Evaluate the tape and the triggers without writing anything. This is the
    /// automation's health check: it proves the market connection and the
    /// trigger path work before a real evolution run.
    pub async fn dry_run(&self, trigger: Option<&str>) -> Result<EvolutionResult, String> {
        let tape = self.build_tape().await;
        let active = self
            .memory
            .current_playbook()
            .map_err(|e| format!("no active playbook: {e}"))?;
        let evaluation = Self::evaluate_playbook(&active.body, &tape);
        let would_evolve = trigger.is_some()
            || !evaluation.body_valid
            || evaluation.triggers.any()
            || !evaluation.regime_ok;
        Ok(EvolutionResult {
            step: "DRY_RUN".into(),
            decision: if would_evolve { "WOULD_EVOLVE" } else { "HOLD" }.into(),
            version: active.version,
            candidate_version: None,
            tape_summary: evaluation.tape_summary.clone(),
            triggers: evaluation.triggers.clone(),
            evaluation: Some(evaluation.clone()),
            shadow_metrics: None,
            promotion: None,
            review: None,
            rationale: evaluation.rationale,
            new_playbook_path: None,
        })
    }

    /// Build the tape from live market data.
    pub async fn build_tape(&self) -> Vec<TapeRow> {
        let coins = self
            .config
            .watchlist
            .iter()
            .take(self.config.perception_coins)
            .cloned()
            .collect::<Vec<_>>();
        build_tape(self.market.as_ref(), &coins).await
    }

    /// Evaluate the active playbook against the tape.
    ///
    /// T1 and T2 are measurements the tape carries. T3–T6 need data the tape
    /// does not: ETF flows, a 30-day return correlation matrix, a live cost
    /// model, and the range-test runner. They stay false and the rationale
    /// names them, rather than silently claiming the trigger was checked.
    #[must_use]
    pub fn evaluate_playbook(body: &str, tape: &[TapeRow]) -> EvaluationResult {
        let invalid = validate_playbook_body(body).err();
        let body_valid = invalid.is_none();
        let tape_summary = tape_table(tape);

        let mut regime_ok = false;
        let mut reclaim_count = 0;
        for row in tape {
            // Regime gate: 1h EMA20 slope negative and price in the lower half
            // of its 50-bar range. A missing reading never counts as a hit.
            if row.slope_1h_pct.is_some_and(|slope| slope < -0.05)
                && row.range_1h.is_some_and(|range| range < 0.5)
            {
                regime_ok = true;
            }
            let hl = row.higher_lows_15m;
            let vol = row.volume_ratio_15m;
            let above_ema = row.vs_ema_15m_pct.is_some_and(|pct| pct > 0.0);
            if hl >= 2 && vol >= 1.5 && above_ema {
                reclaim_count += 1;
            }
        }

        // The venue reports a per-interval rate as a fraction; 0.05 is the 5%
        // the trigger names.
        let funding_under_5pct = tape
            .iter()
            .find(|row| row.coin == "BTCUSDT")
            .and_then(|btc| btc.funding)
            .is_some_and(|funding| funding < 0.05);
        let triggers = Triggers {
            reclaim_3majors: reclaim_count >= 3,
            funding_under_5pct,
            ..Triggers::default()
        };

        let unmeasured = "T3/T4/T5/T6 not measurable from the tape";
        let rationale = if let Some(reasons) = &invalid {
            format!(
                "active body violates the contract: {}; {unmeasured}",
                reasons.join("; ")
            )
        } else if triggers.any() {
            format!("Triggers fired: {triggers:?}; {unmeasured}")
        } else if regime_ok {
            format!("Regime gate holds; no triggers; {unmeasured}")
        } else {
            format!("Regime gate failed; {unmeasured}")
        };

        EvaluationResult {
            regime_ok,
            body_valid,
            triggers,
            tape_summary,
            rationale,
        }
    }

    /// Ask the model for a candidate body, falling back to a deterministic
    /// adaptation when no model is wired or the answer fails the contract.
    pub async fn propose_body(
        &self,
        active_body: &str,
        evaluation: &EvaluationResult,
        trigger: &str,
    ) -> Result<String, String> {
        if let Some(brain) = &self.brain {
            let user = format!(
                "TRIGGER\n{trigger}\n\nACTIVE PLAYBOOK\n{active_body}\n\nTAPE\n{}",
                evaluation.tape_summary
            );
            if let Some(reply) = brain.complete(PROPOSE_SYSTEM, &user).await {
                let body = strip_fences(&reply);
                if validate_playbook_body(&body).is_ok() {
                    return Ok(body);
                }
            }
        }
        Ok(Self::adapt_body(active_body, trigger))
    }

    /// Deterministic, trigger-specific edit. Every sentence states a rule the
    /// tape or the trigger supports; none of them duplicate the active text.
    #[must_use]
    pub fn adapt_body(active_body: &str, trigger: &str) -> String {
        let rule = match trigger {
            "T1" | "T1: 15m reclaim on >=3 majors" | "T1: 15m reclaim on ≥3 majors" => {
                "When three majors reclaim their 15m EMA20 on higher lows and 1.5x volume, prefer trend continuation over mean reversion and rebuild shorts only on a failed reclaim."
            }
            "T2" | "T2: BTC funding < 5% sustained 48h" => {
                "Low funding is neutral evidence, never a thesis; do not size a position up because funding is cheap."
            }
            "T3" | "T3: ETF flows positive 5+ days" => {
                "Positive ETF flows for five sessions raise trend persistence, but still require the reclaim confirmation before adding."
            }
            "T4" | "T4: correlation > 0.8" => {
                "When 30-day correlation exceeds 0.8, treat the majors as one position and cut aggregate risk instead of stacking correlated opens."
            }
            "T5" | "T5: cost drift > 20bp" => {
                "If measured round-trip cost drifts more than 20bp above the model, widen the entry filter rather than paying the drift."
            }
            "T6" | "T6: range test degraded < -25%" => {
                "If the range test degrades by more than 25%, stop trading the range and require a fresh reclaim before re-entry."
            }
            _ => {
                "Re-check the edge thesis against the current tape before opening; a setup that no longer appears in the readings is not a thesis."
            }
        };
        insert_rule_after(active_body, "## edge_thesis", rule)
    }

    /// Store the candidate as an inactive version.
    fn store_candidate(&self, body: &str, trigger: &str) -> Result<i64, String> {
        let next = self
            .memory
            .playbook_versions()
            .map_err(|e| format!("playbook_versions failed: {e}"))?
            .iter()
            .map(|book| book.version)
            .max()
            .unwrap_or(0)
            + 1;
        self.memory
            .save_playbook_version(&Playbook {
                version: next,
                body: body.to_string(),
                reason: format!("Queen v{next}: {trigger}"),
                created: 0,
                active: false,
            })
            .map_err(|e| format!("save candidate failed: {e}"))?;
        Ok(next)
    }

    /// Start a fresh shadow window for the candidate. The window is seeded from
    /// the book this mode actually holds when one is stored, so a position the
    /// engine holds is not skipped by the replay.
    fn start_shadow_window(&self, version: i64, body: &str) -> Result<(), String> {
        let mut window = ShadowWindow::new(version, body, self.config.shadow_trades)
            .with_fee_bps(self.config.sim_fee_bps)
            .with_slip_bps(self.config.sim_slip_bps)
            .with_floor(self.config.min_profit_r, self.config.stale_hours);
        if let Ok(Some(saved)) = self.memory.load_ledger(&self.config.mode) {
            window = window.seeded_with(&saved.ledger, chrono::Utc::now().timestamp());
        }
        self.memory
            .save_shadow(Some(&window))
            .map_err(|e| format!("save shadow window failed: {e}"))
    }

    /// Judge a recorded window: replay both books, gate, review, activate.
    async fn judge_window(
        &self,
        window: ShadowWindow,
        active: &Playbook,
        tape: &[TapeRow],
    ) -> Result<EvolutionResult, String> {
        let version = active.version;
        let candidate_version = window.version;
        let (live_result, candidate_result) = window.evaluate(self.config.start_cash).await;
        let (brier, samples) = self.memory.pooled_calibration().map_or((0.0, 0), |pool| {
            (pool.effective_brier, pool.effective_samples.round() as i64)
        });
        let promotion = Self::gate_promotion(
            &live_result,
            &candidate_result,
            brier,
            samples,
            &self.config,
        );

        let evaluation = Self::evaluate_playbook(&active.body, tape);
        if !promotion.promoted {
            self.clear_window();
            let rationale = format!(
                "Promotion gate refused v{candidate_version}: expectancy {} vs {}, drawdown {} vs tolerance {}, trades {}",
                promotion.promo.candidate_expectancy,
                promotion.promo.current_expectancy,
                promotion.promo.candidate_drawdown,
                promotion.promo.account_equity * DRAWDOWN_TOLERANCE,
                candidate_result.trades
            );
            return Ok(EvolutionResult {
                step: "PROMOTE".into(),
                decision: "REJECT".into(),
                version,
                candidate_version: Some(candidate_version),
                tape_summary: evaluation.tape_summary.clone(),
                triggers: evaluation.triggers.clone(),
                evaluation: Some(evaluation.clone()),
                shadow_metrics: Some(promotion.clone()),
                promotion: Some(promotion),
                review: None,
                rationale,
                new_playbook_path: None,
            });
        }

        let review = self
            .brain_analyzer_review(version, candidate_version, tape)
            .await?;
        self.clear_window();
        if review.verdict != "approve" {
            return Ok(EvolutionResult {
                step: "REVIEW".into(),
                decision: if review.verdict == "reject" {
                    "REJECT"
                } else {
                    "UNCERTAIN"
                }
                .into(),
                version,
                candidate_version: Some(candidate_version),
                tape_summary: evaluation.tape_summary.clone(),
                triggers: evaluation.triggers.clone(),
                evaluation: Some(evaluation.clone()),
                shadow_metrics: Some(promotion.clone()),
                promotion: Some(promotion),
                review: Some(review.clone()),
                rationale: format!("BrainAnalyzer {}: {}", review.verdict, review.summary),
                new_playbook_path: None,
            });
        }

        self.activate_candidate(candidate_version, "shadow A/B")?;
        Ok(EvolutionResult {
            step: "ACTIVATE".into(),
            decision: "NEW_VERSION".into(),
            version,
            candidate_version: Some(candidate_version),
            tape_summary: evaluation.tape_summary.clone(),
            triggers: evaluation.triggers.clone(),
            evaluation: Some(evaluation),
            shadow_metrics: Some(promotion.clone()),
            promotion: Some(promotion),
            review: Some(review),
            rationale: format!("Evolution complete: v{candidate_version} activated"),
            new_playbook_path: Some(format!(
                "{}/v{candidate_version}.md",
                self.config.playbook_export_dir
            )),
        })
    }

    /// The promotion gate, as the plan states it, on top of the code contract:
    /// the candidate must beat live expectancy by `expectancy_threshold`, keep
    /// its drawdown within `drawdown_buffer` of the live book and within the
    /// contract's 25%-of-equity tolerance, and clear the minimum trade count.
    /// A book with no fills has zero expectancy, which can beat a live book
    /// that lost money, so it never promotes.
    ///
    /// Supersedure is reported but not required: in the engine it is a reason
    /// to *propose*, not a condition for promotion.
    #[must_use]
    pub fn gate_promotion(
        live: &ShadowResult,
        candidate: &ShadowResult,
        brier: f64,
        samples: i64,
        config: &EvolutionConfig,
    ) -> PromotionResult {
        let promo = build_promo_metrics(live, candidate);
        let edge_floor = Decimal::try_from(config.expectancy_threshold).unwrap_or(Decimal::ZERO);
        let dd_buffer = Decimal::try_from(config.drawdown_buffer).unwrap_or(Decimal::ZERO)
            * promo.account_equity;
        let expectancy_pass = promo.candidate_expectancy >= promo.current_expectancy + edge_floor;
        let drawdown_pass = promo.candidate_drawdown <= promo.current_drawdown + dd_buffer
            && promo.candidate_drawdown <= promo.account_equity * DRAWDOWN_TOLERANCE;
        let min_trades_pass =
            candidate.trades >= usize::try_from(config.evolve_min_trades).unwrap_or(usize::MAX);
        let supersedure_pass = supersede_due(
            brier,
            config.supersede_brier,
            samples,
            config.supersede_min_samples,
        );
        let code_gate = promote(live.version, candidate.version, &promo);
        let promoted = candidate.trades > 0
            && expectancy_pass
            && drawdown_pass
            && min_trades_pass
            && code_gate == PromoteDecision::Promote;
        PromotionResult {
            expectancy_pass,
            drawdown_pass,
            min_trades_pass,
            supersedure_pass,
            promoted,
            live: shadow_metrics(live.version, live, brier),
            candidate: shadow_metrics(candidate.version, candidate, brier),
            promo,
        }
    }

    fn clear_window(&self) {
        if let Err(err) = self.memory.save_shadow(None) {
            tracing::warn!(error = %err, "shadow window not cleared");
        }
    }

    /// BrainAnalyzer review.
    async fn brain_analyzer_review(
        &self,
        active_version: i64,
        candidate_version: i64,
        tape: &[TapeRow],
    ) -> Result<ReviewResult, String> {
        let Some(brain) = &self.brain else {
            return Ok(ReviewResult {
                verdict: "uncertain".into(),
                fits_tape: false,
                code_claims_match: false,
                summary: "No brain analyzer configured".into(),
                findings: vec![],
            });
        };

        let active = self.playbook(active_version)?;
        let candidate = self.playbook(candidate_version)?;
        let diff = diff_playbooks(&active.body, &candidate.body);
        let request = ReviewRequest {
            version: candidate_version,
            candidate: candidate.body,
            active: active.body,
            diff,
            tape: tape_table(tape),
        };

        let Some(analyzed) = tokio::time::timeout(
            std::time::Duration::from_millis(self.config.review_deadline_ms),
            brain.analyze(&request),
        )
        .await
        .ok()
        .flatten() else {
            return Ok(ReviewResult {
                verdict: "uncertain".into(),
                fits_tape: false,
                code_claims_match: false,
                summary: format!(
                    "BrainAnalyzer returned nothing within {}ms",
                    self.config.review_deadline_ms
                ),
                findings: vec![],
            });
        };
        let model_verdict = analyzed.model_verdict().ok_or("invalid model verdict")?;
        let (final_verdict, reason) = combine_verdict(&request.diff, Some(model_verdict));
        Ok(ReviewResult {
            verdict: final_verdict.as_str().into(),
            fits_tape: model_verdict.fits_tape,
            code_claims_match: model_verdict.code_claims_match,
            summary: if reason.is_empty() {
                analyzed.summary
            } else {
                reason
            },
            findings: analyzed.findings,
        })
    }

    fn playbook(&self, version: i64) -> Result<Playbook, String> {
        self.memory
            .playbook_versions()
            .map_err(|e| format!("playbook_versions failed: {e}"))?
            .into_iter()
            .find(|book| book.version == version)
            .ok_or_else(|| format!("playbook v{version} not found"))
    }

    /// Activate the candidate and export its tracked copy.
    fn activate_candidate(&self, version: i64, reason: &str) -> Result<(), String> {
        self.memory
            .activate_playbook(version, "queen", reason)
            .map_err(|e| format!("activate_playbook failed: {e}"))?;
        let candidate = self.playbook(version)?;
        export_playbook(
            version,
            &candidate.body,
            Path::new(&self.config.playbook_export_dir),
        )
        .map_err(|e| format!("export_playbook failed: {e}"))?;
        Ok(())
    }
}

/// The replay reports fills, net P&L and drawdown. Win rate is the share of
/// declared edge classes that closed net positive; it is not a per-trade rate
/// because the replay does not retain per-trade outcomes.
fn shadow_metrics(version: u32, result: &ShadowResult, brier: f64) -> ShadowMetrics {
    let expectancy = if result.trades == 0 {
        Decimal::ZERO
    } else {
        result.pnl / Decimal::from(u64::try_from(result.trades).unwrap_or(u64::MAX))
    };
    let decided = result
        .edge_pnl
        .iter()
        .filter(|(edge, _)| result.edge_exits.get(*edge).copied().unwrap_or(0) > 0)
        .count();
    let wins = result
        .edge_pnl
        .iter()
        .filter(|(edge, pnl)| {
            result.edge_exits.get(*edge).copied().unwrap_or(0) > 0 && **pnl > Decimal::ZERO
        })
        .count();
    ShadowMetrics {
        version,
        trades: result.trades,
        pnl: result.pnl,
        max_drawdown: result.max_drawdown,
        expectancy,
        win_rate: if decided == 0 {
            0.0
        } else {
            wins as f64 / decided as f64
        },
        brier,
    }
}

/// Insert a rule as the first line of a section. A missing section leaves the
/// body untouched; validation will report the missing heading.
fn insert_rule_after(body: &str, heading: &str, rule: &str) -> String {
    let Some(start) = body.find(heading) else {
        return body.to_string();
    };
    let insert_at = body[start..]
        .find('\n')
        .map_or(body.len(), |offset| start + offset + 1);
    let mut out = String::with_capacity(body.len() + rule.len() + 2);
    out.push_str(&body[..insert_at]);
    out.push_str(rule);
    out.push('\n');
    out.push_str(&body[insert_at..]);
    out
}

/// Strip a fenced answer down to its body.
fn strip_fences(raw: &str) -> String {
    let trimmed = raw.trim();
    let without_open = trimmed
        .strip_prefix("```")
        .and_then(|rest| rest.split_once('\n').map(|(_, body)| body))
        .unwrap_or(trimmed);
    without_open
        .trim_end()
        .strip_suffix("```")
        .unwrap_or(without_open)
        .trim()
        .to_string()
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use rust_decimal::Decimal;

    use super::{EvolutionConfig, EvolutionRunner, Triggers, shadow_metrics, strip_fences};
    use crate::agent::evolution::ShadowResult;
    use crate::agent::playbook_review::TapeRow;
    use crate::agent::types::EdgeClass;

    const VALID_BODY: &str = "## edge_thesis\nx\n\n## risk_model\nx\n\n## selection\nx\n\n## invalidation\nx\n\n## tool_preferences\nx\n";

    fn row(coin: &str) -> TapeRow {
        TapeRow {
            coin: coin.into(),
            last_completed_1h_close: 100.0,
            rsi_1h: Some(40.0),
            vs_ema_1h_pct: Some(-0.2),
            slope_1h_pct: Some(-0.2),
            range_1h: Some(0.2),
            vs_ema_15m_pct: Some(0.3),
            higher_lows_15m: 3,
            volume_ratio_15m: 1.8,
            volume_ratio_bars: 10,
            rsi_15m: Some(58.0),
            atr_15m_pct: Some(0.5),
            rsi_5m: None,
            vs_ema_5m_pct: None,
            volume_ratio_5m: 0.0,
            atr_5m_pct: None,
            rsi_1m: None,
            vs_ema_1m_pct: None,
            volume_ratio_1m: 0.0,
            funding: Some(0.0001),
        }
    }

    fn flat_result(version: u32) -> ShadowResult {
        ShadowResult {
            version,
            ..ShadowResult::default()
        }
    }

    fn book(version: u32, trades: usize, pnl: i64, drawdown: i64) -> ShadowResult {
        ShadowResult {
            version,
            trades,
            starting_equity: Decimal::from(1000),
            ending_equity: Decimal::from(1000 + pnl),
            pnl: Decimal::from(pnl),
            max_drawdown: Decimal::from(drawdown),
            ..ShadowResult::default()
        }
    }

    #[test]
    fn three_reclaims_fire_t1() {
        let tape = vec![row("BTCUSDT"), row("ETHUSDT"), row("SOLUSDT")];
        let evaluation = EvolutionRunner::evaluate_playbook(VALID_BODY, &tape);
        assert!(evaluation.triggers.reclaim_3majors);
        assert!(evaluation.regime_ok);
        assert!(evaluation.body_valid);
        assert!(evaluation.rationale.contains("T3/T4/T5/T6"));
    }

    #[test]
    fn two_reclaims_do_not_fire_t1() {
        let tape = vec![row("BTCUSDT"), row("ETHUSDT")];
        let evaluation = EvolutionRunner::evaluate_playbook(VALID_BODY, &tape);
        assert!(!evaluation.triggers.reclaim_3majors);
    }

    #[test]
    fn an_invalid_active_body_is_its_own_reason_to_evolve() {
        let tape = vec![row("BTCUSDT")];
        let evaluation = EvolutionRunner::evaluate_playbook("## edge_thesis\nx\n", &tape);
        assert!(!evaluation.body_valid);
        assert!(evaluation.rationale.contains("violates the contract"));
    }

    #[test]
    fn a_candidate_that_never_trades_has_zero_expectancy() {
        let metrics = shadow_metrics(3, &flat_result(3), 0.2);
        assert_eq!(metrics.trades, 0);
        assert_eq!(metrics.expectancy, Decimal::ZERO);
        assert!((metrics.win_rate - 0.0).abs() < f64::EPSILON);
    }

    #[test]
    fn edge_win_rate_counts_only_closed_classes() {
        let mut result = flat_result(3);
        result.trades = 4;
        result.edge_pnl = HashMap::from([
            (EdgeClass::Trend, Decimal::from(10)),
            (EdgeClass::MeanReversion, Decimal::from(-5)),
            (EdgeClass::News, Decimal::from(1)),
        ]);
        result.edge_exits = HashMap::from([
            (EdgeClass::Trend, 1),
            (EdgeClass::MeanReversion, 1),
            (EdgeClass::News, 0),
        ]);
        let metrics = shadow_metrics(3, &result, 0.2);
        assert!((metrics.win_rate - 0.5).abs() < f64::EPSILON);
    }

    #[test]
    fn adapt_body_inserts_a_new_rule_after_the_heading() {
        let active = "---\nselection.volume_bars = 20\n---\n\n## edge_thesis\nold rule.\n\n## risk_model\nx\n";
        let adapted = EvolutionRunner::adapt_body(active, "T1");
        assert!(adapted.contains("prefer trend continuation"));
        assert!(
            adapted.find("prefer trend continuation").unwrap()
                > adapted.find("## edge_thesis").unwrap()
        );
        assert!(adapted.contains("old rule."));
    }

    #[test]
    fn a_fenced_body_is_unwrapped() {
        assert_eq!(
            strip_fences("```md\n## edge_thesis\nx\n```"),
            "## edge_thesis\nx"
        );
    }

    #[test]
    fn triggers_serialize_as_named_booleans() {
        let json = serde_json::to_string(&Triggers::default()).unwrap();
        assert!(json.contains("\"reclaim_3majors\""));
        assert!(json.contains("\"range_test_degraded\""));
    }

    #[test]
    fn gate_promotes_a_better_candidate() {
        let config = EvolutionConfig::default();
        let live = book(2, 10, 10, 50);
        let candidate = book(3, 12, 30, 60);
        let gate = EvolutionRunner::gate_promotion(&live, &candidate, 0.1, 10, &config);
        assert!(gate.expectancy_pass);
        assert!(gate.drawdown_pass);
        assert!(gate.min_trades_pass);
        assert!(gate.promoted, "{gate:?}");
    }

    #[test]
    fn gate_rejects_a_candidate_that_does_not_beat_live_by_the_threshold() {
        let config = EvolutionConfig::default();
        let live = book(2, 10, 20, 50);
        let candidate = book(3, 12, 22, 50);
        // 2.0/trade live vs 1.83/trade candidate.
        let gate = EvolutionRunner::gate_promotion(&live, &candidate, 0.1, 10, &config);
        assert!(!gate.expectancy_pass);
        assert!(!gate.promoted);
    }

    #[test]
    fn gate_rejects_an_empty_candidate_even_against_a_losing_book() {
        let config = EvolutionConfig::default();
        let live = book(2, 10, -20, 50);
        let candidate = flat_result(3);
        let gate = EvolutionRunner::gate_promotion(&live, &candidate, 0.1, 10, &config);
        assert!(!gate.promoted);
    }

    #[test]
    fn gate_rejects_drawdown_beyond_the_equity_tolerance() {
        let config = EvolutionConfig::default();
        let live = book(2, 10, 10, 50);
        let candidate = book(3, 12, 30, 300);
        let gate = EvolutionRunner::gate_promotion(&live, &candidate, 0.1, 10, &config);
        assert!(!gate.drawdown_pass);
        assert!(!gate.promoted);
    }

    #[test]
    fn gate_rejects_too_few_candidate_trades() {
        let config = EvolutionConfig::default();
        let live = book(2, 10, 10, 50);
        let candidate = book(3, 5, 30, 60);
        let gate = EvolutionRunner::gate_promotion(&live, &candidate, 0.1, 10, &config);
        assert!(!gate.min_trades_pass);
        assert!(!gate.promoted);
    }

    #[test]
    fn gate_rejects_a_dropped_losing_edge_until_the_window_wins() {
        let config = EvolutionConfig {
            evolve_min_trades: 2,
            ..EvolutionConfig::default()
        };
        let mut live = book(2, 10, 10, 50);
        live.edge_pnl = HashMap::from([(EdgeClass::Trend, Decimal::from(-5))]);
        live.edge_exits = HashMap::from([(EdgeClass::Trend, 1)]);
        let candidate = book(3, 2, 5, 20);
        // 2.5/trade beats 1.0/trade, but the candidate dropped the losing
        // class and its total P&L did not win the shifted window.
        let gate = EvolutionRunner::gate_promotion(&live, &candidate, 0.1, 10, &config);
        assert!(gate.promo.edge_thesis_edit);
        assert!(!gate.promo.shifted_window_win);
        assert!(!gate.promoted);
    }

    #[test]
    fn supersedure_is_reported_from_the_pooled_record() {
        let config = EvolutionConfig::default();
        let live = book(2, 10, 10, 50);
        let candidate = book(3, 12, 30, 60);
        let due = EvolutionRunner::gate_promotion(&live, &candidate, 0.4, 10, &config);
        let not_due = EvolutionRunner::gate_promotion(&live, &candidate, 0.1, 10, &config);
        assert!(due.supersedure_pass);
        assert!(!not_due.supersedure_pass);
    }
}
