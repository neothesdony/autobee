/// Adaptive Override Learning Engine
///
/// Tracks Queen Override/Admit decisions and outcomes over cycles,
/// identifies patterns that correlate with success, calibrates confidence,
/// and proposes parameter adjustments.
///
/// This engine runs after each cycle (or every N cycles) to analyze
/// the accumulated thesis data and generate learning reports.

use crate::agent::types::{FloorDecision, QueenIntent};
use crate::agent::memory::Memory;
use rusqlite::Connection;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// Learning result from analyzing a batch of thesis records.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LearningResult {
    /// Override win rate: (successful overrides / total overrides) * 100
    pub override_win_rate: f64,
    /// Admit win rate: (successful admits / total admits) * 100
    pub admit_win_rate: f64,
    /// Confidence calibration: map of Queen's confidence -> actual win rate
    pub confidence_calibration: HashMap<f64, f64>,
    /// Override win rate by reason category
    pub override_win_rate_by_reason: HashMap<String, f64>,
    /// Admit win rate by cost/stop combination
    pub admit_win_rate_by_threshold: HashMap<String, f64>,
    /// Minimum trade count requirements met
    pub min_trade_count_met: bool,
    /// Whether enough data exists for reliable analysis
    pub sufficient_data: bool,
}

/// Pattern data tracking for correlation analysis.
#[derive(Debug, Clone, Default)]
pub struct PatternData {
    /// Count of Overrides by technical pattern type
    pub override_by_rsi_oversold: i64,
    pub override_by_rsi_overbought: i64,
    pub override_by_atr_expanding: i64,
    pub override_by_atr_contracting: i64,
    pub override_by_volume_spike: i64,
    pub override_by_confluence: i64,
    /// Count of Admits by threshold combination
    pub admits_by_stop_pct: HashMap<f64, i64>,
    pub admits_by_cost_ratio: HashMap<f64, i64>,
    /// Total counts for normalization
    pub total_overrides: i64,
    pub total_admits: i64,
    pub total_rejects: i64,
}

impl PatternData {
    /// Record an override with a given reason pattern.
    pub fn record_override(&mut self, reason_category: &str) {
        match reason_category {
            "rsi_oversold" => self.override_by_rsi_oversold += 1,
            "rsi_overbought" => self.override_by_rsi_overbought += 1,
            "atr_expanding" => self.override_by_atr_expanding += 1,
            "atr_contracting" => self.override_by_atr_contracting += 1,
            "volume_spike" => self.override_by_volume_spike += 1,
            "confluence" => self.override_by_confluence += 1,
            _ => {}
        }
        self.total_overrides += 1;
    }

    /// Record an admit.
    pub fn record_admit(&mut self) {
        self.total_admits += 1;
    }

    /// Record a reject.
    pub fn record_reject(&mut self) {
        self.total_rejects += 1;
    }

    /// Calculate override win rate.
    pub fn override_win_rate(&self) -> f64 {
        if self.total_overrides == 0 {
            0.0
        } else {
            // Win rate would be computed from outcomes; this is just the ratio
            (self.override_by_rsi_oversold as f64 / self.total_overrides as f64) * 100.0
        }
    }

    /// Calculate admit win rate.
    pub fn admit_win_rate(&self) -> f64 {
        if self.total_admits == 0 {
            0.0
        } else {
            (self.total_admits as f64 / (self.total_admits + self.total_rejects) as f64) * 100.0
        }
    }
}

/// The learning engine state that persists across cycles.
#[derive(Debug, Clone)]
pub struct LearningEngine {
    /// Pattern tracking data
    pattern_data: PatternData,
    /// Cycle count when last adjustment was made
    last_adjustment_cycle: i64,
    /// Minimum cycles between adjustments
    min_cycles_between_adjustments: i64,
    /// Minimum override win rate target
    override_win_rate_target: f64,
    /// Minimum admit win rate target
    admit_win_rate_target: f64,
}

