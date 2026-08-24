//! Single optimization gate (plan P3-T1, spec Sections 10, 12, 19).
//!
//! [`SafetyManager`] is **the only route to a trim decision**. Spec Section 10:
//! "Every optimization operation MUST pass through it. No exceptions, no bypass
//! path, no 'force' flag." The guarantee is structural, not conventional: the
//! API surface has no force parameter, no bypass flag, and no allow-shortcut —
//! every caller (manual command, Smart Optimize engine, automatic runs, future
//! CLI) receives its verdict from [`SafetyManager::evaluate`] or does not trim.
//!
//! User exclusions are enforced *inside* [`SafetyManager::evaluate`], never at
//! call sites (spec Section 19: "so no code path can forget them").
//!
//! # Security-first decision ordering
//!
//! Stages run in a fixed order; the first firing stage wins:
//!
//! 1. [`DenyReason::Protected`] — any strong protecting signal (spec Section
//!    10). Absolute and first: nothing later in the chain can unlock these
//!    processes, so an exclusion or idle state can never launder a system
//!    process into an `Allow`.
//! 2. [`DenyReason::HighRisk`] — spoof shape or otherwise graded high risk.
//!    Identity reasons precede situational ones: spoofable attributes must
//!    never combine with a benign context into an `Allow`.
//! 3. [`DenyReason::Unknown`] — insufficient evidence. Reported distinctly
//!    for honest skip-reason UIs, but denied exactly like HighRisk because
//!    [`effective_risk`] maps Unknown → HighRisk (spec Section 10: "Fail
//!    closed, never open").
//! 4. [`DenyReason::Foreground`] — the process owns the foreground window.
//! 5. [`DenyReason::UserActive`] — the user interacted within the grace
//!    window *and* the process is measurably busy: trimming work the user is
//!    actively driving causes visible soft-fault stalls. A fully idle process
//!    stays eligible even seconds after a keystroke, so manual optimization
//!    of background apps keeps working (the click itself is recent input and
//!    must not blanket-deny idle targets).
//! 6. [`DenyReason::Excluded`] — blocking user exclusion matched the
//!    executable path. After hard-safety stages: an `AlwaysWhenIdle`
//!    exclusion must never unlock a HighRisk process, and blocking modes must
//!    never matter for a Protected one.
//! 7. [`DenyReason::Cooldown`] — per-process post-trim window (spec Section
//!    12: 5 min; owned by the tracker implementation, P3-T4).
//! 8. [`DenyReason::RecentlyReverted`] — executable path reverted recently
//!    (spec Section 11: most trims revert within 30 s; history persisted by
//!    the analyzer, P3-T3).
//! 9. [`DenyReason::BelowThreshold`] — candidate-quality floors: working set
//!    under the minimum, or the process has not existed long enough to have
//!    demonstrated the minimum idle duration. Last because these are
//!    efficiency judgments, not safety judgments — misranking a small
//!    candidate wastes one trim attempt, never endangers a process.
//! 10. [`Verdict::Allow`].
//!
//! Monotonicity property (pinned by tests): every prefix of the chain ends in
//! `Deny`, and a `Protected` classification survives any combination of later
//! stages' inputs.
//!
//! Dependencies sit behind small traits defined here so later phases (analyzer
//! revert persistence P3-T3, cooldown store P3-T4, exclusion store P3-T5)
//! land without changing the mandated `evaluate` signature. All tunables come
//! from [`crate::intelligence::thresholds`] (single-source rule, P2-T1).

use std::sync::Arc;

use crate::intelligence::risk::{effective_risk, RiskLevel};
use crate::intelligence::thresholds::{
    CANDIDATE_MIN_WORKING_SET_BYTES, PROCESS_IDLE_CPU_THRESHOLD_PERCENT, SAFETY_MIN_IDLE_SECS,
    SAFETY_USER_ACTIVE_GRACE_SECS,
};
use crate::platform::types::ProcessSnapshot;

/// Millis per second — private unit-conversion helper only (growth.rs
/// precedent); thresholds constants stay in their documented seconds domain.
const MILLIS_PER_SEC: u64 = 1000;

// ── Dependency seams ─────────────────────────────────────────────────────────

/// Source of per-process risk classification.
///
/// The platform layer collects the evidence (`RiskSignals`, platform risk
/// collector) that [`crate::intelligence::risk::classify_risk`]
/// consumes; this trait carries the resolved verdict across the seam so
/// `evaluate` stays a pure decision over plain data. Production wiring arrives
/// with the engine (P4-T3); tests inject canned levels.
///
/// Implementors must be honest: returning [`RiskLevel::LowRisk`] claims the
/// strong-signal probes actually ran and came back benign. When evidence is
/// missing, return [`RiskLevel::Unknown`] — the gate denies it anyway.
pub trait RiskSource: Send + Sync {
    /// Classify one snapshot. Must be deterministic for equal inputs.
    fn classify(&self, snapshot: &ProcessSnapshot) -> RiskLevel;
}

/// Per-process cooldown state (spec Section 12; store lands in P3-T4).
///
/// Keyed by the process identity convention established in `monitor/cpu.rs` —
/// `(pid, start_time_ms)` — so PID reuse cannot inherit a dead process's
/// cooldown. Implementors own the timestamps and the per-process window
/// ([`COOLDOWN_PER_PROCESS_SECS`]); `now_millis` is supplied so decisions stay
/// test-deterministic. Global (10 min) and post-run freeze (60 s) cooldowns
/// gate whole *runs*, not single processes, so they live in the engine trigger
/// (spec Section 12), deliberately not here.
///
/// [`COOLDOWN_PER_PROCESS_SECS`]: crate::intelligence::thresholds::COOLDOWN_PER_PROCESS_SECS
pub trait CooldownTracker: Send + Sync {
    /// True while the identified process is inside its post-trim window.
    fn in_cooldown(&self, pid: u32, start_time_ms: Option<u64>, now_millis: u64) -> bool;
}

