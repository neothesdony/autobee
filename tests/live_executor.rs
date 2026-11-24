//! The live executor's behaviour against a venue, observed at the wire.
//!
//! Every test here drives `BinanceExecutor` against `VenueStub` rather than a
//! mock: the subject is the exact request the engine sends and the exact
//! response it tolerates.

mod common;

use std::sync::Arc;

use autobees::exchange::binance::BinanceExecutor;
use autobees::exchange::binance::sign::{ApiKeyType, RequestSigner};
use autobees::exchange::rate_limit::RateLimiter;
use autobees::exchange::types::{ExchangeError, Executor, OrderReq, Side};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use common::venue::VenueStub;
use ed25519_dalek::pkcs8::EncodePrivateKey as _;
use ed25519_dalek::{Signature, SigningKey, Verifier as _};
use percent_encoding::percent_decode_str;
use rsa::pkcs8::LineEnding;
use rust_decimal::Decimal;

/// One construction helper for every test in this file, so a signature change
/// lands here once.
fn executor_for(stub: &VenueStub) -> BinanceExecutor {
    BinanceExecutor::with_limiter(
        stub.base(),
        "key",
        RequestSigner::hmac("secret"),
        "isolated",
        Arc::new(RateLimiter::unlimited()),
        std::collections::HashMap::new(),
    )
}

fn entry_order() -> OrderReq {
    OrderReq {
        symbol: "BTCUSDT".into(),
        side: Side::Long,
        notional: Decimal::from(1_000),
        qty: Decimal::from(10),
        client_order_id: Some("ab7-0".into()),
        leverage: 5.0,
        stop_px: None,
        take_profit_px: None,
        reduce_only: false,
    }
}

#[allow(dead_code)] // used by the recovery test in Task 3
fn order_with_id(id: &str) -> OrderReq {
    OrderReq {
        client_order_id: Some(id.into()),
        ..entry_order()
    }
}

fn reduce_only_order(qty: Decimal) -> OrderReq {
    OrderReq {
        symbol: "BTCUSDT".into(),
        side: Side::Short,
        notional: qty * Decimal::from(100),
        qty,
        client_order_id: Some("ab7-1".into()),
        leverage: 5.0,
        stop_px: None,
        take_profit_px: None,
        reduce_only: true,
    }
}

/// An entry is a base quantity, not a quote amount: the venue's MARKET order
/// takes `quantity`, and a `quoteOrderQty` is not part of the request at all.
#[tokio::test]
async fn a_market_entry_is_a_quantity_order() {
    let stub = VenueStub::start(vec![]).await;
    let exec = executor_for(&stub);

    let fill = exec.place(entry_order()).await.unwrap();

    let order = stub
        .requests()
        .into_iter()
        .find(|r| r.method == "POST" && r.path == "/fapi/v1/order")
        .expect("an order was posted");
    assert!(order.body.contains("type=MARKET"), "{}", order.body);
    assert!(order.body.contains("quantity=10"), "{}", order.body);
    assert!(
        order.body.contains("newClientOrderId=ab7-0"),
        "{}",
        order.body
    );
    assert!(
        order.body.contains("newOrderRespType=RESULT"),
        "{}",
        order.body
    );
    assert!(!order.body.contains("quoteOrderQty"), "{}", order.body);
    assert_eq!(fill.qty, Decimal::from(10));
    assert_eq!(fill.price, Decimal::from(100));
    assert_eq!(fill.fee, Decimal::new(4, 2));
    let trades = stub
        .requests()
        .into_iter()
        .filter(|r| r.path == "/fapi/v1/userTrades")
        .count();
    assert_eq!(trades, 1, "a priced ack must not read the trades");
}

