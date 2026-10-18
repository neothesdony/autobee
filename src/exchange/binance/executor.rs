use async_trait::async_trait;
use rust_decimal::Decimal;
use serde_json::Value;

use crate::exchange::binance::sign::signed_query;
use crate::exchange::types::{ExchangeError, Executor, Fill, OrderReq, Side};

/// Binance USDⓈ-M executor. Isolated margin and leverage are prepared per
/// symbol before the order; the order itself is a market order by quote size.
pub struct BinanceExecutor {
    client: reqwest::Client,
    base: String,
    api_key: String,
    api_secret: String,
}

impl BinanceExecutor {
    pub fn new(
        base: impl Into<String>,
        api_key: impl Into<String>,
        api_secret: impl Into<String>,
    ) -> Self {
        Self {
            client: reqwest::Client::new(),
            base: base.into(),
            api_key: api_key.into(),
            api_secret: api_secret.into(),
        }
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
    pub async fn prepare(&self, symbol: &str, leverage: f64) -> Result<(), ExchangeError> {
        let ts = now_ms();
        let margin = format!("symbol={symbol}&marginType=ISOLATED&timestamp={ts}");
        let _ = self.signed_post("/fapi/v1/marginType", &margin).await;

        let lev = format!(
            "symbol={symbol}&leverage={}&timestamp={ts}",
            leverage.round() as i64
        );
        let _ = self.signed_post("/fapi/v1/leverage", &lev).await;
        Ok(())
    }
}

#[async_trait]
impl Executor for BinanceExecutor {
    fn kind(&self) -> &'static str {
        "binance"
    }

    async fn place(&self, req: OrderReq) -> Result<Fill, ExchangeError> {
        self.prepare(&req.symbol, req.leverage).await?;

        let side = match req.side {
            Side::Long => "BUY",
            Side::Short => "SELL",
        };
        let ts = now_ms();
        let mut query = format!(
            "symbol={}&side={side}&type=MARKET&quoteOrderQty={}&newOrderRespType=RESULT&timestamp={ts}",
            req.symbol, req.notional
        );
        if req.reduce_only {
            query.push_str("&reduceOnly=true");
        }
        let value = self.signed_post("/fapi/v1/order", &query).await?;

        let qty = value["executedQty"]
            .as_str()
            .and_then(|s| s.parse::<Decimal>().ok())
            .unwrap_or(Decimal::ZERO);
        let price = value["avgPrice"]
            .as_str()
            .and_then(|s| s.parse::<Decimal>().ok())
            .unwrap_or(Decimal::ZERO);

        Ok(Fill {
            symbol: req.symbol,
            side: req.side,
            qty,
            price,
            fee: Decimal::ZERO,
            leverage: req.leverage,
        })
    }
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}
