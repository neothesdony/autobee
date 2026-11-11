use autobees::agent::attribution::{render, summarize};
use autobees::agent::metrics::ClosedTrade;
use autobees::agent::types::EdgeClass;
use rust_decimal::Decimal;

fn trade(edge: EdgeClass, pnl: i64) -> ClosedTrade {
    ClosedTrade {
        coin: "BTCUSDT".into(),
        edge_class: edge,
        pnl: Decimal::from(pnl),
        ts: 0,
        partial: false,
        r_multiple: None,
    }
}

#[test]
fn summarises_net_and_win_rate_per_edge() {
    let trades = vec![
        trade(EdgeClass::Trend, 10),
        trade(EdgeClass::Trend, -4),
        trade(EdgeClass::Trend, 2),
        trade(EdgeClass::Funding, -5),
    ];
    let rows = summarize(&trades);
    let trend = rows
        .iter()
        .find(|r| r.edge_class == EdgeClass::Trend)
        .unwrap();
    assert_eq!(
        (trend.trades, trend.wins, trend.pnl),
        (3, 2, Decimal::from(8))
    );
    let funding = rows
        .iter()
        .find(|r| r.edge_class == EdgeClass::Funding)
        .unwrap();
    assert_eq!(
        (funding.trades, funding.wins, funding.pnl),
        (1, 0, Decimal::from(-5))
    );
}

#[test]
fn renders_in_pnl_order_with_a_header() {
    let text = render(
        &summarize(&[trade(EdgeClass::Funding, -5), trade(EdgeClass::Trend, 8)]),
        6,
    );
    assert_eq!(
        text,
        "EDGE ATTRIBUTION (realised, closed trades):\n\
         - trend: 1 trades, net +8.00, 100% win\n\
         - funding: 1 trades, net -5.00, 0% win"
    );
}

#[test]
fn empty_history_renders_nothing() {
    assert_eq!(render(&summarize(&[]), 6), "");
}

#[test]
fn caps_rows_and_counts_the_rest() {
    let trades: Vec<_> = [
        EdgeClass::Funding,
        EdgeClass::Basis,
        EdgeClass::Microstructure,
        EdgeClass::Trend,
        EdgeClass::MeanReversion,
        EdgeClass::News,
        EdgeClass::Other,
    ]
    .into_iter()
    .enumerate()
    .map(|(i, edge)| trade(edge, i64::try_from(i).unwrap()))
    .collect();
    let text = render(&summarize(&trades), 2);
    assert_eq!(text.lines().count(), 4, "{text}");
    assert!(text.ends_with("... 5 more edge classes"), "{text}");
}
