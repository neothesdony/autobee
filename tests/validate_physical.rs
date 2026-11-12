use autobees::agent::types::{Action, EdgeClass, QueenIntent, Side};
use autobees::agent::validate::{MarginView, RejectReason, VenueView, physical_validate};
use rust_decimal::Decimal;

struct StubVenue {
    exists: bool,
    bracket_max: f64,
    position: Decimal,
    side: Side,
    mark: Decimal,
}

impl VenueView for StubVenue {
    fn symbol_exists(&self, _symbol: &str) -> bool {
        self.exists
    }
    fn min_notional(&self, _symbol: &str) -> Decimal {
        Decimal::from(5)
    }
    fn bracket_max_leverage(&self, _symbol: &str, _notional: Decimal) -> f64 {
        self.bracket_max
    }
    fn lot_size(&self, _symbol: &str) -> Decimal {
        Decimal::new(1, 3)
    }
    fn tick_size(&self, _symbol: &str) -> Decimal {
        Decimal::new(1, 1)
    }
    fn position_qty(&self, _symbol: &str) -> Decimal {
        self.position
    }
    fn position_mark(&self, _symbol: &str) -> Decimal {
        self.mark
    }
    fn position_side(&self, _symbol: &str) -> Option<Side> {
        (self.position > Decimal::ZERO).then_some(self.side)
    }
}

struct StubMargin(Decimal);

impl MarginView for StubMargin {
    fn remaining(&self) -> Decimal {
        self.0
    }
}

fn venue() -> StubVenue {
    StubVenue {
        exists: true,
        bracket_max: 20.0,
        // Half a base unit at a mark of 100: the position is worth $50.
        position: Decimal::new(5, 1),
        side: Side::Long,
        mark: Decimal::from(100),
    }
}

fn intent(action: Action, size: Decimal, leverage: f64) -> QueenIntent {
    QueenIntent {
        action,
        coin: Some("BTCUSDT".into()),
        side: Some(Side::Long),
        size_usd: Some(size),
        leverage: Some(leverage),
        stop_px: Some(Decimal::from(99)),
        take_profit_px: None,
        edge_class: EdgeClass::Funding,
        thesis: "t".into(),
        invalidation: "i".into(),
        confidence: 0.5,
        evidence: Vec::new(),
    }
}

/// Opening the opposite side of a coin already held is refused. A same-size
/// opposing open FLIPS the position and clears its stop and take-profit, so
/// the position would close without the Queen asking and without any
/// protection.
#[test]
fn an_opposing_open_on_a_held_coin_is_refused() {
    let mut opposing = intent(Action::Open, Decimal::from(100), 5.0);
    opposing.side = Some(Side::Short);

    let err = physical_validate(
        opposing,
        &venue(),
        0,
        10,
        &StubMargin(Decimal::from(1000)),
        &risk(),
    )
    .expect_err("an opposing open must be refused");
    assert_eq!(err, RejectReason::OpposingSide);
}

/// The same coin on the SAME side is still allowed: an ADD to a long is a
/// legitimate increase in risk, not a flip.
#[test]
fn an_add_on_the_same_side_of_a_held_coin_is_allowed() {
    let err = physical_validate(
        intent(Action::Add, Decimal::from(100), 5.0),
        &venue(),
        0,
        10,
        &StubMargin(Decimal::from(1000)),
        &risk(),
    );
    assert!(err.is_ok(), "adding to a long must stay allowed");
}

#[test]
fn position_cap_rejected() {
    let err = physical_validate(
        intent(Action::Open, Decimal::from(100), 5.0),
        &venue(),
        10,
        10,
        &StubMargin(Decimal::from(10_000)),
        &risk(),
    )
    .unwrap_err();
    assert_eq!(err, RejectReason::PositionCap);
    assert_eq!(err.code(), "position_cap");
}

#[test]
fn leverage_clamped_to_bracket() {
    let clamped = physical_validate(
        intent(Action::Open, Decimal::from(100), 125.0),
        &venue(),
        0,
        10,
        &StubMargin(Decimal::from(10_000)),
        &risk(),
    )
    .unwrap();
    assert_eq!(clamped.leverage, Some(20.0));
}

