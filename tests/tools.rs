use std::collections::HashMap;

use async_trait::async_trait;
use autobees::agent::levels::GateParams;
use autobees::agent::memory::Memory;
use autobees::agent::perception::{ChoiceOutcome, FakeJudge};
use autobees::agent::tools::{ToolCtx, ToolErrorCode, call_named, market_payload};
use autobees::archive::{Archive, utc_day};
use autobees::exchange::types::{Candle, ExchangeError, Funding, Instrument, MarketApi, Ticker};
use autobees::ledger::Ledger;
use autobees::market::rss_news::{Headline, NewsApi, NewsReading, now_secs};
use rust_decimal::Decimal;
use serde_json::json;
use tempfile::tempdir;

struct StubNews;

#[async_trait]
impl NewsApi for StubNews {
    async fn headlines(&self) -> Vec<Headline> {
        vec![Headline {
            title: "BTC breaks out on ETF inflow".into(),
            ts: now_secs(),
        }]
    }
    async fn reading(&self, coins: &[String]) -> HashMap<String, NewsReading> {
        coins
            .iter()
            .map(|coin| {
                (
                    coin.clone(),
                    NewsReading {
                        mentions: vec![1, 0, 0],
                        sentiment: Some(0.5),
                        coin: Some(coin.clone()),
                        source: Some("keyword".into()),
                    },
                )
            })
            .collect()
    }
}

/// A provider that computes the reading the way the real one does, so the
/// per-coin behaviour is exercised rather than stubbed away.
struct RealNews;

#[async_trait]
impl NewsApi for RealNews {
    async fn headlines(&self) -> Vec<Headline> {
        vec![
            Headline {
                title: "BTC breaks out on ETF inflow".into(),
                ts: now_secs(),
            },
            Headline {
                title: "Ethereum ETF approved by SEC".into(),
                ts: now_secs(),
            },
        ]
    }
    async fn reading(&self, coins: &[String]) -> HashMap<String, NewsReading> {
        autobees::market::rss_news::deterministic_readings(
            &self.headlines().await,
            coins,
            now_secs(),
            24,
        )
    }
}

struct StubMarket;

#[async_trait]
impl MarketApi for StubMarket {
    async fn candles(
        &self,
        _symbol: &str,
        _interval: &str,
        limit: usize,
    ) -> Result<Vec<Candle>, ExchangeError> {
        Ok((0..limit)
            .map(|i| Candle {
                open_time: i64::try_from(i).unwrap_or(i64::MAX),
                open: Decimal::ONE,
                high: Decimal::ONE,
                low: Decimal::ONE,
                close: Decimal::ONE,
                volume: Decimal::ONE,
                quote_volume: Decimal::ONE,
                taker_buy_quote_volume: Decimal::ZERO,
            })
            .collect())
    }

    async fn instruments(&self) -> Result<Vec<Instrument>, ExchangeError> {
        Ok(["BTCUSDT", "ETHUSDT", "SOLUSDT"]
            .into_iter()
            .map(|symbol| Instrument {
                symbol: symbol.into(),
                min_notional: Decimal::from(5),
                lot_size: Decimal::new(1, 3),
                tick_size: Decimal::new(1, 1),
                underlying_type: "COIN".to_string(),
                status: "TRADING".to_string(),
                quote_asset: "USDT".to_string(),
            })
            .collect())
    }

    async fn funding(&self, _symbol: &str) -> Result<Funding, ExchangeError> {
        Ok(Funding {
            rate: Decimal::new(1, 4),
        })
    }

    async fn open_interest(&self, _symbol: &str) -> Result<Decimal, ExchangeError> {
        Ok(Decimal::from(1000))
    }

    async fn ticker(&self, _symbol: &str) -> Result<Ticker, ExchangeError> {
        Ok(Ticker {
            last: Decimal::from(100),
            mark: None,
        })
    }
}

/// A feed whose series runs oldest-to-newest with a distinct value per bar, so
/// a test can tell the newest bar from the oldest.
struct LastBarMarket;

