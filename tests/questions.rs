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
    assert!(judge.nouls("state", &[NoulAsk::noul("a", "q")]).await.is_err());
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
    assert!(engine_rule_sentences(&judge, &["a rule.".into()])
        .await
        .is_err());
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
