use async_trait::async_trait;
use rust_decimal::Decimal;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use std::time::Duration;

use crate::exchange::binance::parse::{
    assemble_account, parse_brackets, parse_dual_side, parse_exchange_info, parse_funding_income,
    parse_leverage, parse_order_fill, parse_order_trades, parse_user_trade, parse_user_trades_fee,
};
use crate::exchange::binance::sign::{RequestSigner, signed_query};
use crate::exchange::rate_limit::RateLimiter;
use crate::exchange::types::{
    ExchangeError, Executor, Fill, OrderReq, Side, VenueAccount, VenueFill,
};

/// Every authenticated call, order included, gives up after this long.
///
/// The order path holds the engine's execution lock while the venue thinks,
/// and the exit guard needs that same lock to close a breached stop. A client
/// with no deadline at all would let one stuck connection own the stop-loss.
/// Ten seconds is far above an order acknowledgement and far below a position
/// waiting through a hung socket.
const ORDER_TIMEOUT: Duration = Duration::from_secs(10);

/// Binance rejects a signed request whose `timestamp` is older than
/// `recvWindow`. Ten seconds is the maximum that is also tolerant of ordinary
/// clock drift; the engine still syncs its clock against the venue.
const RECV_WINDOW_MS: i64 = 10_000;

/// How often the local clock is re-measured against the venue's.
const TIME_SYNC_MS: i64 = 3_600_000;

/// How far back the venue serves trade history. A read that starts earlier
/// than this is refused by the venue, so the window is clamped to it.
const SEVEN_DAYS_MS: i64 = 7 * 24 * 60 * 60 * 1000;

/// Binance USDⓈ-M executor. Isolated margin and leverage are prepared per
/// symbol before the order; the order itself is a market order by quote size.
///
/// The executor never places protective orders itself: `sync_protection` owns
/// that, and it replaces the previous ones instead of adding to them. One
/// authority for stops is the only version of this that cannot leave a stale
/// close-all order behind on the venue.
pub struct BinanceExecutor {
    client: reqwest::Client,
    base: String,
    api_key: String,
    signer: RequestSigner,
    margin_mode: String,
    /// Venue clock minus local clock, in milliseconds.
    offset_ms: AtomicI64,
    /// When the offset was last measured (local ms); 0 = never.
    offset_at: AtomicI64,
    limiter: Arc<RateLimiter>,
    filters_cache: tokio::sync::Mutex<HashMap<String, (Decimal, Decimal)>>,
    /// Per-symbol lot size read at boot. The fallback when `exchangeInfo` is
    /// unreachable, so a close is never rounded by a guess.
    lot_sizes: HashMap<String, Decimal>,
    /// Monotonic counter for protective client ids. The millisecond clock can
    /// repeat within one decision (open, trim and hold all resync the same
    /// symbol), and a repeated id is rejected by the venue as a duplicate.
    leg_seq: AtomicU64,
}

impl BinanceExecutor {
    pub fn new(
        base: impl Into<String>,
        api_key: impl Into<String>,
        signer: RequestSigner,
        margin_mode: impl Into<String>,
    ) -> Self {
        Self::with_limiter(
            base,
            api_key,
            signer,
            margin_mode,
            Arc::new(RateLimiter::new(20.0, 40.0)),
            HashMap::new(),
        )
    }

