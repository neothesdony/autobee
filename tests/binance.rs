#![allow(clippy::unreadable_literal)]

use autobees::agent::validate::VenueView;
use autobees::exchange::binance::parse::{
    parse_brackets, parse_exchange_info, parse_funding, parse_klines, parse_mark,
    parse_open_interest, parse_ticker,
};
use autobees::exchange::binance::venue::BinanceVenue;
use autobees::ledger::{Ledger, Position};
use rust_decimal::Decimal;
use serde_json::json;

#[test]
fn klines_parse() {
    let value = json!([[
        1700000000000i64,
        "100.5",
        "101.0",
        "99.5",
        "100.8",
        "12.25",
        1700000059999i64,
        "1234.8",
        42,
        "6.1",
        "700.25",
        "0"
    ]]);
    let candles = parse_klines(&value).unwrap();
    assert_eq!(candles.len(), 1);
    assert_eq!(candles[0].close, Decimal::new(1008, 1));
    assert_eq!(candles[0].volume, Decimal::new(1225, 2));
    assert_eq!(candles[0].quote_volume, Decimal::new(12348, 1));
    assert_eq!(candles[0].taker_buy_quote_volume, Decimal::new(70025, 2));
}

#[test]
fn exchange_info_filters() {
    let value = json!({
        "symbols": [
            {
                "symbol": "BTCUSDT",
                "status": "TRADING",
                "contractType": "PERPETUAL",
                "baseAsset": "BTC",
                "quoteAsset": "USDT",
                "underlyingType": "COIN",
                "filters": [
                    {"filterType": "MIN_NOTIONAL", "notional": "5"},
                    {"filterType": "LOT_SIZE", "stepSize": "0.001"},
                    {"filterType": "PRICE_FILTER", "tickSize": "0.1"}
                ]
            },
            {
                "symbol": "OLDUSDT",
                "status": "SETTLING",
                "contractType": "PERPETUAL",
                "filters": []
            }
        ]
    });
    let instruments = parse_exchange_info(&value).unwrap();
    assert_eq!(instruments.len(), 1);
    assert_eq!(instruments[0].symbol, "BTCUSDT");
    assert_eq!(instruments[0].lot_size, Decimal::new(1, 3));
    assert_eq!(instruments[0].tick_size, Decimal::new(1, 1));
}

#[test]
fn funding_and_open_interest_parse() {
    assert_eq!(
        parse_funding(&json!({"lastFundingRate": "-0.0001"}))
            .unwrap()
            .rate,
        Decimal::new(-1, 4)
    );
    assert_eq!(
        parse_open_interest(&json!({"openInterest": "12345.6"})).unwrap(),
        Decimal::new(123456, 1)
    );
}

#[test]
fn brackets_pick_the_notional_tier() {
    let value = json!([{
        "symbol": "BTCUSDT",
        "brackets": [
            {"notionalFloor": 0, "notionalCap": 50000, "initialLeverage": 125},
            {"notionalFloor": 50000, "notionalCap": 500000, "initialLeverage": 50}
        ]
    }]);
    let brackets = parse_brackets(&value).unwrap();
    let venue = BinanceVenue::new(Vec::new(), brackets);

    assert_eq!(
        venue.bracket_max_leverage("BTCUSDT", Decimal::from(1000)),
        125.0
    );
    assert_eq!(
        venue.bracket_max_leverage("BTCUSDT", Decimal::from(100_000)),
        50.0
    );
}

#[test]
fn venue_reads_position_size_from_ledger() {
    use autobees::agent::validate::VenueView;

    let mut ledger = Ledger::default();
    ledger.positions.insert(
        "BTCUSDT".into(),
        Position {
            symbol: "BTCUSDT".into(),
            side: autobees::exchange::types::Side::Long,
            qty: Decimal::from(2),
            entry: Decimal::from(100),
            leverage: 1.0,
            stop_px: None,
            take_profit_px: None,
        },
    );
    let venue = BinanceVenue::default().with_ledger(&ledger);
    assert_eq!(venue.position_qty("BTCUSDT"), Decimal::from(2));
    // The live venue has no mark to read, so the entry price stands in.
    assert_eq!(venue.position_mark("BTCUSDT"), Decimal::from(100));
    assert_eq!(
        venue.position_side("BTCUSDT"),
        Some(autobees::exchange::types::Side::Long)
    );
}

#[test]
fn round_step_uses_the_venue_step() {
    use autobees::exchange::binance::executor::round_step;
    assert_eq!(
        round_step(Decimal::new(12345, 2), Decimal::new(1, 1)),
        Decimal::new(1234, 1)
    );
    assert_eq!(
        round_step(Decimal::new(5, 3), Decimal::new(1, 3)),
        Decimal::new(5, 3)
    );
    assert_eq!(
        round_step(Decimal::from(7), Decimal::ZERO),
        Decimal::from(7)
    );
}

