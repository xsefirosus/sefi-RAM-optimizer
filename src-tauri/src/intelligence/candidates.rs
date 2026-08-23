//! Candidate ranking for Smart Optimize (plan P4-T2, spec Section 12).
//!
//! One pure scorer, one pure ranker, zero I/O, zero clock reads — the
//! intelligence-layer contract (spec Section 8 determinism). Given identical
//! [`ProcessSnapshot`]s and an identical [`RankingDeps`], the output order is
//! bit-for-bit reproducible forever.
//!
//! # Spec Section 12 factors → components
//!
//! Each factor maps to a 0.0–1.0 component; the weighted base is
//! `Σ CANDIDATE_WEIGHT_* × component` (weights sum to 1.0 by thresholds test),
//! then two multiplicative adjustments apply:
//!
//! ```text
//! score = base × pref_multiplier × revert_multiplier
//! ```
//!
//! Normalization choices (all ceilings are named constants in `thresholds`):
//!
//! * **Working set** — linear in bytes up to
//!   [`CANDIDATE_NORM_WORKING_SET_BYTES`], saturating at 1.0 past it. Trim
//!   recovery is proportional to resident bytes, so credit is linear where it
//!   matters and capped so one extreme hog cannot flatten everyone else's
//!   size term.
//! * **Idle duration** — demonstrated idle millis (from the P4-T1
//!   `IdleTracker`, keyed `(pid, start_time_ms.unwrap_or(0))`) linear up to
//!   [`CANDIDATE_NORM_IDLE_SECS`], saturating after. Uncapped accumulation
//!   upstream keeps resolution; saturation here reflects that past ten idle
//!   minutes one background app is as safe a target as another.
//! * **CPU activity** — inverted linearly across the metric's documented
//!   0–100 domain (`(100 − cpu) / 100`); lower CPU = better candidate. A
//!   missing reading is *no evidence of activity*, not busyness (same reading
//!   as the gate's `UserActive` stage) and scores 0%.
//! * **Memory growth trend** — measured slope in MB/min decays linearly from
//!   1.0 at ≤ 0 (flat/shrinking releases pages on its own) to 0.0 at
//!   [`GROWTH_HIGH_RATE_MB_PER_MIN`]. Unmeasured scores
//!   [`CANDIDATE_GROWTH_UNMEASURED_NEUTRAL`] — honest ignorance sits between
//!   known-flat and known-growing, never above the former nor punished like
//!   the latter.
//! * **Process risk** — [`CANDIDATE_RISK_SCORE_SAFE`] >
//!   [`CANDIDATE_RISK_SCORE_LOW`] > [`CANDIDATE_RISK_SCORE_MODERATE`]
//!   (quarter-step ladder). Eligibility is a hard filter *before* scoring,
//!   not a soft penalty: see below.
//!
//! # Hard pre-score filters ([`rank_candidates`])
//!
//! Ranking proposes; the gate disposes. These rows never reach the weighted
//! sum because they can never be trimmed:
//!
//! 1. `access_denied` rows — no metrics, nothing to rank honestly.
//! 2. Foreground process — excluded from the output entirely (the gate still
//!    denies it independently; ranking removal keeps the engine from even
//!    considering it).
//! 3. Fail-closed risk: `effective_risk(level)` of Protected or HighRisk —
//!    which folds `Unknown` into HighRisk exactly like the gate does. An
//!    unclassified pid (absent from `risk_by_pid`) reads Unknown and is
//!    filtered: inspection gaps must never become prime candidates.
//! 4. Working set below [`CANDIDATE_MIN_WORKING_SET_BYTES`] (missing counts
//!    as 0 — never fabricate a metric), per that constant's "rankable at
//!    all" contract.
//!
//! Everything else — cooldowns, exclusions' blocking modes, recent reverts'
//! hard denial, minimum age — stays the gate's job ([`SafetyManager`]);
//! this module only orders what remains.
//!
//! # Deliberate boundaries
//!
//! * Truncation to [`CANDIDATE_MAX_CANDIDATES`] is the engine's loop bound
//!   (P4-T3), not the ranker's: the full ordered list is information.
//! * `CANDIDATE_FRESH_BONUS`
//!   (`crate::intelligence::thresholds::CANDIDATE_FRESH_BONUS`) is
//!   intentionally unused: with current stores a zero-revert path cannot be
//!   distinguished from a never-trimmed one, and applying a "fresh" bonus to
//!   every clean row would claim knowledge we do not have. (sefi: ceiling —
//!   trim-outcome history per path lands later; upgrade path is applying the
//!   bonus to genuinely never-trimmed rows.)
//! * Foreground *children* protection lands with the engine (P4-T3 parent-PID
//!   walk), matching P4-T1's documented ceiling.
//!
//! [`SafetyManager`]: crate::optimize::SafetyManager
//! [`GROWTH_HIGH_RATE_MB_PER_MIN`]: crate::intelligence::thresholds::GROWTH_HIGH_RATE_MB_PER_MIN

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};

