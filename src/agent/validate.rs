use rust_decimal::Decimal;
use rust_decimal::prelude::FromPrimitive;
use serde_json::Value;

use crate::agent::risk::RiskContext;
use crate::agent::types::{Action, QueenDecision, QueenIntent};
use crate::exchange::types::{Side, is_usdt_pair};

/// The owner's leverage ceiling. The venue bracket can allow more, but the
/// engine never asks the Queen to reason about that headroom.
pub const MAX_LEVERAGE: u8 = 20;

/// Schema layer: the decision is well-formed. A malformed decision holds,
/// it is never guessed at.
///
/// An action the engine cannot read is dropped rather than refused: one
/// unreadable action must not take the good ones beside it with it. The
/// decision is refused only when nothing survives.
pub fn schema_validate(value: Value) -> Result<QueenDecision, Vec<String>> {
    schema_validate_with_drops(value).map(|(decision, _)| decision)
}

/// The schema layer with its drop reasons. A caller that parses a model reply
/// must be able to say what it discarded: the cycle's own partition runs after
/// the brain has already applied this one, so the reasons exist only here.
pub fn schema_validate_with_drops(
    value: Value,
) -> Result<(QueenDecision, Vec<String>), Vec<String>> {
    let decision: QueenDecision = serde_json::from_value(value).map_err(|e| vec![e.to_string()])?;
    let (kept, mut dropped) = partition_actions(&decision);
    let (kept, invalid) = partition_invalid(&QueenDecision {
        actions: kept,
        reviewed: Vec::new(),
        rationale: String::new(),
    });
    dropped.extend(invalid);
    if kept.is_empty() && !dropped.is_empty() {
        return Err(dropped);
    }
    Ok((
        QueenDecision {
            actions: kept,
            reviewed: decision.reviewed,
            rationale: decision.rationale,
        },
        dropped,
    ))
}

/// The actions of a decision that carry a real trade, and the reasons the
/// others were dropped.
///
/// One unrecognised action must not take the good ones with it, so an
/// action the engine cannot read is dropped and the rest are kept. The
/// decision is only refused when NOTHING survives.
///
/// This is the mechanical half of the fix: `#[serde(other)]` on `Action`
/// stops the array from failing to parse, and this stops the surviving
/// array from being held as a whole.
pub fn partition_actions(decision: &QueenDecision) -> (Vec<QueenIntent>, Vec<String>) {
    let mut kept = Vec::new();
    let mut dropped = Vec::new();
    for (i, intent) in decision.actions.iter().enumerate() {
        if intent.action == Action::Unknown {
            dropped.push(format!("actions[{i}]: unknown action"));
            continue;
        }
        kept.push(intent.clone());
    }
    (kept, dropped)
}

pub fn check_decision(decision: &QueenDecision) -> Result<(), Vec<String>> {
    let (_, dropped) = partition_invalid(decision);
    if dropped.is_empty() {
        Ok(())
    } else {
        Err(dropped)
    }
}

/// One action's schema reasons. `confidence` is a calibration input, so the
/// 0..=1 range binds only where it is recorded: new risk. A close or a hold
/// with an out-of-range confidence is a model wart, not a reason to lose a
/// risk-reducing action.
fn check_action(index: usize, intent: &QueenIntent) -> Vec<String> {
    let mut reasons = Vec::new();
    match intent.action {
        Action::Open | Action::Add => {
            if intent.coin.is_none() {
                reasons.push(format!("actions[{index}]: coin required"));
            }
            if intent.side.is_none() {
                reasons.push(format!("actions[{index}]: side required"));
            }
            match intent.size_usd {
                Some(size) if size > Decimal::ZERO => {}
                _ => reasons.push(format!("actions[{index}]: size_usd must be positive")),
            }
            if intent.stop_px.is_none() {
                reasons.push(format!("actions[{index}]: stop_px required"));
            }
            if intent.confidence.is_nan() || !(0.0..=1.0).contains(&intent.confidence) {
                reasons.push(format!("actions[{index}]: confidence must be in 0..=1"));
            }
        }
        Action::Trim | Action::Close => {
            if intent.coin.is_none() {
                reasons.push(format!("actions[{index}]: coin required"));
            }
            if !intent.confidence.is_finite() {
                reasons.push(format!("actions[{index}]: confidence must be finite"));
            }
        }
        Action::Hold => {
            if !intent.confidence.is_finite() {
                reasons.push(format!("actions[{index}]: confidence must be finite"));
            }
        }
        Action::Unknown => {
            reasons.push(format!("actions[{index}]: unknown action"));
        }
    }
    reasons
}

