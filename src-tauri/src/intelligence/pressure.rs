//! Memory pressure engine (plan P2-T3, spec Section 8).
//!
//! Two layers, both pure and clock-free:
//!
//! 1. [`classify`] — instantaneous classification over [`PressureInputs`].
//!    Deliberately **not** a RAM-percentage check: spec Section 8 mandates
//!    combining absolute available MB, commit ratio, sustained pages-in,
//!    hard-fault rate, and working-set pressure, then taking the *worst* axis.
//!    A system using 90% RAM with low paging and healthy headroom is NORMAL;
//!    70% RAM with sustained paging is real pressure (HIGH). Every band comes
//!    from [`crate::intelligence::thresholds`] — no local numeric decisions
//!    (single-source rule, spec Section 8 determinism requirement).
//!
//! 2. [`HysteresisState`] — temporal smoothing so the level cannot flap.
//!    Escalating one level requires [`HYSTERESIS_ESCALATE_SECS`] (15 s) of
//!    continuously worse readings; de-escalating requires
//!    [`HYSTERESIS_DEESCALATE_SECS`] (30 s) of continuously better readings.
//!    Any reading on the other side of the current level — including an equal
//!    one — discards the accrued credit, so oscillating input produces a
//!    steady output.
//!
//! Honesty rules inherited from the platform layer: absent paging telemetry
//! (`None`, e.g. PDH unavailable since P2-T2) means "this axis contributes
//! nothing", **not** "no paging". A non-finite or negative rate is treated the
//! same way rather than being silently coerced to a band.

use std::cmp::Ordering;
use std::collections::VecDeque;
use std::sync::Arc;

use parking_lot::Mutex;

use crate::intelligence::thresholds::{
    HYSTERESIS_DEESCALATE_SECS, HYSTERESIS_ESCALATE_SECS, PRESSURE_AVAILABLE_MB_CRITICAL,
    PRESSURE_AVAILABLE_MB_HIGH, PRESSURE_AVAILABLE_MB_LOW, PRESSURE_AVAILABLE_MB_MODERATE,
    PRESSURE_COMMIT_RATIO_CRITICAL, PRESSURE_COMMIT_RATIO_HIGH, PRESSURE_COMMIT_RATIO_LOW,
    PRESSURE_COMMIT_RATIO_MODERATE, PRESSURE_HARD_FAULTS_PER_SEC_CRITICAL,
    PRESSURE_HARD_FAULTS_PER_SEC_HIGH, PRESSURE_HARD_FAULTS_PER_SEC_LOW,
    PRESSURE_HARD_FAULTS_PER_SEC_MODERATE, PRESSURE_PAGES_IN_PER_SEC_CRITICAL,
    PRESSURE_PAGES_IN_PER_SEC_HIGH, PRESSURE_PAGES_IN_PER_SEC_LOW,
    PRESSURE_PAGES_IN_PER_SEC_MODERATE, PRESSURE_WORKING_SET_RATIO_CRITICAL,
    PRESSURE_WORKING_SET_RATIO_HIGH, PRESSURE_WORKING_SET_RATIO_LOW,
    PRESSURE_WORKING_SET_RATIO_MODERATE,
};

/// One pressure sample: timestamp millis + level (plan P4-T3 ring).
pub type PressureSample = (u64, PressureLevel);

/// Shared ring for Smart Optimize sustained-HIGH gate (plan P4-T3).
pub type PressureRing = Arc<Mutex<VecDeque<PressureSample>>>;

/// Memory pressure classification (spec Section 8).
///
/// Variant order is the severity order: the derived [`Ord`] agrees with
/// `Normal < Low < Moderate < High < Critical`, which is what
/// [`HysteresisState`] and every future consumer (health score, Smart Optimize
/// trigger) rely on.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum PressureLevel {
    /// Comfortable headroom on every axis.
    #[default]
    Normal,
    /// First non-zero signal: something is rising but responsiveness is intact.
    Low,
    /// Measurable pressure worth surfacing in health explanations.
    Moderate,
    /// Real pressure; sustained HIGH feeds the Smart Optimize trigger later.
    High,
    /// Thrashing / allocation-failure territory.
    Critical,
}

