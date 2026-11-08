pub mod sim;

use std::collections::HashMap;
use std::sync::Arc;

use anyhow::{Result, anyhow};

use crate::config::Config;
use crate::exchange::binance::BinanceExecutor;
use crate::exchange::rate_limit::RateLimiter;
use crate::exchange::types::Executor;
pub use sim::SimExecutor;

/// Paper by default; the live executor only exists behind the four acks.
///
/// `lot_sizes` lets the paper path round a quantity the way the live venue
/// does, so paper does not fill a quantity the venue would reject. The live
/// executor keeps the same map as its fallback when `exchangeInfo` is
/// unreachable: a close is never rounded by a guess.
#[allow(clippy::implicit_hasher)]
pub fn build_executor(
    cfg: &Config,
    market: Option<Arc<dyn crate::exchange::types::MarketApi>>,
    lot_sizes: HashMap<String, rust_decimal::Decimal>,
    limiter: Arc<RateLimiter>,
) -> Result<Box<dyn Executor>> {
    if cfg.dry_run || cfg.mode != "live" {
        let mut sim = SimExecutor::new(HashMap::new())
            .with_fee_bps(cfg.sim_fee_bps)
            .with_slippage_bps(cfg.sim_slip_bps)
            .with_lot_sizes(lot_sizes);
        if let Some(market) = market {
            sim = sim.with_market(market);
        }
        return Ok(Box::new(sim));
    }
    let key = cfg
        .queen_binance_api_key
        .clone()
        .ok_or_else(|| anyhow!("missing QUEEN_BINANCE_API_KEY"))?;
    let secret = cfg
        .queen_binance_api_secret
        .clone()
        .ok_or_else(|| anyhow!("missing QUEEN_BINANCE_API_SECRET"))?;
    let base = cfg
        .binance_demo_api_base
        .clone()
        .unwrap_or_else(|| "https://fapi.binance.com".into());
    Ok(Box::new(BinanceExecutor::with_limiter(
        base,
        key,
        secret,
        cfg.margin_mode.clone(),
        limiter,
        lot_sizes,
    )))
}
