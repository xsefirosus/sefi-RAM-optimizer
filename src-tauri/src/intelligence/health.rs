//! Memory health score (plan P2-T4, spec Section 9).
//!
//! One pure function: [`health_score(&HealthInputs) -> ScoreResult`]. The
//! score is a 0–100 weighted blend of **seven** inputs — memory pressure,
//! available memory, commit pressure, paging activity, sustained pressure,
//! kernel pool behavior, and abnormal process growth — with the exact weights
//! fixed in [`crate::intelligence::thresholds`] (`HEALTH_WEIGHT_*`, summing to
//! 1.0). It is never a RAM-percentage check: a machine at 90% used with
//! generous headroom and no paging scores high, while 70% used with sustained
//! paging scores poorly (spec Section 8/9).
//!
//! [`ScoreResult`] carries the number **and** the ordered list of contributing
//! [`Factor`]s as structured data. Each factor names its axis ([`FactorKind`]),
//! its weight, its `contribution` (points deducted from a perfect 100), and a
//! structured [`FactorDetail`] holding the raw measurement behind the verdict.
//! Factors are sorted most-damaging first, which is exactly the narrative
//! order the spec examples lead with ("Memory pressure is high. Available
//! memory is low. …"). There are deliberately **no sentences anywhere in this
//! module**: the UI generates explanations by matching on kind + detail, so
//! wording can change or translate without touching scoring.
//!
//! Honesty rules inherited from the platform layer (P2-T2/P2-T3): absent or
//! unusable telemetry (`None` rates, negative/non-finite values) means "this
//! axis contributes nothing" — full credit — never a fabricated penalty.
//! A missing PDH counter cannot manufacture urgency (spec Section 16).
//!
//! Determinism: no clock, no I/O, no randomness; identical inputs produce an
//! identical result bit-for-bit (pinned by test).

use crate::intelligence::pressure::PressureLevel;
use crate::intelligence::thresholds::{
    HEALTH_POOL_RATIO_CRITICAL, HEALTH_POOL_RATIO_HIGH, HEALTH_POOL_RATIO_LOW,
    HEALTH_POOL_RATIO_MODERATE, HEALTH_SCORE_EXCELLENT_MIN, HEALTH_SCORE_FAIR_MIN,
    HEALTH_SCORE_GOOD_MIN, HEALTH_SCORE_NEEDS_ATTENTION_MIN, HEALTH_WEIGHT_AVAILABLE_MEMORY,
    HEALTH_WEIGHT_COMMIT_PRESSURE, HEALTH_WEIGHT_GROWTH, HEALTH_WEIGHT_KERNEL_POOL,
    HEALTH_WEIGHT_MEMORY_PRESSURE, HEALTH_WEIGHT_PAGING_ACTIVITY, HEALTH_WEIGHT_SUSTAINED_PRESSURE,
    PRESSURE_AVAILABLE_MB_CRITICAL, PRESSURE_AVAILABLE_MB_HIGH, PRESSURE_AVAILABLE_MB_LOW,
    PRESSURE_AVAILABLE_MB_MODERATE, PRESSURE_COMMIT_RATIO_CRITICAL, PRESSURE_COMMIT_RATIO_HIGH,
    PRESSURE_COMMIT_RATIO_LOW, PRESSURE_COMMIT_RATIO_MODERATE, PRESSURE_PAGES_IN_PER_SEC_CRITICAL,
    PRESSURE_PAGES_IN_PER_SEC_HIGH, PRESSURE_PAGES_IN_PER_SEC_LOW,
    PRESSURE_PAGES_IN_PER_SEC_MODERATE,
};

/// Quality anchors for the five severity steps, indexed worst→best: a fully
/// degraded axis scores `0.0`, a fully healthy one `1.0`, with even quarters
/// between. This is the *definitional* scale of the score (the meaning of
/// "one band worse"), not an empirically tuned threshold, so it lives here
/// beside the interpolation it feeds; if it ever becomes product-tunable the
/// upgrade path is four named constants in `thresholds.rs`.
const QUALITY_LADDER: [f64; 5] = [0.0, 0.25, 0.5, 0.75, 1.0];

/// The seven weighted health inputs (spec Section 9). Plain data only — built
/// by the caller from a pressure classification (P2-T3), a
/// `MemorySnapshot`, rolling PDH averages, and detector verdicts. No I/O, no
/// platform types.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HealthInputs {
    /// Smoothed pressure level from the P2-T3 engine (hysteresis output, not
    /// the raw instantaneous classification).
    pub memory_pressure: PressureLevel,
    /// Available physical memory in absolute MiB (free + standby). Absolute,
    /// not a percentage — same rationale as the pressure engine.
    pub available_mb: u64,
    /// Commit usage / commit limit, fraction 0.0–1.0+. Values above 1.0 are
    /// possible while Windows grows the pagefile and are scored, not rejected.
    pub commit_ratio: f64,
    /// Sustained `Memory\Pages Input/sec` over the rolling window. `None`
    /// when the counter is unavailable or the window is not yet full:
    /// absence contributes nothing and is never read as `0.0`.
    pub paging_pages_in_per_sec: Option<f64>,
    /// Fraction (0.0–1.0) of the recent rolling window spent at MODERATE or
    /// worse pressure — the persistence term that discounts transient spikes.
    /// Non-finite or negative values are treated as unobserved (no penalty);
    /// values above 1.0 clamp.
    pub sustained_pressure_fraction: f64,
    /// Combined paged + nonpaged kernel pool as a fraction of total physical
    /// RAM (see `HEALTH_POOL_RATIO_*`). `None` when pool sizes are unknown.
    pub kernel_pool_pressure_ratio: Option<f64>,
    /// Whether the growth detector (P2-T8) flagged *potential* abnormal
    /// private-bytes growth for any process. `None` = window too short / not
    /// yet measurable — full credit, never manufactured urgency. The flag
    /// never asserts a leak; wording belongs to the UI layer.
    pub abnormal_growth_detected: Option<bool>,
}

