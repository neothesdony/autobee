use std::collections::HashMap;
use std::io::Cursor;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use crate::redact::redact;

pub const HOUR_SECS: i64 = 3_600;

/// Bull words, matched as whole words. The plural forms are listed because
/// the feed writes "gains" and "surges" far more often than the singular.
const BULL: &[&str] = &[
    "bull",
    "bullish",
    "rally",
    "rallies",
    "rallied",
    "rallying",
    "breakout",
    "breakouts",
    "ath",
    "surge",
    "surges",
    "surged",
    "pump",
    "pumps",
    "pumped",
    "inflow",
    "inflows",
    "adoption",
    "soar",
    "soars",
    "soared",
    "gain",
    "gains",
    "gained",
];
const BEAR: &[&str] = &[
    "bear",
    "bearish",
    "crash",
    "crashes",
    "crashed",
    "dump",
    "dumps",
    "dumped",
    "liquidation",
    "liquidations",
    "regulation",
    "regulatory",
    "ban",
    "bans",
    "banned",
    "outflow",
    "outflows",
    "fud",
    "plunge",
    "plunges",
    "plunged",
    "hack",
    "hacks",
    "hacked",
    "slump",
    "slumps",
    "selloff",
    "capitulation",
];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Headline {
    pub title: String,
    pub ts: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct NewsReading {
    pub mentions: Vec<u32>,
    /// The directional reading for THIS coin, -1..1.
    ///
    /// +1 is bullish, 0 is neutral or undecided, -1 is bearish. The
    /// quorum signs this number, so it must be a DIRECTION: a probability
    /// that the feed merely mentions the coin would make every mentioned
    /// coin vote bullish.
    ///
    /// From the judge it is the direction the selected headlines point.
    /// From the deterministic fallback it is the keyword score over this
    /// coin's own headlines. Both are on the same -1..1 scale.
    pub sentiment: Option<f64>,
    /// The coin this reading is about. A reading that does not name its
    /// coin cannot be attributed to one, and the flow channel votes per
    /// coin.
    pub coin: Option<String>,
    /// "keyword" (the deterministic scorer) or "jev" (the judge).
    pub source: Option<String>,
}

/// Keyword sentiment over headline text, -1..1. Crude by design (mirrors
/// beebots), but the keywords match WHOLE WORDS: "Banking" is not "ban",
/// and "Abandoned Bitcoin?" is not bearish news.
pub fn score_headlines(text: &str) -> f64 {
    let lower = text.to_lowercase();
    let words: Vec<&str> = lower
        .split(|c: char| !c.is_alphanumeric() && c != '\'')
        .filter(|w| !w.is_empty())
        .collect();
    let bull = words.iter().filter(|w| BULL.contains(w)).count();
    let bear = words.iter().filter(|w| BEAR.contains(w)).count();
    let total = bull + bear;
    if total == 0 {
        0.0
    } else {
        (bull as f64 - bear as f64) / total as f64
    }
}

/// True when the title names this coin, by ticker or by any of its names.
pub fn mentions(title: &str, coin: &str) -> bool {
    names_coin(title, coin)
}

/// The names a coin's headlines may use besides its ticker.
///
/// The feed writes "Bitcoin" and "Ethereum", not "BTC" and "ETH". A
/// ticker-only match counted zero mentions of BTCUSDT in 93 live reads
/// while "Bitcoin" appeared in 54 of the 206 distinct headlines.
pub fn coin_aliases(symbol: &str) -> Vec<String> {
    let base = symbol
        .trim_end_matches("USDT")
        .trim_end_matches("USDC")
        .to_uppercase();
    let mut names = vec![base.clone(), symbol.to_uppercase()];
    let extra: &[&str] = match base.as_str() {
        "BTC" => &["BITCOIN"],
        "ETH" => &["ETHEREUM", "ETHER"],
        "SOL" => &["SOLANA"],
        "XRP" => &["RIPPLE"],
        "LTC" => &["LITECOIN"],
        "BCH" => &["BITCOIN CASH"],
        "DOGE" => &["DOGECOIN"],
        "ADA" => &["CARDANO"],
        "LINK" => &["CHAINLINK"],
        "AVAX" => &["AVALANCHE"],
        "DOT" => &["POLKADOT"],
        "MATIC" => &["POLYGON"],
        "TRX" => &["TRON"],
        "TON" => &["TONCOIN"],
        "ATOM" => &["COSMOS"],
        "XMR" => &["MONERO"],
        "ZEC" => &["ZCASH"],
        _ => &[],
    };
    names.extend(extra.iter().map(|s| (*s).to_string()));
    names.dedup();
    names
}

/// The headlines that mention `symbol` by ticker or by any of its aliases.
///
/// Recall-tuned: it over-finds, and the judge decides which of these are
/// really about the coin. An empty result means the feed said nothing
/// about this coin under any of its names.
pub fn candidate_headlines(items: &[Headline], symbol: &str) -> Vec<Headline> {
    items
        .iter()
        .filter(|item| names_coin(&item.title, symbol))
        .cloned()
        .collect()
}

/// True when the title names this coin, by ticker or by any of its names.
///
/// A name may be two words ("BITCOIN CASH"), so every word of the name
/// must appear as a whole word in the title. A single-word name therefore
/// behaves like the old ticker match, and "BITCOIN CASH" only matches when
/// both words are present.
fn names_coin(title: &str, coin: &str) -> bool {
    let names = coin_aliases(coin);
    let upper = title.to_uppercase();
    let words: Vec<&str> = upper.split(|c: char| !c.is_alphanumeric()).collect();
    names.iter().any(|name| {
        name.split(' ')
            .all(|word| !word.is_empty() && words.contains(&word))
    })
}

/// Per-coin hourly mention counts, oldest first, last = current hour.
pub fn mentions_from_titles(
    items: &[Headline],
    coins: &[String],
    now: i64,
    lookback_hours: u32,
) -> HashMap<String, Vec<u32>> {
    let mut buckets: HashMap<String, Vec<u32>> = coins
        .iter()
        .map(|c| (c.to_uppercase(), vec![0; lookback_hours as usize]))
        .collect();

    for item in items {
        let age = (now - item.ts) / HOUR_SECS;
        if age < 0 || age >= i64::from(lookback_hours) {
            continue;
        }
        let index = lookback_hours as usize - 1 - age as usize;
        for coin in coins {
            if mentions(&item.title, coin) {
                if let Some(bucket) = buckets.get_mut(&coin.to_uppercase()) {
                    bucket[index] += 1;
                }
            }
        }
    }
    buckets
}

/// The deterministic per-coin reading: the mention histogram, and the
/// keyword sentiment over THAT COIN's headlines.
///
/// The sentiment is computed over the coin's candidate headlines, not over
/// the whole feed. One feed-wide number copied to every coin was the bug:
/// a coin the feed never mentioned inherited another coin's reading. A
/// coin with no candidates has no headlines, so its reading is neutral.
pub fn deterministic_readings(
    items: &[Headline],
    coins: &[String],
    now: i64,
    lookback_hours: u32,
) -> HashMap<String, NewsReading> {
    let mentions = mentions_from_titles(items, coins, now, lookback_hours);
    coins
        .iter()
        .map(|coin| {
            let candidates = candidate_headlines(items, coin);
            let sentiment = score_headlines(
                &candidates
                    .iter()
                    .map(|h| h.title.as_str())
                    .collect::<Vec<_>>()
                    .join(" "),
            );
            (
                coin.clone(),
                NewsReading {
                    mentions: mentions
                        .get(&coin.to_uppercase())
                        .cloned()
                        .unwrap_or_else(|| vec![0; lookback_hours as usize]),
                    sentiment: Some(sentiment),
                    coin: Some(coin.clone()),
                    source: Some("keyword".into()),
                },
            )
        })
        .collect()
}

/// Parse one RSS/Atom document. Dates that cannot be parsed fall back to `now`.
pub fn parse_feed(body: &[u8], now: i64) -> Vec<Headline> {
    let Ok(channel) = rss::Channel::read_from(Cursor::new(body)) else {
        return Vec::new();
    };
    channel
        .items()
        .iter()
        .filter_map(|item| {
            let title = item.title()?.trim();
            if title.is_empty() {
                return None;
            }
            let ts = item
                .pub_date()
                .and_then(|d| chrono::DateTime::parse_from_rfc2822(d).ok())
                .map_or(now, |d| d.timestamp());
            Some(Headline {
                title: redact(title),
                ts,
            })
        })
        .collect()
}

#[async_trait]
pub trait NewsApi: Send + Sync {
    async fn headlines(&self) -> Vec<Headline>;
    async fn reading(&self, coins: &[String]) -> HashMap<String, NewsReading>;
}

/// How long a single feed fetch may take.
const FEED_TIMEOUT: Duration = Duration::from_secs(10);

/// How long the whole fetch may take, across every feed.
///
/// The feeds are fetched at the same time, so the cost is the slowest feed
/// rather than their sum and this bound sits just above `FEED_TIMEOUT`. It
/// stays as a hard ceiling: a worker calls the fetch from inside its own
/// deadline, and a feed that ignores its own timeout must not outlive it.
const FETCH_TIMEOUT: Duration = Duration::from_secs(15);

/// Who the engine says it is when it asks a feed for news.
///
/// A CDN in front of a feed refuses a request that carries no User-Agent, so
/// the fetch has to identify itself. Cloudflare answers such a request with a
/// 403 "Just a moment..." page, and the feed silently contributed nothing.
const FEED_USER_AGENT: &str = "autobees/0.1 (news reader)";

/// RSS-backed news with a TTL cache and a 15-minute breaker, like beebots.
pub struct RssNews {
    client: reqwest::Client,
    feeds: Vec<String>,
    ttl: Duration,
    lookback_hours: u32,
    cache: Mutex<Option<(Instant, Vec<Headline>)>>,
    off_until: Mutex<Option<Instant>>,
}

impl RssNews {
    pub fn new(feeds: Vec<String>, ttl_minutes: u64, lookback_hours: u32) -> Self {
        Self {
            client: reqwest::Client::builder()
                .user_agent(FEED_USER_AGENT)
                .connect_timeout(Duration::from_secs(5))
                .timeout(FEED_TIMEOUT)
                .build()
                .unwrap_or_default(),
            feeds,
            ttl: Duration::from_secs(ttl_minutes.max(1) * 60),
            lookback_hours,
            cache: Mutex::new(None),
            off_until: Mutex::new(None),
        }
    }

    fn ready(&self) -> bool {
        let off = self
            .off_until
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        off.is_none_or(|until| Instant::now() >= until)
    }

    fn cached(&self) -> Option<Vec<Headline>> {
        let cache = self
            .cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        cache
            .as_ref()
            .filter(|(at, _)| at.elapsed() < self.ttl)
            .map(|(_, items)| items.clone())
    }

    async fn fetch(&self) -> Vec<Headline> {
        if !self.ready() {
            return Vec::new();
        }
        if let Some(items) = self.cached() {
            tracing::debug!(items = items.len(), "news cache hit");
            return items;
        }

        let now = now_secs();
        let started = Instant::now();
        let mut out = Vec::new();
        tracing::debug!(feeds = self.feeds.len(), "news fetch start");

        // The feeds are fetched at the same time. One after another, every
        // feed queued behind the slowest one before it, so the aggregate
        // bound cut off whichever feeds sat at the end of the list — the
        // ones added to widen coverage were the first to be dropped. Run
        // together, the fetch costs the slowest feed, not their sum.
        let mut set = tokio::task::JoinSet::new();
        for url in &self.feeds {
            let client = self.client.clone();
            let url = url.clone();
            set.spawn(async move {
                let response = match client.get(&url).send().await {
                    Ok(response) => response,
                    Err(err) => {
                        tracing::warn!(%url, %err, "news feed unreachable");
                        return Vec::new();
                    }
                };
                let status = response.status();
                if !status.is_success() {
                    // A blocked feed is not "no news": it is a feed the desk
                    // never sees. Say so once per fetch rather than let it
                    // drop out of the aggregate unnoticed.
                    tracing::warn!(%url, %status, "news feed refused the fetch");
                    return Vec::new();
                }
                let body = match response.bytes().await {
                    Ok(body) => body,
                    Err(err) => {
                        tracing::warn!(%url, %err, "news feed body unreadable");
                        return Vec::new();
                    }
                };
                parse_feed(&body, now)
            });
        }
        while let Some(joined) = set.join_next().await {
            if let Ok(items) = joined {
                out.extend(items);
            }
            if started.elapsed() >= FETCH_TIMEOUT {
                // Some feeds are slow. Take what arrived rather than nothing,
                // but do not keep the worker waiting past the bound.
                tracing::warn!("news fetch exceeded {FETCH_TIMEOUT:?}; using what arrived");
                break;
            }
        }
        set.abort_all();

        if out.is_empty() {
            *self
                .off_until
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) =
                Some(Instant::now() + Duration::from_secs(15 * 60));
            return Vec::new();
        }

        // Newest first across every feed, not feed by feed. The snapshot
        // shows the first few headlines and the news trigger keys on the
        // first one, so this order decides both what the board reads and
        // what counts as new. Sorted this way a feed that stops publishing
        // sinks down the list instead of pinning the top of it.
        out.sort_by_key(|headline| std::cmp::Reverse(headline.ts));

        *self
            .cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) =
            Some((Instant::now(), out.clone()));
        tracing::debug!(
            items = out.len(),
            elapsed = ?started.elapsed(),
            "news fetch complete"
        );
        out
    }
}