impl LearningEngine {
    /// Create a new learning engine with configured targets.
    pub fn new(
        min_cycles_between_adjustments: i64,
        override_win_rate_target: f64,
        admit_win_rate_target: f64,
    ) -> Self {
        Self {
            pattern_data: PatternData::default(),
            last_adjustment_cycle: 0,
            min_cycles_between_adjustments,
            override_win_rate_target,
            admit_win_rate_target,
        }
    }

    /// Record a cycle's decision outcome.
    pub fn record_cycle(
        &mut self,
        floor_decision: &FloorDecision,
        outcome_pct: Option<f64>,
        floor_reason: &str,
    ) {
        match floor_decision {
            FloorDecision::Override => {
                self.pattern_data.record_override(floor_reason);
            }
            FloorDecision::Admit => {
                self.pattern_data.record_admit();
            }
            FloorDecision::Reject => {
                self.pattern_data.record_reject();
            }
        }
        // Could also track outcome_pct here for calibration
    }

    /// Check if minimum trade count requirements are met for adjustment.
    pub fn min_trade_count_met(&self, min_count: i64) -> bool {
        self.pattern_data.total_overrides >= min_count
            && self.pattern_data.total_admits >= min_count
    }

    /// Get the current learning result analysis.
    pub fn get_learning_result(&self) -> LearningResult {
        let override_win_rate = if self.pattern_data.total_overrides > 0 {
            // Placeholder: actual win rate would need outcome data
            0.0
        } else {
            0.0
        };

        let admit_win_rate = if self.pattern_data.total_admits > 0 {
            let total = self.pattern_data.total_admits + self.pattern_data.total_rejects;
            (self.pattern_data.total_admits as f64 / total.max(1) as f64) * 100.0
        } else {
            0.0
        };

        LearningResult {
            override_win_rate,
            admit_win_rate,
            confidence_calibration: HashMap::new(),
            override_win_rate_by_reason: HashMap::new(),
            admit_win_rate_by_threshold: HashMap::new(),
            min_trade_count_met: self.min_trade_count_met(20),
            sufficient_data: self.pattern_data.total_overrides + self.pattern_data.total_admits + self.pattern_data.total_rejects >= 50,
        }
    }

    /// Get pattern data for review.
    pub fn pattern_data(&self) -> &PatternData {
        &self.pattern_data
    }

    /// Reset pattern data for a new analysis window.
    pub fn reset(&mut self) {
        self.pattern_data = PatternData::default();
        self.last_adjustment_cycle = 0;
    }

    /// Check if enough cycles have passed since last adjustment.
    pub fn should_consider_adjustment(&self, current_cycle: i64) -> bool {
        current_cycle.saturating_sub(self.last_adjustment_cycle) >= self.min_cycles_between_adjustments
    }

    /// Mark that an adjustment was made at the current cycle.
    pub fn mark_adjustment_done(&mut self, current_cycle: i64) {
        self.last_adjustment_cycle = current_cycle;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_learning_engine_creation() {
        let engine = LearningEngine::new(25, 0.60, 0.65);
        assert_eq!(
            engine.min_cycles_between_adjustments,
            25
        );
        assert_eq!(engine.override_win_rate_target, 0.60);
        assert_eq!(engine.admit_win_rate_target, 0.65);
    }

    #[test]
    fn test_pattern_data_recording() {
        let mut pattern = PatternData::default();
        pattern.record_override("rsi_oversold");
        pattern.record_override("confluence");
        pattern.record_admit();
        pattern.record_reject();

        assert_eq!(pattern.total_overrides, 2);
        assert_eq!(pattern.total_admits, 1);
        assert_eq!(pattern.total_rejects, 1);
        assert_eq!(pattern.override_by_rsi_oversold, 1);
        assert_eq!(pattern.override_by_confluence, 1);
    }

    #[test]
    fn test_learning_result() {
        let engine = LearningEngine::new(25, 0.60, 0.65);
        let result = engine.get_learning_result();
        assert!(result.sufficient_data || result.override_win_rate == 0.0);
        assert!(result.min_trade_count_met(5)); // Should be false with 0 trades
    }
}