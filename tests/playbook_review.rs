use std::sync::Arc;

use async_trait::async_trait;
use autobees::agent::brain::{ChatMessage, ChatResponse, ChatTransport, Usage};
use autobees::agent::playbook_review::{
    CODE_CONTRACT, ModelVerdict, PlaybookAnalyzer, ReviewRequest, ReviewVerdict, TapeRow,
    build_tape, combine_verdict, diff_playbooks, parse_review, tape_table,
};
use autobees::exchange::types::{Candle, ExchangeError, Funding, Instrument, MarketApi, Ticker};
use rust_decimal::Decimal;
use serde_json::Value;

const ACTIVE: &str = include_str!("../docs/playbook/v7.md");
const CANDIDATE: &str = include_str!("../data/playbook/v8.md");

fn has_guard(diff: &autobees::agent::playbook_review::PlaybookDiff, needle: &str) -> bool {
    diff.removed_guards.iter().any(|line| line.contains(needle))
}

fn model(verdict: ReviewVerdict) -> ModelVerdict {
    ModelVerdict {
        verdict,
        fits_tape: true,
        code_claims_match: true,
    }
}

#[test]
fn the_real_v8_flags_all_four_code_guards() {
    let diff = diff_playbooks(ACTIVE, CANDIDATE);
    assert_eq!(
        diff.removed_guards.len(),
        4,
        "guards: {:#?}",
        diff.removed_guards
    );
    assert!(has_guard(&diff, "state the code's count"));
    assert!(has_guard(&diff, "an entry above it is rejected"));
    assert!(has_guard(&diff, "refuses the order"));
    assert!(has_guard(&diff, "do not add to a trade"));
}

#[test]
fn the_real_v8_keeps_the_fifth_deletion_as_plain_removed_text() {
    let diff = diff_playbooks(ACTIVE, CANDIDATE);
    assert!(
        diff.removed
            .iter()
            .any(|line| line.contains("A thesis that needs a second channel"))
    );
    assert!(!has_guard(&diff, "A thesis that needs a second channel"));
    assert!(!diff.empty_change);
}

#[test]
fn the_real_v8_flags_the_duplicated_long_rule() {
    let diff = diff_playbooks(ACTIVE, CANDIDATE);
    assert_eq!(
        diff.duplicates.len(),
        1,
        "duplicates: {:#?}",
        diff.duplicates
    );
    assert!(
        diff.duplicates[0].contains("washed-out long counts only after"),
        "{}",
        diff.duplicates[0]
    );
    assert!(
        diff.added
            .iter()
            .any(|line| line.contains("washed-out long counts only after"))
    );
    let (verdict, _) = combine_verdict(&diff, Some(model(ReviewVerdict::Approve)));
    // The removed guard outranks both the model and the duplicate rule.
    assert_eq!(verdict, ReviewVerdict::Reject);
}

#[test]
fn a_pure_reorder_is_not_a_material_change() {
    let active = "## edge_thesis\nalpha rule.\nbeta rule.\n## risk_model\ngamma rule.\n";
    let candidate = "## edge_thesis\nbeta rule.\nalpha rule.\n## risk_model\ngamma rule.\n";
    assert!(diff_playbooks(active, candidate).empty_change);
}

#[test]
fn an_added_line_that_restates_an_existing_one_is_a_duplicate() {
    let active = "## edge_thesis\nEnter only after structure confirms a higher low and a reclaim above 15m EMA20.\n";
    let candidate = "## edge_thesis\nEnter only after structure confirms a higher low and a reclaim above 15m EMA20.\nA long counts only after a reclaim above 15m EMA20 and a higher low.\n";
    let diff = diff_playbooks(active, candidate);
    assert_eq!(diff.added.len(), 1);
    assert_eq!(diff.duplicates.len(), 1);
    assert_eq!(
        combine_verdict(&diff, Some(model(ReviewVerdict::Approve))).0,
        ReviewVerdict::Reject
    );
}

