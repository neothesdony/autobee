use autobees::market::rss_news::{Headline, NewsApi, RssNews};

/// A minimal RSS document carrying one story.
fn feed(title: &str, published: &str) -> String {
    format!(
        "<?xml version=\"1.0\"?><rss version=\"2.0\"><channel>\
         <title>t</title><link>http://example.invalid</link><description>d</description>\
         <item><title>{title}</title><link>http://example.invalid/1</link>\
         <pubDate>{published}</pubDate></item></channel></rss>"
    )
}

/// Serves one RSS document to every connection, for as long as the test runs.
async fn serve(body: String) -> String {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let body = body.clone();
            tokio::spawn(async move {
                let mut buf = [0u8; 1024];
                let _ = stream.read(&mut buf).await;
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/rss+xml\r\n\
                     Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(response.as_bytes()).await;
                let _ = stream.shutdown().await;
            });
        }
    });
    format!("http://{addr}")
}

/// The merged list is ordered by recency, not by the order the feeds were
/// configured in. The snapshot shows the first few headlines and the news
/// trigger keys on the first one, so a feed listed first and gone quiet used
/// to pin the top of both — the live case was a stalled feed ahead of two
/// that published every hour.
#[tokio::test]
async fn merged_headlines_are_newest_first_whatever_the_feed_order() {
    let stale = serve(feed("Stale story", "Fri, 23 Oct 2026 10:00:00 +0000")).await;
    let fresh = serve(feed("Fresh story", "Sat, 24 Oct 2026 18:00:00 +0000")).await;

    // The stale feed is configured first, which is the whole point.
    let news = RssNews::new(vec![stale, fresh], 45, 24);
    let items = news.headlines().await;

    assert_eq!(items.len(), 2, "both feeds should contribute");
    assert_eq!(items[0].title, "Fresh story", "newest headline leads");
    assert_eq!(items[1].title, "Stale story");
}

#[tokio::test]
#[ignore = "network: fetches the live RSS feeds"]
async fn live_rss_returns_headlines() {
    let news = RssNews::new(
        vec![
            "https://cointelegraph.com/rss".into(),
            "https://decrypt.co/rss".into(),
        ],
        45,
        24,
    );
    let items = news.headlines().await;
    assert!(!items.is_empty(), "expected live RSS headlines");
    let reading = news.reading(&["BTCUSDT".into()]).await;
    assert!(reading.contains_key("BTCUSDT"));
}

/// A keyword inside a longer word is not a keyword. The live feed carried
/// "Banking giant reports profit" and "Abandoned Bitcoin?", and both scored
/// fully bearish because "bank" contains "ban".
#[test]
fn a_keyword_inside_a_longer_word_does_not_move_the_sentiment() {
    assert_eq!(
        autobees::market::rss_news::score_headlines("Banking giant reports profit"),
        0.0,
        "'Banking' is not 'ban'"
    );
    assert_eq!(
        autobees::market::rss_news::score_headlines("Abandoned Bitcoin?"),
        0.0,
        "'Abandoned' is not 'ban'"
    );
    assert_eq!(
        autobees::market::rss_news::score_headlines("Hackers Jailbreak exchange"),
        0.0,
        "'Hackers' and 'Jailbreak' are not 'hack'"
    );
    assert_eq!(
        autobees::market::rss_news::score_headlines("Deutsche Bank targets Asia"),
        0.0,
        "'Bank' is not 'ban'"
    );
    assert_eq!(
        autobees::market::rss_news::score_headlines("Marathon Digital raises"),
        0.0,
        "'Marathon' is not 'ath'"
    );
}

/// A real keyword still counts, including the plural forms the feed uses.
#[test]
fn a_whole_word_keyword_still_counts() {
    assert!(autobees::market::rss_news::score_headlines("Bitcoin rallies to a new ath") > 0.0);
    assert!(
        autobees::market::rss_news::score_headlines("Altcoin gains after ETF approval") > 0.0,
        "'gains' is a real bull word"
    );
    assert!(autobees::market::rss_news::score_headlines("exchange hack triggers a crash") < 0.0);
}

/// The candidate finder over-finds: it must catch a headline that names the
/// coin rather than its ticker, because that is how the feed writes.
#[test]
fn a_coin_named_by_its_full_name_still_produces_candidates() {
    let items = vec![
        Headline {
            title: "Bitcoin surges past ATH".into(),
            ts: 0,
        },
        Headline {
            title: "Ethereum ETF approved".into(),
            ts: 0,
        },
    ];

    let candidates = autobees::market::rss_news::candidate_headlines(&items, "BTCUSDT");

    assert_eq!(
        candidates.len(),
        1,
        "only the Bitcoin headline is about BTCUSDT"
    );
    assert_eq!(candidates[0].title, "Bitcoin surges past ATH");
}

/// A ticker match still counts, and a coin with no news produces no
/// candidates at all — which is a different condition from a coin whose
/// candidates were all rejected.
#[test]
fn candidates_are_the_ticker_matches_too() {
    let items = vec![
        Headline {
            title: "BTC breaks out on ETF inflow".into(),
            ts: 0,
        },
        Headline {
            title: "Solana network outage".into(),
            ts: 0,
        },
    ];

    let candidates = autobees::market::rss_news::candidate_headlines(&items, "BTCUSDT");
    assert_eq!(candidates.len(), 1);

    let none = autobees::market::rss_news::candidate_headlines(&items, "XMRUSDT");
    assert!(none.is_empty(), "no headline is about XMRUSDT");
}