use crate::intelligence::risk::{effective_risk, RiskLevel};
use crate::intelligence::thresholds::{
    CANDIDATE_GROWTH_UNMEASURED_NEUTRAL, CANDIDATE_MIN_IDLE_SECS, CANDIDATE_MIN_WORKING_SET_BYTES,
    CANDIDATE_NORM_IDLE_SECS, CANDIDATE_NORM_WORKING_SET_BYTES,
    CANDIDATE_PREF_BOOST_ALWAYS_WHEN_IDLE, CANDIDATE_REVERT_PENALTY_DOUBLE,
    CANDIDATE_REVERT_PENALTY_SINGLE, CANDIDATE_RISK_SCORE_LOW, CANDIDATE_RISK_SCORE_MODERATE,
    CANDIDATE_RISK_SCORE_SAFE, CANDIDATE_WEIGHT_CPU_ACTIVITY, CANDIDATE_WEIGHT_GROWTH_TREND,
    CANDIDATE_WEIGHT_IDLE_DURATION, CANDIDATE_WEIGHT_RISK, CANDIDATE_WEIGHT_WORKING_SET,
    GROWTH_HIGH_RATE_MB_PER_MIN,
};
use crate::platform::types::ProcessSnapshot;

/// Millis per second — private unit-conversion helper only (growth.rs /
/// safety.rs precedent); thresholds constants stay in their seconds domain.
const MILLIS_PER_SEC: u64 = 1000;

/// Domain ceiling of the delta-based `cpu_percent` metric (0–100 across all
/// cores, platform types contract). A unit fact about the measurement, not a
/// tunable — hence private here rather than a thresholds constant.
const CPU_PERCENT_DOMAIN_MAX: f64 = 100.0;

// ── Inputs ───────────────────────────────────────────────────────────────────

/// Per-process evidence bundle consumed by [`score_candidate`] (plain data;
/// no platform trait crosses this seam).
///
/// Construction convention: `rank_candidates` fills these from one snapshot
/// plus [`RankingDeps`]; missing evidence takes that field's documented
/// honest default (idle 0, growth None, risk Unknown, reverts 0, pref false).
#[derive(Debug, Clone, PartialEq)]
pub struct CandidateInputs {
    /// Process identifier (identity + deterministic tie-break key).
    pub pid: u32,
    /// Image name, carried through to [`RankedCandidate`] for display.
    pub name: String,
    /// Current working set in bytes.
    pub working_set_bytes: u64,
    /// Demonstrated consecutive idle duration in millis (P4-T1 tracker).
    pub idle_millis: u64,
    /// Delta-based CPU percent, 0–100 across all cores.
    pub cpu_percent: f64,
    /// Fitted private-bytes slope in MB/min; `None` when unmeasured (honest
    /// absence — never a fabricated 0.0 flat reading).
    pub growth_slope_mb_per_min: Option<f64>,
    /// Resolved risk grade for this snapshot.
    pub risk: RiskLevel,
    /// Recent REVERTED outcomes for this executable path (TTL-pruned by the
    /// store). Paths without resolvable history read 0.
    pub reverted_count: u32,
    /// Whether the user opted this path in via `ExclusionMode::AlwaysWhenIdle`.
    pub always_when_idle_pref: bool,
}

