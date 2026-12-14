//! What one admitted action does to the book.
//!
//! Sizing, order building, the fill model, the stop scan and the record of
//! what was booked all live here, because the cycle and the shadow replay
//! must answer "what would this action do to the book" the same way. A rule
//! that is true on one path and not the other makes the A/B comparison a
//! comparison of two books rather than two playbooks.
//!
//! Admission is deliberately not this module's business: schema validation,
//! the quorum, and the venue's physical limits run before an intent arrives
//! here, and a recorded intent is not re-admitted on replay.

use std::collections::HashMap;
use std::sync::Arc;

use rust_decimal::Decimal;
use tokio::sync::RwLock;

use crate::agent::memory::{Memory, Thesis};
use crate::agent::metrics;
use crate::agent::protection::VenueProtection;
use crate::agent::types::{Action, EdgeClass, QueenIntent};
use crate::agent::validate::VenueView;
use crate::archive::Archive;
use crate::events::EventBus;
use crate::exchange::types::{Fill, OrderReq, Side};
use crate::ledger::Ledger;

/// The venue-side idempotency key for one intended order.
///
/// A decision is persisted before any order is sent, so `(decision_id, index)`
/// names exactly one intended order. If the response is lost and the engine
/// retries, the venue rejects the duplicate instead of filling it twice, and
/// the engine can look the order up by this id instead of guessing.
pub(crate) fn client_order_id(decision_id: Option<i64>, index: usize) -> String {
    format!("ab{}-{index}", decision_id.unwrap_or(0))
}

/// Round a quantity or notional down to a whole number of venue steps.
pub(crate) fn floor_to(value: Decimal, step: Decimal) -> Decimal {
    if step <= Decimal::ZERO {
        value
    } else {
        (value / step).floor() * step
    }
}

pub(crate) fn to_order(
    intent: &QueenIntent,
    ledger: &Ledger,
    marks: &HashMap<String, Decimal>,
    venue: &dyn VenueView,
    client_order_id: Option<String>,
) -> Result<OrderReq, String> {
    let coin = intent.coin.clone().ok_or_else(|| "no coin".to_string())?;
    let position = ledger.positions.get(&coin);
    // An exit must not be blocked because the feed has not reached the coin:
    // the entry price is the documented fallback for a position's price. New
    // risk is different — it is sized at a price someone actually saw.
    let mark = marks
        .get(&coin)
        .copied()
        .or_else(|| position.map(|pos| pos.entry));
    let reduction = matches!(intent.action, Action::Close | Action::Trim);
    let qty = match intent.action {
        Action::Close => position
            .map(|pos| pos.qty.abs())
            .ok_or_else(|| format!("no {coin} position to close"))?,
        Action::Hold => return Err("a hold is not an order".into()),
        _ => {
            let mark = mark.ok_or_else(|| format!("no mark for {coin}"))?;
            let notional = intent.size_usd.unwrap_or(Decimal::ZERO);
            let sized = floor_to(notional / mark, venue.lot_size(&coin));
            if intent.action == Action::Trim {
                sized.min(position.map_or(Decimal::ZERO, |pos| pos.qty.abs()))
            } else {
                sized
            }
        }
    };
    if qty <= Decimal::ZERO {
        return Err("quantity rounds below the venue step".into());
    }
    if intent.action != Action::Close {
        let price = mark.ok_or_else(|| format!("no mark for {coin}"))?;
        if qty * price < venue.min_notional(&coin) {
            return Err("rounded size is under the venue minimum".into());
        }
    }
    Ok(OrderReq {
        symbol: coin,
        side: intent.side.unwrap_or(Side::Long),
        notional: intent
            .size_usd
            .unwrap_or_else(|| qty * mark.unwrap_or(Decimal::ZERO)),
        qty,
        leverage: intent.leverage.unwrap_or(1.0),
        client_order_id,
        stop_px: intent.stop_px,
        take_profit_px: intent.take_profit_px,
        reduce_only: reduction,
    })
}

/// The cost side of a paper fill: what the venue charges and how far the
/// touch is from the price it fills at.
#[derive(Debug, Clone, Copy, Default)]
pub struct PaperModel {
    pub fee_bps: Decimal,
    pub slip_bps: Decimal,
}

