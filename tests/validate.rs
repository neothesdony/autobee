use autobees::agent::types::{Action, EdgeClass, QueenDecision};
use autobees::agent::validate::{partition_actions, schema_validate, schema_validate_with_drops};
use rust_decimal::Decimal;
use serde_json::json;

#[test]
fn missing_edge_class_defaults_to_other() {
    let raw = json!({
        "actions": [{
            "action": "open",
            "coin": "BTCUSDT",
            "side": "long",
            "size_usd": "100", "stop_px": "99",
            "leverage": 5,
            "confidence": 0.5
        }],
        "rationale": "x"
    });
    let decision: QueenDecision = schema_validate(raw).unwrap();
    assert_eq!(decision.actions[0].edge_class, EdgeClass::Other);
}

#[test]
fn unknown_edge_class_defaults_to_other() {
    let raw = json!({
        "actions": [{
            "action": "open",
            "coin": "BTCUSDT",
            "side": "long",
            "size_usd": "100", "stop_px": "99",
            "leverage": 5,
            "edge_class": "vibes",
            "confidence": 0.5
        }],
        "rationale": "x"
    });
    let decision: QueenDecision = schema_validate(raw).unwrap();
    assert_eq!(decision.actions[0].edge_class, EdgeClass::Other);
}

#[test]
fn zero_size_rejected() {
    let raw = json!({
        "actions": [{
            "action": "open",
            "coin": "BTCUSDT",
            "side": "long",
            "size_usd": "0", "stop_px": "99",
            "leverage": 5,
            "edge_class": "funding",
            "confidence": 0.5
        }],
        "rationale": "x"
    });
    let err = schema_validate(raw).unwrap_err();
    assert!(err.iter().any(|r| r.contains("size_usd")));
}

#[test]
fn hold_without_fields_accepted() {
    let raw = json!({ "actions": [], "rationale": "no edge" });
    let decision: QueenDecision = schema_validate(raw).unwrap();
    assert!(decision.actions.is_empty());
    assert_eq!(decision.rationale, "no edge");
}

#[test]
fn positive_size_accepted() {
    let raw = json!({
        "actions": [{
            "action": "open",
            "coin": "BTCUSDT",
            "side": "short",
            "size_usd": "250.50", "stop_px": "99",
            "leverage": 10,
            "edge_class": "mean-reversion",
            "confidence": 0.7
        }],
        "rationale": "ok"
    });
    let decision = schema_validate(raw).unwrap();
    assert_eq!(decision.actions[0].size_usd, Some(Decimal::new(25050, 2)));
}

/// An action the engine does not recognise must not take the whole decision
/// with it. The live trace 20261020-133200-127690.json carried a valid
/// `open` beside a `journal` action, and the valid one was lost: the
/// engine returned "parse failure" with 0 actions.
#[test]
fn an_unknown_action_does_not_discard_the_good_actions() {
    let raw = json!({
        "actions": [
            {
                "action": "open", "coin": "BCHUSDT", "side": "long",
                "size_usd": "100", "stop_px": "99", "leverage": 3, "edge_class": "mean-reversion",
                "confidence": 0.55
            },
            { "action": "journal", "coin": "BCHUSDT", "text": "opened" }
        ],
        "rationale": "x"
    });

    // The array must PARSE: serde must not reject the whole thing.
    let decision: QueenDecision = serde_json::from_value(raw).unwrap();
    assert_eq!(
        decision.actions.len(),
        2,
        "the array must survive the unknown action"
    );

    // And the unknown action must be DROPPED, not held with the rest.
    let (kept, dropped) = partition_actions(&decision);
    assert_eq!(kept.len(), 1, "the good action survives");
    assert_eq!(kept[0].action, Action::Open);
    assert_eq!(kept[0].coin.as_deref(), Some("BCHUSDT"));
    assert_eq!(dropped.len(), 1, "the unknown action is dropped");
    assert!(
        dropped[0].contains("unknown action"),
        "the drop must say why: {dropped:?}"
    );
}

/// A decision whose every action is unreadable carries no trade, and the
/// reasons say so. The caller holds it.
#[test]
fn a_decision_of_only_unknown_actions_is_refused() {
    let raw = json!({
        "actions": [
            { "action": "journal", "coin": "BCHUSDT", "text": "opened" },
            { "action": "buy", "coin": "BCHUSDT", "side": "long" }
        ],
        "rationale": "x"
    });

    let decision: QueenDecision = serde_json::from_value(raw).unwrap();
    let (kept, dropped) = partition_actions(&decision);

    assert!(kept.is_empty(), "no trade survives");
    assert_eq!(dropped.len(), 2, "both are dropped, each with a reason");
}

