//! Backtest runner for the written EMA(10/30) 1m/5m crossover strategy.
//!
//! Fetches 1m klines for the chosen symbols, caches them, runs
//! [`autobees::strategy::run`] and prints the numbers the specification
//! claims so they can be read against real data.
//!
//! ```text
//! cargo run --release --bin strategy -- --days 90 --cash 10000
//! ```

use std::error::Error;
use std::path::{Path, PathBuf};
use std::time::Duration;

use autobees::exchange::binance::parse::parse_klines;
use autobees::exchange::types::Candle;
use autobees::strategy::{BeMode, ExitReason, Params, SameBar, Side, StopTf, run};
use chrono::{DateTime, Utc};

const BASE: &str = "https://fapi.binance.com";

fn arg(args: &[String], name: &str) -> Option<String> {
    args.iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i + 1))
        .cloned()
}

fn flag(args: &[String], name: &str) -> bool {
    args.iter().any(|a| a == name)
}

fn fmt_ts(ms: i64) -> String {
    DateTime::<Utc>::from_timestamp_millis(ms).map_or_else(
        || ms.to_string(),
        |dt| dt.format("%Y-%m-%d %H:%M").to_string(),
    )
}

async fn fetch_1m(
    client: &reqwest::Client,
    symbol: &str,
    start_ms: i64,
    end_ms: i64,
) -> Result<Vec<Candle>, Box<dyn Error>> {
    let mut out: Vec<Candle> = Vec::new();
    let mut cursor = start_ms;
    while cursor < end_ms {
        let url = format!(
            "{BASE}/fapi/v1/klines?symbol={symbol}&interval=1m&startTime={cursor}&endTime={end_ms}&limit=1500"
        );
        let rows: serde_json::Value = client
            .get(&url)
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        let batch = parse_klines(&rows)?;
        if batch.is_empty() {
            break;
        }
        let last = batch.last().map_or(cursor, |c| c.open_time);
        out.extend(batch);
        if last <= cursor {
            break;
        }
        cursor = last + 60_000;
        tokio::time::sleep(Duration::from_millis(120)).await;
    }
    out.retain(|c| c.open_time < end_ms);
    Ok(out)
}

fn load_cache(path: &Path) -> Option<Vec<Candle>> {
    let text = std::fs::read_to_string(path).ok()?;
    let mut out = Vec::new();
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        out.push(serde_json::from_str::<Candle>(line).ok()?);
    }
    (!out.is_empty()).then_some(out)
}

fn save_cache(path: &Path, bars: &[Candle]) -> Result<(), Box<dyn Error>> {
    let mut text = String::with_capacity(bars.len() * 160);
    for bar in bars {
        text.push_str(&serde_json::to_string(bar)?);
        text.push('\n');
    }
    std::fs::write(path, text)?;
    Ok(())
}

fn parse_day(raw: &str) -> Result<i64, Box<dyn Error>> {
    let date = chrono::NaiveDate::parse_from_str(raw, "%Y-%m-%d")?;
    Ok(date
        .and_hms_opt(0, 0, 0)
        .unwrap()
        .and_utc()
        .timestamp_millis())
}

/// Research-tuned parameters for the autonomous strategy loop (program.md).
///
/// The specification defaults in `autobees::strategy::Params` stay untouched
/// so the unit tests keep testing the written spec; `backtest.sh` runs this
/// binary, so the configuration under research lives here. Explicit CLI flags
/// still override these values.
fn research_params() -> Params {
    Params { risk_frac: 0.012599575, stop_atr: 2.606, ema_fast: 7, ema_slow: 19, atr_period: 2, be_lock_pct: 0.013587, be_trigger_atr: 0.331353, rr: 0.3, vol_ratio_min: 0.8658, margin_frac_max: 0.7043, leverage: 1.5, side_filter: Some(Side::Short), stop_tf: StopTf::Auto, ..Params::default() }
}