/// A `5xx` is not a refusal: the matching engine may have taken the order.
/// The engine must ask the venue what happened before it decides anything.
#[tokio::test]
async fn a_5xx_after_the_order_was_sent_is_looked_up_not_resent() {
    let stub = VenueStub::start(vec![
        (
            "/fapi/v1/order",
            503,
            serde_json::json!({"msg": "unavailable"}),
        ),
        (
            "/fapi/v1/order",
            200,
            serde_json::json!({
                "orderId": 9, "status": "FILLED", "executedQty": "10", "avgPrice": "100"
            }),
        ),
    ])
    .await;
    let exec = executor_for(&stub);

    let fill = exec.place(order_with_id("ab7-1")).await.unwrap();

    let calls: Vec<_> = stub
        .requests()
        .into_iter()
        .filter(|r| r.path == "/fapi/v1/order")
        .collect();
    assert_eq!(calls.len(), 2, "one order, one lookup: {calls:?}");
    assert_eq!(calls[0].method, "POST");
    assert_eq!(calls[1].method, "GET");
    assert!(
        calls[1].query.contains("origClientOrderId=ab7-1"),
        "{}",
        calls[1].query
    );
    assert_eq!(fill.qty, Decimal::from(10));
}

/// The placement acknowledgement no longer carries `avgPrice`. The read
/// endpoint does, and a fill that is only missing its price must be read back
/// instead of being rejected before the protective legs are placed.
#[tokio::test]
async fn a_filled_order_without_an_ack_price_is_read_back() {
    let stub = VenueStub::start(vec![
        (
            "/fapi/v1/order",
            200,
            serde_json::json!({
                "orderId": 7,
                "status": "FILLED",
                "clientOrderId": "ab7-0",
                "executedQty": "10",
                "price": "0.0000"
            }),
        ),
        (
            "/fapi/v1/order",
            200,
            serde_json::json!({
                "orderId": 7,
                "status": "FILLED",
                "executedQty": "10",
                "avgPrice": "100"
            }),
        ),
    ])
    .await;
    let exec = executor_for(&stub);

    let fill = exec.place(entry_order()).await.unwrap();

    let calls: Vec<_> = stub
        .requests()
        .into_iter()
        .filter(|r| r.path == "/fapi/v1/order")
        .collect();
    assert_eq!(calls.len(), 2, "one order, one lookup: {calls:?}");
    assert_eq!(calls[0].method, "POST");
    assert_eq!(calls[1].method, "GET");
    assert!(
        calls[1].query.contains("origClientOrderId=ab7-0"),
        "{}",
        calls[1].query
    );
    assert_eq!(fill.qty, Decimal::from(10));
    assert_eq!(fill.price, Decimal::from(100));
}

/// Both the acknowledgement and the order read can omit a price. The trade
/// rows are the venue's own execution record, so they price the fill; the
/// same rows then supply the commission.
#[tokio::test]
async fn an_ack_and_a_read_without_a_price_are_priced_from_the_trade_rows() {
    let stub = VenueStub::start(vec![
        (
            "/fapi/v1/order",
            200,
            serde_json::json!({
                "orderId": 7, "status": "FILLED",
                "executedQty": "10", "price": "0.0000"
            }),
        ),
        (
            "/fapi/v1/userTrades",
            200,
            serde_json::json!([
                {"orderId": 7, "qty": "4", "price": "100",
                 "commission": "0.02", "commissionAsset": "USDT"},
                {"orderId": 7, "qty": "6", "price": "101",
                 "commission": "0.03", "commissionAsset": "USDT"}
            ]),
        ),
    ])
    .await;
    let exec = executor_for(&stub);

    let fill = exec.place(entry_order()).await.unwrap();

    assert_eq!(fill.qty, Decimal::from(10));
    assert_eq!(fill.price, Decimal::new(1006, 1));
    assert_eq!(fill.fee, Decimal::new(5, 2));
    let trades: Vec<_> = stub
        .requests()
        .into_iter()
        .filter(|r| r.path == "/fapi/v1/userTrades")
        .collect();
    assert_eq!(trades.len(), 2, "one price read, one commission read");
    assert!(trades[0].query.contains("orderId=7"), "{}", trades[0].query);
}

