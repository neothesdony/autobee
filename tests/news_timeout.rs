use std::time::Duration;

use autobees::market::rss_news::{NewsApi, RssNews};
use tokio::net::TcpListener;

/// A server that accepts connections and never answers.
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

/// The news fetch is called from inside a worker, so it must be bounded.
/// Each feed carries its own timeout, but a caller cannot afford to wait for
/// every one of them in turn; the aggregate has a ceiling too. A worker that
/// asks for news gets an answer — empty, if need be — well inside its own
/// deadline.
#[tokio::test]
async fn a_slow_news_fetch_gives_up_instead_of_hanging() {
    let base = black_hole().await;
    let news = RssNews::new(
        vec![
            format!("{base}/a"),
            format!("{base}/b"),
            format!("{base}/c"),
        ],
        45,
        24,
    );

    let started = std::time::Instant::now();
    let headlines = news.headlines().await;
    let elapsed = started.elapsed();

    assert!(headlines.is_empty(), "a hung feed yields no headlines");
    assert!(
        elapsed < Duration::from_secs(25),
        "the fetch took {elapsed:?}; it must be bounded well under the worker's deadline"
    );
}