#[allow(clippy::too_many_lines)]
#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();

    let days: i64 = arg(&args, "--days")
        .and_then(|v| v.parse().ok())
        .unwrap_or(90);
    let now_ms = Utc::now().timestamp_millis();
    let end_ms = arg(&args, "--to").map_or_else(
        || {
            // The last completed day, so both symbols share one window.
            (now_ms / 86_400_000) * 86_400_000
        },
        |v| parse_day(&v).unwrap_or(now_ms),
    );
    let start_ms = arg(&args, "--from").map_or_else(
        || end_ms - days * 86_400_000,
        |v| parse_day(&v).unwrap_or(end_ms - days * 86_400_000),
    );
    let symbols: Vec<String> = arg(&args, "--symbols")
        .unwrap_or_else(|| "BTCUSDT,ETHUSDT".into())
        .split(',')
        .map(|s| s.trim().to_uppercase())
        .filter(|s| !s.is_empty())
        .collect();

    let mut params = research_params();
    if let Some(v) = arg(&args, "--cash").and_then(|v| v.parse().ok()) {
        params.start_capital = v;
    }
    if let Some(v) = arg(&args, "--risk").and_then(|v| v.parse().ok()) {
        params.risk_frac = v;
    }
    if let Some(v) = arg(&args, "--leverage").and_then(|v| v.parse().ok()) {
        params.leverage = v;
    }
    if let Some(v) = arg(&args, "--rr").and_then(|v| v.parse().ok()) {
        params.rr = v;
    }
    if let Some(v) = arg(&args, "--be-trigger-atr").and_then(|v| v.parse().ok()) {
        params.be_trigger_atr = v;
    }
    if let Some(v) = arg(&args, "--vol-filter").and_then(|v| v.parse().ok()) {
        params.vol_ratio_min = v;
    }
    if let Some(v) = arg(&args, "--be-lock").and_then(|v| v.parse().ok()) {
        params.be_lock_pct = v;
    }
    if let Some(v) = arg(&args, "--funding-bps").and_then(|v| v.parse().ok()) {
        params.funding_bps_8h = v;
    }
    if let Some(v) = arg(&args, "--slippage-bps").and_then(|v| v.parse().ok()) {
        params.slippage_bps = v;
    }
    if arg(&args, "--same-bar").as_deref() == Some("close") {
        params.same_bar = SameBar::CloseOnly;
    }
    match arg(&args, "--stop-tf").as_deref() {
        Some("5m") => params.stop_tf = StopTf::FiveMinute,
        Some("auto") => params.stop_tf = StopTf::Auto,
        _ => {}
    }
    // Only override the research default when the flag is actually passed,
    // so research_params() can set a side filter for the fixed evaluator.
    match arg(&args, "--side").as_deref() {
        Some("long") => params.side_filter = Some(Side::Long),
        Some("short") => params.side_filter = Some(Side::Short),
        _ => {}
    }
    if arg(&args, "--be-mode").as_deref() == Some("guard") {
        params.be_mode = BeMode::Protective;
    }

    let cache_dir =
        PathBuf::from(arg(&args, "--cache-dir").unwrap_or_else(|| "data/research/strategy".into()));
    std::fs::create_dir_all(&cache_dir)?;
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(30))
        .build()?;

    let mut series: Vec<(String, Vec<Candle>)> = Vec::new();
    for symbol in &symbols {
        let cache = cache_dir.join(format!("{symbol}-1m-{start_ms}-{end_ms}.jsonl"));
        #[allow(clippy::single_match_else)]
        let bars = match load_cache(&cache) {
            Some(bars) => {
                eprintln!("{symbol}: {} bars from cache", bars.len());
                bars
            }
            None => {
                eprintln!("{symbol}: fetching 1m klines {start_ms}..{end_ms}");
                let bars = fetch_1m(&client, symbol, start_ms, end_ms).await?;
                save_cache(&cache, &bars)?;
                #[allow(clippy::cast_precision_loss)]
                let days = bars.len() as f64 / 1440.0;
                eprintln!("{symbol}: {} bars ({:.1} days)", bars.len(), days);
                bars
            }
        };
        series.push((symbol.clone(), bars));
    }

    // Align both series to the shared minute window so one bar per symbol per
    // timestamp.
    let first = series
        .iter()
        .filter_map(|(_, b)| b.first().map(|c| c.open_time))
        .max();
    let last = series
        .iter()
        .filter_map(|(_, b)| b.last().map(|c| c.open_time))
        .min();
    if let (Some(first), Some(last)) = (first, last) {
        for (_, bars) in &mut series {
            bars.retain(|c| c.open_time >= first && c.open_time <= last);
        }
    }

    let report = run(&series, &params);
    let n = report.trades.len();
    let wins = report.trades.iter().filter(|t| t.pnl > 0.0).count();
    let stops = report
        .trades
        .iter()
        .filter(|t| t.reason == ExitReason::Stop)
        .count();
    let targets = report
        .trades
        .iter()
        .filter(|t| t.reason == ExitReason::TakeProfit)
        .count();
    let reverses = report
        .trades
        .iter()
        .filter(|t| t.reason == ExitReason::Reverse)
        .count();
    let ends = report
        .trades
        .iter()
        .filter(|t| t.reason == ExitReason::EndOfData)
        .count();
    let armed = report.trades.iter().filter(|t| t.breakeven_armed).count();

    println!(
        "window:          {} .. {} ({} days)",
        fmt_ts(start_ms),
        fmt_ts(end_ms),
        days
    );
    println!("symbols:         {}", symbols.join(", "));
    println!(
        "same-bar:        {:?}  (in-progress 5m bar / completed-bar close only)",
        params.same_bar
    );
    println!(
        "breakeven:       {:?}  trigger {:.2}xATR, lock {:.1}%",
        params.be_mode,
        params.be_trigger_atr,
        params.be_lock_pct * 100.0
    );
    println!("volume filter:   {:.2}x (0 = off)", params.vol_ratio_min);
    println!(
        "stop basis:      {} ATR, side {:?}",
        params.stop_tf.label(),
        params.side_filter
    );
    println!("start equity:    {:.2}", params.start_capital);
    println!("end equity:      {:.2}", report.final_equity);
    println!("net pnl:         {:.2}", report.net_pnl);
    println!(
        "return:          {:.2}%",
        report.net_pnl / params.start_capital * 100.0
    );
    println!("sharpe:          {:.2}", report.sharpe);
    println!("max drawdown:    {:.2}%", report.max_drawdown_pct);
    println!("profit factor:   {:.2}", report.profit_factor);
    println!("signals:         {}", report.signals);
    println!(
        "rejected:        {} (margin > {:.0}% of capital)",
        report.rejected_margin,
        params.margin_frac_max * 100.0
    );
    println!(
        "trades:          {n} ({wins} wins, {:.0}%)",
        report.win_rate * 100.0
    );
    println!("avg trade:       {:.2}", report.avg_trade);
    println!("exits:           {stops} stop, {targets} target, {reverses} reverse, {ends} end");
    println!("breakeven armed: {armed} of {n}");
    println!();

    for trade in &report.trades {
        println!(
            "{} {} {} -> {} | entry {:.2} exit {:.2} qty {:.3} | {:.2} ({:+.2}R) {}",
            trade.symbol,
            trade.side.label(),
            fmt_ts(trade.entry_ts),
            fmt_ts(trade.exit_ts),
            trade.entry,
            trade.exit,
            trade.qty,
            trade.pnl,
            trade.r,
            trade.reason.label(),
        );
    }

    if let Some(path) = arg(&args, "--json") {
        let payload = serde_json::json!({
            "window": { "start_ms": start_ms, "end_ms": end_ms, "days": days },
            "symbols": symbols,
            "params": {
                "start_capital": params.start_capital,
                "risk_frac": params.risk_frac,
                "leverage": params.leverage,
                "margin_frac_max": params.margin_frac_max,
                "stop_atr": params.stop_atr,
                "rr": params.rr,
                "be_trigger_atr": params.be_trigger_atr,
                "be_lock_pct": params.be_lock_pct,
                "taker_bps": params.taker_bps,
                "slippage_bps": params.slippage_bps,
                "funding_bps_8h": params.funding_bps_8h,
                "same_bar": format!("{:?}", params.same_bar),
                "be_mode": format!("{:?}", params.be_mode),
                "be_trigger_atr": params.be_trigger_atr,
                "vol_ratio_min": params.vol_ratio_min,
            },
            "result": {
                "final_equity": report.final_equity,
                "net_pnl": report.net_pnl,
                "sharpe": report.sharpe,
                "max_drawdown_pct": report.max_drawdown_pct,
                "profit_factor": report.profit_factor,
                "signals": report.signals,
                "rejected_margin": report.rejected_margin,
                "trades": n,
                "wins": wins,
                "win_rate": report.win_rate,
                "avg_trade": report.avg_trade,
            },
            "daily_equity": report.daily_equity.iter().map(|(day, eq)| serde_json::json!({"day": day, "equity": eq})).collect::<Vec<_>>(),
            "trade_log": report.trades.iter().map(|t| serde_json::json!({
                "symbol": t.symbol,
                "side": t.side.label(),
                "entry_ts": t.entry_ts,
                "exit_ts": t.exit_ts,
                "entry": t.entry,
                "exit": t.exit,
                "qty": t.qty,
                "reason": t.reason.label(),
                "pnl": t.pnl,
                "r": t.r,
                "breakeven_armed": t.breakeven_armed,
            })).collect::<Vec<_>>(),
        });
        std::fs::write(&path, serde_json::to_string_pretty(&payload)?)?;
        eprintln!("wrote {path}");
    }

    if flag(&args, "--quiet") {
        // Nothing extra.
    }
    Ok(())
}
