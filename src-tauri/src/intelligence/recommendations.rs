//! Non-blocking dashboard recommendations derived from health and growth.
//!
//! Pure mapping over [`ScoreResult`] and an optional growth-flag boolean.
//! The UI renders the returned items as chips/banners — never a modal, never
//! urgent red when health is good (spec Section 16).
//!
//! # Seams under test (pre-agreed checkpoint, P4-T4 protocol)
//! 1. `health_score` → `ScoreResult` seam: score band + factor details drive suggestions.
//! 2. Growth verdict seam: `flagged = true` adds the growth banner with wording
//!    "Potential abnormal memory growth detected" (never "confirmed leak").
//! 3. Severity seam: `score >= GOOD_MIN` → Low (de-emphasized, no red); else Medium.
//! 4. Factor-specific seams: MemoryPressure HIGH+ → Smart Optimize; AvailableMemory low → close background apps.
//!
//! Mapping keeps thresholds as constants only; no new tunables (minimization ladder rung 2/3).

use crate::intelligence::health::{FactorKind, ScoreResult};
use crate::intelligence::pressure::PressureLevel;
use crate::intelligence::thresholds::{HEALTH_SCORE_GOOD_MIN, PRESSURE_AVAILABLE_MB_MODERATE};

/// Severity of a recommendation. Only Low/Medium exist; when health is good
/// the dashboard must never manufacture urgency (no red, no critical).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Severity {
    /// De-emphasized, neutral styling (gray/blue), for good health.
    Low,
    /// Gentle attention (amber), for degraded health or flagged growth.
    Medium,
}

impl Severity {
    /// Stable string for wire/tests.
    pub fn label(self) -> &'static str {
        match self {
            Severity::Low => "low",
            Severity::Medium => "medium",
        }
    }
}

/// One non-blocking suggestion.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Recommendation {
    /// Stable identifier, e.g. "health_good", "smart_optimize".
    pub id: &'static str,
    /// User-facing text. Growth wording is pinned to "Potential abnormal…".
    pub message: &'static str,
    /// Severity driving styling (low=de-emphasized, medium=amber, never red).
    pub severity: Severity,
}

/// Derive dashboard suggestions from a health score and growth flag.
///
/// When `score >= GOOD_MIN` and no growth is flagged, the single result is
/// the plain Good message, de-emphasized (spec Section 16). Otherwise returns
/// factor-derived chips: high pressure → Smart Optimize, low available →
/// close background apps, growth flagged → growth panel. Wording for growth
/// is always "Potential abnormal memory growth detected" (spec Section 15).
#[must_use]
pub fn recommendations_for_health(
    score: &ScoreResult,
    growth_flagged: bool,
) -> Vec<Recommendation> {
    let is_good = score.score >= HEALTH_SCORE_GOOD_MIN && !growth_flagged;
    if is_good {
        return vec![Recommendation {
            id: "health_good",
            message: "Memory health is Good — no action needed.",
            severity: Severity::Low,
        }];
    }

    let mut out = Vec::new();

    // High pressure → Smart Optimize suggestion
    if has_high_pressure(score) {
        out.push(Recommendation {
            id: "smart_optimize",
            message: "High memory pressure — try Smart Optimize",
            severity: Severity::Medium,
        });
    }

    // Low available → close background apps
    if has_low_available(score) {
        out.push(Recommendation {
            id: "close_background",
            message: "Available memory is low — consider closing background apps",
            severity: Severity::Medium,
        });
    }

    // Growth flagged → growth panel (wording pinned)
    if growth_flagged {
        out.push(Recommendation {
            id: "growth_review",
            message: "Potential abnormal memory growth detected — review Growth panel",
            severity: Severity::Medium,
        });
    }

    // Fallback: if degraded but no specific factor fired, still suggest review.
    if out.is_empty() {
        out.push(Recommendation {
            id: "review_health",
            message: "Memory health degraded — review suggestions",
            severity: Severity::Medium,
        });
    }

    out
}

fn has_high_pressure(score: &ScoreResult) -> bool {
    for factor in &score.factors {
        if factor.kind == FactorKind::MemoryPressure {
            if let crate::intelligence::health::FactorDetail::PressureLevel { level } =
                factor.detail
            {
                if level == PressureLevel::High || level == PressureLevel::Critical {
                    return true;
                }
            }
        }
    }
    // Also consider score band: NeedsAttention or worse implies pressure
    score.score < HEALTH_SCORE_GOOD_MIN
}