/// Split a decision into the actions the schema accepts and the reasons the
/// others were dropped. One invalid action must not take the good ones with
/// it: refusing a decision because an unrelated `open` lost its stop would
/// also discard a valid close, and a close is how risk is removed.
pub fn partition_invalid(decision: &QueenDecision) -> (Vec<QueenIntent>, Vec<String>) {
    let mut kept = Vec::new();
    let mut dropped = Vec::new();
    for (index, intent) in decision.actions.iter().enumerate() {
        let reasons = check_action(index, intent);
        if reasons.is_empty() {
            kept.push(intent.clone());
        } else {
            dropped.extend(reasons);
        }
    }
    (kept, dropped)
}

/// Read-only view of venue rules. No risk opinion lives here.
pub trait VenueView: Send + Sync {
    fn symbol_exists(&self, symbol: &str) -> bool;
    fn min_notional(&self, symbol: &str) -> Decimal;
    fn bracket_max_leverage(&self, symbol: &str, notional: Decimal) -> f64;
    fn lot_size(&self, symbol: &str) -> Decimal;
    fn tick_size(&self, symbol: &str) -> Decimal;
    /// The open position's quantity in base units (always positive).
    fn position_qty(&self, symbol: &str) -> Decimal;
    /// The current price of the open position. A trim is a quote amount at
    /// this price, so the venue view must supply the mark the paper path
    /// uses, not the entry price the position was opened at.
    fn position_mark(&self, symbol: &str) -> Decimal;
    /// The side of the open position, or `None` when there is no position.
    /// A reduction must exit on the opposite side, so the venue view is the
    /// only place that knows which way the book is held.
    ///
    /// This is required rather than defaulted: a venue that cannot report the
    /// position side would send a close on the model's side, which adds to
    /// the position instead of closing it.
    fn position_side(&self, symbol: &str) -> Option<Side>;
}

pub trait MarginView {
    fn remaining(&self) -> Decimal;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RejectReason {
    PositionCap,
    UnknownSymbol,
    NonUsdtPair,
    BelowMinNotional,
    InsufficientMargin,
    ReduceOnlyExceedsPosition,
    /// The coin is already held on the other side. Opening it the other way
    /// would flip the position and clear its protection.
    OpposingSide,
    BadIntent,
    /// The exit names a coin with no open position. The guard may have closed
    /// it while the model was thinking, so this is a stale instruction rather
    /// than a trade the code refused.
    NoPosition,
    /// The coin is not held, so there is nothing to add to. Letting it through
    /// would open a new position while bypassing the position cap, which
    /// counts only `Open`.
    AddWithoutPosition,
    /// An open or add did not name a stop. New risk without a stop is an
    /// unbounded loss.
    MissingStop,
    /// An open or add has no price to size against. The mark feed has not
    /// covered this coin yet; it is not a malformed intent.
    MissingMark,
    /// The round-trip cost is too large a share of the distance to the stop.
    CostTooHigh,
    /// An open or add priced its stop on the profit side of the mark. The
    /// intent is well formed — it names a level — but the level protects
    /// nothing: a short's stop below the price is a take-profit, not a stop.
    /// It has its own code so the veto card says which input was wrong.
    StopWrongSide,
}

impl RejectReason {
    pub fn code(self) -> &'static str {
        match self {
            Self::PositionCap => "position_cap",
            Self::UnknownSymbol => "unknown_symbol",
            Self::NonUsdtPair => "non_usdt_pair",
            Self::BelowMinNotional => "below_min_notional",
            Self::InsufficientMargin => "insufficient_margin",
            Self::ReduceOnlyExceedsPosition => "reduce_only_exceeds_position",
            Self::OpposingSide => "opposing_side",
            Self::BadIntent => "bad_intent",
            Self::NoPosition => "no_position",
            Self::AddWithoutPosition => "add_without_position",
            Self::MissingStop => "missing_stop",
            Self::MissingMark => "missing_mark",
            Self::CostTooHigh => "cost_too_high",
            Self::StopWrongSide => "stop_wrong_side",
        }
    }
}