#[test]
fn reduce_only_exceeds_position_rejected() {
    let err = physical_validate(
        intent(Action::Trim, Decimal::from(100), 5.0),
        &venue(),
        0,
        10,
        &StubMargin(Decimal::from(10_000)),
        &risk(),
    )
    .unwrap_err();
    assert_eq!(err, RejectReason::ReduceOnlyExceedsPosition);
}

#[test]
fn close_ignores_an_oversized_size() {
    let clamped = physical_validate(
        intent(Action::Close, Decimal::from(100), 5.0),
        &venue(),
        0,
        10,
        &StubMargin(Decimal::from(10_000)),
        &risk(),
    )
    .unwrap();
    // The close is worth the position's market value: 0.5 base at a mark
    // of 100.
    assert_eq!(clamped.size_usd, Some(Decimal::from(50)));
}

#[test]
fn close_without_size_sizes_the_full_position() {
    let clamped = physical_validate(
        intent(Action::Close, Decimal::ZERO, 5.0),
        &venue(),
        0,
        10,
        &StubMargin(Decimal::from(10_000)),
        &risk(),
    )
    .unwrap();
    assert_eq!(clamped.size_usd, Some(Decimal::from(50)));
}

#[test]
fn close_without_a_position_is_a_stale_exit() {
    let mut v = venue();
    v.position = Decimal::ZERO;
    let err = physical_validate(
        intent(Action::Close, Decimal::ZERO, 5.0),
        &v,
        0,
        10,
        &StubMargin(Decimal::from(10_000)),
        &risk(),
    )
    .unwrap_err();
    assert_eq!(err, RejectReason::NoPosition);
    assert_eq!(err.code(), "no_position");
}

#[test]
fn trim_without_size_rejected() {
    let err = physical_validate(
        intent(Action::Trim, Decimal::ZERO, 5.0),
        &venue(),
        0,
        10,
        &StubMargin(Decimal::from(10_000)),
        &risk(),
    )
    .unwrap_err();
    assert_eq!(err, RejectReason::BadIntent);
}

#[test]
fn non_usdt_open_rejected() {
    let mut open = intent(Action::Open, Decimal::from(100), 5.0);
    open.coin = Some("BTCUSDC".into());
    let err = physical_validate(
        open,
        &venue(),
        0,
        10,
        &StubMargin(Decimal::from(10_000)),
        &risk(),
    )
    .unwrap_err();
    assert_eq!(err, RejectReason::NonUsdtPair);
    assert_eq!(err.code(), "non_usdt_pair");
}

#[test]
fn non_usdt_close_stays_available() {
    let mut close = intent(Action::Close, Decimal::ZERO, 5.0);
    close.coin = Some("BTCUSDC".into());
    let clamped = physical_validate(
        close,
        &venue(),
        0,
        10,
        &StubMargin(Decimal::from(10_000)),
        &risk(),
    )
    .unwrap();
    assert_eq!(clamped.size_usd, Some(Decimal::from(50)));
}

#[test]
fn unknown_symbol_rejected() {
    let mut v = venue();
    v.exists = false;
    let err = physical_validate(
        intent(Action::Open, Decimal::from(100), 5.0),
        &v,
        0,
        10,
        &StubMargin(Decimal::from(10_000)),
        &risk(),
    )
    .unwrap_err();
    assert_eq!(err, RejectReason::UnknownSymbol);
}

#[test]
fn insufficient_margin_rejected() {
    let err = physical_validate(
        intent(Action::Open, Decimal::from(1_000), 2.0),
        &venue(),
        0,
        10,
        &StubMargin(Decimal::from(100)),
        &risk(),
    )
    .unwrap_err();
    assert_eq!(err, RejectReason::InsufficientMargin);
}

/// A close must exit on the side opposite the position. The model states the
/// position's own side ("long" to close a long) because that is how it reads
/// its own book; sending that through unchanged makes the fill ADD to the
/// position instead of closing it.
#[test]
fn close_flips_to_the_exit_side_of_a_long_position() {
    let clamped = physical_validate(
        intent(Action::Close, Decimal::from(50), 5.0),
        &venue(),
        0,
        10,
        &StubMargin(Decimal::from(10_000)),
        &risk(),
    )
    .unwrap();
    assert_eq!(clamped.side, Some(Side::Short));
}