/// Which weighted axis a [`Factor`] explains. Declaration order is the
/// canonical tie-break order (also mirrors descending weight).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum FactorKind {
    /// Current smoothed memory pressure level.
    MemoryPressure,
    /// Absolute available memory headroom.
    AvailableMemory,
    /// Commit usage against the commit limit.
    CommitPressure,
    /// Sustained hard-fault (`Pages Input/sec`) activity.
    PagingActivity,
    /// Time spent at ≥ MODERATE pressure over the rolling window.
    SustainedPressure,
    /// Kernel pool (paged + nonpaged) share of physical RAM.
    KernelPool,
    /// Potential abnormal per-process growth verdict.
    AbnormalGrowth,
}

impl FactorKind {
    /// This axis's weight from `thresholds::HEALTH_WEIGHT_*`.
    #[must_use]
    pub fn weight(self) -> f64 {
        match self {
            FactorKind::MemoryPressure => HEALTH_WEIGHT_MEMORY_PRESSURE,
            FactorKind::AvailableMemory => HEALTH_WEIGHT_AVAILABLE_MEMORY,
            FactorKind::CommitPressure => HEALTH_WEIGHT_COMMIT_PRESSURE,
            FactorKind::PagingActivity => HEALTH_WEIGHT_PAGING_ACTIVITY,
            FactorKind::SustainedPressure => HEALTH_WEIGHT_SUSTAINED_PRESSURE,
            FactorKind::KernelPool => HEALTH_WEIGHT_KERNEL_POOL,
            FactorKind::AbnormalGrowth => HEALTH_WEIGHT_GROWTH,
        }
    }
}

/// The raw measurement behind one factor's contribution. Structured on
/// purpose (spec Section 9): the UI renders sentences *from* these values, so
/// phrasing, emphasis, and locale stay out of the scoring module. Carries the
/// input exactly as supplied — including `None`s — so the UI can say "no
/// data" where data was honestly absent instead of implying a measurement.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum FactorDetail {
    /// Smoothed pressure level driving the pressure axis.
    PressureLevel { level: PressureLevel },
    /// Available MiB measured for the avail axis.
    AvailableMb { available_mb: u64 },
    /// Commit ratio as supplied (may exceed 1.0 during pagefile growth).
    CommitRatio { ratio: f64 },
    /// Pages-in rate; `None` preserves PDH absence.
    PagingRate { pages_in_per_sec: Option<f64> },
    /// Sustained-pressure fraction as supplied (before clamping).
    SustainedFraction { fraction: f64 },
    /// Pool/RAM ratio; `None` preserves unmeasured honesty.
    PoolRatio { ratio: Option<f64> },
    /// Growth-detector verdict; `None` = not yet measurable.
    GrowthDetected { detected: Option<bool> },
}

/// One contributing factor: how many points its axis deducted from a perfect
/// 100, plus everything the UI needs to explain why.
///
/// `contribution` is the *deficit* (`weight × (1 − quality) × 100`), so
/// sorting factors by it descending surfaces the dominant problems first —
/// the order the spec examples narrate. On a pristine machine every
/// contribution is `0.0` and ties break by weight then kind ordinal, keeping
/// the order deterministic in every case.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Factor {
    /// Which weighted axis this factor explains.
    pub kind: FactorKind,
    /// Axis weight from `thresholds::HEALTH_WEIGHT_*` (echoed so consumers
    /// need no threshold import).
    pub weight: f64,
    /// Points deducted from 100 by this axis (0.0 when fully healthy).
    pub contribution: f64,
    /// Raw measurement behind the verdict.
    pub detail: FactorDetail,
}

/// Score plus ordered contributing factors (plan P2-T4 contract).
#[derive(Debug, Clone, PartialEq)]
pub struct ScoreResult {
    /// 0–100, rounded to the nearest integer and clamped into range.
    pub score: u8,
    /// All seven factors, sorted by `contribution` descending (ties: weight
    /// descending, then [`FactorKind`] ordinal). Always length 7 — a healthy
    /// machine still carries its (zero-contribution) factors so the UI can
    /// affirmatively explain good health ("Memory pressure is low.").
    pub factors: Vec<Factor>,
}

impl ScoreResult {
    /// Category label source for this score, banded exactly at the
    /// `HEALTH_SCORE_*_MIN` constants.
    #[must_use]
    pub fn category(&self) -> HealthCategory {
        HealthCategory::from_score(self.score)
    }
}

/// Health label bands (spec examples: 92 → Excellent, 41 → Needs Attention).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum HealthCategory {
    /// Score ≥ `HEALTH_SCORE_EXCELLENT_MIN`.
    Excellent,
    /// Score ≥ `HEALTH_SCORE_GOOD_MIN`.
    Good,
    /// Score ≥ `HEALTH_SCORE_FAIR_MIN`.
    Fair,
    /// Score ≥ `HEALTH_SCORE_NEEDS_ATTENTION_MIN`.
    NeedsAttention,
    /// Below `NEEDS_ATTENTION_MIN`.
    Critical,
}