#[test]
fn no_edit_is_empty_change() {
    let diff = diff_playbooks(ACTIVE, ACTIVE);
    assert!(diff.empty_change);
    assert_eq!(
        combine_verdict(&diff, Some(model(ReviewVerdict::Approve))).0,
        ReviewVerdict::Reject
    );
}

#[test]
fn a_clean_additive_edit_uses_the_model_verdict() {
    let active = "## edge_thesis\none rule.\n";
    let candidate = "## edge_thesis\none rule.\nA genuinely new second rule about exits.\n";
    let diff = diff_playbooks(active, candidate);
    assert_eq!(diff.added.len(), 1);
    assert_eq!(diff.removed_guards, Vec::<String>::new());
    let (verdict, reason) = combine_verdict(&diff, Some(model(ReviewVerdict::Approve)));
    assert_eq!(verdict, ReviewVerdict::Approve);
    assert!(reason.is_empty(), "the caller keeps the model summary");
}

#[test]
fn a_missing_model_verdict_is_uncertain() {
    let active = "## edge_thesis\none rule.\n";
    let candidate = "## edge_thesis\none rule.\nA genuinely new second rule about exits.\n";
    let diff = diff_playbooks(active, candidate);
    assert_eq!(combine_verdict(&diff, None).0, ReviewVerdict::Uncertain);
}

#[test]
fn parse_review_takes_a_fenced_object() {
    let raw = "```json\n{\"verdict\":\"approve\",\"summary\":\"fits\",\"fits_tape\":true,\"code_claims_match\":true,\"coins\":[\"BTCUSDT\"],\"findings\":[\"washed out\"]}\n```";
    let review = parse_review(raw).expect("fenced JSON parses");
    assert_eq!(review.verdict, "approve");
    assert!(review.fits_tape);
    assert_eq!(review.coins, vec!["BTCUSDT"]);
}

#[test]
fn parse_review_takes_surrounding_prose() {
    let raw = "Verdict follows. {\"verdict\":\"reject\",\"summary\":\"cuts a guard\",\"code_claims_match\":true} Done.";
    let review = parse_review(raw).expect("prose around the object is tolerated");
    assert_eq!(review.verdict, "reject");
    assert_eq!(review.summary, "cuts a guard");
}

#[test]
fn garbage_is_not_a_review() {
    assert!(parse_review("I cannot answer that.").is_none());
    assert!(parse_review("{\"verdict\":\"maybe\"}").is_none());
    assert!(parse_review("{\"summary\":\"no verdict field\"}").is_none());
}

#[test]
fn the_diff_lists_code_claims() {
    let active = "## edge_thesis\nStructure first.\n";
    let candidate = "## edge_thesis\nStructure first.\nThe code caps risk at 1% of equity.\n";
    let diff = diff_playbooks(active, candidate);
    assert_eq!(diff.code_claims.len(), 1);
    assert!(diff.code_claims[0].contains("caps risk at 1%"));
}

#[test]
fn a_false_code_claim_is_rejected_even_when_the_model_approves() {
    let active = "## edge_thesis\none rule.\n";
    let candidate = "## edge_thesis\none rule.\nA genuinely new second rule about exits.\n";
    let diff = diff_playbooks(active, candidate);
    let model = ModelVerdict {
        verdict: ReviewVerdict::Approve,
        fits_tape: true,
        code_claims_match: false,
    };
    let (verdict, reason) = combine_verdict(&diff, Some(model));
    assert_eq!(verdict, ReviewVerdict::Reject);
    assert!(reason.contains("code behaviour"));
}

#[test]
fn a_bad_tape_fit_is_rejected_even_when_the_model_approves() {
    let active = "## edge_thesis\none rule.\n";
    let candidate = "## edge_thesis\none rule.\nA genuinely new second rule about exits.\n";
    let diff = diff_playbooks(active, candidate);
    let model = ModelVerdict {
        verdict: ReviewVerdict::Approve,
        fits_tape: false,
        code_claims_match: true,
    };
    let (verdict, reason) = combine_verdict(&diff, Some(model));
    assert_eq!(verdict, ReviewVerdict::Reject);
    assert!(reason.contains("unfit for the current tape"));
}

