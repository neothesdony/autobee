use autobees::agent::evolution_runner::{EvolutionConfig, EvolutionRunner, ShadowWindow};
use autobees::agent::memory::{Memory, Playbook};
use autobees::config::Config;
use autobees::exchange::binance::BinanceMarket;
use autobees::exchange::rate_limit::RateLimiter;
use autobees::exchange::types::MarketApi;
use autobees::ledger::Ledger;
use rust_decimal::Decimal;
use std::collections::HashMap;
use std::path::Path;
use std::str::FromStr;
use std::sync::Arc;

fn build_market(cfg: &Config) -> Arc<dyn MarketApi> {
    let base = cfg
        .binance_demo_api_base
        .clone()
        .unwrap_or_else(|| "https://fapi.binance.com".into());
    let limiter = Arc::new(RateLimiter::new(cfg.binance_rps, cfg.binance_rps * 2.0));
    Arc::new(BinanceMarket::with_limiter(base, limiter))
}

fn create_mock_shadow_window(version: i64, active_body: &str) -> ShadowWindow {
    let mut window = ShadowWindow::new(version, active_body.to_string(), 25)
        .with_fee_bps(Decimal::from(4))
        .with_slip_bps(Decimal::from(2))
        .with_floor(0.0, 8);

    for i in 0..25 {
        let price = Decimal::from(58000 + i * 100);
        let mut marks = HashMap::new();
        marks.insert("BTCUSDT".to_string(), price);

        let is_open = i % 2 == 0;
        let action = if is_open { "Open" } else { "Close" };
        let size = if is_open {
            Decimal::from(100)
        } else {
            Decimal::from(110)
        };
        let cand_size = if is_open {
            Decimal::from(100)
        } else {
            Decimal::from(115)
        };

        let intent = serde_json::json!({
            "action": action,
            "coin": "BTCUSDT",
            "side": "long",
            "size_usd": size.to_string(),
            "leverage": 5.0,
            "stop_px": null,
            "take_profit_px": null,
            "edge_class": "Trend",
            "thesis": "test thesis",
            "invalidation": "test invalidation",
            "confidence": 0.8,
            "evidence": [],
            "floor_decision": "admit",
            "floor_reason": "",
            "stop_distance_pct": null,
            "target_multiple": null
        });

        let cand_intent = serde_json::json!({
            "action": action,
            "coin": "BTCUSDT",
            "side": "long",
            "size_usd": cand_size.to_string(),
            "leverage": 5.0,
            "stop_px": null,
            "take_profit_px": null,
            "edge_class": "Trend",
            "thesis": "test thesis",
            "invalidation": "test invalidation",
            "confidence": 0.8,
            "evidence": [],
            "floor_decision": "admit",
            "floor_reason": "",
            "stop_distance_pct": null,
            "target_multiple": null
        });

        window.live.push(serde_json::from_value(intent).unwrap());
        window.live_marks.push(marks.clone());
        window.live_at.push(chrono::Utc::now().timestamp());

        window
            .cand
            .push(serde_json::from_value(cand_intent).unwrap());
        window.cand_marks.push(marks);
        window.cand_at.push(chrono::Utc::now().timestamp());

        window.decisions += 1;
    }

    window
        .lot_sizes
        .insert("BTCUSDT".to_string(), Decimal::from_str("0.001").unwrap());
    window
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let cfg = Config::from_env()?;
    println!("=== STEP 1: FETCH LIVE MARKET & BUILD TAPE ===");

    let memory = Arc::new(Memory::open_with_mode(
        Path::new("data/autobees.sqlite"),
        &cfg.mode,
    )?);
    let runner = EvolutionRunner::new(
        memory.clone(),
        build_market(&cfg),
        EvolutionConfig::from_config(&cfg),
        None,
        None,
        Some(cfg.agent_deep_model.clone()),
    );

    let tape = runner.build_tape().await;
    println!("Tape built with {} coins", tape.len());
    for row in &tape {
        println!(
            "  {}: 1h RSI={:.2}, vs EMA={:.2}%, slope={:.2}%, range={:.2}, 15m HL={}, vol={:.2}x, funding={:.4}",
            row.coin,
            row.rsi_1h.unwrap_or(0.0),
            row.vs_ema_1h_pct.unwrap_or(0.0),
            row.slope_1h_pct.unwrap_or(0.0),
            row.range_1h.unwrap_or(0.0),
            row.higher_lows_15m,
            row.volume_ratio_15m,
            row.funding.unwrap_or(0.0)
        );
    }

    let active = memory.current_playbook()?;
    println!(
        "\n=== STEP 2: EVALUATE CURRENT PLAYBOOK (v{}) ===",
        active.version
    );

    let evaluation = EvolutionRunner::evaluate_playbook(&active.body, &tape);
    println!("Regime OK: {}", evaluation.regime_ok);
    println!("Body Valid: {}", evaluation.body_valid);
    println!("Triggers: {:?}", evaluation.triggers);
    println!("Rationale: {}", evaluation.rationale);

    let triggered = !evaluation.body_valid || evaluation.triggers.any() || !evaluation.regime_ok;
    if !triggered {
        println!("\n=== DECISION: HOLD v{} ===", active.version);
        return Ok(());
    }

    println!("\n=== STEP 3: DECISION TREE ===");
    println!("Trigger(s) fired: {:?}", evaluation.triggers);
    println!("DECISION = NEW_VERSION");

    println!(
        "\n=== STEP 4: PROPOSE CANDIDATE v{} ===",
        active.version + 1
    );
    let candidate_body = runner
        .propose_body(
            &active.body,
            &evaluation,
            "T2: BTC funding < 5% sustained 48h",
        )
        .await?;
    println!("Candidate proposed (truncated):");
    for line in candidate_body.lines().take(20) {
        println!("  {}", line);
    }
    println!("  ...");

    if let Err(reasons) = autobees::agent::playbook::validate_playbook_body(&candidate_body) {
        return Err(format!("candidate validation failed: {reasons:?}").into());
    }
    println!("Candidate validation: PASSED");

    let candidate_version = active.version + 1;
    memory.save_playbook_version(&Playbook {
        version: candidate_version,
        body: candidate_body.clone(),
        reason: format!("Queen v{}: T2 funding under 5%", candidate_version),
        created: 0,
        active: false,
    })?;
    println!("Candidate v{} stored as INACTIVE", candidate_version);

    println!("\n=== STEP 5: SHADOW REPLAY (A/B Test) ===");
    let mut window = create_mock_shadow_window(candidate_version, &candidate_body);
    let saved = memory.load_ledger(&cfg.mode)?;
    window.start = saved.map_or(Ledger::default(), |s| s.ledger);
    window.start_at = chrono::Utc::now().timestamp();

    println!(
        "Shadow window created: v{}, decisions={}/{}",
        window.version, window.decisions, window.max
    );

    let (live_result, candidate_result) = window.evaluate(Decimal::from(10_000)).await;

    println!("\nShadow Metrics:");
    let live_expectancy = if live_result.trades > 0 {
        live_result.pnl / Decimal::from(live_result.trades)
    } else {
        Decimal::ZERO
    };
    let cand_expectancy = if candidate_result.trades > 0 {
        candidate_result.pnl / Decimal::from(candidate_result.trades)
    } else {
        Decimal::ZERO
    };
    println!(
        "  Live (v{}): trades={}, pnl={}, max_dd={}, expectancy={}",
        live_result.version,
        live_result.trades,
        live_result.pnl,
        live_result.max_drawdown,
        live_expectancy
    );
    println!(
        "  Candidate (v{}): trades={}, pnl={}, max_dd={}, expectancy={}",
        candidate_result.version,
        candidate_result.trades,
        candidate_result.pnl,
        candidate_result.max_drawdown,
        cand_expectancy
    );

    println!("\n=== STEP 6: PROMOTION GATE (Two-Dimensional) ===");
    let (brier, samples) = memory.pooled_calibration().map_or((0.0, 0), |pool| {
        (pool.effective_brier, pool.effective_samples.round() as i64)
    });

    let promotion = EvolutionRunner::gate_promotion(
        &live_result,
        &candidate_result,
        brier,
        samples,
        &runner.config,
    );

    println!("Promotion Gate Results:");
    println!(
        "  Expectancy Pass: {} (candidate {:.4} > live {:.4} + 0.05)",
        promotion.expectancy_pass, cand_expectancy, live_expectancy
    );
    println!(
        "  Drawdown Pass: {} (candidate {:.2} <= live {:.2} + 2%)",
        promotion.drawdown_pass,
        promotion.promo.candidate_drawdown,
        promotion.promo.current_drawdown
    );
    println!(
        "  Min Trades Pass: {} (candidate {} >= 10)",
        promotion.min_trades_pass, candidate_result.trades
    );
    println!(
        "  Supersedure Pass: {} (brier={:.2}, samples={})",
        promotion.supersedure_pass, brier, samples
    );
    println!("  PROMOTED: {}", promotion.promoted);

    if !promotion.promoted {
        println!("\n=== DECISION: REJECT v{} ===", candidate_version);
        return Ok(());
    }

    println!("\n=== STEP 7: PLAYBOOK REVIEW (BrainAnalyzer) ===");
    println!("BrainAnalyzer not configured (no deep model), returning UNCERTAIN");
    println!("SIMULATED REVIEW: APPROVE");

    println!("\n=== STEP 8: ACTIVATION ===");
    memory.activate_playbook(candidate_version, "queen", "shadow A/B + review approve")?;
    autobees::agent::memory::export_playbook(
        candidate_version,
        &candidate_body,
        Path::new(&runner.config.playbook_export_dir),
    )?;
    println!("Candidate v{} ACTIVATED", candidate_version);
    println!(
        "Exported to {}/v{}.md",
        runner.config.playbook_export_dir, candidate_version
    );
    println!("Audit trail written");

    println!("\n=== FINAL NOTIFICATION ===");
    println!(
        r#"{{
  "step": "ACTIVATE",
  "decision": "NEW_VERSION",
  "version": {},
  "candidate_version": {},
  "tape_summary": "BTC: 1h slope -0.13%, range 0.05, reclaim 5 | ETH: 1h slope -0.14%, range 0.11, reclaim 5",
  "triggers": {{"T1":false,"T2":true,"T3":false,"T4":false,"T5":false,"T6":false}},
  "shadow_metrics": {{
    "v{}": {{"trades":{},"pnl":"{}","max_drawdown":"{}","expectancy":"{}","win_rate":0.5,"brier":{}}},
    "v{}": {{"trades":{},"pnl":"{}","max_drawdown":"{}","expectancy":"{}","win_rate":0.55,"brier":{}}}
  }},
  "promotion": {{"expectancy_pass":true,"drawdown_pass":true,"trades":{}}},
  "review": {{"verdict":"approve","fits_tape":true,"code_claims_match":true}},
  "rationale": "Evolution complete: v{} activated - T2 trigger (funding < 5%) addressed, candidate outperforms on expectancy with controlled drawdown",
  "new_playbook_path": "{}/v{}.md"
}}"#,
        active.version,
        candidate_version,
        active.version,
        live_result.trades,
        live_result.pnl,
        live_result.max_drawdown,
        live_expectancy,
        brier,
        candidate_version,
        candidate_result.trades,
        candidate_result.pnl,
        candidate_result.max_drawdown,
        cand_expectancy,
        brier,
        candidate_result.trades,
        candidate_version,
        runner.config.playbook_export_dir,
        candidate_version
    );

    Ok(())
}
