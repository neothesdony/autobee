//! Teacher escalation for vegaml (Ollama cloud / vLLM-compatible)

use std::collections::HashMap;
use serde::{Deserialize, Serialize};
use crate::agent::perception::{ChoiceOutcome, ScoreOutcome, NoulAsk};
use crate::agent::labels::ChoiceOption;
use crate::config::Config;
use rand::RngExt;

/// Teacher model for escalation
pub struct VegamlTeacher {
    client: reqwest::Client,
    base_url: String,
    model: String,
    api_key: Option<String>,
    timeout_ms: u64,
}

/// Escalation thresholds
#[derive(Debug, Clone)]
pub struct EscalationConfig {
    /// Trust threshold - if model confidence > this, don't escalate
    pub trust_threshold: f64,
    /// Audit rate - fraction of decisions to escalate for audit
    pub audit_rate: f64,
    /// Line threshold - if confidence < this, must escalate
    pub line_threshold: f64,
    /// Target precision for escalation decisions
    pub target_precision: f64,
}

impl Default for EscalationConfig {
    fn default() -> Self {
        Self {
            trust_threshold: 0.95,
            audit_rate: 0.05,
            line_threshold: 0.80,
            target_precision: 0.95,
        }
    }
}

impl VegamlTeacher {
    /// Create a new VegamlTeacher from config
    pub fn new(cfg: &Config) -> Option<Self> {
        if !cfg.vegaml_teacher_enabled {
            return None;
        }
        
        let base_url = cfg.vegaml_teacher_url.clone();
        let model = cfg.vegaml_teacher_model.clone();
        let api_key = if cfg.vegaml_teacher_api_key.is_empty() { None } else { Some(cfg.vegaml_teacher_api_key.clone()) };
        let timeout_ms = cfg.vegaml_teacher_timeout_ms.unwrap_or(30_000);
        
        let client = reqwest::Client::builder()
            .timeout(std::time::Duration::from_millis(timeout_ms))
            .build()
            .ok()?;
        
        Some(Self {
            client,
            base_url,
            model,
            api_key,
            timeout_ms,
        })
    }
    
    /// Escalate a decision to the teacher model
    pub async fn escalate_noul(&self, state: &str, asks: &[NoulAsk]) -> Result<HashMap<String, f64>, String> {
        let prompt = self.build_noul_prompt(state, asks);
        let response = self.call_teacher(&prompt).await?;
        self.parse_noul_response(&response, asks)
    }
    
