use async_trait::async_trait;
use rust_decimal::Decimal;
use serde_json::Value;
use std::time::Duration;

use crate::exchange::binance::parse::{parse_brackets, parse_exchange_info};
use crate::exchange::binance::sign::signed_query;
use crate::exchange::types::{ExchangeError, Executor, Fill, OrderReq, Side};

/// Every authenticated call, order included, gives up after this long.
///
/// The order path holds the engine's execution lock while the venue thinks,
/// and the exit guard needs that same lock to close a breached stop. A client
/// with no deadline at all would let one stuck connection own the stop-loss.
/// Ten seconds is far above an order acknowledgement and far below a position
/// waiting through a hung socket.
const ORDER_TIMEOUT: Duration = Duration::from_secs(10);

/// Binance USDⓈ-M executor. Isolated margin and leverage are prepared per
/// symbol before the order; the order itself is a market order by quote size.
pub struct BinanceExecutor {
    client: reqwest::Client,
    base: String,
    api_key: String,
    api_secret: String,
    margin_mode: String,
}

impl BinanceExecutor {
    pub fn new(
        base: impl Into<String>,
        api_key: impl Into<String>,
        api_secret: impl Into<String>,
        margin_mode: impl Into<String>,
    ) -> Self {
        Self {
            client: Self::build_client(),
            base: base.into(),
            api_key: api_key.into(),
            api_secret: api_secret.into(),
            margin_mode: margin_mode.into(),
        }
    }

    /// Build the order client with a deadline. A builder failure is
    /// practically impossible (there is no TLS backend to initialise), and
    /// falling back to a client without a deadline would silently hand the
    /// stop-loss back to a hung socket, so construction fails loudly instead.
    fn build_client() -> reqwest::Client {
        reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(5))
            .timeout(ORDER_TIMEOUT)
            .build()
            .expect("executor client with a request deadline")
    }

    async fn get_public(&self, path: &str) -> Result<Value, ExchangeError> {
        let resp = self
            .client
            .get(format!("{}{path}", self.base.trim_end_matches('/')))
            .send()
            .await
            .map_err(|e| ExchangeError::Other(e.to_string()))?;
        if !resp.status().is_success() {
            return Err(ExchangeError::Other(format!(
                "binance public {path} status {}",
                resp.status()
            )));
        }
        resp.json()
            .await
            .map_err(|e| ExchangeError::Other(e.to_string()))
    }

    async fn filters(&self, symbol: &str) -> Option<(Decimal, Decimal)> {
        let value = self.get_public("/fapi/v1/exchangeInfo").await.ok()?;
        let instruments = parse_exchange_info(&value).ok()?;
        instruments
            .into_iter()
            .find(|i| i.symbol == symbol)
            .map(|i| (i.lot_size, i.tick_size))
    }

    async fn signed_get(&self, path: &str, query: &str) -> Result<Value, ExchangeError> {
        let signed = signed_query(&self.api_secret, query);
        let url = format!("{}{path}?{signed}", self.base.trim_end_matches('/'));
        let resp = self
            .client
            .get(url)
            .header("X-MBX-APIKEY", &self.api_key)
            .send()
            .await
            .map_err(|e| ExchangeError::Other(e.to_string()))?;
        if !resp.status().is_success() {
            return Err(ExchangeError::Other(format!(
                "binance signed {path} status {}",
                resp.status()
            )));
        }
        resp.json()
            .await
            .map_err(|e| ExchangeError::Other(e.to_string()))
    }

    async fn bracket_cap(&self, symbol: &str, notional: Decimal) -> Option<f64> {
        let ts = now_ms();
        let value = self
            .signed_get("/fapi/v1/leverageBracket", &format!("timestamp={ts}"))
            .await
            .ok()?;
        let brackets = parse_brackets(&value).ok()?;
        let tiers = brackets.get(symbol)?;
        tiers
            .iter()
            .find(|b| notional >= b.floor && notional <= b.cap)
            .or_else(|| tiers.last())
            .map(|b| b.max_leverage)
    }

    async fn signed_post(&self, path: &str, query: &str) -> Result<Value, ExchangeError> {
        let signed = signed_query(&self.api_secret, query);
        let resp = self
            .client
            .post(format!("{}{path}", self.base.trim_end_matches('/')))
            .header("X-MBX-APIKEY", &self.api_key)
            .header("Content-Type", "application/x-www-form-urlencoded")
            .body(signed)
            .send()
            .await
            .map_err(|e| ExchangeError::Other(e.to_string()))?;
        if !resp.status().is_success() {
            let status = resp.status();
            let body = resp.text().await.unwrap_or_default();
            return Err(ExchangeError::Other(format!("binance {status}: {body}")));
        }
        resp.json()
            .await
            .map_err(|e| ExchangeError::Other(e.to_string()))
    }

    /// Set isolated margin and the requested leverage. Best-effort: some
    /// symbols reject a redundant margin-type change.
    pub async fn prepare(
        &self,
        symbol: &str,
        notional: Decimal,
        leverage: f64,
    ) -> Result<f64, ExchangeError> {
        let ts = now_ms();
        let margin = format!(
            "symbol={symbol}&marginType={}&timestamp={ts}",
            self.margin_mode.to_uppercase()
        );
        let _ = self.signed_post("/fapi/v1/marginType", &margin).await;

        let cap = self.bracket_cap(symbol, notional).await.unwrap_or(leverage);
        let effective = leverage.min(cap).max(1.0);
        let lev = format!(
            "symbol={symbol}&leverage={}&timestamp={ts}",
            effective.round() as i64
        );
        let _ = self.signed_post("/fapi/v1/leverage", &lev).await;
        Ok(effective)
    }
}

