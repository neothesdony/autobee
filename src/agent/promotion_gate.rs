//! PromotionGate: decides whether a candidate playbook should be promoted.
//!
//! The gate is the code-owned checkpoint (ADR-0003). The Queen proposes;
//! code promotes. The current implementation is two-dimensional (ADR-0005):
//! expectancy must beat incumbent, drawdown must stay within tolerance.

use rust_decimal::Decimal;

use crate::agent::evolution::{PromoMetrics, PromoteDecision};

/// The promotion gate trait — the seam between evolution engine and promotion logic.
pub trait PromotionGate: Send + Sync {
    /// Decide whether to promote a candidate based on shadow window metrics.
    fn decide(&self, metrics: &PromoMetrics) -> PromoteDecision;
}

/// Two-dimensional promotion gate (ADR-0005).
///
/// A candidate is promoted iff:
/// 1. Candidate expectancy > current expectancy
/// 2. Candidate drawdown ≤ 25% of account equity
/// 3. If candidate dropped a losing edge class, it must also win the shifted window
pub struct TwoDimensionalGate;

impl PromotionGate for TwoDimensionalGate {
    fn decide(&self, metrics: &PromoMetrics) -> PromoteDecision {
        // Expectancy must beat incumbent
        if metrics.candidate_expectancy <= metrics.current_expectancy {
            return PromoteDecision::Discard;
        }
        
        // Drawdown tolerance: 25% of account equity
        let tolerance = metrics.account_equity * Decimal::new(25, 2);
        if metrics.candidate_drawdown > tolerance {
            return PromoteDecision::Discard;
        }
        
        // Edge thesis edit requires shifted window win (ADR-0005)
        if metrics.edge_thesis_edit && !metrics.shifted_window_win {
            return PromoteDecision::Discard;
        }
        
        PromoteDecision::Promote
    }
}

/// Future: Calibration-aware promotion gate.
/// Will be implemented when calibration samples are sufficient (ADR-0005).
pub struct CalibrationAwareGate {
    // TODO: Add calibration delta threshold when sample size permits
}

impl PromotionGate for CalibrationAwareGate {
    fn decide(&self, metrics: &PromoMetrics) -> PromoteDecision {
        // For now, fall back to two-dimensional
        let base = TwoDimensionalGate;
        base.decide(metrics)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::evolution::{PromoMetrics, PromoteDecision};
    use rust_decimal::Decimal;

    #[test]
    fn promote_on_better_expectancy_within_drawdown() {
        let gate = TwoDimensionalGate;
        let metrics = PromoMetrics {
            candidate_expectancy: Decimal::from(10),
            current_expectancy: Decimal::from(5),
            candidate_drawdown: Decimal::from(50),
            current_drawdown: Decimal::from(100),
            account_equity: Decimal::from(1000),
            calibration_delta: 0.0,
            selectivity_delta: 0.0,
            edge_thesis_edit: false,
            shifted_window_win: false,
        };
        assert_eq!(gate.decide(&metrics), PromoteDecision::Promote);
    }

    #[test]
    fn discard_on_worse_expectancy() {
        let gate = TwoDimensionalGate;
        let metrics = PromoMetrics {
            candidate_expectancy: Decimal::from(3),
            current_expectancy: Decimal::from(5),
            candidate_drawdown: Decimal::from(10),
            current_drawdown: Decimal::from(100),
            account_equity: Decimal::from(1000),
            calibration_delta: 0.0,
            selectivity_delta: 0.0,
            edge_thesis_edit: false,
            shifted_window_win: false,
        };
        assert_eq!(gate.decide(&metrics), PromoteDecision::Discard);
    }

    #[test]
    fn discard_on_excessive_drawdown() {
        let gate = TwoDimensionalGate;
        let metrics = PromoMetrics {
            candidate_expectancy: Decimal::from(100),
            current_expectancy: Decimal::from(5),
            candidate_drawdown: Decimal::from(300),
            current_drawdown: Decimal::from(100),
            account_equity: Decimal::from(1000),
            calibration_delta: 0.0,
            selectivity_delta: 0.0,
            edge_thesis_edit: false,
            shifted_window_win: false,
        };
        // 300 > 250 (25% of 1000)
        assert_eq!(gate.decide(&metrics), PromoteDecision::Discard);
    }

    #[test]
    fn edge_edit_requires_shifted_window_win() {
        let gate = TwoDimensionalGate;
        let metrics = PromoMetrics {
            candidate_expectancy: Decimal::from(10),
            current_expectancy: Decimal::from(5),
            candidate_drawdown: Decimal::from(50),
            current_drawdown: Decimal::from(100),
            account_equity: Decimal::from(1000),
            calibration_delta: 0.0,
            selectivity_delta: 0.0,
            edge_thesis_edit: true,
            shifted_window_win: false,
        };
        assert_eq!(gate.decide(&metrics), PromoteDecision::Discard);
    }

    #[test]
    fn edge_edit_promotes_when_shifted_window_wins() {
        let gate = TwoDimensionalGate;
        let metrics = PromoMetrics {
            candidate_expectancy: Decimal::from(10),
            current_expectancy: Decimal::from(5),
            candidate_drawdown: Decimal::from(50),
            current_drawdown: Decimal::from(100),
            account_equity: Decimal::from(1000),
            calibration_delta: 0.0,
            selectivity_delta: 0.0,
            edge_thesis_edit: true,
            shifted_window_win: true,
        };
        assert_eq!(gate.decide(&metrics), PromoteDecision::Promote);
    }
}