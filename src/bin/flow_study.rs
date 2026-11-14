//! Offline hit-rate study for the taker-flow channel.
//!
//! The flow channel may only vote when `sign(taker_flow)` predicts the next
//! four completed hours better than chance. This binary measures that on real
//! klines and prints the numbers; it never trades and never writes state.
//!
//! Gate: `n >= 200` and hit rate `>= 0.55`.

use std::error::Error;

use autobees::agent::flow::taker_flow;
use autobees::exchange::binance::BinanceMarket;
use autobees::exchange::types::MarketApi;
use rust_decimal::prelude::ToPrimitive;

const DAYS: usize = 30;
const FORWARD_BARS: usize = 4;
const MIN_SAMPLES: usize = 200;
const MIN_HIT_RATE: f64 = 0.55;

fn count(n: usize) -> f64 {
    // A sample count beyond f64's exact integer range would mean billions of
    // years of klines; saturating is honest and unreachable here.
    f64::from(u32::try_from(n).unwrap_or(u32::MAX))
}

fn rate(part: usize, whole: usize) -> f64 {
    if whole == 0 {
        0.0
    } else {
        count(part) / count(whole)
    }
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let market = BinanceMarket::new("https://fapi.binance.com");
    let mut volumes: Vec<(String, f64)> = market
        .quote_volumes()
        .await?
        .into_iter()
        .filter_map(|(symbol, quote)| quote.to_f64().map(|q| (symbol, q)))
        .filter(|(symbol, _)| symbol.ends_with("USDT"))
        .collect();
    volumes.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    volumes.truncate(10);

    let mut hits = 0usize;
    let mut scored = 0usize;
    let mut up_n = 0usize;
    let mut up_sum = 0.0f64;
    let mut down_n = 0usize;
    let mut down_sum = 0.0f64;

    for (symbol, _) in &volumes {
        let candles = market.candles(symbol, "1h", DAYS * 24).await?;
        let now = candles.last().map_or(0, |c| c.open_time + 3_600_000);
        for i in 0..candles.len() {
            if i + FORWARD_BARS >= candles.len() {
                break;
            }
            let Some(flow) = taker_flow(&candles[..=i], now) else {
                continue;
            };
            let entry = candles[i].close;
            let exit = candles[i + FORWARD_BARS].close;
            let (Some(entry), Some(exit)) = (entry.to_f64(), exit.to_f64()) else {
                continue;
            };
            if entry <= 0.0 {
                continue;
            }
            let forward = (exit - entry) / entry;
            let flow_sign = flow.signum();
            if flow_sign == 0.0 || forward == 0.0 {
                continue;
            }
            scored += 1;
            if (flow_sign - forward.signum()).abs() < 0.5 {
                hits += 1;
            }
            if flow_sign > 0.0 {
                up_n += 1;
                up_sum += forward;
            } else {
                down_n += 1;
                down_sum += forward;
            }
        }
    }

    let hit_rate = if scored == 0 { 0.0 } else { rate(hits, scored) };
    println!("symbols: {}", volumes.len());
    println!("n: {scored}");
    println!("hit rate: {hit_rate:.4}");
    println!(
        "mean forward 4h return, flow > 0: {:+.6} (n = {up_n})",
        if up_n == 0 { 0.0 } else { up_sum / count(up_n) }
    );
    println!(
        "mean forward 4h return, flow < 0: {:+.6} (n = {down_n})",
        if down_n == 0 {
            0.0
        } else {
            down_sum / count(down_n)
        }
    );
    let pass = scored >= MIN_SAMPLES && hit_rate >= MIN_HIT_RATE;
    println!(
        "gate: {} (needs n >= {MIN_SAMPLES} and hit rate >= {MIN_HIT_RATE:.2})",
        if pass { "PASS" } else { "FAIL" }
    );
    Ok(())
}
