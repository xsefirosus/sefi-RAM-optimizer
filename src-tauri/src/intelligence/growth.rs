//! Per-process memory growth detection (plan P2-T8, spec Section 15).
//!
//! One question, answered conservatively: does this process's **private
//! (commit) byte series** show sustained, well-fitted upward motion over a
//! minimum observation window? Two independent gates must BOTH pass before
//! anything is reported:
//!
//! 1. **Enough evidence** — at least [`GROWTH_MIN_SAMPLES`] points spanning
//!    at least [`GROWTH_MIN_WINDOW_MILLIS`] (20 min default). A compile or a
//!    game load that grows for ten minutes is normal work, not a finding.
//! 2. **A good straight line** — ordinary least squares over
//!    (time, private bytes) must yield slope ≥ [`GROWTH_MIN_SLOPE_MB_PER_MIN`]
//!    AND R² ≥ [`GROWTH_MIN_R2`]. The R² guard is what rejects the classic
//!    sawtooth (allocate → collect → repeat): its *average* may creep
//!    upward, but the fit is poor, so it is never reported as growth.
//!
//! A negative slope can never flag (it sits below the strictly positive
//! minimum slope), so flat and shrinking series are dismissed by
//! construction rather than by special case.
//!
//! Wording rule (spec Section 15): a passing verdict is **potential**
//! abnormal growth — never a "confirmed leak". Legitimate growth under load
//! is normal; consumers (health score, notifications, candidate ranking)
//! must carry the "potential" phrasing through.
//!
//! CPU-idle hint (spec Section 15): growth while the process is idle
//! (caller-side reading against [`GROWTH_IDLE_CPU_THRESHOLD_PERCENT`]) is a
//! **stronger** signal, surfaced as [`GrowthReason::PotentialGrowthWhileIdle`]
//! when `cpu_idle_hint` is `true`. It is deliberately **not a precondition**:
//! an actively-working process meeting both gates flags identically.
//!
//! Honesty rules inherited from the intelligence layer: a series that fails
//! the evidence gates reports *no measurement* (slope/R² stay at the
//! documented zero sentinels and [`GrowthReason`] names why);
//! [`linear_regression`] answers [`None`] for degenerate input instead of
//! fabricating a fit. Inputs are plain `u64` primitives, so NaN cannot cross
//! this seam by construction. Series order is irrelevant — the window span
//! uses min/max timestamps and least squares is symmetric — so a
//! newest-first ring buffer works unchanged.

use crate::intelligence::thresholds::{
    BYTES_PER_MB, GROWTH_MIN_R2, GROWTH_MIN_SAMPLES, GROWTH_MIN_SLOPE_MB_PER_MIN,
    GROWTH_MIN_WINDOW_MILLIS,
};

/// Milliseconds in one minute — a pure unit conversion (60 s × 1000 ms),
/// not a tunable. Slopes are reported per minute because
/// [`GROWTH_MIN_SLOPE_MB_PER_MIN`] is defined per minute.
const MILLIS_PER_MINUTE: f64 = 60_000.0;

/// One observed point of a process's private-bytes history (plain data; no
/// platform types cross this seam). `private_bytes` is commit-private memory
/// (`PrivateUsage`) because working sets are too volatile to regress over.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PrivateSample {
    /// Observation time, Unix epoch milliseconds (repo-wide convention).
    pub ts_ms: u64,
    /// Commit-private bytes charged to the process at `ts_ms`.
    pub private_bytes: u64,
}