/// The same rule for a trim.
#[test]
fn trim_flips_to_the_exit_side_of_a_long_position() {
    let clamped = physical_validate(
        intent(Action::Trim, Decimal::from(10), 5.0),
        &venue(),
        0,
        10,
        &StubMargin(Decimal::from(10_000)),
        &risk(),
    )
    .unwrap();
    assert_eq!(clamped.side, Some(Side::Short));
}

/// An open keeps the side the model chose: the exit-side rule applies to
/// reductions only.
#[test]
fn open_keeps_the_model_side() {
    let clamped = physical_validate(
        intent(Action::Open, Decimal::from(50), 5.0),
        &venue(),
        0,
        10,
        &StubMargin(Decimal::from(10_000)),
        &risk(),
    )
    .unwrap();
    assert_eq!(clamped.side, Some(Side::Long));
}

/// A position the venue cannot name a side for is refused. Sending it on
/// the model's side is exactly the failure this rule exists to prevent.
#[test]
fn close_without_a_known_position_side_is_rejected() {
    // A venue that reports a position size but no side.
    struct NoSide;
    impl VenueView for NoSide {
        fn symbol_exists(&self, _s: &str) -> bool {
            true
        }
        fn min_notional(&self, _s: &str) -> Decimal {
            Decimal::from(5)
        }
        fn bracket_max_leverage(&self, _s: &str, _n: Decimal) -> f64 {
            20.0
        }
        fn lot_size(&self, _s: &str) -> Decimal {
            Decimal::new(1, 3)
        }
        fn tick_size(&self, _s: &str) -> Decimal {
            Decimal::new(1, 1)
        }
        fn position_qty(&self, _s: &str) -> Decimal {
            Decimal::from(50)
        }
        fn position_mark(&self, _s: &str) -> Decimal {
            Decimal::from(100)
        }
        fn position_side(&self, _s: &str) -> Option<Side> {
            None
        }
    }

    let err = physical_validate(
        intent(Action::Close, Decimal::from(50), 5.0),
        &NoSide,
        0,
        10,
        &StubMargin(Decimal::from(10_000)),
        &risk(),
    )
    .unwrap_err();
    assert_eq!(err, RejectReason::BadIntent);
}

/// A trim is a quote amount at the CURRENT price. A position entered at 100
/// and marked at 200 is worth $200 per unit, so a $100 trim is half of it.
/// Comparing a quote notional against an entry-price notional would let a
/// trim close more than the Queen asked for.
#[test]
fn a_trim_against_the_mark_leaves_the_rest_of_the_position() {
    // A position of 1 base unit marked at 200 is worth $200.
    let mut v = venue();
    v.position = Decimal::ONE;
    v.mark = Decimal::from(200);

    let clamped = physical_validate(
        intent(Action::Trim, Decimal::from(100), 5.0),
        &v,
        0,
        10,
        &StubMargin(Decimal::from(10_000)),
        &risk(),
    )
    .unwrap();

    // Half the position's value is a legal trim.
    assert_eq!(clamped.size_usd, Some(Decimal::from(100)));
    assert_eq!(clamped.side, Some(Side::Short));
}

/// A trim larger than the position is refused.
#[test]
fn a_trim_beyond_the_position_value_is_rejected() {
    let mut v = venue();
    v.position = Decimal::ONE;
    v.mark = Decimal::from(200);

    let err = physical_validate(
        intent(Action::Trim, Decimal::from(201), 5.0),
        &v,
        0,
        10,
        &StubMargin(Decimal::from(10_000)),
        &risk(),
    )
    .unwrap_err();
    assert_eq!(err, RejectReason::ReduceOnlyExceedsPosition);
}

/// `add` means "increase a position that exists". On a coin the venue does
/// not hold it is a malformed entry that would open new exposure while the
/// position cap, which counts only `open`, never saw it.
#[test]
fn an_add_on_an_unheld_coin_is_refused() {
    let err = physical_validate(
        intent(Action::Add, Decimal::from(100), 5.0),
        &StubVenue {
            position: Decimal::ZERO,
            ..venue()
        },
        0,
        10,
        &StubMargin(Decimal::from(1000)),
        &risk(),
    )
    .expect_err("an add with nothing to add to must be refused");
    assert_eq!(err, RejectReason::AddWithoutPosition);
    assert_eq!(err.code(), "add_without_position");
}