impl PressureLevel {
    /// Uppercase wire/display label matching the spec Section 8 state list.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            PressureLevel::Normal => "NORMAL",
            PressureLevel::Low => "LOW",
            PressureLevel::Moderate => "MODERATE",
            PressureLevel::High => "HIGH",
            PressureLevel::Critical => "CRITICAL",
        }
    }

    /// One step more severe, or `None` at [`PressureLevel::Critical`].
    #[must_use]
    pub fn next_up(self) -> Option<Self> {
        match self {
            PressureLevel::Normal => Some(PressureLevel::Low),
            PressureLevel::Low => Some(PressureLevel::Moderate),
            PressureLevel::Moderate => Some(PressureLevel::High),
            PressureLevel::High => Some(PressureLevel::Critical),
            PressureLevel::Critical => None,
        }
    }

    /// One step less severe, or `None` at [`PressureLevel::Normal`].
    #[must_use]
    pub fn next_down(self) -> Option<Self> {
        match self {
            PressureLevel::Normal => None,
            PressureLevel::Low => Some(PressureLevel::Normal),
            PressureLevel::Moderate => Some(PressureLevel::Low),
            PressureLevel::High => Some(PressureLevel::Moderate),
            PressureLevel::Critical => Some(PressureLevel::High),
        }
    }
}

/// One instantaneous observation of the five pressure axes (plan P2-T3).
///
/// Plain primitives only — built by the caller from a
/// [`MemorySnapshot`](crate::platform::types::MemorySnapshot) plus its rolling
/// averages; this type owns no platform types and performs no I/O.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PressureInputs {
    /// Available physical memory in **absolute MiB** (free + standby). Spec
    /// Section 8: percentages alone must never drive classification — a fixed
    /// MiB floor means the same headroom regardless of host size.
    pub available_mb: u64,
    /// Commit usage divided by commit limit, fraction 0.0–1.0+. Values above
    /// 1.0 are possible while Windows grows the pagefile and are classified,
    /// not rejected.
    pub commit_ratio: f64,
    /// Sustained `Memory\Pages Input/sec` averaged over the rolling window
    /// ([`HYSTERESIS_SUSTAINED_PAGING_WINDOW_SECS`] upstream). `None` when the
    /// PDH counter is unavailable or the window is not yet full — absence
    /// contributes nothing and is never read as `0.0`.
    pub sustained_pages_in_per_sec: Option<f64>,
    /// Hard page faults/sec (`Memory\Page Faults/sec` hard subset). Same
    /// `None` honesty as [`Self::sustained_pages_in_per_sec`].
    pub hard_faults_per_sec: Option<f64>,
    /// Working-set pressure as a fraction of total RAM (sum of top-N process
    /// working sets / total physical). Until per-process aggregation lands,
    /// callers may pass `used / total` as a proxy — note that a proxy value of
    /// 0.90 legitimately fires the working-set axis; the spec's "90% used and
    /// healthy" example describes process working sets well below that.
    pub working_set_pressure: f64,
}

/// Classify one observation into a [`PressureLevel`] (pure, deterministic).
///
/// Each axis is banded independently against the threshold constants, then the
/// worst axis wins. Axes with unusable data (`None` rates, non-finite or
/// negative ratios) are skipped — classification proceeds on what is honestly
/// known; the always-present available-MiB axis guarantees a result.
#[must_use]
pub fn classify(inputs: &PressureInputs) -> PressureLevel {
    let axes = [
        Some(available_axis_level(inputs.available_mb)),
        ratio_axis_level(
            inputs.commit_ratio,
            PRESSURE_COMMIT_RATIO_CRITICAL,
            PRESSURE_COMMIT_RATIO_HIGH,
            PRESSURE_COMMIT_RATIO_MODERATE,
            PRESSURE_COMMIT_RATIO_LOW,
        ),
        inputs.sustained_pages_in_per_sec.and_then(|rate| {
            ratio_axis_level(
                rate,
                PRESSURE_PAGES_IN_PER_SEC_CRITICAL,
                PRESSURE_PAGES_IN_PER_SEC_HIGH,
                PRESSURE_PAGES_IN_PER_SEC_MODERATE,
                PRESSURE_PAGES_IN_PER_SEC_LOW,
            )
        }),
        inputs.hard_faults_per_sec.and_then(|rate| {
            ratio_axis_level(
                rate,
                PRESSURE_HARD_FAULTS_PER_SEC_CRITICAL,
                PRESSURE_HARD_FAULTS_PER_SEC_HIGH,
                PRESSURE_HARD_FAULTS_PER_SEC_MODERATE,
                PRESSURE_HARD_FAULTS_PER_SEC_LOW,
            )
        }),
        ratio_axis_level(
            inputs.working_set_pressure,
            PRESSURE_WORKING_SET_RATIO_CRITICAL,
            PRESSURE_WORKING_SET_RATIO_HIGH,
            PRESSURE_WORKING_SET_RATIO_MODERATE,
            PRESSURE_WORKING_SET_RATIO_LOW,
        ),
    ];
    axes.into_iter().flatten().max().unwrap_or_default()
}