    pub fn with_limiter(
        base: impl Into<String>,
        api_key: impl Into<String>,
        signer: RequestSigner,
        margin_mode: impl Into<String>,
        limiter: Arc<RateLimiter>,
        lot_sizes: HashMap<String, Decimal>,
    ) -> Self {
        Self {
            client: Self::build_client(),
            base: base.into(),
            api_key: api_key.into(),
            signer,
            margin_mode: margin_mode.into(),
            offset_ms: AtomicI64::new(0),
            offset_at: AtomicI64::new(0),
            limiter,
            filters_cache: tokio::sync::Mutex::new(HashMap::new()),
            lot_sizes,
            leg_seq: AtomicU64::new(0),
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

    /// Measure the venue's clock when the cached offset is stale.
    ///
    /// A signed request carries the local timestamp; if the host drifts past
    /// `recvWindow` every authenticated call fails with `-1021`, including the
    /// ones that would close a position. Measuring the offset costs one public
    /// call an hour.
    async fn ensure_time(&self) {
        let now = local_ms();
        let at = self.offset_at.load(Ordering::Relaxed);
        if at > 0 && now.saturating_sub(at) < TIME_SYNC_MS {
            return;
        }
        if let Ok(value) = self.get_public("/fapi/v1/time").await {
            if let Some(server) = value["serverTime"].as_i64() {
                self.offset_ms.store(server - now, Ordering::Relaxed);
                self.offset_at.store(now, Ordering::Relaxed);
            }
        }
    }

    fn now_ms(&self) -> i64 {
        local_ms() + self.offset_ms.load(Ordering::Relaxed)
    }

    async fn get_public(&self, path: &str) -> Result<Value, ExchangeError> {
        let url = format!("{}{path}", self.base.trim_end_matches('/'));
        let mut last = ExchangeError::Other(format!("binance public {path}: no attempt"));
        for attempt in 0..3 {
            self.limiter.acquire().await;
            tracing::debug!(path, attempt, "venue public request");
            match self.client.get(&url).send().await {
                Ok(resp) => {
                    let status = resp.status();
                    if status.is_success() {
                        return resp
                            .json()
                            .await
                            .map_err(|e| ExchangeError::Other(e.to_string()));
                    }
                    let retryable = status.as_u16() == 429
                        || status.as_u16() == 418
                        || status.is_server_error();
                    let body = resp.text().await.unwrap_or_default();
                    last = ExchangeError::Other(format!(
                        "binance public {path} status {status}: {body}"
                    ));
                    if retryable && attempt < 2 {
                        backoff(attempt).await;
                        continue;
                    }
                    return Err(last);
                }
                Err(err) => {
                    // A hung socket is not a rate limit: the caller has its own
                    // deadline and retrying triples the time it spends there.
                    // The url is part of the message because a transport
                    // failure is often the base itself being wrong, and the
                    // client's own text ("builder error") names nothing.
                    let text = failure_text(&err);
                    return Err(if err.is_timeout() {
                        ExchangeError::Timeout(format!("GET {url}: {text}"))
                    } else {
                        ExchangeError::Other(format!("GET {url}: {text}"))
                    });
                }
            }
        }
        Err(last)
    }

    /// A signed call. `query` must not carry `timestamp`, `recvWindow` or
    /// `signature`: they are appended here so every signed request is signed
    /// over exactly what the venue receives.
    async fn signed(
        &self,
        method: SignedMethod,
        path: &str,
        query: &str,
    ) -> Result<Value, ExchangeError> {
        self.ensure_time().await;
        let ts = self.now_ms();
        let query = if query.is_empty() {
            format!("timestamp={ts}&recvWindow={RECV_WINDOW_MS}")
        } else {
            format!("{query}&timestamp={ts}&recvWindow={RECV_WINDOW_MS}")
        };
        tracing::debug!(
            method = ?method,
            path,
            query = %crate::redact::redact(&query),
            "venue signed request"
        );
        let signed = signed_query(&self.signer, &query).map_err(|err| {
            ExchangeError::Other(format!("binance signing failed for {path}: {err}"))
        })?;
        let url = format!("{}{path}", self.base.trim_end_matches('/'));
        self.limiter.acquire().await;
        let request = match method {
            SignedMethod::Get => self.client.get(format!("{url}?{signed}")),
            SignedMethod::Delete => self.client.delete(format!("{url}?{signed}")),
            SignedMethod::Post => self
                .client
                .post(&url)
                .header("Content-Type", "application/x-www-form-urlencoded")
                .body(signed),
        };
        let resp = match request.header("X-MBX-APIKEY", &self.api_key).send().await {
            Ok(resp) => resp,
            Err(err) => {
                let text = failure_text(&err);
                tracing::debug!(
                    method = ?method,
                    path,
                    error = %text,
                    "venue transport failure"
                );
                // Name the method and the url: the client's own text for a bad
                // base or a bad header is just "builder error", which points at
                // nothing. A connect timeout is named a timeout — the venue did
                // not answer, which is not the same fact as a refusal.
                return Err(if err.is_timeout() {
                    ExchangeError::Timeout(format!("{method:?} {url}: {text}"))
                } else {
                    ExchangeError::Transport(format!("{method:?} {url}: {text}"))
                });
            }
        };
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        if tracing::enabled!(tracing::Level::DEBUG) {
            let preview: String = body.chars().take(4_000).collect();
            tracing::debug!(
                method = ?method,
                path,
                status = %status,
                body = %crate::redact::redact(&preview),
                "venue signed response"
            );
        }
        if !status.is_success() {
            // A rejected timestamp means the measured offset is wrong; drop it
            // so the next call re-measures instead of failing forever.
            if body.contains("-1021") {
                self.offset_at.store(0, Ordering::Relaxed);
            }
            let message = format!("binance {path} {status}: {body}");
            // A server-side failure is not a refusal. The order the venue was
            // asked to place may be resting. Only a 4xx is "no".
            return Err(if status.is_server_error() {
                ExchangeError::Transport(message)
            } else {
                ExchangeError::Other(message)
            });
        }
        serde_json::from_str(&body)
            .map_err(|e| ExchangeError::Other(format!("{path}: {e}: {body}")))
    }

    async fn filters(&self, symbol: &str) -> Result<(Decimal, Decimal), ExchangeError> {
        {
            let cache = self.filters_cache.lock().await;
            if let Some(hit) = cache.get(symbol) {
                return Ok(*hit);
            }
        }
        let value = self.get_public("/fapi/v1/exchangeInfo").await?;
        let instruments = parse_exchange_info(&value).map_err(ExchangeError::Other)?;
        let mut cache = self.filters_cache.lock().await;
        for instrument in instruments {
            cache.insert(
                instrument.symbol.clone(),
                (instrument.lot_size, instrument.tick_size),
            );
        }
        cache
            .get(symbol)
            .copied()
            .ok_or_else(|| ExchangeError::Other(format!("no venue filters for {symbol}")))
    }

    /// The symbol's lot size. Boot instruments first (they survive an
    /// `exchangeInfo` outage), then the venue's own filters. There is no
    /// default: a guessed step size produces an order the venue rejects, and
    /// for a close that rejection leaves the position open.
    async fn lot_size(&self, symbol: &str) -> Result<Decimal, ExchangeError> {
        if let Some(lot) = self.lot_sizes.get(symbol).copied().filter(|l| !l.is_zero()) {
            return Ok(lot);
        }
        self.filters(symbol)
            .await
            .map(|(lot, _)| lot)
            .map_err(|err| ExchangeError::Other(format!("no lot size for {symbol}: {err}")))
    }

    async fn tick_size(&self, symbol: &str) -> Result<Decimal, ExchangeError> {
        self.filters(symbol).await.map(|(_, tick)| tick)
    }

    async fn bracket_cap(&self, symbol: &str, notional: Decimal) -> Option<f64> {
        let value = self
            .signed(SignedMethod::Get, "/fapi/v1/leverageBracket", "")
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

    /// Set isolated margin and the requested leverage. Best-effort: some
    /// symbols reject a redundant margin-type change.
    ///
    /// Only entries call this. A reduction must not move the position's margin
    /// or leverage, and must not spend three signed calls on the way out.
    ///
    /// The returned leverage is the one the venue acknowledged. When it cannot
    /// be confirmed the requested value is returned and reconciliation corrects
    /// it from `positionRisk` on the next pass; the order itself is not held
    /// hostage to a call whose failure is usually cosmetic.
    pub async fn prepare(
        &self,
        symbol: &str,
        notional: Decimal,
        leverage: f64,
    ) -> Result<f64, ExchangeError> {
        let margin = format!(
            "symbol={symbol}&marginType={}",
            self.margin_mode.to_uppercase()
        );
        if let Err(err) = self
            .signed(SignedMethod::Post, "/fapi/v1/marginType", &margin)
            .await
        {
            // -4046 is "no need to change margin type", which is the normal
            // answer once the symbol is already isolated.
            tracing::debug!("margin type not changed for {symbol}: {err}");
        }

        let cap = self.bracket_cap(symbol, notional).await.unwrap_or(leverage);
        let effective = leverage.min(cap).max(1.0);
        tracing::debug!(
            symbol,
            requested_leverage = leverage,
            bracket_cap = cap,
            effective_leverage = effective,
            notional = %notional,
            "venue leverage prepared"
        );
        let lev = format!("symbol={symbol}&leverage={}", effective.round() as i64);
        match self
            .signed(SignedMethod::Post, "/fapi/v1/leverage", &lev)
            .await
        {
            Ok(value) => Ok(parse_leverage(&value).unwrap_or(effective)),
            Err(err) => {
                tracing::warn!("leverage not confirmed for {symbol}: {err}");
                Ok(effective)
            }
        }
    }

    async fn read_order(&self, symbol: &str, key: &str) -> Result<Value, ExchangeError> {
        let query = format!("symbol={symbol}&{key}");
        self.signed(SignedMethod::Get, "/fapi/v1/order", &query)
            .await
    }

    /// Look an order up by its client id after a timeout. A timed-out request
    /// may have been filled; believing it failed would open a second position.
    async fn recover_order(
        &self,
        symbol: &str,
        client_order_id: &str,
    ) -> Result<Value, ExchangeError> {
        let value = self
            .read_order(symbol, &format!("origClientOrderId={client_order_id}"))
            .await?;
        let fill = parse_order_fill(&value).map_err(ExchangeError::Other)?;
        if fill.qty > Decimal::ZERO && fill.price > Decimal::ZERO {
            tracing::warn!("recovered order {client_order_id} after timeout");
            Ok(value)
        } else {
            Err(ExchangeError::Timeout(format!(
                "order {client_order_id} is {} at the venue; not treating it as a fill",
                fill.status
            )))
        }
    }

    /// Resolve a fill the acknowledgement could not price, best-effort.
    ///
    /// The acknowledgement already proved the order filled, so a failed read
    /// is not a reason to discard it. Try the order read, then the order's own
    /// trade rows, and return whatever price was learned. The caller decides
    /// what an unresolved fill means; this function never errors, so a
    /// transport failure on one source cannot hide a fill the next can price.
    ///
    /// Each read is bounded by `ORDER_TIMEOUT` and this runs under the
    /// execution lock, so the worst case is a bounded delay, not a hang.
    async fn resolve_fill(
        &self,
        symbol: &str,
        client_order_id: Option<&str>,
        mut ack: crate::exchange::binance::parse::OrderFill,
    ) -> crate::exchange::binance::parse::OrderFill {
        if ack.price > Decimal::ZERO {
            return ack;
        }
        let key = match (client_order_id, ack.order_id) {
            (Some(client_id), _) => Some(format!("origClientOrderId={client_id}")),
            (None, Some(order_id)) => Some(format!("orderId={order_id}")),
            (None, None) => None,
        };
        if let Some(key) = key {
            let read = self
                .read_order(symbol, &key)
                .await
                .and_then(|value| parse_order_fill(&value).map_err(ExchangeError::Other));
            match read {
                Ok(read) => {
                    if read.qty > Decimal::ZERO {
                        ack.qty = read.qty;
                    }
                    if !read.status.is_empty() {
                        ack.status = read.status;
                    }
                    if ack.order_id.is_none() {
                        ack.order_id = read.order_id;
                    }
                    if read.price > Decimal::ZERO {
                        ack.price = read.price;
                        tracing::warn!(
                            symbol,
                            order_id = ?ack.order_id,
                            price = %ack.price,
                            "recovered fill price from the order read"
                        );
                        return ack;
                    }
                }
                Err(err) => tracing::warn!(symbol, %err, "order read failed"),
            }
        }
        if let Some(order_id) = ack.order_id {
            match self.order_trades(symbol, order_id).await {
                Ok(trades) => {
                    if ack.qty <= Decimal::ZERO {
                        ack.qty = trades.qty;
                    }
                    if let Some(price) = trades.average_price() {
                        ack.price = price;
                        tracing::warn!(
                            symbol,
                            order_id,
                            price = %price,
                            "recovered fill price from the order's trade rows"
                        );
                    }
                }
                Err(err) => tracing::warn!(symbol, order_id, %err, "order trades unreadable"),
            }
        }
        ack
    }

    /// The trade rows the venue recorded for one order.
    async fn order_trades(
        &self,
        symbol: &str,
        order_id: i64,
    ) -> Result<crate::exchange::binance::parse::TradeSummary, ExchangeError> {
        let query = format!("symbol={symbol}&orderId={order_id}");
        let value = self
            .signed(SignedMethod::Get, "/fapi/v1/userTrades", &query)
            .await?;
        parse_order_trades(&value, Some(order_id), "USDT").map_err(ExchangeError::Other)
    }

    /// The commission the venue charged for one order.
    async fn order_fee(&self, symbol: &str, order_id: i64) -> Decimal {
        let query = format!("symbol={symbol}&orderId={order_id}");
        match self
            .signed(SignedMethod::Get, "/fapi/v1/userTrades", &query)
            .await
        {
            Ok(value) => match parse_user_trades_fee(&value, "USDT") {
                Ok(fees) => {
                    if !fees.other.is_empty() {
                        tracing::warn!(
                            "order {order_id} paid commission in another asset: {:?} (not booked)",
                            fees.other
                        );
                    }
                    fees.quote
                }
                Err(err) => {
                    tracing::warn!("commission unreadable for order {order_id}: {err}");
                    Decimal::ZERO
                }
            },
            Err(err) => {
                tracing::warn!("commission unavailable for order {order_id}: {err}");
                Decimal::ZERO
            }
        }
    }

    async fn place_protective(
        &self,
        symbol: &str,
        side: Side,
        kind: &str,
        trigger: Decimal,
        client_id: &str,
    ) -> Result<(), ExchangeError> {
        let tick = self.tick_size(symbol).await?;
        let body = protective_body(symbol, side, kind, trigger, tick, client_id)
            .map_err(ExchangeError::Other)?;
        self.signed(SignedMethod::Post, "/fapi/v1/algoOrder", &body)
            .await
            .map(|_| ())
    }

    /// True when the symbol already carries an algo order with this id.
    ///
    /// A failed placement is not proof that no order exists: a `5xx` or a lost
    /// response can hide a resting leg. Retrying blind would place a second
    /// stop; asking first makes the retry a no-op when the first attempt landed.
    async fn protective_resting(&self, symbol: &str, client_id: &str) -> bool {
        let query = format!("symbol={symbol}");
        match self
            .signed(SignedMethod::Get, "/fapi/v1/openAlgoOrders", &query)
            .await
        {
            Ok(value) => value.as_array().is_some_and(|rows| {
                rows.iter()
                    .any(|row| row["clientAlgoId"].as_str() == Some(client_id))
            }),
            Err(_) => false,
        }
    }

    /// Place one protective leg, retrying only failures that can succeed on a
    /// second try. The client id stays the same across attempts so a landed
    /// order is found by `protective_resting` instead of being duplicated.
    async fn place_leg(
        &self,
        symbol: &str,
        side: Side,
        kind: &str,
        trigger: Decimal,
        client_id: &str,
    ) -> Result<(), ExchangeError> {
        for attempt in 0..3 {
            match self
                .place_protective(symbol, side, kind, trigger, client_id)
                .await
            {
                Ok(()) => return Ok(()),
                Err(err) => {
                    // -4116: this client id already names a resting order. The
                    // leg the engine thought it had lost is there; closing the
                    // position instead would flatten a protected position.
                    if duplicate_client_id(&err) {
                        return Ok(());
                    }
                    if !err.is_transient() || attempt == 2 {
                        return Err(err);
                    }
                    if self.protective_resting(symbol, client_id).await {
                        return Ok(());
                    }
                    backoff(attempt).await;
                }
            }
        }
        Err(ExchangeError::Other(format!(
            "{kind} for {symbol} was not accepted"
        )))
    }
}

enum SignedMethod {
    Get,
    Post,
    Delete,
}

impl std::fmt::Debug for SignedMethod {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Get => f.write_str("GET"),
            Self::Post => f.write_str("POST"),
            Self::Delete => f.write_str("DELETE"),
        }
    }
}

async fn backoff(attempt: u32) {
    // Enough to clear a burst without holding a cycle for long.
    let ms = match attempt {
        0 => 150,
        _ => 400,
    };
    tokio::time::sleep(Duration::from_millis(ms)).await;
}

/// The client's error text plus its source chain.
///
/// `error sending request for url (…)` is the same sentence for a refused
/// connect, a DNS failure, a TLS handshake and a reset — the cause is the only
/// part that says which. Without it a transport failure in the log or an alert
/// cannot be diagnosed, only restarted.
fn failure_text(err: &reqwest::Error) -> String {
    let mut text = err.to_string();
    let mut source = std::error::Error::source(err);
    while let Some(cause) = source {
        text.push_str(": ");
        text.push_str(&cause.to_string());
        source = cause.source();
    }
    text
}

/// True when the venue refused the order because its client id is already in
/// use. That is the venue telling us the order exists, not a failure.
fn duplicate_client_id(err: &ExchangeError) -> bool {
    match err {
        ExchangeError::Other(message) => {
            message.contains("-4116") || message.to_lowercase().contains("duplicate")
        }
        // A fully-known fill outcome never comes from the algo-leg path.
        ExchangeError::Timeout(_)
        | ExchangeError::Transport(_)
        | ExchangeError::FilledWithoutPrice { .. } => false,
    }
}

#[async_trait]
impl Executor for BinanceExecutor {
    fn kind(&self) -> &'static str {
        "binance"
    }