#[async_trait]
impl MarketApi for LastBarMarket {
    async fn candles(
        &self,
        _symbol: &str,
        interval: &str,
        _limit: usize,
    ) -> Result<Vec<Candle>, ExchangeError> {
        // Two distinct series: a 15m close must never be reported as the 1h one.
        let base = if interval == "1h" { 100 } else { 1 };
        Ok((base..base + 30)
            .map(|i| Candle {
                open_time: i,
                open: Decimal::from(i),
                high: Decimal::from(i + 1),
                low: Decimal::from(i - 1),
                close: Decimal::from(i),
                volume: Decimal::ONE,
                quote_volume: Decimal::ONE,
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
            last: Decimal::from(30),
            mark: None,
        })
    }
}

/// A feed of 22 bars whose last bar opens at `now` and is still forming. The
/// completed bars close on rising lows; the forming bar carries a huge volume
/// so a tool that includes it cannot report the completed ratio.
struct FormingBarMarket {
    now: i64,
}

#[async_trait]
impl MarketApi for FormingBarMarket {
    async fn candles(
        &self,
        _symbol: &str,
        interval: &str,
        _limit: usize,
    ) -> Result<Vec<Candle>, ExchangeError> {
        let bar = if interval == "1h" { 3_600_000 } else { 900_000 };
        Ok((0..22)
            .map(|i| {
                let low = 100 + i;
                let volume = if i == 21 {
                    10_000
                } else if i == 20 {
                    200
                } else {
                    100
                };
                Candle {
                    open_time: self.now - (21 - i) * bar,
                    open: Decimal::from(low),
                    high: Decimal::from(low + 1),
                    low: Decimal::from(low),
                    close: Decimal::from(low),
                    volume: Decimal::from(volume),
                    quote_volume: Decimal::ZERO,
                    taker_buy_quote_volume: Decimal::ZERO,
                }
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
            last: Decimal::from(30),
            mark: None,
        })
    }
}

fn ctx<'a, M: MarketApi + 'a>(
    memory: &'a Memory,
    market: &'a M,
    ledger: &'a Ledger,
    marks: &'a HashMap<String, Decimal>,
) -> ToolCtx<'a> {
    ToolCtx {
        trend_cal: None,
        memory,
        market: Some(market),
        executor: None,
        ledger,
        marks,
        news: None,
        archive: None,
        universe_max: 0,
        bus: None,
        judge: None,
        playbook_auto_approve: false,
        gate: autobees::agent::levels::GateParams::default(),
        now_ms: 0,
    }
}

#[tokio::test]
async fn market_returns_candles() {
    let memory = Memory::in_memory().unwrap();
    let ledger = Ledger::default();
    let marks = HashMap::new();
    let market = StubMarket;
    let ctx = ctx(&memory, &market, &ledger, &marks);

    let out = call_named(
        "market",
        json!({"coin": "BTCUSDT", "tf": "15m", "n": 10}),
        &ctx,
    )
    .await
    .unwrap();
    assert_eq!(out.0["bars"].as_array().unwrap().len(), 10);
    assert_eq!(out.0["tf"], "15m");
}

#[tokio::test]
async fn market_stats_exclude_the_forming_bar() {
    let memory = Memory::in_memory().unwrap();
    let ledger = Ledger::default();
    let marks = HashMap::new();
    let market = FormingBarMarket {
        now: chrono::Utc::now().timestamp_millis(),
    };
    let mut ctx = ctx(&memory, &market, &ledger, &marks);
    ctx.gate.volume_bars = 20;
    ctx.now_ms = market.now + 1;

    let out = call_named("market", json!({"coin": "BTCUSDT", "tf": "15m"}), &ctx)
        .await
        .unwrap();
    let bars = out.0["bars"].as_array().unwrap();
    assert_eq!(bars.len(), 22);
    assert_eq!(bars[20]["complete"], json!(true));
    assert_eq!(
        bars[21]["complete"],
        json!(false),
        "the bar opening at now is forming"
    );
    assert!((out.0["stats"]["volume_ratio"].as_f64().unwrap() - 2.0).abs() < 1e-9);
    assert_eq!(out.0["stats"]["higher_lows"], json!(20));
    assert_eq!(out.0["stats"]["reclaim_confirmed"], json!(true));
    assert_eq!(out.0["stats"]["volume_ratio_required"], json!(1.5));
}

#[tokio::test]
async fn market_stats_for_1h_report_range_and_lower_lows() {
    let memory = Memory::in_memory().unwrap();
    let ledger = Ledger::default();
    let marks = HashMap::new();
    let market = FormingBarMarket {
        now: chrono::Utc::now().timestamp_millis(),
    };
    let mut ctx = ctx(&memory, &market, &ledger, &marks);
    ctx.gate.volume_bars = 20;
    ctx.now_ms = market.now + 1;

    let out = call_named("market", json!({"coin": "BTCUSDT", "tf": "1h"}), &ctx)
        .await
        .unwrap();

    assert!(
        out.0["stats"]["range_pos"].is_number(),
        "{}",
        out.0["stats"]
    );
    assert_eq!(out.0["stats"]["lower_lows"], json!(0));
    assert_eq!(out.0["stats"]["breakdown_confirmed"], json!(false));
    assert!(out.0["stats"].get("reclaim_confirmed").is_none());
}

/// A feed with only five bars, whatever the caller asks for. The tool now
/// fetches at least the gate's 50-bar window, so a genuinely short history has
/// to be modelled by the venue's answer, not by a small `n`.
struct ShortMarket;

#[async_trait]
impl MarketApi for ShortMarket {
    async fn candles(
        &self,
        _symbol: &str,
        _interval: &str,
        _limit: usize,
    ) -> Result<Vec<Candle>, ExchangeError> {
        Ok((0..5)
            .map(|i| Candle {
                open_time: i64::from(i),
                open: Decimal::ONE,
                high: Decimal::ONE,
                low: Decimal::ONE,
                close: Decimal::ONE,
                volume: Decimal::ONE,
                quote_volume: Decimal::ONE,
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
            last: Decimal::ONE,
            mark: None,
        })
    }
}

#[tokio::test]
async fn market_stats_omit_the_ratio_on_a_short_series() {
    let memory = Memory::in_memory().unwrap();
    let ledger = Ledger::default();
    let marks = HashMap::new();
    let market = ShortMarket;
    let mut ctx = ctx(&memory, &market, &ledger, &marks);
    ctx.gate.volume_bars = 20;
    ctx.now_ms = 10_000_000;

    let out = call_named(
        "market",
        json!({"coin": "BTCUSDT", "tf": "15m", "n": 5}),
        &ctx,
    )
    .await
    .unwrap();

    assert!(
        out.0["stats"]["volume_ratio"].is_null(),
        "five completed bars cannot describe a 20-bar baseline: {}",
        out.0["stats"]
    );
}

#[tokio::test]
async fn market_stats_are_null_without_a_gate_timeframe() {
    let memory = Memory::in_memory().unwrap();
    let ledger = Ledger::default();
    let marks = HashMap::new();
    let market = StubMarket;
    let ctx = ctx(&memory, &market, &ledger, &marks);

    let out = call_named("market", json!({"coin": "BTCUSDT", "tf": "7m"}), &ctx)
        .await
        .unwrap();

    assert!(out.0["stats"].is_null());
    assert!(out.0["bars"][0].get("complete").is_none());
}

#[test]
fn market_on_the_incident_bars_reports_the_completed_ratio() {
    let raw: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/sol-2026-11-18-0146-15m.json")).unwrap();
    let bars = autobees::exchange::binance::parse::parse_klines(&raw).unwrap();
    let gate = GateParams {
        volume_bars: 20,
        volume_ratio: 1.5,
    };

    let payload = market_payload("SOLUSDT", "15m", 50, &bars, 1_794_966_403_000, &gate);

    let stats = &payload["stats"];
    assert!(
        (stats["volume_ratio"].as_f64().unwrap() - 0.761).abs() < 0.001,
        "{stats}"
    );
    assert_eq!(stats["higher_lows"], json!(0));
    assert_eq!(stats["reclaim_confirmed"], json!(false));
    assert_eq!(
        payload["bars"].as_array().unwrap().last().unwrap()["complete"],
        json!(false),
        "the 01:45 bar was still forming at 01:46:43"
    );
    assert_eq!(
        stats["last_completed_open_time"],
        json!(1_794_965_400_000i64)
    );
}

#[tokio::test]
async fn universe_returns_every_instrument_by_default() {
    let memory = Memory::in_memory().unwrap();
    let ledger = Ledger::default();
    let marks = HashMap::new();
    let market = StubMarket;
    let ctx = ctx(&memory, &market, &ledger, &marks);

    let out = call_named("universe", json!({}), &ctx).await.unwrap();
    assert_eq!(out.0.as_array().unwrap().len(), 3);
}

#[tokio::test]
async fn universe_respects_universe_max() {
    let memory = Memory::in_memory().unwrap();
    let ledger = Ledger::default();
    let marks = HashMap::new();
    let market = StubMarket;
    let mut ctx = ctx(&memory, &market, &ledger, &marks);
    ctx.universe_max = 2;

    let out = call_named("universe", json!({}), &ctx).await.unwrap();
    let instruments = out.0.as_array().unwrap();
    assert_eq!(instruments.len(), 2);
    assert_eq!(instruments[1]["symbol"], "ETHUSDT");
}

/// A market whose `exchangeInfo` order is deliberately not volume order.
struct VolumeMarket;

#[async_trait]
impl MarketApi for VolumeMarket {
    async fn candles(
        &self,
        _symbol: &str,
        _interval: &str,
        limit: usize,
    ) -> Result<Vec<Candle>, ExchangeError> {
        Ok((0..limit)
            .map(|i| Candle {
                open_time: i64::try_from(i).unwrap_or(i64::MAX),
                open: Decimal::ONE,
                high: Decimal::ONE,
                low: Decimal::ONE,
                close: Decimal::ONE,
                volume: Decimal::ONE,
                quote_volume: Decimal::ONE,
                taker_buy_quote_volume: Decimal::ZERO,
            })
            .collect())
    }