/// Build [`PressureInputs`] from one plain-data memory snapshot.
///
/// The ONE shared mapping used by every layer that classifies pressure from a
/// snapshot — the sampler's history feed (P2-T7) and the optimization result
/// screen (P3-T6) — so the dashboard tile and the before/after report can
/// never disagree about a level. Encodes the documented honesty rules:
///
/// * available MiB is integer-divided (band edges are whole MiB);
/// * a zero commit limit makes the ratio undefined → non-finite sentinel,
///   which [`classify`] reads as "no evidence on this axis" (never 0.0);
/// * working-set pressure uses the documented `used / total` proxy until
///   per-process aggregation lands (same NaN sentinel at a zero total);
/// * both paging-rate axes stay `None` — no sustained rolling window exists
///   at single-snapshot granularity, and absence must never read as zero.
pub fn inputs_from_snapshot(snapshot: &crate::platform::types::MemorySnapshot) -> PressureInputs {
    const BYTES_PER_MIB: u64 = 1024 * 1024;
    let available_mb = snapshot.available_physical_bytes / BYTES_PER_MIB;
    let commit_ratio = if snapshot.commit_limit_bytes == 0 {
        f64::NAN
    } else {
        snapshot.commit_usage_bytes as f64 / snapshot.commit_limit_bytes as f64
    };
    let working_set_pressure = if snapshot.total_physical_bytes == 0 {
        f64::NAN
    } else {
        snapshot.used_physical_bytes as f64 / snapshot.total_physical_bytes as f64
    };
    PressureInputs {
        available_mb,
        commit_ratio,
        sustained_pages_in_per_sec: None,
        hard_faults_per_sec: None,
        working_set_pressure,
    }
}

/// Band the available-MiB axis. Upper bounds inclusive: exactly
/// [`PRESSURE_AVAILABLE_MB_CRITICAL`] MiB is `Critical`, exactly
/// [`PRESSURE_AVAILABLE_MB_LOW`] MiB is `Low`.
fn available_axis_level(available_mb: u64) -> PressureLevel {
    if available_mb <= PRESSURE_AVAILABLE_MB_CRITICAL {
        PressureLevel::Critical
    } else if available_mb <= PRESSURE_AVAILABLE_MB_HIGH {
        PressureLevel::High
    } else if available_mb <= PRESSURE_AVAILABLE_MB_MODERATE {
        PressureLevel::Moderate
    } else if available_mb <= PRESSURE_AVAILABLE_MB_LOW {
        PressureLevel::Low
    } else {
        PressureLevel::Normal
    }
}

/// Shared banding for every ratio/rate axis ("higher is worse").
///
/// Returns `None` when the value is not usable evidence — negative or
/// non-finite (`NaN` comparisons are all false and would otherwise silently
/// fall through to `Normal`). Band membership uses inclusive lower bounds:
/// exactly the `critical` constant is `Critical`, exactly `low` is `Low`.
fn ratio_axis_level(
    value: f64,
    critical: f64,
    high: f64,
    moderate: f64,
    low: f64,
) -> Option<PressureLevel> {
    if !value.is_finite() || value < 0.0 {
        return None;
    }
    Some(if value >= critical {
        PressureLevel::Critical
    } else if value >= high {
        PressureLevel::High
    } else if value >= moderate {
        PressureLevel::Moderate
    } else if value >= low {
        PressureLevel::Low
    } else {
        PressureLevel::Normal
    })
}

/// Direction a pending transition would move the smoothed level.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PendingDirection {
    Escalate,
    Deescalate,
}