    fn has_venue(&self) -> bool {
        true
    }

    async fn place(&self, req: OrderReq) -> Result<Fill, ExchangeError> {
        tracing::debug!(
            symbol = %req.symbol,
            side = ?req.side,
            qty = %req.qty,
            notional = %req.notional,
            leverage = req.leverage,
            reduce_only = req.reduce_only,
            client_order_id = ?req.client_order_id,
            "venue order"
        );
        // A reduction is an exit: it must not change margin type or leverage.
        // Beyond the semantics, `prepare` spends three signed calls inside the
        // execution lock on the way out of a position.
        let effective = if req.reduce_only {
            req.leverage
        } else {
            self.prepare(&req.symbol, req.notional, req.leverage)
                .await?
        };

        let lot = self.lot_size(&req.symbol).await?;
        let query = market_body(&req, lot)?;

        let value = match self
            .signed(SignedMethod::Post, "/fapi/v1/order", &query)
            .await
        {
            Ok(value) => value,
            Err(err) if err.is_ambiguous() => match &req.client_order_id {
                Some(cid) => self.recover_order(&req.symbol, cid).await?,
                None => return Err(err),
            },
            Err(err) => return Err(err),
        };

        let order = parse_order_fill(&value).map_err(ExchangeError::Other)?;
        // A market-order acknowledgement can report the fill quantity without
        // a price, and can even report `FILLED` with no quantity. Either shape
        // is still a fill. Resolve it from the order read, then the trade rows,
        // before treating a real fill as an error and leaving the position
        // naked.
        let unresolved =
            order.price <= Decimal::ZERO && (order.qty > Decimal::ZERO || order.status == "FILLED");
        let order = if unresolved {
            self.resolve_fill(&req.symbol, req.client_order_id.as_deref(), order)
                .await
        } else {
            order
        };
        // A fill with no price is not a cheap fill. Writing a zero price into
        // the mark map would look like a collapsed market and trip every stop.
        if order.qty <= Decimal::ZERO {
            return Err(ExchangeError::Other(format!(
                "order filled nothing (status {})",
                order.status
            )));
        }
        if order.price <= Decimal::ZERO {
            return Err(ExchangeError::FilledWithoutPrice {
                symbol: req.symbol,
                qty: order.qty,
                status: order.status,
            });
        }

        // The venue's own commission, from the trade rows. The order response
        // has no `commission` field, so the old top-level read always returned
        // zero and every live fill looked free.
        let fee = match order.order_id {
            Some(id) => self.order_fee(&req.symbol, id).await,
            None => Decimal::ZERO,
        };

        Ok(Fill {
            symbol: req.symbol,
            side: req.side,
            qty: order.qty,
            price: order.price,
            fee,
            leverage: effective,
        })
    }