    async fn instruments(&self) -> Result<Vec<Instrument>, ExchangeError> {
        Ok(["BTCUSDT", "ETHUSDT", "SOLUSDT"]
            .into_iter()
            .map(|symbol| Instrument {
                symbol: symbol.into(),
                min_notional: Decimal::from(5),
                lot_size: Decimal::new(1, 3),
                tick_size: Decimal::new(1, 1),
                underlying_type: "COIN".to_string(),
                status: "TRADING".to_string(),
                quote_asset: "USDT".to_string(),
            })
            .collect())
    }

    async fn quote_volumes(&self) -> Result<HashMap<String, Decimal>, ExchangeError> {
        Ok(HashMap::from([
            ("BTCUSDT".to_string(), Decimal::new(100_000_000, 0)),
            ("ETHUSDT".to_string(), Decimal::new(200_000_000, 0)),
            ("SOLUSDT".to_string(), Decimal::new(300_000_000, 0)),
        ]))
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
            mark: None,
        })
    }
}

#[tokio::test]
async fn universe_ranks_by_quote_volume() {
    let memory = Memory::in_memory().unwrap();
    let ledger = Ledger::default();
    let marks = HashMap::new();
    let market = VolumeMarket;
    let mut ctx = ctx(&memory, &market, &ledger, &marks);
    ctx.universe_max = 2;

    let out = call_named("universe", json!({}), &ctx).await.unwrap();
    let symbols: Vec<&str> = out
        .0
        .as_array()
        .unwrap()
        .iter()
        .map(|instrument| instrument["symbol"].as_str().unwrap())
        .collect();
    assert_eq!(symbols, vec!["SOLUSDT", "ETHUSDT"]);
}

