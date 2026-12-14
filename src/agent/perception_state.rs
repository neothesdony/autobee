//! The state the perception judge reads.
//!
//! The gate used to hand the model a `Debug`-formatted `HashMap`, so the
//! prompt's token order was the map's iteration order — arbitrary, and
//! different on every process. A fine-tuned checkpoint whose answer depended
//! on that order flipped between "opportunity" and "no edge" on the same
//! market. This module builds a typed snapshot instead: every map is a
//! `BTreeMap`, every decimal is its own text, and `serde_json` produces the
//! only encoding the gate sends.

use std::collections::{BTreeMap, HashMap};

use rust_decimal::Decimal;
use serde::Serialize;

use crate::agent::playbook_review::{TapeRow, build_tape};
use crate::exchange::types::{MarketApi, Side};
use crate::ledger::Position;
use crate::market::rss_news::Headline;

/// The account as the judge sees it. Numbers are decimal text, never `f64`.
#[derive(Debug, Clone, Serialize)]
pub struct AccountState {
    pub equity: String,
    pub free_margin: String,
    /// Sorted by symbol.
    pub positions: Vec<HeldPosition>,
}

/// One open position, reduced to what an opportunity read needs.
#[derive(Debug, Clone, Serialize)]
pub struct HeldPosition {
    pub symbol: String,
    /// `"long"` or `"short"`.
    pub side: String,
    pub qty: String,
    pub entry: String,
    pub stop_px: Option<String>,
    pub leverage: String,
}

/// The whole screen: what the book holds, where the market is, and what the
/// tape says about structure, flow and funding for the sampled coins.
#[derive(Debug, Clone, Serialize)]
pub struct PerceptionState {
    /// The book. Omitted from the direction question: a snapshot that shows
    /// an open long is an anchor toward answering `LONG`, and the question is
    /// about the price, not about the position.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub account: Option<AccountState>,
    /// Mark price per symbol. `BTreeMap` sorts the keys, so the encoding is
    /// the same whatever order the caller inserted them in.
    pub marks: BTreeMap<String, String>,
    /// One row per sampled coin, sorted by symbol.
    pub tape: Vec<TapeRow>,
    /// Headline titles, newest first, capped by the caller.
    pub news: Vec<String>,
}

impl PerceptionState {
    /// The one encoding the gate sends.
    ///
    /// Deterministic by construction: object keys are sorted (every map is a
    /// `BTreeMap` and `serde_json` preserves that), and no field is built by
    /// `Debug`. `PerceptionState` derives `Serialize`, so this cannot fail.
    #[must_use]
    pub fn to_json(&self) -> String {
        serde_json::to_string(self).expect("PerceptionState is infallible")
    }

    /// The same readings with the two ordered lists reversed.
    ///
    /// Used as the gate's encoding probe: a judge that reads the state should
    /// reach the same verdict when the tape and news are listed the other way
    /// round. Never archived.
    #[must_use]
    pub fn permuted(&self) -> Self {
        let mut out = self.clone();
        out.tape.reverse();
        out.news.reverse();
        out
    }

    /// The same account and news, with the marks and the tape reduced to one
    /// coin: the input a book-aware per-coin call reads.
    #[must_use]
    pub fn for_coin(&self, coin: &str) -> Self {
        let mut out = self.clone();
        out.marks.retain(|symbol, _| symbol == coin);
        out.tape.retain(|row| row.coin == coin);
        out
    }

    /// The direction question's input: one coin's marks and tape, the feed
    /// filtered to that coin, and **no book**. Equity, free margin and open
    /// positions are omitted so the answer cannot be pulled toward the side
    /// already held.
    #[must_use]
    pub fn for_direction(&self, coin: &str) -> Self {
        let mut out = self.for_coin(coin);
        out.account = None;
        // Filter headlines to only those mentioning this coin (case-insensitive).
        // Cap at 3 most recent headlines per coin to avoid noise.
        let coin_lower = coin.to_lowercase();
        out.news
            .retain(|headline| headline.to_lowercase().contains(&coin_lower));
        out.news.truncate(3);
        out
    }
}

