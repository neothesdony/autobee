use std::collections::{HashMap, HashSet};

use async_trait::async_trait;
use typesafe_sdk::{Client, Question};

use crate::agent::labels::{
    ChoiceOption, DIRECTION_2WAY_INSTRUCTIONS, DIRECTION_2WAY_OPTIONS_FORWARD,
    DIRECTION_2WAY_OPTIONS_REVERSED, DIRECTION_QUESTION_ID, GATE_QUESTION_ID, NEWS_MAX_OPTIONS,
    RECOMMENDATION_INSTRUCTIONS, RECOMMENDATION_OPTIONS, RecommendationLabel,
};
use crate::agent::perception_state::PerceptionState;
use crate::agent::recommend::Recommendation;
use crate::exchange::types::Side;
use crate::market::rss_news::Headline;

/// How far a side must lead the other before it counts as a direction.
///
/// The judge is deterministic per (state, option order) — replaying one state
/// twice returns byte-identical probabilities — so repetition cannot average
/// noise away. What moves the answer is the presentation: the same state in
/// the other option order can name the other side. A side is accepted only
/// when both orders name it and it leads by this much.
const DIRECTION_MARGIN: f64 = 0.10;

/// One calibrated yes/no judgment.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoulOutcome {
    /// P(yes), 0..1.
    pub p: f64,
}

/// One calibrated position on a described scale. `probabilities` is in
/// wire order (level 0 first), exactly as the levels were sent.
#[derive(Debug, Clone, Default)]
pub struct ScoreOutcome {
    pub probabilities: Vec<f64>,
}

/// One calibrated single-label judgment.
#[derive(Debug, Clone, Default)]
pub struct ChoiceOutcome {
    /// Winning label.
    pub label: String,
    /// Probability assigned to the winning label, 0..1.
    pub confidence: f64,
    /// Probability for every label.
    pub probabilities: HashMap<String, f64>,
}

/// One question in a batch. Owned strings keep the value usable outside a
/// borrow of the state, and criteria are optional: without them the wire
/// carries instructions only, which is what the single `noul` path sends.
#[derive(Debug, Clone, Default)]
pub struct NoulAsk {
    pub name: String,
    pub instructions: String,
    pub yes: Option<String>,
    pub no: Option<String>,
}

impl NoulAsk {
    pub fn noul(name: impl Into<String>, instructions: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            instructions: instructions.into(),
            yes: None,
            no: None,
        }
    }

    #[must_use]
    pub fn with_criteria(mut self, yes: impl Into<String>, no: impl Into<String>) -> Self {
        self.yes = Some(yes.into());
        self.no = Some(no.into());
        self
    }
}