#[test]
fn parse_review_requires_the_code_claim_verdict() {
    let raw = r#"{"verdict":"approve","summary":"x","fits_tape":true,"coins":[],"findings":[]}"#;
    assert!(parse_review(raw).is_none());
}

#[test]
fn the_contract_names_the_correlation_cap() {
    assert!(CODE_CONTRACT.contains("same-direction position"));
    assert!(CODE_CONTRACT.contains("0.7"));
}

fn candle(low: i64, close: i64, volume: i64, open_time: i64) -> Candle {
    Candle {
        open_time,
        open: Decimal::from(close),
        high: Decimal::from(close + 1),
        low: Decimal::from(low),
        close: Decimal::from(close),
        volume: Decimal::from(volume),
        quote_volume: Decimal::from(volume) * Decimal::from(close),
        taker_buy_quote_volume: Decimal::ZERO,
    }
}

fn tape_row_full() -> TapeRow {
    TapeRow {
        coin: "BTCUSDT".into(),
        last_completed_1h_close: 100.0,
        rsi_1h: Some(55.0),
        vs_ema_1h_pct: Some(1.2),
        slope_1h_pct: Some(0.4),
        range_1h: Some(0.6),
        vs_ema_15m_pct: Some(0.3),
        higher_lows_15m: 2,
        volume_ratio_15m: 1.4,
        volume_ratio_bars: 10,
        rsi_15m: Some(61.0),
        atr_15m_pct: Some(0.4),
        rsi_5m: Some(60.0),
        vs_ema_5m_pct: Some(0.2),
        volume_ratio_5m: 1.3,
        atr_5m_pct: Some(0.3),
        rsi_1m: Some(58.0),
        vs_ema_1m_pct: Some(0.1),
        volume_ratio_1m: 1.1,
        funding: Some(0.0001),
    }
}

/// 1h: a steadily rising 100-bar series. 15m: a flat low run followed by
/// three rises, and a last bar at twice the prior ten-bar average volume.
struct TapeMarket {
    one_hour_fails: bool,
}

#[async_trait]
impl MarketApi for TapeMarket {
    async fn candles(
        &self,
        _symbol: &str,
        interval: &str,
        _limit: usize,
    ) -> Result<Vec<Candle>, ExchangeError> {
        match interval {
            "1h" if self.one_hour_fails => Err(ExchangeError::Other("1h down".into())),
            "1h" => Ok((0..100).map(|i| candle(90 + i, 100 + i, 10, i)).collect()),
            _ => Ok((0..20)
                .map(|i| {
                    let low = if i < 17 { 100 } else { 100 + (i - 16) };
                    let volume = if i == 19 { 20 } else { 10 };
                    candle(low, 110 + i, volume, i)
                })
                .collect()),
        }
    }

    async fn instruments(&self) -> Result<Vec<Instrument>, ExchangeError> {
        Ok(Vec::new())
    }

    async fn funding(&self, _symbol: &str) -> Result<Funding, ExchangeError> {
        Ok(Funding {
            rate: Decimal::new(1, 4),
        })
    }

    async fn open_interest(&self, _symbol: &str) -> Result<Decimal, ExchangeError> {
        Ok(Decimal::ZERO)
    }

    async fn ticker(&self, _symbol: &str) -> Result<Ticker, ExchangeError> {
        Ok(Ticker {
            last: Decimal::from(100),
            mark: None,
        })
    }
}

#[tokio::test]
async fn build_tape_reads_both_timeframes_per_coin() {
    let market = TapeMarket {
        one_hour_fails: false,
    };
    let rows = build_tape(&market, &["BTCUSDT".to_string()]).await;
    assert_eq!(rows.len(), 1);
    let row = &rows[0];
    assert!(row.rsi_1h.is_some());
    assert!(row.vs_ema_1h_pct.is_some());
    assert!(row.range_1h.is_some());
    assert_eq!(row.higher_lows_15m, 3);
    assert!((row.volume_ratio_15m - 2.0).abs() < 1e-9);
    assert!(row.funding.is_some());
}