fn has_low_available(score: &ScoreResult) -> bool {
    for factor in &score.factors {
        if factor.kind == FactorKind::AvailableMemory {
            if let crate::intelligence::health::FactorDetail::AvailableMb { available_mb } =
                factor.detail
            {
                if available_mb <= PRESSURE_AVAILABLE_MB_MODERATE {
                    return true;
                }
            }
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::intelligence::health::{health_score, HealthInputs};
    use crate::intelligence::pressure::PressureLevel;
    use crate::intelligence::thresholds::{
        HEALTH_SCORE_GOOD_MIN, PRESSURE_AVAILABLE_MB_CRITICAL, PRESSURE_AVAILABLE_MB_LOW,
    };

    fn pristine() -> HealthInputs {
        HealthInputs {
            memory_pressure: PressureLevel::Normal,
            available_mb: PRESSURE_AVAILABLE_MB_LOW * 2,
            commit_ratio: 0.40,
            paging_pages_in_per_sec: Some(2.0),
            sustained_pressure_fraction: 0.0,
            kernel_pool_pressure_ratio: Some(0.01),
            abnormal_growth_detected: Some(false),
        }
    }

    #[test]
    fn good_health_yields_plain_good_no_urgent() {
        let inputs = HealthInputs {
            available_mb: 3072,
            sustained_pressure_fraction: 0.08,
            ..pristine()
        };
        let score = health_score(&inputs);
        assert!(score.score >= HEALTH_SCORE_GOOD_MIN);
        let recs = recommendations_for_health(&score, false);
        assert_eq!(recs.len(), 1);
        assert_eq!(recs[0].id, "health_good");
        assert_eq!(recs[0].severity, Severity::Low);
        assert!(recs[0].message.contains("Good"));
        // Never urgent red: severity low, not medium
    }

    #[test]
    fn high_pressure_suggests_smart_optimize() {
        let inputs = HealthInputs {
            memory_pressure: PressureLevel::High,
            available_mb: 1536,
            commit_ratio: 0.78,
            paging_pages_in_per_sec: Some(84.0),
            sustained_pressure_fraction: 0.40,
            kernel_pool_pressure_ratio: Some(0.05),
            abnormal_growth_detected: Some(false),
        };
        let score = health_score(&inputs);
        assert!(score.score < HEALTH_SCORE_GOOD_MIN);
        let recs = recommendations_for_health(&score, false);
        assert!(recs.iter().any(|r| r.id == "smart_optimize"));
        assert!(recs.iter().any(|r| r.message.contains("Smart Optimize")));
    }

    #[test]
    fn growth_flagged_shows_growth_suggestion_with_potential_wording() {
        let inputs = pristine();
        let score = health_score(&inputs);
        // pristine alone would be Good, but growth flagged should produce growth banner not plain Good
        let recs = recommendations_for_health(&score, true);
        assert!(recs.iter().any(|r| r.id == "growth_review"));
        let growth = recs.iter().find(|r| r.id == "growth_review").unwrap();
        assert!(growth
            .message
            .contains("Potential abnormal memory growth detected"));
        assert!(!growth.message.contains("confirmed"));
        assert!(!growth.message.contains("leak") || growth.message.contains("Potential"));
        assert_eq!(growth.severity, Severity::Medium);
    }

    #[test]
    fn low_available_suggests_close_background() {
        // score may be Good (80) so health_good would trigger, but we forced low available.
        // Since score 80 >= 70 and growth false, it would be Good, not low-available.
        // To test low available, degrade score with pressure too.
        let inputs2 = HealthInputs {
            memory_pressure: PressureLevel::Moderate,
            available_mb: PRESSURE_AVAILABLE_MB_CRITICAL,
            commit_ratio: 0.78,
            paging_pages_in_per_sec: Some(84.0),
            sustained_pressure_fraction: 0.40,
            ..pristine()
        };
        let score2 = health_score(&inputs2);
        let recs2 = recommendations_for_health(&score2, false);
        assert!(recs2.iter().any(|r| r.id == "close_background"));
    }

    #[test]
    fn severity_never_red_when_good() {
        let inputs = pristine();
        let score = health_score(&inputs);
        let recs = recommendations_for_health(&score, false);
        for r in recs {
            assert_eq!(r.severity, Severity::Low);
        }
    }
}