    /// Escalate a choice decision
    pub async fn escalate_choice(&self, state: &str, instructions: &str, options: &[ChoiceOption<'_>]) -> Result<ChoiceOutcome, String> {
        let prompt = self.build_choice_prompt(state, instructions, options);
        let response = self.call_teacher(&prompt).await?;
        self.parse_choice_response(&response, options)
    }
    
    /// Escalate a score decision
    pub async fn escalate_score(&self, state: &str, instructions: &str, levels: &[&str]) -> Result<ScoreOutcome, String> {
        let prompt = self.build_score_prompt(state, instructions, levels);
        let response = self.call_teacher(&prompt).await?;
        self.parse_score_response(&response, levels.len())
    }
    
    fn build_noul_prompt(&self, state: &str, asks: &[NoulAsk]) -> String {
        let mut prompt = String::new();
        prompt.push_str("You are a trading perception model. Given the market state, provide probability estimates for each question.\n\n");
        prompt.push_str("STATE:\n");
        prompt.push_str(state);
        prompt.push_str("\n\nQUESTIONS:\n");
        
        for ask in asks {
            let label = match ask.name.as_str() {
                "direction_1h" => "1h direction (60 min horizon)",
                "direction_5m" => "5m direction (5 min horizon)",
                "direction_1m" => "1m direction (1 min horizon)",
                _ => &ask.name,
            };
            prompt.push_str(&format!("- {}: What is the probability of LONG vs SHORT?\n", label));
        }
        
        prompt.push_str("\nReturn JSON: {\"probabilities\": {\"question_name\": 0.0-1.0}}\n");
        prompt
    }
    
    fn build_choice_prompt(&self, state: &str, instructions: &str, options: &[ChoiceOption<'_>]) -> String {
        let mut prompt = String::new();
        prompt.push_str("You are a trading perception model. Choose the best option.\n\n");
        prompt.push_str("STATE:\n");
        prompt.push_str(state);
        prompt.push_str("\n\n");
        prompt.push_str(instructions);
        prompt.push_str("\n\nOPTIONS:\n");
        
        for opt in options {
            prompt.push_str(&format!("- {}\n", opt.label));
        }
        
        prompt.push_str("\nReturn JSON: {\"choice\": \"OPTION\", \"confidence\": 0.0-1.0, \"probabilities\": {\"OPTION\": 0.0-1.0}}\n");
        prompt
    }
    
    fn build_score_prompt(&self, state: &str, instructions: &str, levels: &[&str]) -> String {
        let mut prompt = String::new();
        prompt.push_str("You are a trading perception model. Rate the confidence level.\n\n");
        prompt.push_str("STATE:\n");
        prompt.push_str(state);
        prompt.push_str("\n\n");
        prompt.push_str(instructions);
        prompt.push_str("\n\nLEVELS:\n");
        
        for level in levels {
            prompt.push_str(&format!("- {}\n", level));
        }
        
        prompt.push_str("\nReturn JSON: {\"probabilities\": [0.0-1.0, ...]}\n");
        prompt
    }
    
    async fn call_teacher(&self, prompt: &str) -> Result<String, String> {
        #[derive(Serialize)]
        struct ChatRequest {
            model: String,
            messages: Vec<ChatMessage>,
            temperature: f32,
            max_tokens: usize,
        }
        
        #[derive(Serialize)]
        struct ChatMessage {
            role: String,
            content: String,
        }
        
        let request = ChatRequest {
            model: self.model.clone(),
            messages: vec![
                ChatMessage { role: "system".to_string(), content: "You are a precise trading perception model. Return only valid JSON.".to_string() },
                ChatMessage { role: "user".to_string(), content: prompt.to_string() },
            ],
            temperature: 0.1,
            max_tokens: 512,
        };
        
        let mut req = self.client
            .post(format!("{}/v1/chat/completions", self.base_url))
            .json(&request);
        
        if let Some(key) = &self.api_key {
            req = req.bearer_auth(key);
        }
        
        let response = req.send().await
            .map_err(|e| format!("Teacher request failed: {}", e))?;
        
        if !response.status().is_success() {
            let err = response.text().await.unwrap_or_default();
            return Err(format!("Teacher API error: {}", err));
        }
        
        #[derive(Deserialize)]
        struct ChatResponse {
            choices: Vec<ChatChoice>,
        }
        
        #[derive(Deserialize)]
        struct ChatChoice {
            message: TeacherChatMessage,
        }
        
        #[derive(Deserialize)]
        struct TeacherChatMessage {
            content: String,
        }
        
        let chat_resp: ChatResponse = response.json().await
            .map_err(|e| format!("Failed to parse teacher response: {}", e))?;
        
        chat_resp.choices.first()
            .map(|c| c.message.content.clone())
            .ok_or_else(|| "Empty teacher response".to_string())
    }
    
    fn parse_noul_response(&self, response: &str, asks: &[NoulAsk]) -> Result<HashMap<String, f64>, String> {
        #[derive(Deserialize)]
        struct NoulResponse {
            probabilities: HashMap<String, f64>,
        }
        
        let parsed: NoulResponse = serde_json::from_str(response)
            .map_err(|e| format!("Failed to parse teacher noul response: {}", e))?;
        
        // Map teacher response keys to ask names
        let mut result = HashMap::new();
        for (i, ask) in asks.iter().enumerate() {
            let key = match ask.name.as_str() {
                "direction_1h" => "direction_1h",
                "direction_5m" => "direction_5m",
                "direction_1m" => "direction_1m",
                _ => &ask.name,
            };
            if let Some(&p) = parsed.probabilities.get(key) {
                result.insert(key.to_string(), p.clamp(0.0, 1.0));
            } else if let Some(&p) = parsed.probabilities.values().nth(i) {
                result.insert(key.to_string(), p.clamp(0.0, 1.0));
            } else {
                result.insert(key.to_string(), 0.5);
            }
        }
        
        Ok(result)
    }
    
    fn parse_choice_response(&self, response: &str, options: &[ChoiceOption<'_>]) -> Result<ChoiceOutcome, String> {
        #[derive(Deserialize)]
        struct ChoiceResponse {
            choice: String,
            confidence: Option<f64>,
            probabilities: Option<HashMap<String, f64>>,
        }
        
        let parsed: ChoiceResponse = serde_json::from_str(response)
            .map_err(|e| format!("Failed to parse teacher choice response: {}", e))?;
        
        let valid_labels: Vec<&str> = options.iter().map(|o| o.label).collect();
        if !valid_labels.contains(&parsed.choice.as_str()) {
            return Err(format!("Invalid choice from teacher: {}", parsed.choice));
        }
        
        let probs = parsed.probabilities.unwrap_or_else(|| {
            let mut p = HashMap::new();
            p.insert(parsed.choice.clone(), 1.0);
            p
        });
        
        Ok(crate::agent::perception::ChoiceOutcome {
            label: parsed.choice,
            confidence: parsed.confidence.unwrap_or(0.5),
            probabilities: probs,
        })
    }
    
    fn parse_score_response(&self, response: &str, n_levels: usize) -> Result<crate::agent::perception::ScoreOutcome, String> {
        #[derive(Deserialize)]
        struct ScoreResponse {
            probabilities: Vec<f64>,
        }
        
        let parsed: ScoreResponse = serde_json::from_str(response)
            .map_err(|e| format!("Failed to parse teacher score response: {}", e))?;
        
        let mut probs = parsed.probabilities;
        probs.resize(n_levels, 0.0);
        let sum: f64 = probs.iter().sum();
        if sum > 0.0 {
            probs.iter_mut().for_each(|p| *p /= sum);
        }
        
        Ok(crate::agent::perception::ScoreOutcome { probabilities: probs })
    }
}

/// Escalation decision
#[derive(Debug, Clone, Copy)]
pub enum EscalationDecision {
    /// Use vegaml's prediction
    UseLocal,
    /// Escalate to teacher
    Escalate,
    /// Escalate for audit (teacher reviews but local is used)
    Audit,
}

/// Decide whether to escalate based on confidence and thresholds
pub fn should_escalate(
    local_confidence: f64,
    config: &EscalationConfig,
    rng: &mut impl rand::Rng,
) -> EscalationDecision {
    // If confidence is above trust threshold, use local
    if local_confidence >= config.trust_threshold {
        return EscalationDecision::UseLocal;
    }
    
    // If confidence is below line threshold, must escalate
    if local_confidence <= config.line_threshold {
        return EscalationDecision::Escalate;
    }
    
    // In the middle zone, audit at configured rate
    if rng.random::<f64>() < config.audit_rate {
        EscalationDecision::Audit
    } else {
        EscalationDecision::UseLocal
    }
}