/// Hysteresis state machine turning instantaneous classifications into a
/// stable reported level (spec Section 8 anti-flap requirement).
///
/// Semantics (documented because the tests pin them):
///
/// * A reading **worse** than the current level accrues escalation credit;
///   after [`HYSTERESIS_ESCALATE_SECS`] seconds of continuous worsening the
///   level moves up **one** step and credit restarts for the next step.
/// * A reading **better** than the current level accrues de-escalation
///   credit at the same rules with the longer [`HYSTERESIS_DEESCALATE_SECS`]
///   window (fast to alarm, slow to forgive).
/// * Any reading **equal to** the current level, or on the opposite side of
///   it, resets accrued credit to zero. This is what makes oscillating input
///   hold still instead of flapping.
/// * Continuous sustain tiles windows: 45 s of one call carrying
///   `elapsed_secs = 45` behaves identically to 45 one-second calls.
/// * Credit never steps the level past the raw reading that earned it, and
///   saturating arithmetic means no input can panic or wrap.
///
/// Pure with respect to time: the caller supplies elapsed seconds between
/// observations, so behavior is reproducible in tests regardless of wall
/// clock (same discipline as [`crate::monitor::cpu::CpuTracker`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HysteresisState {
    level: PressureLevel,
    pending: Option<PendingDirection>,
    pending_secs: u64,
}

impl HysteresisState {
    /// Start at [`PressureLevel::Normal`] with no accrued credit.
    #[must_use]
    pub fn new() -> Self {
        Self {
            level: PressureLevel::Normal,
            pending: None,
            pending_secs: 0,
        }
    }

    /// Current smoothed level.
    #[must_use]
    pub fn level(&self) -> PressureLevel {
        self.level
    }

    /// Feed one observation made `elapsed_secs` after the previous one and
    /// return the (possibly unchanged) smoothed level.
    ///
    /// `elapsed_secs = 0` is legal and simply cannot accrue credit; large
    /// deltas tile whole windows as described on the struct.
    pub fn step(&mut self, raw: PressureLevel, elapsed_secs: u64) -> PressureLevel {
        let direction = match raw.cmp(&self.level) {
            Ordering::Greater => Some(PendingDirection::Escalate),
            Ordering::Less => Some(PendingDirection::Deescalate),
            Ordering::Equal => None,
        };

        match direction {
            // Agreement (or a flip to the other side): sustain is broken.
            None => {
                self.pending = None;
                self.pending_secs = 0;
            }
            Some(dir) => {
                if self.pending != Some(dir) {
                    self.pending = Some(dir);
                    self.pending_secs = 0;
                }
                self.pending_secs = self.pending_secs.saturating_add(elapsed_secs);

                let window = match dir {
                    PendingDirection::Escalate => HYSTERESIS_ESCALATE_SECS,
                    PendingDirection::Deescalate => HYSTERESIS_DEESCALATE_SECS,
                };
                while self.pending_secs >= window {
                    // Never step past the raw reading that earned the credit.
                    let raw_reached = match dir {
                        PendingDirection::Escalate => self.level >= raw,
                        PendingDirection::Deescalate => self.level <= raw,
                    };
                    if raw_reached {
                        self.pending_secs = 0;
                        break;
                    }
                    let stepped = match dir {
                        PendingDirection::Escalate => match self.level.next_up() {
                            Some(next) => {
                                self.level = next;
                                true
                            }
                            // Defensive: unreachable while raw > level holds
                            // (Critical is the top of the order); kept so the
                            // loop can never spin regardless of future edits.
                            None => false,
                        },
                        PendingDirection::Deescalate => match self.level.next_down() {
                            Some(next) => {
                                self.level = next;
                                true
                            }
                            // Same defensiveness at the Normal floor.
                            None => false,
                        },
                    };
                    if !stepped {
                        self.pending_secs = 0;
                        break;
                    }
                    self.pending_secs -= window;
                }
            }
        }

        self.level
    }
}

impl Default for HysteresisState {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    // Threshold constants are already in scope through `use super::*` (the
    // parent imports them by name); asserting against those exact items keeps
    // the spec Section 8 "tests assert against these constants" rule.

    /// Quiet desktop: generous headroom on every axis.
    fn quiet_inputs() -> PressureInputs {
        PressureInputs {
            available_mb: 8192,
            commit_ratio: 0.40,
            sustained_pages_in_per_sec: Some(3.0),
            hard_faults_per_sec: Some(5.0),
            working_set_pressure: 0.35,
        }
    }

    fn with_avail(mb: u64) -> PressureInputs {
        PressureInputs {
            available_mb: mb,
            ..quiet_inputs()
        }
    }

    // ── Mandated scenarios (plan P2-T3) ─────────────────────────────────────