impl HealthCategory {
    /// Band a score using only the `thresholds` constants — no literals.
    #[must_use]
    pub fn from_score(score: u8) -> Self {
        if score >= HEALTH_SCORE_EXCELLENT_MIN {
            HealthCategory::Excellent
        } else if score >= HEALTH_SCORE_GOOD_MIN {
            HealthCategory::Good
        } else if score >= HEALTH_SCORE_FAIR_MIN {
            HealthCategory::Fair
        } else if score >= HEALTH_SCORE_NEEDS_ATTENTION_MIN {
            HealthCategory::NeedsAttention
        } else {
            HealthCategory::Critical
        }
    }

    /// Stable display label matching the spec's example vocabulary.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            HealthCategory::Excellent => "Excellent",
            HealthCategory::Good => "Good",
            HealthCategory::Fair => "Fair",
            HealthCategory::NeedsAttention => "Needs Attention",
            HealthCategory::Critical => "Critical",
        }
    }
}

/// Compute the memory health score (pure, deterministic, allocation-light).
///
/// Every axis is reduced to a quality in `[0.0, 1.0]` (1.0 = fully healthy),
/// banded exclusively against `thresholds` constants with piecewise-linear
/// interpolation inside each band so scores move smoothly instead of stepping
/// at band edges. The score is the weighted sum scaled to 0–100 and rounded;
/// each factor's contribution is what that axis deducted from a perfect 100.
#[must_use]
pub fn health_score(inputs: &HealthInputs) -> ScoreResult {
    let mut factors = Vec::with_capacity(7);

    // ── Memory pressure ─────────────────────────────────────────────────────
    let mp_quality = level_quality(inputs.memory_pressure);
    factors.push(make_factor(
        FactorKind::MemoryPressure,
        mp_quality,
        FactorDetail::PressureLevel {
            level: inputs.memory_pressure,
        },
    ));

    // ── Available memory (absolute MiB; higher is better) ───────────────────
    let am_quality = available_quality_mb(inputs.available_mb);
    factors.push(make_factor(
        FactorKind::AvailableMemory,
        am_quality,
        FactorDetail::AvailableMb {
            available_mb: inputs.available_mb,
        },
    ));

    // ── Commit pressure (higher is worse; >1.0 clamps to zero quality) ──────
    let cp_quality = higher_worse_quality(
        inputs.commit_ratio,
        PRESSURE_COMMIT_RATIO_CRITICAL,
        PRESSURE_COMMIT_RATIO_HIGH,
        PRESSURE_COMMIT_RATIO_MODERATE,
        PRESSURE_COMMIT_RATIO_LOW,
    );
    factors.push(factor_opt(
        FactorKind::CommitPressure,
        cp_quality,
        FactorDetail::CommitRatio {
            ratio: inputs.commit_ratio,
        },
    ));

    // ── Paging activity ─────────────────────────────────────────────────────
    let pa_quality = inputs.paging_pages_in_per_sec.and_then(|rate| {
        higher_worse_quality(
            rate,
            PRESSURE_PAGES_IN_PER_SEC_CRITICAL,
            PRESSURE_PAGES_IN_PER_SEC_HIGH,
            PRESSURE_PAGES_IN_PER_SEC_MODERATE,
            PRESSURE_PAGES_IN_PER_SEC_LOW,
        )
    });
    factors.push(factor_opt(
        FactorKind::PagingActivity,
        pa_quality,
        FactorDetail::PagingRate {
            pages_in_per_sec: inputs.paging_pages_in_per_sec,
        },
    ));

    // ── Sustained pressure (fraction of window ≥ MODERATE) ───────────────────
    let sp_fraction = usable_fraction(inputs.sustained_pressure_fraction);
    let sp_quality = QUALITY_LADDER[4] - sp_fraction;
    factors.push(make_factor(
        FactorKind::SustainedPressure,
        sp_quality,
        FactorDetail::SustainedFraction {
            fraction: inputs.sustained_pressure_fraction,
        },
    ));

    // ── Kernel pool behavior ────────────────────────────────────────────────
    let kp_quality = inputs.kernel_pool_pressure_ratio.and_then(|ratio| {
        higher_worse_quality(
            ratio,
            HEALTH_POOL_RATIO_CRITICAL,
            HEALTH_POOL_RATIO_HIGH,
            HEALTH_POOL_RATIO_MODERATE,
            HEALTH_POOL_RATIO_LOW,
        )
    });
    factors.push(factor_opt(
        FactorKind::KernelPool,
        kp_quality,
        FactorDetail::PoolRatio {
            ratio: inputs.kernel_pool_pressure_ratio,
        },
    ));

    // ── Abnormal growth verdict ─────────────────────────────────────────────
    let gr_quality = match inputs.abnormal_growth_detected {
        Some(true) => QUALITY_LADDER[0],
        _ => QUALITY_LADDER[4],
    };
    factors.push(make_factor(
        FactorKind::AbnormalGrowth,
        gr_quality,
        FactorDetail::GrowthDetected {
            detected: inputs.abnormal_growth_detected,
        },
    ));

    // Score = Σ(weight × quality) × 100, rounded, clamped. Since
    // contribution = weight × (1 − quality) × 100, quality reconstructs as
    // weight − contribution/100; summing that avoids a parallel quality list.
    let weighted: f64 = factors
        .iter()
        .map(|f| f.weight - f.contribution / 100.0)
        .sum();
    let score = ((weighted * 100.0).round().clamp(0.0, 100.0)) as u8;

    // Most-damaging first; deterministic tie-breaks: heavier weight wins,
    // then canonical kind order.
    factors.sort_by(|a, b| {
        b.contribution
            .total_cmp(&a.contribution)
            .then_with(|| b.weight.total_cmp(&a.weight))
            .then_with(|| a.kind.cmp(&b.kind))
    });

    ScoreResult { score, factors }
}