#[async_trait]
impl NewsApi for RssNews {
    async fn headlines(&self) -> Vec<Headline> {
        self.fetch().await
    }

    async fn reading(&self, coins: &[String]) -> HashMap<String, NewsReading> {
        let items = self.fetch().await;
        deterministic_readings(&items, coins, now_secs(), self.lookback_hours)
    }
}

pub fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sentiment_counts_bull_and_bear_words() {
        assert!(score_headlines("Bitcoin rallies to a new ath") > 0.0);
        assert!(score_headlines("exchange hack triggers a crash") < 0.0);
        assert_eq!(score_headlines("a quiet Tuesday"), 0.0);
    }

    #[test]
    fn mentions_bucket_by_age() {
        let now = 10_000;
        let items = vec![
            Headline {
                title: "BTCUSDT breaks out".into(),
                ts: now - 10,
            },
            Headline {
                title: "bitcoin is flat".into(),
                ts: now - HOUR_SECS,
            },
        ];
        let buckets = mentions_from_titles(&items, &["BTCUSDT".into()], now, 3);
        let bucket = buckets.get("BTCUSDT").unwrap();
        assert_eq!(bucket[2], 1, "the ticker match counts");
        assert_eq!(
            bucket[1], 1,
            "'bitcoin is flat' names the coin, so it counts too"
        );
    }

    #[test]
    fn parses_rss_titles() {
        let xml = br#"<?xml version="1.0"?>
        <rss version="2.0"><channel><title>t</title>
          <item><title>Ethereum ETF inflow</title><pubDate>Tue, 01 Jan 2030 00:00:00 +0000</pubDate></item>
        </channel></rss>"#;
        let items = parse_feed(xml, 0);
        assert_eq!(items.len(), 1);
        assert!(items[0].title.contains("Ethereum"));
        assert!(items[0].ts > 0);
    }

    /// A feed behind a CDN refuses a request that carries no User-Agent, and
    /// the merged list then loses that feed without a word. The fetch must
    /// identify itself or the desk quietly misses the newest stories.
    #[tokio::test]
    async fn the_fetch_identifies_itself_to_the_feed() {
        use axum::http::{HeaderMap, StatusCode, header};
        use axum::routing::get;

        async fn feed(headers: HeaderMap) -> (StatusCode, &'static str) {
            const XML: &str = "<?xml version=\"1.0\"?><rss version=\"2.0\"><channel>\
                <title>t</title><item><title>Ethereum ETF inflow</title></item>\
                </channel></rss>";
            if headers.get(header::USER_AGENT).is_none() {
                return (StatusCode::FORBIDDEN, "Just a moment...");
            }
            (StatusCode::OK, XML)
        }

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind the test feed");
        let addr = listener.local_addr().expect("read the test port");
        let server = tokio::spawn(async move {
            axum::serve(listener, axum::Router::new().route("/feed", get(feed)))
                .await
                .expect("serve the test feed");
        });

        let news = RssNews::new(vec![format!("http://{addr}/feed")], 45, 24);
        let items = news.headlines().await;
        server.abort();

        assert_eq!(items.len(), 1, "the feed answered, so it must be read");
        assert!(items[0].title.contains("Ethereum"));
    }
}