/// Physical layer: the venue can accept it. Never consults confidence,
/// conviction, correlation, or regime.
pub fn physical_validate(
    mut intent: QueenIntent,
    venue: &dyn VenueView,
    open_count: usize,
    max_positions: usize,
    margin: &dyn MarginView,
    risk: &RiskContext,
) -> Result<QueenIntent, RejectReason> {
    if intent.action == Action::Open && open_count >= max_positions {
        return Err(RejectReason::PositionCap);
    }

    let Some(coin) = intent.coin.clone() else {
        return Err(RejectReason::BadIntent);
    };
    // A hold is not an order. The Queen may use it to record a macro read or
    // to update protection on a coin the venue does not list; that is not a
    // code refusal and must not pollute the veto card.
    if intent.action != Action::Hold && !venue.symbol_exists(&coin) {
        return Err(RejectReason::UnknownSymbol);
    }
    // New exposure is USDT-quoted only; exits stay available for any legacy
    // position regardless of quote currency.
    if matches!(intent.action, Action::Open | Action::Add) && !is_usdt_pair(&coin) {
        return Err(RejectReason::NonUsdtPair);
    }

    if matches!(intent.action, Action::Open | Action::Add) {
        // `add` increases a position; it does not create one. An add on a coin
        // the venue does not hold is a malformed entry: it would size and open
        // new exposure while the position cap, which counts only `Open`, never
        // saw it. Refuse it rather than reinterpreting the action.
        let held = venue.position_qty(&coin);
        if intent.action == Action::Add && held <= Decimal::ZERO {
            return Err(RejectReason::AddWithoutPosition);
        }
        // A coin already held on the other side cannot be opened the other
        // way. A same-size opposing open FLIPS the position and clears its
        // stop and take-profit: the position closes without the Queen
        // asking and without any protection. To turn a long into a short the
        // Queen must close and then open, in two actions.
        //
        // The venue is the only place that knows which way the book is held.
        // `position_side` is None for a coin that is not held, so the guard
        // fires only for a coin that is genuinely held on the other side.
        if held > Decimal::ZERO {
            if let Some(side) = venue.position_side(&coin) {
                if intent.side.is_some_and(|wanted| wanted != side) {
                    return Err(RejectReason::OpposingSide);
                }
            }
        }

        let notional = intent.size_usd.ok_or(RejectReason::BadIntent)?;
        if notional <= Decimal::ZERO {
            return Err(RejectReason::BadIntent);
        }
        if notional < venue.min_notional(&coin) {
            return Err(RejectReason::BelowMinNotional);
        }

        let bracket_max = venue.bracket_max_leverage(&coin, notional);
        let leverage = intent.leverage.unwrap_or(1.0);
        let cap = bracket_max.min(f64::from(MAX_LEVERAGE));
        if leverage > cap {
            intent.leverage = Some(cap);
        }
        let effective = intent.leverage.unwrap_or(1.0).max(1.0);
        let lev = Decimal::try_from(effective).unwrap_or(Decimal::ONE);
        let initial_margin = if lev.is_zero() {
            notional
        } else {
            notional / lev
        };
        if initial_margin > margin.remaining() {
            return Err(RejectReason::InsufficientMargin);
        }

        // The stop is required, and it must describe a real stop on the right
        // side of the mark. Pricing the loss is the cheapest way to prove
        // that; the amount itself is not capped. How much of the account to
        // risk is the Queen's decision, not a percentage the code enforces.
        let stop = intent.stop_px.ok_or(RejectReason::MissingStop)?;
        let side = intent.side.ok_or(RejectReason::BadIntent)?;
        let existing_notional = risk.position_notional.ok_or(RejectReason::MissingStop)?;
        // A missing mark is its own refusal: the intent is well formed and the
        // feed is behind. It is checked after the cheap structural refusals so
        // a malformed entry still reports what is actually wrong with it.
        if risk.mark <= Decimal::ZERO {
            return Err(RejectReason::MissingMark);
        }
        // The entry re-arms the whole position at this intent's stop, so the
        // stop must sit on the losing side of the mark for the enlarged book.
        // A stop that does not protect anything is refused here; a large loss
        // at the stop is not.
        crate::agent::risk::risk_at_stop(existing_notional + notional, risk.mark, stop, side)
            .ok_or(RejectReason::StopWrongSide)?;
        // A stop that is too close cannot pay for the round trip. Only the
        // floor is a refusal: the loss at the stop must be larger than the
        // fees, or the trade loses before the market moves. An expensive but
        // payable stop (`cost 0.80R`) is on the card as a warning, and the
        // Queen has already chosen it.
        if let Some(ratio) = crate::agent::risk::cost_ratio(
            risk.mark,
            stop,
            side == Side::Long,
            risk.taker_bps,
            risk.slip_bps,
            risk.funding_bps,
        ) {
            let floor =
                Decimal::from_f64(crate::agent::risk::COST_RATIO_FLOOR).unwrap_or(Decimal::ONE);
            if Decimal::from_f64(ratio).unwrap_or(Decimal::ONE) > floor {
                return Err(RejectReason::CostTooHigh);
            }
        } else {
            return Err(RejectReason::CostTooHigh);
        }

        // Round notional down to a whole number of lots (lot size in base units
        // is applied by the executor once a price is known).
        let _ = venue.lot_size(&coin);
        let _ = venue.tick_size(&coin);
    }

    match intent.action {
        Action::Close => {
            // A close is always the full position; a missing or stale size is
            // not allowed to become a zero-quantity no-op.
            let qty = venue.position_qty(&coin);
            if qty <= Decimal::ZERO {
                return Err(RejectReason::NoPosition);
            }
            let mark = venue.position_mark(&coin);
            if mark <= Decimal::ZERO {
                return Err(RejectReason::BadIntent);
            }
            // The close is worth the position's market value, whatever the
            // model asked for. The order itself carries the exact quantity.
            intent.size_usd = Some(qty * mark);
            // The exit always goes on the opposite side of the position. The
            // model states the side it is describing ("long" to close a long),
            // so trusting that side would ADD to the position instead of
            // closing it. The venue knows which way the book is held.
            //
            // A position the venue cannot name a side for is refused rather
            // than sent on the model's side: the model's side is exactly the
            // thing that cannot be trusted here.
            let Some(side) = venue.position_side(&coin) else {
                return Err(RejectReason::BadIntent);
            };
            intent.side = Some(side.exit_side());
        }
        Action::Trim => {
            let size = intent.size_usd.unwrap_or(Decimal::ZERO);
            if size <= Decimal::ZERO {
                return Err(RejectReason::BadIntent);
            }
            // A trim is a quote amount at the CURRENT price. The position is
            // worth qty x mark, so the trim's base quantity is
            // size / mark, and the trim may never exceed the position.
            let mark = venue.position_mark(&coin);
            if mark <= Decimal::ZERO {
                return Err(RejectReason::BadIntent);
            }
            let qty = venue.position_qty(&coin);
            if qty <= Decimal::ZERO {
                return Err(RejectReason::NoPosition);
            }
            if size > qty * mark {
                return Err(RejectReason::ReduceOnlyExceedsPosition);
            }
            // A trim reduces too, so it exits on the opposite side.
            let Some(side) = venue.position_side(&coin) else {
                return Err(RejectReason::BadIntent);
            };
            intent.side = Some(side.exit_side());
        }
        _ => {}
    }

    Ok(intent)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::risk::RiskContext;
    use crate::agent::types::{Action, EdgeClass, FloorDecision};

    struct Venue;
    impl VenueView for Venue {
        fn symbol_exists(&self, s: &str) -> bool {
            s == "BTCUSDT"
        }
        fn min_notional(&self, _: &str) -> Decimal {
            Decimal::from(5)
        }
        fn bracket_max_leverage(&self, _: &str, _: Decimal) -> f64 {
            20.0
        }
        fn lot_size(&self, _: &str) -> Decimal {
            Decimal::new(1, 3)
        }
        fn tick_size(&self, _: &str) -> Decimal {
            Decimal::new(1, 1)
        }
        fn position_qty(&self, _: &str) -> Decimal {
            Decimal::ZERO
        }
        fn position_mark(&self, _: &str) -> Decimal {
            Decimal::ZERO
        }
        fn position_side(&self, _: &str) -> Option<Side> {
            None
        }
    }

    struct Margin;
    impl MarginView for Margin {
        fn remaining(&self) -> Decimal {
            Decimal::from(1_000_000)
        }
    }

    fn ctx(max: Decimal) -> RiskContext {
        RiskContext {
            mark: Decimal::from(100_000),
            position_notional: Some(Decimal::ZERO),
            cost_ratio_max: max,
            taker_bps: 5.0,
            slip_bps: 2.0,
            funding_bps: 1.0,
        }
    }

    fn intent(stop: Decimal) -> QueenIntent {
        QueenIntent {
            action: Action::Open,
            coin: Some("BTCUSDT".into()),
            side: Some(Side::Long),
            size_usd: Some(Decimal::from(2_000)), // 0.02 BTC at 100k
            leverage: Some(3.0),
            stop_px: Some(stop),
            take_profit_px: None,
            edge_class: EdgeClass::Other,
            thesis: String::new(),
            invalidation: String::new(),
            confidence: 0.5,
            evidence: Vec::new(),
            floor_decision: FloorDecision::Admit,
            floor_reason: String::new(),
            stop_distance_pct: None,
            target_multiple: None,
        }
    }

    #[test]
    fn a_cheap_stop_is_admitted_at_the_floor() {
        // 0.25% stop against a 15bp round trip is a 0.60 ratio: above the old
        // 0.35 refusal, below the one-round-trip floor.
        let out = physical_validate(
            intent(Decimal::from(99_750)),
            &Venue,
            0,
            8,
            &Margin,
            &ctx(Decimal::new(35, 2)),
        );
        assert!(
            out.is_ok(),
            "0.60 must be a warning, not a refusal: {out:?}"
        );
    }

    #[test]
    fn a_stop_inside_one_round_trip_is_refused() {
        // 0.10% stop against 15bp: the loss at the stop is smaller than the
        // cost, so the trade cannot pay for itself at all.
        let err = physical_validate(
            intent(Decimal::from(99_900)),
            &Venue,
            0,
            8,
            &Margin,
            &ctx(Decimal::new(35, 2)),
        );
        assert_eq!(err.unwrap_err(), RejectReason::CostTooHigh);
    }

    #[test]
    fn a_wide_stop_is_admitted() {
        assert!(
            physical_validate(
                intent(Decimal::from(99_000)),
                &Venue,
                0,
                8,
                &Margin,
                &ctx(Decimal::new(35, 2))
            )
            .is_ok()
        );
    }
}
