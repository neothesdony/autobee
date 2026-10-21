#![allow(clippy::too_many_lines)]

use std::path::Path;
use std::sync::Arc;

use anyhow::anyhow;
use autobees::agent::memory::Memory;
use autobees::agent::runtime;
use autobees::agent::validate::VenueView;
use autobees::archive::{Archive, utc_stamp};
use autobees::config::Config;
use autobees::exchange::binance::{BinanceMarket, BinanceVenue};
use autobees::exchange::types::MarketApi;
use autobees::exec::build_executor;
use autobees::server::{AppState, router};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let _log_guard = init_tracing();

    let cfg = Config::from_env()?;
    if !cfg.agent_enabled {
        tracing::info!("{}", runtime::boot_line());
        return Ok(());
    }

    let db_path = std::env::var("AUTOBEES_DB").unwrap_or_else(|_| "data/autobees.sqlite".into());
    if let Some(parent) = Path::new(&db_path).parent() {
        std::fs::create_dir_all(parent).ok();
    }
    let memory = Arc::new(Memory::open(Path::new(&db_path))?);

    let data_dir = std::env::var("AUTOBEES_DATA_DIR").unwrap_or_else(|_| "data".into());
    let archive = if cfg.archive_enabled {
        let archive = Arc::new(Archive::new(
            &data_dir,
            &cfg.mode,
            cfg.archive_retention_days,
        ));
        archive.prune();
        Some(archive)
    } else {
        None
    };
    let base = cfg
        .binance_demo_api_base
        .clone()
        .unwrap_or_else(|| "https://fapi.binance.com".into());
    let market = Arc::new(BinanceMarket::new(base));
    let market_dyn: Arc<dyn MarketApi> = market.clone();

    let instruments = match market.fetch_instruments().await {
        Ok(instruments) => instruments,
        Err(err) => {
            tracing::warn!(
                "exchangeInfo unavailable ({err}); venue rules will reject until it returns"
            );
            Vec::new()
        }
    };
    // The venue's step sizes, so the paper path rounds a quantity the way the
    // live venue does. A paper fill at a quantity the venue would reject
    // would make paper predict live wrongly.
    let lot_sizes: std::collections::HashMap<String, rust_decimal::Decimal> = instruments
        .iter()
        .map(|i| (i.symbol.clone(), i.lot_size))
        .collect();

    let exec = build_executor(&cfg, Some(market_dyn.clone()), lot_sizes)?;
    let exec: Arc<dyn autobees::exchange::types::Executor> = exec.into();
    // leverageBracket is a signed endpoint. Paper has no keys, so it falls
    // back to the venue default in `BinanceVenue`.
    let brackets = market.fetch_brackets().await.unwrap_or_default();
    if let Some(archive) = &archive {
        archive.append_market(
            "instruments",
            &serde_json::json!({"instruments": &instruments}),
        );
    }
    let watchlist = if cfg.agent_watchlist_auto && cfg.agent_watchlist_max > 0 {
        match market.fetch_quote_volumes().await {
            Ok(volumes) => {
                let picked =
                    runtime::top_by_volume(&instruments, &volumes, cfg.agent_watchlist_max);
                if picked.is_empty() {
                    tracing::warn!("watchlist auto-fill found no volumes; using AGENT_WATCHLIST");
                    cfg.watchlist()
                } else {
                    tracing::info!(?picked, "watchlist auto-filled from 24h volume");
                    picked
                }
            }
            Err(err) => {
                tracing::warn!("quote volumes unavailable ({err}); using AGENT_WATCHLIST");
                cfg.watchlist()
            }
        }
    } else {
        cfg.watchlist()
    };

    let venue = Arc::new(BinanceVenue::new(instruments, brackets));
    let venue_dyn: Arc<dyn VenueView> = venue;

    let runtime = runtime::init(
        &cfg,
        memory,
        exec,
        Some(market_dyn),
        Some(venue_dyn),
        archive.clone(),
        watchlist.clone(),
    )
    .ok_or_else(|| anyhow!("agent not initialised"))?;

    let start_cash = cfg.start_cash;
    let ledger = runtime::load_boot_ledger(&runtime.queen.memory, &cfg.mode, start_cash);
    *runtime.queen.ledger.write().await = ledger;
    {
        let mut snap = runtime.queen.snapshot.write().await;
        snap.start_equity = start_cash;
        snap.started_at = runtime.queen.started_at;
        snap.mode.clone_from(&cfg.mode);
        snap.dry_run = cfg.dry_run;
        snap.provider.clone_from(&cfg.agent_deep_provider);
        snap.model.clone_from(&cfg.agent_deep_model);
        snap.reasoning_effort = cfg
            .reasoning_effort
            .wire_value()
            .unwrap_or_default()
            .to_string();
        snap.perception_provider.clone_from(&cfg.agent_provider);
        snap.review_min = cfg.agent_review_min;
        snap.watchlist = watchlist;
        snap.max_positions = cfg.agent_max_positions;
        snap.trigger.clone_from(&cfg.agent_trigger_candle);
        snap.fee_bps = cfg.sim_fee_bps;
        snap.spend_cap = cfg.agent_daily_usd_cap;
    }
    runtime.queen.refresh_snapshot().await;

    if let Some(archive) = &archive {
        archive.write_json(
            &format!("runs/{}.json", utc_stamp()),
            &serde_json::json!({
                "ts": chrono::Utc::now().to_rfc3339(),
                "mode": cfg.mode,
                "exchange": cfg.exchange,
                "agent_provider": cfg.agent_provider,
                "deep_provider": cfg.agent_deep_provider,
                "deep_model": cfg.agent_deep_model,
                "deep_temperature": cfg.agent_deep_temperature,
                "reasoning_effort": cfg.reasoning_effort.wire_value(),
                "max_positions": cfg.agent_max_positions,
                "max_steps": cfg.agent_max_steps,
                "start_cash": start_cash.to_string(),
            }),
        );
    }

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
    let mut server = tokio::spawn(async move { axum::serve(listener, router(state)).await });
    let mut loop_task = tokio::spawn(queen.run(loop_shutdown));

    tokio::select! {
        () = shutdown_signal() => {
            tracing::info!("shutdown signal received");
        }
        _ = &mut loop_task => {}
        _ = &mut server => {}
    }

    // Beebots-style graceful stop: cancel the loop, let it return, stop the
    // server, checkpoint the WAL, then let the connection drop so SQLite can
    // remove -wal/-shm.
    shutdown.cancel();
    let _ = loop_task.await;
    server.abort();
    if let Err(err) = runtime.queen.memory.checkpoint() {
        tracing::warn!("wal checkpoint failed: {err}");
    }
    tracing::info!("shutting down");
    Ok(())
}