/// Ordinary-least-squares fit of `private_bytes` against time.
///
/// Produced only by [`linear_regression`]; `None` there means "no fit
/// exists" and no field here ever carries a fabricated stand-in.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RegressionFit {
    /// Fitted change in private bytes per millisecond. Positive = growing,
    /// negative = shrinking; convert with [`MILLIS_PER_MINUTE`] and
    /// [`BYTES_PER_MB`] for the human-facing MB/min form.
    pub slope_bytes_per_ms: f64,
    /// Fitted value at Unix-epoch time zero, in bytes. Mathematically the
    /// line's anchor (so `intercept + slope·t` reproduces every prediction);
    /// at wall-clock epochs it is a large extrapolation, not a memory size.
    pub intercept: f64,
    /// Coefficient of determination R² ∈ [0, 1]: the fraction of byte
    /// variance the straight line explains. Low R² = noisy/sawtooth shape,
    /// regardless of slope. Zero-variance input yields 0.0 (no directional
    /// evidence), never NaN.
    pub r2: f64,
}

/// Why [`detect_growth`] reached its verdict. Every variant names the gate
/// that decided, so callers can distinguish "not enough data yet" from
/// "measured, and it is not growth".
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GrowthReason {
    /// Fewer than [`GROWTH_MIN_SAMPLES`] points: nothing was measured.
    InsufficientSamples,
    /// Points exist but their timestamp span is shorter than
    /// [`GROWTH_MIN_WINDOW_MILLIS`]: nothing was measured, however steep
    /// the raw rise looks.
    InsufficientWindow,
    /// Gates passed but no usable fit came back (degenerate or non-finite
    /// regression): nothing usable was measured.
    UnusableSeries,
    /// Measured, and the slope gate failed — includes flat series
    /// (slope ≈ 0) and shrinking series (negative slope never flags).
    SlopeBelowThreshold,
    /// Measured, slope gate passed, but R² < [`GROWTH_MIN_R2`]: the shape is
    /// not a straight line (sawtooth class). This is the guard that keeps
    /// allocate/collect cycling from reading as growth.
    PoorLinearFit,
    /// Both gates met: **potential** abnormal growth (wording per spec
    /// Section 15 — never "confirmed leak"). Process was not flagged idle.
    PotentialGrowth,
    /// Both gates met while the caller's CPU-idle hint said the process was
    /// idle: the stronger form of the same potential-growth finding
    /// (spec Section 15). The hint strengthens; it never gates.
    PotentialGrowthWhileIdle,
}

/// Verdict of [`detect_growth`] over one series.
///
/// When `reason` is [`GrowthReason::InsufficientSamples`],
/// [`GrowthReason::InsufficientWindow`], or [`GrowthReason::UnusableSeries`],
/// no regression ran (or produced nothing usable): `slope_mb_per_min` and
/// `r2` are the documented zero sentinels, not measurements. Every other
/// variant carries real measured values.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GrowthVerdict {
    /// `true` only when BOTH the minimum-slope and minimum-R² gates passed.
    /// Means *potential* abnormal growth — nothing more.
    pub flagged: bool,
    /// Fitted growth rate in MB per minute (`slope_bytes_per_ms` converted
    /// via [`MILLIS_PER_MINUTE`] / [`BYTES_PER_MB`]). Negative for shrinking
    /// series; 0.0 sentinel when unmeasured (see type docs).
    pub slope_mb_per_min: f64,
    /// R² of the fit, 1.0 = perfectly linear. 0.0 sentinel when unmeasured.
    pub r2: f64,
    /// Largest `private_bytes` observation in the window — the number a
    /// consumer quotes ("Chrome peaked at 1.4 GB"). Order-independent.
    pub peak_bytes: u64,
    /// Number of points the verdict considered (the whole input slice).
    pub window_points: usize,
    /// Which gate decided (see [`GrowthReason`]).
    pub reason: GrowthReason,
}