/// A failed order read is not a failed fill: the acknowledgement already said
/// the order filled, so the trade rows still price it.
#[tokio::test]
async fn a_failed_order_read_still_prices_the_fill_from_the_trades() {
    let stub = VenueStub::start(vec![
        (
            "/fapi/v1/order",
            200,
            serde_json::json!({
                "orderId": 7, "status": "FILLED",
                "executedQty": "10", "price": "0.0000"
            }),
        ),
        (
            "/fapi/v1/order",
            503,
            serde_json::json!({"msg": "unavailable"}),
        ),
        (
            "/fapi/v1/userTrades",
            200,
            serde_json::json!([
                {"orderId": 7, "qty": "10", "price": "100",
                 "commission": "0.04", "commissionAsset": "USDT"}
            ]),
        ),
    ])
    .await;
    let exec = executor_for(&stub);

    let fill = exec.place(entry_order()).await.unwrap();

    assert_eq!(fill.price, Decimal::from(100));
    let orders: Vec<_> = stub
        .requests()
        .into_iter()
        .filter(|r| r.path == "/fapi/v1/order")
        .collect();
    assert_eq!(orders.len(), 2, "one order, one failed read: {orders:?}");
    assert_eq!(orders[0].method, "POST");
    assert_eq!(orders[1].method, "GET");
}

/// The order's executed quantity is authoritative. The trade rows price the
/// fill; they do not resize it, or a stale row would book a position larger
/// than the order placed.
#[tokio::test]
async fn the_orders_quantity_wins_over_the_trade_rows() {
    let stub = VenueStub::start(vec![
        (
            "/fapi/v1/order",
            200,
            serde_json::json!({
                "orderId": 7, "status": "FILLED",
                "executedQty": "6", "price": "0.0000"
            }),
        ),
        (
            "/fapi/v1/userTrades",
            200,
            serde_json::json!([
                {"orderId": 7, "qty": "4", "price": "100",
                 "commission": "0.02", "commissionAsset": "USDT"},
                {"orderId": 7, "qty": "6", "price": "101",
                 "commission": "0.03", "commissionAsset": "USDT"}
            ]),
        ),
    ])
    .await;
    let exec = executor_for(&stub);

    let fill = exec.place(entry_order()).await.unwrap();

    assert_eq!(fill.qty, Decimal::from(6), "the order's quantity is used");
    assert_eq!(fill.price, Decimal::new(1006, 1), "the rows price it");
}

/// A `FILLED` acknowledgement with no executed quantity is still a fill. The
/// order read and, when that is also empty, the trade rows supply the number.
#[tokio::test]
async fn a_filled_ack_with_no_executed_quantity_is_priced_from_the_trades() {
    let stub = VenueStub::start(vec![
        (
            "/fapi/v1/order",
            200,
            serde_json::json!({
                "orderId": 7, "status": "FILLED",
                "executedQty": "0", "price": "0.0000"
            }),
        ),
        (
            "/fapi/v1/userTrades",
            200,
            serde_json::json!([
                {"orderId": 7, "qty": "10", "price": "100",
                 "commission": "0.04", "commissionAsset": "USDT"}
            ]),
        ),
    ])
    .await;
    let exec = executor_for(&stub);

    let fill = exec.place(entry_order()).await.unwrap();

    assert_eq!(fill.qty, Decimal::from(10));
    assert_eq!(fill.price, Decimal::from(100));
}

/// The last resort is the order's trade rows. When even they are empty, the
/// fill is unbookable and must be reported as such: a fill is not a rejection.
#[tokio::test]
async fn a_fill_no_source_can_price_is_a_typed_outcome() {
    let stub = VenueStub::start(vec![
        (
            "/fapi/v1/order",
            200,
            serde_json::json!({
                "orderId": 7, "status": "FILLED",
                "executedQty": "10", "price": "0.0000"
            }),
        ),
        ("/fapi/v1/userTrades", 200, serde_json::json!([])),
    ])
    .await;
    let exec = executor_for(&stub);

    let err = exec.place(entry_order()).await.unwrap_err();

    match err {
        ExchangeError::FilledWithoutPrice {
            symbol,
            qty,
            status,
        } => {
            assert_eq!(symbol, "BTCUSDT");
            assert_eq!(qty, Decimal::from(10));
            assert_eq!(status, "FILLED");
        }
        other => panic!("expected FilledWithoutPrice, got {other:?}"),
    }
}
/// A reduction sends the exact position quantity, rounded down to the venue's
/// step, and is marked reduce-only so a fill cannot flip the book.
#[tokio::test]
async fn a_reduction_is_reduce_only_and_rounded_to_the_step() {
    let stub = VenueStub::start(vec![]).await;
    let exec = executor_for(&stub);

    exec.place(reduce_only_order(
        "0.0628696712440265478442974668".parse().unwrap(),
    ))
    .await
    .unwrap();

    let order = stub
        .requests()
        .into_iter()
        .find(|r| r.method == "POST" && r.path == "/fapi/v1/order")
        .expect("an order was posted");
    assert!(order.body.contains("quantity=0.062"), "{}", order.body);
    assert!(order.body.contains("reduceOnly=true"), "{}", order.body);
    assert!(!order.body.contains("quoteOrderQty"), "{}", order.body);
}