/// Plain-data dependency bundle for [`rank_candidates`] (intelligence layer:
/// deterministic inputs, no trait objects, no lookups at call time).
///
/// Key conventions (matching the producers):
///
/// * [`RankingDeps::idle_millis_by_key`] — `(pid,
///   start_time_ms.unwrap_or(0))`, the PID-reuse-safe keying of
///   `CpuTracker`/`IdleTracker`.
/// * Path-keyed maps use the exact executable-path string from the snapshot
///   (same convention as the exclusion stores).
/// * A pid absent from [`RankingDeps::risk_by_pid`] reads
///   [`RiskLevel::Unknown`] — which fails closed out of candidacy entirely.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RankingDeps {
    /// Risk verdict per pid (resolved upstream via `classify_risk`).
    pub risk_by_pid: HashMap<u32, RiskLevel>,
    /// Demonstrated idle millis per tracker key.
    pub idle_millis_by_key: HashMap<(u32, u64), u64>,
    /// Recent REVERTED count per executable path.
    pub reverted_count_by_path: HashMap<String, u32>,
    /// Executable paths opted in as `AlwaysWhenIdle`.
    pub always_when_idle_paths: HashSet<String>,
    /// Fitted growth slope (MB/min) per pid; absent = unmeasured.
    pub growth_slope_mb_per_min_by_pid: HashMap<u32, f64>,
    /// Foreground window owner, excluded from output entirely.
    pub foreground_pid: Option<u32>,
}

// ── Output ───────────────────────────────────────────────────────────────────

/// One ranked candidate: identity plus its weighted score.
#[derive(Debug, Clone, PartialEq)]
pub struct RankedCandidate {
    /// Process identifier (what the engine trims).
    pub pid: u32,
    /// Image name for logs/receipts.
    pub name: String,
    /// Working set in bytes at ranking time (context for the trim loop).
    pub working_set_bytes: u64,
    /// Weighted rank score (see module docs); higher ranks first.
    pub score: f64,
}

// ── Scoring ──────────────────────────────────────────────────────────────────

/// Weighted spec-Section-12 score for one candidate. Pure and deterministic.
///
/// Range: `[0, 1.05]` (base ∈ [0,1] since weights sum to 1.0 and components
/// are clamped; the AlwaysWhenIdle preference is the only >1 multiplier).
/// Ineligible risk grades reaching this function directly contribute zero
/// risk credit so the row sinks — but callers should filter them first, as
/// [`rank_candidates`] does.
#[must_use]
pub fn score_candidate(inputs: &CandidateInputs) -> f64 {
    // Component 1 — working set (spec: higher = better). Linear to the
    // normalization ceiling, saturating past it; u64→f64 of byte counts is
    // exact well past any realistic working set.
    let working_set_component =
        (inputs.working_set_bytes as f64 / CANDIDATE_NORM_WORKING_SET_BYTES as f64).min(1.0);

    // Component 2 — demonstrated idle duration (spec: longer = better).
    let idle_component = (inputs.idle_millis as f64 / idle_norm_millis()).min(1.0);

    // Component 3 — CPU activity (spec: lower = better), inverted linearly
    // across the metric's documented 0–100 domain after sanitization.
    let cpu_percent = sanitize_cpu_percent(inputs.cpu_percent);
    let cpu_component = (CPU_PERCENT_DOMAIN_MAX - cpu_percent) / CPU_PERCENT_DOMAIN_MAX;

    // Component 4 — memory growth trend. Measured slope decays linearly from
    // full credit at ≤0 (flat/shrinking) to zero at the headline rate;
    // unmeasured takes the honest neutral midpoint.
    let growth_component = match inputs.growth_slope_mb_per_min {
        Some(slope) if slope.is_finite() => {
            (1.0 - slope / GROWTH_HIGH_RATE_MB_PER_MIN).clamp(0.0, 1.0)
        }
        _ => CANDIDATE_GROWTH_UNMEASURED_NEUTRAL,
    };

    // Component 5 — process risk grade. Eligible grades ladder Safe > Low >
    // Moderate (quarter steps); Protected/HighRisk/Unknown contribute nothing
    // so a directly-scored ineligible row sinks instead of wins.
    let risk_component = match inputs.risk {
        RiskLevel::Safe => CANDIDATE_RISK_SCORE_SAFE,
        RiskLevel::LowRisk => CANDIDATE_RISK_SCORE_LOW,
        RiskLevel::ModerateRisk => CANDIDATE_RISK_SCORE_MODERATE,
        _ => 0.0,
    };

    let base = CANDIDATE_WEIGHT_WORKING_SET * working_set_component
        + CANDIDATE_WEIGHT_IDLE_DURATION * idle_component
        + CANDIDATE_WEIGHT_CPU_ACTIVITY * cpu_component
        + CANDIDATE_WEIGHT_GROWTH_TREND * growth_component
        + CANDIDATE_WEIGHT_RISK * risk_component;

    // Preference adjustment: the user's "when idle" opt-in breaks ties only
    // while the row currently demonstrates the minimum idle duration.
    let pref_multiplier = if inputs.always_when_idle_pref
        && inputs.idle_millis >= CANDIDATE_MIN_IDLE_SECS * MILLIS_PER_SEC
    {
        CANDIDATE_PREF_BOOST_ALWAYS_WHEN_IDLE
    } else {
        1.0
    };

    // Previous-results adjustment (spec Section 12): REVERTED twice demotes
    // HEAVILY. Multiplicative so it scales the whole assessment, not one axis.
    let revert_multiplier = match inputs.reverted_count {
        0 => 1.0,
        1 => CANDIDATE_REVERT_PENALTY_SINGLE,
        _ => CANDIDATE_REVERT_PENALTY_DOUBLE,
    };

    base * pref_multiplier * revert_multiplier
}

