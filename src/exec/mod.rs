pub mod sim;

use std::collections::HashMap;
use std::sync::Arc;

use anyhow::{Result, anyhow};

use crate::config::Config;
use crate::exchange::binance::BinanceExecutor;
use crate::exchange::binance::sign::RequestSigner;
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
    // A self-generated key is a PEM file, which is awkward to carry through an
    // environment variable. A path keeps it out of `.env` and lets Docker mount
    // it read-only; the secret variable remains the fallback.
    let secret = match cfg.queen_binance_private_key_path.as_deref() {
        Some(path) => std::fs::read_to_string(path)
            .map_err(|err| anyhow!("reading QUEEN_BINANCE_PRIVATE_KEY_PATH {path}: {err}"))?,
        None => cfg.queen_binance_api_secret.clone().ok_or_else(|| {
            anyhow!("missing QUEEN_BINANCE_API_SECRET (or QUEEN_BINANCE_PRIVATE_KEY_PATH)")
        })?,
    };
    let signer = RequestSigner::from_type(cfg.binance_api_key_type, &secret)
        .map_err(|err| anyhow!("binance API key: {err}"))?;
    tracing::debug!(kind = signer.kind(), "binance request signer ready");
    let base = cfg
        .binance_demo_api_base
        .clone()
        .unwrap_or_else(|| "https://fapi.binance.com".into());
    Ok(Box::new(BinanceExecutor::with_limiter(
        base,
        key,
        signer,
        cfg.margin_mode.clone(),
        limiter,
        lot_sizes,
    )))
}
