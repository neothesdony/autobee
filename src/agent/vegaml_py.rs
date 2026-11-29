//! PyO3 bridge for vegaml (laya.Agent with vegaml=True)
//!
//! This module provides a safe Rust interface to the Python vegaml engine.
//! It manages the Python interpreter, imports laya, and exposes the Agent
//! and Learner classes for use by VegamlJudge and VegamlLearner.

use pyo3::prelude::*;
use pyo3::types::{PyDict, PyList};
use std::collections::HashMap;
use std::sync::OnceLock;

/// Global Python interpreter state
static PYTHON_INIT: OnceLock<()> = OnceLock::new();

/// Initialize the Python interpreter with the virtual environment
pub fn init_python(python_path: Option<&str>) -> PyResult<()> {
    let _ = PYTHON_INIT.get_or_init(|| {
        // Set Python executable if provided
        if let Some(path) = python_path {
            unsafe { std::env::set_var("PYTHON_EXECUTABLE", path); }
        }
        
        // Initialize Python with GIL
        pyo3::prepare_freethreaded_python();
    });
    Ok(())
}

/// Vegaml question representation for Python interop
#[derive(Debug, Clone)]
pub struct VegamlQuestion {
    pub name: String,
    pub question: serde_json::Value,
}

impl VegamlQuestion {
    pub fn to_py_dict(&self, py: Python<'_>) -> PyResult<Py<PyDict>> {
        let dict = PyDict::new(py);
        dict.set_item("name", &self.name)?;
        let question_json = serde_json::to_string(&self.question).map_err(|e| PyErr::new::<pyo3::exceptions::PyValueError, _>(e.to_string()))?;
        dict.set_item("question", question_json)?;
        Ok(dict.into())
    }
}

/// Vegaml answer from Python
#[derive(Debug, Clone)]
pub struct VegamlAnswer {
    pub name: String,
    pub answer: serde_json::Value,
}

/// Wrapper for laya.Agent(vegaml=True)
#[derive(Clone)]
pub struct VegamlAgent {
    py_agent: Py<PyAny>,
}

impl VegamlAgent {
    /// Create a new vegaml agent
    pub fn new(model: &str, backbone: Option<&str>, calibration_path: Option<&str>, python_path: Option<&str>) -> PyResult<Self> {
        init_python(python_path)?;
        
        Python::with_gil(|py| -> PyResult<Self> {
            let laya = py.import("laya")?;
            
            // Build kwargs for Agent constructor
            let kwargs = PyDict::new(py);
            kwargs.set_item("vegaml", true)?;
            kwargs.set_item("model", model)?;
            
            if let Some(backbone) = backbone {
                kwargs.set_item("backbone", backbone)?;
            }
            
            let agent = laya.call_method("Agent", (), Some(kwargs))?;
            
            // Load calibration if provided
            if let Some(path) = calibration_path {
                if std::path::Path::new(path).exists() {
                    agent.call_method1("load_calibration", (path,))?;
                }
            }
            
            Ok(Self { py_agent: agent.into() })
        })
    }
    
    /// Predict answers for questions given a state
    /// Questions should be a dict mapping question name to question config
    pub fn predict(&self, state: &str, questions: &HashMap<String, VegamlQuestion>) -> PyResult<HashMap<String, serde_json::Value>> {
        Python::with_gil(|py| -> PyResult<HashMap<String, serde_json::Value>> {
            let agent = self.py_agent.as_ref(py);
            
            // Convert questions to Python dict
            let py_questions = PyDict::new(py);
            for (name, q) in questions {
                let q_dict = q.to_py_dict(py)?;
                py_questions.set_item(name, q_dict)?;
            }
            
            // Call predict
            let result = agent.call_method1("predict", (state, py_questions))?;
            
            // Parse result
            let answers_dict: &PyDict = result.downcast()?;
            let mut answers = HashMap::new();
            
            for (key, value) in answers_dict.iter() {
                let name: String = key.extract()?;
                let answer_json: String = value.extract()?;
                let answer: serde_json::Value = serde_json::from_str(&answer_json)
                    .map_err(|e| PyErr::new::<pyo3::exceptions::PyValueError, _>(e.to_string()))?;
                answers.insert(name, answer);
            }
            
            Ok(answers)
        })
    }
    