    /// Plan: "90% RAM + no paging -> NORMAL".
    ///
    /// Constructed on a 64 GiB host: 90% used leaves 6.4 GiB available —
    /// genuinely healthy absolute headroom (spec Section 8 conditions its
    /// example on "healthy available memory"). Process working sets sit at
    /// 35% of RAM; the rest of "used" is standby cache counted as available.
    /// Paging counters measure near zero.
    #[test]
    fn ninety_percent_ram_no_paging_is_normal() {
        let inputs = PressureInputs {
            available_mb: 6400,
            commit_ratio: 0.45,
            sustained_pages_in_per_sec: Some(2.0),
            hard_faults_per_sec: Some(4.0),
            working_set_pressure: 0.35,
        };
        assert_eq!(classify(&inputs), PressureLevel::Normal);

        // Counter-unavailable variant (PDH down): still honestly NORMAL —
        // missing paging data must not manufacture pressure.
        let no_pdh = PressureInputs {
            sustained_pages_in_per_sec: None,
            hard_faults_per_sec: None,
            ..inputs
        };
        assert_eq!(classify(&no_pdh), PressureLevel::Normal);
    }

    /// Plan: "70% RAM + sustained paging -> HIGH".
    ///
    /// 16 GiB host at 70% used: 4.8 GiB available (above the LOW avail band —
    /// proving RAM% alone does not decide), commit 0.72, sustained pages-in
    /// 600/s and hard faults 640/s (both in the HIGH band), working sets 62%.
    #[test]
    fn seventy_percent_ram_sustained_paging_is_high() {
        let inputs = PressureInputs {
            available_mb: 4800,
            commit_ratio: 0.72,
            sustained_pages_in_per_sec: Some(600.0),
            hard_faults_per_sec: Some(640.0),
            working_set_pressure: 0.62,
        };
        assert_eq!(classify(&inputs), PressureLevel::High);

        // The paging axes are what lift it: without them the same host is
        // MODERATE (commit 0.72 >= COMMIT_RATIO_MODERATE) — real but calmer.
        let calm_paging = PressureInputs {
            sustained_pages_in_per_sec: None,
            hard_faults_per_sec: None,
            ..inputs
        };
        assert_eq!(classify(&calm_paging), PressureLevel::Moderate);
    }

    /// Plan: "Oscillating input does not flap."
    ///
    /// Alternating HIGH/NORMAL readings one second apart must never move the
    /// smoothed level off NORMAL — each opposite reading wipes accrued
    /// credit. A positive control confirms the rig would catch a real
    /// escalation.
    #[test]
    fn oscillating_input_does_not_flap() {
        let mut state = HysteresisState::new();
        for i in 0..120 {
            let raw = if i % 2 == 0 {
                PressureLevel::High
            } else {
                PressureLevel::Normal
            };
            assert_eq!(
                state.step(raw, 1),
                PressureLevel::Normal,
                "flapped at tick {i}"
            );
        }

        // Positive control: continuous HIGH does escalate at exactly 15 s.
        let mut control = HysteresisState::new();
        for _ in 0..14 {
            assert_eq!(control.step(PressureLevel::High, 1), PressureLevel::Normal);
        }
        assert_eq!(control.step(PressureLevel::High, 1), PressureLevel::Low);
    }

    // ── Axis banding edges (values asserted against the constants themselves)─

    #[test]
    fn available_mb_band_edges_are_inclusive() {
        assert_eq!(
            classify(&with_avail(PRESSURE_AVAILABLE_MB_CRITICAL)),
            PressureLevel::Critical
        );
        assert_eq!(
            classify(&with_avail(PRESSURE_AVAILABLE_MB_HIGH)),
            PressureLevel::High
        );
        assert_eq!(
            classify(&with_avail(PRESSURE_AVAILABLE_MB_MODERATE)),
            PressureLevel::Moderate
        );
        assert_eq!(
            classify(&with_avail(PRESSURE_AVAILABLE_MB_LOW)),
            PressureLevel::Low
        );
        // One MiB above the lowest band is comfortably NORMAL.
        assert_eq!(
            classify(&with_avail(PRESSURE_AVAILABLE_MB_LOW + 1)),
            PressureLevel::Normal
        );
    }

