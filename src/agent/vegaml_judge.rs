//! Embedded vegaml judge via PyO3 (laya.Agent with vegaml=True)

use std::collections::HashMap;

use crate::agent::perception::{Judge, NoulOutcome, ChoiceOutcome, ScoreOutcome};
use crate::agent::labels::ChoiceOption;
use crate::agent::vegaml_py::{VegamlAgent, VegamlQuestion};
use crate::agent::vegaml_questions::VegamlQuestions;
use crate::config::Config;
use async_trait::async_trait;

/// VegamlJudge - in-process perception judge using laya.Agent(vegaml=True)
pub struct VegamlJudge {
    agent: VegamlAgent,
    questions: VegamlQuestions,
}

impl VegamlJudge {
    /// Create a new VegamlJudge from config
    pub fn new(cfg: &Config) -> Result<Self, String> {
        let model = cfg.vegaml_model.clone();
        let backbone = cfg.vegaml_backbone.clone();
        let calibration_path = cfg.vegaml_calibration_path.clone();
        let python_path = cfg.vegaml_python_path.clone();
        
        let agent = VegamlAgent::new(
            &model,
            backbone.as_deref(),
            Some(calibration_path.as_str()),
            Some(python_path.as_str()),
        )
            .map_err(|e| format!("Failed to create vegaml agent: {}", e))?;
        
        Ok(Self {
            agent,
            questions: VegamlQuestions::new(),
        })
    }
    
    /// Create a new VegamlJudge directly from environment variables
    pub fn from_env() -> Result<Self, String> {
        let model = std::env::var("VEGAML_MODEL").unwrap_or_else(|_| "0.8b".into());
        let backbone = std::env::var("VEGAML_BACKBONE").ok();
        let calibration_path = std::env::var("VEGAML_CALIBRATION_PATH").ok();
        let python_path = std::env::var("VEGAML_PYTHON_PATH").ok();
        
        let agent = VegamlAgent::new(&model, backbone.as_deref(), calibration_path.as_deref(), python_path.as_deref())
            .map_err(|e| format!("Failed to create vegaml agent: {}", e))?;
        
        Ok(Self {
            agent,
            questions: VegamlQuestions::new(),
        })
    }
    
    /// Get all questions for learner initialization
    pub fn all_questions(&self) -> Vec<VegamlQuestion> {
        self.questions.all_questions()
    }
    
    /// Predict answers for multiple questions
    fn predict(&self, state: &str, questions: &HashMap<String, VegamlQuestion>) -> Result<HashMap<String, serde_json::Value>, String> {
        self.agent.predict(state, questions)
            .map_err(|e| format!("Vegaml prediction failed: {}", e))
    }
    
    /// Extract noul probability from answer
    fn extract_noul(answer: &serde_json::Value) -> Result<f64, String> {
        answer.get("noul")
            .and_then(|v| v.as_f64())
            .ok_or_else(|| "Missing or invalid noul in answer".to_string())
    }
    
    /// Extract choice answer from answer
    fn extract_choice(answer: &serde_json::Value) -> Result<(String, f64, HashMap<String, f64>), String> {
        let label = answer.get("choice")
            .and_then(|v| v.as_str())
            .ok_or_else(|| "Missing choice in answer".to_string())?;
        
        let confidence = answer.get("answer_confidence")
            .or_else(|| answer.get("confidence"))
            .and_then(|v| v.as_f64())
            .unwrap_or(0.5);
        
        let probs = answer.get("probabilities")
            .and_then(|v| v.as_object())
            .map(|obj| {
                obj.iter()
                    .filter_map(|(k, v)| v.as_f64().map(|f| (k.clone(), f)))
                    .collect()
            })
            .unwrap_or_default();
        
        Ok((label.to_string(), confidence, probs))
    }
    
    /// Extract score probabilities from answer
    fn extract_score(answer: &serde_json::Value, n_levels: usize) -> Result<Vec<f64>, String> {
        let probs = answer.get("probabilities")
            .and_then(|v| v.as_array())
            .ok_or_else(|| "Missing probabilities in score answer".to_string())?;
        
        let mut result = Vec::with_capacity(n_levels);
        for i in 0..n_levels {
            let p = probs.get(i).and_then(|v| v.as_f64()).unwrap_or(0.0);
            result.push(p);
        }
        
        Ok(result)
    }
}

#[async_trait]
impl Judge for VegamlJudge {
    async fn noul(&self, state: &str, instructions: &str) -> Result<NoulOutcome, String> {
        let question = self.questions.noul_from_instructions(instructions);
        let questions = [(question.name.clone(), question.clone())].into_iter().collect();
        
        let answers = self.predict(state, &questions)?;
        let answer = answers.get(&question.name).ok_or("Missing noul answer")?;
        
        let p = Self::extract_noul(answer)?;
        Ok(NoulOutcome { p })
    }
    
    async fn choice(&self, state: &str, instructions: &str, options: &[ChoiceOption<'_>]) -> Result<ChoiceOutcome, String> {
        let question = self.questions.choice_from_instructions_and_options(instructions, options);
        let answers = self.predict(state, &[(question.name.clone(), question.clone())].into_iter().collect())?;
        
        let answer = answers.get(&question.name).ok_or("Missing choice answer")?;
        let (label, confidence, probs) = Self::extract_choice(answer)?;
        
        Ok(ChoiceOutcome { label, confidence, probabilities: probs })
    }
    
    async fn score(&self, state: &str, instructions: &str, levels: &[&str]) -> Result<ScoreOutcome, String> {
        let question = self.questions.score_from_instructions_and_levels(instructions, levels);
        let q_name = question.name.clone();
        let questions = [(question.name.clone(), question.clone())].into_iter().collect();
        
        let answers = self.predict(state, &questions)?;
        let answer = answers.get(&q_name).ok_or("Missing score answer")?;
        
        let probabilities = Self::extract_score(answer, levels.len())?;
        
        Ok(ScoreOutcome { probabilities })
    }
}

impl Clone for VegamlJudge {
    fn clone(&self) -> Self {
        // Clone by creating a new reference to the same Python agent
        // Note: This requires the Python agent to be thread-safe
        Self {
            agent: self.agent.clone(),
            questions: self.questions.clone(),
        }
    }
}