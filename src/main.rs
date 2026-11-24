#![allow(clippy::too_many_lines)]

use std::path::Path;
use std::sync::Arc;

use anyhow::{Result, anyhow};
use autobees::agent::memory::Memory;
use autobees::agent::runtime;
use autobees::agent::validate::VenueView;
use autobees::alerts;
use autobees::archive::{Archive, utc_stamp};
use autobees::config::Config;
use autobees::events::EventBus;
use autobees::exchange::binance::{BinanceMarket, BinanceVenue};
use autobees::exchange::rate_limit::RateLimiter;
use autobees::exchange::types::MarketApi;
use autobees::exec::build_executor;
use autobees::server::{AppState, Control, PlaybookControl, router};
use autobees::snapshot::Snapshot;
use std::sync::atomic::Ordering;
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let _log_guard = init_tracing();

    let cfg = Config::from_env()?;
    tracing::debug!(
        mode = %cfg.mode,
        exchange = %cfg.exchange,
        dry_run = cfg.dry_run,
        agent_enabled = cfg.agent_enabled,
        perception_provider = %cfg.agent_provider,
        deep_provider = %cfg.agent_deep_provider,
        deep_model = %cfg.agent_deep_model,
        review_min = cfg.agent_review_min,
        tick_secs = cfg.agent_tick_secs,
        archive_enabled = cfg.archive_enabled,
        news_enabled = cfg.news_rss_enabled,
        watchlist = ?cfg.agent_watchlist,
        "configuration loaded"
    );
    alerts::init(
        cfg.alert_webhook_url.as_deref(),
        cfg.alert_telegram_token.as_deref(),
        cfg.alert_telegram_chat_id.as_deref(),
    );
    if !cfg.agent_enabled {
        tracing::info!("{}", runtime::boot_line());
        // The kill switch used to exit the process. With `restart: always`
        // that is a crash loop, and it takes the dashboard down with it. Idle
        // instead, with the board up and saying why.
        return serve_disabled(&cfg).await;
    }

    let db_path = std::env::var("AUTOBEES_DB").unwrap_or_else(|_| "data/autobees.sqlite".into());
    if let Some(parent) = Path::new(&db_path).parent() {
        std::fs::create_dir_all(parent).ok();
    }
    let memory = Arc::new(
        Memory::open_with_mode(Path::new(&db_path), &cfg.mode)?
            .with_paper_weight(cfg.agent_paper_weight),
    );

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
    // One bucket for the whole engine: the market client and the executor
    // share the account's rate limit, so a second bucket would double it.
    let limiter = Arc::new(RateLimiter::new(cfg.binance_rps, cfg.binance_rps * 2.0));
    let market = Arc::new(BinanceMarket::with_limiter(base, limiter.clone()));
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
    tracing::debug!(instruments = instruments.len(), "venue instruments loaded");
    // The venue's step sizes, so the paper path rounds a quantity the way the
    // live venue does. A paper fill at a quantity the venue would reject
    // would make paper predict live wrongly.
    let lot_sizes: std::collections::HashMap<String, rust_decimal::Decimal> = instruments
        .iter()
        .map(|i| (i.symbol.clone(), i.lot_size))
        .collect();

    let exec = build_executor(&cfg, Some(market_dyn.clone()), lot_sizes, limiter)?;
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
    tracing::debug!(
        watchlist = ?watchlist,
        count = watchlist.len(),
        "watchlist resolved"
    );

    let runtime = runtime::init(
        &cfg,
        memory,
        exec,
        Some(market_dyn),
        Some(venue_dyn),
        archive.clone(),
        watchlist,
    )
    .ok_or_else(|| anyhow!("agent not initialised"))?;

    let start_cash = cfg.start_cash;
    let ledger = runtime::load_boot_ledger(&runtime.queen.memory, &cfg.mode, start_cash);
    *runtime.queen.ledger.write().await = ledger;

    // Live boots from the venue, not from a local snapshot: the account is
    // the only thing that knows what is actually held, and a book that starts
    // empty would let the engine open a second position on a coin it already
    // holds and leave the guard blind to every existing stop.
    let mut start_equity = start_cash;
    if cfg.mode == "live" {
        match runtime::verify_live_account(&runtime.queen, runtime::BOOT_VERIFY_WINDOW).await {
            runtime::BootOutcome::Ready(wallet) => {
                if wallet > rust_decimal::Decimal::ZERO {
                    start_equity = wallet;
                }
                tracing::info!("live account reconciled: wallet {start_equity}");
            }
            runtime::BootOutcome::Refused(reason) => {
                // The venue answered. Waiting cannot change an account's mode.
                tracing::error!("live account refuses trading: {reason}");
                runtime.queen.paused.store(true, Ordering::Relaxed);
                alerts::send(format!("autobees: live account refuses trading: {reason}"));
            }
            runtime::BootOutcome::Unverified(reason) => {
                // The venue never answered, so nothing is known about the
                // account. Do not report a verdict the evidence does not
                // support, and do not stop the run: new risk stays blocked by
                // the reconciler until a verified read lands, and the first
                // one to land is what sets the baseline.
                tracing::warn!(
                    "live boot could not verify the account: {reason}; new risk stays blocked"
                );
                alerts::send(format!(
                    "autobees: live boot could not verify the account ({reason}); new risk stays blocked until the venue answers"
                ));
            }
        }
    }

    {
        let mut snap = runtime.queen.snapshot.write().await;
        snap.start_equity = start_equity;
        snap.started_at = runtime.queen.started_at;
        snap.mode.clone_from(&cfg.mode);
        snap.dry_run = cfg.dry_run;
        snap.demo = cfg.binance_demo_api_base.is_some();
        snap.provider.clone_from(&cfg.agent_deep_provider);
        snap.model.clone_from(&cfg.agent_deep_model);
        snap.reasoning_effort = cfg
            .reasoning_effort
            .wire_value()
            .unwrap_or_default()
            .to_string();
        snap.perception_provider.clone_from(&cfg.agent_provider);
        snap.review_min = cfg.agent_review_min;
        snap.watchlist.clone_from(&runtime.queen.cfg.watchlist);
        snap.max_positions = cfg.agent_max_positions;
        snap.trigger.clone_from(&cfg.agent_trigger_candle);
        snap.fee_bps = cfg.sim_fee_bps;
        snap.spend_cap = cfg.agent_daily_usd_cap;
    }
    runtime.queen.refresh_snapshot().await;

    alerts::send(format!(
        "autobees up: mode={} equity={} positions={} coins={}",
        cfg.mode,
        start_equity,
        runtime.queen.ledger.read().await.positions.len(),
        runtime.queen.cfg.watchlist.len()
    ));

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
        control: Some(Control {
            paused: runtime.queen.paused.clone(),
            flatten: runtime.queen.flatten.clone(),
        }),
        playbooks: Some(PlaybookControl {
            memory: runtime.queen.memory.clone(),
            export_dir: runtime.queen.cfg.playbook_export_dir.clone(),
            shadow: Some(runtime.queen.shadow.clone()),
        }),
        token: cfg.control_token.clone(),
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
    // A panic in one cycle restart the cycle, not the process: `restart: always`
    // would otherwise rebuild the engine (and re-adopt the venue book) for a
    // bug that lives in one model call. `supervise` logs the panic and backs
    // off; the guard inside `run` is aborted with the cycle it belonged to.
    let cycle_queen = queen.clone();
    let cycle_shutdown = loop_shutdown.clone();
    let mut loop_task = tokio::spawn(autobees::supervise::supervise(
        loop_shutdown.clone(),
        move || {
            let queen = cycle_queen.clone();
            let token = cycle_shutdown.clone();
            async move { queen.run(token).await }
        },
    ));

    // Polling a finished `JoinHandle` a second time panics ("JoinHandle
    // polled after completion"), which is how a swallowed cycle panic used to
    // become a process abort. Track completion so the handle is awaited once.
    let mut loop_finished = false;
    tokio::select! {
        () = shutdown_signal() => {
            tracing::info!("shutdown signal received");
        }
        result = &mut loop_task => {
            loop_finished = true;
            match result {
                Ok(()) => tracing::warn!("the loop supervisor returned by itself"),
                Err(err) if err.is_panic() => {
                    tracing::error!("the loop supervisor panicked: {err}");
                }
                Err(err) => tracing::error!("the loop supervisor failed: {err}"),
            }
        }
        _ = &mut server => {}
    }

    // Beebots-style graceful stop: cancel the loop, let it return, stop the
    // server, checkpoint the WAL, then let the connection drop so SQLite can
    // remove -wal/-shm.
    shutdown.cancel();
    if !loop_finished {
        let _ = loop_task.await;
    }
    server.abort();
    if let Err(err) = runtime.queen.memory.checkpoint() {
        tracing::warn!("wal checkpoint failed: {err}");
    }
    tracing::info!("shutting down");
    Ok(())
}