/// Ctrl-C or Docker's SIGTERM.
async fn shutdown_signal() {
    #[cfg(unix)]
    {
        let mut sigterm = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .expect("install SIGTERM handler");
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = sigterm.recv() => {}
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}

/// Log to stdout (Docker captures it) and to a rolling file under
/// `AUTOBEES_LOG_DIR` (default `data/logs`). A failed log directory must not
/// stop the engine: fall back to stdout only.
fn init_tracing() -> Option<tracing_appender::non_blocking::WorkerGuard> {
    use tracing_subscriber::prelude::*;
    use tracing_subscriber::util::SubscriberInitExt;

    let filter = log_filter();
    let stdout_layer = tracing_subscriber::fmt::layer().with_writer(std::io::stdout);

    let log_dir = std::env::var("AUTOBEES_LOG_DIR").unwrap_or_else(|_| "data/logs".into());
    if std::fs::create_dir_all(&log_dir).is_ok() {
        let file = tracing_appender::rolling::daily(&log_dir, "autobees.log");
        let (non_blocking, guard) = tracing_appender::non_blocking(file);
        let file_layer = tracing_subscriber::fmt::layer()
            .with_writer(non_blocking)
            .with_ansi(false);
        tracing_subscriber::registry()
            .with(filter)
            .with(stdout_layer)
            .with(file_layer)
            .init();
        Some(guard)
    } else {
        tracing_subscriber::registry()
            .with(filter)
            .with(stdout_layer)
            .init();
        None
    }
}

/// The engine's log filter.
///
/// `RUST_LOG=debug` used to turn on the HTTP stack's per-frame tracing, which
/// produced 130,000 lines and 21MB a day and buried the 285 lines that
/// actually mattered. The transport libraries are floored at `warn` so a
/// debug run stays readable; everything the engine emits is still at `debug`.
fn log_filter() -> tracing_subscriber::EnvFilter {
    use tracing_subscriber::EnvFilter;

    let requested = std::env::var("RUST_LOG").unwrap_or_else(|_| "info".to_string());
    let filter = EnvFilter::try_new(&requested).unwrap_or_else(|_| EnvFilter::new("info"));
    // A floor, not a cap: an explicit `hyper=trace` in RUST_LOG still wins.
    filter
        .add_directive("hyper=warn".parse().expect("static directive"))
        .add_directive("h2=warn".parse().expect("static directive"))
        .add_directive("reqwest=warn".parse().expect("static directive"))
        .add_directive("rustls=warn".parse().expect("static directive"))
}