    /// Fit the agent on training rows
    pub fn fit(&self, rows: &[TrainingRow]) -> PyResult<FitReport> {
        Python::with_gil(|py| -> PyResult<FitReport> {
            let agent = self.py_agent.as_ref(py);
            
            // Convert rows to Python list of dicts
            let py_rows = PyList::new(py, rows.iter().map(|r| r.to_py_dict(py).unwrap()).collect::<Vec<_>>());
            
            // Call fit
            let result = agent.call_method1("fit", (py_rows,))?;
            
            // Parse result
            let report_dict: &PyDict = result.downcast()?;
            FitReport::from_py_dict(report_dict)
        })
    }
    
    /// Save calibration
    pub fn save_calibration(&self, path: &str) -> PyResult<()> {
        Python::with_gil(|py| -> PyResult<()> {
            let agent = self.py_agent.as_ref(py);
            agent.call_method1("save_calibration", (path,))?;
            Ok(())
        })
    }
    
    /// Load calibration
    pub fn load_calibration(&self, path: &str) -> PyResult<()> {
        Python::with_gil(|py| -> PyResult<()> {
            let agent = self.py_agent.as_ref(py);
            agent.call_method1("load_calibration", (path,))?;
            Ok(())
        })
    }
}

/// Training row for fit()
#[derive(Debug, Clone)]
pub struct TrainingRow {
    pub state: String,
    pub questions: HashMap<String, VegamlQuestion>,
    pub gold: HashMap<String, String>,
}

impl TrainingRow {
    pub fn to_py_dict(&self, py: Python<'_>) -> PyResult<Py<PyDict>> {
        let dict = PyDict::new(py);
        dict.set_item("state", &self.state)?;
        
        // Convert questions to Python dict (qid -> question config)
        // The Python fit() expects questions dict to map qid -> question config directly
        // (type, instructions, criteria/levels), not wrapped in {name, question}
        let py_questions = PyDict::new(py);
        for (name, q) in &self.questions {
            // Serialize the question config directly (q.question contains type, instructions, criteria, etc.)
            let q_json = serde_json::to_string(&q.question)
                .map_err(|e| PyErr::new::<pyo3::exceptions::PyValueError, _>(e.to_string()))?;
            let q_dict: &PyDict = py.eval(&q_json, None, None)?.downcast()?;
            py_questions.set_item(name, q_dict)?;
        }
        dict.set_item("questions", py_questions)?;
        
        let gold_dict = PyDict::new(py);
        for (k, v) in &self.gold {
            gold_dict.set_item(k, v)?;
        }
        dict.set_item("gold", gold_dict)?;
        
        Ok(dict.into())
    }
}

/// Fit report from agent.fit()
#[derive(Debug, Clone)]
pub struct FitReport {
    pub heads: HashMap<String, HeadReport>,
    pub serving: Vec<String>,
    pub calibration: CalibrationReport,
}

#[derive(Debug, Clone)]
pub struct HeadReport {
    pub question_id: String,
    pub fitted: bool,
    pub used_by_auto: bool,
    pub accuracy: f64,
    pub cv_scores: Vec<f64>,
}

#[derive(Debug, Clone)]
pub struct CalibrationReport {
    pub temperature: f64,
    pub conformal_alpha: f64,
    pub target_precision: f64,
    pub bands: HashMap<String, BandReport>,
}

#[derive(Debug, Clone)]
pub struct BandReport {
    pub question_id: String,
    pub threshold: f64,
    pub precision: f64,
    pub coverage: f64,
}