    #[test]
    fn commit_ratio_bands_and_overcommit() {
        let axis = |ratio| PressureInputs {
            commit_ratio: ratio,
            ..quiet_inputs()
        };
        assert_eq!(
            classify(&axis(1.10)),
            PressureLevel::Critical,
            "over-commit"
        );
        assert_eq!(
            classify(&axis(PRESSURE_COMMIT_RATIO_CRITICAL)),
            PressureLevel::Critical
        );
        let mid_high = (PRESSURE_COMMIT_RATIO_HIGH + PRESSURE_COMMIT_RATIO_CRITICAL) / 2.0;
        assert_eq!(classify(&axis(mid_high)), PressureLevel::High);
        let mid_mod = (PRESSURE_COMMIT_RATIO_MODERATE + PRESSURE_COMMIT_RATIO_HIGH) / 2.0;
        assert_eq!(classify(&axis(mid_mod)), PressureLevel::Moderate);
        let mid_low = (PRESSURE_COMMIT_RATIO_LOW + PRESSURE_COMMIT_RATIO_MODERATE) / 2.0;
        assert_eq!(classify(&axis(mid_low)), PressureLevel::Low);
    }

    #[test]
    fn paging_rate_axes_band_by_their_own_constants() {
        let pages = |rate: Option<f64>| PressureInputs {
            sustained_pages_in_per_sec: rate,
            ..quiet_inputs()
        };
        assert_eq!(
            classify(&pages(Some(PRESSURE_PAGES_IN_PER_SEC_CRITICAL))),
            PressureLevel::Critical
        );
        let mid = (PRESSURE_PAGES_IN_PER_SEC_HIGH + PRESSURE_PAGES_IN_PER_SEC_CRITICAL) / 2.0;
        assert_eq!(classify(&pages(Some(mid))), PressureLevel::High);
        assert_eq!(
            classify(&pages(Some(PRESSURE_PAGES_IN_PER_SEC_MODERATE))),
            PressureLevel::Moderate
        );
        assert_eq!(
            classify(&pages(Some(PRESSURE_PAGES_IN_PER_SEC_LOW))),
            PressureLevel::Low
        );
        assert_eq!(
            classify(&pages(None)),
            PressureLevel::Normal,
            "absent counter is not pressure"
        );

        let hard = |rate: Option<f64>| PressureInputs {
            hard_faults_per_sec: rate,
            ..quiet_inputs()
        };
        assert_eq!(
            classify(&hard(Some(PRESSURE_HARD_FAULTS_PER_SEC_CRITICAL))),
            PressureLevel::Critical
        );
        // Midpoint between HIGH and CRITICAL sits squarely in the High band.
        let mid = (PRESSURE_HARD_FAULTS_PER_SEC_HIGH + PRESSURE_HARD_FAULTS_PER_SEC_CRITICAL) / 2.0;
        assert_eq!(classify(&hard(Some(mid))), PressureLevel::High);
        assert_eq!(
            classify(&hard(Some(PRESSURE_HARD_FAULTS_PER_SEC_LOW))),
            PressureLevel::Low
        );
        assert_eq!(classify(&hard(None)), PressureLevel::Normal);
    }

    #[test]
    fn working_set_ratio_bands() {
        let ws = |ratio| PressureInputs {
            working_set_pressure: ratio,
            ..quiet_inputs()
        };
        assert_eq!(
            classify(&ws(PRESSURE_WORKING_SET_RATIO_CRITICAL)),
            PressureLevel::Critical
        );
        let mid = (PRESSURE_WORKING_SET_RATIO_HIGH + PRESSURE_WORKING_SET_RATIO_MODERATE) / 2.0;
        assert_eq!(classify(&ws(mid)), PressureLevel::Moderate);
        assert_eq!(
            classify(&ws(PRESSURE_WORKING_SET_RATIO_LOW)),
            PressureLevel::Low
        );
    }

    // ── Composition rules ────────────────────────────────────────────────────

    #[test]
    fn worst_axis_wins_regardless_of_source() {
        // Tiny avail drives CRITICAL even with everything else quiet.
        let mut inputs = quiet_inputs();
        inputs.available_mb = PRESSURE_AVAILABLE_MB_CRITICAL;
        assert_eq!(classify(&inputs), PressureLevel::Critical);

        // A working-set hog alone (the used/total proxy pitfall) fires its own
        // axis: 0.95 of RAM held by processes is Critical even with free RAM
        // elsewhere on the axes.
        let hog = PressureInputs {
            working_set_pressure: 0.95,
            ..quiet_inputs()
        };
        assert_eq!(classify(&hog), PressureLevel::Critical);
    }