#[tokio::test]
async fn order_is_not_a_model_tool_even_with_an_executor() {
    use autobees::exchange::types::Executor;
    use autobees::exec::SimExecutor;
    use std::sync::Arc;

    let memory = Memory::in_memory().unwrap();
    let ledger = Ledger::default();
    let marks = HashMap::new();
    let market = StubMarket;
    let exec: Arc<dyn Executor> = Arc::new(SimExecutor::new(HashMap::new()));
    let mut ctx = ctx(&memory, &market, &ledger, &marks);
    ctx.executor = Some(exec.as_ref());

    let err = call_named(
        "order",
        json!({"coin": "BTCUSDT", "side": "long", "notional": "100"}),
        &ctx,
    )
    .await
    .unwrap_err();
    // The trust boundary is the point: an order has to come back as a
    // decision action so the code can validate it first.
    assert_eq!(err.code, ToolErrorCode::NotAvailable);
    assert!(err.message.contains("not a model tool"));
}

#[tokio::test]
async fn unknown_tool() {
    let memory = Memory::in_memory().unwrap();
    let ledger = Ledger::default();
    let marks = HashMap::new();
    let market = StubMarket;
    let ctx = ctx(&memory, &market, &ledger, &marks);

    let err = call_named("nope", json!({}), &ctx).await.unwrap_err();
    assert_eq!(err.code, ToolErrorCode::UnknownTool);
}

#[tokio::test]
async fn indicators_compute_from_candles() {
    let memory = Memory::in_memory().unwrap();
    let ledger = Ledger::default();
    let marks = HashMap::new();
    // A flat series has no RSI by design, so the reading is checked on a feed
    // that actually moved.
    let market = LastBarMarket;
    let ctx = ctx(&memory, &market, &ledger, &marks);

    let out = call_named("indicators", json!({"coin": "BTCUSDT"}), &ctx)
        .await
        .unwrap();
    assert!(out.0["sma20"].is_string());
    assert!(out.0["rsi14"].is_string());
}

/// The Queen prices a stop from the reading she cites. Without an absolute
/// close she can only do arithmetic on the 1h EMA, and the live veto of
/// 2026-11-15 shows the cost: a short stop at 65000 against a mark of 65400.
#[tokio::test]
async fn indicators_name_the_close_a_stop_is_priced_from() {
    let memory = Memory::in_memory().unwrap();
    let ledger = Ledger::default();
    let marks = HashMap::new();
    let market = LastBarMarket;
    let ctx = ctx(&memory, &market, &ledger, &marks);

    let out = call_named("indicators", json!({"coin": "BTCUSDT"}), &ctx)
        .await
        .unwrap();
    assert_eq!(
        out.0["close"], "30",
        "the close must be the requested timeframe's newest bar: {}",
        out.0
    );
    assert_eq!(
        out.0["close_1h"], "129",
        "the 1h series carries its own close beside the 1h ratios: {}",
        out.0
    );
    assert_eq!(out.0["tf"], "15m");
}

