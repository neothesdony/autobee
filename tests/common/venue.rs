//! A local stand-in for the Binance USDⓈ-M REST venue.
//!
//! The live executor is the one component whose contract with the outside
//! world cannot be checked by a unit test of a string builder: it signs, it
//! sequences calls, and it reacts to status codes. This server records every
//! request and answers from a small default table, so a test can assert what
//! the engine actually sent.
//!
//! Overrides are per-path queues: a request pops the front of its path's
//! queue, and the last entry repeats. That is what lets a test script
//! "503 then 200" on one path or "500 forever" on another.
#![allow(dead_code)]

use std::collections::{HashMap, VecDeque};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{Method, StatusCode, Uri};
use axum::response::IntoResponse;
use axum::routing::any;
use axum::{Json, Router};
use serde_json::{Value, json};

#[derive(Clone, Debug)]
pub struct Recorded {
    pub method: String,
    pub path: String,
    /// The raw query string. Read by the recovery tests in Task 3.
    #[allow(dead_code)]
    pub query: String,
    pub body: String,
}

type Reply = (u16, Value);

#[derive(Clone)]
struct Shared {
    log: Arc<Mutex<Vec<Recorded>>>,
    script: Arc<Mutex<HashMap<String, VecDeque<Reply>>>>,
}

pub struct VenueStub {
    addr: SocketAddr,
    shared: Shared,
}

impl VenueStub {
    /// Start the stub. `overrides` are `(path, status, body)` triples, applied
    /// in order per path; everything else answers from the default table.
    pub async fn start(overrides: Vec<(&str, u16, Value)>) -> Self {
        let mut script: HashMap<String, VecDeque<Reply>> = HashMap::new();
        for (path, status, body) in overrides {
            script
                .entry(path.to_string())
                .or_default()
                .push_back((status, body));
        }
        let shared = Shared {
            log: Arc::new(Mutex::new(Vec::new())),
            script: Arc::new(Mutex::new(script)),
        };
        let app = Router::new()
            .fallback(any(handle))
            .with_state(shared.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind the stub venue");
        let addr = listener.local_addr().expect("stub address");
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Self { addr, shared }
    }

    pub fn base(&self) -> String {
        format!("http://{}", self.addr)
    }

    pub fn requests(&self) -> Vec<Recorded> {
        self.shared.log.lock().expect("stub log").clone()
    }
}

async fn handle(
    State(shared): State<Shared>,
    method: Method,
    uri: Uri,
    body: Bytes,
) -> impl IntoResponse {
    let path = uri.path().to_string();
    shared.log.lock().expect("stub log").push(Recorded {
        method: method.to_string(),
        path: path.clone(),
        query: uri.query().unwrap_or("").to_string(),
        body: String::from_utf8_lossy(&body).to_string(),
    });
    let (status, body) = next_reply(&shared, &path);
    (
        StatusCode::from_u16(status).unwrap_or(StatusCode::OK),
        Json(body),
    )
}

fn next_reply(shared: &Shared, path: &str) -> Reply {
    if let Some(queue) = shared.script.lock().expect("stub script").get_mut(path) {
        if queue.len() > 1 {
            if let Some(reply) = queue.pop_front() {
                return reply;
            }
        }
        if let Some(reply) = queue.front() {
            return reply.clone();
        }
    }
    (200, default_body(path))
}

fn default_body(path: &str) -> Value {
    match path {
        "/fapi/v1/time" => json!({ "serverTime": now_ms() }),
        "/fapi/v1/exchangeInfo" => json!({
            "symbols": [{
                "symbol": "BTCUSDT",
                "status": "TRADING",
                "contractType": "PERPETUAL",
                "underlyingType": "COIN",
                "quoteAsset": "USDT",
                "filters": [
                    {"filterType": "MIN_NOTIONAL", "notional": "5"},
                    {"filterType": "LOT_SIZE", "stepSize": "0.001"},
                    {"filterType": "PRICE_FILTER", "tickSize": "0.1"}
                ]
            }]
        }),
        "/fapi/v1/leverageBracket" => json!([{
            "symbol": "BTCUSDT",
            "brackets": [{
                "notionalFloor": 0,
                "notionalCap": 1_000_000,
                "initialLeverage": 20
            }]
        }]),
        "/fapi/v1/leverage" => json!({ "leverage": 5 }),
        "/fapi/v2/account" => json!({
            "totalWalletBalance": "1000",
            "totalUnrealizedProfit": "0",
            "totalMarginBalance": "1000"
        }),
        "/fapi/v2/positionRisk" => json!([{
            "symbol": "BTCUSDT",
            "positionAmt": "10",
            "entryPrice": "100",
            "leverage": "5"
        }]),
        "/fapi/v1/openAlgoOrders" => json!([]),
        "/fapi/v1/order" => json!({
            "orderId": 1,
            "status": "FILLED",
            "executedQty": "10",
            "avgPrice": "100"
        }),
        "/fapi/v1/userTrades" => json!([
            {"commission": "0.04", "commissionAsset": "USDT"}
        ]),
        _ => json!({}),
    }
}

fn now_ms() -> i64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(0))
}