// ── Ranking ──────────────────────────────────────────────────────────────────

/// Filter, score, and order candidates best-first.
///
/// Applies the hard pre-score filters (module docs), scores the survivors,
/// and sorts by score descending with an ascending-pid tie-break — a total
/// order, so input permutation cannot change the output sequence.
#[must_use]
pub fn rank_candidates(snapshots: &[ProcessSnapshot], deps: &RankingDeps) -> Vec<RankedCandidate> {
    let mut ranked: Vec<RankedCandidate> = Vec::new();

    for snap in snapshots {
        // Filter 1 — access-denied rows: no metrics, nothing to rank honestly.
        if snap.access_denied {
            continue;
        }
        // Filter 2 — foreground: never in the output (the gate denies it
        // independently; this keeps the engine from even considering it).
        if deps.foreground_pid == Some(snap.pid) {
            continue;
        }
        // Filter 3 — fail-closed risk. Unclassified reads Unknown, which
        // effective_risk folds into HighRisk exactly as the gate does.
        let risk = deps
            .risk_by_pid
            .get(&snap.pid)
            .copied()
            .unwrap_or(RiskLevel::Unknown);
        if matches!(
            effective_risk(risk),
            RiskLevel::Protected | RiskLevel::HighRisk
        ) {
            continue;
        }
        // Filter 4 — rankability floor. Missing working set is zero, never a
        // fabricated metric; sub-floor rows are noise for the trim loop.
        let working_set_bytes = snap.working_set_bytes.unwrap_or(0);
        if working_set_bytes < CANDIDATE_MIN_WORKING_SET_BYTES {
            continue;
        }

        // Evidence resolution with each field's documented honest default:
        // unobserved idle = 0 demonstrated millis, missing growth = None,
        // pathless rows carry no revert history and no opt-in preference.
        let idle_millis = deps
            .idle_millis_by_key
            .get(&(snap.pid, snap.start_time_ms.unwrap_or(0)))
            .copied()
            .unwrap_or(0);
        let inputs = CandidateInputs {
            pid: snap.pid,
            name: snap.name.clone(),
            working_set_bytes,
            idle_millis,
            cpu_percent: snap.cpu_percent.unwrap_or(0.0),
            growth_slope_mb_per_min: deps.growth_slope_mb_per_min_by_pid.get(&snap.pid).copied(),
            risk,
            reverted_count: snap
                .executable_path
                .as_deref()
                .and_then(|path| deps.reverted_count_by_path.get(path))
                .copied()
                .unwrap_or(0),
            always_when_idle_pref: snap
                .executable_path
                .as_deref()
                .is_some_and(|path| deps.always_when_idle_paths.contains(path)),
        };

        ranked.push(RankedCandidate {
            pid: inputs.pid,
            name: inputs.name.clone(),
            working_set_bytes: inputs.working_set_bytes,
            score: score_candidate(&inputs),
        });
    }

    // Total order: score descending, ascending pid breaking ties. Component
    // arithmetic cannot produce NaN, but partial_cmp's failure mode is Equal,
    // not a panic — determinism holds regardless of input permutation.
    ranked.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(Ordering::Equal)
            .then_with(|| a.pid.cmp(&b.pid))
    });
    ranked
}

