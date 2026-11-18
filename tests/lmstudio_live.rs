//! A live check that the LM Studio System One endpoint answers both question
//! types the judge sends. Ignored by default; it needs the box reachable.
//!
//! ```sh
//! set -a; . ./.env; set +a
//! cargo test --test lmstudio_live -- --ignored
//! ```

use autobees::agent::perception::{HttpJudge, Judge};

#[tokio::test]
#[ignore = "calls the live lmstudio System One endpoint"]
async fn the_endpoint_answers_both_question_types() {
    let base =
        std::env::var("LMSTUDIO_BASE_URL").unwrap_or_else(|_| "http://127.0.0.1:1234".to_string());
    let model =
        std::env::var("LMSTUDIO_MODEL").unwrap_or_else(|_| "laya-beebots-futures".to_string());
    let judge = HttpJudge::new(base, None, model, 120_000).expect("judge builds");

    let noul = judge
        .noul(
            "BTC up 3% today on strong ETF inflows.",
            "Is the news in these headlines bullish for BTCUSDT?",
        )
        .await
        .expect("noul answers");
    assert!((0.0..=1.0).contains(&noul.p), "p={}", noul.p);

    let choice = judge
        .choice(
            "BTC up 3% today on strong ETF inflows.",
            autobees::agent::labels::RECOMMENDATION_INSTRUCTIONS,
            &autobees::agent::labels::RECOMMENDATION_OPTIONS,
        )
        .await
        .expect("choice answers");
    assert!(
        choice.probabilities.contains_key("LONG"),
        "{:?}",
        choice.probabilities
    );
    assert!((0.0..=1.0).contains(&choice.confidence));
}