#[tokio::test]
async fn calibration_returns_the_summary() {
    let memory = Memory::in_memory().unwrap();
    memory.append_calibration(0.7, 1.0, 0.09).unwrap();
    memory.append_calibration(0.3, 0.0, 0.09).unwrap();
    let ledger = Ledger::default();
    let marks = HashMap::new();
    let market = StubMarket;
    let ctx = ctx(&memory, &market, &ledger, &marks);

    let out = call_named("calibration", json!({}), &ctx).await.unwrap();
    assert_eq!(out.0["samples"], 2);
    assert!((out.0["mean_brier"].as_f64().unwrap() - 0.09).abs() < 1e-9);
}

#[tokio::test]
async fn news_is_an_empty_feed_without_a_provider() {
    let memory = Memory::in_memory().unwrap();
    let ledger = Ledger::default();
    let marks = HashMap::new();
    let market = StubMarket;
    let ctx = ctx(&memory, &market, &ledger, &marks);

    let out = call_named("news", json!({"coin": "BTCUSDT"}), &ctx)
        .await
        .unwrap();
    assert_eq!(out.0["items"].as_array().unwrap().len(), 0);
}

#[tokio::test]
async fn playbook_write_stores_an_inactive_candidate() {
    let memory = Memory::in_memory().unwrap();
    let ledger = Ledger::default();
    let marks = HashMap::new();
    let market = StubMarket;
    let ctx = ctx(&memory, &market, &ledger, &marks);

    let out = call_named(
        "playbook_write",
        json!({"body": "## edge_thesis\nfunding flips\n## risk_model\nx\n## selection\nx\n## invalidation\nx\n## tool_preferences\nx\n", "reason": "better", "evidence": ["t1"]}),
        &ctx,
    )
    .await
    .unwrap();
    assert_eq!(out.0["version"], 1);
    assert_eq!(out.0["active"], false);
    assert_eq!(memory.current_playbook().unwrap().version, 0);
}

#[tokio::test]
async fn playbook_write_ignores_auto_approve_for_queen_proposals() {
    let memory = Memory::in_memory().unwrap();
    let ledger = Ledger::default();
    let marks = HashMap::new();
    let market = StubMarket;
    let mut ctx = ctx(&memory, &market, &ledger, &marks);
    ctx.playbook_auto_approve = true;

    let out = call_named(
        "playbook_write",
        json!({"body": "## edge_thesis\nfunding flips\n## risk_model\nx\n## selection\nx\n## invalidation\nx\n## tool_preferences\nx\n", "reason": "better"}),
        &ctx,
    )
    .await
    .unwrap();

    assert_eq!(out.0["version"], 1);
    assert_eq!(out.0["active"], false);
    assert_eq!(memory.current_playbook().unwrap().version, 0);
}

#[tokio::test]
async fn news_uses_the_rss_provider_when_present() {
    let memory = Memory::in_memory().unwrap();
    let ledger = Ledger::default();
    let marks = HashMap::new();
    let market = StubMarket;
    let news = StubNews;
    let mut ctx = ctx(&memory, &market, &ledger, &marks);
    ctx.news = Some(&news);

    let out = call_named("news", json!({"coin": "BTCUSDT"}), &ctx)
        .await
        .unwrap();
    assert_eq!(out.0["items"].as_array().unwrap().len(), 1);
    assert_eq!(out.0["items"][0]["title"], "BTC breaks out on ETF inflow");
    assert_eq!(out.0["reading"]["BTCUSDT"]["sentiment"], 0.5);
}

#[tokio::test]
async fn market_call_is_archived() {
    let dir = tempdir().unwrap();
    let archive = Archive::new(dir.path(), "paper", 365);
    let memory = Memory::in_memory().unwrap();
    let ledger = Ledger::default();
    let marks = HashMap::new();
    let market = StubMarket;
    let mut ctx = ctx(&memory, &market, &ledger, &marks);
    ctx.archive = Some(&archive);

    call_named(
        "market",
        json!({"coin": "BTCUSDT", "tf": "15m", "n": 3}),
        &ctx,
    )
    .await
    .unwrap();

    let path = dir
        .path()
        .join(format!("market-paper/candles-{}.jsonl", utc_day()));
    assert!(path.exists());
    let body = std::fs::read_to_string(path).unwrap();
    assert!(body.contains("BTCUSDT"));
}

