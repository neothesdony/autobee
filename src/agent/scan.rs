//! A Rust-side universe scan. The Queen may open any coin, but the engine can
//! only afford to sense a handful per cycle, so the shortlist is chosen by
//! arithmetic instead of by the model's attention.

use rust_decimal::prelude::ToPrimitive;

use crate::exchange::types::MarketApi;
use crate::market::candles::completed_bars;

/// One coin's scan reading. `score` is the ranking key; the rest are reported
/// so a shortlist can be explained.
#[derive(Debug, Clone, PartialEq)]
pub struct ScanRow {
    pub coin: String,
    pub score: f64,
    pub range_pos_1h: Option<f64>,
    pub hl_run: usize,
    pub volume_ratio: f64,
    pub rsi_1h: Option<f64>,
}

/// The documented ranking key: a volume expansion, a run of higher lows, and
/// distance from RSI 50. Each term is already normalised to roughly 0..1, so
/// no weight beyond the explicit half on `hl_run` is applied.
#[must_use]
pub fn score_of(volume_ratio: f64, hl_run: usize, rsi_1h: Option<f64>) -> f64 {
    volume_ratio + 0.5 * hl_run as f64 + rsi_1h.map_or(0.0, |r| (r - 50.0).abs() / 50.0)
}

/// The coins a scan may look at: the watchlist and the book always qualify,
/// and `cap` of the most-traded names widen it so a shortlist can be larger
/// than the watchlist. Zero keeps the universe closed.
#[must_use]
pub fn universe(
    watchlist: &[String],
    held: &[String],
    ranked: &[(String, rust_decimal::Decimal)],
    cap: usize,
) -> Vec<String> {
    let mut coins = watchlist.to_vec();
    for coin in held {
        if !coins.contains(coin) {
            coins.push(coin.clone());
        }
    }
    if cap > 0 {
        let mut ranked: Vec<&(String, rust_decimal::Decimal)> = ranked.iter().collect();
        ranked.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        for (coin, _) in ranked.into_iter().take(cap) {
            if !coins.contains(coin) {
                coins.push(coin.clone());
            }
        }
    }
    coins
}

/// The `n` highest-scoring coins, ties broken by symbol so the choice is
/// deterministic across runs.
#[must_use]
pub fn shortlist(rows: &[ScanRow], n: usize) -> Vec<String> {
    let mut sorted: Vec<&ScanRow> = rows.iter().collect();
    sorted.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.coin.cmp(&b.coin))
    });
    sorted.into_iter().take(n).map(|r| r.coin.clone()).collect()
}

fn as_f64(d: rust_decimal::Decimal) -> f64 {
    d.to_f64().unwrap_or(0.0)
}

/// Scan `coins` and return one row per coin that produced enough history to
/// describe. A failed fetch drops that coin; it does not fail the scan.
pub async fn scan(market: &dyn MarketApi, coins: &[String]) -> Vec<ScanRow> {
    let now_ms = chrono::Utc::now().timestamp_millis();
    let mut rows = Vec::with_capacity(coins.len());
    for coin in coins {
        let hourly = market.candles(coin, "1h", 200).await.unwrap_or_default();
        let completed = completed_bars(&hourly, now_ms);
        if completed.len() < 21 {
            continue;
        }
        let volume_ratio = crate::agent::playbook_review::volume_ratio(completed);
        let hl_run = crate::agent::playbook_review::higher_lows(completed);
        let closes: Vec<rust_decimal::Decimal> = completed.iter().map(|c| c.close).collect();
        let rsi_1h = crate::market::indicators::rsi(&closes, 14).and_then(|r| r.to_f64());
        let range_pos_1h = crate::market::indicators::range_position(
            crate::market::indicators::range_window(completed),
        )
        .and_then(|r| r.to_f64());
        let score = score_of(volume_ratio, hl_run, rsi_1h);
        rows.push(ScanRow {
            coin: coin.clone(),
            score,
            range_pos_1h,
            hl_run,
            volume_ratio,
            rsi_1h,
        });
    }
    rows
}