/// The position cap counts positions. An add to a position that already
/// exists does not increase the count, so it stays available at the cap.
#[test]
fn an_add_at_the_position_cap_on_a_held_coin_is_allowed() {
    let err = physical_validate(
        intent(Action::Add, Decimal::from(100), 5.0),
        &venue(),
        10,
        10,
        &StubMargin(Decimal::from(10_000)),
        &risk(),
    );
    assert!(
        err.is_ok(),
        "an add to an existing position does not need a free slot"
    );
}

fn held(notional: Option<Decimal>) -> autobees::agent::risk::RiskContext {
    autobees::agent::risk::RiskContext {
        position_notional: notional,
        ..tight_risk()
    }
}

#[test]
fn an_add_that_takes_the_position_past_the_cap_is_refused() {
    let mut i = intent(Action::Add, Decimal::from(10), 5.0);
    i.stop_px = Some(Decimal::from(90));
    // existing 1% + this add's 0.1% = 1.1% > 1%
    let err = physical_validate(
        i,
        &venue(),
        1,
        10,
        &StubMargin(Decimal::from(10_000)),
        &held(Some(Decimal::from(100))),
    )
    .unwrap_err();
    assert_eq!(err, RejectReason::RiskTooHigh);
}

#[test]
fn an_add_inside_the_cap_is_allowed() {
    let mut i = intent(Action::Add, Decimal::from(50), 5.0);
    i.stop_px = Some(Decimal::from(90));
    // existing 0.4% + this add's 0.5% = 0.9%
    assert!(
        physical_validate(
            i,
            &venue(),
            1,
            10,
            &StubMargin(Decimal::from(10_000)),
            &held(Some(Decimal::from(40))),
        )
        .is_ok()
    );
}

#[test]
fn an_add_to_an_unprotected_position_is_refused() {
    let mut i = intent(Action::Add, Decimal::from(10), 5.0);
    i.stop_px = Some(Decimal::from(90));
    let err = physical_validate(
        i,
        &venue(),
        1,
        10,
        &StubMargin(Decimal::from(10_000)),
        &held(None),
    )
    .unwrap_err();
    assert_eq!(err, RejectReason::MissingStop);
}

#[test]
fn a_flat_coin_adds_no_existing_risk() {
    let mut i = intent(Action::Open, Decimal::from(100), 5.0);
    i.stop_px = Some(Decimal::from(90)); // 10 USD = exactly 1% of 1000
    assert!(
        physical_validate(
            i,
            &venue(),
            0,
            10,
            &StubMargin(Decimal::from(1000)),
            &held(Some(Decimal::ZERO)),
        )
        .is_ok()
    );
}

#[test]
fn a_wider_stop_on_an_add_is_priced_on_the_enlarged_position() {
    // Existing 100 notional, 0.4% at its own (tighter) stop. The add of 100
    // carries the stop that will actually remain: 6% from the mark. After the
    // fill the whole 200 notional is protected at 6% = 12 USD = 1.2%.
    let mut i = intent(Action::Add, Decimal::from(100), 5.0);
    i.stop_px = Some(Decimal::from(94));
    let err = physical_validate(
        i,
        &venue(),
        1,
        10,
        &StubMargin(Decimal::from(10_000)),
        &held(Some(Decimal::from(100))),
    )
    .unwrap_err();
    assert_eq!(err, RejectReason::RiskTooHigh);
}

fn risk() -> autobees::agent::risk::RiskContext {
    // Permissive by default: the existing venue/position tests are not about
    // risk. The risk tests below use tight_risk().
    autobees::agent::risk::RiskContext {
        equity: Decimal::from(1000),
        mark: Decimal::from(100),
        max_risk_pct: Decimal::ONE, // 100%
        position_notional: Some(Decimal::ZERO),
        // Cost guard off: these tests are about the risk cap, not costs.
        cost_ratio_max: Decimal::from(1000),
        taker_bps: 5.0,
        slip_bps: 2.0,
        funding_bps: 1.0,
    }
}

fn tight_risk() -> autobees::agent::risk::RiskContext {
    autobees::agent::risk::RiskContext {
        max_risk_pct: Decimal::new(1, 2), // 1%
        ..risk()
    }
}