#[tokio::test]
async fn news_tool_uses_jev_sentiment_when_judge_present() {
    let memory = Memory::in_memory().unwrap();
    let ledger = Ledger::default();
    let marks = HashMap::new();
    let market = StubMarket;
    let news = StubNews;
    let judge = FakeJudge {
        score_probabilities: Some(vec![0.0, 0.0, 0.0, 0.0, 1.0]),
        ..Default::default()
    };
    let mut ctx = ctx(&memory, &market, &ledger, &marks);
    ctx.news = Some(&news);
    ctx.judge = Some(&judge);

    let out = call_named("news", json!({}), &ctx).await.unwrap();
    assert!((out.0["sentiment"].as_f64().unwrap() - 1.0).abs() < 1e-9);
    assert_eq!(out.0["source"], "jev");
}

#[tokio::test]
async fn news_tool_falls_back_when_judge_errors() {
    let memory = Memory::in_memory().unwrap();
    let ledger = Ledger::default();
    let marks = HashMap::new();
    let market = StubMarket;
    let news = StubNews;
    let judge = FakeJudge {
        err: true,
        ..Default::default()
    };
    let mut ctx = ctx(&memory, &market, &ledger, &marks);
    ctx.news = Some(&news);
    ctx.judge = Some(&judge);

    let out = call_named("news", json!({}), &ctx).await.unwrap();
    assert_eq!(out.0["source"], "keyword");
    let expected = autobees::market::rss_news::score_headlines("BTC breaks out on ETF inflow");
    assert!((out.0["sentiment"].as_f64().unwrap() - expected).abs() < 1e-9);
}

/// The per-coin news reading must be about THAT coin, and must say so.
/// The flow channel is one of three quorum votes, and it was voting with a
/// global number copied to every coin.
#[tokio::test]
async fn the_per_coin_reading_names_its_coin_and_its_source() {
    let memory = Memory::in_memory().unwrap();
    let ledger = Ledger::default();
    let marks = HashMap::new();
    let market = StubMarket;
    let news = StubNews;
    let mut ctx = ctx(&memory, &market, &ledger, &marks);
    ctx.news = Some(&news);

    let out = call_named("news", json!({"coin": "BTCUSDT"}), &ctx)
        .await
        .unwrap();

    assert_eq!(out.0["reading"]["BTCUSDT"]["coin"], "BTCUSDT");
    assert_eq!(out.0["reading"]["BTCUSDT"]["source"], "keyword");
    assert_eq!(out.0["coin"], "BTCUSDT");
    assert_eq!(out.0["source"], "keyword");
}

/// With a judge, the per-coin reading is the judge's, and the source says
/// so. The deterministic reading is the fallback, never the first choice.
#[tokio::test]
async fn the_per_coin_reading_uses_the_judge_when_one_is_present() {
    let memory = Memory::in_memory().unwrap();
    let ledger = Ledger::default();
    let marks = HashMap::new();
    let market = StubMarket;
    let news = StubNews;
    let judge = FakeJudge {
        choice: Some(ChoiceOutcome {
            label: "h1".into(),
            confidence: 0.9,
            probabilities: HashMap::from([("h1".to_string(), 0.9)]),
        }),
        // P(bullish): a clear majority reads as a bullish direction.
        score_probabilities: Some(vec![0.0, 0.0, 0.0, 0.5, 0.5]),
        ..Default::default()
    };
    let mut ctx = ctx(&memory, &market, &ledger, &marks);
    ctx.news = Some(&news);
    ctx.judge = Some(&judge);

    let out = call_named("news", json!({"coin": "BTCUSDT"}), &ctx)
        .await
        .unwrap();

    assert_eq!(out.0["reading"]["BTCUSDT"]["source"], "jev");
    assert_eq!(out.0["source"], "jev");
    // The reading is a DIRECTION: +1 for bullish, -1 for bearish, 0 for
    // neutral. The quorum signs it, so a relevance probability here would
    // make every mentioned coin vote bullish.
    let sentiment = out.0["reading"]["BTCUSDT"]["sentiment"].as_f64().unwrap();
    assert!((sentiment - 1.0).abs() < 1e-9, "got {sentiment}");
}

/// A coin the feed says nothing about reads NEUTRAL even when a judge is
/// present: there is nothing to judge, so the deterministic reading stands,
/// and the deterministic reading is per-coin.
#[tokio::test]
async fn a_coin_with_no_headlines_reads_neutral_with_a_judge_present() {
    let memory = Memory::in_memory().unwrap();
    let ledger = Ledger::default();
    let marks = HashMap::new();
    let market = StubMarket;
    let news = RealNews;
    let judge = FakeJudge {
        noul_p: 0.9,
        ..Default::default()
    };
    let mut ctx = ctx(&memory, &market, &ledger, &marks);
    ctx.news = Some(&news);
    ctx.judge = Some(&judge);

    let out = call_named("news", json!({"coin": "XMRUSDT"}), &ctx)
        .await
        .unwrap();

    let sentiment = out.0["reading"]["XMRUSDT"]["sentiment"].as_f64().unwrap();
    assert_eq!(
        sentiment, 0.0,
        "a coin with no news reads neutral, whatever the judge says"
    );
}