    async fn account(&self) -> Result<Option<VenueAccount>, ExchangeError> {
        let account = self
            .signed(SignedMethod::Get, "/fapi/v2/account", "")
            .await?;
        let risk = self
            .signed(SignedMethod::Get, "/fapi/v2/positionRisk", "")
            .await?;
        let orders = self
            .signed(SignedMethod::Get, "/fapi/v1/openAlgoOrders", "")
            .await?;
        assemble_account(&account, &risk, &orders)
            .map(Some)
            .map_err(ExchangeError::Other)
    }

    async fn fills_since(
        &self,
        symbol: &str,
        since_ms: i64,
    ) -> Result<Vec<VenueFill>, ExchangeError> {
        // A page of the venue's history is not the newest page. `limit`
        // truncates an ascending-by-id record from its oldest row, so one
        // small read can be entirely older than the window being asked
        // about — which is how a fill from a previous trade once became the
        // close of the current one. Page forward by trade id until the page
        // is short or stops advancing, and let the timestamp decide what is
        // inside the window.
        const PAGE: usize = 1000;
        // The venue serves a seven-day history. Asking for more is an error,
        // not an empty answer, so the first read starts no earlier than that.
        let floor_ms = (chrono::Utc::now().timestamp_millis() - SEVEN_DAYS_MS).max(0);
        let mut fills: Vec<VenueFill> = Vec::new();
        let mut seen: std::collections::HashSet<i64> = std::collections::HashSet::new();
        let mut from_id: Option<i64> = None;
        loop {
            let query = match from_id {
                Some(id) => format!("symbol={symbol}&fromId={id}&limit={PAGE}"),
                None if since_ms > floor_ms => {
                    format!("symbol={symbol}&startTime={since_ms}&limit={PAGE}")
                }
                None => format!("symbol={symbol}&limit={PAGE}"),
            };
            let value = self
                .signed(SignedMethod::Get, "/fapi/v1/userTrades", &query)
                .await?;
            let Some(rows) = value.as_array() else {
                break;
            };
            let mut fresh_rows = 0usize;
            let mut last_id = 0i64;
            for row in rows {
                let id = row["id"].as_i64().unwrap_or(0);
                last_id = last_id.max(id);
                if id != 0 && !seen.insert(id) {
                    continue;
                }
                fresh_rows += 1;
                let Ok(fill) = parse_user_trade(row) else {
                    continue;
                };
                if fill.ts_ms > 0 && fill.ts_ms >= since_ms {
                    fills.push(fill);
                }
            }
            if rows.len() < PAGE || last_id == 0 || fresh_rows == 0 {
                break;
            }
            from_id = Some(last_id);
        }
        fills.sort_by_key(|fill| fill.ts_ms);
        Ok(fills)
    }