/// Exiting a position must not ask the venue to move its leverage: the exit
/// would then spend three signed calls and can be refused by a margin rule
/// the exit did not need to touch.
#[tokio::test]
async fn a_reduce_only_order_never_changes_leverage() {
    let stub = VenueStub::start(vec![]).await;
    let exec = executor_for(&stub);

    exec.place(reduce_only_order(Decimal::from(10)))
        .await
        .unwrap();

    let paths: Vec<_> = stub.requests().into_iter().map(|r| r.path).collect();
    assert!(!paths.iter().any(|p| p == "/fapi/v1/leverage"), "{paths:?}");
    assert!(
        !paths.iter().any(|p| p == "/fapi/v1/marginType"),
        "{paths:?}"
    );
    assert!(paths.iter().any(|p| p == "/fapi/v1/order"), "{paths:?}");
}

/// An entry still prepares the symbol: isolated margin and the requested
/// leverage are part of opening a position, not of leaving one.
#[tokio::test]
async fn an_entry_still_prepares_the_symbol() {
    let stub = VenueStub::start(vec![]).await;
    let exec = executor_for(&stub);

    exec.place(entry_order()).await.unwrap();

    let paths: Vec<_> = stub.requests().into_iter().map(|r| r.path).collect();
    assert!(
        paths.iter().any(|p| p == "/fapi/v1/marginType"),
        "{paths:?}"
    );
    assert!(paths.iter().any(|p| p == "/fapi/v1/leverage"), "{paths:?}");
}

/// Protection is cancelled and replaced in one place, and the replacement
/// goes to the algo endpoint. Cancel-before-place is deliberate: the engine
/// never trusts a stale close-all order.
#[tokio::test]
async fn a_sync_cancels_then_places_both_legs() {
    let stub = VenueStub::start(vec![]).await;
    let exec = executor_for(&stub);

    exec.sync_protection(
        "BTCUSDT",
        Side::Long,
        Decimal::from(10),
        Some(Decimal::from(90)),
        Some(Decimal::from(120)),
    )
    .await
    .unwrap();

    let requests = stub.requests();
    let cancel = requests
        .iter()
        .position(|r| r.method == "DELETE" && r.path == "/fapi/v1/algoOpenOrders")
        .expect("cancel first");
    let first_post = requests
        .iter()
        .position(|r| r.method == "POST" && r.path == "/fapi/v1/algoOrder")
        .expect("a leg was placed");
    assert!(cancel < first_post);
    let legs: Vec<_> = requests
        .iter()
        .filter(|r| r.path == "/fapi/v1/algoOrder")
        .collect();
    assert_eq!(legs.len(), 2, "{legs:?}");
    assert!(
        legs[0].body.contains("type=STOP_MARKET"),
        "{}",
        legs[0].body
    );
    assert!(
        legs[1].body.contains("type=TAKE_PROFIT_MARKET"),
        "{}",
        legs[1].body
    );
    assert_ne!(legs[0].body, legs[1].body);
}

/// If the stop leg cannot be placed, the position must not be left naked.
/// The executor closes it reduce-only and says so.
#[tokio::test]
async fn a_stop_that_cannot_be_placed_flattens_the_position() {
    let stub = VenueStub::start(vec![(
        "/fapi/v1/algoOrder",
        400,
        serde_json::json!({"code": -1102, "msg": "bad parameter"}),
    )])
    .await;
    let exec = executor_for(&stub);

    let err = exec
        .sync_protection(
            "BTCUSDT",
            Side::Long,
            Decimal::from(10),
            Some(Decimal::from(90)),
            None,
        )
        .await
        .unwrap_err();
    assert!(err.to_string().contains("stop"), "{err}");

    let close = stub
        .requests()
        .into_iter()
        .filter(|r| r.method == "POST" && r.path == "/fapi/v1/order")
        .find(|r| r.body.contains("reduceOnly=true"))
        .expect("the position was closed");
    assert!(close.body.contains("quantity=10"), "{}", close.body);
}