/// Assemble one factor from a known-good quality.
fn make_factor(kind: FactorKind, quality: f64, detail: FactorDetail) -> Factor {
    Factor {
        kind,
        weight: kind.weight(),
        contribution: kind.weight() * (1.0 - quality) * 100.0,
        detail,
    }
}

/// `None`-honesty wrapper: absent/unusable evidence gets full credit.
fn factor_opt(kind: FactorKind, quality: Option<f64>, detail: FactorDetail) -> Factor {
    make_factor(kind, quality.unwrap_or(QUALITY_LADDER[4]), detail)
}

/// Map a [`PressureLevel`] onto the quality ladder via its severity order.
fn level_quality(level: PressureLevel) -> f64 {
    let severity = match level {
        PressureLevel::Normal => 0,
        PressureLevel::Low => 1,
        PressureLevel::Moderate => 2,
        PressureLevel::High => 3,
        PressureLevel::Critical => 4,
    };
    QUALITY_LADDER[4 - severity]
}

/// Quality for the available-MiB axis (higher MiB is better), interpolating
/// inside each pressure band: entering a band from above starts at the band's
/// ladder step and slides toward the next-worse step as MiB falls. Edges are
/// inclusive exactly like the pressure classifier (`<=`), so the two engines
/// agree on which band any given reading is in.
fn available_quality_mb(available_mb: u64) -> f64 {
    let v = available_mb as f64;
    let (crit, high, moderate, low) = (
        PRESSURE_AVAILABLE_MB_CRITICAL as f64,
        PRESSURE_AVAILABLE_MB_HIGH as f64,
        PRESSURE_AVAILABLE_MB_MODERATE as f64,
        PRESSURE_AVAILABLE_MB_LOW as f64,
    );
    if v <= crit {
        QUALITY_LADDER[0]
    } else if v <= high {
        lerp_up(crit, v, high, QUALITY_LADDER[0], QUALITY_LADDER[1])
    } else if v <= moderate {
        lerp_up(high, v, moderate, QUALITY_LADDER[1], QUALITY_LADDER[2])
    } else if v <= low {
        lerp_up(moderate, v, low, QUALITY_LADDER[2], QUALITY_LADDER[3])
    } else {
        QUALITY_LADDER[4]
    }
}

/// Linear interpolation of quality between two MiB/ratio anchors.
fn lerp_up(lo: f64, v: f64, hi: f64, q_lo: f64, q_hi: f64) -> f64 {
    let t = (v - lo) / (hi - lo);
    q_lo + t * (q_hi - q_lo)
}

/// Shared banding for every "higher is worse" ratio/rate axis.
///
/// Inclusive lower bounds mirror `pressure::ratio_axis_level`: exactly the
/// critical constant scores zero quality, exactly the low constant scores
/// `0.75`, below the low constant is fully healthy. Returns `None` when the
/// value is unusable evidence (negative or non-finite) so the caller grants
/// full credit instead of a silent band.
fn higher_worse_quality(
    value: f64,
    critical: f64,
    high: f64,
    moderate: f64,
    low: f64,
) -> Option<f64> {
    if !value.is_finite() || value < 0.0 {
        return None;
    }
    Some(if value >= critical {
        QUALITY_LADDER[0]
    } else if value >= high {
        // Slide .25 → 0 between HIGH and CRITICAL.
        lerp_up(high, value, critical, QUALITY_LADDER[1], QUALITY_LADDER[0])
    } else if value >= moderate {
        lerp_up(moderate, value, high, QUALITY_LADDER[2], QUALITY_LADDER[1])
    } else if value >= low {
        lerp_up(low, value, moderate, QUALITY_LADDER[3], QUALITY_LADDER[2])
    } else {
        QUALITY_LADDER[4]
    })
}