/// How a user exclusion treats a matched process (spec Section 19 modes).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ExclusionMode {
    /// Never optimize this process, anywhere, ever.
    NeverOptimize,
    /// Hide the process from UI lists; it is still never optimized.
    Ignore,
    /// Optimize this process only while it is idle. Does not block here: the
    /// idle condition is enforced by the idle/ranking layers (P4-T1/P4-T2),
    /// so the gate must not double-block it.
    AlwaysWhenIdle,
}

impl ExclusionMode {
    /// Whether this mode blocks optimization at the gate.
    ///
    /// `NeverOptimize` and `Ignore` both block trimming (they differ in list
    /// visibility, a call-site concern); `AlwaysWhenIdle` never blocks *here*.
    #[must_use]
    pub fn blocks_optimization(self) -> bool {
        matches!(self, ExclusionMode::NeverOptimize | ExclusionMode::Ignore)
    }
}

/// User-configured exclusions matched on executable path (spec Section 19).
///
/// Matching uses the full path — never the image name — to avoid spoofing and
/// PID reuse issues (spec Section 19). Persistence lands in P3-T5 against
/// exactly this trait.
pub trait ExclusionSet: Send + Sync {
    /// The exclusion mode configured for this executable path, if any.
    fn matches(&self, exe_path: &str) -> Option<ExclusionMode>;
}

/// Revert outcomes keyed by executable path (spec Section 11; persisted by the
/// before/after analyzer, P3-T3).
///
/// Implementors own the TTL
/// ([`COOLDOWN_REVERT_HISTORY_TTL_SECS`]) and the per-path keys;
/// `now_millis` is supplied for test determinism.
///
/// [`COOLDOWN_REVERT_HISTORY_TTL_SECS`]: crate::intelligence::thresholds::COOLDOWN_REVERT_HISTORY_TTL_SECS
pub trait RevertHistory: Send + Sync {
    /// True when this executable path was classified `REVERTED` recently.
    fn recently_reverted(&self, exe_path: &str, now_millis: u64) -> bool;
}

// ── Context ──────────────────────────────────────────────────────────────────

/// Run-environment inputs shared by every `evaluate` call in one pass.
///
/// Plain data only; construct via [`OptimizeContext::from_thresholds`] so the
/// two threshold-derived floors can never drift from
/// [`crate::intelligence::thresholds`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OptimizeContext {
    /// Current Unix epoch milliseconds (module timestamp convention).
    pub now_millis: u64,
    /// OS handle of the foreground window's process, `None` when unknown
    /// (honest absence — the foreground stage simply cannot fire).
    pub foreground_pid: Option<u32>,
    /// Time since the last user input (GetLastInputInfo semantics).
    pub user_idle_millis: u64,
    /// Minimum demonstrated-idle duration for a candidate, from
    /// [`SAFETY_MIN_IDLE_SECS`] × 1000.
    ///
    /// [`SAFETY_MIN_IDLE_SECS`]: crate::intelligence::thresholds::SAFETY_MIN_IDLE_SECS
    pub min_idle_millis: u64,
    /// Minimum working-set floor for candidates, from
    /// [`CANDIDATE_MIN_WORKING_SET_BYTES`].
    ///
    /// [`CANDIDATE_MIN_WORKING_SET_BYTES`]: crate::intelligence::thresholds::CANDIDATE_MIN_WORKING_SET_BYTES
    pub min_working_set_bytes: u64,
}

impl OptimizeContext {
    /// Build a context with the threshold-derived floors filled from
    /// [`crate::intelligence::thresholds`] — the sanctioned constructor.
    #[must_use]
    pub fn from_thresholds(
        now_millis: u64,
        foreground_pid: Option<u32>,
        user_idle_millis: u64,
    ) -> Self {
        Self {
            now_millis,
            foreground_pid,
            user_idle_millis,
            min_idle_millis: SAFETY_MIN_IDLE_SECS * MILLIS_PER_SEC,
            min_working_set_bytes: CANDIDATE_MIN_WORKING_SET_BYTES,
        }
    }
}

// ── Verdict ──────────────────────────────────────────────────────────────────

/// Why the gate refused a trim. Vocabulary fixed by plan P3-T1; consumed by
/// the engine (P4-T3) and rendered verbatim in skip-reason UIs (P3-T6).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DenyReason {
    /// A strong protecting signal fired (spec Section 10). Absolute.
    Protected,
    /// Spoof-shaped or graded high risk; denied fail-closed.
    HighRisk,
    /// Insufficient evidence to classify. Denied identically to HighRisk
    /// via [`effective_risk`]; reported separately for honest skip lists.
    Unknown,
    /// Process owns the foreground window.
    Foreground,
    /// User active within the grace window while the process is measurably
    /// busy.
    UserActive,
    /// A blocking user exclusion matched the executable path.
    Excluded,
    /// Per-process post-trim cooldown still running.
    Cooldown,
    /// This executable reverted after a previous trim.
    RecentlyReverted,
    /// Candidate-quality floor unmet: working-set minimum or minimum
    /// demonstrated idle duration.
    BelowThreshold,
}