    #[test]
    fn unusable_axis_values_contribute_nothing_without_panicking() {
        let poisoned = PressureInputs {
            available_mb: 6400,
            commit_ratio: f64::NAN,
            sustained_pages_in_per_sec: Some(f64::INFINITY),
            hard_faults_per_sec: Some(f64::NEG_INFINITY),
            working_set_pressure: -0.5,
        };
        // Every floating axis is garbage; the u64 avail axis carries the
        // result alone. No panic, no NaN-induced silent bands.
        assert_eq!(classify(&poisoned), PressureLevel::Normal);

        // Garbage on one axis does not mask a bad reading on another.
        let mixed = PressureInputs {
            commit_ratio: f64::NAN,
            ..quiet_inputs()
        };
        let mut high_avail_pressure = mixed;
        high_avail_pressure.available_mb = PRESSURE_AVAILABLE_MB_HIGH;
        assert_eq!(classify(&high_avail_pressure), PressureLevel::High);
    }

    #[test]
    fn level_ordering_labels_and_steps() {
        let ascending = [
            PressureLevel::Normal,
            PressureLevel::Low,
            PressureLevel::Moderate,
            PressureLevel::High,
            PressureLevel::Critical,
        ];
        for pair in ascending.windows(2) {
            assert!(
                pair[0] < pair[1],
                "{:?} must order below {:?}",
                pair[0],
                pair[1]
            );
        }
        let labels = ["NORMAL", "LOW", "MODERATE", "HIGH", "CRITICAL"];
        for (level, label) in ascending.iter().zip(labels) {
            assert_eq!(level.label(), label);
        }
        // Step helpers walk the ladder and stop at both ends.
        let mut walk_down = ascending;
        walk_down.reverse();
        for pair in walk_down.windows(2) {
            assert_eq!(pair[1].next_up(), Some(pair[0]));
            assert_eq!(pair[0].next_down(), Some(pair[1]));
        }
        assert_eq!(PressureLevel::Critical.next_up(), None);
        assert_eq!(PressureLevel::Normal.next_down(), None);
    }

    // ── Hysteresis machine ───────────────────────────────────────────────────

    /// Drive `state` with `steps` one-second readings of `raw`.
    fn feed(state: &mut HysteresisState, raw: PressureLevel, steps: u32) -> PressureLevel {
        let mut last = state.level();
        for _ in 0..steps {
            last = state.step(raw, 1);
        }
        last
    }

    #[test]
    fn escalates_only_after_full_15s_window() {
        let mut state = HysteresisState::new();
        // Fourteen seconds of sustained HIGH: not yet.
        assert_eq!(
            feed(&mut state, PressureLevel::High, 14),
            PressureLevel::Normal
        );
        // The fifteenth second completes the window: exactly one step.
        assert_eq!(state.step(PressureLevel::High, 1), PressureLevel::Low);
        // Continued sustain climbs one more step per window.
        assert_eq!(
            feed(&mut state, PressureLevel::High, 14),
            PressureLevel::Low
        );
        assert_eq!(state.step(PressureLevel::High, 1), PressureLevel::Moderate);
    }

    #[test]
    fn deescalates_only_after_full_30s_window() {
        let mut state = HysteresisState::new();
        // Climb to HIGH: three windows of sustained CRITICAL.
        for expected in [
            PressureLevel::Low,
            PressureLevel::Moderate,
            PressureLevel::High,
        ] {
            for _ in 0..14 {
                state.step(PressureLevel::Critical, 1);
            }
            assert_eq!(state.step(PressureLevel::Critical, 1), expected);
        }

        // Twenty-nine calm seconds: still HIGH (slow to forgive).
        assert_eq!(
            feed(&mut state, PressureLevel::Normal, 29),
            PressureLevel::High
        );
        // The thirtieth second releases exactly one level.
        assert_eq!(
            state.step(PressureLevel::Normal, 1),
            PressureLevel::Moderate
        );
    }

    #[test]
    fn single_transient_spike_never_moves_the_level() {
        let mut state = HysteresisState::new();
        assert_eq!(
            state.step(PressureLevel::Critical, 14),
            PressureLevel::Normal
        );
        // A 14-second burst followed by calm: no escalation, credit wiped.
        assert_eq!(state.step(PressureLevel::Normal, 1), PressureLevel::Normal);
        assert_eq!(
            feed(&mut state, PressureLevel::Normal, 60),
            PressureLevel::Normal
        );
    }