/// A take profit is protection the position can live without. Losing that leg
/// must not turn a protected position into a closed one.
#[tokio::test]
async fn a_take_profit_that_cannot_be_placed_does_not_close_the_position() {
    let stub = VenueStub::start(vec![
        ("/fapi/v1/algoOrder", 200, serde_json::json!({"algoId": 1})),
        (
            "/fapi/v1/algoOrder",
            400,
            serde_json::json!({"code": -1102}),
        ),
    ])
    .await;
    let exec = executor_for(&stub);

    exec.sync_protection(
        "BTCUSDT",
        Side::Long,
        Decimal::from(10),
        Some(Decimal::from(90)),
        Some(Decimal::from(120)),
    )
    .await
    .unwrap();

    assert!(
        !stub
            .requests()
            .iter()
            .any(|r| r.path == "/fapi/v1/order" && r.body.contains("reduceOnly=true"))
    );
}

/// A server-side failure is worth one more try, and the retry must not place a
/// second stop: the id is checked against the venue's open algo orders first.
#[tokio::test]
async fn a_transient_stop_failure_is_retried_before_escalating() {
    let stub = VenueStub::start(vec![
        (
            "/fapi/v1/algoOrder",
            503,
            serde_json::json!({"msg": "unavailable"}),
        ),
        ("/fapi/v1/algoOrder", 200, serde_json::json!({"algoId": 2})),
    ])
    .await;
    let exec = executor_for(&stub);

    exec.sync_protection(
        "BTCUSDT",
        Side::Long,
        Decimal::from(10),
        Some(Decimal::from(90)),
        None,
    )
    .await
    .unwrap();

    let posts = stub
        .requests()
        .into_iter()
        .filter(|r| r.method == "POST" && r.path == "/fapi/v1/algoOrder")
        .count();
    assert_eq!(posts, 2, "one failure, one successful retry");
    assert!(
        !stub
            .requests()
            .iter()
            .any(|r| r.path == "/fapi/v1/order" && r.body.contains("reduceOnly=true"))
    );
}

/// A guessed lot size is how a close gets rejected for precision after the
/// decision and the journal both said it was fine. If the instrument cannot be
/// resolved, no order is sent.
#[tokio::test]
async fn an_unknown_lot_size_refuses_the_order() {
    let stub = VenueStub::start(vec![(
        "/fapi/v1/exchangeInfo",
        500,
        serde_json::json!({"msg": "down"}),
    )])
    .await;
    let exec = executor_for(&stub);

    let err = exec.place(entry_order()).await.unwrap_err();

    assert!(err.to_string().contains("lot"), "{err}");
    assert!(
        !stub.requests().iter().any(|r| r.path == "/fapi/v1/order"),
        "no order may be sent on a guessed lot size"
    );
}

/// A cancel that fails transiently must be retried before the new legs go on:
/// a stale close-all order left resting would fire against a future position.
#[tokio::test]
async fn a_transient_cancel_failure_is_retried_before_placing() {
    let stub = VenueStub::start(vec![
        (
            "/fapi/v1/algoOpenOrders",
            503,
            serde_json::json!({"msg": "unavailable"}),
        ),
        (
            "/fapi/v1/algoOpenOrders",
            200,
            serde_json::json!({"code": 200, "msg": "done"}),
        ),
    ])
    .await;
    let exec = executor_for(&stub);

    exec.sync_protection(
        "BTCUSDT",
        Side::Long,
        Decimal::from(10),
        Some(Decimal::from(90)),
        None,
    )
    .await
    .unwrap();

    let requests = stub.requests();
    let deletes = requests
        .iter()
        .filter(|r| r.method == "DELETE" && r.path == "/fapi/v1/algoOpenOrders")
        .count();
    assert_eq!(deletes, 2, "one failure, one successful retry");
    assert!(
        requests
            .iter()
            .any(|r| r.method == "POST" && r.path == "/fapi/v1/algoOrder")
    );
}