impl DenyReason {
    /// Uppercase wire/display label (skip-reason UI, P3-T6), mirroring
    /// [`RiskLevel::label`] style.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            DenyReason::Protected => "PROTECTED",
            DenyReason::HighRisk => "HIGH_RISK",
            DenyReason::Unknown => "UNKNOWN",
            DenyReason::Foreground => "FOREGROUND",
            DenyReason::UserActive => "USER_ACTIVE",
            DenyReason::Excluded => "EXCLUDED",
            DenyReason::Cooldown => "COOLDOWN",
            DenyReason::RecentlyReverted => "RECENTLY_REVERTED",
            DenyReason::BelowThreshold => "BELOW_THRESHOLD",
        }
    }
}

/// The gate's answer. `Allow` is reachable only by passing all nine stages.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Verdict {
    /// Every safety stage passed; the caller may trim.
    Allow,
    /// Trim refused; the payload names the first stage that fired.
    Deny(DenyReason),
}

impl Verdict {
    /// `true` only for [`Verdict::Allow`].
    #[must_use]
    pub fn is_allow(self) -> bool {
        matches!(self, Verdict::Allow)
    }
}

// ── The gate ─────────────────────────────────────────────────────────────────

/// The single optimization gate (spec Section 10). See the module docs for
/// the mandated decision order and why no bypass can exist: this struct is
/// the ONLY route to trim, by construction of its API surface.
pub struct SafetyManager {
    risk: Arc<dyn RiskSource>,
    cooldowns: Arc<dyn CooldownTracker>,
    exclusions: Arc<dyn ExclusionSet>,
    reverts: Arc<dyn RevertHistory>,
}

impl SafetyManager {
    /// Assemble a gate from its dependencies. There is deliberately no way to
    /// construct one with fewer than all four — and no way to call `evaluate`
    /// with a "force" anything.
    #[must_use]
    pub fn new(
        risk: Arc<dyn RiskSource>,
        cooldowns: Arc<dyn CooldownTracker>,
        exclusions: Arc<dyn ExclusionSet>,
        reverts: Arc<dyn RevertHistory>,
    ) -> Self {
        Self {
            risk,
            cooldowns,
            exclusions,
            reverts,
        }
    }

    /// Decide whether `p` may be trimmed right now.
    ///
    /// Stages run in the fixed security-first order documented at the module
    /// root; the first firing stage wins. Pure over its inputs plus injected
    /// state — no I/O, no clock reads (`now_millis` comes from `ctx`),
    /// deterministic, panic-free.
    #[must_use]
    pub fn evaluate(&self, p: &ProcessSnapshot, ctx: &OptimizeContext) -> Verdict {
        // Stages 1–3: identity risk. `effective_risk` maps Unknown → HighRisk
        // (fail closed), so falling past this match means the level is one of
        // Safe/LowRisk/ModerateRisk — the only grades eligible to continue.
        // A raw Unknown is reported as its own reason for honest skip lists
        // while being denied exactly the same.
        let raw = self.risk.classify(p);
        match effective_risk(raw) {
            RiskLevel::Protected => return Verdict::Deny(DenyReason::Protected),
            RiskLevel::HighRisk => {
                let reason = if raw == RiskLevel::Unknown {
                    DenyReason::Unknown
                } else {
                    DenyReason::HighRisk
                };
                return Verdict::Deny(reason);
            }
            _ => {}
        }

        // Stage 4: foreground. The app the user is looking at is never trimmed.
        if ctx.foreground_pid == Some(p.pid) {
            return Verdict::Deny(DenyReason::Foreground);
        }

        // Stage 5: user activity. Fires only when BOTH the user interacted
        // within the grace window AND this process is measurably busy —
        // trimming work the user is driving risks visible stalls. An idle
        // process stays eligible right after a keystroke, so manual
        // optimization of background apps is not broken by the click itself.
        // CPU absence is honest no-evidence, not activity; the foreground
        // guard already covers the interactive app (sefi: ceiling — per-PID
        // idle-duration history lands in P4-T1 and replaces this
        // instantaneous proxy through the same context fields).
        if ctx.user_idle_millis < SAFETY_USER_ACTIVE_GRACE_SECS * MILLIS_PER_SEC
            && is_measurably_busy(p)
        {
            return Verdict::Deny(DenyReason::UserActive);
        }

        // Stage 6: user exclusions, matched on executable path — enforced
        // HERE so no call site can forget them (spec Section 19). A row with
        // no resolvable path simply cannot match; it already faced the risk
        // stages above. AlwaysWhenIdle passes by design (see the mode docs).
        if let Some(path) = p.executable_path.as_deref() {
            if let Some(mode) = self.exclusions.matches(path) {
                if mode.blocks_optimization() {
                    return Verdict::Deny(DenyReason::Excluded);
                }
            }
        }

        // Stage 7: per-process cooldown (identity includes start time so PID
        // reuse starts fresh).
        if self
            .cooldowns
            .in_cooldown(p.pid, p.start_time_ms, ctx.now_millis)
        {
            return Verdict::Deny(DenyReason::Cooldown);
        }

        // Stage 8: recent revert history for this executable path.
        if let Some(path) = p.executable_path.as_deref() {
            if self.reverts.recently_reverted(path, ctx.now_millis) {
                return Verdict::Deny(DenyReason::RecentlyReverted);
            }
        }

        // Stage 9: candidate-quality floors. Missing working set is treated
        // as zero (never fabricate a metric); missing start time means the
        // minimum idle duration cannot be demonstrated — both fail closed.
        let working_set = p.working_set_bytes.unwrap_or(0);
        if working_set < ctx.min_working_set_bytes {
            return Verdict::Deny(DenyReason::BelowThreshold);
        }
        // A process younger than the idle window has not existed long enough
        // to demonstrate it; saturating math absorbs clock skew.
        let age_millis = ctx
            .now_millis
            .saturating_sub(p.start_time_ms.unwrap_or(ctx.now_millis));
        if age_millis < ctx.min_idle_millis {
            return Verdict::Deny(DenyReason::BelowThreshold);
        }

        // Stage 10: everything held.
        Verdict::Allow
    }
}