/// Reduce the book, marks, tape and feed to the snapshot the judge reads.
#[allow(clippy::implicit_hasher)]
#[must_use]
pub fn build_state(
    equity: Decimal,
    free_margin: Decimal,
    positions: &[Position],
    marks: &HashMap<String, Decimal>,
    tape: Vec<TapeRow>,
    news: &[Headline],
    max_headlines: usize,
) -> PerceptionState {
    let mut held: Vec<HeldPosition> = positions
        .iter()
        .map(|position| HeldPosition {
            symbol: position.symbol.clone(),
            side: match position.side {
                Side::Long => "long".to_string(),
                Side::Short => "short".to_string(),
            },
            qty: format!("{}", position.qty.abs()),
            entry: format!("{}", position.entry),
            stop_px: position.stop_px.map(|stop| format!("{stop}")),
            leverage: format!("{}", position.leverage),
        })
        .collect();
    held.sort_by(|a, b| a.symbol.cmp(&b.symbol));

    let mut marks: Vec<(String, Decimal)> = marks
        .iter()
        .map(|(symbol, mark)| (symbol.clone(), *mark))
        .collect();
    marks.sort_by(|a, b| a.0.cmp(&b.0));

    let mut tape = tape;
    tape.sort_by_key(|row| row.coin.clone());
    let mut headlines: Vec<&Headline> = news.iter().collect();
    headlines.sort_by_key(|headline| std::cmp::Reverse(headline.ts));
    let titles = headlines
        .into_iter()
        .take(max_headlines)
        .map(|headline| headline.title.clone())
        .collect();

    PerceptionState {
        account: Some(AccountState {
            equity: format!("{equity}"),
            free_margin: format!("{free_margin}"),
            positions: held,
        }),
        marks: marks
            .into_iter()
            .map(|(symbol, mark)| (symbol, format!("{mark}")))
            .collect(),
        tape,
        news: titles,
    }
}

/// True when the row carries at least one real reading.
///
/// `build_tape` leaves `last` at `0.0` and every derived field `None` when
/// both fetches fail, so the predicate is on the readings: a price a failed
/// fetch cannot supply is not evidence the coin was read.
fn has_reading(row: &TapeRow) -> bool {
    row.rsi_1h.is_some()
        || row.vs_ema_1h_pct.is_some()
        || row.slope_1h_pct.is_some()
        || row.vs_ema_15m_pct.is_some()
}