/// Fit an ordinary-least-squares line over `(ts_ms, private_bytes)` pairs.
///
/// Returns `None` when no fit honestly exists: fewer than two points, or
/// every point sharing one timestamp (time never advanced — slope is
/// undefined, and inventing 0.0 would be a fabricated answer). Zero
/// *byte* variance is still a fit (a horizontal line, slope 0.0) but its R²
/// is reported as 0.0 because a constant series carries no directional
/// evidence; NaN is never emitted.
///
/// Numerical note: deviations are taken about the mean of timestamps
/// rebased to the earliest sample, so wall-clock epoch inputs (~1.7e12 ms)
/// cannot lose precision to catastrophic cancellation. Runs are
/// deterministic: same input bits, same output bits.
#[must_use]
pub fn linear_regression(series: &[PrivateSample]) -> Option<RegressionFit> {
    if series.len() < 2 {
        return None; // one point (or none) defines no line
    }
    // Rebase time to the earliest sample before converting to f64: epoch
    // inputs share a huge common base (~1.7e12 ms), and subtracting it first
    // keeps deviations small so sums cannot lose precision to cancellation.
    // All subtractions are safe: every ts is >= min by construction.
    let min_ts = series.iter().map(|s| s.ts_ms).min()?;
    let count = series.len() as f64;
    let mut sum_x = 0.0f64;
    let mut sum_y = 0.0f64;
    for sample in series {
        sum_x += (sample.ts_ms - min_ts) as f64;
        sum_y += sample.private_bytes as f64;
    }
    let mean_x = sum_x / count;
    let mean_y = sum_y / count;

    // Second pass: centered sums of squares/cross-products.
    let mut sxx = 0.0f64;
    let mut syy = 0.0f64;
    let mut sxy = 0.0f64;
    for sample in series {
        let dx = (sample.ts_ms - min_ts) as f64 - mean_x;
        let dy = sample.private_bytes as f64 - mean_y;
        sxx += dx * dx;
        syy += dy * dy;
        sxy += dx * dy;
    }

    if sxx == 0.0 {
        return None; // time never advanced: slope undefined, refuse to invent one
    }
    let slope_bytes_per_ms = sxy / sxx;
    // intercept here anchors the rebased line at x' = 0; shift back into the
    // caller's epoch domain (x = t − min_ts was our substitution).
    let intercept = mean_y - slope_bytes_per_ms * mean_x - slope_bytes_per_ms * min_ts as f64;
    // R² = squared Pearson correlation. Zero byte variance means no
    // directional evidence exists — report the documented 0.0 sentinel
    // rather than NaN. Clamp guards float drift past [0, 1].
    let r2 = if syy == 0.0 {
        0.0
    } else {
        ((sxy * sxy) / (sxx * syy)).clamp(0.0, 1.0)
    };
    Some(RegressionFit {
        slope_bytes_per_ms,
        intercept,
        r2,
    })
}

