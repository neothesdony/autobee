use autobees::agent::metrics::{ClosedTrade, brier, edge_attribution};
use autobees::agent::types::EdgeClass;
use rust_decimal::Decimal;

#[test]
fn brier_perfect_is_zero() {
    assert_eq!(brier(1.0, &[1.0, 1.0, 1.0]), 0.0);
}

#[test]
fn brier_is_mean_squared_error() {
    // (0.5-1)^2 + (0.5-0)^2 = 0.5 -> mean 0.25
    assert!((brier(0.5, &[1.0, 0.0]) - 0.25).abs() < 1e-9);
}

#[test]
fn edge_attribution_groups() {
    let trades = vec![
        ClosedTrade {
            coin: "BTCUSDT".into(),
            edge_class: EdgeClass::Microstructure,
            pnl: Decimal::from(10),
            ts: 0,
            partial: false,
            r_multiple: None,
        },
        ClosedTrade {
            coin: "BTCUSDT".into(),
            edge_class: EdgeClass::Microstructure,
            pnl: Decimal::from(-2),
            ts: 0,
            partial: false,
            r_multiple: None,
        },
        ClosedTrade {
            coin: "ETHUSDT".into(),
            edge_class: EdgeClass::Trend,
            pnl: Decimal::from(5),
            ts: 0,
            partial: false,
            r_multiple: None,
        },
    ];

    let stats = edge_attribution(&trades);
    let micro = stats.get(&EdgeClass::Microstructure).unwrap();
    assert_eq!(micro.n, 2);
    assert_eq!(micro.expectancy, Decimal::from(4));
    let trend = stats.get(&EdgeClass::Trend).unwrap();
    assert_eq!(trend.n, 1);
    assert_eq!(trend.expectancy, Decimal::from(5));
}

#[test]
fn memory_records_closed_trades_for_attribution() {
    use autobees::agent::memory::Memory;

    let memory = Memory::in_memory().unwrap();
    memory
        .record_trade("BTCUSDT", "funding", Decimal::from(10), None)
        .unwrap();
    memory
        .record_trade("ETHUSDT", "funding", Decimal::from(-2), None)
        .unwrap();
    memory
        .record_trade("SOLUSDT", "trend", Decimal::from(5), None)
        .unwrap();

    let trades = memory.closed_trades(10).unwrap();
    assert_eq!(trades[0].coin, "SOLUSDT");
    assert!(trades[0].ts > 0);
    let stats = edge_attribution(&trades);
    let funding = stats.get(&EdgeClass::Funding).unwrap();
    assert_eq!(funding.n, 2);
    assert_eq!(funding.expectancy, Decimal::from(4));
    assert_eq!(stats.get(&EdgeClass::Trend).unwrap().n, 1);
}