/// A well-formed decision is untouched: nothing is dropped, and the
/// partition is the decision.
#[test]
fn a_well_formed_decision_is_not_partitioned() {
    let raw = json!({
        "actions": [
            {
                "action": "open", "coin": "BCHUSDT", "side": "long",
                "size_usd": "100", "stop_px": "99", "leverage": 3, "edge_class": "mean-reversion",
                "confidence": 0.55
            }
        ],
        "rationale": "x"
    });

    let decision: QueenDecision = serde_json::from_value(raw).unwrap();
    let (kept, dropped) = partition_actions(&decision);

    assert_eq!(kept.len(), 1);
    assert!(dropped.is_empty(), "nothing is dropped: {dropped:?}");
}

/// The schema layer must drop an unreadable action, not refuse the whole
/// decision. This is the layer the parser goes through, so refusing here
/// loses the good action before anything downstream can partition it.
#[test]
fn the_schema_layer_drops_an_unknown_action_and_keeps_the_rest() {
    let raw = json!({
        "actions": [
            {
                "action": "open", "coin": "BCHUSDT", "side": "long",
                "size_usd": "100", "stop_px": "99", "leverage": 3, "edge_class": "mean-reversion",
                "confidence": 0.55
            },
            { "action": "journal", "coin": "BCHUSDT", "text": "opened" }
        ],
        "rationale": "x"
    });

    let decision = schema_validate(raw).expect("the decision must survive");

    assert_eq!(
        decision.actions.len(),
        1,
        "the unrecognised action is dropped, the good one is kept"
    );
    assert_eq!(decision.actions[0].action, Action::Open);
    assert_eq!(decision.actions[0].coin.as_deref(), Some("BCHUSDT"));
}

/// A decision whose every action is unreadable is still refused: there is
/// no trade to take, and the caller must hold it.
#[test]
fn the_schema_layer_refuses_a_decision_of_only_unknown_actions() {
    let raw = json!({
        "actions": [
            { "action": "journal", "coin": "BCHUSDT", "text": "opened" },
            { "action": "buy", "coin": "BCHUSDT", "side": "long" }
        ],
        "rationale": "x"
    });

    let err = schema_validate(raw).unwrap_err();
    assert!(
        err.iter().any(|r| r.contains("unknown action")),
        "the refusal must name the unknown actions: {err:?}"
    );
}

#[test]
fn an_open_without_a_stop_is_rejected_by_the_schema_layer() {
    let raw = json!({
        "actions": [{
            "action": "open", "coin": "BTCUSDT", "side": "long",
            "size_usd": "100", "leverage": 5, "confidence": 0.5
        }],
        "rationale": "x"
    });
    let err = schema_validate(raw).unwrap_err();
    assert!(err.iter().any(|e| e.contains("stop_px required")));
}

#[test]
fn a_valid_close_survives_an_invalid_open() {
    let raw = json!({ "actions": [
        { "action": "close", "coin": "BTCUSDT", "confidence": 0.5 },
        { "action": "open", "coin": "ETHUSDT", "side": "long",
          "size_usd": "100", "leverage": 5, "confidence": 0.5 }
    ], "rationale": "x" });

    let decision = schema_validate(raw).expect("the close must survive");
    assert_eq!(decision.actions.len(), 1);
    assert_eq!(decision.actions[0].action, Action::Close);
    assert_eq!(decision.actions[0].coin.as_deref(), Some("BTCUSDT"));
}

#[test]
fn a_close_with_confidence_above_one_is_not_refused() {
    let raw = json!({ "actions": [
        { "action": "close", "coin": "BTCUSDT", "confidence": 1.4 }
    ], "rationale": "x" });
    assert!(
        schema_validate(raw).is_ok(),
        "a close does not use confidence"
    );
}

#[test]
fn an_open_with_confidence_above_one_is_refused() {
    let raw = json!({ "actions": [
        { "action": "open", "coin": "BTCUSDT", "side": "long",
          "size_usd": "100", "stop_px": "90", "leverage": 5, "confidence": 1.4 }
    ], "rationale": "x" });
    let err = schema_validate(raw).unwrap_err();
    assert!(err.iter().any(|r| r.contains("confidence")));
}

#[test]
fn the_schema_layer_reports_the_actions_it_dropped() {
    let raw = json!({ "actions": [
        { "action": "open", "coin": "ETHUSDT", "side": "long",
          "size_usd": "100", "leverage": 5, "confidence": 0.5 },
        { "action": "close", "coin": "BTCUSDT", "confidence": 0.5 }
    ], "rationale": "x" });

    let (decision, dropped) = schema_validate_with_drops(raw).unwrap();
    assert_eq!(decision.actions.len(), 1);
    assert!(
        dropped.iter().any(|r| r.contains("stop_px required")),
        "the drop must be reported, not swallowed: {dropped:?}"
    );
}

#[test]
fn validation_preserves_the_reviewed_list() {
    let raw = json!({
        "actions": [],
        "reviewed": ["BTCUSDT", "ETHUSDT"],
        "rationale": "board read"
    });
    let (decision, dropped) = schema_validate_with_drops(raw).unwrap();
    assert_eq!(dropped.len(), 0);
    let coins: Vec<&str> = decision.reviewed.iter().map(|r| r.coin()).collect();
    assert_eq!(coins, ["BTCUSDT", "ETHUSDT"]);
}