/// Assess one private-bytes series for potential abnormal growth.
///
/// Gate order is fixed and enforced *before* any regression runs:
///
/// 1. fewer than [`GROWTH_MIN_SAMPLES`] points →
///    [`GrowthReason::InsufficientSamples`];
/// 2. timestamp span (max − min, order-independent) below
///    [`GROWTH_MIN_WINDOW_MILLIS`] → [`GrowthReason::InsufficientWindow`] —
///    regardless of how steep the raw rise looks;
/// 3. otherwise the fit decides: flagged iff slope ≥
///    [`GROWTH_MIN_SLOPE_MB_PER_MIN`] AND R² ≥ [`GROWTH_MIN_R2`].
///
/// `cpu_idle_hint` (caller-side: process CPU% below
/// [`GROWTH_IDLE_CPU_THRESHOLD_PERCENT`]) only relabels a flagged verdict as
/// the stronger [`GrowthReason::PotentialGrowthWhileIdle`]; passing `false`
/// never blocks a flag, per spec Section 15.
///
/// Pure and deterministic: identical inputs produce an identical verdict.
#[must_use]
pub fn detect_growth(series: &[PrivateSample], cpu_idle_hint: bool) -> GrowthVerdict {
    // An empty slice is the degenerate form of "not enough samples"; handle
    // it first so peak extraction below cannot be vacuous.
    let Some(peak_bytes) = series.iter().map(|s| s.private_bytes).max() else {
        return GrowthVerdict {
            flagged: false,
            slope_mb_per_min: 0.0,
            r2: 0.0,
            peak_bytes: 0,
            window_points: 0,
            reason: GrowthReason::InsufficientSamples,
        };
    };
    let window_points = series.len();

    // Gate 1 — sample count. Below this the fit would chase noise; nothing
    // is measured, so the verdict carries sentinel zeros, not fake data.
    if window_points < GROWTH_MIN_SAMPLES {
        return GrowthVerdict {
            flagged: false,
            slope_mb_per_min: 0.0,
            r2: 0.0,
            peak_bytes,
            window_points,
            reason: GrowthReason::InsufficientSamples,
        };
    }

    // Gate 2 — window span over min/max timestamps (order-independent, so a
    // newest-first ring buffer reads identically). A steep ten-minute climb
    // is normal work until proven twenty-minutes sustained.
    let mut min_ts = u64::MAX;
    let mut max_ts = u64::MIN;
    for sample in series {
        min_ts = min_ts.min(sample.ts_ms);
        max_ts = max_ts.max(sample.ts_ms);
    }
    let span_ms = max_ts.saturating_sub(min_ts);
    if span_ms < GROWTH_MIN_WINDOW_MILLIS {
        return GrowthVerdict {
            flagged: false,
            slope_mb_per_min: 0.0,
            r2: 0.0,
            peak_bytes,
            window_points,
            reason: GrowthReason::InsufficientWindow,
        };
    }

    // Gates passed: measure. The gates above make `Some` certain in practice
    // (span > 0 implies ≥2 distinct timestamps), but the Option is honored,
    // not unwrapped away.
    let Some(fit) = linear_regression(series) else {
        return GrowthVerdict {
            flagged: false,
            slope_mb_per_min: 0.0,
            r2: 0.0,
            peak_bytes,
            window_points,
            reason: GrowthReason::UnusableSeries,
        };
    };

    // Trust-boundary guard: a non-finite fit must never flag, whatever
    // upstream arithmetic produced it.
    if !fit.slope_bytes_per_ms.is_finite() || !fit.r2.is_finite() {
        return GrowthVerdict {
            flagged: false,
            slope_mb_per_min: 0.0,
            r2: 0.0,
            peak_bytes,
            window_points,
            reason: GrowthReason::UnusableSeries,
        };
    }

    let slope_mb_per_min = fit.slope_bytes_per_ms * MILLIS_PER_MINUTE / BYTES_PER_MB as f64;
    // BOTH gates required (spec Section 15). A negative slope sits below the
    // strictly positive minimum, so flat and shrinking series are refused by
    // this comparison itself — no special case exists that could flag them.
    let meets_slope = slope_mb_per_min >= GROWTH_MIN_SLOPE_MB_PER_MIN;
    let meets_fit = fit.r2 >= GROWTH_MIN_R2;
    let (flagged, reason) = match (meets_slope, meets_fit) {
        (true, true) if cpu_idle_hint => (true, GrowthReason::PotentialGrowthWhileIdle),
        (true, true) => (true, GrowthReason::PotentialGrowth),
        // Slope cleared but shape is sawtooth-class: the R² guard's veto.
        (true, false) => (false, GrowthReason::PoorLinearFit),
        // Slope gate failed — covers ≈0 (flat/noisy-flat) and negative
        // (shrinking) alike.
        (false, _) => (false, GrowthReason::SlopeBelowThreshold),
    };

    GrowthVerdict {
        flagged,
        slope_mb_per_min,
        r2: fit.r2,
        peak_bytes,
        window_points,
        reason,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    // Test-only: fixture spacing derives from the reviewed window constants.
    use crate::intelligence::thresholds::GROWTH_MIN_WINDOW_MINUTES;

    // Synthetic epoch base (history.rs house pattern): far from 1970 so
    // rebasing arithmetic is exercised, aligned to the minute.
    const BASE_TS: u64 = 1_700_000_000_000;

    /// One minute in milliseconds, derived from the growth-window constants
    /// so fixtures track the reviewed tunables instead of repeating 60_000.
    const MINUTE_MS: u64 = GROWTH_MIN_WINDOW_MILLIS / GROWTH_MIN_WINDOW_MINUTES;

    fn mb(mebibytes: u64) -> u64 {
        mebibytes * BYTES_PER_MB
    }

    /// `points` samples one minute apart, private bytes moving linearly and
    /// inclusively from `from_mb` to `to_mb` (either direction).
    fn ramp(from_mb: u64, to_mb: u64, points: usize) -> Vec<PrivateSample> {
        let last = (points - 1) as i64;
        let total_mb = to_mb as i64 - from_mb as i64; // negative for shrinking
        (0..points)
            .map(|i| PrivateSample {
                ts_ms: BASE_TS + i as u64 * MINUTE_MS,
                private_bytes: mb((from_mb as i64 + total_mb * i as i64 / last) as u64),
            })
            .collect()
    }

    /// Mandated sawtooth fixture (plan P2-T8): 850 ↔ 920 MB alternating
    /// every minute for 21 points (span = 20 min, the full window).
    fn sawtooth() -> Vec<PrivateSample> {
        (0..=GROWTH_MIN_WINDOW_MINUTES)
            .map(|minute| PrivateSample {
                ts_ms: BASE_TS + minute * MINUTE_MS,
                private_bytes: mb(if minute % 2 == 0 { 850 } else { 920 }),
            })
            .collect()
    }

    fn approx(actual: f64, expected: f64, epsilon: f64) -> bool {
        (actual - expected).abs() <= epsilon
    }

    // ── Mandated scenarios (plan P2-T8) ───────────────────────────────────

    /// Plan: "sawtooth fixture does NOT flag." 850↔920 MB every minute over
    /// the full 20-minute window: neither gate may pass, and the R² the fit
    /// reports must itself be below the threshold (the guard agrees).
    #[test]
    fn sawtooth_is_not_flagged() {
        let verdict = detect_growth(&sawtooth(), false);
        assert!(!verdict.flagged, "sawtooth must never flag: {verdict:?}");
        assert!(
            verdict.r2 < GROWTH_MIN_R2,
            "sawtooth fit quality {} must sit below the R² guard",
            verdict.r2
        );
        assert!(
            verdict.slope_mb_per_min.abs() < GROWTH_MIN_SLOPE_MB_PER_MIN,
            "symmetric sawtooth has no net direction, got {}",
            verdict.slope_mb_per_min
        );
        assert_eq!(verdict.window_points, 21);
        assert_eq!(verdict.peak_bytes, mb(920));
    }

    /// Plan: "monotonic ramp does [flag]" — 850 → 1430 MB over the 20-minute
    /// window is 29.0 MB/min of near-perfect linearity. Ballpinned slope,
    /// full verdict fields checked, and the idle hint shown to strengthen
    /// (not gate) the finding.
    #[test]
    fn monotonic_ramp_flags_with_ballpark_slope() {
        let series = ramp(850, 1430, 21);

        let active = detect_growth(&series, false);
        assert!(active.flagged, "clean 29 MB/min ramp must flag: {active:?}");
        assert_eq!(active.reason, GrowthReason::PotentialGrowth);
        assert!(
            approx(active.slope_mb_per_min, 29.0, 1.0),
            "ballpark 29 MB/min ± 1, got {}",
            active.slope_mb_per_min
        );
        assert!(active.r2 >= GROWTH_MIN_R2, "perfect line: {active:?}");
        assert_eq!(active.peak_bytes, mb(1430));
        assert_eq!(active.window_points, 21);

        // Idle hint strengthens the wording but is NOT a precondition:
        let idle = detect_growth(&series, true);
        assert!(idle.flagged, "idle hint must not block flagging");
        assert_eq!(idle.reason, GrowthReason::PotentialGrowthWhileIdle);
    }

    /// Plan: "short window → insufficient-window reason regardless of
    /// slope." Ten points spanning 9 minutes: the span gate fires before
    /// regression, even at leak-grade rates.
    #[test]
    fn short_window_reports_insufficient_window_regardless_of_slope() {
        for (label, series) in [
            ("29 MB/min shape", ramp(850, 1430, 10)),
            ("steep 128 MB/min shape", ramp(850, 2130, 10)),
        ] {
            let verdict = detect_growth(&series, false);
            assert!(!verdict.flagged, "{label} must not flag");
            assert_eq!(
                verdict.reason,
                GrowthReason::InsufficientWindow,
                "{label}: span gate must decide"
            );
            // Honest sentinel pair: nothing was measured.
            assert_eq!(verdict.slope_mb_per_min, 0.0);
            assert_eq!(verdict.r2, 0.0);
        }
    }

    /// Plan: "flat no flag." Constant 900 MB across 30 minutes: slope ≈ 0,
    /// dismissed by the slope gate.
    #[test]
    fn flat_series_does_not_flag() {
        let series: Vec<PrivateSample> = (0..31)
            .map(|i| PrivateSample {
                ts_ms: BASE_TS + i as u64 * MINUTE_MS,
                private_bytes: mb(900),
            })
            .collect();
        let verdict = detect_growth(&series, false);
        assert!(!verdict.flagged);
        assert_eq!(verdict.reason, GrowthReason::SlopeBelowThreshold);
        assert!(
            verdict.slope_mb_per_min.abs() < GROWTH_MIN_SLOPE_MB_PER_MIN,
            "flat slope must be ~0, got {}",
            verdict.slope_mb_per_min
        );
        assert_eq!(verdict.peak_bytes, mb(900));
    }

    /// Plan: "noisy-flat no flag." Deterministic scatter around 900 MB
    /// (no RNG — spec Section 8 determinism): neither gate may pass.
    #[test]
    fn noisy_flat_series_does_not_flag() {
        let series: Vec<PrivateSample> = (0..31)
            .map(|i| {
                let wobble = ((i as u64 * 7) % 31) as i64 - 15;
                PrivateSample {
                    ts_ms: BASE_TS + i as u64 * MINUTE_MS,
                    private_bytes: (mb(900) as i64 + wobble * BYTES_PER_MB as i64) as u64,
                }
            })
            .collect();
        let verdict = detect_growth(&series, false);
        assert!(!verdict.flagged, "noise is not growth: {verdict:?}");
        assert_eq!(verdict.reason, GrowthReason::SlopeBelowThreshold);
    }

    /// Plan: "shrinking no flag" — and the negative-slope rule is explicit:
    /// the verdict must carry a genuinely negative slope yet never flag,
    /// with peak tracking the series maximum (first point), not the last.
    #[test]
    fn shrinking_series_never_flags() {
        let series = ramp(1430, 850, 21);
        let verdict = detect_growth(&series, false);
        assert!(!verdict.flagged, "shrinking can never be growth");
        assert_eq!(verdict.reason, GrowthReason::SlopeBelowThreshold);
        assert!(
            verdict.slope_mb_per_min < 0.0,
            "shrinking slope must be negative, got {}",
            verdict.slope_mb_per_min
        );
        assert_eq!(verdict.peak_bytes, mb(1430), "peak is the maximum seen");
        assert_eq!(verdict.window_points, 21);
    }

    /// Plan: "determinism pin." Identical inputs → bitwise-identical
    /// verdicts and fits, across flagged and unflagged shapes.
    #[test]
    fn detection_and_regression_are_deterministic() {
        let cases: Vec<Vec<PrivateSample>> =
            vec![ramp(850, 1430, 21), sawtooth(), ramp(1430, 850, 21)];
        for series in &cases {
            let a = detect_growth(series, false);
            let b = detect_growth(series, false);
            assert_eq!(a, b, "verdict must be reproducible");
            assert_eq!(
                linear_regression(series),
                linear_regression(series),
                "fit must be reproducible"
            );
        }
    }

    // ── The R² guard discriminates (spec Section 15 core story) ──────────

    /// Creeping sawtooth: valleys climb 3 MB/min under a 70 MB
    /// allocate/collect swing. Average slope clears the minimum, but the
    /// shape is dominated by oscillation, so R² collapses — THIS is the
    /// fixture class the R² guard exists for, isolated on purpose: slope
    /// gate PASSES, R² gate REJECTS, verdict stays unflagged.
    #[test]
    fn creeping_sawtooth_passes_slope_but_fails_r2_guard() {
        let series: Vec<PrivateSample> = (0..=GROWTH_MIN_WINDOW_MINUTES)
            .map(|minute| {
                let creep = 850 + 3 * minute;
                let level = if minute % 2 == 0 { creep } else { creep + 70 };
                PrivateSample {
                    ts_ms: BASE_TS + minute * MINUTE_MS,
                    private_bytes: mb(level),
                }
            })
            .collect();
        let verdict = detect_growth(&series, false);
        assert!(
            verdict.slope_mb_per_min >= GROWTH_MIN_SLOPE_MB_PER_MIN,
            "fixture premise: average slope clears the minimum, got {}",
            verdict.slope_mb_per_min
        );
        assert!(
            verdict.r2 < GROWTH_MIN_R2,
            "fixture premise: oscillation must sink R², got {}",
            verdict.r2
        );
        assert!(!verdict.flagged, "R² guard must veto: {verdict:?}");
        assert_eq!(verdict.reason, GrowthReason::PoorLinearFit);
    }

    // ── Gate order and edges ──────────────────────────────────────────────

    /// Sample-count gate fires before the window gate: nine points spread
    /// over 40 minutes have ample span but too few observations.
    #[test]
    fn samples_gate_precedes_window_gate() {
        let sparse: Vec<PrivateSample> = (0..9)
            .map(|i| PrivateSample {
                ts_ms: BASE_TS + i as u64 * 5 * MINUTE_MS,
                private_bytes: mb(850 + 50 * i as u64),
            })
            .collect();
        let verdict = detect_growth(&sparse, false);
        assert!(!verdict.flagged);
        assert_eq!(verdict.reason, GrowthReason::InsufficientSamples);
    }

    /// Inclusive edges mirror the pressure classifier: exactly
    /// GROWTH_MIN_SAMPLES points spanning exactly GROWTH_MIN_WINDOW_MILLIS
    /// reach the regression (a gentle ramp then loses on the slope gate —
    /// proving measurement ran rather than a gate bouncing it).
    #[test]
    fn gates_admit_inclusive_boundary_window() {
        let points = GROWTH_MIN_SAMPLES + 1; // 11 points, 10 steps
        let step = GROWTH_MIN_WINDOW_MILLIS / (points - 1) as u64; // exact span
        let series: Vec<PrivateSample> = (0..points)
            .map(|i| PrivateSample {
                ts_ms: BASE_TS + i as u64 * step,
                private_bytes: mb(1000 + i as u64), // ~1 MB/min: below minimum
            })
            .collect();
        assert_eq!(
            series.last().expect("fixture non-empty").ts_ms - series[0].ts_ms,
            GROWTH_MIN_WINDOW_MILLIS
        );
        let verdict = detect_growth(&series, false);
        assert!(!verdict.flagged);
        assert_eq!(
            verdict.reason,
            GrowthReason::SlopeBelowThreshold,
            "boundary window must reach measurement, not bounce on a gate"
        );
    }

    // ── linear_regression seam ────────────────────────────────────────────

    /// Perfect line reproduces its generator: slope exact to float noise,
    /// R² pinned at 1.0, and the fit reconstructs every observation.
    #[test]
    fn regression_is_exact_on_a_perfect_line() {
        let series = ramp(850, 1430, 21);
        let fit = linear_regression(&series).expect("21 distinct points fit");
        let expected_slope = 29.0 * BYTES_PER_MB as f64 / MILLIS_PER_MINUTE; // 29 MB/min in bytes/ms
        assert!(
            approx(
                fit.slope_bytes_per_ms,
                expected_slope,
                expected_slope.abs() * 1e-9
            ),
            "got {} want {expected_slope}",
            fit.slope_bytes_per_ms
        );
        assert!(approx(fit.r2, 1.0, 1e-9), "perfect line R², got {}", fit.r2);
        // Reconstruction invariant: intercept + slope·t predicts each point.
        for sample in &series {
            let predicted = fit.intercept + fit.slope_bytes_per_ms * sample.ts_ms as f64;
            assert!(
                (predicted - sample.private_bytes as f64).abs() <= 1.0,
                "prediction off by more than a byte at ts {}: {predicted}",
                sample.ts_ms
            );
        }
    }

    /// Degenerate series honestly answer None instead of fabricated fits:
    /// empty, singleton, and frozen-clock inputs.
    #[test]
    fn regression_rejects_degenerate_series() {
        assert!(linear_regression(&[]).is_none(), "empty");
        assert!(
            linear_regression(&[PrivateSample {
                ts_ms: BASE_TS,
                private_bytes: 1
            }])
            .is_none(),
            "single point"
        );
        let frozen = vec![
            PrivateSample {
                ts_ms: BASE_TS,
                private_bytes: mb(850),
            },
            PrivateSample {
                ts_ms: BASE_TS,
                private_bytes: mb(1430),
            },
        ];
        assert!(linear_regression(&frozen).is_none(), "time never advanced");
    }

    /// Two well-separated points determine the exact line through them.
    #[test]
    fn two_point_series_fits_exactly() {
        let pair = vec![
            PrivateSample {
                ts_ms: BASE_TS,
                private_bytes: mb(100),
            },
            PrivateSample {
                ts_ms: BASE_TS + MINUTE_MS,
                private_bytes: mb(150),
            },
        ];
        let fit = linear_regression(&pair).expect("two distinct times fit");
        let expected = 50.0 * BYTES_PER_MB as f64 / MILLIS_PER_MINUTE;
        assert!(approx(fit.slope_bytes_per_ms, expected, 1e-6));
        assert!(approx(fit.r2, 1.0, 1e-9));
    }

    /// Flat series fit: slope collapses to ~0 with the documented R²=0.0
    /// no-evidence sentinel (never NaN).
    #[test]
    fn flat_series_fit_has_zero_slope_and_no_evidence_r2() {
        let flat = vec![
            PrivateSample {
                ts_ms: BASE_TS,
                private_bytes: mb(900),
            },
            PrivateSample {
                ts_ms: BASE_TS + MINUTE_MS,
                private_bytes: mb(900),
            },
            PrivateSample {
                ts_ms: BASE_TS + 2 * MINUTE_MS,
                private_bytes: mb(900),
            },
        ];
        let fit = linear_regression(&flat).expect("distinct times");
        assert!(approx(fit.slope_bytes_per_ms, 0.0, 1e-9));
        assert_eq!(fit.r2, 0.0, "zero byte variance: no directional evidence");
        assert!(fit.r2.is_finite());
    }

    // ── Order independence (newest-first consumers) ──────────────────────

    /// A reversed (newest-first) ramp produces the identical verdict —
    /// span uses min/max and least squares is symmetric.
    #[test]
    fn verdict_is_order_independent() {
        let ascending = ramp(850, 1430, 21);
        let mut descending = ascending.clone();
        descending.reverse();
        assert_eq!(
            detect_growth(&ascending, false),
            detect_growth(&descending, false)
        );
    }
}
