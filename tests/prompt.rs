use autobees::agent::runtime::system_prompt;

#[test]
fn the_system_prompt_states_core_rules_precedence() {
    let p = system_prompt(false);
    assert!(p.contains("The CORE RULES are the contract."));
    assert!(p.contains("must not contradict CORE RULES 2-6"));
}

#[test]
fn the_prompt_has_one_sizing_rule() {
    // Uses the three-argument signature introduced in this task.
    let p = system_prompt(false);
    assert!(p.contains("does not scale size by channel count"));
    assert!(!p.contains("the code halves it"));
    assert!(p.contains("loss from entry to stop"));
}

use autobees::agent::runtime::pack_budget;

#[test]
fn pack_budget_reserves_the_base_prompt_and_tools() {
    // base 4000 chars ~ 1000 tokens; 2500 tool tokens; 256 message allowance.
    assert_eq!(pack_budget(8000, 4000, 2500), 8000 - 1000 - 2500 - 256);
}

#[test]
fn pack_budget_has_a_floor() {
    assert_eq!(pack_budget(1000, 8000, 5000), 512);
}

#[test]
fn the_prompt_leaves_the_risk_cap_to_the_queen() {
    let p = system_prompt(false);
    assert!(!p.contains("1% of equity"), "{p}");
    assert!(!p.contains("{{MAX_RISK_PCT}}"), "{p}");
    assert!(p.contains("You own the risk decision"), "{p}");
}

#[test]
fn the_prompt_says_a_recommendation_is_advice() {
    let p = system_prompt(false);
    assert!(p.contains("advice, not an order"), "{p}");
    assert!(p.contains("hold against it"), "{p}");
    assert!(p.contains("spawn a worker to check it"), "{p}");
    assert!(
        p.contains("Nothing in a card refuses a trade"),
        "the card must not read as a veto: {p}"
    );
    assert!(!p.contains("If the EVIDENCE row says TooWeak"), "{p}");
}

#[test]
fn the_prompt_names_the_cards_as_the_sensed_board() {
    let p = system_prompt(false);
    assert!(p.contains("The cards are"), "{p}");
    assert!(p.contains("a coin with no card was not sensed"), "{p}");
    assert!(
        p.contains("card is a coin the code and Laya would pass on"),
        "{p}"
    );
}

#[test]
fn the_prompt_sends_the_queen_to_the_completed_bar_stats() {
    let p = system_prompt(false);
    assert!(p.contains("stats"), "{p}");
    assert!(p.contains("do not compute"), "{p}");
}