/// Sanitize a raw CPU percent into the trustworthy 0–100 domain.
///
/// Non-finite readings are corrupt evidence, ranked as maximally active so
/// garbage can never win the axis (fail-closed for ranking purposes).
fn sanitize_cpu_percent(cpu_percent: f64) -> f64 {
    if cpu_percent.is_finite() {
        cpu_percent.clamp(0.0, CPU_PERCENT_DOMAIN_MAX)
    } else {
        CPU_PERCENT_DOMAIN_MAX
    }
}

/// Idle normalization ceiling in millis (derived; seconds live in thresholds).
fn idle_norm_millis() -> f64 {
    (CANDIDATE_NORM_IDLE_SECS * MILLIS_PER_SEC) as f64
}

#[cfg(test)]
mod tests {
    use super::*;
    // Test-only: fixture sizing derives from the reviewed MB constant.
    use crate::intelligence::thresholds::BYTES_PER_MB;

    // ── Fixtures ─────────────────────────────────────────────────────────────

    fn mb(mebibytes: u64) -> u64 {
        mebibytes * BYTES_PER_MB
    }

    /// Deterministic snapshot row carrying the fields ranking reads.
    /// Distinct stable start times keep tracker keys unambiguous per pid.
    fn snapshot(pid: u32, working_set_mb: Option<u64>, cpu: Option<f64>) -> ProcessSnapshot {
        ProcessSnapshot {
            pid,
            name: format!("app{pid}.exe"),
            access_denied: false,
            executable_path: Some(format!(r"C:\apps\app{pid}.exe")),
            cpu_percent: cpu,
            working_set_bytes: working_set_mb.map(mb),
            private_bytes: None,
            commit_bytes: None,
            peak_working_set_bytes: None,
            paged_pool_bytes: None,
            nonpaged_pool_bytes: None,
            page_fault_count: None,
            thread_count: None,
            handle_count: None,
            start_time_ms: Some(1_000_000 + u64::from(pid)),
        }
    }

    /// A solid mid-table candidate: 512 MB resident, five minutes
    /// demonstrated-idle, ~1% CPU, unmeasured growth, LowRisk, clean record.
    fn base_inputs(pid: u32) -> CandidateInputs {
        CandidateInputs {
            pid,
            name: format!("app{pid}.exe"),
            working_set_bytes: mb(512),
            idle_millis: 300 * MILLIS_PER_SEC,
            cpu_percent: 1.0,
            growth_slope_mb_per_min: None,
            risk: RiskLevel::LowRisk,
            reverted_count: 0,
            always_when_idle_pref: false,
        }
    }

    fn ranked_pids(candidates: &[RankedCandidate]) -> Vec<u32> {
        candidates.iter().map(|c| c.pid).collect()
    }

    // ── Mandated scenario 1: large idle background beats small active ───────

    #[test]
    fn large_idle_background_outranks_small_active() {
        let big_idle = snapshot(10, Some(1536), Some(0.5));
        let small_active = snapshot(20, Some(60), Some(45.0));

        let mut deps = RankingDeps::default();
        deps.risk_by_pid.insert(10, RiskLevel::LowRisk);
        deps.risk_by_pid.insert(20, RiskLevel::LowRisk);
        deps.idle_millis_by_key
            .insert((10, 1_000_010), 30 * MILLIS_PER_SEC * 60);
        // Small app was just active: streak reset to zero.
        deps.idle_millis_by_key.insert((20, 1_000_020), 0);

        let ranked = rank_candidates(&[small_active, big_idle], &deps);

        assert_eq!(ranked.len(), 2);
        assert_eq!(
            ranked_pids(&ranked),
            vec![10, 20],
            "large inactive background must outrank actively used"
        );
    }

    // ── Mandated scenario 2: twice-reverted sinks below clean equivalent ────

    #[test]
    fn twice_reverted_sinks_below_equivalent_clean() {
        let reverted = snapshot(30, Some(600), Some(1.0));
        let clean = snapshot(31, Some(600), Some(1.0));

        let mut deps = RankingDeps::default();
        deps.risk_by_pid.insert(30, RiskLevel::LowRisk);
        deps.risk_by_pid.insert(31, RiskLevel::LowRisk);
        deps.idle_millis_by_key
            .insert((30, 1_000_030), 120 * MILLIS_PER_SEC);
        deps.idle_millis_by_key
            .insert((31, 1_000_031), 120 * MILLIS_PER_SEC);
        deps.reverted_count_by_path
            .insert(r"C:\apps\app30.exe".to_owned(), 2);

        let ranked = rank_candidates(&[reverted, clean], &deps);

        assert_eq!(ranked.len(), 2);
        assert_eq!(ranked_pids(&ranked), vec![31, 30]);
        let clean_score = ranked[0].score;
        let reverted_score = ranked[1].score;
        assert!(
            clean_score > reverted_score,
            "clean {clean_score} must strictly beat twice-reverted {reverted_score}"
        );
        // Heavy demotion is multiplicative: the twin pair isolates it to the
        // double-revert factor itself.
        assert!((reverted_score / clean_score - CANDIDATE_REVERT_PENALTY_DOUBLE).abs() < 1e-9);
    }