/// The paper fill model: the touch plus a constant slippage, the quantity
/// floored to the venue's step, the fee in basis points.
///
/// `SimExecutor` and the shadow replay both call this, so paper and the
/// replay cannot disagree about what a fill costs. A refusal here is a
/// refusal on both paths for the same reason.
pub fn paper_fill(
    req: &OrderReq,
    mark: Decimal,
    lot: Option<Decimal>,
    model: PaperModel,
) -> Result<Fill, String> {
    let symbol = req.symbol.as_str();
    if mark <= Decimal::ZERO {
        return Err(format!("non-positive mark for {symbol}"));
    }
    let slip = model.slip_bps / Decimal::from(10_000);
    let price = match req.side {
        Side::Long => mark * (Decimal::ONE + slip),
        Side::Short => mark * (Decimal::ONE - slip),
    };
    if price <= Decimal::ZERO {
        return Err(format!("slippage leaves a non-positive price for {symbol}"));
    }
    // The venue rejects a quantity that is not a multiple of its step size,
    // and a position carries far more precision than the venue trades in.
    // Paper rounds down the same way the live venue does.
    let qty = req.qty;
    let qty = match lot.filter(|lot| !lot.is_zero()) {
        Some(lot) => {
            let rounded = (qty / lot).floor() * lot;
            if rounded.is_zero() {
                return Err(format!("quantity below the venue step size for {symbol}"));
            }
            rounded
        }
        None => qty,
    };
    let notional = qty * price;
    Ok(Fill {
        symbol: req.symbol.clone(),
        side: req.side,
        qty,
        price,
        fee: notional * model.fee_bps / Decimal::from(10_000),
        leverage: req.leverage,
    })
}

/// The exit floor: a discretionary close that would realise less than a
/// minimum multiple of the risk taken at entry is refused.
///
/// It is book mechanics, not admission: it decides whether a close reaches
/// the book, so the cycle and the replay must ask the same question. The
/// position alone answers it — a position without a thesis is still a
/// position, and its age is unknown rather than absent.
#[derive(Debug, Clone, Copy, Default)]
pub struct FloorRules {
    /// The smallest R a discretionary close may realise. `0` disables it.
    pub min_profit_r: f64,
    /// Held hours after which the floor stops applying. `0` keeps it always.
    pub stale_hours: u64,
}

/// `Some(r)` when the floor refuses this close, carrying the R it would have
/// realised so the caller can journal the number.
#[must_use]
pub fn floor_veto(
    pos: &crate::ledger::Position,
    mark: Decimal,
    action: Action,
    size_usd: Option<Decimal>,
    held_hours: u64,
    rules: FloorRules,
) -> Option<Decimal> {
    if !matches!(action, Action::Close | Action::Trim) {
        return None;
    }
    // A trim the venue would clamp to the whole position is a close, and is
    // judged as one.
    let full_trim = action == Action::Trim && size_usd.is_some_and(|n| n >= pos.qty.abs() * mark);
    let action = if full_trim { Action::Close } else { action };
    if crate::agent::sizing::would_veto_close(
        pos,
        mark,
        action,
        rules.min_profit_r,
        held_hours,
        rules.stale_hours,
    ) {
        crate::agent::sizing::profit_r(pos, mark)
    } else {
        None
    }
}

/// The deepened book: a cloned handle on the ledger and everything one
/// admitted action needs to become fills, cash and protection. The cycle and
/// the shadow replay cross the same seam (ADR-0006), which is why the rules
/// live behind this interface and not in a `QueenLoop` impl block.
///
/// `Book` is cheap to clone-share: the ledger, marks, memory, archive, bus
/// and protection port are all handles. Nothing here makes a decision; the
/// Queen does that. Everything here could cost money if it were wrong, so
/// all of it is book mechanics.
pub struct Book {
    ledger: Arc<RwLock<Ledger>>,
    marks: Arc<RwLock<HashMap<String, Decimal>>>,
    memory: Arc<Memory>,
    /// Set after construction by the runtime's archive wiring; a mutex only
    /// because the cycle may write it while an exit is mid-flight.
    archive: std::sync::Mutex<Option<Arc<Archive>>>,
    bus: EventBus,
    protect: Arc<dyn VenueProtection>,
    mode: String,
    start_cash: Decimal,
}

