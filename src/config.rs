use std::env;
use std::str::FromStr;

use rust_decimal::Decimal;
use thiserror::Error;

use crate::exchange::binance::sign::ApiKeyType;
use crate::exchange::types::is_usdt_pair;

#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("missing required environment variable: {0}")]
    Missing(&'static str),
    #[error("invalid value for {key}: {value}")]
    Invalid { key: &'static str, value: String },
}

/// The default playbook-review deadline, in milliseconds.
///
/// The review's deadline must outlive the deep model's own timeout, so a
/// review is never cut off while its model is still legitimately answering.
/// The config default and the loop's fallback read this one number, so they
/// cannot drift.
pub const PLAYBOOK_REVIEW_DEADLINE_MS: u64 = 60_000;

/// How much internal reasoning a deep-model call may buy.
///
/// This is the OpenAI-compatible `reasoning_effort` request parameter, so the
/// same spelling travels to every provider the engine talks to. `Provider`
/// leaves the field out of the request entirely: the model then applies
/// whatever default it shipped with, which is what an unconfigured engine
/// does today.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ReasoningEffort {
    /// Omit the parameter: the provider applies the model's own default.
    #[default]
    Provider,
    /// The cheapest thinking level, or no thinking at all on the providers
    /// whose models can switch it off.
    None,
    Low,
    Medium,
    High,
}

impl ReasoningEffort {
    /// The wire value, or `None` when the parameter must be omitted so the
    /// provider applies its own default.
    pub const fn wire_value(self) -> Option<&'static str> {
        match self {
            Self::Provider => None,
            Self::None => Some("none"),
            Self::Low => Some("low"),
            Self::Medium => Some("medium"),
            Self::High => Some("high"),
        }
    }
}

/// The default sampling temperature for the deep brain.
///
/// Trading decisions are made once, not sampled for variety, so the engine
/// ships a low value near the deterministic end of the scale. The provider
/// still receives it explicitly: a model's own default is often 1.0, which is
/// far too loose for a decision that spends money.
const DEFAULT_DEEP_TEMPERATURE: f64 = 0.2;

/// The range the OpenAI-compatible `temperature` field accepts.
const DEEP_TEMPERATURE_RANGE: std::ops::RangeInclusive<f64> = 0.0..=2.0;

/// Parse `AGENT_DEEP_TEMPERATURE`, refusing values outside the provider range.
///
/// A `NaN` or infinity fails the range check too, so a malformed value cannot
/// reach the request body.
fn parse_deep_temperature(raw: &str) -> Result<f64, ConfigError> {
    let value: f64 =
        raw.trim()
            .parse()
            .map_err(|e: std::num::ParseFloatError| ConfigError::Invalid {
                key: "AGENT_DEEP_TEMPERATURE",
                value: e.to_string(),
            })?;
    if !DEEP_TEMPERATURE_RANGE.contains(&value) {
        return Err(ConfigError::Invalid {
            key: "AGENT_DEEP_TEMPERATURE",
            value: format!("{raw} (expected 0.0 to 2.0)"),
        });
    }
    Ok(value)
}

/// The levels `REASONING_EFFORT` accepts.
///
/// The names are the OpenAI-compatible parameter values, so a level means the
/// same thing to Ollama, OpenRouter and any other provider behind the same
/// `/chat/completions` shape. The comparison is case-insensitive.
fn parse_reasoning_effort(raw: &str) -> Result<ReasoningEffort, ConfigError> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "none" => Ok(ReasoningEffort::None),
        "low" => Ok(ReasoningEffort::Low),
        "medium" => Ok(ReasoningEffort::Medium),
        "high" => Ok(ReasoningEffort::High),
        other => Err(ConfigError::Invalid {
            key: "REASONING_EFFORT",
            value: format!("{other} (expected one of: none, low, medium, high)"),
        }),
    }
}