/// Sanitize the sustained-pressure fraction: non-finite → unobserved (0.0),
/// negatives → 0.0, anything above 1.0 clamps to a full-window penalty.
fn usable_fraction(fraction: f64) -> f64 {
    if !fraction.is_finite() || fraction < 0.0 {
        0.0
    } else if fraction > 1.0 {
        1.0
    } else {
        fraction
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Quiet desktop baseline: every axis fully healthy → 100.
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

    /// Spec Section 9 example 1 — "92 / 100, Excellent": quiet machine whose
    /// only deductions are modest available memory sliding through the
    /// moderate band (7.5 points) and a brief recent-sustain history
    /// (0.8 points).
    fn spec_excellent() -> HealthInputs {
        HealthInputs {
            available_mb: 3072,
            sustained_pressure_fraction: 0.08,
            ..pristine()
        }
    }

    /// Spec Section 9 example 2 — "41 / 100, Needs Attention": high pressure,
    /// low availability, elevated commit, real paging, pools under strain
    /// (18.75 + 12.5 + 10.5 + 6.75 + 6.25 + 4 points).
    fn spec_needs_attention() -> HealthInputs {
        HealthInputs {
            memory_pressure: PressureLevel::High,
            available_mb: 1536,
            commit_ratio: 0.78,
            paging_pages_in_per_sec: Some(84.0),
            sustained_pressure_fraction: 0.40,
            kernel_pool_pressure_ratio: Some(0.05),
            abnormal_growth_detected: Some(false),
        }
    }

    // ── Table-driven cases (plan: ≥12 rows incl. both spec examples) ────────

    struct Case {
        name: &'static str,
        inputs: HealthInputs,
        expected_score: u8,
        expected_category: HealthCategory,
        /// Expected first factor, when the row pins the explanation lead.
        expected_top: Option<FactorKind>,
    }

    fn cases() -> Vec<Case> {
        vec![
            Case {
                name: "spec_example_excellent_92",
                inputs: spec_excellent(),
                expected_score: 92,
                expected_category: HealthCategory::Excellent,
                expected_top: Some(FactorKind::AvailableMemory),
            },
            Case {
                name: "spec_example_needs_attention_41",
                inputs: spec_needs_attention(),
                expected_score: 41,
                expected_category: HealthCategory::NeedsAttention,
                expected_top: Some(FactorKind::MemoryPressure),
            },
            Case {
                name: "all_perfect_is_100",
                inputs: pristine(),
                expected_score: 100,
                expected_category: HealthCategory::Excellent,
                expected_top: None,
            },
            Case {
                name: "all_terrible_is_0",
                inputs: HealthInputs {
                    memory_pressure: PressureLevel::Critical,
                    available_mb: 256,
                    commit_ratio: 1.50,
                    paging_pages_in_per_sec: Some(2000.0),
                    sustained_pressure_fraction: 1.0,
                    kernel_pool_pressure_ratio: Some(0.30),
                    abnormal_growth_detected: Some(true),
                },
                expected_score: 0,
                expected_category: HealthCategory::Critical,
                expected_top: Some(FactorKind::MemoryPressure),
            },
            Case {
                name: "pdh_absent_never_manufactures_urgency",
                inputs: HealthInputs {
                    paging_pages_in_per_sec: None,
                    ..pristine()
                },
                expected_score: 100,
                expected_category: HealthCategory::Excellent,
                expected_top: None,
            },
            Case {
                name: "pool_unmeasured_never_manufactures_urgency",
                inputs: HealthInputs {
                    kernel_pool_pressure_ratio: None,
                    ..pristine()
                },
                expected_score: 100,
                expected_category: HealthCategory::Excellent,
                expected_top: None,
            },
            Case {
                name: "garbage_commit_and_negative_paging_are_no_evidence",
                inputs: HealthInputs {
                    commit_ratio: f64::NAN,
                    paging_pages_in_per_sec: Some(-5.0),
                    sustained_pressure_fraction: f64::NAN,
                    ..pristine()
                },
                expected_score: 100,
                expected_category: HealthCategory::Excellent,
                expected_top: None,
            },
            Case {
                name: "avail_at_critical_floor_deducts_full_weight",
                inputs: HealthInputs {
                    available_mb: PRESSURE_AVAILABLE_MB_CRITICAL,
                    ..pristine()
                },
                expected_score: 80,
                expected_category: HealthCategory::Good,
                expected_top: Some(FactorKind::AvailableMemory),
            },
            Case {
                name: "avail_at_low_edge_scores_step_not_cliff",
                inputs: HealthInputs {
                    available_mb: PRESSURE_AVAILABLE_MB_LOW,
                    ..pristine()
                },
                expected_score: 95,
                expected_category: HealthCategory::Excellent,
                expected_top: Some(FactorKind::AvailableMemory),
            },
            Case {
                name: "commit_overcommit_clamps_to_zero_quality",
                inputs: HealthInputs {
                    commit_ratio: 1.10,
                    ..pristine()
                },
                expected_score: 85,
                expected_category: HealthCategory::Excellent,
                expected_top: Some(FactorKind::CommitPressure),
            },
            Case {
                name: "paging_mid_band_interpolates",
                inputs: HealthInputs {
                    paging_pages_in_per_sec: Some(300.0),
                    ..pristine()
                },
                expected_score: 91,
                expected_category: HealthCategory::Excellent,
                expected_top: Some(FactorKind::PagingActivity),
            },
            Case {
                name: "fully_sustained_window_costs_ten_points",
                inputs: HealthInputs {
                    sustained_pressure_fraction: 1.0,
                    ..pristine()
                },
                expected_score: 90,
                expected_category: HealthCategory::Excellent,
                expected_top: Some(FactorKind::SustainedPressure),
            },
            Case {
                name: "pool_at_critical_band_costs_ten_points",
                inputs: HealthInputs {
                    kernel_pool_pressure_ratio: Some(HEALTH_POOL_RATIO_CRITICAL),
                    ..pristine()
                },
                expected_score: 90,
                expected_category: HealthCategory::Excellent,
                expected_top: Some(FactorKind::KernelPool),
            },
            Case {
                name: "growth_flagged_alone_costs_five_points",
                inputs: HealthInputs {
                    abnormal_growth_detected: Some(true),
                    ..pristine()
                },
                expected_score: 95,
                expected_category: HealthCategory::Excellent,
                expected_top: Some(FactorKind::AbnormalGrowth),
            },
            Case {
                name: "moderate_mix_lands_fair",
                inputs: HealthInputs {
                    memory_pressure: PressureLevel::Moderate,
                    available_mb: 2200,
                    commit_ratio: 0.72,
                    paging_pages_in_per_sec: Some(150.0),
                    sustained_pressure_fraction: 0.5,
                    kernel_pool_pressure_ratio: Some(0.045),
                    abnormal_growth_detected: Some(false),
                },
                // Deductions: 12.5 + 9.62890625 + 8.25 + 7.96875 + 5 + 5.625
                // = 48.97265625 → 51.03 → 51 (Fair band).
                expected_score: 51,
                expected_category: HealthCategory::Fair,
                expected_top: Some(FactorKind::MemoryPressure),
            },
            Case {
                name: "avail_plus_pool_hits_good_boundary_exactly",
                inputs: HealthInputs {
                    available_mb: PRESSURE_AVAILABLE_MB_CRITICAL,
                    kernel_pool_pressure_ratio: Some(HEALTH_POOL_RATIO_CRITICAL),
                    ..pristine()
                },
                expected_score: 70,
                expected_category: HealthCategory::Good,
                expected_top: Some(FactorKind::AvailableMemory),
            },
            Case {
                name: "pressure_avail_commit_pool_hit_needs_attention_boundary",
                inputs: HealthInputs {
                    memory_pressure: PressureLevel::Critical,
                    available_mb: PRESSURE_AVAILABLE_MB_CRITICAL,
                    commit_ratio: PRESSURE_COMMIT_RATIO_CRITICAL,
                    kernel_pool_pressure_ratio: Some(HEALTH_POOL_RATIO_CRITICAL),
                    ..pristine()
                },
                expected_score: HEALTH_SCORE_NEEDS_ATTENTION_MIN,
                expected_category: HealthCategory::NeedsAttention,
                expected_top: Some(FactorKind::MemoryPressure),
            },
        ]
    }

    #[test]
    fn table_driven_scores_match_expected() {
        for case in cases() {
            let result = health_score(&case.inputs);

            assert_eq!(
                result.score, case.expected_score,
                "case `{}` scored {}",
                case.name, result.score
            );
            assert_eq!(
                result.category(),
                case.expected_category,
                "case `{}` categorized {:?}",
                case.name,
                result.category()
            );
            if let Some(top) = case.expected_top {
                assert_eq!(
                    result.factors[0].kind, top,
                    "case `{}` led with {:?}",
                    case.name, result.factors[0].kind
                );
            }

            // Structural invariants that must hold for every row.
            assert_eq!(
                result.factors.len(),
                7,
                "case `{}` must always carry all seven factors",
                case.name
            );

            // Factors sorted by contribution desc (total_cmp keeps NaN out of
            // UB territory even though contributions cannot be NaN today).
            for pair in result.factors.windows(2) {
                assert!(
                    pair[0].contribution >= pair[1].contribution,
                    "case `{}` factors not sorted by contribution desc",
                    case.name
                );
            }

            // Contributions reconcile with the score: Σ deficit ≈ 100 − score
            // (within half a point of rounding).
            let total: f64 = result.factors.iter().map(|f| f.contribution).sum();
            let expected_total = 100.0 - f64::from(result.score);
            assert!(
                (total - expected_total).abs() <= 0.5 + 1e-9,
                "case `{}` contributions sum {total} but 100-score is {expected_total}",
                case.name
            );

            // Weights echo thresholds exactly; details pair with kinds.
            for factor in &result.factors {
                assert_eq!(factor.weight, factor.kind.weight(), "case `{}`", case.name);
                let paired = matches!(
                    (&factor.detail, factor.kind),
                    (
                        FactorDetail::PressureLevel { .. },
                        FactorKind::MemoryPressure
                    ) | (
                        FactorDetail::AvailableMb { .. },
                        FactorKind::AvailableMemory
                    ) | (FactorDetail::CommitRatio { .. }, FactorKind::CommitPressure)
                        | (FactorDetail::PagingRate { .. }, FactorKind::PagingActivity)
                        | (
                            FactorDetail::SustainedFraction { .. },
                            FactorKind::SustainedPressure
                        )
                        | (FactorDetail::PoolRatio { .. }, FactorKind::KernelPool)
                        | (
                            FactorDetail::GrowthDetected { .. },
                            FactorKind::AbnormalGrowth
                        )
                );
                assert!(
                    paired,
                    "case `{}` factor {:?} has mismatched detail",
                    case.name, factor.kind
                );
            }
        }
    }

    /// Pristine machine: every factor must be a zero-contribution entry so
    /// the UI can still affirmatively explain good health.
    #[test]
    fn perfect_machine_carries_zero_contribution_factors_in_weight_order() {
        let result = health_score(&pristine());
        for factor in &result.factors {
            assert_eq!(
                factor.contribution, 0.0,
                "{:?} should deduct nothing on a pristine machine",
                factor.kind
            );
        }
        // All tied at 0 → deterministic fallback order: weight desc, kind asc.
        let expected_order = [
            FactorKind::MemoryPressure,
            FactorKind::AvailableMemory,
            FactorKind::CommitPressure,
            FactorKind::PagingActivity,
            FactorKind::SustainedPressure,
            FactorKind::KernelPool,
            FactorKind::AbnormalGrowth,
        ];
        let actual: Vec<FactorKind> = result.factors.iter().map(|f| f.kind).collect();
        assert_eq!(actual, expected_order);
    }

    /// The 41-point case must lead with exactly the spec's narrative order:
    /// pressure, then availability, then the other damaged axes.
    #[test]
    fn needs_attention_case_orders_factors_most_damaged_first() {
        let result = health_score(&spec_needs_attention());
        let kinds: Vec<FactorKind> = result.factors.iter().map(|f| f.kind).collect();
        assert_eq!(
            kinds,
            vec![
                FactorKind::MemoryPressure,
                FactorKind::AvailableMemory,
                FactorKind::CommitPressure,
                FactorKind::PagingActivity,
                FactorKind::KernelPool,
                FactorKind::SustainedPressure,
                FactorKind::AbnormalGrowth,
            ]
        );
    }

    /// Same inputs twice → identical output, byte for byte (purity pin).
    #[test]
    fn pure_function_is_deterministic() {
        let a = health_score(&spec_needs_attention());
        let b = health_score(&spec_needs_attention());
        assert_eq!(a, b);

        let c = health_score(&spec_excellent());
        let d = health_score(&spec_excellent());
        assert_eq!(c, d);
    }

    /// Walking any single axis monotonically worse must never raise the
    /// score — the core "weighted blend behaves sensibly" property.
    #[test]
    fn degrading_any_axis_never_increases_score() {
        fn assert_non_increasing(scores: &[u8], axis: &str) {
            for pair in scores.windows(2) {
                assert!(pair[0] >= pair[1], "{axis} walk increased score: {pair:?}");
            }
        }

        // Available MiB, best → worst.
        let avail_walk: Vec<u8> = [
            PRESSURE_AVAILABLE_MB_LOW * 4,
            PRESSURE_AVAILABLE_MB_LOW,
            PRESSURE_AVAILABLE_MB_MODERATE,
            PRESSURE_AVAILABLE_MB_HIGH,
            PRESSURE_AVAILABLE_MB_CRITICAL,
            0,
        ]
        .iter()
        .map(|&mb| {
            health_score(&HealthInputs {
                available_mb: mb,
                ..pristine()
            })
            .score
        })
        .collect();
        assert_non_increasing(&avail_walk, "available_mb");

        // Ratio-style axes sharing the same ladder shape.
        let ratio_walk = [0.30_f64, 0.60, 0.75, 0.85, 0.95];
        for (axis, apply) in [
            (
                "commit_ratio",
                (|i: &mut HealthInputs, v: f64| i.commit_ratio = v) as fn(&mut HealthInputs, f64),
            ),
            ("kernel_pool", |i: &mut HealthInputs, v: f64| {
                i.kernel_pool_pressure_ratio = Some(v)
            }),
        ] {
            let scores: Vec<u8> = ratio_walk
                .iter()
                .map(|&v| {
                    let mut i = pristine();
                    apply(&mut i, v);
                    health_score(&i).score
                })
                .collect();
            assert_non_increasing(&scores, axis);
        }

        // Paging rates.
        let pages_scores: Vec<u8> = [2.0, 30.0, 150.0, 600.0, 1200.0]
            .iter()
            .map(|&rate| {
                health_score(&HealthInputs {
                    paging_pages_in_per_sec: Some(rate),
                    ..pristine()
                })
                .score
            })
            .collect();
        assert_non_increasing(&pages_scores, "pages_in");

        // Sustained fraction.
        let sustain_scores: Vec<u8> = [0.0, 0.25, 0.5, 0.75, 1.0]
            .iter()
            .map(|&frac| {
                health_score(&HealthInputs {
                    sustained_pressure_fraction: frac,
                    ..pristine()
                })
                .score
            })
            .collect();
        assert_non_increasing(&sustain_scores, "sustained_fraction");

        // Pressure severity order.
        let pressure_scores: Vec<u8> = [
            PressureLevel::Normal,
            PressureLevel::Low,
            PressureLevel::Moderate,
            PressureLevel::High,
            PressureLevel::Critical,
        ]
        .iter()
        .map(|&level| {
            health_score(&HealthInputs {
                memory_pressure: level,
                ..pristine()
            })
            .score
        })
        .collect();
        assert_non_increasing(&pressure_scores, "pressure_level");

        // Growth verdict: unmeasured and clean are both full credit; flagged
        // costs exactly its weight.
        assert_eq!(
            health_score(&HealthInputs {
                abnormal_growth_detected: None,
                ..pristine()
            })
            .score,
            100
        );
        assert_eq!(
            health_score(&HealthInputs {
                abnormal_growth_detected: Some(false),
                ..pristine()
            })
            .score,
            100
        );
        assert_eq!(
            health_score(&HealthInputs {
                abnormal_growth_detected: Some(true),
                ..pristine()
            })
            .score,
            95
        );
    }

    /// Category boundaries sit exactly on the `thresholds` constants.
    #[test]
    fn category_bands_match_threshold_constants() {
        assert_eq!(
            HealthCategory::from_score(HEALTH_SCORE_EXCELLENT_MIN),
            HealthCategory::Excellent
        );
        assert_eq!(
            HealthCategory::from_score(HEALTH_SCORE_EXCELLENT_MIN - 1),
            HealthCategory::Good
        );
        assert_eq!(
            HealthCategory::from_score(HEALTH_SCORE_GOOD_MIN),
            HealthCategory::Good
        );
        assert_eq!(
            HealthCategory::from_score(HEALTH_SCORE_GOOD_MIN - 1),
            HealthCategory::Fair
        );
        assert_eq!(
            HealthCategory::from_score(HEALTH_SCORE_FAIR_MIN),
            HealthCategory::Fair
        );
        assert_eq!(
            HealthCategory::from_score(HEALTH_SCORE_FAIR_MIN - 1),
            HealthCategory::NeedsAttention
        );
        assert_eq!(
            HealthCategory::from_score(HEALTH_SCORE_NEEDS_ATTENTION_MIN),
            HealthCategory::NeedsAttention
        );
        assert_eq!(
            HealthCategory::from_score(HEALTH_SCORE_NEEDS_ATTENTION_MIN - 1),
            HealthCategory::Critical
        );
        assert_eq!(HealthCategory::from_score(0), HealthCategory::Critical);
        assert_eq!(HealthCategory::from_score(100), HealthCategory::Excellent);
    }

    /// Labels match the spec example vocabulary verbatim.
    #[test]
    fn category_labels_match_spec_vocabulary() {
        assert_eq!(HealthCategory::Excellent.label(), "Excellent");
        assert_eq!(HealthCategory::Good.label(), "Good");
        assert_eq!(HealthCategory::Fair.label(), "Fair");
        assert_eq!(HealthCategory::NeedsAttention.label(), "Needs Attention");
        assert_eq!(HealthCategory::Critical.label(), "Critical");
    }

    /// Extreme garbage across every axis stays inside 0..=100 without
    /// panicking, and unusable values keep their honesty (infinite/negative
    /// rates are non-evidence → credit, not penalties).
    #[test]
    fn extreme_inputs_stay_in_range_without_panicking() {
        // Deductions: Critical pressure (.25) + overcommit ratio ≥ critical
        // (.15) + growth flagged (.05) = .45. Infinite paging and negative
        // pool ratio are rejected as non-evidence; u64::MAX avail and the
        // negative sustained fraction are clamped/scored as healthy.
        let extremes = HealthInputs {
            memory_pressure: PressureLevel::Critical,
            available_mb: u64::MAX,
            commit_ratio: 42.0,
            paging_pages_in_per_sec: Some(f64::INFINITY),
            sustained_pressure_fraction: -17.0,
            kernel_pool_pressure_ratio: Some(-1.0),
            abnormal_growth_detected: Some(true),
        };
        assert_eq!(health_score(&extremes).score, 55);
        // Deterministic under repetition.
        assert_eq!(health_score(&extremes), health_score(&extremes));

        // Every axis at its worst *usable* value must reach exactly zero.
        let worst_realistic = HealthInputs {
            memory_pressure: PressureLevel::Critical,
            available_mb: 0,
            commit_ratio: 2.0,
            paging_pages_in_per_sec: Some(f64::MAX),
            sustained_pressure_fraction: 1.0,
            kernel_pool_pressure_ratio: Some(1.0),
            abnormal_growth_detected: Some(true),
        };
        assert_eq!(health_score(&worst_realistic).score, 0);
    }

    /// Interpolation sanity: midpoints between band edges land halfway
    /// between the ladder steps, and inclusive edges agree with the
    /// pressure classifier's band membership.
    #[test]
    fn band_edges_are_inclusive_and_midpoints_interpolate() {
        // Exactly at LOW commit constant → 0.75 (matches Moderate→Low edge).
        let at_low = higher_worse_quality(
            PRESSURE_COMMIT_RATIO_LOW,
            PRESSURE_COMMIT_RATIO_CRITICAL,
            PRESSURE_COMMIT_RATIO_HIGH,
            PRESSURE_COMMIT_RATIO_MODERATE,
            PRESSURE_COMMIT_RATIO_LOW,
        );
        assert_eq!(at_low, Some(0.75));

        // Halfway between LOW (0.75) and MODERATE (0.5) → 0.625.
        let mid = (PRESSURE_COMMIT_RATIO_LOW + PRESSURE_COMMIT_RATIO_MODERATE) / 2.0;
        let at_mid = higher_worse_quality(
            mid,
            PRESSURE_COMMIT_RATIO_CRITICAL,
            PRESSURE_COMMIT_RATIO_HIGH,
            PRESSURE_COMMIT_RATIO_MODERATE,
            PRESSURE_COMMIT_RATIO_LOW,
        );
        assert_eq!(at_mid, Some(0.625));

        // Available-MiB edges mirror pressure.rs inclusivity.
        assert_eq!(available_quality_mb(PRESSURE_AVAILABLE_MB_CRITICAL), 0.0);
        assert_eq!(available_quality_mb(PRESSURE_AVAILABLE_MB_HIGH), 0.25);
        assert_eq!(available_quality_mb(PRESSURE_AVAILABLE_MB_MODERATE), 0.5);
        assert_eq!(available_quality_mb(PRESSURE_AVAILABLE_MB_LOW), 0.75);
        assert_eq!(available_quality_mb(PRESSURE_AVAILABLE_MB_LOW + 1), 1.0);
    }
}