impl FitReport {
    fn from_py_dict(dict: &PyDict) -> PyResult<Self> {
        // Extract heads manually since HeadReport doesn't implement FromPyObject
        let heads = match dict.get_item("heads")? {
            Some(v) => {
                let heads_dict: &PyDict = v.downcast()?;
                let mut heads_map = HashMap::new();
                for (key, value) in heads_dict.iter() {
                    let question_id: String = key.extract()?;
                    let head_dict: &PyDict = value.downcast()?;
                    let fitted: bool = head_dict.get_item("fitted")?.map(|v| v.extract()).transpose()?.unwrap_or(false);
                    let used_by_auto: bool = head_dict.get_item("used_by_auto")?.map(|v| v.extract()).transpose()?.unwrap_or(false);
                    let accuracy: f64 = head_dict.get_item("accuracy")?.map(|v| v.extract()).transpose()?.unwrap_or(0.0);
                    let cv_scores: Vec<f64> = head_dict.get_item("cv_scores")?.map(|v| v.extract()).transpose()?.unwrap_or_default();
                    heads_map.insert(question_id, HeadReport {
                        question_id: key.extract()?,
                        fitted,
                        used_by_auto,
                        accuracy,
                        cv_scores,
                    });
                }
                heads_map
            },
            None => HashMap::new(),
        };
        
        let serving = match dict.get_item("serving")? {
            Some(v) => v.extract::<Vec<String>>()?,
            None => Vec::new(),
        };
        
        let calibration = match dict.get_item("calibration")? {
            Some(v) => {
                let cal_dict: &PyDict = v.downcast()?;
                let temperature: f64 = cal_dict.get_item("temperature")?.map(|v| v.extract()).transpose()?.unwrap_or(1.0);
                let conformal_alpha: f64 = cal_dict.get_item("conformal_alpha")?.map(|v| v.extract()).transpose()?.unwrap_or(0.1);
                let target_precision: f64 = cal_dict.get_item("target_precision")?.map(|v| v.extract()).transpose()?.unwrap_or(0.95);
                let bands = match cal_dict.get_item("bands")? {
                    Some(v) => {
                        let bands_dict: &PyDict = v.downcast()?;
                        let mut bands_map = HashMap::new();
                        for (key, value) in bands_dict.iter() {
                            let band_dict: &PyDict = value.downcast()?;
                            let question_id: String = key.extract()?;
                            let threshold: f64 = band_dict.get_item("threshold")?.map(|v| v.extract()).transpose()?.unwrap_or(0.0);
                            let precision: f64 = band_dict.get_item("precision")?.map(|v| v.extract()).transpose()?.unwrap_or(0.0);
                            let coverage: f64 = band_dict.get_item("coverage")?.map(|v| v.extract()).transpose()?.unwrap_or(0.0);
                            bands_map.insert(question_id.clone(), BandReport {
                                question_id,
                                threshold,
                                precision,
                                coverage,
                            });
                        }
                        bands_map
                    },
                    None => HashMap::new(),
                };
                CalibrationReport {
                    temperature,
                    conformal_alpha,
                    target_precision,
                    bands,
                }
            },
            None => CalibrationReport {
                temperature: 1.0,
                conformal_alpha: 0.1,
                target_precision: 0.95,
                bands: HashMap::new(),
            },
        };
        
        Ok(Self { heads, serving, calibration })
    }
}

/// Wrapper for laya.Learner (continuous learning)
#[derive(Clone)]
pub struct VegamlLearnerPy {
    py_learner: Py<PyAny>,
}

impl VegamlLearnerPy {
    pub fn new(
        questions: &[VegamlQuestion],
        workdir: &str,
        examples: &[TrainingRow],
        python_path: Option<&str>,
    ) -> PyResult<Self> {
        init_python(python_path)?;
        
        Python::with_gil(|py| -> PyResult<Self> {
            let laya = py.import("laya")?;
            
            let py_questions = PyList::new(py, questions.iter().map(|q| q.to_py_dict(py).unwrap()).collect::<Vec<_>>());
            let py_examples = PyList::new(py, examples.iter().map(|r| r.to_py_dict(py).unwrap()).collect::<Vec<_>>());
            
            let learner = laya.getattr("Learner")?.call1((py_questions, py_examples, workdir))?;
            
            Ok(Self { py_learner: learner.into() })
        })
    }
    
    pub fn decide(&self, state: &str) -> PyResult<HashMap<String, serde_json::Value>> {
        Python::with_gil(|py| -> PyResult<HashMap<String, serde_json::Value>> {
            let learner = self.py_learner.as_ref(py);
            let result = learner.call_method1("decide", (state,))?;
            
            let answers_dict: &PyDict = result.downcast()?;
            let mut answers = HashMap::new();
            
            for (key, value) in answers_dict.iter() {
                let name: String = key.extract()?;
                let answer_json: String = value.extract()?;
                let answer: serde_json::Value = serde_json::from_str(&answer_json)
                    .map_err(|e| PyErr::new::<pyo3::exceptions::PyValueError, _>(e.to_string()))?;
                answers.insert(name, answer);
            }
            
            Ok(answers)
        })
    }
    
    pub fn feedback(&self, state: &str, answers: HashMap<String, String>) -> PyResult<()> {
        Python::with_gil(|py| -> PyResult<()> {
            let learner = self.py_learner.as_ref(py);
            
            let answers_dict = PyDict::new(py);
            for (k, v) in answers {
                answers_dict.set_item(k, v)?;
            }
            
            learner.call_method1("feedback", (state, answers_dict))?;
            Ok(())
        })
    }
    