    /// Refuse an account in hedge mode. Every order this engine sends omits
    /// `positionSide`, which Binance reads as `BOTH` and rejects with `-4061`
    /// on a dual-side account. Better to refuse at boot than to fail every
    /// order after the first decision.
    async fn ensure_tradeable(&self) -> Result<(), ExchangeError> {
        let value = self
            .signed(SignedMethod::Get, "/fapi/v1/positionSide/dual", "")
            .await?;
        match parse_dual_side(&value) {
            Ok(false) => Ok(()),
            Ok(true) => Err(ExchangeError::Other(
                "account is in hedge (dual-side) mode; autobees requires one-way mode".into(),
            )),
            Err(err) => Err(ExchangeError::Other(err)),
        }
    }

    /// Replace every resting protective order for the symbol with the ones the
    /// engine currently wants. A zero quantity cancels and places nothing.
    async fn sync_protection(
        &self,
        symbol: &str,
        side: Side,
        qty: Decimal,
        stop_px: Option<Decimal>,
        take_profit_px: Option<Decimal>,
    ) -> Result<(), ExchangeError> {
        tracing::debug!(
            symbol,
            ?side,
            qty = %qty,
            stop = ?stop_px,
            take_profit = ?take_profit_px,
            "venue protection sync"
        );
        let query = format!("symbol={symbol}");
        // Cancel first, always: an add or a re-open that placed a second
        // close-all order would otherwise be closed by the stale one. Algo
        // orders are their own book; `allOpenOrders` would not touch them.
        //
        // A transient failure here is retried like any other leg: leaving the
        // old orders in place while adding new ones is how a stale trigger
        // survives to fire against a future position. If the cancel still
        // fails, nothing new is placed and the old protection stands.
        let mut cancel_err = None;
        for attempt in 0..3 {
            match self
                .signed(SignedMethod::Delete, "/fapi/v1/algoOpenOrders", &query)
                .await
            {
                Ok(_) => {
                    cancel_err = None;
                    break;
                }
                // -2011 is "unknown order": there was nothing to cancel.
                Err(err) if err.to_string().contains("-2011") => {
                    cancel_err = None;
                    break;
                }
                Err(err) if err.is_transient() && attempt < 2 => {
                    backoff(attempt).await;
                    cancel_err = Some(err);
                }
                Err(err) => {
                    cancel_err = Some(err);
                    break;
                }
            }
        }
        if let Some(err) = cancel_err {
            return Err(err);
        }
        if qty <= Decimal::ZERO {
            return Ok(());
        }
        let now = local_ms();
        if let Some(stop) = stop_px {
            let client_id = protective_client_id(
                symbol,
                now,
                self.leg_seq.fetch_add(1, Ordering::Relaxed),
                'S',
            );
            if let Err(err) = self
                .place_leg(symbol, side, "STOP_MARKET", stop, &client_id)
                .await
            {
                // A position with no venue-side stop is protected only by this
                // process. Leaving it open is the worse of the two failures.
                if qty > Decimal::ZERO {
                    let close = OrderReq {
                        symbol: symbol.into(),
                        side: side.exit_side(),
                        notional: qty * stop,
                        qty,
                        leverage: 1.0,
                        client_order_id: Some(protective_client_id(
                            symbol,
                            now,
                            self.leg_seq.fetch_add(1, Ordering::Relaxed),
                            'X',
                        )),
                        stop_px: None,
                        take_profit_px: None,
                        reduce_only: true,
                    };
                    let outcome = self.place(close).await;
                    return Err(ExchangeError::Other(match outcome {
                        Ok(_) => {
                            format!("stop not placed for {symbol}; position closed reduce-only")
                        }
                        Err(close_err) => format!(
                            "stop not placed for {symbol}; reduce-only close also failed: {close_err}"
                        ),
                    }));
                }
                return Err(err);
            }
        }
        if let Some(take_profit) = take_profit_px {
            let client_id = protective_client_id(
                symbol,
                now,
                self.leg_seq.fetch_add(1, Ordering::Relaxed),
                'T',
            );
            if let Err(err) = self
                .place_leg(symbol, side, "TAKE_PROFIT_MARKET", take_profit, &client_id)
                .await
            {
                // Losing the take profit leaves a stop in place: journalled,
                // not escalated into closing the position.
                tracing::warn!("take profit not placed for {symbol}: {err}");
            }
        }
        Ok(())
    }