/// The account read must adopt the stop that is actually resting as an algo
/// order, or a restart protects the position with a level nobody placed.
#[tokio::test]
async fn the_account_adopts_the_resting_algo_stop() {
    let stub = VenueStub::start(vec![(
        "/fapi/v1/openAlgoOrders",
        200,
        serde_json::json!([{
            "symbol": "BTCUSDT",
            "orderType": "STOP_MARKET",
            "algoStatus": "NEW",
            "triggerPrice": "90.0",
            "closePosition": true
        }]),
    )])
    .await;
    let exec = executor_for(&stub);

    let account = exec.account().await.unwrap().unwrap();

    assert_eq!(account.positions.len(), 1);
    assert_eq!(account.positions[0].symbol, "BTCUSDT");
    assert_eq!(account.positions[0].stop_px, Some(Decimal::from(90)));
    assert!(
        stub.requests()
            .iter()
            .any(|r| r.path == "/fapi/v1/openAlgoOrders")
    );
}

/// A duplicate client id means the leg the engine thought it had lost is
/// already resting. Escalating that into a close would flatten a protected
/// position.
/// A self-generated key signs the exact query the venue receives, base64
/// encoded. Verifying the recorded request catches an executor that still
/// reaches for the HMAC helper or forgets to send the signature.
#[tokio::test]
async fn an_ed25519_request_carries_a_verifiable_signature() {
    let stub = VenueStub::start(vec![(
        "/fapi/v1/positionSide/dual",
        200,
        serde_json::json!({"dualSidePosition": false}),
    )])
    .await;
    let key = SigningKey::from_bytes(&[11_u8; 32]);
    let pem = key.to_pkcs8_pem(LineEnding::LF).expect("encode test key");
    let signer =
        RequestSigner::from_type(ApiKeyType::Ed25519, &pem).expect("ed25519 request signer");
    let exec = BinanceExecutor::with_limiter(
        stub.base(),
        "key",
        signer,
        "isolated",
        Arc::new(RateLimiter::unlimited()),
        std::collections::HashMap::new(),
    );

    exec.ensure_tradeable().await.expect("one-way account");

    let request = stub
        .requests()
        .into_iter()
        .find(|r| r.path == "/fapi/v1/positionSide/dual")
        .expect("dual-side request");
    let (query, encoded) = request
        .query
        .rsplit_once("&signature=")
        .expect("signed query");
    let encoded = percent_decode_str(encoded)
        .decode_utf8()
        .expect("base64 text");
    let bytes = BASE64.decode(encoded.as_bytes()).expect("signature bytes");
    let signature = Signature::from_slice(&bytes).expect("signature length");
    key.verifying_key()
        .verify(query.as_bytes(), &signature)
        .expect("signature verifies against the public key");
}

#[tokio::test]
async fn a_duplicate_algo_id_is_treated_as_a_placed_leg() {
    let stub = VenueStub::start(vec![(
        "/fapi/v1/algoOrder",
        400,
        serde_json::json!({"code": -4116, "msg": "ClientOrderId is duplicated."}),
    )])
    .await;
    let exec = executor_for(&stub);

    exec.sync_protection(
        "BTCUSDT",
        Side::Long,
        Decimal::from(10),
        Some(Decimal::from(90)),
        None,
    )
    .await
    .unwrap();

    assert!(
        !stub
            .requests()
            .iter()
            .any(|r| r.path == "/fapi/v1/order" && r.body.contains("reduceOnly=true")),
        "a duplicate id is not a reason to close the position"
    );
}