    // ── Mandated scenario 3: Protected/HighRisk never reach output ──────────

    #[test]
    fn protected_high_and_unknown_risk_absent_from_output() {
        let protected = snapshot(40, Some(900), Some(0.5));
        let high = snapshot(41, Some(900), Some(0.5));
        let unknown = snapshot(42, Some(900), Some(0.5)); // absent from risk map too
        let low_control = snapshot(43, Some(300), Some(0.5));
        let moderate_control = snapshot(44, Some(300), Some(0.5));

        let mut deps = RankingDeps::default();
        deps.risk_by_pid.insert(40, RiskLevel::Protected);
        deps.risk_by_pid.insert(41, RiskLevel::HighRisk);
        // pid 42 deliberately unmapped: Unknown by absence.
        deps.risk_by_pid.insert(43, RiskLevel::LowRisk);
        deps.risk_by_pid.insert(44, RiskLevel::ModerateRisk);

        let ranked = rank_candidates(
            &[protected, high, unknown, low_control, moderate_control],
            &deps,
        );

        assert_eq!(
            ranked_pids(&ranked),
            vec![43, 44],
            "only eligible grades survive; Moderate is the floor"
        );
    }

    // ── Mandated scenario 4: AlwaysWhenIdle breaks ties ─────────────────────

    #[test]
    fn always_when_idle_breaks_scoring_tie() {
        let plain = snapshot(50, Some(400), Some(1.0));
        let opted_in = snapshot(51, Some(400), Some(1.0));

        let mut deps = RankingDeps::default();
        deps.risk_by_pid.insert(50, RiskLevel::LowRisk);
        deps.risk_by_pid.insert(51, RiskLevel::LowRisk);
        for pid in [50, 51] {
            deps.idle_millis_by_key
                .insert((pid, 1_000_000 + u64::from(pid)), 60 * MILLIS_PER_SEC);
        }
        deps.always_when_idle_paths
            .insert(r"C:\apps\app51.exe".to_owned());

        let ranked = rank_candidates(&[plain, opted_in], &deps);

        assert_eq!(
            ranked_pids(&ranked),
            vec![51, 50],
            "user preference (when idle) must break an otherwise-exact tie"
        );
    }

    /// The pref's own condition: boost fires only while the row demonstrates
    /// the minimum idle. A busy opted-in process earns no bonus over its busy
    /// twin — scores stay bit-equal (then pid order decides).
    #[test]
    fn always_when_idle_boost_requires_demonstrated_idle() {
        let mut busy_pref = base_inputs(60);
        busy_pref.cpu_percent = 40.0;
        busy_pref.idle_millis = 0;
        busy_pref.always_when_idle_pref = true;
        let mut busy_plain = base_inputs(61);
        busy_plain.cpu_percent = 40.0;
        busy_plain.idle_millis = 0;

        assert_eq!(
            score_candidate(&busy_pref),
            score_candidate(&busy_plain),
            "busy opted-in row must not receive the preference bonus"
        );
    }

    // ── Mandated scenario 5: determinism / stable ordering ──────────────────