#[async_trait]
impl Executor for BinanceExecutor {
    fn kind(&self) -> &'static str {
        "binance"
    }

    async fn place(&self, req: OrderReq) -> Result<Fill, ExchangeError> {
        let effective = self
            .prepare(&req.symbol, req.notional, req.leverage)
            .await?;

        let side = match req.side {
            Side::Long => "BUY",
            Side::Short => "SELL",
        };
        let ts = now_ms();
        // A reduction trades an exact base quantity, so the fill covers the
        // whole position. A notional order would leave dust whenever the fill
        // price differs from the price the notional was computed at.
        let mut query = match req.reduce_qty {
            Some(qty) => {
                // The venue rejects a quantity that is not a multiple of the
                // symbol's step size, and the position carries far more
                // precision than the venue trades in. Rounding down keeps the
                // order valid; the remainder is the venue's own dust, and the
                // live path reconciles against the venue rather than the
                // local ledger.
                let (lot, _) = self.filters(&req.symbol).await.unwrap_or((
                    Decimal::new(1, 3),
                    Decimal::new(1, 2),
                ));
                let qty = round_step(qty, lot);
                format!(
                    "symbol={}&side={side}&type=MARKET&quantity={}&newOrderRespType=RESULT&timestamp={ts}",
                    req.symbol, qty
                )
            }
            None => format!(
                "symbol={}&side={side}&type=MARKET&quoteOrderQty={}&newOrderRespType=RESULT&timestamp={ts}",
                req.symbol, req.notional
            ),
        };
        if req.reduce_only {
            query.push_str("&reduceOnly=true");
        }
        let value = self.signed_post("/fapi/v1/order", &query).await?;

        if let Some(stop) = req.stop_px {
            let tick = self
                .filters(&req.symbol)
                .await
                .map_or(Decimal::new(1, 2), |(_, tick)| tick);
            let stop = round_step(stop, tick);
            let exit_side = match req.side {
                Side::Long => "SELL",
                Side::Short => "BUY",
            };
            let ts = now_ms();
            let query = format!(
                "symbol={}&side={exit_side}&type=STOP_MARKET&stopPrice={stop}&closePosition=true&workingType=MARK_PRICE&timestamp={ts}",
                req.symbol
            );
            let _ = self.signed_post("/fapi/v1/order", &query).await;
        }

        if let Some(take_profit) = req.take_profit_px {
            let tick = self
                .filters(&req.symbol)
                .await
                .map_or(Decimal::new(1, 2), |(_, tick)| tick);
            let take_profit = round_step(take_profit, tick);
            let exit_side = match req.side {
                Side::Long => "SELL",
                Side::Short => "BUY",
            };
            let ts = now_ms();
            let query = format!(
                "symbol={}&side={exit_side}&type=TAKE_PROFIT_MARKET&stopPrice={take_profit}&closePosition=true&workingType=MARK_PRICE&timestamp={ts}",
                req.symbol
            );
            let _ = self.signed_post("/fapi/v1/order", &query).await;
        }

        let qty = value["executedQty"]
            .as_str()
            .and_then(|s| s.parse::<Decimal>().ok())
            .unwrap_or(Decimal::ZERO);
        let price = value["avgPrice"]
            .as_str()
            .and_then(|s| s.parse::<Decimal>().ok())
            .unwrap_or(Decimal::ZERO);

        // The venue's own fee, not a guess: a live book that ignores fees
        // overstates PnL and makes the calibration score a fiction.
        let fee = value["commission"]
            .as_str()
            .and_then(|s| s.parse::<Decimal>().ok())
            .unwrap_or(Decimal::ZERO);

        Ok(Fill {
            symbol: req.symbol,
            side: req.side,
            qty,
            price,
            fee,
            leverage: effective,
        })
    }
}

/// Round down to a whole number of venue steps (lot size or tick size).
pub fn round_step(value: Decimal, step: Decimal) -> Decimal {
    if step <= Decimal::ZERO {
        return value;
    }
    (value / step).floor() * step
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}
