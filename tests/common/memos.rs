//! Worker-memo fixtures for the evidence gate.
#![allow(dead_code)]

use std::collections::HashMap;

use autobees::agent::workers::WorkerMemo;
use rust_decimal::Decimal;

fn memo(name: &str, coin: &str, numbers: HashMap<String, f64>) -> WorkerMemo {
    WorkerMemo {
        name: name.into(),
        findings: String::new(),
        numbers,
        confidence: 1.0,
        missing: false,
        tokens: 0,
        cost: Decimal::ZERO,
        coin: coin.into(),
    }
}

#[must_use]
pub fn structure_memo(coin: &str, trend: f64, setup: f64) -> WorkerMemo {
    memo(
        "price-structure",
        coin,
        HashMap::from([("trend".into(), trend), ("setup".into(), setup)]),
    )
}

#[must_use]
pub fn structure_memo_with_range(coin: &str, trend: f64, setup: f64, range: f64) -> WorkerMemo {
    let mut m = structure_memo(coin, trend, setup);
    m.numbers.insert("range_pos_1h".into(), range);
    m
}

#[must_use]
pub fn news_memo(coin: &str, sentiment: f64) -> WorkerMemo {
    memo(
        "flow",
        coin,
        HashMap::from([("news_sentiment".into(), sentiment)]),
    )
}

#[must_use]
pub fn oi_memo(coin: &str, sign: f64) -> WorkerMemo {
    memo(
        "positioning",
        coin,
        HashMap::from([("oi_delta_sign".into(), sign)]),
    )
}
