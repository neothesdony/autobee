//! Continuous learning with vegaml (laya.Learner)

use std::collections::HashMap;
use crate::agent::vegaml_py::{VegamlLearnerPy, VegamlQuestion, TrainingRow, HeldBatch};
use crate::config::Config;

/// VegamlLearner - wraps laya.Learner for continuous learning
pub struct VegamlLearner {
    learner: VegamlLearnerPy,
}

impl VegamlLearner {
    /// Create a new VegamlLearner from config
    pub fn new(cfg: &Config) -> Result<Self, String> {
        if !cfg.vegaml_learner_enabled {
            return Err("Vegaml learner not enabled".into());
        }
        
        let questions = vec![]; // Will be populated from judge
        let workdir = cfg.vegaml_learner_workdir.clone();
        let examples = vec![]; // Initial examples (empty, will accumulate)
        let python_path = cfg.vegaml_python_path.clone();
        
        let learner = VegamlLearnerPy::new(&questions, &workdir, &examples, Some(python_path.as_str()))
            .map_err(|e| format!("Failed to create vegaml learner: {}", e))?;
        
        Ok(Self { learner })
    }
    
    /// Create learner with initial questions and examples
    pub fn with_questions(
        questions: &[VegamlQuestion],
        workdir: &str,
        examples: &[TrainingRow],
        python_path: Option<&str>,
    ) -> Result<Self, String> {
        let learner = VegamlLearnerPy::new(questions, workdir, examples, python_path)
            .map_err(|e| format!("Failed to create vegaml learner: {}", e))?;
        
        Ok(Self { learner })
    }
    
    /// Make a decision for a state (uses the learner's current model)
    pub fn decide(&self, state: &str) -> Result<HashMap<String, serde_json::Value>, String> {
        self.learner.decide(state)
            .map_err(|e| format!("Learner decision failed: {}", e))
    }
    
    /// Provide feedback to the learner
    pub fn feedback(&self, state: &str, answers: HashMap<String, String>) -> Result<(), String> {
        self.learner.feedback(state, answers)
            .map_err(|e| format!("Learner feedback failed: {}", e))
    }
    
    /// Get held batches waiting for teacher
    pub fn held(&self) -> Result<Vec<HeldBatch>, String> {
        self.learner.held()
            .map_err(|e| format!("Failed to get held batches: {}", e))
    }
    
    /// Accept a held batch
    pub fn accept(&self) -> Result<(), String> {
        self.learner.accept()
            .map_err(|e| format!("Failed to accept batch: {}", e))
    }
    
    /// Discard a held batch
    pub fn discard(&self) -> Result<(), String> {
        self.learner.discard()
            .map_err(|e| format!("Failed to discard batch: {}", e))
    }
    
    /// Undo last accept/discard
    pub fn undo(&self) -> Result<(), String> {
        self.learner.undo()
            .map_err(|e| format!("Failed to undo: {}", e))
    }
    
    /// Save learner bundle
    pub fn save_bundle(&self, path: &str) -> Result<(), String> {
        self.learner.save_bundle(path)
            .map_err(|e| format!("Failed to save bundle: {}", e))
    }
    
    /// Load learner bundle
    pub fn load_bundle(&self, path: &str) -> Result<(), String> {
        self.learner.load_bundle(path)
            .map_err(|e| format!("Failed to load bundle: {}", e))
    }
    
    /// Get questions from learner
    pub fn questions(&self) -> Result<Vec<VegamlQuestion>, String> {
        self.learner.questions()
            .map_err(|e| format!("Failed to get questions: {}", e))
    }
}