#[tokio::test]
async fn sim_executor_charges_fees() {
    use autobees::exchange::types::{Executor, OrderReq, Side};
    use autobees::exec::SimExecutor;
    use autobees::ledger::Ledger;
    use std::collections::HashMap;

    let sim = SimExecutor::new(HashMap::from([("BTCUSDT".to_string(), Decimal::from(100))]))
        .with_fee_bps(Decimal::from(4));

    let fill = sim
        .place(OrderReq {
            symbol: "BTCUSDT".into(),
            side: Side::Long,
            notional: Decimal::from(100),
            qty: Decimal::from(1),
            client_order_id: None,
            leverage: 1.0,
            stop_px: None,
            take_profit_px: None,
            reduce_only: false,
        })
        .await
        .unwrap();
    assert_eq!(fill.fee, Decimal::new(4, 2));

    let mut ledger = Ledger {
        cash: Decimal::from(1_000),
        ..Ledger::default()
    };
    ledger.apply_fill(&fill);
    assert_eq!(ledger.cash, Decimal::new(99996, 2));
}

/// The venue rejects a quantity that is not a multiple of its step size, and
/// a position carries far more precision than the venue trades in. Paper must
/// round the same way the live venue does, or paper fills a quantity that
/// live would refuse.
#[tokio::test]
async fn paper_rounds_a_reduction_to_the_venue_step_size() {
    use std::collections::HashMap;

    use autobees::exchange::types::{Executor, OrderReq, Side};
    use autobees::exec::SimExecutor;
    use rust_decimal::Decimal;

    let marks = HashMap::from([("BTCUSDT".to_string(), Decimal::from(100))]);
    let lot_sizes = HashMap::from([("BTCUSDT".to_string(), Decimal::new(1, 3))]);
    let sim = SimExecutor::new(marks)
        .with_fee_bps(Decimal::from(4))
        .with_lot_sizes(lot_sizes);

    let fill = sim
        .place(OrderReq {
            symbol: "BTCUSDT".into(),
            side: Side::Short,
            notional: Decimal::from(6),
            qty: "0.0628696712440265478442974668".parse().unwrap(),
            client_order_id: None,
            leverage: 5.0,
            stop_px: None,
            take_profit_px: None,
            reduce_only: true,
        })
        .await
        .unwrap();

    // 0.062869671244... rounds down to the 0.001 step.
    assert_eq!(fill.qty, Decimal::new(62, 3));
}

/// A protective order is a conditional algo order. `stopPrice` and
/// `closePosition` are not part of `POST /fapi/v1/order`, and the trigger field
/// on the algo endpoint is `triggerPrice`.
#[test]
fn a_protective_order_is_an_algo_order() {
    use autobees::exchange::binance::executor::protective_body;

    let body = protective_body(
        "BTCUSDT",
        autobees::exchange::types::Side::Long,
        "STOP_MARKET",
        Decimal::from(90),
        Decimal::new(1, 1),
        "abpBTC1S",
    )
    .unwrap();

    assert!(body.contains("algoType=CONDITIONAL"), "{body}");
    assert!(body.contains("type=STOP_MARKET"), "{body}");
    assert!(body.contains("triggerPrice=90"), "{body}");
    assert!(body.contains("closePosition=true"), "{body}");
    assert!(body.contains("workingType=MARK_PRICE"), "{body}");
    assert!(body.contains("clientAlgoId=abpBTC1S"), "{body}");
    assert!(!body.contains("stopPrice"), "{body}");
}

/// The account read adopts protection from `openAlgoOrders`, where the
/// trigger lives under `triggerPrice` and the kind under `orderType`.
#[test]
fn open_algo_orders_are_read_as_protection() {
    use autobees::exchange::binance::parse::parse_algo_orders;

    let value = serde_json::json!([
        {"symbol":"ETHUSDT","orderType":"STOP_MARKET","algoStatus":"NEW","triggerPrice":"2700.0"},
        {"symbol":"ETHUSDT","orderType":"TAKE_PROFIT_MARKET","algoStatus":"NEW","triggerPrice":"2400.0"},
        {"symbol":"ETHUSDT","orderType":"STOP_MARKET","algoStatus":"CANCELLED","triggerPrice":"1.0"},
        {"symbol":"BTCUSDT","orderType":"LIMIT","algoStatus":"NEW","triggerPrice":"0"}
    ]);

    let orders = parse_algo_orders(&value).unwrap();

    assert_eq!(orders.len(), 2);
    assert_eq!(orders[0].symbol, "ETHUSDT");
    assert_eq!(orders[0].stop_px, Decimal::from(2700));
    assert_eq!(
        orders[1].kind,
        autobees::exchange::binance::parse::RestingKind::TakeProfit
    );
}

/// A symbol without a size rule cannot be traded. Substituting a default step
/// size is how the live path sends an order the venue rejects for precision.
#[test]
fn exchange_info_skips_symbols_without_size_filters() {
    let value = serde_json::json!({
        "symbols": [
            {
                "symbol": "NOSIZEUSDT",
                "status": "TRADING",
                "contractType": "PERPETUAL",
                "baseAsset": "NOSIZE",
                "quoteAsset": "USDT",
                "underlyingType": "COIN",
                "filters": [{"filterType": "PRICE_FILTER", "tickSize": "0.1"}]
            },
            {
                "symbol": "BTCUSDT",
                "status": "TRADING",
                "contractType": "PERPETUAL",
                "baseAsset": "BTC",
                "quoteAsset": "USDT",
                "underlyingType": "COIN",
                "filters": [
                    {"filterType": "LOT_SIZE", "stepSize": "0.001"},
                    {"filterType": "PRICE_FILTER", "tickSize": "0.1"}
                ]
            }
        ]
    });
    let instruments = parse_exchange_info(&value).unwrap();
    assert_eq!(instruments.len(), 1);
    assert_eq!(instruments[0].symbol, "BTCUSDT");
}