#[tokio::test]
async fn the_tape_carries_the_15m_readings_the_card_needs() {
    let market = TapeMarket {
        one_hour_fails: false,
    };
    let rows = build_tape(&market, &["BTCUSDT".to_string()]).await;
    let row = &rows[0];
    assert!(row.rsi_15m.is_some(), "15m RSI is a card reading");
    assert!(row.atr_15m_pct.is_some(), "15m ATR% prices the stop");
    assert_eq!(row.volume_ratio_bars, 10);
}

#[tokio::test]
async fn a_missing_one_hour_feed_leaves_the_row_blank() {
    let market = TapeMarket {
        one_hour_fails: true,
    };
    let rows = build_tape(&market, &["BTCUSDT".to_string()]).await;
    assert_eq!(rows.len(), 1);
    assert!(rows[0].rsi_1h.is_none());
    assert!(rows[0].vs_ema_1h_pct.is_none());
    assert!(rows[0].range_1h.is_none());
    // The 15m side still resolved, so the coin is not dropped.
    assert_eq!(rows[0].higher_lows_15m, 3);
}

struct FailingTransport;

#[async_trait]
impl ChatTransport for FailingTransport {
    async fn complete(
        &self,
        _model: &str,
        _messages: &[ChatMessage],
        _tools: &[Value],
    ) -> Result<ChatResponse, String> {
        Err("down".into())
    }
}