/// Build the tape the judge reads: the first `max_coins` of `coins`.
///
/// A row with no reading at all is not a row.
pub async fn tape_rows(market: &dyn MarketApi, coins: &[String], max_coins: usize) -> Vec<TapeRow> {
    let take = max_coins.min(coins.len());
    if take == 0 {
        return Vec::new();
    }
    build_tape(market, &coins[..take])
        .await
        .into_iter()
        .filter(has_reading)
        .collect()
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use async_trait::async_trait;
    use rust_decimal::Decimal;
    use serde_json::Value;

    use super::*;
    use crate::exchange::types::{Candle, ExchangeError, Funding, Instrument, Ticker};

    /// Marks inserted in `order`; the tape rows and headlines are fixed, so
    /// two calls differ only in the map's insertion order.
    fn state_with(order: &[&str]) -> PerceptionState {
        let mut marks = HashMap::new();
        for symbol in order {
            marks.insert(
                (*symbol).to_string(),
                Decimal::from_str_exact("100.5").unwrap(),
            );
        }
        let tape = vec![tape_row("BTCUSDT"), tape_row("ETHUSDT")];
        let news = vec![
            Headline {
                title: "older".into(),
                ts: 1,
            },
            Headline {
                title: "newer".into(),
                ts: 2,
            },
        ];
        build_state(
            Decimal::from(2800),
            Decimal::from(2700),
            &[],
            &marks,
            tape,
            &news,
            10,
        )
    }

    fn tape_row(coin: &str) -> TapeRow {
        TapeRow {
            coin: coin.to_string(),
            last_completed_1h_close: 100.5,
            rsi_1h: Some(42.0),
            vs_ema_1h_pct: Some(-1.2),
            slope_1h_pct: Some(-0.1),
            range_1h: Some(0.2),
            vs_ema_15m_pct: Some(-0.3),
            higher_lows_15m: 1,
            volume_ratio_15m: 1.4,
            volume_ratio_bars: 10,
            rsi_15m: Some(48.0),
            atr_15m_pct: Some(0.5),
            rsi_5m: Some(45.0),
            vs_ema_5m_pct: Some(-0.2),
            volume_ratio_5m: 1.3,
            atr_5m_pct: Some(0.4),
            rsi_1m: Some(44.0),
            vs_ema_1m_pct: Some(-0.1),
            volume_ratio_1m: 1.2,
            funding: Some(0.0001),
        }
    }

    #[test]
    fn two_states_built_in_opposite_order_serialize_identically() {
        let a = state_with(&["BTCUSDT", "ETHUSDT"]);
        let b = state_with(&["ETHUSDT", "BTCUSDT"]);
        assert_eq!(
            a.to_json(),
            b.to_json(),
            "map key order must not reach the wire"
        );
    }

    #[test]
    fn permuted_reorders_only_the_lists() {
        let state = state_with(&["BTCUSDT", "ETHUSDT"]);
        let permuted = state.permuted();
        assert_ne!(
            state.to_json(),
            permuted.to_json(),
            "the probe must actually re-encode"
        );

        let mut left = serde_json::to_value(&state).unwrap();
        let mut right = serde_json::to_value(&permuted).unwrap();
        for value in [&mut left, &mut right] {
            value["tape"]
                .as_array_mut()
                .unwrap()
                .sort_by_key(|row| row["coin"].as_str().unwrap().to_string());
            value["news"]
                .as_array_mut()
                .unwrap()
                .sort_by_key(|title| title.as_str().unwrap().to_string());
        }
        assert_eq!(left, right, "only the order may differ");
    }

    #[test]
    fn a_mark_keeps_its_exact_decimal_text() {
        let marks = HashMap::from([(
            "FXSUSDT".to_string(),
            Decimal::from_str_exact("0.303500").unwrap(),
        )]);
        let state = build_state(Decimal::ONE, Decimal::ONE, &[], &marks, Vec::new(), &[], 10);
        let json: Value = serde_json::from_str(&state.to_json()).unwrap();
        assert_eq!(json["marks"]["FXSUSDT"], "0.303500");
    }

    #[test]
    fn a_held_position_renders_without_a_mark() {
        let position = Position {
            symbol: "BTCUSDT".into(),
            side: Side::Short,
            qty: Decimal::ONE,
            entry: Decimal::from(100),
            leverage: 5.0,
            stop_px: Some(Decimal::from(110)),
            take_profit_px: None,
        };
        let state = build_state(
            Decimal::from(2800),
            Decimal::from(2800),
            &[position],
            &HashMap::new(),
            Vec::new(),
            &[],
            10,
        );
        let held = &state
            .account
            .as_ref()
            .expect("the book is present")
            .positions[0];
        assert_eq!(held.side, "short");
        assert_eq!(held.entry, "100");
        assert_eq!(held.stop_px.as_deref(), Some("110"));
        assert!(state.marks.is_empty(), "a missing mark is absent, not zero");
    }

    #[test]
    fn the_direction_snapshot_omits_the_book() {
        let state = build_state(
            Decimal::from(2800),
            Decimal::from(2700),
            &[],
            &HashMap::from([("BTCUSDT".to_string(), Decimal::from(100))]),
            Vec::new(),
            &[],
            10,
        );
        let direction = state.for_direction("BTCUSDT");
        assert!(
            direction.account.is_none(),
            "the book is not in the question"
        );
        let json: Value = serde_json::from_str(&direction.to_json()).unwrap();
        assert!(
            json.get("account").is_none(),
            "no account key on the wire: {json}"
        );
        assert_eq!(json["marks"]["BTCUSDT"], "100");
    }

    #[test]
    fn for_direction_filters_headlines_to_the_coin() {
        let news = vec![
            Headline {
                title: "BTCUSDT breaks resistance".into(),
                ts: 1,
            },
            Headline {
                title: "ETHUSDT merger news".into(),
                ts: 2,
            },
            Headline {
                title: "BTCUSDT ETF flows surge".into(),
                ts: 3,
            },
            Headline {
                title: "BTCUSDT funding turns negative".into(),
                ts: 4,
            },
            Headline {
                title: "Generic market update".into(),
                ts: 5,
            },
        ];
        let state = build_state(
            Decimal::ONE,
            Decimal::ONE,
            &[],
            &HashMap::from([
                ("BTCUSDT".to_string(), Decimal::from(100)),
                ("ETHUSDT".to_string(), Decimal::from(2000)),
            ]),
            Vec::new(),
            &news,
            10,
        );

        // BTCUSDT should get 3 headlines (capped at 3, most recent first)
        let btc_dir = state.for_direction("BTCUSDT");
        assert_eq!(btc_dir.news.len(), 3);
        // Most recent first: "BTCUSDT funding turns negative", "BTCUSDT ETF flows surge", "BTCUSDT breaks resistance"
        assert_eq!(btc_dir.news[0], "BTCUSDT funding turns negative");
        assert_eq!(btc_dir.news[1], "BTCUSDT ETF flows surge");
        assert_eq!(btc_dir.news[2], "BTCUSDT breaks resistance");
        // Should NOT contain ETH or generic headlines
        assert!(!btc_dir.news.iter().any(|h| h.contains("ETHUSDT")));
        assert!(!btc_dir.news.iter().any(|h| h.contains("Generic")));

        // ETHUSDT should get 1 headline
        let eth_dir = state.for_direction("ETHUSDT");
        assert_eq!(eth_dir.news.len(), 1);
        assert_eq!(eth_dir.news[0], "ETHUSDT merger news");

        // Coin with no matching headlines gets empty news
        let sol_dir = state.for_direction("SOLUSDT");
        assert_eq!(sol_dir.news.len(), 0);
    }

    #[test]
    fn the_newest_headline_comes_first_and_the_cap_holds() {
        let news = vec![
            Headline {
                title: "old".into(),
                ts: 1,
            },
            Headline {
                title: "new".into(),
                ts: 9,
            },
            Headline {
                title: "middle".into(),
                ts: 5,
            },
        ];
        let state = build_state(
            Decimal::ONE,
            Decimal::ONE,
            &[],
            &HashMap::new(),
            Vec::new(),
            &news,
            2,
        );
        assert_eq!(state.news, vec!["new".to_string(), "middle".to_string()]);
    }

    #[test]
    fn a_row_with_no_reading_is_not_a_row() {
        let mut empty = tape_row("BTCUSDT");
        empty.last_completed_1h_close = 0.0;
        empty.rsi_1h = None;
        empty.vs_ema_1h_pct = None;
        empty.slope_1h_pct = None;
        empty.range_1h = None;
        empty.vs_ema_15m_pct = None;
        assert!(!has_reading(&empty), "no reading at all is not a row");

        let mut quarter_only = empty;
        quarter_only.vs_ema_15m_pct = Some(-0.3);
        assert!(
            has_reading(&quarter_only),
            "a 15m reading is a reading even when the 1h fetch failed"
        );

        assert!(has_reading(&tape_row("BTCUSDT")));
    }

    struct RecordingMarket {
        requested: Mutex<Vec<String>>,
    }

    /// A book with one price and no volume: the RDNTUSDT/PTBUSDT shape on
    /// 2026-11-18. Every indicator over it is degenerate.
    struct FlatMarket;

    #[async_trait]
    impl MarketApi for FlatMarket {
        async fn candles(
            &self,
            symbol: &str,
            _interval: &str,
            limit: usize,
        ) -> Result<Vec<Candle>, ExchangeError> {
            let _ = symbol;
            Ok((0..limit)
                .map(|i| Candle {
                    open_time: i64::try_from(i).unwrap_or(i64::MAX),
                    open: Decimal::from(100),
                    high: Decimal::from(100),
                    low: Decimal::from(100),
                    close: Decimal::from(100),
                    volume: Decimal::ZERO,
                    quote_volume: Decimal::ZERO,
                    taker_buy_quote_volume: Decimal::ZERO,
                })
                .collect())
        }
        async fn instruments(&self) -> Result<Vec<Instrument>, ExchangeError> {
            Ok(Vec::new())
        }
        async fn funding(&self, _symbol: &str) -> Result<Funding, ExchangeError> {
            Ok(Funding {
                rate: Decimal::ZERO,
            })
        }
        async fn open_interest(&self, _symbol: &str) -> Result<Decimal, ExchangeError> {
            Ok(Decimal::ZERO)
        }
        async fn ticker(&self, _symbol: &str) -> Result<Ticker, ExchangeError> {
            Ok(Ticker {
                last: Decimal::from(100),
                mark: Some(Decimal::from(100)),
            })
        }
    }

    impl RecordingMarket {
        fn new() -> Self {
            Self {
                requested: Mutex::new(Vec::new()),
            }
        }
    }

    #[async_trait]
    impl MarketApi for RecordingMarket {
        async fn candles(
            &self,
            symbol: &str,
            _interval: &str,
            _limit: usize,
        ) -> Result<Vec<Candle>, ExchangeError> {
            self.requested.lock().unwrap().push(symbol.to_string());
            Err(ExchangeError::Other("no candles".into()))
        }
        async fn instruments(&self) -> Result<Vec<Instrument>, ExchangeError> {
            Err(ExchangeError::Other("unused".into()))
        }
        async fn funding(&self, _symbol: &str) -> Result<Funding, ExchangeError> {
            Err(ExchangeError::Other("unused".into()))
        }
        async fn open_interest(&self, _symbol: &str) -> Result<Decimal, ExchangeError> {
            Err(ExchangeError::Other("unused".into()))
        }
        async fn ticker(&self, _symbol: &str) -> Result<Ticker, ExchangeError> {
            Err(ExchangeError::Other("unused".into()))
        }
    }

    #[tokio::test]
    async fn tape_rows_drop_a_coin_with_no_readings_and_cap_the_list() {
        let market = RecordingMarket::new();
        let coins: Vec<String> = ["BTCUSDT", "ETHUSDT", "BNBUSDT"]
            .iter()
            .map(|coin| (*coin).to_string())
            .collect();

        let rows = tape_rows(&market, &coins, 2).await;

        assert!(rows.is_empty(), "a coin with no price is not a row");
        let mut requested = market.requested.lock().unwrap().clone();
        requested.dedup();
        assert_eq!(
            requested,
            vec!["BTCUSDT".to_string(), "ETHUSDT".to_string()],
            "the cap is the set of coins the venue is asked for"
        );
    }

    #[tokio::test]
    async fn a_frozen_book_is_not_a_tape_row() {
        let market = FlatMarket;
        let coins = vec!["RDNTUSDT".to_string()];

        let rows = tape_rows(&market, &coins, 1).await;

        assert!(
            rows.is_empty(),
            "a coin with no trades has no reading and no judge question: {rows:?}"
        );
    }
}
