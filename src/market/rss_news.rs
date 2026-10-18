use std::collections::HashMap;
use std::io::Cursor;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use crate::redact::redact;

pub const HOUR_SECS: i64 = 3_600;

const BULL: &[&str] = &[
    "bull", "rally", "breakout", "ath", "surge", "pump", "inflow", "adoption", "soar", "gain",
];
const BEAR: &[&str] = &[
    "bear",
    "crash",
    "dump",
    "liquidation",
    "regulation",
    "ban",
    "outflow",
    "fud",
    "plunge",
    "hack",
];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Headline {
    pub title: String,
    pub ts: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct NewsReading {
    pub mentions: Vec<u32>,
    pub sentiment: Option<f64>,
}

/// Keyword sentiment over headline text, -1..1. Crude by design (mirrors beebots).
pub fn score_headlines(text: &str) -> f64 {
    let lower = text.to_lowercase();
    let bull = BULL.iter().filter(|w| lower.contains(**w)).count();
    let bear = BEAR.iter().filter(|w| lower.contains(**w)).count();
    let total = bull + bear;
    if total == 0 {
        0.0
    } else {
        (bull as f64 - bear as f64) / total as f64
    }
}

pub fn mentions(title: &str, coin: &str) -> bool {
    let coin = coin.to_uppercase();
    let tag = format!("{coin}USD");
    title
        .to_uppercase()
        .split(|c: char| !c.is_alphanumeric())
        .any(|word| word == coin || word == tag)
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

pub fn deterministic_readings(
    items: &[Headline],
    coins: &[String],
    now: i64,
    lookback_hours: u32,
) -> HashMap<String, NewsReading> {
    let mentions = mentions_from_titles(items, coins, now, lookback_hours);
    let sentiment = score_headlines(
        &items
            .iter()
            .map(|h| h.title.as_str())
            .collect::<Vec<_>>()
            .join(" "),
    );
    coins
        .iter()
        .map(|coin| {
            (
                coin.clone(),
                NewsReading {
                    mentions: mentions
                        .get(&coin.to_uppercase())
                        .cloned()
                        .unwrap_or_else(|| vec![0; lookback_hours as usize]),
                    sentiment: Some(sentiment),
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
            client: reqwest::Client::new(),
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
            return items;
        }

        let now = now_secs();
        let mut out = Vec::new();
        for url in &self.feeds {
            let Ok(response) = self
                .client
                .get(url)
                .timeout(Duration::from_secs(10))
                .send()
                .await
            else {
                continue;
            };
            if !response.status().is_success() {
                continue;
            }
            let body = response.bytes().await.unwrap_or_default();
            out.extend(parse_feed(&body, now));
        }

        if out.is_empty() {
            *self
                .off_until
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) =
                Some(Instant::now() + Duration::from_secs(15 * 60));
            return Vec::new();
        }

        *self
            .cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) =
            Some((Instant::now(), out.clone()));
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
        assert_eq!(bucket[2], 1);
        assert_eq!(bucket[1], 0);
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
}