#[derive(Debug, Clone)]
#[allow(clippy::struct_excessive_bools)]
pub struct Config {
    pub exchange: String,
    pub margin_mode: String,
    pub agent_enabled: bool,
    pub agent_provider: String,
    pub agent_deep_provider: String,
    pub agent_deep_model: String,
    /// Sampling temperature for every deep-model call.
    pub agent_deep_temperature: f64,
    /// How much reasoning the deep model may spend on a call.
    pub reasoning_effort: ReasoningEffort,
    pub agent_daily_usd_cap: Decimal,
    pub agent_max_steps: u32,
    pub agent_max_positions: usize,
    /// Refuse a new open when a same-direction position's 30d daily return
    /// correlation is at or above 0.7. A missing 1d feed refuses the open.
    pub agent_correlation_cap: bool,
    /// Refuse a short that fades a still-rising 15m trend (RSI14 >= 70 with a
    /// rising EMA20). The measurement behind it is in
    /// `docs/ANALYSIS-2026-11-18-gate-a-b-short-geometry-stops.md`.
    pub agent_short_fade_veto: bool,
    /// The largest round-trip cost the engine will pay as a fraction of the
    /// distance to the stop.
    pub agent_cost_ratio_max: Decimal,
    /// Taker fee per side, in basis points.
    pub agent_taker_bps: f64,
    /// Assumed slippage per side, in basis points.
    pub agent_slip_bps: f64,
    /// Funding accrued over the intended hold, in basis points.
    pub agent_funding_bps: f64,
    pub agent_trigger_candle: String,
    pub agent_tick_secs: u64,
    pub agent_move_atr: f64,
    pub agent_stop_proximity_atr: f64,
    /// A protection change is refused when the mark is older than this.
    pub agent_protection_max_mark_age_secs: u64,
    /// Owner bypass for the never-widen rule. Every use is journaled.
    pub agent_allow_protection_widen: bool,
    pub agent_review_min: u64,
    pub agent_context_tokens: usize,
    /// The whole request budget. The memory pack is what remains after the
    /// base prompt, tool schemas, and message allowance.
    pub agent_request_tokens: usize,
    pub agent_perception_gate: f64,
    /// How many watchlist coins the perception state senses per cycle.
    pub agent_perception_coins: usize,
    /// How many headline titles the perception state carries.
    pub agent_perception_headlines: usize,
    /// Use V2 perception gate (2-way direction question with order-check).
    pub agent_perception_v2: bool,
    pub agent_evolve_trades: usize,
    pub agent_evolve_min_trades: u64,
    pub agent_shadow_trades: usize,
    pub agent_supersede_brier: f64,
    pub agent_supersede_min_samples: i64,
    /// Enforce the take-profit level in the exit guard. Off, the Queen owns
    /// the exit entirely and a position can sit past its target.
    pub agent_enforce_take_profit: bool,
    /// A discretionary close is refused below this many R of profit. `0`
    /// turns the floor off.
    pub agent_min_profit_r: f64,
    /// Whether the Queen may close or trim at all. Off, the stop and the
    /// target own the exit and only a protection hold can change the trade.
    pub agent_queen_close: bool,
    /// Distance floor for a protection move, in ATR(5m) from the mark. `0`
    /// disables the ATR term.
    pub agent_protect_min_atr: f64,
    /// Distance floor backstop, percent of the mark. `0` disables the term.
    pub agent_protect_min_pct: f64,
    /// How many hours a position may sit before the profit floor stops
    /// applying, so an invalidated thesis can still leave. `0` = no escape.
    pub agent_stale_bars: u64,
    /// How much of paper's calibration record a live decision keeps hearing,
    /// forever. Zero restores the old live-only behaviour exactly.
    pub agent_paper_weight: f64,
    /// Kept for compatibility. Queen proposals always shadow; this flag no
    /// longer permits activating one without the A/B window.
    pub agent_playbook_auto_approve: bool,
    /// Analyze each Queen proposal against the tape before the owner decides.
    pub agent_playbook_review: bool,
    /// How many names the review tape measures.
    pub agent_playbook_review_coins: usize,
    /// A review that outlives this deadline is `uncertain`, not a hanging
    /// cycle.
    pub agent_playbook_review_deadline_ms: u64,
    pub mode: String,
    pub start_cash: Decimal,
    pub dry_run: bool,
    pub live_ack: Option<String>,
    pub agent_live_ack: Option<String>,
    pub queen_binance_api_key: Option<String>,
    /// The HMAC secret, or the PEM private key when a self-generated key is
    /// configured. `QUEEN_BINANCE_PRIVATE_KEY_PATH` takes precedence.
    pub queen_binance_api_secret: Option<String>,
    /// How `queen_binance_api_secret` is used to sign requests.
    pub binance_api_key_type: ApiKeyType,
    /// Optional path to a PEM private key, kept outside the environment so a
    /// multi-line key can be mounted as a read-only file.
    pub queen_binance_private_key_path: Option<String>,
    pub binance_demo_api_base: Option<String>,
    pub typesafe_api_key: Option<String>,
    pub typesafe_api_base: String,
    pub jev_model: String,
    pub jev_timeout_ms: u64,
    pub laya_base_url: String,
    pub laya_model: String,
    pub laya_timeout_ms: u64,
    pub agent_provider_base_url: Option<String>,
    pub agent_provider_api_key: Option<String>,
    pub agent_provider_model: Option<String>,
    pub agent_provider_timeout_ms: u64,
    /// Base URL of an LM Studio server hosting a System One model. The SDK
    /// appends `/v1/systemone`; do not include it here.
    pub lmstudio_base_url: String,
    /// The model the endpoint answers the System One route with. This server
    /// rejects every model but the one it was started with, so the value is
    /// part of the deployment, not a hint.
    pub lmstudio_model: String,
    /// Per-call timeout. A 0 is clamped to 100 ms by the judge, so every call
    /// fails closed; set a real value for a 2-4B local model.
    pub lmstudio_timeout_ms: u64,
    /// Sent as a bearer token. Blank is the SDK's harmless `local` placeholder,
    /// which is what a local server that checks nothing expects.
    pub lmstudio_api_key: Option<String>,
    pub deep_timeout_ms: u64,
    /// The most output tokens one deep-model step may return. `0` leaves the
    /// field off the request and lets the provider decide. A turn that loops
    /// on one thought is expensive at every step, and the decision JSON is a
    /// few hundred tokens, so a cap costs nothing a real answer needs.
    pub agent_max_output_tokens: u32,
    pub archive_enabled: bool,
    pub archive_retention_days: u64,
    pub agent_trace: bool,
    pub sim_fee_bps: Decimal,
    /// Constant slippage the paper executor charges per side, in basis points.
    pub sim_slip_bps: Decimal,
    pub agent_watchlist: Vec<String>,
    pub agent_watchlist_auto: bool,
    pub agent_watchlist_max: usize,
    pub agent_universe_max: usize,
    pub agent_usd_per_mtok_in: Decimal,
    pub agent_usd_per_mtok_out: Decimal,
    pub deep_api_base: String,
    pub deep_api_key: Option<String>,
    pub news_rss_enabled: bool,
    pub news_rss_ttl_minutes: u64,
    pub news_rss_feeds: Vec<String>,
    /// How often a live engine reconciles its book with the venue.
    pub agent_reconcile_secs: u64,
    /// Webhook for operational alerts. Blank disables them.
    pub alert_webhook_url: Option<String>,
    /// Telegram bot token for operational alerts. Requires the chat id too.
    pub alert_telegram_token: Option<String>,
    /// Telegram chat id for operational alerts. Requires the token too.
    pub alert_telegram_chat_id: Option<String>,
    /// Bearer token for the owner control surface. Unset disables it.
    pub control_token: Option<String>,
    /// Shared REST ceiling, requests per second.
    pub binance_rps: f64,
    /// Enable adaptive learning system that tracks override outcomes and adjusts
    /// parameters automatically over time.
    pub adaptive_learning_enabled: String,
    /// How often (in cycles) to reevaluate and adjust parameters. Minimum 25
    /// cycles between adjustments to avoid overfitting to short-term noise.
    pub adaptive_learning_cycles_between_adjustments: String,
    /// Minimum number of cycles before any parameter adjustment is considered.
    /// This prevents premature adjustments based on insufficient data.
    pub adaptive_min_cycles_before_adjust: String,
    /// Target win rate for Override decisions (as a fraction). System will aim to
    /// maintain Override win rate at or above this target.
    pub adaptive_override_win_rate_target: String,
    /// Target win rate for Admit decisions (as a fraction). System will aim to
    /// maintain Admit win rate at or above this target.
    pub adaptive_admit_win_rate_target: String,
    /// Whether to track actual trade outcomes (outcome_pct) for learning.
    pub adaptive_track_outcomes: String,
    