    #[test]
    fn ranking_is_deterministic_under_input_permutation() {
        let make = |pids: &[u32]| -> (Vec<ProcessSnapshot>, RankingDeps) {
            let mut snapshots = Vec::new();
            let mut deps = RankingDeps::default();
            let mut track = |pid: u32, working_set_mb: u64| {
                snapshots.push(snapshot(pid, Some(working_set_mb), Some(1.0)));
                deps.risk_by_pid.insert(pid, RiskLevel::LowRisk);
                deps.idle_millis_by_key
                    .insert((pid, 1_000_000 + u64::from(pid)), 240 * MILLIS_PER_SEC);
            };
            for &pid in pids {
                let ws = match pid {
                    1 => 1500,
                    2 => 800,
                    3 => 400,
                    4 => 200,
                    _ => 100,
                };
                track(pid, ws);
            }
            // Exact twins (5,6): same everything but pid — pinning the
            // ascending-pid tie-break inside the determinism check.
            track(5, 333);
            track(6, 333);
            (snapshots, deps)
        };

        let (forward, deps) = make(&[1, 2, 3, 4]);
        let mut backward = forward.clone();
        backward.reverse();

        let ranked_forward = rank_candidates(&forward, &deps);
        let ranked_backward = rank_candidates(&backward, &deps);

        assert_eq!(ranked_forward, ranked_backward, "permutation-proof order");
        assert_eq!(ranked_forward.len(), 6);
        // Twins land adjacent, pid-ascending, wherever their shared score puts them.
        let positions: Vec<usize> = ranked_forward
            .iter()
            .enumerate()
            .filter(|(_, c)| c.pid == 5 || c.pid == 6)
            .map(|(i, _)| i)
            .collect();
        assert_eq!(positions.len(), 2);
        assert_eq!(positions[1], positions[0] + 1, "twins adjacent");
        assert_eq!(
            ranked_forward[positions[0]].pid, 5,
            "lower pid first on ties"
        );
        // And the substantive ordering holds: bigger idles lead.
        assert_eq!(ranked_forward[0].pid, 1);
    }

    // ── Mandated scenario 6: empty → empty ──────────────────────────────────

    #[test]
    fn empty_snapshots_rank_to_empty() {
        let ranked = rank_candidates(&[], &RankingDeps::default());
        assert!(ranked.is_empty());
    }

    // ── Pre-score filters ───────────────────────────────────────────────────

    #[test]
    fn access_denied_subfloor_and_missing_working_set_rows_are_filtered() {
        let denied = snapshot(70, Some(500), Some(0.5));
        let tiny = snapshot(71, Some(49), Some(0.5)); // below the 50 MB floor
        let unknown_ws = snapshot(72, None, Some(0.5)); // missing = 0, never fabricated
        let good = snapshot(73, Some(500), Some(0.5));

        let mut deps = RankingDeps::default();
        for pid in [70, 73] {
            deps.risk_by_pid.insert(pid, RiskLevel::LowRisk);
            deps.idle_millis_by_key
                .insert((pid, 1_000_000 + u64::from(pid)), 90 * MILLIS_PER_SEC);
        }
        let mut denied_row = denied;
        denied_row.access_denied = true;
        let rows = vec![denied_row, tiny, unknown_ws, good];

        let ranked = rank_candidates(&rows, &deps);

        assert_eq!(ranked_pids(&ranked), vec![73]);
    }

    #[test]
    fn foreground_process_excluded_from_output() {
        let foreground = snapshot(80, Some(900), Some(2.0));
        let other = snapshot(81, Some(300), Some(0.5));

        let mut deps = RankingDeps {
            foreground_pid: Some(80),
            ..RankingDeps::default()
        };
        for pid in [80, 81] {
            deps.risk_by_pid.insert(pid, RiskLevel::LowRisk);
            deps.idle_millis_by_key
                .insert((pid, 1_000_000 + u64::from(pid)), 90 * MILLIS_PER_SEC);
        }

        let ranked = rank_candidates(&[foreground, other], &deps);
        assert_eq!(ranked_pids(&ranked), vec![81]);
    }

    // ── Component behavior (pure scorer) ────────────────────────────────────

    #[test]
    fn single_revert_demotes_but_less_than_double() {
        let mut once = base_inputs(90);
        once.reverted_count = 1;
        let mut twice = base_inputs(91);
        twice.reverted_count = 2;
        let clean = base_inputs(92);

        let s_clean = score_candidate(&clean);
        let s_once = score_candidate(&once);
        let s_twice = score_candidate(&twice);

        assert!(s_clean > s_once);
        assert!(s_once > s_twice);
        assert!((s_once / s_clean - CANDIDATE_REVERT_PENALTY_SINGLE).abs() < 1e-9);
        assert!((s_twice / s_clean - CANDIDATE_REVERT_PENALTY_DOUBLE).abs() < 1e-9);
    }