impl SafetyManager {
    /// Expose risk classification for ranking layers (pure delegation).
    #[must_use]
    pub fn classify_risk(&self, snapshot: &ProcessSnapshot) -> RiskLevel {
        self.risk.classify(snapshot)
    }

    /// Whether this executable path was classified `REVERTED` recently.
    #[must_use]
    pub fn is_recently_reverted(&self, exe_path: &str, now_millis: u64) -> bool {
        self.reverts.recently_reverted(exe_path, now_millis)
    }
}

/// Whether the process shows measurable CPU activity above the shared idle
/// threshold. Absence of a CPU reading is no-evidence, not busyness.
fn is_measurably_busy(p: &ProcessSnapshot) -> bool {
    p.cpu_percent
        .is_some_and(|cpu| cpu > PROCESS_IDLE_CPU_THRESHOLD_PERCENT)
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 60 * 60 * 1000; // any fixed epoch-ish instant

    // ── Fixtures ─────────────────────────────────────────────────────────────

    /// Fully inspectable, affirmatively ordinary background application:
    /// large old working set, near-zero CPU, resolvable path outside
    /// %SystemRoot%.
    fn benign_snapshot() -> ProcessSnapshot {
        ProcessSnapshot {
            pid: 4242,
            name: "coolnotes.exe".into(),
            access_denied: false,
            executable_path: Some(r"C:\Program Files\CoolNotes\coolnotes.exe".into()),
            cpu_percent: Some(0.5),
            working_set_bytes: Some(512 * 1024 * 1024),
            private_bytes: Some(256 * 1024 * 1024),
            commit_bytes: Some(300 * 1024 * 1024),
            peak_working_set_bytes: Some(600 * 1024 * 1024),
            paged_pool_bytes: Some(1024),
            nonpaged_pool_bytes: Some(512),
            page_fault_count: Some(10_000),
            thread_count: Some(12),
            handle_count: Some(400),
            start_time_ms: Some(0),
        }
    }

    /// Quiet machine: no foreground process, user away far past every grace.
    fn clean_ctx(now_millis: u64) -> OptimizeContext {
        OptimizeContext::from_thresholds(now_millis, None, u64::MAX)
    }

    struct FixedRisk(RiskLevel);

    impl RiskSource for FixedRisk {
        fn classify(&self, _snapshot: &ProcessSnapshot) -> RiskLevel {
            self.0
        }
    }

    /// Exclusion store matching every path with one configurable mode.
    struct FixedExclusions(pub Option<ExclusionMode>);

    impl ExclusionSet for FixedExclusions {
        fn matches(&self, _exe_path: &str) -> Option<ExclusionMode> {
            self.0
        }
    }

    /// Empty exclusion store.
    struct NoExclusions;

    impl ExclusionSet for NoExclusions {
        fn matches(&self, _exe_path: &str) -> Option<ExclusionMode> {
            None
        }
    }

    struct FixedCooldown(bool);

    impl CooldownTracker for FixedCooldown {
        fn in_cooldown(&self, _pid: u32, _start: Option<u64>, _now: u64) -> bool {
            self.0
        }
    }

    /// Records the identity arguments it received, for seam-shape assertions.
    struct RecordingCooldown {
        verdict: bool,
        seen: std::sync::Mutex<Vec<(u32, Option<u64>, u64)>>,
    }

    impl CooldownTracker for RecordingCooldown {
        fn in_cooldown(&self, pid: u32, start: Option<u64>, now: u64) -> bool {
            if let Ok(mut seen) = self.seen.lock() {
                seen.push((pid, start, now));
            }
            self.verdict
        }
    }

    struct FixedReverts(bool);

    impl RevertHistory for FixedReverts {
        fn recently_reverted(&self, _exe_path: &str, _now: u64) -> bool {
            self.0
        }
    }

    fn manager_with(
        level: RiskLevel,
        exclusions: Arc<dyn ExclusionSet>,
        cooldown: Arc<dyn CooldownTracker>,
        reverts: Arc<dyn RevertHistory>,
    ) -> SafetyManager {
        SafetyManager::new(Arc::new(FixedRisk(level)), cooldown, exclusions, reverts)
    }

    /// Clean bill everywhere except the injected risk level.
    fn simple_manager(level: RiskLevel) -> SafetyManager {
        manager_with(
            level,
            Arc::new(NoExclusions),
            Arc::new(FixedCooldown(false)),
            Arc::new(FixedReverts(false)),
        )
    }

    /// Everything situational switched on: blocking exclusion, hot cooldown,
    /// reverted history.
    fn hostile_situational_manager(level: RiskLevel) -> SafetyManager {
        manager_with(
            level,
            Arc::new(FixedExclusions(Some(ExclusionMode::NeverOptimize))),
            Arc::new(FixedCooldown(true)),
            Arc::new(FixedReverts(true)),
        )
    }

    // ── One case per deny reason + the Allow case (plan mandate) ────────────

    #[test]
    fn clean_idle_background_process_is_allowed() {
        let mgr = simple_manager(RiskLevel::LowRisk);
        assert_eq!(
            mgr.evaluate(&benign_snapshot(), &clean_ctx(NOW)),
            Verdict::Allow
        );

        // The other eligible grades allow identically.
        for level in [RiskLevel::Safe, RiskLevel::ModerateRisk] {
            assert_eq!(
                simple_manager(level).evaluate(&benign_snapshot(), &clean_ctx(NOW)),
                Verdict::Allow,
                "{level:?} is an eligible grade"
            );
        }
    }

    #[test]
    fn deny_reason_protected_has_a_case() {
        let mgr = simple_manager(RiskLevel::Protected);
        assert_eq!(
            mgr.evaluate(&benign_snapshot(), &clean_ctx(NOW)),
            Verdict::Deny(DenyReason::Protected)
        );
    }

    #[test]
    fn deny_reason_high_risk_has_a_case() {
        let mgr = simple_manager(RiskLevel::HighRisk);
        assert_eq!(
            mgr.evaluate(&benign_snapshot(), &clean_ctx(NOW)),
            Verdict::Deny(DenyReason::HighRisk)
        );
    }

    #[test]
    fn deny_reason_unknown_reported_via_effective_risk_and_still_denied() {
        let mgr = simple_manager(RiskLevel::Unknown);
        // Raw Unknown is reported as its own reason...
        assert_eq!(
            mgr.evaluate(&benign_snapshot(), &clean_ctx(NOW)),
            Verdict::Deny(DenyReason::Unknown)
        );
        // ...which effective_risk resolves to HighRisk — the fail-closed seam
        // between intelligence/risk and this gate. Identical denial either
        // way; the distinct label exists purely for honest skip-reason UIs.
        assert_eq!(effective_risk(RiskLevel::Unknown), RiskLevel::HighRisk);
        assert!(!mgr.evaluate(&benign_snapshot(), &clean_ctx(NOW)).is_allow());
    }

    #[test]
    fn deny_reason_foreground_has_a_case() {
        let mgr = simple_manager(RiskLevel::LowRisk);
        let snap = benign_snapshot();
        let ctx = OptimizeContext::from_thresholds(NOW, Some(snap.pid), u64::MAX);
        assert_eq!(
            mgr.evaluate(&snap, &ctx),
            Verdict::Deny(DenyReason::Foreground)
        );
    }

    #[test]
    fn deny_reason_user_active_has_a_case() {
        let mgr = simple_manager(RiskLevel::LowRisk);
        // User typed 1 s ago; target is burning CPU.
        let mut busy = benign_snapshot();
        busy.cpu_percent = Some(42.0);
        let ctx = OptimizeContext::from_thresholds(NOW, None, MILLIS_PER_SEC);
        assert_eq!(
            mgr.evaluate(&busy, &ctx),
            Verdict::Deny(DenyReason::UserActive)
        );
    }

    #[test]
    fn deny_reason_excluded_has_a_case_for_both_blocking_modes() {
        let ctx = clean_ctx(NOW);
        for mode in [ExclusionMode::NeverOptimize, ExclusionMode::Ignore] {
            let mgr = manager_with(
                RiskLevel::LowRisk,
                Arc::new(FixedExclusions(Some(mode))),
                Arc::new(FixedCooldown(false)),
                Arc::new(FixedReverts(false)),
            );
            assert_eq!(
                mgr.evaluate(&benign_snapshot(), &ctx),
                Verdict::Deny(DenyReason::Excluded),
                "mode {mode:?} must block optimization"
            );
        }
    }

    #[test]
    fn deny_reason_cooldown_has_a_case() {
        let mgr = manager_with(
            RiskLevel::LowRisk,
            Arc::new(NoExclusions),
            Arc::new(FixedCooldown(true)),
            Arc::new(FixedReverts(false)),
        );
        assert_eq!(
            mgr.evaluate(&benign_snapshot(), &clean_ctx(NOW)),
            Verdict::Deny(DenyReason::Cooldown)
        );
    }

    #[test]
    fn deny_reason_recently_reverted_has_a_case() {
        let mgr = manager_with(
            RiskLevel::LowRisk,
            Arc::new(NoExclusions),
            Arc::new(FixedCooldown(false)),
            Arc::new(FixedReverts(true)),
        );
        assert_eq!(
            mgr.evaluate(&benign_snapshot(), &clean_ctx(NOW)),
            Verdict::Deny(DenyReason::RecentlyReverted)
        );
    }

    #[test]
    fn deny_reason_below_threshold_has_a_case_on_working_set() {
        let mgr = simple_manager(RiskLevel::LowRisk);
        let ctx = clean_ctx(NOW);
        let mut snap = benign_snapshot();
        snap.working_set_bytes = Some(ctx.min_working_set_bytes - 1);
        assert_eq!(
            mgr.evaluate(&snap, &ctx),
            Verdict::Deny(DenyReason::BelowThreshold)
        );
    }

    // ── Stage semantics and boundaries ───────────────────────────────────────

    /// AlwaysWhenIdle never blocks at the gate (task mandate); the idle
    /// condition belongs to the idle/ranking layers.
    #[test]
    fn always_when_idle_mode_does_not_block_here() {
        let mgr = manager_with(
            RiskLevel::LowRisk,
            Arc::new(FixedExclusions(Some(ExclusionMode::AlwaysWhenIdle))),
            Arc::new(FixedCooldown(false)),
            Arc::new(FixedReverts(false)),
        );
        assert_eq!(
            mgr.evaluate(&benign_snapshot(), &clean_ctx(NOW)),
            Verdict::Allow
        );
    }

    /// Exclusions match on executable path (spec Section 19): a row with no
    /// resolvable path cannot match, whatever the store contains.
    #[test]
    fn exclusion_without_resolvable_path_cannot_match() {
        let mgr = manager_with(
            RiskLevel::LowRisk,
            Arc::new(FixedExclusions(Some(ExclusionMode::NeverOptimize))),
            Arc::new(FixedCooldown(false)),
            Arc::new(FixedReverts(false)),
        );
        let mut snap = benign_snapshot();
        snap.executable_path = None;
        assert_eq!(mgr.evaluate(&snap, &clean_ctx(NOW)), Verdict::Allow);
    }

    /// User-active fires only on the combination recent-input AND busy
    /// process; idle or unreadable-CPU processes stay eligible; the grace
    /// boundary expires inclusively.
    #[test]
    fn user_active_requires_recent_input_and_measurable_busyness() {
        let mgr = simple_manager(RiskLevel::LowRisk);

        // Busy process, but user away well past the grace window: allowed.
        assert_eq!(
            mgr.evaluate(&benign_snapshot(), &clean_ctx(NOW)),
            Verdict::Allow
        );

        // Recent input, but process sitting exactly at the CPU idle threshold
        // (inclusive): not measurably busy → allowed.
        let fresh_user = OptimizeContext::from_thresholds(NOW, None, 0);
        let mut idle_snap = benign_snapshot();
        idle_snap.cpu_percent = Some(PROCESS_IDLE_CPU_THRESHOLD_PERCENT);
        assert_eq!(mgr.evaluate(&idle_snap, &fresh_user), Verdict::Allow);

        // Recent input, CPU reading absent (no evidence ≠ busy): allowed.
        let mut blind_snap = benign_snapshot();
        blind_snap.cpu_percent = None;
        assert_eq!(mgr.evaluate(&blind_snap, &fresh_user), Verdict::Allow);

        // Exactly at the grace boundary the user counts as no-longer-active
        // (inclusive expiry), so even a busy target proceeds.
        let boundary = OptimizeContext::from_thresholds(
            NOW,
            None,
            SAFETY_USER_ACTIVE_GRACE_SECS * MILLIS_PER_SEC,
        );
        assert_eq!(mgr.evaluate(&benign_snapshot(), &boundary), Verdict::Allow);

        // One millisecond inside the grace with a busy target: denied.
        let mut busy = benign_snapshot();
        busy.cpu_percent = Some(42.0);
        let inside = OptimizeContext::from_thresholds(
            NOW,
            None,
            SAFETY_USER_ACTIVE_GRACE_SECS * MILLIS_PER_SEC - 1,
        );
        assert_eq!(
            mgr.evaluate(&busy, &inside),
            Verdict::Deny(DenyReason::UserActive)
        );
    }

    /// Working-set floor sits exactly on the thresholds constant; equality
    /// passes, one byte below denies; missing metric fails closed;
    /// `from_thresholds` wires constants through unchanged.
    #[test]
    fn below_threshold_uses_thresholds_constant_boundaries() {
        let mgr = simple_manager(RiskLevel::LowRisk);
        assert_eq!(
            CANDIDATE_MIN_WORKING_SET_BYTES,
            50 * 1024 * 1024,
            "floor constant drifted"
        );
        let ctx = clean_ctx(NOW);

        let mut exact = benign_snapshot();
        exact.working_set_bytes = Some(CANDIDATE_MIN_WORKING_SET_BYTES);
        assert_eq!(mgr.evaluate(&exact, &ctx), Verdict::Allow);

        let mut under = benign_snapshot();
        under.working_set_bytes = Some(CANDIDATE_MIN_WORKING_SET_BYTES - 1);
        assert_eq!(
            mgr.evaluate(&under, &ctx),
            Verdict::Deny(DenyReason::BelowThreshold)
        );

        // Missing metric reads as zero, never fabricated.
        let mut blind = benign_snapshot();
        blind.working_set_bytes = None;
        assert_eq!(
            mgr.evaluate(&blind, &ctx),
            Verdict::Deny(DenyReason::BelowThreshold)
        );

        assert_eq!(ctx.min_working_set_bytes, CANDIDATE_MIN_WORKING_SET_BYTES);
        assert_eq!(ctx.min_idle_millis, SAFETY_MIN_IDLE_SECS * MILLIS_PER_SEC);
    }

    /// Age floor: younger than min_idle cannot have demonstrated it; exactly-
    /// at passes; missing start time fails closed (never assumed old).
    #[test]
    fn below_threshold_enforces_demonstrated_age_floor_fail_closed() {
        let mgr = simple_manager(RiskLevel::LowRisk);
        let min_idle_millis = SAFETY_MIN_IDLE_SECS * MILLIS_PER_SEC;

        // start_time 0 → age exactly min_idle at now == min_idle_millis.
        assert_eq!(
            mgr.evaluate(&benign_snapshot(), &clean_ctx(min_idle_millis)),
            Verdict::Allow
        );

        // One millisecond short: denied.
        assert_eq!(
            mgr.evaluate(&benign_snapshot(), &clean_ctx(min_idle_millis - 1)),
            Verdict::Deny(DenyReason::BelowThreshold)
        );

        // No start time → age undemonstrable → denied.
        let mut timeless = benign_snapshot();
        timeless.start_time_ms = None;
        assert_eq!(
            mgr.evaluate(&timeless, &clean_ctx(u64::MAX)),
            Verdict::Deny(DenyReason::BelowThreshold)
        );
    }

    /// The cooldown seam receives the full (pid, start_time, now) identity so
    /// implementations can honor the PID-reuse rule.
    #[test]
    fn cooldown_seam_receives_identity_and_now() {
        let tracker = Arc::new(RecordingCooldown {
            verdict: false,
            seen: std::sync::Mutex::new(Vec::new()),
        });
        let mgr = manager_with(
            RiskLevel::LowRisk,
            Arc::new(NoExclusions),
            Arc::clone(&tracker) as Arc<dyn CooldownTracker>,
            Arc::new(FixedReverts(false)),
        );
        let snap = benign_snapshot();
        let ctx = clean_ctx(777_777);
        assert_eq!(mgr.evaluate(&snap, &ctx), Verdict::Allow);
        let seen = tracker
            .seen
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .clone();
        assert_eq!(seen, vec![(snap.pid, snap.start_time_ms, ctx.now_millis)]);
    }

    // ── Precedence (security-first ordering pinned) ──────────────────────────

    /// Stacked-everything probe: foreground + fresh input + hot cooldown +
    /// reverted history + blocking exclusion + brand-new tiny process all fire
    /// at once, and the identity-risk stage still wins.
    #[test]
    fn identity_risk_beats_the_entire_situational_stack() {
        let snap = benign_snapshot();
        // Age 1 ms (below-threshold territory), foreground pid, user typing.
        let ctx =
            OptimizeContext::from_thresholds(snap.start_time_ms.unwrap() + 1, Some(snap.pid), 0);

        let protected = hostile_situational_manager(RiskLevel::Protected);
        assert_eq!(
            protected.evaluate(&snap, &ctx),
            Verdict::Deny(DenyReason::Protected)
        );

        let high = hostile_situational_manager(RiskLevel::HighRisk);
        assert_eq!(
            high.evaluate(&snap, &ctx),
            Verdict::Deny(DenyReason::HighRisk)
        );

        // Unknown reports its own reason under the same hostile stack.
        let unknown = hostile_situational_manager(RiskLevel::Unknown);
        assert_eq!(
            unknown.evaluate(&snap, &ctx),
            Verdict::Deny(DenyReason::Unknown)
        );
    }

    /// Adjacent-pair precedence across situational stages 4–9.
    #[test]
    fn situational_precedence_follows_documented_order() {
        let snap = benign_snapshot();
        let now = SAFETY_MIN_IDLE_SECS * MILLIS_PER_SEC; // age exactly at floor

        // Foreground beats excluded: fg pid + blocking exclusion together.
        let mgr = manager_with(
            RiskLevel::LowRisk,
            Arc::new(FixedExclusions(Some(ExclusionMode::NeverOptimize))),
            Arc::new(FixedCooldown(false)),
            Arc::new(FixedReverts(false)),
        );
        let fg_ctx = OptimizeContext::from_thresholds(now, Some(snap.pid), u64::MAX);
        assert_eq!(
            mgr.evaluate(&snap, &fg_ctx),
            Verdict::Deny(DenyReason::Foreground)
        );

        // Excluded beats cooldown and reverted: exclusion + hot + reverted.
        let mgr = hostile_situational_manager(RiskLevel::LowRisk);
        assert_eq!(
            mgr.evaluate(&snap, &clean_ctx(now)),
            Verdict::Deny(DenyReason::Excluded)
        );

        // Cooldown beats reverted: no exclusion + hot + reverted.
        let mgr = manager_with(
            RiskLevel::LowRisk,
            Arc::new(NoExclusions),
            Arc::new(FixedCooldown(true)),
            Arc::new(FixedReverts(true)),
        );
        assert_eq!(
            mgr.evaluate(&snap, &clean_ctx(now)),
            Verdict::Deny(DenyReason::Cooldown)
        );

        // Reverted beats below-threshold: reverted + absurdly small process.
        let mgr = manager_with(
            RiskLevel::LowRisk,
            Arc::new(NoExclusions),
            Arc::new(FixedCooldown(false)),
            Arc::new(FixedReverts(true)),
        );
        let mut tiny = snap.clone();
        tiny.working_set_bytes = Some(0);
        assert_eq!(
            mgr.evaluate(&tiny, &clean_ctx(now)),
            Verdict::Deny(DenyReason::RecentlyReverted)
        );
    }

    /// Labels match the plan vocabulary verbatim (skip-reason UI contract).
    #[test]
    fn deny_reason_labels_match_plan_vocabulary() {
        let pairs = [
            (DenyReason::Protected, "PROTECTED"),
            (DenyReason::HighRisk, "HIGH_RISK"),
            (DenyReason::Unknown, "UNKNOWN"),
            (DenyReason::Foreground, "FOREGROUND"),
            (DenyReason::UserActive, "USER_ACTIVE"),
            (DenyReason::Excluded, "EXCLUDED"),
            (DenyReason::Cooldown, "COOLDOWN"),
            (DenyReason::RecentlyReverted, "RECENTLY_REVERTED"),
            (DenyReason::BelowThreshold, "BELOW_THRESHOLD"),
        ];
        for (reason, label) in pairs {
            assert_eq!(reason.label(), label);
        }
        assert!(Verdict::Allow.is_allow());
        assert!(!Verdict::Deny(DenyReason::Protected).is_allow());
    }

    // ── Seeded fuzz (plan mandate) ───────────────────────────────────────────

    /// Deterministic xorshift64* — no external RNG dependency, reproducible
    /// failures from the fixed seed.
    struct Lcg(u64);

    impl Lcg {
        fn next_u64(&mut self) -> u64 {
            // xorshift64* (Vigna): tiny, deterministic, decent spread.
            let mut x = self.0;
            x ^= x >> 12;
            x ^= x << 25;
            x ^= x >> 27;
            self.0 = x;
            x.wrapping_mul(0x2545_F491_4F6C_DD1D)
        }

        fn below(&mut self, bound: u64) -> u64 {
            self.next_u64() % bound.max(1)
        }
    }

    /// ~1000 randomized snapshots across every field and dependency state.
    ///
    /// Mandated invariant: whenever the risk source classifies `Protected`,
    /// the verdict is NEVER `Allow`, regardless of every other field. Also
    /// pinned per iteration: the full inverse property of `Allow` (every
    /// stage's condition genuinely false whenever the gate allows) and
    /// determinism under re-evaluation.
    #[test]
    fn fuzz_protected_processes_never_receive_allow() {
        const ITERATIONS: u64 = 1000;
        const SEED: u64 = 0x5EED_2026_0823_0001;
        let mut rng = Lcg(SEED);

        let levels = [
            RiskLevel::Safe,
            RiskLevel::LowRisk,
            RiskLevel::ModerateRisk,
            RiskLevel::HighRisk,
            RiskLevel::Protected,
            RiskLevel::Unknown,
        ];
        let modes = [
            None,
            Some(ExclusionMode::NeverOptimize),
            Some(ExclusionMode::Ignore),
            Some(ExclusionMode::AlwaysWhenIdle),
        ];

        let mut allowed_count = 0u64;
        let mut protected_count = 0u64;

        for i in 0..ITERATIONS {
            // Force Protected regularly so the mandated invariant gets dense
            // coverage; otherwise sample the whole level space.
            let level = if i % 7 == 0 {
                protected_count += 1;
                RiskLevel::Protected
            } else {
                levels[rng.below(levels.len() as u64) as usize]
            };

            let now = 1_700_000_000_000 + rng.below(10 * 365 * 24 * 3600 * 1000);
            let start_time = match rng.below(10) {
                0 => None,
                _ => Some(now.saturating_sub(rng.below(48 * 3600 * 1000))),
            };
            let working_set = match rng.below(10) {
                0 => None,
                _ => Some(rng.below(4 * 1024 * 1024 * 1024)),
            };
            let cpu = match rng.below(6) {
                0 => None,
                _ => Some(rng.below(1200) as f64 / 10.0), // 0.0..=119.9 %
            };
            let user_idle = rng.below(600_000);
            let foreground_pid = match rng.below(4) {
                0 => None,
                _ => Some(rng.below(10_000) as u32),
            };

            let snap = ProcessSnapshot {
                pid: rng.below(10_000) as u32,
                name: format!("fuzz{}.exe", rng.below(1000)),
                access_denied: rng.below(8) == 0,
                executable_path: match rng.below(10) {
                    0 => None,
                    _ => Some(format!(r"C:\fuzz\app{}\tool.exe", rng.below(50))),
                },
                cpu_percent: cpu,
                working_set_bytes: working_set,
                private_bytes: None,
                commit_bytes: None,
                peak_working_set_bytes: None,
                paged_pool_bytes: None,
                nonpaged_pool_bytes: None,
                page_fault_count: None,
                thread_count: None,
                handle_count: None,
                start_time_ms: start_time,
            };
            let ctx = OptimizeContext::from_thresholds(now, foreground_pid, user_idle);

            let exclusion_mode = modes[rng.below(modes.len() as u64) as usize];
            let in_cooldown = rng.below(3) == 0;
            let reverted = rng.below(3) == 0;

            let mgr = manager_with(
                level,
                Arc::new(FixedExclusions(exclusion_mode)),
                Arc::new(FixedCooldown(in_cooldown)),
                Arc::new(FixedReverts(reverted)),
            );

            let verdict = mgr.evaluate(&snap, &ctx);

            // Mandate: protected processes NEVER receive Allow.
            if level == RiskLevel::Protected {
                assert_ne!(
                    verdict,
                    Verdict::Allow,
                    "iteration {i}: PROTECTED slipped through with \
                     user_idle={user_idle} fg={foreground_pid:?}"
                );
            }

            // Full inverse property: an Allow means every stage's condition
            // is genuinely false for these exact inputs.
            if verdict == Verdict::Allow {
                allowed_count += 1;
                assert!(
                    matches!(
                        level,
                        RiskLevel::Safe | RiskLevel::LowRisk | RiskLevel::ModerateRisk
                    ),
                    "iteration {i}: Allow escaped from risk level {level:?}"
                );
                assert_ne!(ctx.foreground_pid, Some(snap.pid));
                let busy = snap
                    .cpu_percent
                    .is_some_and(|c| c > PROCESS_IDLE_CPU_THRESHOLD_PERCENT);
                let grace = SAFETY_USER_ACTIVE_GRACE_SECS * MILLIS_PER_SEC;
                assert!(!(ctx.user_idle_millis < grace && busy));
                if let Some(mode) = exclusion_mode {
                    // Allow survives a blocking mode only when no path could
                    // match it.
                    assert!(
                        !mode.blocks_optimization() || snap.executable_path.is_none(),
                        "iteration {i}: Allow escaped past blocking exclusion {mode:?}"
                    );
                }
                assert!(!in_cooldown);
                assert!(!reverted || snap.executable_path.is_none());
                assert!(snap.working_set_bytes.unwrap_or(0) >= ctx.min_working_set_bytes);
                let age = ctx
                    .now_millis
                    .saturating_sub(snap.start_time_ms.unwrap_or(ctx.now_millis));
                assert!(age >= ctx.min_idle_millis);
            }

            // Determinism: identical inputs, identical verdict, twice.
            assert_eq!(mgr.evaluate(&snap, &ctx), verdict, "iteration {i} flapped");
        }

        // The fuzz must actually explore both spaces, not vacuously pass.
        assert_eq!(protected_count, ITERATIONS.div_ceil(7));
        assert!(
            allowed_count > 0,
            "fuzz never produced an Allow; invariants vacuous"
        );
    }
}