/// The kill switch, done as an idle instead of an exit.
///
/// `restart: always` turns a clean exit into a restart loop, and a crash loop
/// is indistinguishable from a broken deploy. The board stays up and says the
/// agent is off; nothing trades and no venue call is made.
async fn serve_disabled(cfg: &Config) -> Result<()> {
    let snapshot = std::sync::Arc::new(tokio::sync::RwLock::new(Snapshot {
        agent_enabled: false,
        mode: "disabled".into(),
        dry_run: cfg.dry_run,
        started_at: chrono::Utc::now().timestamp(),
        ..Snapshot::default()
    }));
    let state = AppState {
        snapshot,
        bus: EventBus::default(),
        control: None,
        playbooks: None,
        token: cfg.control_token.clone(),
    };
    let port = std::env::var("PORT")
        .ok()
        .and_then(|p| p.parse::<u16>().ok())
        .unwrap_or(3000);
    let listener = TcpListener::bind(("0.0.0.0", port)).await?;
    tracing::info!("autobees listening on :{port} (agent disabled)");
    axum::serve(listener, router(state))
        .with_graceful_shutdown(shutdown_signal())
        .await?;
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
///
/// The brain is the one exception worth knowing about: every prompt,
/// response, tool call, worker memo and judge answer is logged at `debug`
/// under `autobees::brain`, so it can be turned on by itself with
/// `RUST_LOG=info,autobees::brain=debug`.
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
