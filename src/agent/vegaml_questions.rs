//! Vegaml question definitions for perception tasks

use crate::agent::perception::{NoulAsk};
use crate::agent::labels::{ChoiceOption};
use crate::agent::vegaml_py::VegamlQuestion;
use std::collections::HashMap;

/// Pre-built question templates for vegaml perception
#[derive(Clone)]
pub struct VegamlQuestions {
    noul_questions: HashMap<String, VegamlQuestion>,
    choice_questions: HashMap<String, VegamlQuestion>,
    score_questions: HashMap<String, VegamlQuestion>,
}

impl VegamlQuestions {
    pub fn new() -> Self {
        let mut noul_questions = HashMap::new();
        let mut choice_questions = HashMap::new();
        let mut score_questions = HashMap::new();
        
        // Noul questions for each contract ask
        // The questions are keyed by the ask name
        
        // Build noul questions from the standard asks
        let noul_asks = vec![
            ("direction_1h", "Where is price likely to be in 60 minutes?", vec!["LONG", "SHORT", "HOLD"]),
            ("direction_5m", "Where is price likely to be in 5 minutes?", vec!["LONG", "SHORT", "HOLD"]),
            ("direction_1m", "Where is price likely to be in 1 minute?", vec!["LONG", "SHORT", "HOLD"]),
        ];
        
        for (name, instructions, _options) in noul_asks {
            let question = VegamlQuestion {
                name: name.to_string(),
                question: serde_json::json!({
                    "type": "noul",
                    "instructions": instructions,
                    "criteria": {}
                }),
            };
            noul_questions.insert(name.to_string(), question);
        }
        
        // Build choice questions for contract asks
        let choice_asks = vec![
            ("direction_1h", "Which direction will price move in 60 minutes?", vec!["LONG", "SHORT", "HOLD"]),
            ("direction_5m", "Which direction will price move in 5 minutes?", vec!["LONG", "SHORT", "HOLD"]),
            ("direction_1m", "Which direction will price move in 1 minute?", vec!["LONG", "SHORT", "HOLD"]),
        ];
        
        for (name, instructions, options) in choice_asks {
            let question = VegamlQuestion {
                name: name.to_string(),
                question: serde_json::json!({
                    "type": "choice",
                    "instructions": instructions,
                    "options": options
                }),
            };
            choice_questions.insert(name.to_string(), question);
        }
        
        // Build score questions for confidence levels
        let score_asks = vec![
            ("confidence_1h", "How confident are you in the 1h direction?", vec!["Very Low", "Low", "Medium", "High", "Very High"]),
            ("confidence_5m", "How confident are you in the 5m direction?", vec!["Very Low", "Low", "Medium", "High", "Very High"]),
            ("confidence_1m", "How confident are you in the 1m direction?", vec!["Very Low", "Low", "Medium", "High", "Very High"]),
        ];
        
        for (name, instructions, levels) in score_asks {
            let question = VegamlQuestion {
                name: name.to_string(),
                question: serde_json::json!({
                    "type": "score",
                    "instructions": instructions,
                    "levels": levels
                }),
            };
            score_questions.insert(name.to_string(), question);
        }
        
        Self { noul_questions, choice_questions, score_questions }
    }
    
    /// Get all questions for learner initialization
    pub fn all_questions(&self) -> Vec<VegamlQuestion> {
        self.noul_questions.values()
            .chain(self.choice_questions.values())
            .chain(self.score_questions.values())
            .cloned()
            .collect()
    }
    
    /// Get a noul question for a specific ask
    pub fn noul_from_ask(&self, ask: &NoulAsk) -> VegamlQuestion {
        let name = match ask.name.as_str() {
            "direction_1h" => "direction_1h",
            "direction_5m" => "direction_5m", 
            "direction_1m" => "direction_1m",
            _ => &ask.name,
        };
        self.noul_questions.get(name).cloned().unwrap_or_else(|| VegamlQuestion {
            name: name.to_string(),
            question: serde_json::json!({
                "type": "noul",
                "instructions": "Direction forecast",
                "criteria": {}
            }),
        })
    }
    
    /// Get a noul question from arbitrary instructions
    pub fn noul_from_instructions(&self, instructions: &str) -> VegamlQuestion {
        VegamlQuestion {
            name: "custom_noul".to_string(),
            question: serde_json::json!({
                "type": "noul",
                "instructions": instructions,
                "criteria": {}
            }),
        }
    }
    
    /// Get a choice question for contract asks (by name string)
    pub fn choice_from_ask(&self, name: &str) -> VegamlQuestion {
        self.choice_questions.get(name).cloned().unwrap_or_else(|| VegamlQuestion {
            name: name.to_string(),
            question: serde_json::json!({
                "type": "choice",
                "instructions": "Direction choice",
                "options": ["LONG", "SHORT", "HOLD"]
            }),
        })
    }
    
    /// Get a choice question from instructions and options
    pub fn choice_from_instructions_and_options(&self, instructions: &str, options: &[ChoiceOption<'_>]) -> VegamlQuestion {
        let option_labels: Vec<String> = options.iter().map(|o| o.label.to_string()).collect();
        
        VegamlQuestion {
            name: "custom_choice".to_string(),
            question: serde_json::json!({
                "type": "choice",
                "instructions": instructions,
                "options": option_labels
            }),
        }
    }
    
    /// Get a score question from instructions and levels
    pub fn score_from_instructions_and_levels(&self, instructions: &str, levels: &[&str]) -> VegamlQuestion {
        let level_labels: Vec<String> = levels.iter().map(|l| l.to_string()).collect();
        
        VegamlQuestion {
            name: "custom_score".to_string(),
            question: serde_json::json!({
                "type": "score",
                "instructions": instructions,
                "levels": level_labels
            }),
        }
    }
    
    /// Get a score question for a specific ask (by name string)
    pub fn score_from_ask(&self, name: &str) -> VegamlQuestion {
        self.score_questions.get(name).cloned().unwrap_or_else(|| VegamlQuestion {
            name: name.to_string(),
            question: serde_json::json!({
                "type": "score",
                "instructions": "Confidence level",
                "levels": ["Very Low", "Low", "Medium", "High", "Very High"]
            }),
        })
    }
}