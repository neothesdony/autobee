use std::path::Path;
use std::sync::Arc;

use anyhow::anyhow;
use autobees::agent::memory::Memory;
use autobees::agent::runtime;
use autobees::agent::validate::VenueView;
use autobees::config::Config;
use autobees::exchange::binance::{BinanceMarket, BinanceVenue};
use autobees::exchange::types::MarketApi;
use autobees::exec::build_executor;
use autobees::server::{AppState, router};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    let cfg = Config::from_env()?;
    if !cfg.agent_enabled {
        tracing::info!("{}", runtime::boot_line());
        return Ok(());
    }

    let db_path = std::env::var("AUTOBEES_DB").unwrap_or_else(|_| "autobees.db".into());
    let memory = Arc::new(Memory::open(Path::new(&db_path))?);
    let exec = build_executor(&cfg)?;
    let exec: Arc<dyn autobees::exchange::types::Executor> = exec.into();

    let base = cfg
        .binance_demo_api_base
        .clone()
        .unwrap_or_else(|| "https://fapi.binance.com".into());
    let market = Arc::new(BinanceMarket::new(base));
    let instruments = match market.fetch_instruments().await {
        Ok(instruments) => instruments,
        Err(err) => {
            tracing::warn!(
                "exchangeInfo unavailable ({err}); venue rules will reject until it returns"
            );
            Vec::new()
        }
    };
    // leverageBracket is a signed endpoint. Paper has no keys, so it falls
    // back to the venue default in `BinanceVenue`.
    let brackets = market.fetch_brackets().await.unwrap_or_default();
    let venue = Arc::new(BinanceVenue::new(instruments, brackets));
    let market_dyn: Arc<dyn MarketApi> = market;
    let venue_dyn: Arc<dyn VenueView> = venue;

    let runtime = runtime::init(&cfg, memory, exec, Some(market_dyn), Some(venue_dyn))
        .ok_or_else(|| anyhow!("agent not initialised"))?;

    let start_cash = std::env::var("AUTOBEES_START_CASH")
        .ok()
        .and_then(|v| v.parse::<rust_decimal::Decimal>().ok())
        .unwrap_or_else(|| rust_decimal::Decimal::from(10_000));
    runtime.queen.ledger.write().await.cash = start_cash;
    runtime.queen.refresh_snapshot().await;

    let state = AppState {
        snapshot: runtime.queen.snapshot.clone(),
        bus: runtime.queen.bus.clone(),
    };
    let port = std::env::var("PORT")
        .ok()
        .and_then(|p| p.parse::<u16>().ok())
        .unwrap_or(3000);

    let listener = TcpListener::bind(("0.0.0.0", port)).await?;
    tracing::info!("autobees listening on :{port}");

    let shutdown = CancellationToken::new();
    let queen = runtime.queen.clone();
    let loop_shutdown = shutdown.clone();

    tokio::select! {
        result = axum::serve(listener, router(state)) => {
            result?;
        }
        () = queen.run(loop_shutdown) => {}
        _ = tokio::signal::ctrl_c() => {
            shutdown.cancel();
        }
    }

    Ok(())
}
