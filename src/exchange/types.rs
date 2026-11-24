use std::collections::HashMap;

use async_trait::async_trait;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Side {
    Long,
    Short,
}

/// True when the symbol is quoted in USDT. The agent analyses only USDT pairs.
pub fn is_usdt_pair(symbol: &str) -> bool {
    symbol.ends_with("USDT")
}

impl Side {
    pub fn signum(self) -> Decimal {
        match self {
            Self::Long => Decimal::ONE,
            Self::Short => -Decimal::ONE,
        }
    }

    /// The side that exits a position held on this side. A fill on the
    /// opposite side reduces the position; a fill on the same side adds to it.
    #[must_use]
    pub fn exit_side(self) -> Self {
        match self {
            Self::Long => Self::Short,
            Self::Short => Self::Long,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Candle {
    pub open_time: i64,
    pub open: Decimal,
    pub high: Decimal,
    pub low: Decimal,
    pub close: Decimal,
    pub volume: Decimal,
    /// Traded value in the quote asset over the bar.
    pub quote_volume: Decimal,
    /// The part of `quote_volume` that was taker buys. `None` would be
    /// indistinguishable from "no buying" at the type level, so an exchange
    /// that does not report it uses zero and the flow reading abstains.
    pub taker_buy_quote_volume: Decimal,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Instrument {
    pub symbol: String,
    pub min_notional: Decimal,
    pub lot_size: Decimal,
    pub tick_size: Decimal,
    pub underlying_type: String,
    pub status: String,
    pub quote_asset: String,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct Funding {
    pub rate: Decimal,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct Ticker {
    pub last: Decimal,
    /// The mark price, when the venue reports one. The live venue triggers
    /// resting stops on the mark, so the paper guard must compare against
    /// the same price or paper and live diverge.
    pub mark: Option<Decimal>,
}

impl Ticker {
    /// The price a stop is judged against. The live venue triggers resting
    /// stops on the mark price, so paper uses the mark too; the last trade
    /// price is only the fallback for a venue that reports no mark.
    pub fn stop_reference(&self) -> Decimal {
        self.mark.unwrap_or(self.last)
    }
}

/// One open position exactly as the venue reports it.
///
/// This is the truth the engine's local book must be reconciled against. The
/// local ledger is a cache: after a restart, a venue-side stop trigger, or a
/// missed response, only the venue knows what is actually held.
#[derive(Debug, Clone, PartialEq)]
pub struct VenuePosition {
    pub symbol: String,
    pub side: Side,
    /// Positive base units. The side carries the direction.
    pub qty: Decimal,
    pub entry: Decimal,
    pub leverage: f64,
    /// The resting stop the venue will honour, read back from its open orders.
    pub stop_px: Option<Decimal>,
    pub take_profit_px: Option<Decimal>,
}

/// The account as the venue reports it.
///
/// Binance reports `totalWalletBalance` (realised cash) and
/// `totalMarginBalance` (wallet + unrealised). The engine's ledger models the
/// same two numbers as `cash` and `equity`, so both are carried explicitly
/// rather than derived: with isolated margin the venue's own split is the only
/// one that adds up.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct VenueAccount {
    /// Realised cash: the venue's wallet balance.
    pub wallet: Decimal,
    /// Wallet plus unrealised PnL, as the venue reports the account value.
    pub equity: Decimal,
    pub positions: Vec<VenuePosition>,
    /// Symbols with resting orders but no position. A close-all stop left
    /// behind by a closed trade lives here until it is cancelled.
    pub orphan_orders: Vec<String>,
}

impl VenueAccount {
    /// The ledger's `cash`: the venue's realised balance.
    pub fn realised_cash(&self) -> Decimal {
        self.wallet
    }
}

#[derive(Debug, Clone)]
pub struct OrderReq {
    pub symbol: String,
    pub side: Side,
    /// The sizing intent, in quote currency. Used for margin accounting and
    /// the fill record; the venue is told the base quantity below.
    pub notional: Decimal,
    /// The exact base quantity to trade.
    ///
    /// One number, computed once at the price the decision was made on, for
    /// entries and reductions alike. A venue order sized by notional would
    /// fill a different quantity at its own price, which is how paper and live
    /// drift apart and how a close leaves dust.
    pub qty: Decimal,
    /// Explicit leverage; `None` means the venue default.
    pub leverage: f64,
    /// Venue-side idempotency key. A retried order with the same id is
    /// rejected by the venue instead of filling twice, and a lost response
    /// can be looked up instead of guessed at.
    pub client_order_id: Option<String>,
    pub stop_px: Option<Decimal>,
    pub take_profit_px: Option<Decimal>,
    pub reduce_only: bool,
}

#[derive(Debug, Clone)]
pub struct Fill {
    pub symbol: String,
    pub side: Side,
    pub qty: Decimal,
    pub price: Decimal,
    pub fee: Decimal,
    pub leverage: f64,
}

/// One trade the venue reports, with the timestamp needed to tell a fresh
/// fill from an old one.
#[derive(Debug, Clone, PartialEq)]
pub struct VenueFill {
    pub symbol: String,
    pub side: Side,
    pub qty: Decimal,
    pub price: Decimal,
    pub fee: Decimal,
    pub ts_ms: i64,
}

#[derive(Debug, thiserror::Error)]
pub enum ExchangeError {
    #[error("exchange error: {0}")]
    Other(String),
    /// The request may or may not have reached the venue. An order that timed
    /// out is not a failed order: it has to be looked up by its client id
    /// before the engine is allowed to believe anything about it.
    #[error("exchange timeout: {0}")]
    Timeout(String),
    /// The venue did not answer, or answered from the server side. Like a
    /// timeout, this is not a refusal: the order may be resting or filled.
    #[error("exchange transport: {0}")]
    Transport(String),
    /// The order filled, but no source could price it. This is not a rejected
    /// order: the position may exist at the venue, so the caller must re-read
    /// the account before doing anything else.
    #[error("order for {symbol} filled {qty} but the venue reported no price (status {status})")]
    FilledWithoutPrice {
        symbol: String,
        qty: Decimal,
        status: String,
    },
}

impl ExchangeError {
    /// True when the venue may have acted even though no successful response
    /// came back. Only these are resolved by lookup; a `4xx` is the venue
    /// saying no.
    #[must_use]
    pub fn is_ambiguous(&self) -> bool {
        matches!(self, Self::Timeout(_) | Self::Transport(_))
    }

    /// True when the same call may succeed if it is made again.
    ///
    /// A `4xx` body is the venue refusing the request, and repeating it
    /// repeats the refusal. The exceptions are the answers that name a
    /// transient condition rather than a bad parameter: `-1021` is clock skew
    /// (the signer drops its cached offset on that error, so the next attempt
    /// re-measures), and `429`/`418` are rate limits.
    #[must_use]
    pub fn is_transient(&self) -> bool {
        match self {
            Self::Timeout(_) | Self::Transport(_) => true,
            Self::Other(message) => {
                message.contains("-1021") || message.contains(" 429 ") || message.contains(" 418 ")
            }
            Self::FilledWithoutPrice { .. } => false,
        }
    }
}

#[async_trait]
pub trait MarketApi: Send + Sync {
    async fn candles(
        &self,
        symbol: &str,
        interval: &str,
        limit: usize,
    ) -> Result<Vec<Candle>, ExchangeError>;
    async fn instruments(&self) -> Result<Vec<Instrument>, ExchangeError>;
    /// 24h quote volume per symbol, used to rank the universe. Providers that
    /// cannot supply it return an empty map.
    async fn quote_volumes(&self) -> Result<HashMap<String, Decimal>, ExchangeError> {
        Ok(HashMap::new())
    }
    async fn funding(&self, symbol: &str) -> Result<Funding, ExchangeError>;
    async fn open_interest(&self, symbol: &str) -> Result<Decimal, ExchangeError>;
    async fn ticker(&self, symbol: &str) -> Result<Ticker, ExchangeError>;
}

#[async_trait]
pub trait Executor: Send + Sync {
    async fn place(&self, req: OrderReq) -> Result<Fill, ExchangeError>;

    /// Which executor built this: `sim` or `binance`.
    fn kind(&self) -> &'static str {
        "executor"
    }

    /// True when the executor trades against a real venue, so its account is
    /// the source of truth and the local ledger must be reconciled against it.
    fn has_venue(&self) -> bool {
        false
    }

    /// The venue's account, or `None` when there is no venue (paper).
    async fn account(&self) -> Result<Option<VenueAccount>, ExchangeError> {
        Ok(None)
    }

    /// Every fill the venue reports for `symbol` at or after `since_ms`,
    /// oldest first. Used after an order whose result is unknown, and when
    /// reconciling a position that vanished.
    ///
    /// The venue's history is a paginated record, not a time window: one
    /// page of it can lie entirely before the window a caller cares about,
    /// and a page's last row is not the newest fill in the account. Callers
    /// name the window; the executor reads that window and returns nothing
    /// outside it. An empty vec means "the venue reports no such fill", never
    /// "here is the newest one, whatever its age".
    async fn fills_since(
        &self,
        _symbol: &str,
        _since_ms: i64,
    ) -> Result<Vec<VenueFill>, ExchangeError> {
        Ok(Vec::new())
    }

    /// Refuse to trade an account the engine cannot operate safely. The live
    /// executor rejects hedge (dual-side) mode here; paper has nothing to
    /// check.
    async fn ensure_tradeable(&self) -> Result<(), ExchangeError> {
        Ok(())
    }

    /// Make the venue's resting protection match what the engine wants for
    /// this position. Every implementation is idempotent and replaces the
    /// previous protective orders rather than adding to them.
    ///
    /// A zero `qty` means "no position": the venue's orders for the symbol are
    /// cancelled and nothing is placed.
    async fn sync_protection(
        &self,
        _symbol: &str,
        _side: Side,
        _qty: Decimal,
        _stop_px: Option<Decimal>,
        _take_profit_px: Option<Decimal>,
    ) -> Result<(), ExchangeError> {
        Ok(())
    }

    /// Funding paid or received since `since_ms`, in quote currency. Positive
    /// is a cost. Paper has no funding, so it reports zero.
    async fn funding_since(&self, _since_ms: i64) -> Result<Decimal, ExchangeError> {
        Ok(Decimal::ZERO)
    }
}