    async fn funding_since(&self, since_ms: i64) -> Result<Decimal, ExchangeError> {
        let query = format!("incomeType=FUNDING_FEE&startTime={since_ms}&limit=1000");
        let value = self
            .signed(SignedMethod::Get, "/fapi/v1/income", &query)
            .await?;
        parse_funding_income(&value).map_err(ExchangeError::Other)
    }
}

/// Round down to a whole number of venue steps (lot size or tick size).
pub fn round_step(value: Decimal, step: Decimal) -> Decimal {
    if step <= Decimal::ZERO {
        return value;
    }
    (value / step).floor() * step
}

/// The venue-side id of one protective leg.
///
/// Unique across restarts (the millisecond clock) and inside one decision (the
/// sequence), and short enough for the venue's 36-character limit even for a
/// 20-character symbol.
pub fn protective_client_id(symbol: &str, now_ms: i64, seq: u64, leg: char) -> String {
    format!(
        "abp{}{}{:03}{leg}",
        &symbol[..symbol.len().min(12)],
        now_ms,
        seq % 1000
    )
}

/// The urlencoded body of a protective conditional order.///
/// `closePosition=true` closes whatever position exists when the trigger
/// fires, so the order carries no `quantity` and no `reduceOnly` (the venue
/// forbids both). `workingType=MARK_PRICE` matches the price the local guard
/// judges stops against.
pub fn protective_body(
    symbol: &str,
    side: Side,
    kind: &str,
    trigger: Decimal,
    tick: Decimal,
    client_id: &str,
) -> Result<String, String> {
    let exit_side = match side {
        Side::Long => "SELL",
        Side::Short => "BUY",
    };
    let trigger = round_step(trigger, tick);
    if trigger <= Decimal::ZERO {
        return Err(format!("protective price for {symbol} rounds to zero"));
    }
    Ok(format!(
        "algoType=CONDITIONAL&symbol={symbol}&side={exit_side}&type={kind}&triggerPrice={}&closePosition=true&workingType=MARK_PRICE&clientAlgoId={client_id}",
        trigger.normalize()
    ))
}

/// The urlencoded body of a market order.
///
/// `quantity` is the unit: a USDⓈ-M `MARKET` order requires it, and the venue
/// has no `quoteOrderQty` for this market. The quantity is rounded down to the
/// symbol's step so a position's full precision survives the trip, and
/// normalised so the venue sees `10`, not `10.000`.
pub fn market_body(req: &OrderReq, lot: Decimal) -> Result<String, ExchangeError> {
    let side = match req.side {
        Side::Long => "BUY",
        Side::Short => "SELL",
    };
    let qty = round_step(req.qty, lot);
    if qty <= Decimal::ZERO {
        return Err(ExchangeError::Other(format!(
            "quantity for {} rounds to zero at the venue step",
            req.symbol
        )));
    }
    let mut body = format!(
        "symbol={}&side={side}&type=MARKET&quantity={}&newOrderRespType=RESULT",
        req.symbol,
        qty.normalize()
    );
    if req.reduce_only {
        body.push_str("&reduceOnly=true");
    }
    if let Some(cid) = &req.client_order_id {
        body.push_str("&newClientOrderId=");
        body.push_str(cid);
    }
    Ok(body)
}

fn local_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}
