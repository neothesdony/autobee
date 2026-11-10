use std::time::Duration;

use autobees::exchange::binance::public::BinanceMarket;
use autobees::exchange::types::MarketApi;
use tokio::net::TcpListener;

/// A server that accepts connections and then never answers. Any HTTP client
/// with a read timeout must give up on it; a client without one hangs
/// forever, which is exactly how a worker dies past its deadline.
async fn black_hole() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        let mut conns = Vec::new();
        while let Ok((stream, _)) = listener.accept().await {
            conns.push(stream);
        }
    });
    format!("http://{addr}")
}

/// The market client must not wait forever. A hung exchange request inside a
/// worker blocks the worker past its own deadline, and the worker returns a
/// `missing` memo — a silent hole in the evidence rather than a refusal.
#[tokio::test]
async fn a_hung_exchange_request_gives_up_instead_of_hanging() {
    let base = black_hole().await;
    let market = BinanceMarket::new(base);

    let started = std::time::Instant::now();
    let result = market.funding("BTCUSDT").await;
    let elapsed = started.elapsed();

    assert!(
        result.is_err(),
        "a hung exchange request must fail, not succeed"
    );
    assert!(
        elapsed < Duration::from_secs(20),
        "the client gave up after {elapsed:?}; it must not wait for the worker's deadline"
    );
}