    #[test]
    fn spike_resets_accrued_deescalation_credit() {
        let mut state = HysteresisState::new();
        // Reach HIGH.
        for _ in 0..3 {
            feed(&mut state, PressureLevel::Critical, 15);
        }
        assert_eq!(state.level(), PressureLevel::High);

        // Twenty seconds of calm, one HIGH blip, then 29 calm seconds.
        feed(&mut state, PressureLevel::Normal, 20);
        assert_eq!(state.step(PressureLevel::High, 1), PressureLevel::High);
        assert_eq!(
            feed(&mut state, PressureLevel::Normal, 29),
            PressureLevel::High
        );
        // Only a fresh, unbroken 30 s window finishes the descent.
        assert_eq!(
            state.step(PressureLevel::Normal, 1),
            PressureLevel::Moderate
        );
    }

    #[test]
    fn large_elapsed_step_tiles_windows_like_many_small_ones() {
        let tiled = HysteresisState::new();
        let mut one_call = HysteresisState::new();
        assert_eq!(
            one_call.step(PressureLevel::Critical, 45),
            PressureLevel::High
        );

        let mut many_calls = tiled;
        assert_eq!(
            feed(&mut many_calls, PressureLevel::Critical, 45),
            PressureLevel::High
        );
        assert_eq!(one_call, many_calls);

        // Remainder credit survives: 16 s (one step + 1 s carried) then 14 s
        // more reaches the second level at exactly 30 s of total sustain.
        let mut remainder = HysteresisState::new();
        assert_eq!(
            remainder.step(PressureLevel::Critical, 16),
            PressureLevel::Low
        );
        assert_eq!(
            remainder.step(PressureLevel::Critical, 14),
            PressureLevel::Moderate
        );
    }

    #[test]
    fn zero_elapsed_steps_cannot_accumulate_credit() {
        let mut state = HysteresisState::new();
        for _ in 0..1000 {
            assert_eq!(
                state.step(PressureLevel::Critical, 0),
                PressureLevel::Normal
            );
        }
    }

    #[test]
    fn level_clamps_at_both_ends_of_the_ladder() {
        // Sustained worst-case input parks at CRITICAL and stays forever.
        let mut up = HysteresisState::new();
        assert_eq!(
            feed(&mut up, PressureLevel::Critical, 300),
            PressureLevel::Critical
        );

        // Sustained best-case input from a CRITICAL start drains to NORMAL.
        let mut down = up;
        assert_eq!(
            feed(&mut down, PressureLevel::Normal, 300),
            PressureLevel::Normal
        );
    }

    #[test]
    fn defaults_are_normal_and_explicit() {
        assert_eq!(HysteresisState::default().level(), PressureLevel::Normal);
        assert_eq!(HysteresisState::new().level(), PressureLevel::Normal);
        assert_eq!(PressureLevel::default(), PressureLevel::Normal);
    }

    // ── Layer-composition seam: classify feeding hysteresis ─────────────────

    /// The two layers composed end-to-end over a realistic timeline: quiet,
    /// a paging storm ramps in, then relief arrives. Smoothed pressure must
    /// trail the raw classification downward (30 s window) while following
    /// it upward promptly (15 s window).
    #[test]
    fn classify_into_hysteresis_pipeline_lags_on_relief_only() {
        let storm = PressureInputs {
            available_mb: 4800,
            commit_ratio: 0.72,
            sustained_pages_in_per_sec: Some(600.0),
            hard_faults_per_sec: Some(640.0),
            working_set_pressure: 0.62,
        };
        let calm = quiet_inputs();

        let mut state = HysteresisState::new();
        // Ten quiet seconds.
        for _ in 0..10 {
            assert_eq!(state.step(classify(&calm), 1), PressureLevel::Normal);
        }
        // Storm begins: raw jumps to HIGH immediately; smoothed holds for
        // 14 s and takes exactly one step on the 15th second.
        for _ in 0..14 {
            assert_eq!(state.step(classify(&storm), 1), PressureLevel::Normal);
        }
        assert_eq!(state.step(classify(&storm), 1), PressureLevel::Low);

        // Relief: raw drops to NORMAL instantly; the LOW level survives the
        // 30 s forgiveness window and releases on its final second.
        for _ in 0..29 {
            let lvl = state.step(classify(&calm), 1);
            assert_ne!(
                lvl,
                PressureLevel::Normal,
                "smoothed level flapped down early"
            );
        }
        assert_eq!(state.step(classify(&calm), 1), PressureLevel::Normal);
    }
}