impl Book {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        ledger: Arc<RwLock<Ledger>>,
        marks: Arc<RwLock<HashMap<String, Decimal>>>,
        memory: Arc<Memory>,
        bus: EventBus,
        protect: Arc<dyn VenueProtection>,
        mode: String,
        start_cash: Decimal,
    ) -> Self {
        Self {
            ledger,
            marks,
            memory,
            archive: std::sync::Mutex::new(None),
            bus,
            protect,
            mode,
            start_cash,
        }
    }

    pub fn set_archive(&self, archive: Option<Arc<Archive>>) {
        *self.archive.lock().unwrap() = archive;
    }

    fn archive(&self) -> Option<Arc<Archive>> {
        self.archive.lock().unwrap().clone()
    }

    pub(crate) fn ledger(&self) -> &Arc<RwLock<Ledger>> {
        &self.ledger
    }

    pub(crate) fn marks(&self) -> &Arc<RwLock<HashMap<String, Decimal>>> {
        &self.marks
    }

    pub(crate) async fn sync_protection(&self, symbol: &str) {
        self.protect.sync(symbol).await;
    }

    /// Book one exit fill: mark, ledger, trade row, calibration, archive,
    /// thesis close, protection sync. Returns the realized cash delta.
    ///
    /// A fill that leaves a position is a trim: it is attributed but does not
    /// advance the evolution cadence or score the entry. `origin` names the
    /// path that filled the order — `guard`, `recover`, `reconcile`, or a
    /// test — so the journal, the archive and the dashboard event stay
    /// distinguishable.
    /// `closed` is the caller's assertion that this exit is complete: the
    /// cycle passes it for `Action::Close`, the guard for every breach close
    /// (a full-position, reduce-only order by construction), which ends the
    /// thesis even if the venue left dust behind. Other paths pass false and
    /// let the book decide.
    pub async fn apply_exit(&self, fill: &Fill, origin: &str, closed: bool) -> Decimal {
        // A fill price of zero is not a collapsed market, it is a malformed
        // response; it must never become a mark.
        if fill.price > Decimal::ZERO {
            self.marks
                .write()
                .await
                .insert(fill.symbol.clone(), fill.price);
        }
        if !self
            .ledger
            .read()
            .await
            .positions
            .contains_key(&fill.symbol)
        {
            // An exit fill for a coin the book does not hold is a race with
            // another exit or a stale instruction. Applying it would open a
            // position in the opposite direction, so nothing is booked.
            tracing::warn!(
                symbol = %fill.symbol,
                origin,
                "exit fill for a symbol the book does not hold"
            );
            return Decimal::ZERO;
        }
        let cash_before = self.ledger.read().await.cash;
        self.ledger.write().await.apply_fill(fill);
        self.record_exit(fill, cash_before, origin, closed).await
    }

    /// The booking half of an exit, after the fill has been applied to the
    /// book. Both the cycle's discretionary close and the guard's stop close
    /// run through here, so an exit is attributed, scored and archived
    /// identically whichever path filled it.
    ///
    /// `closed` is the caller's assertion that this exit is complete: the
    /// cycle passes it for `Action::Close`, which ends the thesis even if the
    /// venue left dust behind. The guard and the recovery paths leave it
    /// false and let the book decide.
    pub(crate) async fn record_exit(
        &self,
        fill: &Fill,
        cash_before: Decimal,
        origin: &str,
        closed: bool,
    ) -> Decimal {
        let thesis = self.memory.open_thesis_by_coin(&fill.symbol).ok().flatten();
        let (edge, stated) = thesis_edge(thesis.as_ref());
        let cash_after = self.ledger.read().await.cash;
        let pnl = cash_after - cash_before;
        let flat = closed
            || !self
                .ledger
                .read()
                .await
                .positions
                .contains_key(&fill.symbol);
        tracing::debug!(
            symbol = %fill.symbol,
            side = ?fill.side,
            qty = %fill.qty,
            price = %fill.price,
            fee = %fill.fee,
            pnl = %pnl,
            flat,
            origin,
            "exit fill booked"
        );
        if flat {
            // The R multiple is realised PnL over the cash risked at open:
            // notional times the entry-to-stop distance as a fraction of
            // entry. Without a recorded entry, stop and size there is no
            // denominator, and `None` is the honest answer.
            let risk = thesis
                .as_ref()
                .and_then(|t| match (t.entry_px, t.stop_px, t.size_usd) {
                    (Some(e), Some(s), Some(n)) if !e.is_zero() => Some(n * (e - s).abs() / e),
                    _ => None,
                });
            let r = risk.filter(|r| !r.is_zero()).map(|r| pnl / r);
            let _ = self
                .memory
                .record_trade(&fill.symbol, edge.as_str(), pnl, r);
            // A stop exit is a closed trade, so it must be scored like one.
            // The Queen said how confident she was when she opened the edge,
            // and that number is the only thing this exit can be measured
            // against. Without a thesis there is no stated confidence, and a
            // default would be a calibration fiction.
            if let Some(confidence) = stated {
                let realised = if pnl > Decimal::ZERO { 1.0 } else { 0.0 };
                let brier = metrics::brier(confidence, &[realised]);
                let _ =
                    self.memory
                        .append_calibration_for(edge.as_str(), confidence, realised, brier);
                if let Some(archive) = self.archive() {
                    archive.append_daily(
                        "calibration",
                        &serde_json::json!({
                            "ts": chrono::Utc::now().to_rfc3339(),
                            "said": confidence,
                            "realised": realised,
                            "brier": brier,
                            "pnl": pnl.to_string(),
                            "exit": origin,
                        }),
                    );
                }
            }
        } else {
            let _ = self
                .memory
                .record_partial_trade(&fill.symbol, edge.as_str(), pnl);
        }
        if let Some(archive) = self.archive() {
            if flat {
                archive.append_daily(
                    "theses",
                    &serde_json::json!({
                        "event": "close",
                        "coin": fill.symbol,
                        "thesis": thesis.as_ref().map(|t| t.thesis.clone()),
                        "invalidation": thesis.as_ref().map(|t| t.invalidation.clone()),
                        "edge_class": edge.as_str(),
                    }),
                );
            }
            archive.append_daily(
                "fills",
                &serde_json::json!({
                    "symbol": fill.symbol,
                    "side": fill.side,
                    "qty": fill.qty.to_string(),
                    "price": fill.price.to_string(),
                    "leverage": fill.leverage,
                    "exit": origin,
                    "ts": chrono::Utc::now().to_rfc3339(),
                }),
            );
        }
        // The paper book lives in its own snapshot. A close booked through a
        // recovered or reconciled path would otherwise never be saved.
        if self.mode == "paper" {
            let ledger = self.ledger.read().await.clone();
            if let Err(err) = self.memory.save_ledger("paper", self.start_cash, &ledger) {
                tracing::warn!("paper ledger snapshot not saved: {err}");
            }
        }
        if flat {
            let _ = self.memory.close_thesis(&fill.symbol);
        }
        // Only the origins with a row and an event of their own say
        // something; a discretionary or recovered close already journals what
        // it did on its own path.
        match origin {
            "guard" => {
                let _ = self.memory.append_journal(
                    "guard",
                    Some(&fill.symbol),
                    "protection breached; closed",
                    "",
                    None,
                );
                self.bus.publish(
                    "guard_close",
                    serde_json::json!({
                        "symbol": fill.symbol,
                        "price": fill.price.to_string(),
                        "qty": fill.qty.to_string(),
                    }),
                );
            }
            "reconciled" => {
                let _ = self.memory.append_journal(
                    "reconcile_close",
                    Some(&fill.symbol),
                    "closed by venue during reconcile",
                    "",
                    None,
                );
            }
            _ => {}
        }
        // Flat is cancel-only: `sync_protection` cancels the orphaned legs and
        // places nothing for a zero quantity. A trim re-sizes them to what is
        // left, so this runs for both.
        self.protect.sync(&fill.symbol).await;
        pnl
    }
}