    // --- Vegaml (embedded laya.Agent with vegaml=True) ---
    /// Enable embedded vegaml perception (default: true when provider=vegaml)
    pub vegaml_enabled: bool,
    /// Model size: "0.8b", "4b", "gemma-1b", or local path
    pub vegaml_model: String,
    /// Optional backbone override (e.g., "Qwen/Qwen3.5-0.8B")
    pub vegaml_backbone: Option<String>,
    /// Path to calibration files (heads.npz, calibration.json, manifest.json)
    pub vegaml_calibration_path: String,
    /// Python executable path for PyO3
    pub vegaml_python_path: String,
    
    // --- Vegaml Continuous Learning ---
    /// Enable continuous learning with laya.Learner
    pub vegaml_learner_enabled: bool,
    /// Working directory for learner state
    pub vegaml_learner_workdir: String,
    /// Minimum examples before learner starts making predictions
    pub vegaml_learner_min_examples: usize,
    
    // --- Vegaml Teacher Escalation (Ollama cloud / vLLM) ---
    /// Enable teacher escalation for uncertain decisions
    pub vegaml_teacher_enabled: bool,
    /// Teacher API base URL (e.g., https://ollama.com/v1)
    pub vegaml_teacher_url: String,
    /// Teacher model name (e.g., gpt-oss:20b)
    pub vegaml_teacher_model: String,
    /// Teacher API key
    pub vegaml_teacher_api_key: String,
    /// Teacher request timeout in milliseconds
    pub vegaml_teacher_timeout_ms: Option<u64>,
    
    // --- Escalation thresholds ---
    /// Trust threshold - if vegaml confidence > this, don't escalate
    pub vegaml_escalation_trust: f64,
    /// Audit rate - fraction of decisions to escalate for audit
    pub vegaml_escalation_audit: f64,
    /// Line threshold - if confidence < this, must escalate
    pub vegaml_escalation_line: f64,
    /// Target precision for escalation decisions
    pub vegaml_escalation_target_precision: f64,
}