#[test]
fn an_open_without_a_stop_is_refused() {
    let mut i = intent(Action::Open, Decimal::from(100), 5.0);
    i.stop_px = None;
    let err = physical_validate(
        i,
        &venue(),
        0,
        10,
        &StubMargin(Decimal::from(1000)),
        &risk(),
    )
    .unwrap_err();
    assert_eq!(err, RejectReason::MissingStop);
}

#[test]
fn risk_above_the_cap_is_refused() {
    let mut i = intent(Action::Open, Decimal::from(100), 5.0);
    i.stop_px = Some(Decimal::from(89)); // 11 USD / 1000 = 1.1% > 1%
    let err = physical_validate(
        i,
        &venue(),
        0,
        10,
        &StubMargin(Decimal::from(1000)),
        &tight_risk(),
    )
    .unwrap_err();
    assert_eq!(err, RejectReason::RiskTooHigh);
}

#[test]
fn risk_at_the_cap_is_allowed() {
    let mut i = intent(Action::Open, Decimal::from(100), 5.0);
    i.stop_px = Some(Decimal::from(90)); // 10 USD / 1000 = 1%
    assert!(
        physical_validate(
            i,
            &venue(),
            0,
            10,
            &StubMargin(Decimal::from(1000)),
            &tight_risk()
        )
        .is_ok()
    );
}

#[test]
fn a_stop_on_the_wrong_side_is_bad_intent() {
    let mut i = intent(Action::Open, Decimal::from(100), 5.0);
    i.stop_px = Some(Decimal::from(101)); // long stop above the mark
    let err = physical_validate(
        i,
        &venue(),
        0,
        10,
        &StubMargin(Decimal::from(1000)),
        &risk(),
    )
    .unwrap_err();
    assert_eq!(err, RejectReason::BadIntent);
}

#[test]
fn short_risk_above_the_cap_is_refused() {
    let mut v = venue();
    v.position = Decimal::ZERO; // flat venue, so the opposing-side guard does not fire
    let mut i = intent(Action::Open, Decimal::from(100), 5.0);
    i.side = Some(Side::Short);
    i.stop_px = Some(Decimal::from(111)); // 11 USD / 1000 = 1.1%
    let err = physical_validate(
        i,
        &v,
        0,
        10,
        &StubMargin(Decimal::from(1000)),
        &tight_risk(),
    )
    .unwrap_err();
    assert_eq!(err, RejectReason::RiskTooHigh);
}

#[test]
fn leverage_is_capped_at_twenty() {
    let mut v = venue();
    v.bracket_max = 125.0;
    let mut i = intent(Action::Open, Decimal::from(100), 50.0);
    i.stop_px = Some(Decimal::from(99));
    let ok =
        physical_validate(i, &v, 0, 10, &StubMargin(Decimal::from(1000)), &risk()).unwrap();
    assert_eq!(ok.leverage, Some(20.0));
}

#[test]
fn leverage_below_the_cap_is_kept() {
    let mut i = intent(Action::Open, Decimal::from(100), 10.0);
    i.stop_px = Some(Decimal::from(99));
    let ok =
        physical_validate(i, &venue(), 0, 10, &StubMargin(Decimal::from(1000)), &risk())
            .unwrap();
    assert_eq!(ok.leverage, Some(10.0));
}

#[test]
fn the_venue_bracket_wins_below_the_cap() {
    let mut v = venue();
    v.bracket_max = 5.0;
    let mut i = intent(Action::Open, Decimal::from(100), 20.0);
    i.stop_px = Some(Decimal::from(99));
    let ok =
        physical_validate(i, &v, 0, 10, &StubMargin(Decimal::from(1000)), &risk()).unwrap();
    assert_eq!(ok.leverage, Some(5.0));
}

#[test]
fn a_missing_mark_is_missing_mark_not_bad_intent() {
    let mut ctx = risk();
    ctx.mark = Decimal::ZERO;
    let err = physical_validate(
        intent(Action::Open, Decimal::from(100), 5.0),
        &venue(),
        0,
        10,
        &StubMargin(Decimal::from(1000)),
        &ctx,
    )
    .unwrap_err();
    assert_eq!(err, RejectReason::MissingMark);
    assert_eq!(err.code(), "missing_mark");
}