/// A judge failure falls back to the deterministic reading. It must NOT
/// read as 0.0, because 0.0 is a real reading ("the channels disagreed")
/// and a silent abstention would let a broken judge shrink the quorum.
#[tokio::test]
async fn a_judge_failure_falls_back_to_the_deterministic_reading() {
    let memory = Memory::in_memory().unwrap();
    let ledger = Ledger::default();
    let marks = HashMap::new();
    let market = StubMarket;
    let news = RealNews;
    let judge = FakeJudge {
        err: true,
        ..Default::default()
    };
    let mut ctx = ctx(&memory, &market, &ledger, &marks);
    ctx.news = Some(&news);
    ctx.judge = Some(&judge);

    let out = call_named("news", json!({"coin": "BTCUSDT"}), &ctx)
        .await
        .unwrap();

    assert_eq!(out.0["reading"]["BTCUSDT"]["source"], "keyword");
    let sentiment = out.0["reading"]["BTCUSDT"]["sentiment"].as_f64().unwrap();
    assert_ne!(
        sentiment, 0.0,
        "the fallback must be the real reading, not a silent abstention"
    );
}

/// A coin the feed says nothing about reads NEUTRAL, not a global number
/// borrowed from another coin. This is the condition that was broken: one
/// keyword sentiment was computed over the whole feed and copied to every
/// coin, so a coin with no news at all inherited another's reading.
#[tokio::test]
async fn a_coin_with_no_headlines_reads_neutral() {
    let memory = Memory::in_memory().unwrap();
    let ledger = Ledger::default();
    let marks = HashMap::new();
    let market = StubMarket;
    let news = RealNews;
    let mut ctx = ctx(&memory, &market, &ledger, &marks);
    ctx.news = Some(&news);

    // RealNews carries BTC and ETH headlines. XMRUSDT is in neither.
    let out = call_named("news", json!({"coin": "XMRUSDT"}), &ctx)
        .await
        .unwrap();

    let sentiment = out.0["reading"]["XMRUSDT"]["sentiment"].as_f64().unwrap();
    assert_eq!(
        sentiment, 0.0,
        "a coin with no news reads neutral, not another coin's reading"
    );
    assert_eq!(out.0["reading"]["XMRUSDT"]["coin"], "XMRUSDT");
}

/// The brain must not receive every macro headline on a coin call: its
/// judgment provider only scored the titles that name the coin.
///
/// `RealNews` carries two headlines (BTC and Ethereum), so an unfiltered
/// payload is 2 and the filtered payload is 1. `StubNews` carries only BTC
/// and would pass either way — do not use it here.
#[tokio::test]
async fn news_returns_only_the_headlines_that_name_the_coin() {
    let memory = Memory::in_memory().unwrap();
    let ledger = Ledger::default();
    let marks = HashMap::new();
    let market = StubMarket;
    let news = RealNews;
    let mut ctx = ctx(&memory, &market, &ledger, &marks);
    ctx.news = Some(&news);

    let out = call_named("news", json!({"coin": "BTCUSDT"}), &ctx)
        .await
        .unwrap();
    let items = out.0["items"].as_array().unwrap();
    assert_eq!(items.len(), 1);
    assert!(items[0]["title"].as_str().unwrap().contains("BTC"));
}

#[tokio::test]
async fn a_coin_with_no_coverage_returns_no_headlines() {
    let memory = Memory::in_memory().unwrap();
    let ledger = Ledger::default();
    let marks = HashMap::new();
    let market = StubMarket;
    let news = RealNews;
    let mut ctx = ctx(&memory, &market, &ledger, &marks);
    ctx.news = Some(&news);

    let out = call_named("news", json!({"coin": "XMRUSDT"}), &ctx)
        .await
        .unwrap();
    assert_eq!(out.0["items"].as_array().unwrap().len(), 0);
    assert_eq!(
        out.0["reading"]["XMRUSDT"]["sentiment"].as_f64().unwrap(),
        0.0
    );
}

#[tokio::test]
async fn the_macro_call_caps_the_headline_list() {
    let memory = Memory::in_memory().unwrap();
    let ledger = Ledger::default();
    let marks = HashMap::new();
    let market = StubMarket;
    let news = RealNews;
    let mut ctx = ctx(&memory, &market, &ledger, &marks);
    ctx.news = Some(&news);

    let out = call_named("news", json!({}), &ctx).await.unwrap();
    assert_eq!(out.0["items"].as_array().unwrap().len(), 2);
    assert_eq!(out.0["item_count"], json!(2));
}