fn get(key: &str) -> Option<String> {
    env::var(key).ok().filter(|v| !v.is_empty())
}

fn get_or(key: &str, default: &str) -> String {
    get(key).unwrap_or_else(|| default.to_string())
}

fn parse_or<T>(key: &'static str, default: T) -> Result<T, ConfigError>
where
    T: FromStr,
    T::Err: std::fmt::Display,
{
    match get(key) {
        None => Ok(default),
        Some(raw) => raw.parse().map_err(|e: T::Err| ConfigError::Invalid {
            key,
            value: e.to_string(),
        }),
    }
}

/// Parse an optional venue base URL, refusing anything that is not an absolute
/// `http(s)` URL with a host.
///
/// The base is concatenated with an API path and handed to the HTTP client,
/// which answers a malformed one with a bare `builder error` — a message that
/// names neither the variable nor the value, and arrives only at the first
/// request rather than at boot. A `.env` line meant as a comment
/// (`BINANCE_DEMO_API_BASE= # https://demo-fapi.binance.com`) is exactly such a
/// value: a leading `#` makes the rest data, not a comment. Refuse it here, by
/// name, instead of failing every venue call later.
fn parse_api_base(key: &'static str, raw: &str) -> Result<String, ConfigError> {
    let refuse = || ConfigError::Invalid {
        key,
        value: format!(
            "{raw:?} (expected an absolute http:// or https:// URL, or empty to use the default)"
        ),
    };
    let url = reqwest::Url::parse(raw.trim()).map_err(|_| refuse())?;
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
        return Err(refuse());
    }
    Ok(url.as_str().trim_end_matches('/').to_string())
}

