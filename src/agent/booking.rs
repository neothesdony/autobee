//! Booking one exit fill: ledger, trade row, calibration, archive, thesis
//! close, protection sync. Shared by the cycle, the guard, recovery and
//! reconcile so an exit is booked identically on whichever path filled it.

use rust_decimal::Decimal;

use crate::agent::r#loop::QueenLoop;
use crate::agent::memory::Thesis;
use crate::agent::metrics;
use crate::agent::types::EdgeClass;
use crate::exchange::types::Fill;

impl QueenLoop {
    /// Book one exit fill: mark, ledger, trade row, calibration, archive,
    /// thesis close, protection sync. Returns the realized cash delta.
    ///
    /// A fill that leaves a position is a trim: it is attributed but does not
    /// advance the evolution cadence or score the entry. `origin` names the
    /// path that filled the order — `guard`, `recover`, `reconcile`, or a
    /// test — so the journal, the archive and the dashboard event stay
    /// distinguishable.
    pub async fn book_exit(&self, fill: &Fill, origin: &str) -> Decimal {
        // A fill price of zero is not a collapsed market, it is a malformed
        // response; it must never become a mark.
        if fill.price > Decimal::ZERO {
            self.marks
                .write()
                .await
                .insert(fill.symbol.clone(), fill.price);
        }
        if !self.ledger.read().await.positions.contains_key(&fill.symbol) {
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
        self.book_applied(fill, cash_before, origin, false).await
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
    pub(crate) async fn book_applied(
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
        let flat = closed || !self.ledger.read().await.positions.contains_key(&fill.symbol);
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
            let risk = thesis.as_ref().and_then(|t| match (t.entry_px, t.stop_px, t.size_usd) {
                (Some(e), Some(s), Some(n)) if !e.is_zero() => {
                    Some(n * (e - s).abs() / e)
                }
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
                let _ = self
                    .memory
                    .append_calibration(confidence, realised, brier);
                if let Some(archive) = &self.archive {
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
        if let Some(archive) = &self.archive {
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
        if self.cfg.mode == "paper" {
            let ledger = self.ledger.read().await.clone();
            if let Err(err) = self
                .memory
                .save_ledger("paper", self.cfg.start_cash, &ledger)
            {
                tracing::warn!("paper ledger snapshot not saved: {err}");
            }
        }
        if flat {
            let _ = self.memory.close_thesis(&fill.symbol);
        }
        // The guard is the only origin with a row and an event of its own: a
        // recovered or reconciled close already journals what it did.
        if origin == "guard" {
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
        // Flat is cancel-only: `sync_protection` cancels the orphaned legs and
        // places nothing for a zero quantity. A trim re-sizes them to what is
        // left, so this runs for both.
        self.sync_venue_protection(&fill.symbol).await;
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

