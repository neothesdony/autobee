use std::collections::HashMap;

use rust_decimal::Decimal;
use serde_json::Value;

use crate::exchange::types::{Candle, Funding, Instrument, Ticker};

fn dec(value: &Value) -> Result<Decimal, String> {
    value
        .as_str()
        .ok_or_else(|| format!("expected decimal string, got {value}"))?
        .parse::<Decimal>()
        .map_err(|e| format!("bad decimal {value}: {e}"))
}

/// `/fapi/v1/klines` rows: [openTime, open, high, low, close, volume, closeTime, ...].
pub fn parse_klines(value: &Value) -> Result<Vec<Candle>, String> {
    let rows = value.as_array().ok_or("klines: not an array")?;
    rows.iter()
        .map(|row| {
            let row = row.as_array().ok_or("kline: not an array")?;
            let open_time = row
                .first()
                .and_then(Value::as_i64)
                .ok_or("kline: missing open time")?;
            Ok(Candle {
                open_time,
                open: dec(&row[1])?,
                high: dec(&row[2])?,
                low: dec(&row[3])?,
                close: dec(&row[4])?,
                volume: dec(&row[5])?,
            })
        })
        .collect()
}

/// `/fapi/v1/exchangeInfo` → the symbols we can actually trade, with filters.
pub fn parse_exchange_info(value: &Value) -> Result<Vec<Instrument>, String> {
    let symbols = value["symbols"]
        .as_array()
        .ok_or("exchangeInfo: no symbols")?;
    let mut out = Vec::new();
    for symbol in symbols {
        let Some(name) = symbol["symbol"].as_str() else {
            continue;
        };
        if symbol["status"].as_str() != Some("TRADING") {
            continue;
        }
        if symbol["contractType"].as_str() != Some("PERPETUAL") {
            continue;
        }
        let filters = symbol["filters"].as_array().cloned().unwrap_or_default();
        let find = |kind: &str| {
            filters
                .iter()
                .find(|f| f["filterType"].as_str() == Some(kind))
        };
        let min_notional = find("MIN_NOTIONAL")
            .and_then(|f| f["notional"].as_str())
            .and_then(|s| s.parse().ok())
            .unwrap_or_else(|| Decimal::from(5));
        let lot_size = find("LOT_SIZE")
            .and_then(|f| f["stepSize"].as_str())
            .and_then(|s| s.parse().ok())
            .unwrap_or_else(|| Decimal::new(1, 3));
        let tick_size = find("PRICE_FILTER")
            .and_then(|f| f["tickSize"].as_str())
            .and_then(|s| s.parse().ok())
            .unwrap_or_else(|| Decimal::new(1, 2));
        out.push(Instrument {
            symbol: name.to_string(),
            min_notional,
            lot_size,
            tick_size,
        });
    }
    Ok(out)
}

pub fn parse_funding(value: &Value) -> Result<Funding, String> {
    let rate = value["lastFundingRate"]
        .as_str()
        .ok_or("funding: no lastFundingRate")?
        .parse()
        .map_err(|e| format!("funding rate: {e}"))?;
    Ok(Funding { rate })
}

pub fn parse_open_interest(value: &Value) -> Result<Decimal, String> {
    value["openInterest"]
        .as_str()
        .ok_or("openInterest: missing")?
        .parse()
        .map_err(|e| format!("open interest: {e}"))
}

pub fn parse_ticker(value: &Value) -> Result<Ticker, String> {
    let raw = value["price"]
        .as_str()
        .or_else(|| value["lastPrice"].as_str())
        .ok_or("ticker: no price")?;
    // The mark price drives the venue's resting stops, so it is read here
    // rather than from a second endpoint.
    let mark = value["markPrice"]
        .as_str()
        .and_then(|s| s.parse().ok())
        .or_else(|| {
            value["indexPrice"]
                .as_str()
                .and_then(|s| s.parse().ok())
        });
    Ok(Ticker {
        last: raw.parse().map_err(|e| format!("ticker: {e}"))?,
        mark,
    })
}

/// `/fapi/v1/ticker/24hr` → per-symbol 24h quote volume.
pub fn parse_quote_volumes(value: &Value) -> Result<HashMap<String, Decimal>, String> {
    let rows = value.as_array().ok_or("quote volumes: not an array")?;
    let mut out = HashMap::new();
    for row in rows {
        let Some(symbol) = row["symbol"].as_str() else {
            continue;
        };
        if let Some(volume) = row["quoteVolume"]
            .as_str()
            .and_then(|raw| raw.parse::<Decimal>().ok())
        {
            out.insert(symbol.to_string(), volume);
        }
    }
    Ok(out)
}

/// `/fapi/v1/leverageBracket` → per-symbol tiers.
pub fn parse_brackets(value: &Value) -> Result<HashMap<String, Vec<Bracket>>, String> {
    let rows = value.as_array().ok_or("brackets: not an array")?;
    let mut out = HashMap::new();
    for row in rows {
        let Some(symbol) = row["symbol"].as_str() else {
            continue;
        };
        let mut tiers = Vec::new();
        if let Some(brackets) = row["brackets"].as_array() {
            for b in brackets {
                let num = |key: &str| -> Option<Decimal> {
                    b[key]
                        .as_str()
                        .and_then(|s| s.parse().ok())
                        .or_else(|| b[key].as_f64().and_then(|f| Decimal::try_from(f).ok()))
                };
                tiers.push(Bracket {
                    floor: num("notionalFloor").unwrap_or(Decimal::ZERO),
                    cap: num("notionalCap").unwrap_or(Decimal::MAX),
                    max_leverage: b["initialLeverage"].as_f64().unwrap_or(1.0),
                });
            }
        }
        tiers.sort_by_key(|b| b.floor);
        out.insert(symbol.to_string(), tiers);
    }
    Ok(out)
}

#[derive(Debug, Clone)]
pub struct Bracket {
    pub floor: Decimal,
    pub cap: Decimal,
    pub max_leverage: f64,
}

#[cfg(test)]
mod tests {
    use super::parse_quote_volumes;
    use rust_decimal::Decimal;
    use serde_json::json;

    #[test]
    fn quote_volumes_parse_string_decimals() {
        let value = json!([
            {"symbol": "BTCUSDT", "quoteVolume": "123.45"},
            {"symbol": "ETHUSDT", "quoteVolume": "67.8"},
            {"symbol": "BROKEN", "quoteVolume": "nope"},
            {"symbol": "NOSYMBOL"}
        ]);

        let out = parse_quote_volumes(&value).unwrap();
        assert_eq!(out.len(), 2);
        assert_eq!(out["BTCUSDT"], Decimal::new(12345, 2));
    }
}
