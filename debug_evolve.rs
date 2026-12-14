use autobees::agent::evolution_runner::{EvolutionConfig, EvolutionRunner};
use autobees::agent::memory::Memory;
use autobees::config::Config;
use autobees::exchange::binance::BinanceMarket;
use autobees::exchange::rate_limit::RateLimiter;
use autobees::exchange::types::MarketApi;
use std::path::Path;
use std::sync::Arc;

fn build_market(cfg: &Config) -> Arc<dyn MarketApi> {
    let base = cfg
        .binance_demo_api_base
        .clone()
        .unwrap_or_else(|| "https://fapi.binance.com".into());
    let limiter = Arc::new(RateLimiter::new(cfg.binance_rps, cfg.binance_rps * 2.0));
    Arc::new(BinanceMarket::with_limiter(base, limiter))
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let cfg = Config::from_env()?;
    println!("Config mode: {}", cfg.mode);

    let memory = Arc::new(Memory::open_with_mode(
        Path::new("data/autobees.sqlite"),
        &cfg.mode,
    )?);

    // Check shadow window
    let shadow = memory.load_shadow();
    println!(
        "Shadow window from memory.load_shadow(): {:?}",
        shadow.is_some()
    );
    if let Some(ref window) = shadow {
        println!("  Version: {}", window.version);
        println!("  Decisions: {}", window.decisions);
        println!("  Max: {}", window.max);
        println!("  Fidelity: {}", window.fidelity);
        println!("  Is current fidelity: {}", window.is_current_fidelity());
        println!("  Is full: {}", window.is_full());
    }

    // Check active playbook
    let active = memory.current_playbook()?;
    println!("\nActive playbook: v{}", active.version);

    // Now create EvolutionRunner and run
    let runner = EvolutionRunner::new(
        memory,
        build_market(&cfg),
        EvolutionConfig::from_config(&cfg),
        None, // no chat
        None, // no spend
        Some(cfg.agent_deep_model.clone()),
    );

    println!("\nRunning EvolutionRunner.dry_run()...");
    let result = runner.dry_run(None).await?;
    println!("Dry run result: {:?}", result.decision);
    println!("Triggers: {:?}", result.triggers);

    println!("\nRunning EvolutionRunner.run()...");
    let result = runner.run(None).await?;
    println!("Run result:");
    println!("  step: {}", result.step);
    println!("  decision: {}", result.decision);
    println!("  version: {}", result.version);
    println!("  candidate_version: {:?}", result.candidate_version);
    println!("  rationale: {}", result.rationale);

    if let Some(promo) = result.promotion {
        println!(
            "  promotion: expectancy_pass={}, drawdown_pass={}, min_trades_pass={}, promoted={}",
            promo.expectancy_pass, promo.drawdown_pass, promo.min_trades_pass, promo.promoted
        );
    }

    if let Some(review) = result.review {
        println!(
            "  review: verdict={}, fits_tape={}, code_claims_match={}",
            review.verdict, review.fits_tape, review.code_claims_match
        );
    }

    Ok(())
}