/// A single-shot typed judgment (Jev over `POST /v1/systemone`).
#[async_trait]
pub trait Judge: Send + Sync {
    async fn noul(&self, state: &str, instructions: &str) -> Result<NoulOutcome, String>;
    async fn choice(
        &self,
        state: &str,
        instructions: &str,
        options: &[ChoiceOption<'_>],
    ) -> Result<ChoiceOutcome, String>;

    /// [`Judge::choice`] asked under a named question id.
    ///
    /// Laya keys its fitted heads and its per-question calibration by id, so
    /// the id the runtime sends has to be the id the fit used: the same state
    /// asked as `q` comes back from the raw engine, while asked as the fitted
    /// id it comes from the head and through the calibration. Judges that do
    /// not key on the id keep the default and ignore `name`.
    async fn choice_named(
        &self,
        _name: &str,
        state: &str,
        instructions: &str,
        options: &[ChoiceOption<'_>],
    ) -> Result<ChoiceOutcome, String> {
        self.choice(state, instructions, options).await
    }
    async fn score(
        &self,
        state: &str,
        instructions: &str,
        levels: &[&str],
    ) -> Result<ScoreOutcome, String>;

    /// Answer several nouls over one state. The default asks them one at a
    /// time, so a scripted judge stays usable; `HttpJudge` batches them into
    /// a single request.
    async fn nouls(&self, state: &str, asks: &[NoulAsk]) -> Result<HashMap<String, f64>, String> {
        let mut answers = HashMap::with_capacity(asks.len());
        for ask in asks {
            answers.insert(
                ask.name.clone(),
                self.noul(state, &ask.instructions).await?.p,
            );
        }
        Ok(answers)
    }
}

/// What the judge made of one coin's headlines.
#[derive(Debug, Clone, Default)]
pub struct NewsJudgement {
    /// The candidate headlines the judge ranked as being about the coin.
    pub relevant: Vec<String>,
    /// The DIRECTION of the news for this coin, -1..1 (EV vote plus the
    /// abstain band at 0), signed the same way in all producing paths.
    ///
    /// This is a direction, not a relevance: the quorum signs it, so a
    /// positive score is a bullish vote and a negative one a bearish
    /// vote. A probability that the feed merely MENTIONS the coin would
    /// make every mentioned coin vote bullish, and bearish news would
    /// score the same as bullish news.
    pub sentiment: f64,
}

/// A headline is relevant when its ranking probability beats the uniform
/// share of the option set.
///
/// The ranking is a Choice distribution over the candidates, so its
/// probabilities always sum to 1 and some candidate ranks first even when
/// none of them is about the coin. An ABSOLUTE cutoff cannot separate "this
/// headline is about BTC" from "this headline is the closest of a bad set":
/// the mass spreads over every option, so the cutoff rejects every headline
/// once a coin has more than a couple of stories — exactly the most-covered
/// coins, whose flow the quorum needs most.
///
/// The uniform share scales with the option count, so the test means the same
/// thing for two candidates and for twelve: the judge put more mass on this
/// headline than an even split would. An even split is neutral (no headline
/// stands out); a single candidate is relevant by construction, because there
/// is nothing to rank it against and the caller already filtered candidates
/// to the coin.
fn relevant_titles(
    titles: &[String],
    labels: &[String],
    probabilities: &HashMap<String, f64>,
) -> Vec<String> {
    if titles.len() <= 1 {
        return titles.to_vec();
    }
    #[allow(clippy::cast_precision_loss)]
    let uniform = 1.0 / titles.len() as f64;
    titles
        .iter()
        .zip(labels)
        .filter(|(_, label)| probabilities.get(*label).is_some_and(|p| *p > uniform))
        .map(|(title, _)| title.clone())
        .collect()
}

/// The signed value of each news direction level, in wire order.
pub const DIRECTION_VALUES: [f64; 5] = [-1.0, -0.5, 0.0, 0.5, 1.0];

/// |EV| at or above this reads as a direction; below it abstains.
pub const NEWS_DIRECTION_ABSTAIN: f64 = 0.25;

/// Expected value of the news direction distribution.
pub fn direction_ev(probabilities: &[f64]) -> f64 {
    if probabilities.len() != DIRECTION_VALUES.len() {
        return 0.0;
    }
    probabilities
        .iter()
        .zip(DIRECTION_VALUES.iter())
        .map(|(p, v)| p * v)
        .sum()
}

/// The direction the news points, or 0.0 when the expected value is within
/// the abstain band.
pub fn news_direction(probabilities: &[f64]) -> f64 {
    let ev = direction_ev(probabilities);
    if ev.abs() >= NEWS_DIRECTION_ABSTAIN {
        if ev > 0.0 { 1.0 } else { -1.0 }
    } else {
        0.0
    }
}

/// Which of `candidates` are about `coin`, and what direction they point.
///
/// Two questions in two requests. The first RANKS the candidates by how
/// well each is about the coin; the code keeps those that stand out from an
/// even split over the candidates. The second reads the DIRECTION of the
/// selected headlines, because the direction is a different question and the
/// state it reads does not exist until the first has answered.
///
/// `None` means NO JUDGMENT: the judge failed, or there was nothing to
/// read. The caller must fall back to the deterministic reading.
pub async fn judge_news(
    judge: &dyn Judge,
    coin: &str,
    candidates: &[Headline],
) -> Option<NewsJudgement> {
    if candidates.is_empty() {
        return None;
    }
    // One option per distinct headline, newest first. The label is the
    // POSITION, not the title: the same story arrives from several feeds, and
    // an option map keyed by title would merge the copies into one option
    // while the title filter kept both. Past a dozen options the checkpoint's
    // distribution degrades and a threshold fitted at one option count stops
    // transferring.
    let mut seen = HashSet::new();
    let titles: Vec<String> = candidates
        .iter()
        .map(|h| h.title.clone())
        .filter(|title| seen.insert(title.clone()))
        .take(NEWS_MAX_OPTIONS)
        .collect();
    let state = titles.join("\n");
    let labels: Vec<String> = (1..=titles.len())
        .map(|index| format!("h{index}"))
        .collect();
    let options: Vec<ChoiceOption<'_>> = labels
        .iter()
        .zip(&titles)
        .map(|(label, title)| ChoiceOption {
            label,
            description: title,
        })
        .collect();

    // The ranking: which headlines contain info that could materially impact
    // this coin's price over the next 60 min? Generic mentions excluded.
    let ranking = judge
        .choice(
            &state,
            &format!(
                "Which headlines contain information that could materially impact {coin}'s \
                 price over the next 60 minutes? Ignore generic mentions."
            ),
            &options,
        )
        .await
        .ok()?;
    tracing::debug!(
        target: crate::agent::brain::BRAIN_LOG_TARGET,
        coin,
        candidates = candidates.len(),
        label = %ranking.label,
        confidence = ranking.confidence,
        probabilities = ?ranking.probabilities,
        "news relevance ranking"
    );

    let relevant = relevant_titles(&titles, &labels, &ranking.probabilities);
    if relevant.is_empty() && candidates.len() > 1 {
        // A coin with headlines but no discriminating option means the flow
        // channel has abstained. Log it: a silent abstention on every cycle is
        // how the 2026-12-14 deadlock stayed invisible.
        tracing::warn!(
            coin,
            candidates = candidates.len(),
            "news relevance selected nothing; flow reads neutral"
        );
    }

    // The feed says nothing about this coin: that is a real reading of
    // neutral, and it is a reading the code can act on.
    if relevant.is_empty() {
        return Some(NewsJudgement {
            relevant,
            sentiment: 0.0,
        });
    }

    // The direction, over the headlines the ranking selected.
    let selected = relevant.join("\n");
    let outcome = judge
        .score(
            &selected,
            &format!(
                "These headlines are confirmed relevant to {coin}. \
                 Over the next 60 minutes, what is the expected price impact? \
                 Answer on the 5-level scale below."
            ),
            &crate::agent::questions::NEWS_DIRECTION_LEVELS,
        )
        .await
        .ok()?;
    let sentiment = news_direction(&outcome.probabilities);
    tracing::debug!(
        target: crate::agent::brain::BRAIN_LOG_TARGET,
        coin,
        relevant = ?relevant,
        probabilities = ?outcome.probabilities,
        sentiment,
        "news direction"
    );
    Some(NewsJudgement {
        relevant,
        sentiment,
    })
}

/// Ask Laya for one coin's side.
///
/// `None` means NO JUDGEMENT: the judge failed, the coin was not sensed, or
/// the answer is not one of `LONG`/`SHORT`/`HOLD`. That is a different thing
/// from a `HOLD`, and the caller must be able to tell them apart.
///
/// Laya is local, so one call per sensed coin is cheap enough that the whole
/// board gets a recommendation; `gate` is the threshold the caller will read
/// the result against, logged here so a reading can be audited with the gate
/// it was judged by.
pub async fn perceive_coin(
    judge: &dyn Judge,
    state: &PerceptionState,
    gate: f64,
) -> Option<Recommendation> {
    let coin = state.tape.first()?.coin.clone();
    tracing::debug!(
        target: crate::agent::brain::BRAIN_LOG_TARGET,
        gate,
        coin = %coin,
        "perception request"
    );
    perceive_coin_averaged(judge, &coin, &state.to_json()).await
}

/// The direction reading for one coin, asked in both option orders.
///
/// The guide is explicit that option order moves the answer on every published
/// checkpoint, and replaying a state here showed it can move it all the way to
/// the other side. The judge is deterministic, so asking the same order again
/// returns the same answer: the second call is a second *encoding*, not a
/// second sample.
///
/// A side therefore survives only when both orders name it (see
/// [`recommendation_from_pair`]); anything else is `HOLD`. Both calls must
/// answer: one encoding alone is exactly the presentation effect this is meant
/// to remove, so a failed pair is no judgement.
pub async fn perceive_coin_averaged(
    judge: &dyn Judge,
    coin: &str,
    snapshot: &str,
) -> Option<Recommendation> {
    let reversed = [
        RECOMMENDATION_OPTIONS[2],
        RECOMMENDATION_OPTIONS[1],
        RECOMMENDATION_OPTIONS[0],
    ];
    let first = judge
        .choice_named(
            GATE_QUESTION_ID,
            snapshot,
            RECOMMENDATION_INSTRUCTIONS,
            &RECOMMENDATION_OPTIONS,
        )
        .await
        .ok()?;
    let second = judge
        .choice_named(
            GATE_QUESTION_ID,
            snapshot,
            RECOMMENDATION_INSTRUCTIONS,
            &reversed,
        )
        .await
        .ok()?;
    recommendation_from_pair(coin, &first, &second)
}

/// V2 perception gate: 2-way direction question with order-check.
///
/// Asks UP/DOWN in forward order, then DOWN/UP in reversed order.
/// A direction survives only when BOTH orders agree on the same side
/// AND the probability meets the threshold in BOTH orders.
///
/// Thresholds (enforced in code, not by the model):
/// - LONG: P(UP) ≥ 0.60 in BOTH orders
/// - SHORT: P(UP) ≤ 0.40 in BOTH orders (i.e., P(DOWN) ≥ 0.60)
/// - Disagreement or thin margin = HOLD (no judgment)
pub async fn perceive_coin_v2(
    judge: &dyn Judge,
    coin: &str,
    snapshot: &str,
) -> Option<Recommendation> {
    let first = judge
        .choice_named(
            DIRECTION_QUESTION_ID,
            snapshot,
            DIRECTION_2WAY_INSTRUCTIONS,
            &DIRECTION_2WAY_OPTIONS_FORWARD,
        )
        .await
        .ok()?;
    let second = judge
        .choice_named(
            DIRECTION_QUESTION_ID,
            snapshot,
            DIRECTION_2WAY_INSTRUCTIONS,
            &DIRECTION_2WAY_OPTIONS_REVERSED,
        )
        .await
        .ok()?;
    Some(recommendation_from_pair_v2(coin, &first, &second))
}

/// Merge two 2-way direction answers into a recommendation.
///
/// Both orders must name the same side (UP in forward = UP in reversed when
/// accounting for the swap) AND the probability must meet the threshold.
fn recommendation_from_pair_v2(
    coin: &str,
    forward: &ChoiceOutcome,
    reversed: &ChoiceOutcome,
) -> Recommendation {
    // Both answers must be UP or DOWN (no HOLD option in V2)
    let fwd_up = forward.probabilities.get("UP").copied().unwrap_or(0.0);
    let fwd_down = forward.probabilities.get("DOWN").copied().unwrap_or(0.0);
    let rev_up = reversed.probabilities.get("UP").copied().unwrap_or(0.0);
    let rev_down = reversed.probabilities.get("DOWN").copied().unwrap_or(0.0);

    // In reversed order, UP is at index 1, so we compare forward.UP with reversed.UP
    // Forward: [UP, DOWN], Reversed: [DOWN, UP]
    // Both naming UP means fwd_up > fwd_down AND rev_up > rev_down
    // Both naming DOWN means fwd_down > fwd_up AND rev_down > rev_up
    let both_up = fwd_up > fwd_down && rev_up > rev_down;
    let both_down = fwd_down > fwd_up && rev_down > rev_up;

    let label = if both_up {
        "LONG"
    } else if both_down {
        "SHORT"
    } else {
        // Disagreement or no clear preference = HOLD (no judgment)
        return Recommendation {
            coin: coin.to_string(),
            side: None,
            conviction: 0.5,
            label: "HOLD".to_string(),
            answer_confidence: 0.5,
            confidence: f64::midpoint(forward.confidence, reversed.confidence),
            flags: vec![
                "hold".to_string(),
                format!("fwd_up={:.3}", fwd_up),
                format!("rev_up={:.3}", rev_up),
                format!("p_up_min={:.3}", fwd_up.min(rev_up)),
            ],
        };
    };

    // Check threshold in BOTH orders
    let fwd_p_up = fwd_up;
    let rev_p_up = rev_up;
    let p_up_min = fwd_p_up.min(rev_p_up);

    let (side, conviction) = if label == "LONG" && p_up_min >= 0.60 {
        (Some(Side::Long), p_up_min)
    } else if label == "SHORT" && p_up_min <= 0.40 {
        (Some(Side::Short), 1.0 - p_up_min)
    } else {
        // Doesn't meet threshold = HOLD
        return Recommendation {
            coin: coin.to_string(),
            side: None,
            conviction: 0.5,
            label: "HOLD".to_string(),
            answer_confidence: 0.5,
            confidence: f64::midpoint(forward.confidence, reversed.confidence),
            flags: vec![
                "hold".to_string(),
                format!("fwd_up={:.3}", fwd_up),
                format!("rev_up={:.3}", rev_up),
                format!("p_up_min={:.3}", p_up_min),
            ],
        };
    };

    Recommendation {
        coin: coin.to_string(),
        side,
        conviction,
        label: label.to_string(),
        answer_confidence: conviction,
        confidence: f64::midpoint(forward.confidence, reversed.confidence),
        flags: vec![
            label.to_ascii_lowercase(),
            format!("fwd_up={:.3}", fwd_up),
            format!("rev_up={:.3}", rev_up),
            format!("p_up_min={:.3}", p_up_min),
        ],
    }
}

/// [`perceive_coin`] with the snapshot and the option order under the
/// caller's control.
///
/// Laya's docs are explicit that option labels pull the answer, so the order
/// the options are offered in is a second encoding of the same question. The
/// cycle's fast path confirms a board of `HOLD`s by asking once in each order,
/// over a permuted state.
pub async fn perceive_coin_with(
    judge: &dyn Judge,
    coin: &str,
    snapshot: &str,
    options: &[ChoiceOption<'_>],
) -> Option<Recommendation> {
    tracing::debug!(
        target: crate::agent::brain::BRAIN_LOG_TARGET,
        coin,
        options = ?options,
        state = %crate::redact::redact(snapshot),
        instructions = RECOMMENDATION_INSTRUCTIONS,
        "perception request"
    );
    match judge
        .choice_named(
            GATE_QUESTION_ID,
            snapshot,
            RECOMMENDATION_INSTRUCTIONS,
            options,
        )
        .await
    {
        Ok(choice) => {
            let reading = recommendation_from_choice(coin, &choice);
            tracing::debug!(
                target: crate::agent::brain::BRAIN_LOG_TARGET,
                coin,
                label = %choice.label,
                confidence = choice.confidence,
                probabilities = ?choice.probabilities,
                reading = reading.as_ref().map(|r| r.label.as_str()),
                "perception result"
            );
            reading
        }
        Err(err) => {
            tracing::debug!(
                target: crate::agent::brain::BRAIN_LOG_TARGET,
                coin,
                error = %err,
                "perception failed; the coin gets no recommendation"
            );
            None
        }
    }
}

/// Reduce a pair of option-order encodings to one recommendation.
///
/// The two answers are two encodings of the same question. The judge is
/// deterministic — the same state in the same order always returns the same
/// probabilities — so averaging cannot remove run-to-run noise; there is none.
/// What it can remove is the presentation effect, and only when the two
/// presentations agree.
///
/// So a side is read only when **both orders name the same side** and that
/// side leads the other by [`DIRECTION_MARGIN`]. Anything else is `HOLD`: a
/// side in one order and the other side (or `HOLD`) in the other is an answer
/// that moved with the wording, which is not a reading of price. The
/// probabilities are still averaged for the `conviction` number the gate and
/// the archive read, but the label is never chosen from that average alone.
fn recommendation_from_pair(
    coin: &str,
    first: &ChoiceOutcome,
    second: &ChoiceOutcome,
) -> Option<Recommendation> {
    // Both answers must name labels this question offered.
    let forward = RecommendationLabel::from_choice_label(&first.label)?;
    let reverse = RecommendationLabel::from_choice_label(&second.label)?;
    let mut means: HashMap<&str, f64> = HashMap::new();
    for option in &RECOMMENDATION_OPTIONS {
        let a = first
            .probabilities
            .get(option.label)
            .copied()
            .unwrap_or(0.0);
        let b = second
            .probabilities
            .get(option.label)
            .copied()
            .unwrap_or(0.0);
        means.insert(option.label, f64::midpoint(a, b));
    }
    let long = means.get("LONG").copied().unwrap_or(0.0);
    let short = means.get("SHORT").copied().unwrap_or(0.0);
    let hold = means.get("HOLD").copied().unwrap_or(0.0);
    let label = match (forward, reverse) {
        (RecommendationLabel::Long, RecommendationLabel::Long)
            if long > hold && long - short >= DIRECTION_MARGIN =>
        {
            RecommendationLabel::Long
        }
        (RecommendationLabel::Short, RecommendationLabel::Short)
            if short > hold && short - long >= DIRECTION_MARGIN =>
        {
            RecommendationLabel::Short
        }
        // Both orders named a side but the averaged margin is thin, or they
        // named different sides, or only one named a side. A split is not a
        // direction, and neither is an answer the wording moved.
        _ => RecommendationLabel::Hold,
    };
    let conviction = means.get(label.as_str()).copied().unwrap_or(0.0);
    Some(Recommendation {
        coin: coin.to_string(),
        side: match label {
            RecommendationLabel::Long => Some(Side::Long),
            RecommendationLabel::Short => Some(Side::Short),
            RecommendationLabel::Hold => None,
        },
        conviction,
        label: label.as_str().to_string(),
        answer_confidence: conviction,
        confidence: f64::midpoint(first.confidence, second.confidence),
        flags: vec![label.as_str().to_ascii_lowercase()],
    })
}

/// Reduce one `choice` answer to a recommendation, or to NO JUDGEMENT.
fn recommendation_from_choice(coin: &str, choice: &ChoiceOutcome) -> Option<Recommendation> {
    // A label the question never offered is not a reading. Reading it as
    // anything — a `HOLD` above all — would be a judgement the engine never
    // asked for.
    let label = RecommendationLabel::from_choice_label(&choice.label)?;
    // The probability of the answer actually given. A missing entry is 0.0, so
    // a response that omits the winner cannot be read as a confident one.
    let answer_confidence = choice
        .probabilities
        .get(label.as_str())
        .copied()
        .unwrap_or(0.0);
    Some(Recommendation {
        coin: coin.to_string(),
        side: match label {
            RecommendationLabel::Long => Some(Side::Long),
            RecommendationLabel::Short => Some(Side::Short),
            RecommendationLabel::Hold => None,
        },
        conviction: answer_confidence,
        label: label.as_str().to_string(),
        answer_confidence,
        confidence: choice.confidence,
        flags: vec![label.as_str().to_ascii_lowercase()],
    })
}

/// TypeSafe client over the community `typesafe-sdk` crate. It speaks the same
/// `POST /v1/systemone` wire contract as the raw reqwest path it replaced, but
/// with typed questions/answers and built-in retry, backoff and redaction.
pub struct HttpJudge {
    client: Client,
}

impl HttpJudge {
    /// Build a System One client. A missing key is replaced with a harmless
    /// placeholder so self-hosted servers that do not check auth keep working;
    /// the official API needs the real key, which the caller passes through.
    pub fn new(
        base: impl Into<String>,
        api_key: Option<String>,
        model: impl Into<String>,
        timeout_ms: u64,
    ) -> Result<Self, String> {
        let base = base.into();
        let client = Client::builder()
            .api_key(api_key.unwrap_or_else(|| "local".to_string()))
            .base_url(base)
            .model(model.into())
            .timeout(std::time::Duration::from_millis(timeout_ms.max(100)))
            .build()
            .map_err(|e| e.to_string())?;
        Ok(Self { client })
    }
}

#[async_trait]
impl Judge for HttpJudge {
    async fn noul(&self, state: &str, instructions: &str) -> Result<NoulOutcome, String> {
        tracing::debug!(
            target: crate::agent::brain::BRAIN_LOG_TARGET,
            question = "noul",
            state = %crate::redact::redact(state),
            instructions,
            "judge request"
        );
        let response = match self
            .client
            .system_one(state, [("q", Question::noul(instructions))])
            .await
        {
            Ok(response) => response,
            Err(err) => {
                tracing::debug!(
                    target: crate::agent::brain::BRAIN_LOG_TARGET,
                    question = "noul",
                    error = %err,
                    "judge request failed"
                );
                return Err(err.to_string());
            }
        };
        let outcome = response
            .noul("q")
            .map(|answer| NoulOutcome { p: answer.noul })
            .map_err(|e| e.to_string());
        tracing::debug!(
            target: crate::agent::brain::BRAIN_LOG_TARGET,
            question = "noul",
            result = ?outcome,
            "judge response"
        );
        outcome
    }

    async fn choice(
        &self,
        state: &str,
        instructions: &str,
        options: &[ChoiceOption<'_>],
    ) -> Result<ChoiceOutcome, String> {
        self.choice_named("q", state, instructions, options).await
    }

    async fn choice_named(
        &self,
        name: &str,
        state: &str,
        instructions: &str,
        options: &[ChoiceOption<'_>],
    ) -> Result<ChoiceOutcome, String> {
        tracing::debug!(
            target: crate::agent::brain::BRAIN_LOG_TARGET,
            question = name,
            state = %crate::redact::redact(state),
            instructions,
            options = ?options,
            "judge request"
        );
        let response = match self
            .client
            .system_one(
                state,
                [(
                    name,
                    Question::choice(instructions, choice_criteria(options)),
                )],
            )
            .await
        {
            Ok(response) => response,
            Err(err) => {
                tracing::debug!(
                    target: crate::agent::brain::BRAIN_LOG_TARGET,
                    question = name,
                    error = %err,
                    "judge request failed"
                );
                return Err(err.to_string());
            }
        };
        let outcome = response
            .choice(name)
            .map(|answer| ChoiceOutcome {
                label: answer.choice.clone(),
                confidence: answer.confidence,
                probabilities: answer.probabilities.clone().into_iter().collect(),
            })
            .map_err(|e| e.to_string());
        tracing::debug!(
            target: crate::agent::brain::BRAIN_LOG_TARGET,
            question = name,
            result = ?outcome,
            "judge response"
        );
        outcome
    }

    async fn score(
        &self,
        state: &str,
        instructions: &str,
        levels: &[&str],
    ) -> Result<ScoreOutcome, String> {
        tracing::debug!(
            target: crate::agent::brain::BRAIN_LOG_TARGET,
            question = "score",
            state = %crate::redact::redact(state),
            instructions,
            levels = ?levels,
            "judge request"
        );
        let response = match self
            .client
            .system_one(
                state,
                [("q", Question::score(instructions, levels.iter().copied()))],
            )
            .await
        {
            Ok(response) => response,
            Err(err) => {
                tracing::debug!(
                    target: crate::agent::brain::BRAIN_LOG_TARGET,
                    question = "score",
                    error = %err,
                    "judge request failed"
                );
                return Err(err.to_string());
            }
        };
        let outcome = collect_scores(&response, levels);
        tracing::debug!(
            target: crate::agent::brain::BRAIN_LOG_TARGET,
            question = "score",
            result = ?outcome,
            "judge response"
        );
        outcome
    }

    async fn nouls(&self, state: &str, asks: &[NoulAsk]) -> Result<HashMap<String, f64>, String> {
        tracing::debug!(
            target: crate::agent::brain::BRAIN_LOG_TARGET,
            question = "nouls",
            state = %crate::redact::redact(state),
            names = ?asks.iter().map(|ask| ask.name.as_str()).collect::<Vec<_>>(),
            "judge request"
        );
        let questions: Vec<(String, Question)> = asks
            .iter()
            .map(|ask| {
                let mut question = Question::noul(ask.instructions.clone());
                if ask.yes.is_some() || ask.no.is_some() {
                    let mut criteria = typesafe_sdk::NoulCriteria::new();
                    if let Some(yes) = &ask.yes {
                        criteria = criteria.yes(yes.clone());
                    }
                    if let Some(no) = &ask.no {
                        criteria = criteria.no(no.clone());
                    }
                    question = question.with_noul_criteria(criteria);
                }
                (ask.name.clone(), question)
            })
            .collect();
        let response = match self.client.system_one(state, questions).await {
            Ok(response) => response,
            Err(err) => {
                tracing::debug!(
                    target: crate::agent::brain::BRAIN_LOG_TARGET,
                    question = "nouls",
                    error = %err,
                    "judge request failed"
                );
                return Err(err.to_string());
            }
        };
        let outcome = collect_nouls(&response, asks);
        tracing::debug!(
            target: crate::agent::brain::BRAIN_LOG_TARGET,
            question = "nouls",
            result = ?outcome,
            "judge response"
        );
        outcome
    }
}

/// The `choice` criteria on the wire: every option carries its description.
///
/// A bare label (`{"opportunity": null}`) gives the model nothing to
/// distinguish the options, so the helper never produces one. Exposed so the
/// offline eval builds exactly the question the engine sends.
pub fn choice_criteria(
    options: &[ChoiceOption<'_>],
) -> Vec<(String, Option<typesafe_sdk::JsonContent>)> {
    options
        .iter()
        .map(|option| {
            (
                option.label.to_string(),
                Some(typesafe_sdk::JsonContent::from(
                    option.description.to_string(),
                )),
            )
        })
        .collect()
}

/// The batch answers, keyed by name. A name the response does not carry is an
/// error: a missing answer is not evidence of a "no", and reading it as one
/// would silently clear a guard.
fn collect_nouls(
    response: &typesafe_sdk::SystemOneResponse,
    asks: &[NoulAsk],
) -> Result<HashMap<String, f64>, String> {
    let mut answers = HashMap::with_capacity(asks.len());
    for ask in asks {
        let answer = response.noul(&ask.name).map_err(|err| err.to_string())?;
        answers.insert(ask.name.clone(), answer.noul);
    }
    Ok(answers)
}

/// Collect score probabilities in level order. A missing index is an error.
fn collect_scores(
    response: &typesafe_sdk::SystemOneResponse,
    levels: &[&str],
) -> Result<ScoreOutcome, String> {
    let answer = response.score("q").map_err(|err| err.to_string())?;
    let mut probabilities = Vec::with_capacity(levels.len());
    for index in 0..levels.len() {
        let p = answer
            .probabilities
            .get(&(index as u32))
            .copied()
            .ok_or_else(|| format!("missing score probability at index {index}"))?;
        probabilities.push(p);
    }
    Ok(ScoreOutcome { probabilities })
}

/// In-process scripted judge for tests. `choice: None` is an error so a test
/// that only scripts a noul cannot accidentally pass a choice assertion.
#[derive(Debug, Default)]
pub struct FakeJudge {
    pub noul_p: f64,
    pub choice: Option<ChoiceOutcome>,
    pub err: bool,
    /// The answer for a noul whose instructions name this marker, when the
    /// question must be told apart from another noul in the same test.
    /// `None` means every noul gets `noul_p`.
    pub noul_by_marker: Option<(String, f64)>,
    /// Scripted score probabilities. `None` means a uniform distribution
    /// over the requested levels' count.
    pub score_probabilities: Option<Vec<f64>>,
}

#[async_trait]
impl Judge for FakeJudge {
    async fn noul(&self, _state: &str, instructions: &str) -> Result<NoulOutcome, String> {
        if self.err {
            return Err("fake error".into());
        }
        if let Some((marker, p)) = &self.noul_by_marker {
            if instructions.contains(marker.as_str()) {
                return Ok(NoulOutcome { p: *p });
            }
        }
        Ok(NoulOutcome { p: self.noul_p })
    }

    async fn choice(
        &self,
        _state: &str,
        _instructions: &str,
        _options: &[ChoiceOption<'_>],
    ) -> Result<ChoiceOutcome, String> {
        if self.err {
            return Err("fake error".into());
        }
        self.choice
            .clone()
            .ok_or_else(|| "no scripted choice".into())
    }

    async fn score(
        &self,
        _state: &str,
        _instructions: &str,
        levels: &[&str],
    ) -> Result<ScoreOutcome, String> {
        if self.err {
            return Err("fake error".into());
        }
        let probabilities = self
            .score_probabilities
            .clone()
            .unwrap_or_else(|| vec![1.0 / levels.len() as f64; levels.len()]);
        Ok(ScoreOutcome { probabilities })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn choice(label: &str, confidence: f64, probs: &[(&str, f64)]) -> ChoiceOutcome {
        ChoiceOutcome {
            label: label.into(),
            confidence,
            probabilities: probs
                .iter()
                .map(|(name, p)| ((*name).to_string(), *p))
                .collect(),
        }
    }

    #[test]
    fn a_choice_option_reaches_the_wire_with_its_description() {
        let question =
            typesafe_sdk::Question::choice("q", choice_criteria(&RECOMMENDATION_OPTIONS));
        let wire = serde_json::to_value(&question).unwrap();
        for option in RECOMMENDATION_OPTIONS {
            assert_eq!(wire["criteria"][option.label], option.description);
        }
        assert!(
            wire["criteria"]
                .as_object()
                .unwrap()
                .values()
                .all(serde_json::Value::is_string),
            "no option may be sent bare: {wire}"
        );
    }

    fn reading(label: &str, probability: f64) -> FakeJudge {
        FakeJudge {
            choice: Some(choice(label, probability, &[(label, probability)])),
            ..Default::default()
        }
    }

    #[test]
    fn two_orders_that_agree_are_one_reading() {
        let first = choice(
            "LONG",
            0.8,
            &[("LONG", 0.8), ("SHORT", 0.15), ("HOLD", 0.05)],
        );
        let second = choice(
            "LONG",
            0.7,
            &[("LONG", 0.7), ("SHORT", 0.25), ("HOLD", 0.05)],
        );
        let reading = recommendation_from_pair("BTCUSDT", &first, &second).expect("a reading");
        assert_eq!(reading.label, "LONG");
        assert!((reading.conviction - 0.75).abs() < 1e-9);
        assert!((reading.confidence - 0.75).abs() < 1e-9);
    }

    #[test]
    fn a_split_between_the_two_sides_is_a_hold() {
        let first = choice(
            "LONG",
            0.9,
            &[("LONG", 0.5), ("SHORT", 0.45), ("HOLD", 0.05)],
        );
        let second = choice(
            "SHORT",
            0.9,
            &[("LONG", 0.45), ("SHORT", 0.5), ("HOLD", 0.05)],
        );
        let reading = recommendation_from_pair("BTCUSDT", &first, &second).expect("a reading");
        assert_eq!(reading.label, "HOLD");
        assert_eq!(reading.side, None);
        assert!(!reading.is_hold(0.7), "a split is not a confirmed hold");
    }

    /// The presentation, not the price, decided the side. Two orders that name
    /// opposite sides are not an average: they are no direction at all.
    #[test]
    fn opposite_sides_in_the_two_orders_are_a_hold() {
        let first = choice(
            "LONG",
            0.8,
            &[("LONG", 0.66), ("SHORT", 0.33), ("HOLD", 0.01)],
        );
        let second = choice(
            "SHORT",
            0.8,
            &[("LONG", 0.16), ("SHORT", 0.84), ("HOLD", 0.00)],
        );
        let reading = recommendation_from_pair("BTCUSDT", &first, &second).expect("a reading");
        assert_eq!(reading.label, "HOLD");
        assert_eq!(reading.side, None);
    }

    /// One order names a side and the other names `HOLD`. That is the answer
    /// moving with the wording, so the side does not survive.
    #[test]
    fn a_side_in_one_order_and_a_hold_in_the_other_is_a_hold() {
        let first = choice("LONG", 0.7, &[("LONG", 0.6), ("SHORT", 0.2), ("HOLD", 0.2)]);
        let second = choice("HOLD", 0.5, &[("LONG", 0.4), ("SHORT", 0.2), ("HOLD", 0.4)]);
        let reading = recommendation_from_pair("BTCUSDT", &first, &second).expect("a reading");
        assert_eq!(reading.label, "HOLD");
        assert_eq!(reading.side, None);
    }

    /// Both orders name the same side, but the averaged lead is inside the
    /// margin. A 0.42/0.38 pair is not a direction.
    #[test]
    fn a_thin_lead_is_a_hold_even_when_both_orders_agree() {
        let first = choice(
            "LONG",
            0.6,
            &[("LONG", 0.45), ("SHORT", 0.40), ("HOLD", 0.15)],
        );
        let second = choice(
            "LONG",
            0.6,
            &[("LONG", 0.45), ("SHORT", 0.40), ("HOLD", 0.15)],
        );
        let reading = recommendation_from_pair("BTCUSDT", &first, &second).expect("a reading");
        assert_eq!(reading.label, "HOLD");
        assert_eq!(reading.side, None);
    }

    #[tokio::test]
    async fn a_long_reading_carries_the_side() {
        let reading = perceive_coin_with(
            &reading("LONG", 0.82),
            "BTCUSDT",
            "equity=100",
            &RECOMMENDATION_OPTIONS,
        )
        .await
        .expect("a reading");
        assert_eq!(reading.side, Some(Side::Long));
        assert_eq!(reading.label, "LONG");
        assert!((reading.answer_confidence - 0.82).abs() < 1e-9);
        assert!(!reading.is_hold(0.7));
    }

    #[tokio::test]
    async fn a_short_reading_carries_the_side() {
        let reading = perceive_coin_with(
            &reading("SHORT", 0.72),
            "XRPUSDT",
            "equity=100",
            &RECOMMENDATION_OPTIONS,
        )
        .await
        .expect("a reading");
        assert_eq!(reading.side, Some(Side::Short));
        assert!(!reading.is_hold(0.7));
    }

    #[tokio::test]
    async fn a_confident_hold_is_a_hold() {
        let reading = perceive_coin_with(
            &reading("HOLD", 0.91),
            "SOLUSDT",
            "equity=100",
            &RECOMMENDATION_OPTIONS,
        )
        .await
        .expect("a reading");
        assert_eq!(reading.side, None);
        assert!(reading.is_hold(0.7));
    }

    /// A 0.5/0.5 reading is not a screening result. It is the judge saying it
    /// cannot tell, and a fast path that acts on it spends no deep loop on a
    /// coin flip.
    #[tokio::test]
    async fn a_coin_flip_hold_is_not_confident() {
        let judge = FakeJudge {
            choice: Some(choice("HOLD", 0.0, &[("HOLD", 0.5), ("LONG", 0.5)])),
            ..Default::default()
        };
        let reading = perceive_coin_with(&judge, "BTCUSDT", "equity=100", &RECOMMENDATION_OPTIONS)
            .await
            .expect("a reading");
        assert!(!reading.is_hold(0.7));
    }

    #[tokio::test]
    async fn perceive_error_is_no_judgment() {
        let judge = FakeJudge {
            err: true,
            ..Default::default()
        };
        // A failed perception is NO JUDGEMENT, not a reading of `HOLD`. The
        // caller must be able to tell them apart: a default of `HOLD` would
        // read as a screen and skip the deep loop.
        assert!(
            perceive_coin_with(&judge, "BTCUSDT", "equity=100", &RECOMMENDATION_OPTIONS)
                .await
                .is_none()
        );
    }

    /// A response that omits the winning label's probability cannot be read as
    /// a confident one: absence is not evidence of certainty.
    #[tokio::test]
    async fn a_reader_that_omits_the_winner_probability_is_not_confident() {
        let judge = FakeJudge {
            choice: Some(choice("HOLD", 0.9, &[("LONG", 0.1)])),
            ..Default::default()
        };
        let reading = perceive_coin_with(&judge, "BTCUSDT", "equity=100", &RECOMMENDATION_OPTIONS)
            .await
            .expect("a reading");
        assert!((reading.answer_confidence - 0.0).abs() < 1e-9);
        assert!(!reading.is_hold(0.7));
    }

    #[tokio::test]
    async fn an_unrecognised_label_is_no_judgment() {
        let judge = FakeJudge {
            choice: Some(choice("KEEP", 0.99, &[("KEEP", 0.99)])),
            ..Default::default()
        };
        assert!(
            perceive_coin_with(&judge, "BTCUSDT", "equity=100", &RECOMMENDATION_OPTIONS)
                .await
                .is_none(),
            "a label the question never offered is not a reading"
        );
    }

    /// Records the question id every choice is asked under.
    #[derive(Default)]
    struct NameJudge {
        seen: std::sync::Mutex<Vec<String>>,
    }

    #[async_trait::async_trait]
    impl Judge for NameJudge {
        async fn noul(&self, _state: &str, _instructions: &str) -> Result<NoulOutcome, String> {
            Err("no noul".into())
        }

        async fn choice(
            &self,
            _state: &str,
            _instructions: &str,
            _options: &[ChoiceOption<'_>],
        ) -> Result<ChoiceOutcome, String> {
            self.seen.lock().unwrap().push("q".to_string());
            Ok(choice("HOLD", 0.9, &[("HOLD", 0.9)]))
        }

        async fn choice_named(
            &self,
            name: &str,
            _state: &str,
            _instructions: &str,
            _options: &[ChoiceOption<'_>],
        ) -> Result<ChoiceOutcome, String> {
            self.seen.lock().unwrap().push(name.to_string());
            Ok(choice("HOLD", 0.9, &[("HOLD", 0.9)]))
        }

        async fn score(
            &self,
            _state: &str,
            _instructions: &str,
            _levels: &[&str],
        ) -> Result<ScoreOutcome, String> {
            Err("no score".into())
        }
    }

    /// The fitted head and the calibration are keyed by question id, so V1 has
    /// to ask under `gate`. Asked as anything else, the answer skips both and
    /// comes back from the raw engine.
    #[tokio::test]
    async fn v1_asks_the_gate_question_under_its_fitted_id() {
        let judge = NameJudge::default();
        let _ = perceive_coin_averaged(&judge, "BTCUSDT", "equity=100").await;
        let seen = judge.seen.lock().unwrap().clone();
        assert_eq!(
            seen,
            vec![GATE_QUESTION_ID.to_string(), GATE_QUESTION_ID.to_string()]
        );
    }

    #[tokio::test]
    async fn v2_asks_the_direction_question_under_its_fitted_id() {
        let judge = NameJudge::default();
        let _ = perceive_coin_v2(&judge, "BTCUSDT", "equity=100").await;
        let seen = judge.seen.lock().unwrap().clone();
        assert_eq!(
            seen,
            vec![
                DIRECTION_QUESTION_ID.to_string(),
                DIRECTION_QUESTION_ID.to_string()
            ]
        );
    }

    /// A state with no tape row has no coin to name, so there is nothing to
    /// recommend and the judge is not asked.
    #[tokio::test]
    async fn a_state_with_no_sensed_coin_asks_nothing() {
        let judge = FakeJudge {
            choice: Some(choice("HOLD", 0.99, &[("HOLD", 0.99)])),
            ..Default::default()
        };
        let state = crate::agent::perception_state::build_state(
            rust_decimal::Decimal::ONE,
            rust_decimal::Decimal::ONE,
            &[],
            &HashMap::new(),
            Vec::new(),
            &[],
            0,
        );
        assert!(perceive_coin(&judge, &state, 0.7).await.is_none());
    }

    #[derive(Default)]
    struct LabelJudge {
        seen: std::sync::Mutex<Vec<Vec<String>>>,
    }

    #[async_trait::async_trait]
    impl Judge for LabelJudge {
        async fn noul(&self, _state: &str, _instructions: &str) -> Result<NoulOutcome, String> {
            Err("no noul".into())
        }

        async fn choice(
            &self,
            _state: &str,
            _instructions: &str,
            options: &[ChoiceOption<'_>],
        ) -> Result<ChoiceOutcome, String> {
            self.seen
                .lock()
                .unwrap()
                .push(options.iter().map(|o| o.label.to_string()).collect());
            Ok(choice("HOLD", 0.9, &[("HOLD", 0.9)]))
        }

        async fn score(
            &self,
            _state: &str,
            _instructions: &str,
            levels: &[&str],
        ) -> Result<ScoreOutcome, String> {
            Ok(ScoreOutcome {
                probabilities: vec![1.0 / levels.len() as f64; levels.len()],
            })
        }
    }

    /// The confirm call's whole point is the other option order: it must reach
    /// the judge, not be normalised away.
    #[tokio::test]
    async fn the_option_order_reaches_the_judge() {
        let judge = LabelJudge::default();
        let reading = perceive_coin_with(
            &judge,
            "BTCUSDT",
            "s",
            &[
                RECOMMENDATION_OPTIONS[2],
                RECOMMENDATION_OPTIONS[1],
                RECOMMENDATION_OPTIONS[0],
            ],
        )
        .await
        .expect("a reading");
        assert!(reading.is_hold(0.7));
        assert_eq!(judge.seen.lock().unwrap()[0], vec!["HOLD", "SHORT", "LONG"]);
    }

    #[derive(Default)]
    struct OptionJudge {
        seen: std::sync::Mutex<Vec<Vec<(String, String)>>>,
        probability: f64,
    }

    impl OptionJudge {
        fn last(&self) -> Vec<(String, String)> {
            self.seen
                .lock()
                .unwrap()
                .last()
                .cloned()
                .unwrap_or_default()
        }
    }

    #[async_trait]
    impl Judge for OptionJudge {
        async fn noul(&self, _state: &str, _instructions: &str) -> Result<NoulOutcome, String> {
            Ok(NoulOutcome { p: 0.9 })
        }

        async fn choice(
            &self,
            _state: &str,
            _instructions: &str,
            options: &[ChoiceOption<'_>],
        ) -> Result<ChoiceOutcome, String> {
            self.seen.lock().unwrap().push(
                options
                    .iter()
                    .map(|o| (o.label.to_string(), o.description.to_string()))
                    .collect(),
            );
            Ok(choice("h1", self.probability, &[("h1", self.probability)]))
        }

        async fn score(
            &self,
            _state: &str,
            _instructions: &str,
            levels: &[&str],
        ) -> Result<ScoreOutcome, String> {
            Ok(ScoreOutcome {
                probabilities: vec![1.0 / levels.len() as f64; levels.len()],
            })
        }
    }

    fn headline(title: &str) -> crate::market::rss_news::Headline {
        crate::market::rss_news::Headline {
            title: title.into(),
            ts: 0,
        }
    }

    #[tokio::test]
    async fn two_identical_titles_share_one_option_and_one_probability() {
        let judge = OptionJudge {
            probability: 0.9,
            ..Default::default()
        };
        let candidates = vec![
            headline("Bitcoin surges past ATH"),
            headline("Bitcoin surges past ATH"),
        ];

        let judgement = judge_news(&judge, "BTCUSDT", &candidates).await.unwrap();

        let options = judge.last();
        assert_eq!(options.len(), 1, "one title is one option: {options:?}");
        assert_eq!(
            options[0],
            ("h1".to_string(), "Bitcoin surges past ATH".to_string())
        );
        assert_eq!(
            judgement.relevant,
            vec!["Bitcoin surges past ATH".to_string()],
            "the title is not repeated just because the feed carried it twice"
        );
    }

    #[tokio::test]
    async fn the_ranking_sends_at_most_the_option_cap() {
        let judge = OptionJudge::default();
        let candidates: Vec<_> = (0..20)
            .map(|i| headline(&format!("Bitcoin headline {i}")))
            .collect();

        let _ = judge_news(&judge, "BTCUSDT", &candidates).await;

        let options = judge.last();
        assert_eq!(
            options.len(),
            crate::agent::labels::NEWS_MAX_OPTIONS,
            "the judge is not handed the whole feed"
        );
        assert_eq!(options[0].0, "h1");
        assert_eq!(
            options[crate::agent::labels::NEWS_MAX_OPTIONS - 1].0,
            format!("h{}", crate::agent::labels::NEWS_MAX_OPTIONS)
        );
        assert_eq!(
            options[0].1, "Bitcoin headline 0",
            "the newest candidates are kept"
        );
    }

    #[tokio::test]
    async fn an_empty_candidate_set_asks_nothing() {
        let judge = OptionJudge::default();
        assert!(judge_news(&judge, "BTCUSDT", &[]).await.is_none());
        assert!(
            judge.last().is_empty(),
            "the judge is not asked about nothing"
        );
    }

    #[derive(Default)]
    struct AskJudge {
        asks: std::sync::Mutex<Vec<NoulAsk>>,
        probability: f64,
    }

    impl AskJudge {
        fn asks(&self) -> Vec<NoulAsk> {
            self.asks.lock().unwrap().clone()
        }
    }

    #[async_trait]
    impl Judge for AskJudge {
        async fn noul(&self, _state: &str, _instructions: &str) -> Result<NoulOutcome, String> {
            Err("this judge answers only through nouls".into())
        }

        async fn choice(
            &self,
            _state: &str,
            _instructions: &str,
            _options: &[ChoiceOption<'_>],
        ) -> Result<ChoiceOutcome, String> {
            Ok(choice("h1", self.probability, &[("h1", self.probability)]))
        }

        async fn nouls(
            &self,
            _state: &str,
            asks: &[NoulAsk],
        ) -> Result<HashMap<String, f64>, String> {
            self.asks.lock().unwrap().extend(asks.iter().cloned());
            Ok(asks
                .iter()
                .map(|ask| (ask.name.clone(), self.probability))
                .collect())
        }

        async fn score(
            &self,
            _state: &str,
            _instructions: &str,
            levels: &[&str],
        ) -> Result<crate::agent::perception::ScoreOutcome, String> {
            // bullish leans on the bullish levels
            let mut p = vec![0.0; levels.len()];
            if levels.len() >= 5 {
                p[3] = self.probability;
                p[4] = self.probability;
            }
            // renormalise so the probabilities sum to 1
            let sum: f64 = p.iter().sum();
            if sum > 0.0 {
                for v in &mut p {
                    *v /= sum;
                }
            } else {
                #[allow(clippy::cast_precision_loss)]
                p.fill(1.0 / levels.len() as f64);
            }
            Ok(crate::agent::perception::ScoreOutcome { probabilities: p })
        }
    }

    #[tokio::test]
    async fn a_bullish_score_reads_as_a_positive_direction() {
        let judge = AskJudge {
            probability: 0.9,
            ..Default::default()
        };
        let candidates = vec![headline("Bitcoin surges past ATH")];

        let judgement = judge_news(&judge, "BTCUSDT", &candidates).await.unwrap();

        assert!(judgement.sentiment > 0.0);
    }

    /// A judge that cannot answer yields no judgement, and the
    /// caller falls back to the deterministic reading.
    #[tokio::test]
    async fn judge_news_ranks_the_candidates_and_reads_the_coin() {
        let judge = FakeJudge {
            choice: Some(choice("h1", 0.9, &[("h1", 0.8), ("h2", 0.05)])),
            score_probabilities: Some(vec![0.0, 0.0, 0.0, 0.5, 0.5]),
            ..Default::default()
        };
        let candidates = vec![
            crate::market::rss_news::Headline {
                title: "Bitcoin surges past ATH".into(),
                ts: 0,
            },
            crate::market::rss_news::Headline {
                title: "Unrelated headline".into(),
                ts: 0,
            },
        ];

        let judgement = judge_news(&judge, "BTCUSDT", &candidates).await.unwrap();

        assert_eq!(
            judgement.relevant,
            vec!["Bitcoin surges past ATH".to_string()],
            "only the headline the judge ranked as being about the coin survives"
        );
        assert!(
            (judgement.sentiment - 1.0).abs() < 1e-9,
            "bullish news reads +1: {}",
            judgement.sentiment
        );
    }

    /// A judge error means NO JUDGMENT, not a neutral reading. The caller
    /// must be able to tell the two apart.
    #[tokio::test]
    async fn a_judge_failure_yields_no_news_judgement() {
        let judge = FakeJudge {
            err: true,
            ..Default::default()
        };
        let candidates = vec![crate::market::rss_news::Headline {
            title: "Bitcoin surges past ATH".into(),
            ts: 0,
        }];

        assert!(judge_news(&judge, "BTCUSDT", &candidates).await.is_none());
    }

    /// A feed that says nothing about this coin is not a silent abstention:
    /// it is a real reading of neutral, and the channel does not vote.
    #[tokio::test]
    async fn a_feed_with_nothing_about_the_coin_reads_as_no_news() {
        let judge = FakeJudge {
            choice: Some(choice("h2", 0.2, &[("h1", 0.1), ("h2", 0.15)])),
            noul_by_marker: Some(("bullish".into(), 0.9)),
            ..Default::default()
        };
        let candidates = vec![
            crate::market::rss_news::Headline {
                title: "Bitcoin surges past ATH".into(),
                ts: 0,
            },
            crate::market::rss_news::Headline {
                title: "Unrelated headline".into(),
                ts: 0,
            },
        ];

        let judgement = judge_news(&judge, "BTCUSDT", &candidates).await.unwrap();

        assert!(
            judgement.relevant.is_empty(),
            "no headline stands out from an even split: {:?}",
            judgement.relevant
        );
        assert_eq!(judgement.sentiment, 0.0, "no news is neutral");
    }

    /// The reading's sentiment is a DIRECTION, not a relevance.
    ///
    /// The flow channel votes per coin, and the quorum signs this number:
    /// positive is a bullish vote, negative a bearish one. A probability
    /// that the feed merely MENTIONS the coin would make every mentioned
    /// coin vote bullish, so bearish news and bullish news would score
    /// the same.
    #[tokio::test]
    async fn the_sentiment_is_the_direction_not_the_relevance() {
        let judge = FakeJudge {
            choice: Some(choice("h1", 0.9, &[("h1", 0.9)])),
            score_probabilities: Some(vec![0.5, 0.5, 0.0, 0.0, 0.0]),
            ..Default::default()
        };
        let candidates = vec![crate::market::rss_news::Headline {
            title: "Bitcoin exchange hack drains funds".into(),
            ts: 0,
        }];

        let judgement = judge_news(&judge, "BTCUSDT", &candidates).await.unwrap();

        assert!(
            judgement.sentiment < 0.0,
            "bearish news must read bearish, not bullish: {}",
            judgement.sentiment
        );
    }

    /// Regression for the 2026-12-14 deadlock: a heavily-covered coin ranks
    /// many headlines, so the Choice mass spreads. The old absolute 0.5 cutoff
    /// rejected every one and forced a false "flow absent" for BTC/ETH/XRP.
    #[tokio::test]
    async fn a_spread_ranking_still_selects_the_top_headline() {
        let judge = FakeJudge {
            choice: Some(choice(
                "h1",
                0.135,
                &[
                    ("h1", 0.135),
                    ("h2", 0.122),
                    ("h3", 0.122),
                    ("h4", 0.112),
                    ("h5", 0.099),
                    ("h6", 0.083),
                    ("h7", 0.077),
                    ("h8", 0.075),
                    ("h9", 0.062),
                    ("h10", 0.050),
                    ("h11", 0.031),
                    ("h12", 0.028),
                ],
            )),
            score_probabilities: Some(vec![0.0, 0.0, 0.0, 0.0, 1.0]),
            ..Default::default()
        };
        let candidates: Vec<crate::market::rss_news::Headline> = (1..=12)
            .map(|i| crate::market::rss_news::Headline {
                title: format!("Bitcoin headline {i}"),
                ts: 0,
            })
            .collect();

        let judgement = judge_news(&judge, "BTCUSDT", &candidates).await.unwrap();

        assert!(
            !judgement.relevant.is_empty(),
            "a spread ranking is not 'no news': {:?}",
            judgement.relevant
        );
        assert_eq!(judgement.relevant[0], "Bitcoin headline 1");
        assert!(
            judgement.sentiment > 0.0,
            "directional news must vote: {}",
            judgement.sentiment
        );
    }

    /// An exactly-uniform ranking carries no discriminating evidence: it is a
    /// neutral reading, not permission to pick the arbitrary first option.
    #[tokio::test]
    async fn a_uniform_ranking_is_no_news() {
        let even = 1.0 / 3.0;
        let judge = FakeJudge {
            choice: Some(choice(
                "h1",
                even,
                &[("h1", even), ("h2", even), ("h3", even)],
            )),
            ..Default::default()
        };
        let candidates: Vec<crate::market::rss_news::Headline> = (1..=3)
            .map(|i| crate::market::rss_news::Headline {
                title: format!("Bitcoin headline {i}"),
                ts: 0,
            })
            .collect();

        let judgement = judge_news(&judge, "BTCUSDT", &candidates).await.unwrap();

        assert!(judgement.relevant.is_empty(), "{:?}", judgement.relevant);
        assert_eq!(judgement.sentiment, 0.0, "uniform is neutral");
    }

    /// One candidate is not a distribution. There is nothing to rank it
    /// against, and the caller already filtered candidates to the coin.
    #[tokio::test]
    async fn a_single_candidate_is_relevant_by_construction() {
        let judge = FakeJudge {
            choice: Some(choice("h1", 1.0, &[("h1", 1.0)])),
            score_probabilities: Some(vec![0.0, 0.0, 0.0, 1.0, 0.0]),
            ..Default::default()
        };
        let candidates = vec![crate::market::rss_news::Headline {
            title: "Bitcoin surges past ATH".into(),
            ts: 0,
        }];

        let judgement = judge_news(&judge, "BTCUSDT", &candidates).await.unwrap();

        assert_eq!(judgement.relevant.len(), 1);
        assert!(
            (judgement.sentiment - 1.0).abs() < 1e-9,
            "{}",
            judgement.sentiment
        );
    }

    /// The configured watchlist is the three most-covered coins. Their ranking
    /// mass spreads across twelve options, so the count-relative test must keep
    /// a flow reading for each. The vectors are the top-12 probabilities
    /// observed on the 2026-12-14 tape (rounded).
    #[tokio::test]
    async fn the_covered_majors_keep_a_flow_reading() {
        let cases: [(&str, [f64; 12]); 3] = [
            (
                "BTCUSDT",
                [
                    0.135, 0.122, 0.122, 0.112, 0.099, 0.083, 0.077, 0.075, 0.062, 0.050, 0.031,
                    0.028,
                ],
            ),
            (
                "ETHUSDT",
                [
                    0.242, 0.150, 0.130, 0.110, 0.095, 0.080, 0.060, 0.050, 0.040, 0.025, 0.010,
                    0.008,
                ],
            ),
            (
                "XRPUSDT",
                [
                    0.207, 0.160, 0.140, 0.120, 0.100, 0.080, 0.060, 0.050, 0.040, 0.025, 0.010,
                    0.008,
                ],
            ),
        ];

        for (coin, probs) in cases {
            let labels: Vec<String> = (1..=12).map(|i| format!("h{i}")).collect();
            let probabilities: HashMap<String, f64> = labels.iter().cloned().zip(probs).collect();
            let judge = FakeJudge {
                choice: Some(ChoiceOutcome {
                    label: "h1".into(),
                    confidence: probs[0],
                    probabilities,
                }),
                score_probabilities: Some(vec![0.0, 0.0, 0.0, 0.0, 1.0]),
                ..Default::default()
            };
            let candidates: Vec<crate::market::rss_news::Headline> = (1..=12)
                .map(|i| crate::market::rss_news::Headline {
                    title: format!("{coin} headline {i}"),
                    ts: 0,
                })
                .collect();

            let judgement = judge_news(&judge, coin, &candidates).await.unwrap();

            assert!(
                !judgement.relevant.is_empty(),
                "{coin} lost its flow reading: {:?}",
                judgement.relevant
            );
            assert!(
                judgement.sentiment > 0.0,
                "{coin} must read the directional score: {}",
                judgement.sentiment
            );
        }
    }

    #[test]
    fn a_bimodal_distribution_reads_its_expected_value_not_the_middle_tick() {
        let p = [0.45, 0.0, 0.10, 0.0, 0.45];
        assert!(direction_ev(&p).abs() < 1e-9);
        let p = [0.10, 0.0, 0.10, 0.0, 0.80];
        assert_eq!(news_direction(&p), 1.0);
        let p = [0.80, 0.0, 0.10, 0.0, 0.10];
        assert_eq!(news_direction(&p), -1.0);
    }

    #[test]
    fn the_ev_reads_the_distribution_not_the_tick_position() {
        assert_eq!(news_direction(&[0.2, 0.2, 0.2, 0.2, 0.2]), 0.0);
        assert_eq!(news_direction(&[0.0, 0.0, 1.0, 0.0, 0.0]), 0.0);
        assert_eq!(news_direction(&[0.0, 0.0, 0.8, 0.2, 0.0]), 0.0);
        assert_eq!(news_direction(&[0.0, 0.0, 0.0, 0.5, 0.5]), 1.0);
    }

    /// A short answer is an error. Reading the absent name as "no" would
    /// clear a removed guard on a server-side omission.
    #[test]
    fn a_response_missing_a_requested_name_is_an_error() {
        use typesafe_sdk::{Answer, NoulAnswer, SystemOneResponse, Usage};

        let response = SystemOneResponse::new(
            "test",
            Usage::new(None, None),
            [("a".to_string(), Answer::Noul(NoulAnswer::new(0.8)))],
        );
        let asks = [NoulAsk::noul("a", "q1"), NoulAsk::noul("b", "q2")];
        assert!(collect_nouls(&response, &asks).is_err());
    }

    #[test]
    fn a_score_answer_collects_probabilities_in_level_order() {
        use typesafe_sdk::{Answer, ScoreAnswer, SystemOneResponse, Usage};
        let response = SystemOneResponse::new(
            "test",
            Usage::new(None, None),
            [(
                "q".to_string(),
                Answer::Score(ScoreAnswer::new(
                    2.0,
                    0.4,
                    [(0u32, "l0"), (1, "l1"), (2, "l2"), (3, "l3"), (4, "l4")],
                    [(0u32, 0.1), (1, 0.2), (2, 0.4), (3, 0.2), (4, 0.1)],
                )),
            )],
        );
        let outcome = collect_scores(&response, &["a", "b", "c", "d", "e"]).unwrap();
        assert_eq!(outcome.probabilities, vec![0.1, 0.2, 0.4, 0.2, 0.1]);
    }

    #[test]
    fn a_score_answer_with_a_missing_index_is_an_error() {
        use typesafe_sdk::{Answer, ScoreAnswer, SystemOneResponse, Usage};
        let response = SystemOneResponse::new(
            "test",
            Usage::new(None, None),
            [(
                "q".to_string(),
                Answer::Score(ScoreAnswer::new(0.0, 1.0, [(0u32, "l0")], [(0u32, 1.0)])),
            )],
        );
        assert!(collect_scores(&response, &["a", "b"]).is_err());
    }
}