impl Config {
    pub fn from_env() -> Result<Self, ConfigError> {
        let mode = get_or("MODE", "paper");
        let dry_run = parse_or("DRY_RUN", true)?;
        let live_ack = get("LIVE_ACK");
        let agent_live_ack = get("AGENT_LIVE_ACK");

        if mode == "live" {
            if dry_run {
                return Err(ConfigError::Invalid {
                    key: "DRY_RUN",
                    value: "true (must be false when MODE=live)".into(),
                });
            }
            if live_ack.is_none() {
                return Err(ConfigError::Missing("LIVE_ACK"));
            }
            if agent_live_ack.is_none() {
                return Err(ConfigError::Missing("AGENT_LIVE_ACK"));
            }
            if live_ack.as_deref() != Some("I-ACCEPT-REAL-MONEY-RISK") {
                return Err(ConfigError::Invalid {
                    key: "LIVE_ACK",
                    value: "must equal I-ACCEPT-REAL-MONEY-RISK".into(),
                });
            }
            if agent_live_ack.as_deref() != Some("QUEEN-OWNS-THE-DECISION") {
                return Err(ConfigError::Invalid {
                    key: "AGENT_LIVE_ACK",
                    value: "must equal QUEEN-OWNS-THE-DECISION".into(),
                });
            }
        }

        let margin_mode = get_or("MARGIN_MODE", "isolated");
        if margin_mode != "isolated" {
            return Err(ConfigError::Invalid {
                key: "MARGIN_MODE",
                value: "v1 requires isolated".into(),
            });
        }

        let start_cash = parse_or("AUTOBEES_START_CASH", Decimal::from(10_000))?;
        // A weight outside 0..=1 would let the shadow record outweigh the run
        // it is supposed to inform, so it is clamped rather than refused.
        let agent_paper_weight: f64 = parse_or("AGENT_PAPER_WEIGHT", 0.3)?;
        let agent_paper_weight = if agent_paper_weight.is_finite() {
            agent_paper_weight.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let deep_provider = get_or("AGENT_DEEP_PROVIDER", "ollama");
        let deep_api_base =
            get("AGENT_DEEP_API_BASE").unwrap_or_else(|| deep_preset(&deep_provider).to_string());
        // Unset means mainnet; set means the demo venue. Either way the value
        // is checked at boot, because a base the HTTP client cannot parse fails
        // every venue call with an error that names nothing.
        let binance_demo_api_base = match get("BINANCE_DEMO_API_BASE") {
            Some(raw) => Some(parse_api_base("BINANCE_DEMO_API_BASE", &raw)?),
            None => None,
        };

        // Vegaml embedded perception
        let vegaml_enabled = parse_or("VEGAML_ENABLED", true)?;
        let vegaml_model = get_or("VEGAML_MODEL", "0.8b");
        let vegaml_backbone = get("VEGAML_BACKBONE");
        let vegaml_calibration_path = get_or("VEGAML_CALIBRATION_PATH", "./data/vegaml-fit/");
        let vegaml_python_path = get_or("VEGAML_PYTHON_PATH", "/usr/local/bin/python3.11");
        
        // Vegaml continuous learning
        let vegaml_learner_enabled = parse_or("VEGAML_LEARNER_ENABLED", true)?;
        let vegaml_learner_workdir = get_or("VEGAML_LEARNER_WORKDIR", "./data/vegaml-learner/");
        let vegaml_learner_min_examples = parse_or("VEGAML_LEARNER_MIN_EXAMPLES", 10)?;
        
        // Vegaml teacher escalation
        let vegaml_teacher_enabled = parse_or("VEGAML_TEACHER_ENABLED", true)?;
        let vegaml_teacher_url = get_or("VEGAML_TEACHER_URL", "https://ollama.com/v1");
        let vegaml_teacher_model = get_or("VEGAML_TEACHER_MODEL", "gpt-oss:20b");
        let vegaml_teacher_api_key = get_or("VEGAML_TEACHER_API_KEY", "");
        let vegaml_teacher_timeout_ms = parse_or("VEGAML_TEACHER_TIMEOUT_MS", 30_000).ok();
        
        // Escalation thresholds
        let vegaml_escalation_trust = parse_or("VEGAML_ESCALATION_TRUST", 0.95)?;
        let vegaml_escalation_audit = parse_or("VEGAML_ESCALATION_AUDIT", 0.05)?;
        let vegaml_escalation_line = parse_or("VEGAML_ESCALATION_LINE", 0.80)?;
        let vegaml_escalation_target_precision = parse_or("VEGAML_ESCALATION_TARGET_PRECISION", 0.95)?;

        Ok(Self {
            exchange: get_or("EXCHANGE", "binance"),
            margin_mode,
            agent_enabled: parse_or("AGENT_ENABLED", false)?,
            agent_provider: get_or("AGENT_PROVIDER", "vegaml"),
            agent_deep_provider: deep_provider,
            agent_deep_model: get_or("AGENT_DEEP_MODEL", "deepseek-v4.1-flash"),
            agent_deep_temperature: match get("AGENT_DEEP_TEMPERATURE") {
                Some(raw) => parse_deep_temperature(&raw)?,
                None => DEFAULT_DEEP_TEMPERATURE,
            },
            reasoning_effort: match get("REASONING_EFFORT") {
                Some(raw) => parse_reasoning_effort(&raw)?,
                None => ReasoningEffort::default(),
            },
            agent_daily_usd_cap: parse_or("AGENT_DAILY_USD_CAP", Decimal::from(2))?,
            agent_max_steps: parse_or("AGENT_MAX_STEPS", 10)?,
            agent_max_positions: parse_or("AGENT_MAX_POSITIONS", 10)?,
            agent_correlation_cap: parse_or("AGENT_CORRELATION_CAP", true)?,
            agent_short_fade_veto: parse_or("AGENT_SHORT_FADE_VETO", true)?,
            agent_cost_ratio_max: parse_or("AGENT_COST_RATIO_MAX", Decimal::new(35, 2))?,
            agent_taker_bps: parse_or("AGENT_TAKER_BPS", 5.0)?,
            agent_slip_bps: parse_or("AGENT_SLIP_BPS", 2.0)?,
            agent_funding_bps: parse_or("AGENT_FUNDING_BPS", 1.0)?,
            agent_trigger_candle: get_or("AGENT_TRIGGER_CANDLE", "15m"),
            agent_tick_secs: parse_or("AGENT_TICK_SECS", 10)?,
            agent_move_atr: parse_or("AGENT_MOVE_ATR", 1.0)?,
            agent_stop_proximity_atr: parse_or("AGENT_STOP_PROXIMITY_ATR", 0.3)?,
            agent_protection_max_mark_age_secs: parse_or(
                "AGENT_PROTECTION_MAX_MARK_AGE_SECS",
                120,
            )?,
            agent_allow_protection_widen: parse_or("AGENT_ALLOW_PROTECTION_WIDEN", false)?,
            agent_review_min: parse_or("AGENT_REVIEW_MIN", 60)?,
            agent_context_tokens: parse_or("AGENT_CONTEXT_TOKENS", 4000)?,
            agent_request_tokens: parse_or("AGENT_REQUEST_TOKENS", 8000)?,
            agent_perception_gate: parse_or("AGENT_PERCEPTION_GATE", 0.7)?,
            agent_perception_coins: parse_or("AGENT_PERCEPTION_COINS", 6)?,
            agent_perception_headlines: parse_or("AGENT_PERCEPTION_HEADLINES", 12)?,
            agent_perception_v2: parse_or("AGENT_PERCEPTION_V2", false)?,
            agent_playbook_review_deadline_ms: parse_or(
                "AGENT_PLAYBOOK_REVIEW_DEADLINE_MS",
                PLAYBOOK_REVIEW_DEADLINE_MS,
            )?,
            agent_evolve_trades: parse_or("AGENT_EVOLVE_TRADES", 50)?,
            agent_evolve_min_trades: parse_or("AGENT_EVOLVE_MIN_TRADES", 10)?,
            agent_shadow_trades: parse_or("AGENT_SHADOW_TRADES", 25)?,
            agent_supersede_brier: parse_or("AGENT_SUPERSEDE_BRIER", 0.35)?,
            agent_supersede_min_samples: parse_or("AGENT_SUPERSEDE_MIN_SAMPLES", 5)?,
            agent_enforce_take_profit: parse_or("AGENT_ENFORCE_TAKE_PROFIT", false)?,
            agent_min_profit_r: parse_or("AGENT_MIN_PROFIT_R", 0.0)?,
            agent_queen_close: parse_or("AGENT_QUEEN_CLOSE", true)?,
            agent_protect_min_atr: parse_or("AGENT_PROTECT_MIN_ATR", 0.0)?,
            agent_protect_min_pct: parse_or("AGENT_PROTECT_MIN_PCT", 0.0)?,
            agent_stale_bars: parse_or("AGENT_STALE_BARS", 8)?,
            agent_paper_weight,
            agent_playbook_auto_approve: parse_or("AGENT_PLAYBOOK_AUTO_APPROVE", false)?,
            agent_playbook_review: parse_or("AGENT_PLAYBOOK_REVIEW", true)?,
            agent_playbook_review_coins: parse_or("AGENT_PLAYBOOK_REVIEW_COINS", 10)?,
            mode,
            start_cash,
            dry_run,
            live_ack,
            agent_live_ack,
            queen_binance_api_key: get("QUEEN_BINANCE_API_KEY"),
            queen_binance_api_secret: get("QUEEN_BINANCE_API_SECRET"),
            binance_api_key_type: match get("QUEEN_BINANCE_API_KEY_TYPE") {
                None => ApiKeyType::Auto,
                Some(raw) => ApiKeyType::parse(&raw).ok_or_else(|| ConfigError::Invalid {
                    key: "QUEEN_BINANCE_API_KEY_TYPE",
                    value: format!("{raw} (expected one of: {})", ApiKeyType::NAMES),
                })?,
            },
            queen_binance_private_key_path: get("QUEEN_BINANCE_PRIVATE_KEY_PATH"),
            binance_demo_api_base,
            typesafe_api_key: get("TYPESAFE_API_KEY").or_else(|| get("LAYA_API_KEY")),
            typesafe_api_base: get_or("TYPESAFE_API_BASE", "https://api.typesafe.ai"),
            jev_model: get_or("JEV_MODEL", "jev-latest"),
            jev_timeout_ms: parse_or("JEV_TIMEOUT_MS", 2_000)?,
            laya_base_url: get_or("LAYA_BASE_URL", "http://127.0.0.1:8000"),
            laya_model: get_or("LAYA_MODEL", "laya-beebots-futures"),
            laya_timeout_ms: parse_or("LAYA_TIMEOUT_MS", 2_000)?,
            agent_provider_base_url: get("AGENT_PROVIDER_BASE_URL"),
            agent_provider_api_key: get("AGENT_PROVIDER_API_KEY"),
            agent_provider_model: get("AGENT_PROVIDER_MODEL"),
            agent_provider_timeout_ms: parse_or("AGENT_PROVIDER_TIMEOUT_MS", 2_000)?,
            lmstudio_base_url: get_or("LMSTUDIO_BASE_URL", "http://127.0.0.1:1234"),
            lmstudio_model: get_or("LMSTUDIO_MODEL", "laya-beebots-futures"),
            lmstudio_timeout_ms: parse_or("LMSTUDIO_TIMEOUT_MS", 10_000)?,
            lmstudio_api_key: get("LMSTUDIO_API_KEY"),
            
            deep_timeout_ms: parse_or("AGENT_DEEP_TIMEOUT_MS", 45_000)?,
            agent_max_output_tokens: parse_or("AGENT_MAX_OUTPUT_TOKENS", 2_048)?,
            archive_enabled: parse_or("ARCHIVE_MARKET", true)?,
            archive_retention_days: parse_or("ARCHIVE_RETENTION_DAYS", 365)?,
            agent_trace: parse_or("AGENT_TRACE", false)?,
            sim_fee_bps: parse_or("SIM_FEE_BPS", Decimal::from(4))?,
            sim_slip_bps: parse_or("SIM_SLIP_BPS", Decimal::from(2))?,
            agent_usd_per_mtok_in: parse_or("AGENT_USD_PER_MTOK_IN", Decimal::ZERO)?,
            agent_usd_per_mtok_out: parse_or("AGENT_USD_PER_MTOK_OUT", Decimal::ZERO)?,
            agent_watchlist: get_or("AGENT_WATCHLIST", "BTCUSDT,ETHUSDT")
                .split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
                .collect(),
            agent_watchlist_auto: parse_or("AGENT_WATCHLIST_AUTO", false)?,
            agent_watchlist_max: parse_or("AGENT_WATCHLIST_MAX", 0)?,
            agent_universe_max: parse_or("AGENT_UNIVERSE_MAX", 0)?,
            deep_api_base,
            deep_api_key: get("AGENT_DEEP_API_KEY"),
            news_rss_enabled: parse_or("NEWS_RSS_ENABLED", true)?,
            news_rss_ttl_minutes: parse_or("NEWS_RSS_TTL_MINUTES", 45)?,
            news_rss_feeds: get_or(
                "NEWS_RSS_FEEDS",
                concat!(
                    "https://www.coindesk.com/arc/outboundfeeds/rss,",
                    "https://www.theblock.co/rss.xml,",
                    "https://decrypt.co/rss,",
                    "https://coingape.com/feed/,",
                    "https://cryptobriefing.com/feed/,",
                    "https://www.newsbtc.com/feed/,",
                    "https://ambcrypto.com/feed/,",
                    "https://cryptopotato.com/feed/,",
                    "https://beincrypto.com/feed/,",
                    "https://u.today/rss,",
                    "https://cointelegraph.com/rss",
                ),
            )
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .collect(),
            agent_reconcile_secs: parse_or("AGENT_RECONCILE_SECS", 300)?,
            alert_webhook_url: get("ALERT_WEBHOOK_URL"),
            alert_telegram_token: get("ALERT_TELEGRAM_BOT_TOKEN"),
            alert_telegram_chat_id: get("ALERT_TELEGRAM_CHAT_ID"),
            control_token: get("CONTROL_TOKEN"),
            binance_rps: parse_or("BINANCE_RPS", 20.0)?,
            // Vegaml embedded perception
            vegaml_enabled,
            vegaml_model,
            vegaml_backbone,
            vegaml_calibration_path,
            vegaml_python_path,
            vegaml_learner_enabled,
            vegaml_learner_workdir,
            vegaml_learner_min_examples,
            vegaml_teacher_enabled,
            vegaml_teacher_url,
            vegaml_teacher_model,
            vegaml_teacher_api_key,
            vegaml_teacher_timeout_ms,
            vegaml_escalation_trust,
            vegaml_escalation_audit,
            vegaml_escalation_line,
            vegaml_escalation_target_precision,
            // Adaptive override learning settings
            adaptive_learning_enabled: parse_or("ADAPTIVE_LEARNING_ENABLED", String::from("true"))?,
            adaptive_learning_cycles_between_adjustments: parse_or(
                "ADAPTIVE_LEARNING_CYCLES_BETWEEN_ADJUSTMENTS",
                String::from("25"),
            )?,
            adaptive_min_cycles_before_adjust: parse_or(
                "ADAPTIVE_MIN_CYCLES_BEFORE_ADJUST",
                String::from("50"),
            )?,
            adaptive_override_win_rate_target: parse_or(
                "ADAPTIVE_OVERRIDE_WIN_RATE_TARGET",
                String::from("0.60"),
            )?,
            adaptive_admit_win_rate_target: parse_or(
                "ADAPTIVE_ADMIT_WIN_RATE_TARGET",
                String::from("0.65"),
            )?,
            adaptive_track_outcomes: parse_or("ADAPTIVE_TRACK_OUTCOMES", String::from("true"))?,
        })
    }
}

impl Config {
    /// The configured watchlist, capped by `AGENT_WATCHLIST_MAX` (0 = no cap).
    pub fn watchlist(&self) -> Vec<String> {
        capped_watchlist(self.agent_watchlist.clone(), self.agent_watchlist_max)
    }
}

/// Keep only USDT-quoted symbols, then the first `max` (0 = no cap).
fn capped_watchlist(mut list: Vec<String>, max: usize) -> Vec<String> {
    list.retain(|symbol| is_usdt_pair(symbol));
    if max > 0 {
        list.truncate(max);
    }
    list
}

/// Base URL presets for OpenAI-compatible chat providers.
fn deep_preset(provider: &str) -> &'static str {
    match provider {
        "ollama-cloud" => "https://ollama.com/v1",
        "openrouter" => "https://openrouter.ai/api/v1",
        "opencode" | "opencode-go" => "https://opencode.ai/zen/go/v1",
        // ollama, local, other, none
        _ => "http://localhost:11434/v1",
    }
}