/// A page of `/fapi/v1/userTrades` is not the newest page: `limit` truncates
/// an ascending-by-id record from its oldest row, so a read bounded only by
/// `limit` can be entirely older than the window being asked about. The read
/// must page forward until the window is covered.
#[tokio::test]
async fn fills_since_pages_past_history_that_predates_the_window() {
    let now = chrono::Utc::now().timestamp_millis();
    let page: Vec<serde_json::Value> = (0..1000)
        .map(|i| {
            serde_json::json!({
                "id": 100 + i,
                "symbol": "BTCUSDT", "side": "SELL", "qty": "0.01",
                "price": "60000.0", "commission": "0.01", "commissionAsset": "USDT",
                "time": now - 7_200_000 + i,
            })
        })
        .collect();
    let stub = VenueStub::start(vec![
        ("/fapi/v1/userTrades", 200, serde_json::json!(page)),
        (
            "/fapi/v1/userTrades",
            200,
            serde_json::json!([
                {
                    "id": 2000, "symbol": "BTCUSDT", "side": "BUY", "qty": "0.5",
                    "price": "61000.0", "commission": "0.03", "commissionAsset": "USDT",
                    "time": now - 60_000
                },
                {
                    "id": 2001, "symbol": "BTCUSDT", "side": "BUY", "qty": "0.4",
                    "price": "61100.0", "commission": "0.02", "commissionAsset": "USDT",
                    "time": now - 1_000
                }
            ]),
        ),
    ])
    .await;
    let exec = executor_for(&stub);

    let fills = exec.fills_since("BTCUSDT", now - 3_600_000).await.unwrap();

    assert_eq!(
        fills.len(),
        2,
        "only the fills inside the window: {fills:?}"
    );
    assert_eq!(fills[0].qty, Decimal::new(5, 1));
    assert_eq!(fills[1].ts_ms, now - 1_000);
    let reads: Vec<_> = stub
        .requests()
        .into_iter()
        .filter(|r| r.path == "/fapi/v1/userTrades")
        .collect();
    assert_eq!(reads.len(), 2, "one full page, then the next");
    assert!(
        reads[0]
            .query
            .contains(&format!("startTime={}", now - 3_600_000)),
        "the first read names the window: {}",
        reads[0].query
    );
    assert!(
        reads[1].query.contains("fromId=1099"),
        "the second read continues past the first page: {}",
        reads[1].query
    );
}

/// The incident: every poll returns the same old page, which never reaches
/// the window. The honest answer is "no such fill", not the newest row of
/// that page — and the read must not loop forever on a page that repeats.
#[tokio::test]
async fn a_history_that_never_reaches_the_window_yields_no_fill() {
    let now = chrono::Utc::now().timestamp_millis();
    let stale_page: Vec<serde_json::Value> = (0..10)
        .map(|i| {
            serde_json::json!({
                "id": 879_319_881 + i,
                "symbol": "HYPEUSDT", "side": "BUY", "qty": "0.09",
                "price": "67.152", "commission": "0.003", "commissionAsset": "USDT",
                "time": now - 9_600_000,
            })
        })
        .collect();
    let stub = VenueStub::start(vec![(
        "/fapi/v1/userTrades",
        200,
        serde_json::json!(stale_page),
    )])
    .await;
    let exec = executor_for(&stub);

    let fills = exec.fills_since("HYPEUSDT", now - 3_600_000).await.unwrap();

    assert!(
        fills.is_empty(),
        "a fill older than the window is not the window's fill: {fills:?}"
    );
    assert_eq!(
        stub.requests()
            .iter()
            .filter(|r| r.path == "/fapi/v1/userTrades")
            .count(),
        1,
        "a short page ends the read"
    );
}

/// A request that never reaches the venue has to say why. The client's own
/// text — "error sending request for url (…)" — is identical for a refused
/// connect, a DNS failure and a TLS handshake, so the cause chain is the only
/// part that names the fault.
#[tokio::test]
async fn a_transport_failure_carries_the_cause() {
    // A port nothing listens on: the connect is refused, not timed out.
    let exec = BinanceExecutor::with_limiter(
        "http://127.0.0.1:1".to_string(),
        "key",
        RequestSigner::hmac("secret"),
        "isolated",
        Arc::new(RateLimiter::unlimited()),
        std::collections::HashMap::new(),
    );

    let err = exec
        .ensure_tradeable()
        .await
        .expect_err("nothing listens on port 1");

    assert!(
        matches!(err, ExchangeError::Transport(_) | ExchangeError::Timeout(_)),
        "a refused connect is not the venue refusing the account: {err:?}"
    );
    let text = err.to_string();
    assert!(
        text.contains("positionSide/dual"),
        "the failing call is named: {text}"
    );
    assert!(
        text.to_lowercase().contains("connection refused")
            || text.to_lowercase().contains("tcp connect error"),
        "the cause chain is part of the message: {text}"
    );
}
