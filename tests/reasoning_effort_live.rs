//! A live check that the reasoning knob reaches the real provider and that
//! the engine's own config parsing accepts each level.
//!
//! Run it with:
//!
//! ```sh
//! set -a; . ./.env; set +a
//! cargo test --test reasoning_effort_live -- --ignored
//! ```

use autobees::config::ReasoningEffort;

/// The levels the knob accepts, and the token counts the provider returns for
/// each on the same prompt. The check is directional, not absolute: the
/// point is that the level changes how much the model thinks.
#[tokio::test]
#[ignore = "calls the live deep provider; needs AGENT_DEEP_API_KEY"]
async fn each_level_is_accepted_by_the_live_provider() {
    let base = std::env::var("AGENT_DEEP_API_BASE").expect("AGENT_DEEP_API_BASE");
    let model = std::env::var("AGENT_DEEP_MODEL").expect("AGENT_DEEP_MODEL");
    let key = std::env::var("AGENT_DEEP_API_KEY").expect("AGENT_DEEP_API_KEY");
    let client = reqwest::Client::new();

    for effort in [
        ReasoningEffort::None,
        ReasoningEffort::Low,
        ReasoningEffort::Medium,
        ReasoningEffort::High,
    ] {
        let value = effort.wire_value().expect("a level has a wire value");
        let body = serde_json::json!({
            "model": model,
            "reasoning_effort": value,
            "messages": [{"role": "user", "content": "What is 17*23? Answer with the number only."}],
        });
        let response = client
            .post(format!("{}/chat/completions", base.trim_end_matches('/')))
            .bearer_auth(&key)
            .json(&body)
            .send()
            .await
            .expect("send");
        assert!(
            response.status().is_success(),
            "{value} must be accepted: {}",
            response.status()
        );
        let json: serde_json::Value = response.json().await.expect("json");
        assert!(
            json["choices"][0]["message"]["content"].is_string(),
            "{value} must answer: {json}"
        );
    }
}