#[cfg(test)]
mod tests {
    use super::{
        ReasoningEffort, capped_watchlist, parse_api_base, parse_deep_temperature,
        parse_reasoning_effort,
    };

    fn list(items: &[&str]) -> Vec<String> {
        items.iter().map(ToString::to_string).collect()
    }

    #[test]
    fn watchlist_cap_keeps_the_first_symbols() {
        assert_eq!(
            capped_watchlist(list(&["BTCUSDT", "ETHUSDT", "SOLUSDT"]), 2),
            list(&["BTCUSDT", "ETHUSDT"])
        );
    }

    #[test]
    fn watchlist_cap_zero_keeps_everything() {
        assert_eq!(
            capped_watchlist(list(&["BTCUSDT", "ETHUSDT"]), 0),
            list(&["BTCUSDT", "ETHUSDT"])
        );
    }

    #[test]
    fn watchlist_keeps_only_usdt_quoted_pairs() {
        assert_eq!(
            capped_watchlist(
                list(&["BTCUSDT", "BTCUSDC", "ETHUSDT", "ETHUSDC", "QUSDT"]),
                0
            ),
            list(&["BTCUSDT", "ETHUSDT", "QUSDT"])
        );
    }

    #[test]
    fn the_effort_levels_parse_to_their_wire_values() {
        assert_eq!(
            parse_reasoning_effort("none")
                .expect("none parses")
                .wire_value(),
            Some("none")
        );
        assert_eq!(
            parse_reasoning_effort("low")
                .expect("low parses")
                .wire_value(),
            Some("low")
        );
        assert_eq!(
            parse_reasoning_effort("medium")
                .expect("medium parses")
                .wire_value(),
            Some("medium")
        );
        assert_eq!(
            parse_reasoning_effort("high")
                .expect("high parses")
                .wire_value(),
            Some("high")
        );
    }