    pub fn held(&self) -> PyResult<Vec<HeldBatch>> {
        Python::with_gil(|py| -> PyResult<Vec<HeldBatch>> {
            let learner = self.py_learner.as_ref(py);
            let result = learner.call_method0("held")?;
            
            let held_list: &PyList = result.downcast()?;
            let mut batches = Vec::new();
            
            for item in held_list.iter() {
                let dict: &PyDict = item.downcast()?;
                batches.push(HeldBatch::from_py_dict(dict)?);
            }
            
            Ok(batches)
        })
    }
    
    pub fn accept(&self) -> PyResult<()> {
        Python::with_gil(|py| -> PyResult<()> {
            let learner = self.py_learner.as_ref(py);
            learner.call_method0("accept")?;
            Ok(())
        })
    }
    
    pub fn discard(&self) -> PyResult<()> {
        Python::with_gil(|py| -> PyResult<()> {
            let learner = self.py_learner.as_ref(py);
            learner.call_method0("discard")?;
            Ok(())
        })
    }
    
    pub fn undo(&self) -> PyResult<()> {
        Python::with_gil(|py| -> PyResult<()> {
            let learner = self.py_learner.as_ref(py);
            learner.call_method0("undo")?;
            Ok(())
        })
    }
    
    pub fn save_bundle(&self, path: &str) -> PyResult<()> {
        Python::with_gil(|py| -> PyResult<()> {
            let learner = self.py_learner.as_ref(py);
            learner.call_method1("save_bundle", (path,))?;
            Ok(())
        })
    }
    
    pub fn load_bundle(&self, path: &str) -> PyResult<()> {
        Python::with_gil(|py| -> PyResult<()> {
            let learner = self.py_learner.as_ref(py);
            learner.call_method1("load_bundle", (path,))?;
            Ok(())
        })
    }
    
    pub fn questions(&self) -> PyResult<Vec<VegamlQuestion>> {
        Python::with_gil(|py| -> PyResult<Vec<VegamlQuestion>> {
            let learner = self.py_learner.as_ref(py);
            let result = learner.getattr("questions")?;
            
            let questions_list: &PyList = result.downcast()?;
            let mut questions = Vec::new();
            
            for item in questions_list.iter() {
                let dict: &PyDict = item.downcast()?;
                let name: String = match dict.get_item("name")? {
                    Some(v) => v.extract()?,
                    None => String::new(),
                };
                let question_json: String = match dict.get_item("question")? {
                    Some(v) => v.extract()?,
                    None => String::new(),
                };
                let question: serde_json::Value = serde_json::from_str(&question_json)
                    .map_err(|e| PyErr::new::<pyo3::exceptions::PyValueError, _>(e.to_string()))?;
                questions.push(VegamlQuestion { name, question });
            }
            
            Ok(questions)
        })
    }
}

#[derive(Debug, Clone)]
pub struct HeldBatch {
    pub states: Vec<String>,
    pub questions: Vec<VegamlQuestion>,
    pub teacher_answers: HashMap<String, String>,
}

impl HeldBatch {
    fn from_py_dict(dict: &PyDict) -> PyResult<Self> {
        let states = match dict.get_item("states")? {
            Some(v) => v.extract::<Vec<String>>()?,
            None => Vec::new(),
        };
        
        let questions = match dict.get_item("questions")? {
            Some(v) => {
                let list: &PyList = v.downcast()?;
                let mut qs = Vec::new();
                for item in list.iter() {
                    let d: &PyDict = item.downcast()?;
                    let name: String = match d.get_item("name")? {
                        Some(v) => v.extract()?,
                        None => String::new(),
                    };
                    let question_json: String = match d.get_item("question")? {
                        Some(v) => v.extract()?,
                        None => String::new(),
                    };
                    let question: serde_json::Value = serde_json::from_str(&question_json)
                        .map_err(|e| PyErr::new::<pyo3::exceptions::PyValueError, _>(e.to_string()))?;
                    qs.push(VegamlQuestion { name, question });
                }
                qs
            },
            None => Vec::new(),
        };
        
        let teacher_answers = match dict.get_item("teacher_answers")? {
            Some(v) => v.extract::<HashMap<String, String>>()?,
            None => HashMap::new(),
        };
        
        Ok(Self { states, questions, teacher_answers })
    }
}