pub(crate) fn thesis_edge(thesis: Option<&Thesis>) -> (EdgeClass, Option<f64>) {
    match thesis {
        Some(thesis) => {
            let edge = EdgeClass::parse(&thesis.edge_class).unwrap_or(EdgeClass::Other);
            let stated = (thesis.confidence > 0.0).then_some(thesis.confidence);
            (edge, stated)
        }
        // Attribution follows the entry thesis. A close with no thesis is
        // `other`: the exit intent's declared class describes the exit, not
        // the edge that was scored.
        None => (EdgeClass::Other, None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::types::{EdgeClass, FloorDecision};

    struct TestVenue;

    impl VenueView for TestVenue {
        fn symbol_exists(&self, _symbol: &str) -> bool {
            true
        }

        fn min_notional(&self, _symbol: &str) -> Decimal {
            Decimal::from(5)
        }

        fn bracket_max_leverage(&self, _symbol: &str, _notional: Decimal) -> f64 {
            20.0
        }

        fn lot_size(&self, _symbol: &str) -> Decimal {
            Decimal::new(1, 3)
        }

        fn tick_size(&self, _symbol: &str) -> Decimal {
            Decimal::new(1, 1)
        }

        fn position_qty(&self, _symbol: &str) -> Decimal {
            Decimal::ZERO
        }

        fn position_mark(&self, _symbol: &str) -> Decimal {
            Decimal::ZERO
        }

        fn position_side(&self, _symbol: &str) -> Option<Side> {
            None
        }
    }

    fn open_intent(coin: &str, size_usd: Decimal) -> QueenIntent {
        QueenIntent {
            action: Action::Open,
            coin: Some(coin.into()),
            side: Some(Side::Long),
            size_usd: Some(size_usd),
            leverage: Some(2.0),
            stop_px: None,
            take_profit_px: None,
            edge_class: EdgeClass::MeanReversion,
            thesis: String::new(),
            invalidation: String::new(),
            confidence: 0.6,
            evidence: Vec::new(),
            floor_decision: FloorDecision::Admit,
            floor_reason: String::new(),
            stop_distance_pct: None,
            target_multiple: None,
        }
    }

    /// An order size the venue cannot express is not a small order: it is no
    /// order. Sending it would be rejected by the venue after the decision,
    /// the journal and the margin check all said yes.
    #[test]
    fn an_order_that_rounds_to_zero_is_refused() {
        let marks = HashMap::from([("BTCUSDT".to_string(), Decimal::from(100_000))]);
        let intent = open_intent("BTCUSDT", Decimal::from(6));
        let err = to_order(&intent, &Ledger::default(), &marks, &TestVenue, None).unwrap_err();
        assert!(err.contains("step"), "{err}");
    }

    fn order(qty: Decimal, side: Side) -> OrderReq {
        OrderReq {
            symbol: "BTCUSDT".into(),
            side,
            notional: qty * Decimal::from(100_000),
            qty,
            leverage: 2.0,
            client_order_id: None,
            stop_px: None,
            take_profit_px: None,
            reduce_only: false,
        }
    }

    #[test]
    fn a_paper_fill_pays_slippage_and_floors_to_the_step() {
        let fill = paper_fill(
            &order(Decimal::new(12345, 5), Side::Long),
            Decimal::from(100_000),
            Some(Decimal::new(1, 3)),
            PaperModel {
                fee_bps: Decimal::from(4),
                slip_bps: Decimal::from(5),
            },
        )
        .expect("a fill");
        assert_eq!(fill.qty, Decimal::new(123, 3), "floored to 0.001");
        assert!(fill.price > Decimal::from(100_000), "a buy pays up");
        assert_eq!(
            fill.fee,
            fill.qty * fill.price * Decimal::from(4) / Decimal::from(10_000)
        );
    }

    #[test]
    fn a_paper_fill_below_the_step_is_refused() {
        let err = paper_fill(
            &order(Decimal::new(1, 6), Side::Long),
            Decimal::from(100_000),
            Some(Decimal::new(1, 3)),
            PaperModel::default(),
        )
        .unwrap_err();
        assert!(err.contains("step"), "{err}");
    }
}
