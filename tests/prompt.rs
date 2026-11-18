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
fn the_prompt_requires_holding_on_a_too_weak_evidence_row() {
    let p = system_prompt(false);
    assert!(p.contains("If the EVIDENCE row says TooWeak"), "{p}");
    assert!(p.contains("structure-15m"), "{p}");
}

#[test]
fn the_prompt_tells_the_queen_the_evidence_rows_are_the_complete_board() {
    let p = system_prompt(false);
    assert!(
        p.contains("The EVIDENCE rows are the complete board"),
        "{p}"
    );
    assert!(p.contains("Do not open or add a coin without a row"), "{p}");
}

#[test]
fn the_prompt_sends_the_queen_to_the_completed_bar_stats() {
    let p = system_prompt(false);
    assert!(p.contains("stats"), "{p}");
    assert!(p.contains("do not compute"), "{p}");
}