    #[test]
    fn growth_trend_lowers_score_with_unmeasured_neutral_between_flat_and_fast() {
        let mut growing_fast = base_inputs(95);
        growing_fast.growth_slope_mb_per_min = Some(GROWTH_HIGH_RATE_MB_PER_MIN); // worst measured case
        let mut flat = base_inputs(96);
        flat.growth_slope_mb_per_min = Some(0.0);
        let mut shrinking = base_inputs(97);
        shrinking.growth_slope_mb_per_min = Some(-5.0);
        let unmeasured = base_inputs(98);

        let s_flat = score_candidate(&flat);
        let s_unmeasured = score_candidate(&unmeasured);
        let s_fast = score_candidate(&growing_fast);

        assert!(s_flat > s_unmeasured, "known-flat beats ignorance");
        assert!(s_unmeasured > s_fast, "ignorance beats known-fast growth");
        assert!(
            score_candidate(&shrinking) >= s_flat,
            "shrinking caps at full credit alongside flat"
        );
    }

    #[test]
    fn score_monotonic_in_working_set_idle_cpu_and_risk() {
        // Size up → score up.
        let small = base_inputs(100);
        let mut bigger = base_inputs(101);
        bigger.working_set_bytes *= 2;
        assert!(score_candidate(&bigger) > score_candidate(&small));

        // Idle up → score up.
        let sleepy = base_inputs(102);
        let mut sleepier = base_inputs(103);
        sleepier.idle_millis *= 2;
        assert!(score_candidate(&sleepier) > score_candidate(&sleepy));

        // CPU up → score down.
        let quiet = base_inputs(104);
        let mut busy = base_inputs(105);
        busy.cpu_percent = 60.0;
        assert!(score_candidate(&quiet) > score_candidate(&busy));

        // Safer grade → score up.
        let moderate = base_inputs(106);
        let mut safe = base_inputs(107);
        safe.risk = RiskLevel::Safe;
        assert!(score_candidate(&safe) > score_candidate(&moderate));

        // Ineligible grades sink below every eligible grade.
        for bad in [
            RiskLevel::HighRisk,
            RiskLevel::Protected,
            RiskLevel::Unknown,
        ] {
            let mut doomed = base_inputs(108);
            doomed.risk = bad;
            assert!(
                score_candidate(&doomed) < score_candidate(&moderate),
                "{bad:?} must sink"
            );
        }
    }

    #[test]
    fn non_finite_cpu_reading_sinks_below_clean_twin() {
        let mut corrupt = base_inputs(110);
        corrupt.cpu_percent = f64::NAN;
        let clean = base_inputs(111);

        assert!(
            score_candidate(&corrupt) < score_candidate(&clean),
            "NaN CPU is corrupt evidence, ranked maximally active"
        );
        // And it must not poison arithmetic: finite, ordered output.
        assert!(score_candidate(&corrupt).is_finite());
    }

    #[test]
    fn score_stays_within_documented_bounds() {
        let mut maximal = base_inputs(120);
        maximal.working_set_bytes = 8 * CANDIDATE_NORM_WORKING_SET_BYTES;
        maximal.idle_millis = 24 * 60 * MILLIS_PER_SEC;
        maximal.cpu_percent = 0.0;
        maximal.growth_slope_mb_per_min = Some(-5.0); // shrinking: full credit
        maximal.risk = RiskLevel::Safe;
        maximal.always_when_idle_pref = true;
        let s_max = score_candidate(&maximal);
        assert!(
            s_max <= CANDIDATE_PREF_BOOST_ALWAYS_WHEN_IDLE + 1e-9,
            "score ceiling is base 1.0 × pref boost"
        );
        assert!(
            s_max > 0.99,
            "ideal candidate saturates the base, got {s_max}"
        );

        let mut minimal_eligible = base_inputs(121);
        minimal_eligible.working_set_bytes = CANDIDATE_MIN_WORKING_SET_BYTES;
        minimal_eligible.idle_millis = 0;
        minimal_eligible.cpu_percent = CPU_PERCENT_DOMAIN_MAX;
        minimal_eligible.growth_slope_mb_per_min = Some(GROWTH_HIGH_RATE_MB_PER_MIN * 10.0);
        minimal_eligible.risk = RiskLevel::ModerateRisk;
        minimal_eligible.reverted_count = 9;
        let s_min = score_candidate(&minimal_eligible);
        assert!(s_min >= 0.0 && s_min.is_finite());
    }
}