/// A macro feed is every headline in the window — the traced payloads carried
/// 250 of them, 37 KB of titles the Queen never finishes reading. The payload
/// shows eight and states the count.
#[tokio::test]
async fn a_long_macro_feed_is_capped_but_counted() {
    struct ManyNews;

    #[async_trait]
    impl NewsApi for ManyNews {
        async fn headlines(&self) -> Vec<Headline> {
            (0..20)
                .map(|i| Headline {
                    title: format!("Story {i} names bitcoin"),
                    ts: now_secs() - i64::from(i),
                })
                .collect()
        }
        async fn reading(&self, coins: &[String]) -> HashMap<String, NewsReading> {
            autobees::market::rss_news::deterministic_readings(
                &self.headlines().await,
                coins,
                now_secs(),
                24,
            )
        }
    }

    let memory = Memory::in_memory().unwrap();
    let ledger = Ledger::default();
    let marks = HashMap::new();
    let market = StubMarket;
    let news = ManyNews;
    let mut ctx = ctx(&memory, &market, &ledger, &marks);
    ctx.news = Some(&news);

    let out = call_named("news", json!({}), &ctx).await.unwrap();
    assert_eq!(out.0["items"].as_array().unwrap().len(), 8);
    assert_eq!(
        out.0["item_count"],
        json!(20),
        "the count is the reading; the titles are the evidence"
    );
}

#[test]
fn usefulness_means_data_not_success() {
    use autobees::agent::tools::{ToolOutput, returned_data};

    assert!(
        !returned_data(&ToolOutput(
            json!({"items": [], "note": "no news provider"})
        )),
        "an empty feed is a miss even when the call succeeded"
    );
    assert!(!returned_data(&ToolOutput(json!([]))));
    assert!(!returned_data(&ToolOutput(json!(null))));
    assert!(!returned_data(&ToolOutput(json!(""))));

    assert!(returned_data(&ToolOutput(
        json!({"items": [{"title": "x"}]})
    )));
    assert!(returned_data(&ToolOutput(
        json!({"symbol": "BTCUSDT", "rsi": 55.0})
    )));
}

fn trigger_series(interval: &str, closes: &[f64], now_ms: i64) -> Vec<Candle> {
    let bar = match interval {
        "1m" => 60_000,
        "5m" => 300_000,
        _ => 900_000,
    };
    let n = i64::try_from(closes.len()).unwrap_or(i64::MAX);
    closes
        .iter()
        .enumerate()
        .map(|(i, c)| {
            let close = Decimal::try_from(*c).unwrap();
            let i = i64::try_from(i).unwrap_or(i64::MAX);
            Candle {
                open_time: now_ms - (n - i) * bar,
                open: close,
                high: close + Decimal::ONE,
                low: close - Decimal::ONE,
                close,
                volume: Decimal::from(100),
                quote_volume: Decimal::ZERO,
                taker_buy_quote_volume: Decimal::ZERO,
            }
        })
        .collect()
}

#[test]
fn the_trigger_reads_a_cross_on_completed_bars() {
    let now = 1_800_000_000_000;
    let mut closes: Vec<f64> = (0..20).map(|i| 100.0 - f64::from(i)).collect();
    closes.extend((0..20).map(|i| 80.0 + f64::from(i)));
    let trigger =
        autobees::agent::tools::trigger_from(&trigger_series("1m", &closes, now), "1m", now)
            .expect("full series");
    assert!(trigger.up, "ema10 finishes above ema30");
    assert!(
        trigger.cross_age.is_some(),
        "the pair crossed inside the window"
    );
    assert!(trigger.atr_pct.is_some_and(|pct| pct > 0.0));
}

#[test]
fn a_short_trigger_series_is_unknown() {
    let now = 1_800_000_000_000;
    let candles = trigger_series("1m", &[100.0; 20], now);
    assert_eq!(autobees::agent::tools::trigger_from(&candles, "1m", now), None);
}

#[test]
fn a_forming_bar_does_not_move_the_trigger() {
    let now = 1_800_000_000_000;
    let mut closes: Vec<f64> = (0..20).map(|i| 100.0 - f64::from(i)).collect();
    closes.extend((0..20).map(|i| 80.0 + f64::from(i)));
    let mut candles = trigger_series("1m", &closes, now);
    let before = autobees::agent::tools::trigger_from(&candles, "1m", now).expect("reading");
    candles.push(Candle {
        open_time: now,
        open: Decimal::ONE,
        high: Decimal::ONE,
        low: Decimal::ONE,
        close: Decimal::ONE,
        volume: Decimal::ONE,
        quote_volume: Decimal::ZERO,
        taker_buy_quote_volume: Decimal::ZERO,
    });
    assert_eq!(
        autobees::agent::tools::trigger_from(&candles, "1m", now),
        Some(before)
    );
}