struct StaticTransport(Option<&'static str>);

#[async_trait]
impl ChatTransport for StaticTransport {
    async fn complete(
        &self,
        _model: &str,
        _messages: &[ChatMessage],
        _tools: &[Value],
    ) -> Result<ChatResponse, String> {
        Ok(ChatResponse {
            content: self.0.map(ToString::to_string),
            tool_calls: Vec::new(),
            usage: Usage {
                input_tokens: 10,
                output_tokens: 5,
            },
        })
    }
}

fn worker(chat: Arc<dyn ChatTransport>) -> Arc<autobees::agent::playbook_review::BrainAnalyzer> {
    Arc::new(autobees::agent::playbook_review::BrainAnalyzer {
        chat,
        model: "stub".into(),
        spend: None,
    })
}

fn request() -> ReviewRequest {
    ReviewRequest {
        version: 8,
        candidate: CANDIDATE.into(),
        active: ACTIVE.into(),
        diff: diff_playbooks(ACTIVE, CANDIDATE),
        tape: tape_table(&[tape_row_full()]),
    }
}

#[tokio::test]
async fn a_failed_completion_is_not_an_approval() {
    let service = worker(Arc::new(FailingTransport));
    assert!(service.complete("system", "user").await.is_none());
    assert!(service.analyze(&request()).await.is_none());
}

#[tokio::test]
async fn an_analyzer_reply_is_normalized_and_redacted() {
    let service = worker(Arc::new(StaticTransport(Some(
        r#"{"verdict":"APPROVE","summary":"API_KEY=secret looks fine","fits_tape":true,"code_claims_match":true,"coins":["BTCUSDT"],"findings":["ok"]}"#,
    ))));
    let review = service.analyze(&request()).await.expect("a verdict");
    assert_eq!(review.model, "stub");
    assert_eq!(review.verdict, "approve");
    assert!(review.summary.contains("API_KEY=***"));
    assert!(!review.summary.contains("secret"));
}

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use autobees::agent::evolution::ShadowWindow;
use autobees::agent::r#loop::{DecisionMaker, LoopConfig, QueenLoop};
use autobees::agent::memory::{Memory, Playbook, PlaybookReview};
use autobees::agent::playbook_review::AnalyzedReview;
use autobees::agent::spend::SpendTracker;
use autobees::agent::tools::ToolCtx;
use autobees::agent::types::{Action, EdgeClass, FloorDecision, QueenDecision, QueenIntent, Side};
use autobees::agent::validate::VenueView;
use autobees::exchange::types::{Executor, Fill, OrderReq};

struct StubAnalyzer {
    verdict: &'static str,
    summary: &'static str,
    delay: Option<Duration>,
    calls: AtomicUsize,
}

impl StubAnalyzer {
    fn new(verdict: &'static str, summary: &'static str) -> Self {
        Self {
            verdict,
            summary,
            delay: None,
            calls: AtomicUsize::new(0),
        }
    }

    fn slow(delay: Duration) -> Self {
        Self {
            verdict: "approve",
            summary: "slow",
            delay: Some(delay),
            calls: AtomicUsize::new(0),
        }
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl PlaybookAnalyzer for StubAnalyzer {
    async fn analyze(&self, _request: &ReviewRequest) -> Option<AnalyzedReview> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if let Some(delay) = self.delay {
            tokio::time::sleep(delay).await;
        }
        Some(AnalyzedReview {
            model: "stub".into(),
            verdict: self.verdict.into(),
            summary: self.summary.into(),
            fits_tape: true,
            code_claims_match: true,
            coins: vec!["BTCUSDT".into()],
            findings: vec!["numbers were read".into()],
        })
    }
}

struct HoldMaker;

#[async_trait]
impl DecisionMaker for HoldMaker {
    async fn decide(&self, _ctx: &ToolCtx<'_>) -> QueenDecision {
        QueenDecision::hold("hold")
    }
}

struct ShadowMaker;

fn intent(action: Action, size: Option<i64>) -> QueenIntent {
    QueenIntent {
        action,
        coin: Some("BTCUSDT".into()),
        side: Some(Side::Long),
        size_usd: size.map(Decimal::from),
        leverage: Some(1.0),
        stop_px: None,
        take_profit_px: None,
        edge_class: EdgeClass::Trend,
        thesis: "structure".into(),
        invalidation: "structure breaks".into(),
        confidence: 0.6,
        evidence: Vec::new(),
        floor_decision: FloorDecision::Admit,
        floor_reason: String::new(),
        stop_distance_pct: None,
        target_multiple: None,
    }
}

#[async_trait]
impl DecisionMaker for ShadowMaker {
    async fn decide(&self, _ctx: &ToolCtx<'_>) -> QueenDecision {
        QueenDecision::hold("live")
    }

    async fn decide_under(&self, _ctx: &ToolCtx<'_>, _playbook: &str) -> QueenDecision {
        QueenDecision {
            reviewed: Vec::new(),
            actions: vec![intent(Action::Close, None)],
            rationale: "candidate".into(),
        }
    }
}

struct NoopExec;

#[async_trait]
impl Executor for NoopExec {
    async fn place(&self, req: OrderReq) -> Result<Fill, ExchangeError> {
        Ok(Fill {
            symbol: req.symbol,
            side: req.side,
            qty: req.qty,
            price: Decimal::from(100),
            fee: Decimal::ZERO,
            leverage: req.leverage,
        })
    }
}

struct StubVenue;

impl VenueView for StubVenue {
    fn symbol_exists(&self, _symbol: &str) -> bool {
        true
    }

    fn min_notional(&self, _symbol: &str) -> Decimal {
        Decimal::from(5)
    }

    fn bracket_max_leverage(&self, _symbol: &str, _notional: Decimal) -> f64 {
        20.0
    }

    fn lot_size(&self, _symbol: &str) -> Decimal {
        Decimal::new(1, 3)
    }

    fn tick_size(&self, _symbol: &str) -> Decimal {
        Decimal::new(1, 2)
    }

    fn position_qty(&self, _symbol: &str) -> Decimal {
        Decimal::ZERO
    }

    fn position_mark(&self, _symbol: &str) -> Decimal {
        Decimal::from(120)
    }

    fn position_side(&self, _symbol: &str) -> Option<Side> {
        None
    }
}

fn seeded_memory() -> Arc<Memory> {
    let memory = Arc::new(Memory::in_memory().unwrap());
    memory
        .save_playbook_version(&Playbook {
            version: 7,
            body: ACTIVE.into(),
            reason: "owner seed".into(),
            created: 0,
            active: true,
        })
        .unwrap();
    memory
        .save_playbook_version(&Playbook {
            version: 8,
            body: CANDIDATE.into(),
            reason: "queen proposal at cadence".into(),
            created: 1_760_000_000,
            active: false,
        })
        .unwrap();
    memory
}

fn loop_with(memory: Arc<Memory>, maker: Box<dyn DecisionMaker>) -> QueenLoop {
    QueenLoop::new(
        memory,
        Arc::new(NoopExec),
        maker,
        LoopConfig {
            agent_enabled: true,
            max_positions: 10,
            ..LoopConfig::default()
        },
    )
}

#[tokio::test]
async fn a_proposal_gets_one_review_and_one_event() {
    let memory = seeded_memory();
    let queen = loop_with(memory.clone(), Box::new(HoldMaker))
        .with_reviewer(Arc::new(StubAnalyzer::new("approve", "looks fine")));
    let mut events = queen.bus.subscribe();

    let reviewed = queen.review_pending_playbook().await;
    assert_eq!(reviewed, Some(8));

    let pending = memory.pending_playbook_review().unwrap().expect("a review");
    // The deterministic pass outranks the stub's approval.
    assert_eq!(pending.row.verdict, "reject");
    assert!(pending.row.summary.contains("removes code-enforced guard"));
    assert_eq!(pending.row.status, "pending");

    let mut saw_event = false;
    while let Ok(event) = events.try_recv() {
        if event.kind == "playbook_review" {
            saw_event = true;
        }
    }
    assert!(saw_event, "the board must hear about the review");
}

#[tokio::test]
async fn a_review_names_the_guard_v8_removed() {
    let memory = seeded_memory();
    let queen = loop_with(memory.clone(), Box::new(HoldMaker))
        .with_reviewer(Arc::new(StubAnalyzer::new("approve", "looks fine")));
    queen.review_pending_playbook().await;

    let pending = memory.pending_playbook_review().unwrap().unwrap();
    assert!(pending.row.summary.contains("state the code's count"));
    let view = queen.snapshot.read().await.pending_playbook.clone();
    let view = view.expect("the card has a review");
    assert_eq!(view.version, 8);
    assert_eq!(view.reason, "queen proposal at cadence");
    assert_eq!(view.removed_guards.len(), 4);
}

#[tokio::test]
async fn a_missing_analyzer_writes_nothing_and_does_not_retry() {
    let memory = seeded_memory();
    let queen = loop_with(memory.clone(), Box::new(HoldMaker));
    assert_eq!(queen.review_pending_playbook().await, None);
    assert!(memory.playbook_review(8).unwrap().is_none());
    assert!(memory.unreviewed_playbook().unwrap().is_some());
}

#[tokio::test]
async fn a_capped_out_review_makes_no_model_call() {
    let memory = seeded_memory();
    let spend = Arc::new(SpendTracker::new(Decimal::ZERO, Decimal::ONE, Decimal::ONE));
    let analyzer = Arc::new(StubAnalyzer::new("approve", "should not run"));
    let queen = loop_with(memory.clone(), Box::new(HoldMaker))
        .with_spend(spend)
        .with_reviewer(analyzer.clone());

    assert_eq!(queen.review_pending_playbook().await, Some(8));
    assert_eq!(analyzer.calls(), 0, "a capped day makes no model call");
    let row = memory.playbook_review(8).unwrap().unwrap();
    assert_eq!(row.verdict, "reject", "the removed guard still outranks");
    assert!(row.summary.contains("removes code-enforced guard"));
}

fn clean_candidate() -> String {
    format!("{ACTIVE}\nA brand new sentence about scaling out into strength.\n")
}

#[tokio::test]
async fn a_review_that_never_answers_is_uncertain_within_the_deadline() {
    let memory = seeded_memory();
    // Remove the deterministic guard so the model's timeout is visible.
    memory
        .save_playbook_version(&Playbook {
            version: 9,
            body: clean_candidate(),
            reason: "queen proposal at cadence".into(),
            created: 0,
            active: false,
        })
        .unwrap();
    memory.set_playbook_review_status(8, "superseded").unwrap();

    let analyzer = Arc::new(StubAnalyzer::slow(Duration::from_secs(5)));
    let queen = QueenLoop::new(
        memory.clone(),
        Arc::new(NoopExec),
        Box::new(HoldMaker),
        LoopConfig {
            agent_enabled: true,
            max_positions: 10,
            playbook_review_deadline_ms: 40,
            ..LoopConfig::default()
        },
    )
    .with_reviewer(analyzer);

    let started = Instant::now();
    assert_eq!(queen.review_pending_playbook().await, Some(9));
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "the deadline must cut the call, not wait for it"
    );
    let row = memory.playbook_review(9).unwrap().unwrap();
    assert_eq!(row.verdict, "uncertain");
    assert_eq!(row.summary, "analysis timed out");
}

#[tokio::test]
async fn two_quick_proposals_leave_only_the_newest_pending() {
    let memory = seeded_memory();
    let queen = loop_with(memory.clone(), Box::new(HoldMaker))
        .with_reviewer(Arc::new(StubAnalyzer::new("uncertain", "first")));
    queen.review_pending_playbook().await;

    memory
        .save_playbook_version(&Playbook {
            version: 9,
            body: "## edge_thesis\nA genuinely new rule about exits.\n## risk_model\nx\n## selection\nx\n## invalidation\nx\n## tool_preferences\nx\n".into(),
            reason: "queen proposal at cadence".into(),
            created: 0,
            active: false,
        })
        .unwrap();
    assert_eq!(queen.review_pending_playbook().await, Some(9));

    assert_eq!(
        memory.playbook_review(8).unwrap().unwrap().status,
        "superseded"
    );
    assert_eq!(
        memory.playbook_review(9).unwrap().unwrap().status,
        "pending"
    );
    assert_eq!(
        memory
            .pending_playbook_review()
            .unwrap()
            .unwrap()
            .row
            .version,
        9
    );
}

#[tokio::test]
async fn a_rejected_version_is_not_promoted_by_the_shadow() {
    let memory = seeded_memory();
    memory
        .save_playbook_review(&PlaybookReview {
            version: 8,
            ts: 1,
            model: "stub".into(),
            verdict: "reject".into(),
            summary: "cuts a guard".into(),
            diff: "{}".into(),
            findings: "[]".into(),
            tape_ts: 0,
            status: "rejected".into(),
        })
        .unwrap();

    // One open already in the window at 100. This cycle records the close at
    // 120, fills the window, and would promote a profitable candidate.
    let mut window = ShadowWindow::new(8, CANDIDATE.to_string(), 1).with_fee_bps(Decimal::ZERO);
    window.cand.push(intent(Action::Open, Some(100)));
    window
        .cand_marks
        .push(HashMap::from([("BTCUSDT".to_string(), Decimal::from(100))]));
    memory.save_shadow(Some(&window)).unwrap();

    let queen = loop_with(memory.clone(), Box::new(ShadowMaker));
    queen
        .marks
        .write()
        .await
        .insert("BTCUSDT".into(), Decimal::from(120));
    queen.cycle(&StubVenue, Decimal::from(10_000)).await;

    assert_eq!(memory.current_playbook().unwrap().version, 7);
    assert!(memory.playbook_audit().unwrap().is_empty());
    let journal = memory.recent_journal(20, None).unwrap();
    assert!(
        journal
            .iter()
            .any(|entry| entry.text.contains("shadow skip v8")),
        "the refusal must be on the record"
    );
}

#[tokio::test]
async fn a_review_redacts_key_like_strings() {
    let memory = seeded_memory();
    memory
        .save_playbook_version(&Playbook {
            version: 9,
            body: clean_candidate(),
            reason: "queen proposal at cadence".into(),
            created: 0,
            active: false,
        })
        .unwrap();
    let queen = loop_with(memory.clone(), Box::new(HoldMaker)).with_reviewer(Arc::new(
        StubAnalyzer::new("uncertain", "API_KEY=super-secret and nothing else"),
    ));
    assert_eq!(queen.review_pending_playbook().await, Some(9));
    let row = memory.playbook_review(9).unwrap().unwrap();
    assert!(row.summary.contains("API_KEY=***"));
    assert!(!row.summary.contains("super-secret"));
}

/// A hold decision that writes a playbook proposal during the model turn, the
/// way the `playbook_write` tool does. The review must happen in that same
/// cycle even though there is no `execute_actions` to run after.
struct ProposingHoldMaker {
    memory: Arc<Memory>,
}

#[async_trait]
impl DecisionMaker for ProposingHoldMaker {
    async fn decide(&self, _ctx: &ToolCtx<'_>) -> QueenDecision {
        if self.memory.playbook_versions().unwrap().len() == 1 {
            self.memory
                .save_playbook_version(&Playbook {
                    version: 8,
                    body: CANDIDATE.into(),
                    reason: "queen proposal at cadence".into(),
                    created: 0,
                    active: false,
                })
                .unwrap();
        }
        QueenDecision::hold("no edge")
    }
}

#[tokio::test]
async fn a_proposal_written_on_a_hold_cycle_is_reviewed_in_that_cycle() {
    let memory = Arc::new(Memory::in_memory().unwrap());
    memory
        .save_playbook_version(&Playbook {
            version: 7,
            body: ACTIVE.into(),
            reason: "owner seed".into(),
            created: 0,
            active: true,
        })
        .unwrap();
    let queen = loop_with(
        memory.clone(),
        Box::new(ProposingHoldMaker {
            memory: memory.clone(),
        }),
    )
    .with_reviewer(Arc::new(StubAnalyzer::new("approve", "looks fine")));

    queen.cycle(&StubVenue, Decimal::from(10_000)).await;

    let row = memory
        .playbook_review(8)
        .unwrap()
        .expect("the hold branch reviews its own proposal");
    assert_eq!(row.status, "pending");
    assert_eq!(row.verdict, "reject");
}

/// A 15m series whose last bar is still forming. Its close, low and volume
/// are wild on purpose: reading them as evidence is the bug.
struct InProgressTapeMarket;

#[async_trait]
impl MarketApi for InProgressTapeMarket {
    async fn candles(
        &self,
        _symbol: &str,
        interval: &str,
        _limit: usize,
    ) -> Result<Vec<Candle>, ExchangeError> {
        if interval == "1h" {
            return Err(ExchangeError::Other("1h down".into()));
        }
        let now = chrono::Utc::now().timestamp_millis();
        let step = autobees::market::candles::FIFTEEN_MIN_MS;
        Ok(vec![
            candle(100, 110, 10, now - 2 * step),
            candle(110, 120, 10, now - step),
            // Still forming: a 999 close on 1000x the usual volume.
            candle(1000, 999, 1000, now),
        ])
    }

    async fn instruments(&self) -> Result<Vec<Instrument>, ExchangeError> {
        Ok(Vec::new())
    }

    async fn funding(&self, _symbol: &str) -> Result<Funding, ExchangeError> {
        Ok(Funding {
            rate: Decimal::ZERO,
        })
    }

    async fn open_interest(&self, _symbol: &str) -> Result<Decimal, ExchangeError> {
        Ok(Decimal::ZERO)
    }

    async fn ticker(&self, _symbol: &str) -> Result<Ticker, ExchangeError> {
        Ok(Ticker {
            last: Decimal::from(100),
            mark: None,
        })
    }
}

#[tokio::test]
async fn the_review_tape_uses_completed_bars() {
    let market = InProgressTapeMarket;
    let rows = build_tape(&market, &["BTCUSDT".to_string()]).await;
    assert_eq!(rows.len(), 1);
    let row = &rows[0];
    // The 1h feed failed, so `last_completed_1h_close` is the last COMPLETED 15m close.
    assert!((row.last_completed_1h_close - 120.0).abs() < 1e-9, "last = {}", row.last_completed_1h_close);
    assert_eq!(row.higher_lows_15m, 1);
    assert!((row.volume_ratio_15m - 1.0).abs() < 1e-9);
}