    #[test]
    fn the_effort_level_ignores_case_and_surrounding_space() {
        assert_eq!(
            parse_reasoning_effort("  HIGH  ").expect("high parses"),
            ReasoningEffort::High
        );
    }

    #[test]
    fn the_provider_default_omits_the_field() {
        // The default must leave the parameter out of the request so the
        // provider applies the model's own default.
        assert_eq!(ReasoningEffort::default().wire_value(), None);
        assert_eq!(ReasoningEffort::Provider.wire_value(), None);
    }

    #[test]
    fn an_unknown_effort_level_is_refused_with_the_allowed_ones() {
        let err = parse_reasoning_effort("ultra").expect_err("ultra is not a level");
        let message = err.to_string();
        assert!(message.contains("REASONING_EFFORT"), "{message}");
        for level in ["none", "low", "medium", "high"] {
            assert!(message.contains(level), "{message} must name {level}");
        }
    }

    #[test]
    fn a_low_temperature_parses() {
        assert!((parse_deep_temperature("0.2").expect("0.2 parses") - 0.2).abs() < f64::EPSILON);
        assert!((parse_deep_temperature(" 0.1 ").expect("0.1 parses") - 0.1).abs() < f64::EPSILON);
    }

    #[test]
    fn a_temperature_outside_the_provider_range_is_refused() {
        for raw in ["-0.1", "2.1", "NaN", "infinity"] {
            let err = parse_deep_temperature(raw).expect_err("out of range");
            let message = err.to_string();
            assert!(message.contains("AGENT_DEEP_TEMPERATURE"), "{message}");
            assert!(message.contains("0.0 to 2.0"), "{message}");
        }
    }