/// Two legs for the same symbol can be minted inside the same millisecond.
/// The sequence keeps their ids distinct, and the result still fits the
/// venue's `^[\.A-Z\:/a-z0-9_-]{1,36}$`.
#[test]
fn protective_ids_are_unique_and_fit_the_venue_rule() {
    use autobees::exchange::binance::executor::protective_client_id;

    let now = 1_700_000_000_000;
    let stop = protective_client_id("BTCUSDT", now, 7, 'S');
    let take_profit = protective_client_id("BTCUSDT", now, 8, 'T');

    assert_ne!(stop, take_profit);
    assert!(stop.starts_with("abpBTCUSDT"), "{stop}");
    assert!(stop.len() <= 36, "{}", stop.len());
    assert!(take_profit.len() <= 36, "{}", take_profit.len());
}

#[test]
fn the_24hr_ticker_has_no_mark() {
    let t = parse_ticker(&json!({"lastPrice": "100.5"})).unwrap();
    assert_eq!(t.mark, None);
}

#[test]
fn the_premium_index_carries_the_mark() {
    assert_eq!(
        parse_mark(&json!({"markPrice": "100.25", "indexPrice": "100.1"})),
        Some(Decimal::new(10025, 2))
    );
    assert_eq!(
        parse_mark(&json!({"indexPrice": "100.1"})),
        Some(Decimal::new(1001, 1))
    );
    assert_eq!(parse_mark(&json!({})), None);
}

#[test]
fn exchange_info_filters_non_coin_and_non_usdt_instruments() {
    let value = json!({
        "symbols": [
            {
                "symbol": "BTCUSDT",
                "status": "TRADING",
                "contractType": "PERPETUAL",
                "baseAsset": "BTC",
                "quoteAsset": "USDT",
                "underlyingType": "COIN",
                "filters": [
                    {"filterType": "MIN_NOTIONAL", "notional": "5"},
                    {"filterType": "LOT_SIZE", "stepSize": "0.001"},
                    {"filterType": "PRICE_FILTER", "tickSize": "0.1"}
                ]
            },
            {
                "symbol": "NVDAUSDT",
                "status": "TRADING",
                "contractType": "PERPETUAL",
                "baseAsset": "NVDA",
                "quoteAsset": "USDT",
                "underlyingType": "EQUITY",
                "filters": [
                    {"filterType": "MIN_NOTIONAL", "notional": "5"},
                    {"filterType": "LOT_SIZE", "stepSize": "0.001"},
                    {"filterType": "PRICE_FILTER", "tickSize": "0.01"}
                ]
            },
            {
                "symbol": "BTCFDUSD",
                "status": "TRADING",
                "contractType": "PERPETUAL",
                "baseAsset": "BTC",
                "quoteAsset": "FDUSD",
                "underlyingType": "COIN",
                "filters": [
                    {"filterType": "MIN_NOTIONAL", "notional": "5"},
                    {"filterType": "LOT_SIZE", "stepSize": "0.001"},
                    {"filterType": "PRICE_FILTER", "tickSize": "0.01"}
                ]
            },
            {
                "symbol": "SETTLEUSDT",
                "status": "SETTLING",
                "contractType": "PERPETUAL",
                "baseAsset": "SETTLE",
                "quoteAsset": "USDT",
                "underlyingType": "COIN",
                "filters": [
                    {"filterType": "MIN_NOTIONAL", "notional": "5"},
                    {"filterType": "LOT_SIZE", "stepSize": "0.001"},
                    {"filterType": "PRICE_FILTER", "tickSize": "0.01"}
                ]
            }
        ]
    });
    let instruments = parse_exchange_info(&value).unwrap();
    assert_eq!(instruments.len(), 1);
    assert_eq!(instruments[0].symbol, "BTCUSDT");
    assert_eq!(instruments[0].underlying_type, "COIN");
    assert_eq!(instruments[0].quote_asset, "USDT");
    assert_eq!(instruments[0].status, "TRADING");
}

#[test]
fn exchange_info_fails_closed_on_missing_underlying_type() {
    let value = json!({
        "symbols": [{
            "symbol": "ABCUSDT",
            "status": "TRADING",
            "contractType": "PERPETUAL",
            "quoteAsset": "USDT",
            "filters": [
                {"filterType": "MIN_NOTIONAL", "notional": "5"},
                {"filterType": "LOT_SIZE", "stepSize": "0.001"},
                {"filterType": "PRICE_FILTER", "tickSize": "0.01"}
            ]
        }]
    });
    assert!(parse_exchange_info(&value).unwrap().is_empty());
}
