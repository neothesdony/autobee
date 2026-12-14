use rust_decimal::Decimal;
use serde_json;
use std::collections::HashMap;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let db_path = "/home/thesdony/AutoBees/data/autobees.sqlite";

    // Read current shadow window
    let conn = rusqlite::Connection::open(db_path)?;
    let raw: String = conn.query_row(
        "SELECT value FROM meta WHERE key = 'evolution:shadow'",
        [],
        |row| row.get(0),
    )?;

    let mut window: serde_json::Value = serde_json::from_str(&raw)?;
    println!("Current shadow window:");
    println!("  Version: {}", window["version"]);
    println!("  Decisions: {}", window["decisions"]);
    println!("  Max: {}", window["max"]);
    println!(
        "  Live actions: {}",
        window["live"].as_array().unwrap().len()
    );
    println!(
        "  Candidate actions: {}",
        window["cand"].as_array().unwrap().len()
    );

    // Add mock decisions
    let mock_decisions = 25 - window["decisions"].as_u64().unwrap() as usize;
    println!("\nAdding {} mock decisions...", mock_decisions);

    for i in 0..mock_decisions {
        let price = Decimal::from(58000 + i * 100);
        let mut marks = HashMap::new();
        marks.insert("BTCUSDT".to_string(), price);

        let is_open = i % 2 == 0;
        let action = if is_open { "Open" } else { "Close" };
        let size = if is_open {
            Decimal::from(100)
        } else {
            Decimal::from(110)
        };
        let cand_size = if is_open {
            Decimal::from(100)
        } else {
            Decimal::from(115)
        };

        let intent = serde_json::json!({
            "action": action,
            "coin": "BTCUSDT",
            "side": "Long",
            "size_usd": size.to_string(),
            "leverage": "5.0",
            "stop_px": null,
            "take_profit_px": null,
            "edge_class": "Trend",
            "thesis": "test thesis",
            "invalidation": "test invalidation",
            "confidence": 0.8,
            "evidence": [],
            "floor_decision": "Admit",
            "floor_reason": "",
            "stop_distance_pct": null,
            "target_multiple": null
        });

        let cand_intent = serde_json::json!({
            "action": action,
            "coin": "BTCUSDT",
            "side": "Long",
            "size_usd": cand_size.to_string(),
            "leverage": "5.0",
            "stop_px": null,
            "take_profit_px": null,
            "edge_class": "Trend",
            "thesis": "test thesis",
            "invalidation": "test invalidation",
            "confidence": 0.8,
            "evidence": [],
            "floor_decision": "Admit",
            "floor_reason": "",
            "stop_distance_pct": null,
            "target_multiple": null
        });

        window["live"].as_array_mut().unwrap().push(intent);
        window["live_marks"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::to_value(marks.clone())?);
        window["live_at"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!(chrono::Utc::now().timestamp()));

        window["cand"].as_array_mut().unwrap().push(cand_intent);
        window["cand_marks"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::to_value(marks)?);
        window["cand_at"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!(chrono::Utc::now().timestamp()));

        window["decisions"] = serde_json::json!(window["decisions"].as_u64().unwrap() + 1);
    }

    // Update lot sizes
    window["lot_sizes"] = serde_json::json!({"BTCUSDT": "0.001"});

    // Save back
    let updated_json = serde_json::to_string(&window)?;
    conn.execute(
        "INSERT INTO meta (key, value) VALUES ('evolution:shadow', ?1) ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        [&updated_json]
    )?;

    println!(
        "Shadow window updated with {} mock decisions",
        mock_decisions
    );
    println!("New decisions count: {}", window["decisions"]);
    println!(
        "Is full: {}",
        window["decisions"].as_u64().unwrap() >= window["max"].as_u64().unwrap()
    );

    Ok(())
}
