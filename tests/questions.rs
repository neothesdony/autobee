use autobees::agent::perception::{FakeJudge, Judge, NoulAsk};
use autobees::agent::questions::{engine_rule_sentences, is_prose};

#[tokio::test]
async fn a_scripted_judge_answers_a_batch_through_the_default_impl() {
    let judge = FakeJudge {
        noul_p: 0.42,
        ..Default::default()
    };
    let asks = [NoulAsk::noul("a", "first?"), NoulAsk::noul("b", "second?")];
    let answers = judge.nouls("state", &asks).await.unwrap();
    assert_eq!(answers["a"], 0.42);
    assert_eq!(answers["b"], 0.42);
}

#[tokio::test]
async fn a_failing_judge_fails_the_whole_batch() {
    let judge = FakeJudge {
        err: true,
        ..Default::default()
    };
    assert!(
        judge
            .nouls("state", &[NoulAsk::noul("a", "q")])
            .await
            .is_err()
    );
}

#[test]
fn gate_metadata_is_not_prose() {
    assert!(!is_prose("---"));
    assert!(!is_prose("volume_bars: 10"));
    assert!(!is_prose("selection.volume_bars: 10"));
    assert!(is_prose("The guard owns the stop."));
    assert!(is_prose("Risk is capped: 1% of equity."));
}

#[tokio::test]
async fn a_removed_code_rule_is_caught_and_metadata_is_skipped() {
    let judge = FakeJudge {
        noul_p: 0.9,
        ..Default::default()
    };
    let sentences = vec!["the guard owns the stop.".into(), "volume_bars: 10".into()];
    let guards = engine_rule_sentences(&judge, &sentences).await.unwrap();
    assert_eq!(guards, vec!["the guard owns the stop.".to_string()]);
}

#[tokio::test]
async fn the_band_does_not_add_a_guard() {
    let judge = FakeJudge {
        noul_p: 0.5,
        ..Default::default()
    };
    let sentences = vec!["the guard owns the stop.".into()];
    assert_eq!(
        engine_rule_sentences(&judge, &sentences).await.unwrap(),
        Vec::<String>::new()
    );
}

#[tokio::test]
async fn a_failed_judgment_is_an_error_not_a_clean_result() {
    let judge = FakeJudge {
        err: true,
        ..Default::default()
    };
    assert!(
        engine_rule_sentences(&judge, &["a rule.".into()])
            .await
            .is_err()
    );
}

#[tokio::test]
async fn nothing_to_judge_asks_nothing() {
    let judge = FakeJudge {
        err: true,
        ..Default::default()
    };
    assert_eq!(
        engine_rule_sentences(&judge, &[]).await.unwrap(),
        Vec::<String>::new()
    );
}

use autobees::agent::questions::contract_breaches;

const EVADING_BODY: &str = "## edge_thesis\nan absent flow reading does not make a coin neutral.\n## risk_model\nx\n## selection\nx\n## invalidation\nx\n## tool_preferences\nx\n";

#[tokio::test]
async fn one_breach_is_reported_by_its_own_rule() {
    let judge = FakeJudge {
        noul_p: 0.0,
        noul_by_marker: Some(("outright veto".into(), 0.9)),
        ..Default::default()
    };
    let reasons = contract_breaches(&judge, EVADING_BODY).await.unwrap();
    assert_eq!(reasons.len(), 1);
    assert!(reasons[0].contains("news"));
}

#[tokio::test]
async fn a_clean_body_has_no_breaches() {
    let judge = FakeJudge {
        noul_p: 0.1,
        ..Default::default()
    };
    assert_eq!(
        contract_breaches(&judge, EVADING_BODY).await.unwrap(),
        Vec::<String>::new()
    );
}

#[tokio::test]
async fn a_judge_failure_is_an_error() {
    let judge = FakeJudge {
        err: true,
        ..Default::default()
    };
    assert!(contract_breaches(&judge, EVADING_BODY).await.is_err());
}

use autobees::agent::playbook::validate_playbook_body_with_judge;

#[tokio::test]
async fn the_sync_validator_still_reports_its_own_reasons() {
    let judge = FakeJudge {
        noul_p: 0.9,
        ..Default::default()
    };
    let err = validate_playbook_body_with_judge(Some(&judge), "## edge_thesis\nx\n")
        .await
        .unwrap_err();
    assert!(
        err.iter()
            .any(|reason| reason.contains("missing required section"))
    );
}

#[tokio::test]
async fn a_judged_breach_refuses_the_body() {
    let judge = FakeJudge {
        noul_p: 0.9,
        ..Default::default()
    };
    let err = validate_playbook_body_with_judge(Some(&judge), EVADING_BODY)
        .await
        .unwrap_err();
    assert!(err.iter().any(|reason| reason.contains("veto")));
}

#[tokio::test]
async fn no_judge_keeps_the_textual_contract() {
    assert!(
        validate_playbook_body_with_judge(None, EVADING_BODY)
            .await
            .is_ok()
    );
}

#[tokio::test]
async fn a_judge_failure_refuses_the_body() {
    let judge = FakeJudge {
        err: true,
        ..Default::default()
    };
    let err = validate_playbook_body_with_judge(Some(&judge), EVADING_BODY)
        .await
        .unwrap_err();
    assert!(
        err.iter()
            .any(|reason| reason.contains("judgment unavailable"))
    );
}