    #[test]
    fn a_non_numeric_temperature_is_refused() {
        let err = parse_deep_temperature("warm").expect_err("warm is not a number");
        let message = err.to_string();
        assert!(message.contains("AGENT_DEEP_TEMPERATURE"), "{message}");
    }

    #[test]
    fn a_venue_base_url_must_be_absolute() {
        // The trailing slash `Url` adds is trimmed so the caller can append a
        // path without doubling it.
        assert_eq!(
            parse_api_base("BINANCE_DEMO_API_BASE", "https://demo-fapi.binance.com")
                .expect("absolute https URL"),
            "https://demo-fapi.binance.com"
        );
        assert_eq!(
            parse_api_base("BINANCE_DEMO_API_BASE", "  http://127.0.0.1:8080/  ")
                .expect("absolute http URL"),
            "http://127.0.0.1:8080"
        );
    }

    #[test]
    fn a_commented_placeholder_is_not_a_venue_base_url() {
        // `BINANCE_DEMO_API_BASE= # https://demo-fapi.binance.com` reaches the
        // process as the literal comment, because a `.env` value that starts
        // with `#` is data, not a comment. Handed to the HTTP client it is a
        // relative URL and every venue request dies as a bare `builder error`
        // that names neither the variable nor the value.
        for raw in [
            "# https://demo-fapi.binance.com",
            "demo-fapi.binance.com",
            "ftp://demo-fapi.binance.com",
            "https://",
            "",
        ] {
            let err = parse_api_base("BINANCE_DEMO_API_BASE", raw).expect_err(raw);
            let message = err.to_string();
            assert!(message.contains("BINANCE_DEMO_API_BASE"), "{message}");
            assert!(message.contains("http"), "{message}");
        }
    }
}
