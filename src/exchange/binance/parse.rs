use std::collections::HashMap;

use rust_decimal::Decimal;
use serde_json::Value;

use crate::exchange::types::{
    Candle, Funding, Instrument, Side, Ticker, VenueAccount, VenueFill, VenuePosition,
};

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
                quote_volume: dec(&row[7])?,
                taker_buy_quote_volume: dec(&row[10])?,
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
        let Some(status) = symbol["status"].as_str() else {
            continue;
        };
        if status != "TRADING" {
            continue;
        }
        if symbol["contractType"].as_str() != Some("PERPETUAL") {
            continue;
        }
        let Some(underlying_type) = symbol["underlyingType"].as_str() else {
            continue;
        };
        if underlying_type != "COIN" {
            continue;
        }
        let Some(quote_asset) = symbol["quoteAsset"].as_str() else {
            continue;
        };
        if quote_asset != "USDT" {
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
        // No step size is not the same as the default step size: a substituted
        // lot or tick is exactly the guess that makes the venue reject an order
        // after the decision said yes. A symbol without them is not tradeable
        // here, so it stays out of the instrument map and every order on it
        // fails closed.
        let Some(lot_size) = find("LOT_SIZE")
            .and_then(|f| f["stepSize"].as_str())
            .and_then(|s| s.parse().ok())
        else {
            continue;
        };
        let Some(tick_size) = find("PRICE_FILTER")
            .and_then(|f| f["tickSize"].as_str())
            .and_then(|s| s.parse().ok())
        else {
            continue;
        };
        out.push(Instrument {
            symbol: name.to_string(),
            min_notional,
            lot_size,
            tick_size,
            underlying_type: underlying_type.to_string(),
            status: status.to_string(),
            quote_asset: quote_asset.to_string(),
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
        .or_else(|| value["indexPrice"].as_str().and_then(|s| s.parse().ok()));
    Ok(Ticker {
        last: raw.parse().map_err(|e| format!("ticker: {e}"))?,
        mark,
    })
}

/// `/fapi/v1/premiumIndex` → the mark price, falling back to the index.
///
/// `/fapi/v1/ticker/24hr` does not carry either field on the live venue, so
/// this is the only source of the price the venue's resting stops trigger on.
pub fn parse_mark(value: &Value) -> Option<Decimal> {
    value["markPrice"]
        .as_str()
        .or_else(|| value["indexPrice"].as_str())
        .and_then(|s| s.parse().ok())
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

/// The account balance fields the engine books against.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AccountBalance {
    /// Realised cash: `totalWalletBalance`.
    pub wallet: Decimal,
    /// Wallet plus unrealised: `totalMarginBalance`.
    pub equity: Decimal,
}

/// `/fapi/v2/account` → wallet balance and account equity.
pub fn parse_account(value: &Value) -> Result<AccountBalance, String> {
    let wallet = dec(&value["totalWalletBalance"]).map_err(|e| format!("account wallet: {e}"))?;
    let unrealised = dec(&value["totalUnrealizedProfit"]).unwrap_or(Decimal::ZERO);
    let equity = dec(&value["totalMarginBalance"]).unwrap_or(wallet + unrealised);
    Ok(AccountBalance { wallet, equity })
}

/// One position row from `/fapi/v2/positionRisk`, quantity still signed.
#[derive(Debug, Clone, PartialEq)]
pub struct RawPosition {
    pub symbol: String,
    /// Signed base quantity: positive long, negative short.
    pub signed_qty: Decimal,
    pub entry: Decimal,
    pub leverage: f64,
}

/// `/fapi/v2/positionRisk` → the non-zero positions.
///
/// A flat symbol is reported with `positionAmt: "0"`, and the endpoint returns
/// one row per symbol in the account, so the zero rows are dropped here.
pub fn parse_position_risk(value: &Value) -> Result<Vec<RawPosition>, String> {
    let rows = value.as_array().ok_or("positionRisk: not an array")?;
    let mut out = Vec::new();
    for row in rows {
        let Some(symbol) = row["symbol"].as_str() else {
            continue;
        };
        let qty = dec(&row["positionAmt"])?;
        if qty.is_zero() {
            continue;
        }
        out.push(RawPosition {
            symbol: symbol.to_string(),
            signed_qty: qty,
            entry: dec(&row["entryPrice"]).unwrap_or(Decimal::ZERO),
            leverage: row["leverage"]
                .as_str()
                .and_then(|s| s.parse::<f64>().ok())
                .or_else(|| row["leverage"].as_f64())
                .unwrap_or(1.0),
        });
    }
    Ok(out)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RestingKind {
    Stop,
    TakeProfit,
}

/// One protective order resting on the venue.
#[derive(Debug, Clone, PartialEq)]
pub struct RestingOrder {
    pub symbol: String,
    pub kind: RestingKind,
    pub stop_px: Decimal,
}

/// `/fapi/v1/openAlgoOrders` → the protective orders that matter.
///
/// Conditional orders are algo orders: the trigger is `triggerPrice`, the kind
/// is `orderType`, and the state is `algoStatus`. Everything else (a limit
/// order someone placed by hand, a trailing stop) is ignored: the engine owns
/// stop and take-profit only.
pub fn parse_algo_orders(value: &Value) -> Result<Vec<RestingOrder>, String> {
    let rows = value.as_array().ok_or("openAlgoOrders: not an array")?;
    let mut out = Vec::new();
    for row in rows {
        let Some(symbol) = row["symbol"].as_str() else {
            continue;
        };
        let kind = match row["orderType"].as_str() {
            Some("STOP_MARKET" | "STOP") => RestingKind::Stop,
            Some("TAKE_PROFIT_MARKET" | "TAKE_PROFIT") => RestingKind::TakeProfit,
            _ => continue,
        };
        let status = row["algoStatus"].as_str().unwrap_or_default();
        if !matches!(status, "NEW" | "PARTIALLY_FILLED") {
            continue;
        }
        let trigger = row["triggerPrice"]
            .as_str()
            .and_then(|s| s.parse::<Decimal>().ok())
            .or_else(|| {
                row["triggerPrice"]
                    .as_f64()
                    .and_then(|f| Decimal::try_from(f).ok())
            });
        let Some(trigger) = trigger else {
            continue;
        };
        if trigger <= Decimal::ZERO {
            continue;
        }
        out.push(RestingOrder {
            symbol: symbol.to_string(),
            kind,
            stop_px: trigger,
        });
    }
    Ok(out)
}

/// Assemble the venue account from the three endpoints that describe it.
///
/// The position list is the venue's; the protective levels are read back from
/// the resting orders, so a restart recovers the real protection rather than
/// an empty one. A symbol with resting protective orders and no position is an
/// orphan: a close-all order left behind by a closed trade, which would fire
/// against the next position opened on that symbol.
pub fn assemble_account(
    account: &Value,
    risk: &Value,
    orders: &Value,
) -> Result<VenueAccount, String> {
    let balance = parse_account(account)?;
    let positions = parse_position_risk(risk)?;
    let resting = parse_algo_orders(orders)?;

    let mut out = Vec::with_capacity(positions.len());
    for raw in &positions {
        let stop = resting
            .iter()
            .find(|o| o.symbol == raw.symbol && o.kind == RestingKind::Stop)
            .map(|o| o.stop_px);
        let take_profit = resting
            .iter()
            .find(|o| o.symbol == raw.symbol && o.kind == RestingKind::TakeProfit)
            .map(|o| o.stop_px);
        out.push(VenuePosition {
            symbol: raw.symbol.clone(),
            side: if raw.signed_qty.is_sign_positive() {
                Side::Long
            } else {
                Side::Short
            },
            qty: raw.signed_qty.abs(),
            entry: raw.entry,
            leverage: raw.leverage,
            stop_px: stop,
            take_profit_px: take_profit,
        });
    }

    let held: Vec<&str> = positions.iter().map(|p| p.symbol.as_str()).collect();
    let mut orphan_orders: Vec<String> = resting
        .iter()
        .filter(|o| !held.contains(&o.symbol.as_str()))
        .map(|o| o.symbol.clone())
        .collect();
    orphan_orders.sort();
    orphan_orders.dedup();

    Ok(VenueAccount {
        wallet: balance.wallet,
        equity: balance.equity,
        positions: out,
        orphan_orders,
    })
}

/// One filled order, as the venue reports it.
#[derive(Debug, Clone, PartialEq)]
pub struct OrderFill {
    pub qty: Decimal,
    pub price: Decimal,
    pub order_id: Option<i64>,
    pub status: String,
}

/// `/fapi/v1/order` (or the `RESULT` body of a new order) → a fill.
///
/// The numbers are returned as reported; the executor is what refuses a fill
/// with no price or no quantity, because a zero price written into the mark
/// map would look like a collapsed market.
pub fn parse_order_fill(value: &Value) -> Result<OrderFill, String> {
    let qty = dec(&value["executedQty"]).unwrap_or(Decimal::ZERO);
    let avg = dec(&value["avgPrice"]).unwrap_or(Decimal::ZERO);
    // Order placement acknowledgements no longer carry `avgPrice` (or
    // `cumQuote`). Read endpoints still do; this fallback covers both a limit
    // price and a cumulative quote if a response carries one of them.
    let price = if avg > Decimal::ZERO {
        avg
    } else {
        let limit = dec(&value["price"]).unwrap_or(Decimal::ZERO);
        if limit > Decimal::ZERO {
            limit
        } else {
            let cum_quote = dec(&value["cumQuote"]).unwrap_or(Decimal::ZERO);
            if cum_quote > Decimal::ZERO && qty > Decimal::ZERO {
                cum_quote / qty
            } else {
                Decimal::ZERO
            }
        }
    };
    Ok(OrderFill {
        qty,
        price,
        order_id: value["orderId"].as_i64(),
        status: value["status"].as_str().unwrap_or_default().to_string(),
    })
}

/// `/fapi/v1/userTrades` row → a fill. `side` is the trade's side: BUY is a
/// long, SELL is a short. Missing numbers are an error, not a zero.
pub fn parse_user_trade(value: &Value) -> Result<VenueFill, String> {
    let symbol = value["symbol"].as_str().ok_or("user trade: no symbol")?;
    let side = match value["side"].as_str() {
        Some("BUY") => Side::Long,
        Some("SELL") => Side::Short,
        other => return Err(format!("user trade: unknown side {other:?}")),
    };
    let qty = dec(&value["qty"]).map_err(|e| format!("user trade: no qty ({e})"))?;
    let price = dec(&value["price"]).map_err(|e| format!("user trade: no price ({e})"))?;
    if qty <= Decimal::ZERO || price <= Decimal::ZERO {
        return Err("user trade: non-positive qty or price".into());
    }
    let fee = match value["commissionAsset"].as_str() {
        Some("USDT") => dec(&value["commission"]).unwrap_or(Decimal::ZERO),
        Some(other) => {
            // A commission paid in BNB or another asset is not a USDT cost.
            // Booking it as one would misstate the PnL by its whole value.
            tracing::warn!(%other, "user trade commission is not in USDT; not booked");
            Decimal::ZERO
        }
        None => Decimal::ZERO,
    };
    let ts_ms = value["time"].as_i64().ok_or("user trade: no time")?;
    Ok(VenueFill {
        symbol: symbol.to_string(),
        side,
        qty,
        price,
        fee,
        ts_ms,
    })
}

/// Commission the venue charged, split by asset.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Fees {
    /// Commission already denominated in the quote asset.
    pub quote: Decimal,
    /// Commission paid in some other asset (BNB, for instance), which this
    /// engine cannot convert and therefore reports rather than silently drops.
    pub other: Vec<String>,
}

/// One order's execution rows, aggregated for pricing and commission.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TradeSummary {
    /// Total base quantity across the rows that name a price.
    pub qty: Decimal,
    /// Sum of `price * qty` across those rows, in the quote asset.
    pub notional: Decimal,
    /// Commission charged, split by asset.
    pub fees: Fees,
}

impl TradeSummary {
    /// The quantity-weighted average price, when the rows can produce one.
    #[must_use]
    pub fn average_price(&self) -> Option<Decimal> {
        if self.qty.is_zero() || self.notional <= Decimal::ZERO {
            return None;
        }
        Some(self.notional / self.qty)
    }
}

/// `/fapi/v1/userTrades` → the order's executed quantity, notional and fees.
///
/// Rows are filtered by `orderId` when both the row and the caller name one:
/// the query parameter is the caller's request, not a guarantee from the
/// venue, and an unfiltered response would price this fill at another order's
/// trade. Rows without a quantity or price still contribute their commission,
/// because the commission fields are independent of the execution fields.
pub fn parse_order_trades(
    value: &Value,
    order_id: Option<i64>,
    quote: &str,
) -> Result<TradeSummary, String> {
    let rows = value.as_array().ok_or("userTrades: not an array")?;
    let mut summary = TradeSummary::default();
    for row in rows {
        let foreign = order_id
            .zip(row["orderId"].as_i64())
            .is_some_and(|(wanted, seen)| seen != wanted);
        if foreign {
            continue;
        }
        let amount = dec(&row["commission"]).unwrap_or(Decimal::ZERO);
        let asset = row["commissionAsset"].as_str().unwrap_or_default();
        if asset == quote {
            summary.fees.quote += amount;
        } else if !amount.is_zero() {
            summary.fees.other.push(format!("{amount} {asset}"));
        }
        let qty = dec(&row["qty"]).unwrap_or(Decimal::ZERO);
        let price = dec(&row["price"]).unwrap_or(Decimal::ZERO);
        if qty > Decimal::ZERO && price > Decimal::ZERO {
            summary.qty += qty;
            summary.notional += qty * price;
        }
    }
    Ok(summary)
}

/// `/fapi/v1/userTrades` → the commission on those trades.
pub fn parse_user_trades_fee(value: &Value, quote: &str) -> Result<Fees, String> {
    parse_order_trades(value, None, quote).map(|summary| summary.fees)
}

/// `/fapi/v1/income` → the sum of funding payments in the window.
pub fn parse_funding_income(value: &Value) -> Result<Decimal, String> {
    let rows = value.as_array().ok_or("income: not an array")?;
    let mut total = Decimal::ZERO;
    for row in rows {
        if row["incomeType"]
            .as_str()
            .is_some_and(|k| k != "FUNDING_FEE")
        {
            continue;
        }
        total += dec(&row["income"]).unwrap_or(Decimal::ZERO);
    }
    Ok(total)
}

/// The leverage the venue actually applied, from the set-leverage response.
pub fn parse_leverage(value: &Value) -> Option<f64> {
    value["leverage"]
        .as_i64()
        .map(|n| n as f64)
        .or_else(|| value["leverage"].as_f64())
}

/// True when the account is in hedge (dual-side) mode.
pub fn parse_dual_side(value: &Value) -> Result<bool, String> {
    value["dualSidePosition"]
        .as_bool()
        .ok_or_else(|| "positionSide/dual: missing dualSidePosition".to_string())
}

#[cfg(test)]
mod tests {
    use super::{
        Fees, RestingKind, assemble_account, parse_account, parse_algo_orders, parse_dual_side,
        parse_funding_income, parse_order_fill, parse_order_trades, parse_position_risk,
        parse_quote_volumes, parse_user_trade, parse_user_trades_fee,
    };
    use crate::exchange::types::Side;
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

    #[test]
    fn the_account_books_wallet_balance_and_equity() {
        let value = json!({
            "totalWalletBalance": "523.40",
            "totalUnrealizedProfit": "-12.10",
            "totalMarginBalance": "511.30"
        });
        let balance = parse_account(&value).unwrap();
        assert_eq!(balance.wallet, Decimal::new(52340, 2));
        assert_eq!(balance.equity, Decimal::new(51130, 2));

        // Without the explicit field the equity is wallet + unrealised.
        let fallback = parse_account(&json!({
            "totalWalletBalance": "523.40",
            "totalUnrealizedProfit": "-12.10"
        }))
        .unwrap();
        assert_eq!(fallback.equity, Decimal::new(51130, 2));
    }

    #[test]
    fn position_risk_drops_flat_symbols_and_keeps_the_sign() {
        let value = json!([
            {"symbol": "BTCUSDT", "positionAmt": "0", "entryPrice": "0", "leverage": "20"},
            {"symbol": "ETHUSDT", "positionAmt": "-1.5", "entryPrice": "3000.5", "leverage": "10"}
        ]);
        let rows = parse_position_risk(&value).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].symbol, "ETHUSDT");
        assert_eq!(rows[0].signed_qty, Decimal::new(-15, 1));
        assert_eq!(rows[0].leverage, 10.0);
    }

    #[test]
    fn algo_orders_keep_only_stops_and_take_profits() {
        let value = json!([
            {"symbol": "BTCUSDT", "orderType": "STOP_MARKET", "algoStatus": "NEW", "triggerPrice": "60000"},
            {"symbol": "BTCUSDT", "orderType": "TAKE_PROFIT_MARKET", "algoStatus": "NEW", "triggerPrice": "72000"},
            {"symbol": "BTCUSDT", "orderType": "LIMIT", "algoStatus": "NEW", "triggerPrice": "0"},
            {"symbol": "ETHUSDT", "orderType": "STOP_MARKET", "algoStatus": "CANCELLED", "triggerPrice": "2800"},
            {"symbol": "ETHUSDT", "orderType": "STOP_MARKET", "algoStatus": "NEW", "triggerPrice": "0"}
        ]);
        let rows = parse_algo_orders(&value).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].kind, RestingKind::Stop);
        assert_eq!(rows[1].kind, RestingKind::TakeProfit);
    }

    /// The whole point of reconciliation: after a restart the engine must
    /// recover the position *and* the stop that is actually resting, and see
    /// the orders left behind on a coin it no longer holds.
    #[test]
    fn the_account_carries_the_resting_protection_and_the_orphans() {
        let account = json!({
            "totalWalletBalance": "1000",
            "totalUnrealizedProfit": "25",
            "totalMarginBalance": "1025"
        });
        let risk = json!([
            {"symbol": "BTCUSDT", "positionAmt": "0.5", "entryPrice": "60000", "leverage": "5"},
            {"symbol": "ETHUSDT", "positionAmt": "0", "entryPrice": "0", "leverage": "20"}
        ]);
        let orders = json!([
            {"symbol": "BTCUSDT", "orderType": "STOP_MARKET", "algoStatus": "NEW", "triggerPrice": "57000"},
            {"symbol": "BTCUSDT", "orderType": "TAKE_PROFIT_MARKET", "algoStatus": "NEW", "triggerPrice": "66000"},
            {"symbol": "ETHUSDT", "orderType": "STOP_MARKET", "algoStatus": "NEW", "triggerPrice": "2800"}
        ]);

        let venue = assemble_account(&account, &risk, &orders).unwrap();
        assert_eq!(venue.positions.len(), 1);
        let btc = &venue.positions[0];
        assert_eq!(btc.side, Side::Long);
        assert_eq!(btc.qty, Decimal::new(5, 1));
        assert_eq!(btc.stop_px, Some(Decimal::from(57_000)));
        assert_eq!(btc.take_profit_px, Some(Decimal::from(66_000)));
        // ETH's stop would close whatever position is opened there next.
        assert_eq!(venue.orphan_orders, vec!["ETHUSDT".to_string()]);
        assert_eq!(venue.realised_cash(), Decimal::from(1000));
        assert_eq!(venue.equity, Decimal::from(1025));
    }

    #[test]
    fn a_short_position_is_not_mistaken_for_a_long() {
        let risk = json!([
            {"symbol": "SOLUSDT", "positionAmt": "-12", "entryPrice": "150", "leverage": "3"}
        ]);
        let venue = assemble_account(
            &json!({"totalWalletBalance": "10", "totalUnrealizedProfit": "0"}),
            &risk,
            &json!([]),
        )
        .unwrap();
        assert_eq!(venue.positions[0].side, Side::Short);
        assert_eq!(venue.positions[0].qty, Decimal::from(12));
    }

    #[test]
    fn a_fill_is_read_from_the_order_response() {
        let value = json!({
            "orderId": 42,
            "status": "FILLED",
            "executedQty": "0.25",
            "avgPrice": "60000.5"
        });
        let fill = parse_order_fill(&value).unwrap();
        assert_eq!(fill.qty, Decimal::new(25, 2));
        assert_eq!(fill.price, Decimal::new(600005, 1));
        assert_eq!(fill.order_id, Some(42));
        assert_eq!(fill.status, "FILLED");
    }

    #[test]
    fn a_missing_average_price_falls_back_to_cumulative_quote() {
        let value = json!({
            "orderId": 43,
            "status": "FILLED",
            "executedQty": "0.25",
            "cumQuote": "15000.125"
        });
        let fill = parse_order_fill(&value).unwrap();
        assert_eq!(fill.qty, Decimal::new(25, 2));
        assert_eq!(fill.price, Decimal::new(600005, 1));
    }

    #[test]
    fn a_filled_limit_price_is_used_when_average_price_is_absent() {
        let value = json!({
            "orderId": 44,
            "status": "FILLED",
            "executedQty": "1",
            "price": "123.45"
        });
        let fill = parse_order_fill(&value).unwrap();
        assert_eq!(fill.price, Decimal::new(12345, 2));
    }

    /// The old code read `value["commission"]`, which the futures order
    /// response does not carry, so every live fill was free. The commission
    /// lives on the trade rows.
    #[test]
    fn fees_come_from_the_trade_rows_and_name_the_asset() {
        let value = json!([
            {"commission": "0.24", "commissionAsset": "USDT"},
            {"commission": "0.06", "commissionAsset": "USDT"},
            {"commission": "0.001", "commissionAsset": "BNB"}
        ]);
        let fees = parse_user_trades_fee(&value, "USDT").unwrap();
        assert_eq!(fees.quote, Decimal::new(30, 2));
        assert_eq!(fees.other, vec!["0.001 BNB".to_string()]);
    }

    #[test]
    fn funding_income_is_summed_and_signed() {
        let value = json!([
            {"incomeType": "FUNDING_FEE", "income": "-0.42"},
            {"incomeType": "FUNDING_FEE", "income": "0.10"},
            {"incomeType": "COMMISSION", "income": "-0.99"}
        ]);
        assert_eq!(parse_funding_income(&value).unwrap(), Decimal::new(-32, 2));
    }

    #[test]
    fn the_dual_side_flag_is_read() {
        assert!(!parse_dual_side(&json!({"dualSidePosition": false})).unwrap());
        assert!(parse_dual_side(&json!({"dualSidePosition": true})).unwrap());
        assert!(parse_dual_side(&json!({})).is_err());
    }

    #[test]
    fn a_user_trade_becomes_a_venue_fill() {
        let value = serde_json::json!({
            "symbol": "BTCUSDT",
            "side": "BUY",
            "qty": "0.0361",
            "price": "74749.0",
            "commission": "0.1079",
            "commissionAsset": "USDT",
            "time": 1794261600000i64
        });
        let fill = parse_user_trade(&value).unwrap();
        assert_eq!(fill.symbol, "BTCUSDT");
        assert_eq!(fill.side, Side::Long);
        assert_eq!(fill.qty, Decimal::new(361, 4));
        assert_eq!(fill.price, Decimal::new(747490, 1));
        assert_eq!(fill.fee, Decimal::new(1079, 4));
        assert_eq!(fill.ts_ms, 1_794_261_600_000);
    }

    #[test]
    fn an_orders_trade_rows_price_the_fill_and_exclude_other_orders() {
        let value = json!([
            {"orderId": 7, "qty": "4", "price": "100",
             "commission": "0.02", "commissionAsset": "USDT"},
            {"orderId": 9, "qty": "100", "price": "50",
             "commission": "9", "commissionAsset": "USDT"},
            {"orderId": 7, "qty": "6", "price": "101",
             "commission": "0.03", "commissionAsset": "USDT"}
        ]);

        let summary = parse_order_trades(&value, Some(7), "USDT").unwrap();

        assert_eq!(summary.qty, Decimal::from(10));
        assert_eq!(summary.average_price(), Some(Decimal::new(1006, 1)));
        assert_eq!(summary.fees.quote, Decimal::new(5, 2));
        assert_eq!(summary.fees.other, Vec::<String>::new());
    }

    #[test]
    fn an_empty_trade_list_has_no_average_price() {
        let summary = parse_order_trades(&json!([]), Some(7), "USDT").unwrap();

        assert_eq!(summary.qty, Decimal::ZERO);
        assert_eq!(summary.average_price(), None);
        assert_eq!(summary.fees, Fees::default());
    }
}
