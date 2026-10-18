use std::path::Path;
use std::sync::Arc;

use anyhow::anyhow;
use autobees::agent::memory::Memory;
use autobees::agent::runtime;
use autobees::config::Config;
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
    let runtime =
        runtime::init(&cfg, memory, exec).ok_or_else(|| anyhow!("agent not initialised"))?;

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
