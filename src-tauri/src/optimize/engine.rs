//! Smart Optimize engine (plan P4-T3, spec Sections 11–13).
//!
//! Workflow per spec Section 12:
//!
//! ```text
//! Monitor → detect sustained pressure ≥30s HIGH+ → identify candidates
//! → SafetyManager excludes protected → exclude foreground → exclude recently-active
//! → apply user exclusions → rank → trim ONE AT A TIME → measure T+0/T+10/T+30
//! → stop as soon as pressure improves one level
//! ```
//!
//! Sustained-pressure evidence is an injected recent `(timestamp, level)` ring
//! managed in `lib.rs` and fed by the sampler each memory tick. The engine
//! is otherwise pure over its injected seams: `SystemProvider`,
//! `SafetyManager`, `BeforeAfterAnalyzer` factory, `JsonFileCooldownTracker`,
//! `GlobalCooldown`, `IdleTracker` snapshot, and the concrete
//! `ExclusionStore`. Every decision flows through `evaluate_for_entry_point`
//! with `EntryPoint::Smart` — the ONE gate route.
//!
//! Time is injected via `SmartContext::now_millis`; no `SystemClock` read
//! inside the run except where the analyzer's own clock/sleeper drives the
//! T+30 window. That keeps the whole workflow deterministic under a virtual
//! clock in tests.
//!
//! # Seams under test (pre-agreed checkpoint, plan P4-T3 protocol)
//!
//! 1. `SystemProvider` seam — `memory_snapshot`, `enumerate_processes`,
//!    `foreground_pid` / `user_idle_millis`, `trim_working_set` (via analyzer),
//!    and `process_detail` (via analyzer). Mock + custom providers drive
//!    early-stop, not-triggered, and busy scenarios.
//! 2. `SafetyManager` seam via `evaluate_for_entry_point(Smart)` — every
//!    candidate gated; protected / foreground / cooldown / excluded /
//!    recently-reverted / below-threshold / unknown all map to skip rows with
//!    distinct labels.
//! 3. `candidates::rank_candidates` seam — working-set / idle / CPU / risk /
//!    revert demotion ordering; large idle background outranks small active.
//! 4. `BeforeAfterAnalyzer` seam via `AnalyzerFactory` — T+0/T+10/T+30 timeline,
//!    REVERTED vs SUSTAINED verdict, and shared `RevertHistory` for the gate.
//! 5. `JsonFileCooldownTracker` (per-process 5 min) + `GlobalCooldown` (10 min + 60 s freeze)
//!    — run-level `Busy` structured value, per-process `COOLDOWN` skips.
//! 6. Sustained-pressure ring — ≥30 s continuous HIGH+ required, else
//!    `NotTriggered{current, needed}`.
//! 7. `ExclusionStore` seam through `EntryPoint::Smart` — `NeverOptimize` /
//!    `Ignore` block, `AlwaysWhenIdle` preference surfaces in ranking only.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;

use parking_lot::Mutex as ParkingMutex;
use serde::Serialize;
use thiserror::Error;

use crate::intelligence::candidates::{rank_candidates, RankingDeps};
use crate::intelligence::pressure::{classify, inputs_from_snapshot, PressureLevel};
pub use crate::intelligence::pressure::{PressureRing, PressureSample};
use crate::intelligence::thresholds::{
    ANALYZER_MIN_SUSTAINED_RECOVERY_BYTES, CANDIDATE_MAX_CANDIDATES,
    SMART_OPTIMIZE_SUSTAINED_PRESSURE_SECS,
};
use crate::monitor::idle::IdleTracker;
use crate::optimize::analyzer::{AnalyzerError, BeforeAfterAnalyzer, TrimResult};
use crate::optimize::cooldown::{GlobalCooldown, JsonFileCooldownTracker};
use crate::optimize::entry::{evaluate_for_entry_point, EntryPoint};
use crate::optimize::manual::{
    MemoryReadingDto, OptimizationReportDto, OptimizedProcessDto, SkippedProcessDto, TimelineDto,
};
use crate::optimize::safety::{DenyReason, OptimizeContext, SafetyManager, Verdict};
use crate::persistence::exclusions::ExclusionStore;
use crate::platform::error::ProviderError;
use crate::platform::types::{MemorySnapshot, ProcessSnapshot};
use crate::platform::SystemProvider;

const MILLIS_PER_SEC: u64 = 1000;

/// Push one pressure sample into the managed ring, pruning old entries.
///
/// Keeps at most ~60 s of history (plus slack) and caps at 120 entries so
/// the ring never leaks.
pub fn push_pressure_sample(
    ring: &ParkingMutex<VecDeque<PressureSample>>,
    ts_millis: u64,
    level: PressureLevel,
) {
    let mut guard = ring.lock();
    guard.push_back((ts_millis, level));
    let cutoff = ts_millis.saturating_sub(60_000);
    while guard
        .front()
        .is_some_and(|(front_ts, _)| *front_ts < cutoff)
    {
        guard.pop_front();
    }
    while guard.len() > 120 {
        guard.pop_front();
    }
}

/// Whether the recent ring shows ≥ `required_secs` continuous HIGH+ ending at `now`.
///
/// Returns `(is_sustained, current_level, sustained_secs)` where
/// `sustained_secs` is the achieved continuous HIGH duration (floor seconds).
/// The `current_level` is the last observed level (or `Normal` when the ring
/// is empty) — the value surfaced in `NotTriggered.current`.
pub fn is_sustained_high(
    samples: &[(u64, PressureLevel)],
    now_millis: u64,
    required_secs: u64,
) -> (bool, PressureLevel, u64) {
    if samples.is_empty() {
        return (false, PressureLevel::Normal, 0);
    }
    // Last observed level is the current pressure.
    let current = samples
        .last()
        .map(|(_, lvl)| *lvl)
        .unwrap_or(PressureLevel::Normal);
    if current < PressureLevel::High {
        return (false, current, 0);
    }
    // Walk backwards to find the earliest timestamp in the continuous HIGH+ tail.
    let mut earliest: Option<u64> = None;
    for (ts, lvl) in samples.iter().rev() {
        if *lvl < PressureLevel::High {
            break;
        }
        earliest = Some(*ts);
    }
    let Some(earliest_ts) = earliest else {
        return (false, current, 0);
    };
    let sustained_millis = now_millis.saturating_sub(earliest_ts);
    let sustained_secs = sustained_millis / MILLIS_PER_SEC;
    let required_millis = required_secs * MILLIS_PER_SEC;
    let is_sustained = sustained_millis >= required_millis;
    (is_sustained, current, sustained_secs)
}

// ── Context & outcome ────────────────────────────────────────────────────────

/// Inputs for one Smart Optimize run — everything the engine reads besides the
/// provider's live process list and memory snapshots.
///
/// The `recent_samples` slice is a clone of the managed pressure ring at call
/// time (ordered oldest → newest). `now_millis` / `foreground_pid` /
/// `user_idle_millis` come from the caller (command layer) so the run stays
/// deterministic under a virtual clock in tests.
#[derive(Debug, Clone)]
pub struct SmartContext {
    pub now_millis: u64,
    pub foreground_pid: Option<u32>,
    pub user_idle_millis: u64,
    pub recent_samples: Vec<PressureSample>,
}

/// Structured outcome of a Smart Optimize request — mirrors `ManualRunOutcome`
/// but adds the sustained-pressure gate and the early-stop flag.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum SmartOutcome {
    /// Global cooldown / post-run freeze still active — a status, not an error.
    #[serde(rename = "busy")]
    Busy {
        reason: String,
        retry_after_secs: u64,
    },
    /// System not under sustained HIGH+ pressure — nothing to optimize.
    #[serde(rename = "notTriggered")]
    NotTriggered {
        current: String,
        needed: String,
        sustained_secs: u64,
        required_secs: u64,
    },
    /// The run ran (maybe zero candidates, maybe early-stop) — transparent receipt.
    #[serde(rename = "report")]
    Complete {
        report: OptimizationReportDto,
        stopped_early: bool,
    },
}

/// Wholesale failure of a Smart run — only when the system-wide readings
/// themselves are unusable. Per-candidate failures become `skipped` rows.
#[derive(Debug, Error)]
pub enum SmartError {
    #[error("memory snapshot failed during smart optimization: {0}")]
    Snapshot(#[from] ProviderError),
    #[error("process enumeration failed during smart optimization: {0}")]
    Enumerate(ProviderError),
}

// ── Engine ───────────────────────────────────────────────────────────────────

/// Analyzer source: one fresh `BeforeAfterAnalyzer` per measured trim.
pub type AnalyzerFactory = Arc<dyn Fn() -> BeforeAfterAnalyzer + Send + Sync>;

/// The Smart Optimize workflow (spec Section 12). See module docs.
pub struct SmartEngine {
    provider: Arc<dyn SystemProvider>,
    safety: Arc<SafetyManager>,
    analyzer_factory: AnalyzerFactory,
    cooldowns: Arc<JsonFileCooldownTracker>,
    global: Arc<GlobalCooldown>,
    idle_tracker: Option<Arc<ParkingMutex<IdleTracker>>>,
    exclusion_store: Arc<ExclusionStore>,
}

impl SmartEngine {
    #[must_use]
    pub fn new(
        provider: Arc<dyn SystemProvider>,
        safety: Arc<SafetyManager>,
        analyzer_factory: AnalyzerFactory,
        cooldowns: Arc<JsonFileCooldownTracker>,
        global: Arc<GlobalCooldown>,
        idle_tracker: Option<Arc<ParkingMutex<IdleTracker>>>,
        exclusion_store: Arc<ExclusionStore>,
    ) -> Self {
        Self {
            provider,
            safety,
            analyzer_factory,
            cooldowns,
            global,
            idle_tracker,
            exclusion_store,
        }
    }

    /// Run one Smart Optimize pass.
    ///
    /// # Errors
    /// `SmartError` only when system-wide readings fail; everything
    /// per-process degrades into the report's `skipped` list. Cooldown-busy
    /// and not-triggered are structured `Ok` values.
    pub fn run(&self, ctx: &SmartContext) -> Result<SmartOutcome, SmartError> {
        // 1. Sustained-pressure gate (spec Section 12: ≥30 s HIGH+).
        let (is_sustained, current_level, sustained_secs) = is_sustained_high(
            &ctx.recent_samples,
            ctx.now_millis,
            SMART_OPTIMIZE_SUSTAINED_PRESSURE_SECS,
        );
        if !is_sustained {
            return Ok(SmartOutcome::NotTriggered {
                current: current_level.label().to_owned(),
                needed: PressureLevel::High.label().to_owned(),
                sustained_secs,
                required_secs: SMART_OPTIMIZE_SUSTAINED_PRESSURE_SECS,
            });
        }

        // 2. Run-level gate (10 min global + 60 s freeze), like ManualRunner.
        if let Err(not_ready) = self.global.begin_run(ctx.now_millis) {
            return Ok(SmartOutcome::Busy {
                reason: not_ready.reason.label().to_owned(),
                retry_after_secs: not_ready.retry_after_secs,
            });
        }
        let outcome = self.run_claimed(ctx);
        self.global.end_run(ctx.now_millis);
        outcome
    }

    fn run_claimed(&self, ctx: &SmartContext) -> Result<SmartOutcome, SmartError> {
        let before_snapshot = self.provider.memory_snapshot()?;
        let before_level = classify(&inputs_from_snapshot(&before_snapshot));
        let before = reading(&before_snapshot);

        // Enumerate once; ranking and safety both consume this list.
        let snapshots = self
            .provider
            .enumerate_processes()
            .map_err(SmartError::Enumerate)?;

        // Build ranking deps live and rank best-first.
        let deps = self.build_ranking_deps(&snapshots, ctx);
        let ranked = rank_candidates(&snapshots, &deps);
        // Map pid → snapshot for the trim loop.
        let by_pid: HashMap<u32, ProcessSnapshot> =
            snapshots.into_iter().map(|s| (s.pid, s)).collect();

        // Candidate queue in rank order, capped like manual's max.
        let queue: Vec<_> = ranked.into_iter().take(CANDIDATE_MAX_CANDIDATES).collect();

        let mut optimized = Vec::new();
        let mut skipped = Vec::new();
        let mut stopped_early = false;
        let mut final_snapshot = before_snapshot.clone();

        let optimize_ctx = OptimizeContext::from_thresholds(
            ctx.now_millis,
            ctx.foreground_pid,
            ctx.user_idle_millis,
        );

        // Surface top candidates that ranking filtered out (protected,
        // foreground, below-threshold, etc.) as skipped with distinct
        // reasons — so a protected hog that would have been ranked top
        // appears as PROTECTED rather than vanishing.
        {
            let mut top_by_ws: Vec<ProcessSnapshot> = by_pid.values().cloned().collect();
            top_by_ws.retain(|s| !s.access_denied);
            top_by_ws.sort_by(|a, b| {
                b.working_set_bytes
                    .unwrap_or(0)
                    .cmp(&a.working_set_bytes.unwrap_or(0))
                    .then_with(|| a.pid.cmp(&b.pid))
            });
            let ranked_set: HashSet<u32> = queue.iter().map(|c| c.pid).collect();
            for snap in top_by_ws.into_iter().take(CANDIDATE_MAX_CANDIDATES) {
                if ranked_set.contains(&snap.pid) {
                    continue;
                }
                if let Verdict::Deny(reason) =
                    evaluate_for_entry_point(&self.safety, EntryPoint::Smart, &snap, &optimize_ctx)
                {
                    // Only the hard ranking filters make a top candidate vanish;
                    // surface those here. Other denies (Cooldown etc.) are per-run
                    // and would only matter if the snapshot reached the loop.
                    match reason {
                        DenyReason::Protected
                        | DenyReason::HighRisk
                        | DenyReason::Unknown
                        | DenyReason::Foreground
                        | DenyReason::BelowThreshold => {
                            skipped.push(SkippedProcessDto::denied(&snap, reason));
                        }
                        _ => {}
                    }
                }
            }
        }

        for ranked_candidate in queue {
            let Some(snapshot) = by_pid.get(&ranked_candidate.pid).cloned() else {
                continue;
            };

            // The ONE gate route, with Smart entry point.
            if let Verdict::Deny(reason) =
                evaluate_for_entry_point(&self.safety, EntryPoint::Smart, &snapshot, &optimize_ctx)
            {
                skipped.push(SkippedProcessDto::denied(&snapshot, reason));
                continue;
            }

            // Gate allowed: measure pre → trim → T0/T10/T30 → verdict.
            let analysis = (self.analyzer_factory)().analyze_trimmed_process(snapshot.pid);

            if let Ok(report) = &analysis {
                self.record_cooldown(report, &snapshot, ctx);
            }

            match analysis {
                Ok(report) => optimized.push(optimized_row(&snapshot, report)),
                Err(err) => {
                    skipped.push(skipped_attempt(&snapshot, &err));
                    continue;
                }
            }

            // After each T+30 measurement, re-classify pressure from fresh snapshot.
            // Stop as soon as it improves one level (spec Section 12).
            let after_snapshot = self.provider.memory_snapshot()?;
            let after_level = classify(&inputs_from_snapshot(&after_snapshot));
            final_snapshot = after_snapshot;
            if after_level < before_level {
                stopped_early = true;
                break;
            }
        }

        let after = reading(&final_snapshot);
        // If we never entered the loop or broke early after zero trims,
        // final_snapshot is still the before snapshot — but if we trimmed at
        // least once and didn't break early, final_snapshot is the last
        // after-trim snapshot. If the loop never ran, we still want a fresh
        // after reading; fetch one more when needed.
        let after = if optimized.is_empty() && !stopped_early {
            // No trims happened but we still want an honest after reading.
            // Reuse final_snapshot only if it was updated; otherwise take a
            // fresh one (covers the "no candidates" case).
            match self.provider.memory_snapshot() {
                Ok(snap) => reading(&snap),
                Err(_) => after,
            }
        } else {
            after
        };

        let sustained_recovered_bytes =
            optimized.iter().map(|row| row.recovered_bytes).sum::<u64>();
        let honest_outcome =
            if sustained_recovered_bytes >= ANALYZER_MIN_SUSTAINED_RECOVERY_BYTES {
                "success"
            } else {
                "minimal"
            }
            .to_owned();

        Ok(SmartOutcome::Complete {
            report: OptimizationReportDto {
                before,
                after,
                optimized_count: u32::try_from(optimized.len()).unwrap_or(u32::MAX),
                optimized,
                skipped,
                sustained_recovered_bytes,
                honest_outcome,
            },
            stopped_early,
        })
    }

    fn build_ranking_deps(&self, snapshots: &[ProcessSnapshot], ctx: &SmartContext) -> RankingDeps {
        let mut risk_by_pid: HashMap<u32, crate::intelligence::risk::RiskLevel> = HashMap::new();
        for snap in snapshots {
            let lvl = self.safety.classify_risk(snap);
            risk_by_pid.insert(snap.pid, lvl);
        }

        let mut idle_millis_by_key: HashMap<(u32, u64), u64> = HashMap::new();
        if let Some(tracker) = &self.idle_tracker {
            let guard = tracker.lock();
            for snap in snapshots {
                if let Some(millis) = guard.idle_millis(snap.pid, snap.start_time_ms) {
                    idle_millis_by_key.insert((snap.pid, snap.start_time_ms.unwrap_or(0)), millis);
                }
            }
        }

        let mut reverted_count_by_path: HashMap<String, u32> = HashMap::new();
        for snap in snapshots {
            if let Some(path) = snap.executable_path.as_deref() {
                if self.safety.is_recently_reverted(path, ctx.now_millis) {
                    reverted_count_by_path.insert(path.to_owned(), 1);
                }
            }
        }

        let mut always_when_idle_paths: HashSet<String> = HashSet::new();
        for entry in self.exclusion_store.list().iter() {
            if entry.mode == crate::optimize::safety::ExclusionMode::AlwaysWhenIdle {
                always_when_idle_paths.insert(entry.path.clone());
            }
        }

        RankingDeps {
            risk_by_pid,
            idle_millis_by_key,
            reverted_count_by_path,
            always_when_idle_paths,
            growth_slope_mb_per_min_by_pid: HashMap::new(),
            foreground_pid: ctx.foreground_pid,
        }
    }

    fn record_cooldown(
        &self,
        report: &crate::optimize::analyzer::AnalysisReport,
        candidate: &ProcessSnapshot,
        ctx: &SmartContext,
    ) {
        if let Some(path) = report.exe_path.as_deref() {
            if let Err(err) = self.cooldowns.record_optimized(
                path,
                candidate.pid,
                candidate.start_time_ms,
                ctx.now_millis,
            ) {
                tracing::warn!(
                    pid = candidate.pid,
                    ?err,
                    "smart cooldown persistence failed; window holds in memory only"
                );
            }
        }
    }
}

// ── Helpers (mirroring manual.rs honesty) ───────────────────────────────────

fn reading(snapshot: &MemorySnapshot) -> MemoryReadingDto {
    MemoryReadingDto {
        available_bytes: snapshot.available_physical_bytes,
        commit_bytes: snapshot.commit_usage_bytes,
        pressure: classify(&inputs_from_snapshot(snapshot)).label().to_owned(),
    }
}

fn optimized_row(
    candidate: &ProcessSnapshot,
    report: crate::optimize::analyzer::AnalysisReport,
) -> OptimizedProcessDto {
    let (outcome, recovered_bytes) = match report.result {
        TrimResult::Reverted => (String::from("REVERTED"), 0),
        TrimResult::Sustained { recovered_bytes } => (String::from("SUSTAINED"), recovered_bytes),
    };
    OptimizedProcessDto {
        pid: report.pid,
        name: candidate.name.clone(),
        executable_path: report.exe_path,
        outcome,
        recovered_bytes,
        timeline: TimelineDto {
            pre: report.timeline.pre,
            t0: report.timeline.t0,
            t10: report.timeline.t10,
            t30: report.timeline.t30,
        },
    }
}

fn skipped_attempt(candidate: &ProcessSnapshot, err: &AnalyzerError) -> SkippedProcessDto {
    let (reason, detail) = match err {
        AnalyzerError::Provider(e) => (
            provider_error_label(e),
            "Process exited during optimization".to_owned(),
        ),
        AnalyzerError::TrimNotApplied { reason: e, .. } => {
            (provider_error_label(e), "The trim did not apply".to_owned())
        }
        AnalyzerError::Unmeasurable { .. } => (
            "UNMEASURABLE".to_owned(),
            "Working set could not be measured".to_owned(),
        ),
        AnalyzerError::Persist(e) => (
            "HISTORY_WRITE_FAILED".to_owned(),
            format!("Revert note could not be saved: {e}"),
        ),
    };
    SkippedProcessDto {
        pid: candidate.pid,
        name: candidate.name.clone(),
        reason,
        detail,
    }
}

fn provider_error_label(err: &ProviderError) -> String {
    match err {
        ProviderError::AccessDenied => "ACCESS_DENIED".into(),
        ProviderError::ProcessGone => "PROCESS_GONE".into(),
        ProviderError::InvalidHandle => "INVALID_HANDLE".into(),
        ProviderError::Unsupported => "UNSUPPORTED".into(),
        ProviderError::CounterUnavailable => "COUNTER_UNAVAILABLE".into(),
        ProviderError::Os(code) => format!("OS_{code}"),
    }
}

trait SkippedDeniedExt {
    fn denied(snapshot: &ProcessSnapshot, reason: DenyReason) -> Self;
}

impl SkippedDeniedExt for SkippedProcessDto {
    fn denied(snapshot: &ProcessSnapshot, reason: DenyReason) -> Self {
        SkippedProcessDto {
            pid: snapshot.pid,
            name: snapshot.name.clone(),
            reason: reason.label().to_owned(),
            detail: deny_detail(reason).to_owned(),
        }
    }
}

fn deny_detail(reason: DenyReason) -> &'static str {
    match reason {
        DenyReason::Protected => "Protected Windows component",
        DenyReason::HighRisk => "High-risk identity (spoof shape or untrusted)",
        DenyReason::Unknown => "Identity could not be verified",
        DenyReason::Foreground => "It is the foreground application",
        DenyReason::UserActive => "Actively using CPU while you are present",
        DenyReason::Excluded => "Excluded by your settings",
        DenyReason::Cooldown => "Optimized recently — cooling down",
        DenyReason::RecentlyReverted => "Reverted after a recent trim",
        DenyReason::BelowThreshold => "Insufficient memory or idle history",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::path::PathBuf;
    use std::sync::Arc;

    use crate::clock::{ManualClock, StepSleeper};
    use crate::intelligence::risk::RiskLevel;
    use crate::optimize::analyzer::{InMemoryRevertHistory, RevertHistoryStore};
    use crate::optimize::cooldown::{GlobalCooldown, JsonFileCooldownTracker};
    use crate::optimize::safety::{ExclusionSet, RevertHistory, RiskSource};
    use crate::platform::mock::{MockProvider, RawFixture};
    use crate::platform::types::{MemorySnapshot, ProcessSnapshot, SystemInfo, TrimOutcome};
    use crate::platform::SystemProvider;

    const NOW: u64 = 1_700_001_000_000;
    const SLACK_PATH: &str = r"C:\Users\Test\AppData\Local\slack\slack.exe";

    fn temp_json(tag: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "sefiram_p4t3_{tag}_{}_{}.json",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.subsec_nanos())
                .unwrap_or(0)
        ))
    }

    struct PermissiveRisk;
    impl RiskSource for PermissiveRisk {
        fn classify(&self, _s: &ProcessSnapshot) -> RiskLevel {
            RiskLevel::LowRisk
        }
    }

    struct ProtectedTopRisk;
    impl RiskSource for ProtectedTopRisk {
        fn classify(&self, snapshot: &ProcessSnapshot) -> RiskLevel {
            if snapshot.pid == 7200 {
                RiskLevel::Protected
            } else {
                RiskLevel::LowRisk
            }
        }
    }

    fn high_snapshot() -> MemorySnapshot {
        MemorySnapshot {
            total_physical_bytes: 17_179_869_184,
            used_physical_bytes: 15_032_385_536,
            available_physical_bytes: 2_147_483_648,
            free_physical_bytes: None,
            active_bytes: None,
            standby_bytes: None,
            modified_bytes: None,
            zeroed_bytes: None,
            commit_usage_bytes: 18_790_481_920,
            commit_limit_bytes: 25_769_803_776,
            commit_percentage: Some(72.9),
            pagefile_usage_percentage: None,
            paged_pool_bytes: None,
            nonpaged_pool_bytes: None,
            system_cache_bytes: None,
            page_faults_per_sec: None,
            hard_page_faults_per_sec: None,
        }
    }

    fn moderate_snapshot() -> MemorySnapshot {
        // Comfortable: should classify below HIGH (Normal/Low)
        MemorySnapshot {
            total_physical_bytes: 17_179_869_184,
            used_physical_bytes: 8_589_934_592,
            available_physical_bytes: 8_589_934_592,
            free_physical_bytes: None,
            active_bytes: None,
            standby_bytes: None,
            modified_bytes: None,
            zeroed_bytes: None,
            commit_usage_bytes: 10_737_418_240,
            commit_limit_bytes: 25_769_803_776,
            commit_percentage: Some(41.0),
            pagefile_usage_percentage: None,
            paged_pool_bytes: None,
            nonpaged_pool_bytes: None,
            system_cache_bytes: None,
            page_faults_per_sec: None,
            hard_page_faults_per_sec: None,
        }
    }

    fn sustained_ring(high_secs: u64) -> Vec<PressureSample> {
        let mut v = Vec::new();
        for sec in 0..high_secs {
            let ts = NOW - (high_secs - sec) * 1000;
            v.push((ts, PressureLevel::High));
        }
        // Ensure last sample at NOW is High
        v.push((NOW, PressureLevel::High));
        v
    }

    fn not_sustained_ring() -> Vec<PressureSample> {
        // Only 10s of HIGH, then Normal at end
        let mut v = Vec::new();
        for sec in 0..10 {
            v.push((NOW - (10 - sec) * 1000, PressureLevel::High));
        }
        v.push((NOW, PressureLevel::Normal));
        v
    }

    #[allow(dead_code)]
    struct Rig {
        engine: SmartEngine,
        cooldowns: Arc<JsonFileCooldownTracker>,
        reverts: Arc<InMemoryRevertHistory>,
        clock: Arc<ManualClock>,
    }

    fn rig_with_provider(
        provider: Arc<dyn SystemProvider>,
        clock: Arc<ManualClock>,
        risk: Arc<dyn RiskSource>,
        exclusions: Arc<ExclusionStore>,
    ) -> Rig {
        let cooldown_file = temp_json("cooldown");
        let cooldowns =
            Arc::new(JsonFileCooldownTracker::open(cooldown_file, NOW).expect("cooldown open"));
        let reverts: Arc<InMemoryRevertHistory> = Arc::new(InMemoryRevertHistory::new());
        let reverts_dyn: Arc<dyn RevertHistoryStore> = reverts.clone();
        // SafetyManager wiring with the same revert store the engine will read via getter
        let safety = Arc::new(crate::optimize::safety::SafetyManager::new(
            risk,
            cooldowns.clone() as Arc<dyn crate::optimize::safety::CooldownTracker>,
            exclusions.clone() as Arc<dyn ExclusionSet>,
            reverts_dyn.clone() as Arc<dyn RevertHistory>,
        ));
        let sleeper = Arc::new(StepSleeper::new(clock.clone()));
        let factory: AnalyzerFactory = {
            let provider = Arc::clone(&provider);
            let reverts = reverts_dyn.clone();
            let clock_dyn: Arc<dyn crate::clock::Clock> = clock.clone();
            let sleeper_dyn: Arc<dyn crate::clock::Sleeper> = sleeper;
            Arc::new(move || {
                crate::optimize::analyzer::BeforeAfterAnalyzer::new(
                    Arc::clone(&provider),
                    Arc::clone(&reverts),
                    Arc::clone(&clock_dyn),
                    Arc::clone(&sleeper_dyn),
                )
            })
        };
        let global = Arc::new(GlobalCooldown::new());
        let idle = Arc::new(ParkingMutex::new(IdleTracker::new()));
        // Seed idle tracker so candidates are not BelowThreshold for age?
        // For tests, snapshots have start_time 0, now is 1.7T, so age is huge >30s, so no need.
        let engine = SmartEngine::new(
            provider,
            safety,
            factory,
            cooldowns.clone(),
            global,
            Some(idle),
            exclusions,
        );
        Rig {
            engine,
            cooldowns,
            reverts,
            clock,
        }
    }

    fn pressure_high_provider_with_schedule(
        clock: &Arc<ManualClock>,
        schedules: HashMap<u32, Vec<u64>>,
    ) -> Arc<dyn SystemProvider> {
        let json = MockProvider::fixture_json("pressure_high_16gb").expect("fixture");
        let mut raw: RawFixture = serde_json::from_str(json).expect("parse");
        raw.trim_schedule.extend(schedules);
        let clock_dyn: Arc<dyn crate::clock::Clock> = clock.clone();
        Arc::new(MockProvider::from_raw_with_clock(raw, clock_dyn))
    }

    // ── Helper: provider that improves pressure after first trim ────────────────

    /// Wraps a MockProvider but upgrades memory pressure after the first trim.
    struct UpgradingProvider {
        inner: MockProvider,
        high: MemorySnapshot,
        improved: MemorySnapshot,
        trimmed: std::sync::atomic::AtomicBool,
    }

    impl UpgradingProvider {
        fn new(inner: MockProvider, high: MemorySnapshot, improved: MemorySnapshot) -> Self {
            Self {
                inner,
                high,
                improved,
                trimmed: std::sync::atomic::AtomicBool::new(false),
            }
        }
    }

    impl SystemProvider for UpgradingProvider {
        fn system_info(&self) -> Result<SystemInfo, ProviderError> {
            self.inner.system_info()
        }
        fn memory_snapshot(&self) -> Result<MemorySnapshot, ProviderError> {
            if self.trimmed.load(std::sync::atomic::Ordering::SeqCst) {
                Ok(self.improved.clone())
            } else {
                Ok(self.high.clone())
            }
        }
        fn enumerate_processes(&self) -> Result<Vec<ProcessSnapshot>, ProviderError> {
            self.inner.enumerate_processes()
        }
        fn process_detail(
            &self,
            pid: u32,
        ) -> Result<crate::platform::types::ProcessDetail, ProviderError> {
            self.inner.process_detail(pid)
        }
        fn foreground_pid(&self) -> Option<u32> {
            None
        }
        fn user_idle_millis(&self) -> u64 {
            u64::MAX
        }
        fn trim_working_set(&self, pid: u32) -> Result<TrimOutcome, ProviderError> {
            let outcome = self.inner.trim_working_set(pid)?;
            if outcome.error.is_none() {
                self.trimmed
                    .store(true, std::sync::atomic::Ordering::SeqCst);
            }
            Ok(outcome)
        }
    }

    // ── Tests ──────────────────────────────────────────────────────────────────

    #[test]
    fn sustained_gate_requires_30s_high_else_not_triggered() {
        let clock = Arc::new(ManualClock::new(NOW));
        let provider = pressure_high_provider_with_schedule(&clock, HashMap::new());
        let exclusions = Arc::new(ExclusionStore::open(temp_json("excl_notrig")).expect("open"));
        let rig = rig_with_provider(provider, clock, Arc::new(PermissiveRisk), exclusions);
        let ctx = SmartContext {
            now_millis: NOW,
            foreground_pid: None,
            user_idle_millis: u64::MAX,
            recent_samples: not_sustained_ring(),
        };
        match rig.engine.run(&ctx).expect("run ok") {
            SmartOutcome::NotTriggered {
                current,
                needed,
                sustained_secs,
                required_secs,
            } => {
                assert_eq!(current, "NORMAL");
                assert_eq!(needed, "HIGH");
                assert!(sustained_secs < required_secs);
                assert_eq!(required_secs, SMART_OPTIMIZE_SUSTAINED_PRESSURE_SECS);
            }
            other => panic!("expected NotTriggered, got {other:?}"),
        }
    }

    #[test]
    fn empty_ring_is_not_triggered() {
        let clock = Arc::new(ManualClock::new(NOW));
        let provider = pressure_high_provider_with_schedule(&clock, HashMap::new());
        let exclusions = Arc::new(ExclusionStore::open(temp_json("excl_empty")).expect("open"));
        let rig = rig_with_provider(provider, clock, Arc::new(PermissiveRisk), exclusions);
        let ctx = SmartContext {
            now_millis: NOW,
            foreground_pid: None,
            user_idle_millis: u64::MAX,
            recent_samples: Vec::new(),
        };
        assert!(matches!(
            rig.engine.run(&ctx).expect("run"),
            SmartOutcome::NotTriggered { .. }
        ));
    }

    #[test]
    fn full_workflow_stops_early_once_pressure_improves() {
        let clock = Arc::new(ManualClock::new(NOW));
        // Use pressure fixture with two big candidates.
        let schedules = HashMap::from([
            (7200_u32, vec![150_000_000, 160_000_000, 170_000_000]),
            (2420_u32, vec![80_000_000, 90_000_000, 100_000_000]),
        ]);
        let mock = {
            let json = MockProvider::fixture_json("pressure_high_16gb").expect("fixture");
            let mut raw: RawFixture = serde_json::from_str(json).expect("parse");
            raw.trim_schedule.extend(schedules);
            let clock_dyn: Arc<dyn crate::clock::Clock> = clock.clone();
            MockProvider::from_raw_with_clock(raw, clock_dyn)
        };
        let upgrading = Arc::new(UpgradingProvider::new(
            mock,
            high_snapshot(),
            moderate_snapshot(),
        ));
        let exclusions = Arc::new(ExclusionStore::open(temp_json("excl_early")).expect("open"));
        let rig = rig_with_provider(
            upgrading,
            clock.clone(),
            Arc::new(PermissiveRisk),
            exclusions,
        );

        let ctx = SmartContext {
            now_millis: NOW,
            foreground_pid: None,
            user_idle_millis: u64::MAX,
            recent_samples: sustained_ring(31),
        };
        let outcome = rig.engine.run(&ctx).expect("run");
        match outcome {
            SmartOutcome::Complete {
                report,
                stopped_early,
            } => {
                assert!(stopped_early, "must stop early once pressure improves");
                // Only one process trimmed before improvement stopped the loop.
                assert_eq!(report.optimized_count, 1, "early stop after one trim");
                // Second candidate never attempted, so not in optimized.
                assert!(!report.optimized.iter().any(|r| r.pid == 2420));
                assert_eq!(report.before.pressure, "HIGH");
                assert_eq!(report.after.pressure, "NORMAL");
            }
            other => panic!("expected Complete with early stop, got {other:?}"),
        }
        // Wall time must not include real sleeps: virtual clock advanced only by analyzer sleeps (30s per trim).
        assert_eq!(
            clock.now(),
            NOW + 30_000,
            "one trim's T30 via virtual clock"
        );
    }

    #[test]
    fn protected_never_trimmed_even_when_ranked_top() {
        let clock = Arc::new(ManualClock::new(NOW));
        // photoshop 7200 is largest WS (1.6GB) and will be ranked top, but we mark it Protected.
        let schedules = HashMap::from([
            (7200_u32, vec![150_000_000, 160_000_000, 170_000_000]),
            (2420_u32, vec![80_000_000, 90_000_000, 100_000_000]),
        ]);
        let provider = pressure_high_provider_with_schedule(&clock, schedules);
        let exclusions = Arc::new(ExclusionStore::open(temp_json("excl_prot")).expect("open"));
        let rig = rig_with_provider(provider, clock, Arc::new(ProtectedTopRisk), exclusions);
        let ctx = SmartContext {
            now_millis: NOW,
            foreground_pid: None,
            user_idle_millis: u64::MAX,
            recent_samples: sustained_ring(31),
        };
        let outcome = rig.engine.run(&ctx).expect("run");
        match outcome {
            SmartOutcome::Complete { report, .. } => {
                // Protected photoshop must not appear in optimized, must appear in skipped with PROTECTED.
                assert!(!report.optimized.iter().any(|r| r.pid == 7200));
                let skip = report
                    .skipped
                    .iter()
                    .find(|s| s.pid == 7200)
                    .expect("protected pid must be in skipped");
                assert_eq!(skip.reason, "PROTECTED");
                // The next candidate (2420) was trimmed.
                assert!(report.optimized.iter().any(|r| r.pid == 2420));
            }
            other => panic!("expected Complete, got {other:?}"),
        }
    }

    #[test]
    fn skips_carry_distinct_reasons_and_exclusions_respected() {
        let clock = Arc::new(ManualClock::new(NOW));
        let schedules = HashMap::from([(7200_u32, vec![150_000_000, 160_000_000, 170_000_000])]);
        let provider = pressure_high_provider_with_schedule(&clock, schedules);
        let excl_path = temp_json("excl_reason");
        let store = ExclusionStore::open(excl_path.clone()).expect("open");
        store
            .set_mode(
                SLACK_PATH,
                crate::optimize::safety::ExclusionMode::NeverOptimize,
            )
            .expect("exclude slack");
        let store = Arc::new(store);
        let rig = rig_with_provider(provider, clock, Arc::new(PermissiveRisk), store);

        // Build a context where slack would be a candidate but is excluded via Smart entry point.
        let ctx = SmartContext {
            now_millis: NOW,
            foreground_pid: None,
            user_idle_millis: u64::MAX,
            recent_samples: sustained_ring(31),
        };
        let outcome = rig.engine.run(&ctx).expect("run");
        match outcome {
            SmartOutcome::Complete { report, .. } => {
                // Slack 5120 should be skipped with EXCLUDED via Smart gate.
                let slack_skip = report.skipped.iter().find(|s| s.pid == 5120);
                assert!(slack_skip.is_some(), "slack should be skipped");
                assert_eq!(slack_skip.unwrap().reason, "EXCLUDED");
                // All skip reasons distinct where applicable? Check at least protected vs excluded differ.
                // And ensure skips carry detail strings.
                for skip in &report.skipped {
                    assert!(!skip.detail.is_empty());
                    assert!(!skip.reason.is_empty());
                }
            }
            other => panic!("expected Complete, got {other:?}"),
        }
        let _ = std::fs::remove_file(&excl_path);
    }

    #[test]
    fn global_busy_is_structured_value_not_error() {
        let clock = Arc::new(ManualClock::new(NOW));
        let provider = pressure_high_provider_with_schedule(&clock, HashMap::new());
        let exclusions = Arc::new(ExclusionStore::open(temp_json("excl_busy")).expect("open"));
        let rig = rig_with_provider(
            provider,
            clock.clone(),
            Arc::new(PermissiveRisk),
            exclusions,
        );
        let ctx = SmartContext {
            now_millis: NOW,
            foreground_pid: None,
            user_idle_millis: u64::MAX,
            recent_samples: sustained_ring(31),
        };
        // First run claims global slot.
        let first = rig.engine.run(&ctx).expect("first run");
        assert!(matches!(first, SmartOutcome::Complete { .. }));
        // Immediate second run with +1s should be Busy.
        let ctx2 = SmartContext {
            now_millis: NOW + 1_000,
            foreground_pid: None,
            user_idle_millis: u64::MAX,
            recent_samples: sustained_ring(31),
        };
        match rig.engine.run(&ctx2).expect("second run") {
            SmartOutcome::Busy {
                reason,
                retry_after_secs,
            } => {
                assert_eq!(reason, "GLOBAL_COOLDOWN");
                assert_eq!(retry_after_secs, 599);
            }
            other => panic!("expected Busy, got {other:?}"),
        }
        // Ensure the busy run did not record extra cooldowns.
        assert!(rig.cooldowns.is_in_cooldown(
            r"C:\Program Files\Adobe\Adobe Photoshop 2024\Photoshop.exe",
            NOW
        ));
    }

    #[test]
    fn per_process_cooldown_causes_skip_on_second_smart_run() {
        let clock = Arc::new(ManualClock::new(NOW));
        let schedules = HashMap::from([(7200_u32, vec![150_000_000, 160_000_000, 170_000_000])]);
        let provider = pressure_high_provider_with_schedule(&clock, schedules);
        let exclusions = Arc::new(ExclusionStore::open(temp_json("excl_cd")).expect("open"));
        let rig = rig_with_provider(
            provider.clone(),
            clock.clone(),
            Arc::new(PermissiveRisk),
            Arc::clone(&exclusions),
        );
        let ctx = SmartContext {
            now_millis: NOW,
            foreground_pid: None,
            user_idle_millis: u64::MAX,
            recent_samples: sustained_ring(31),
        };
        // First run trims photoshop 7200 and records per-process cooldown.
        let first = rig.engine.run(&ctx).expect("first");
        assert!(matches!(first, SmartOutcome::Complete { .. }));
        // Per-process window is 5 min; at NOW+100s it must still be cooling.
        let inside = NOW + 100_000;
        assert!(rig.cooldowns.is_in_cooldown(
            r"C:\Program Files\Adobe\Adobe Photoshop 2024\Photoshop.exe",
            inside
        ));
        // Global is still active at +100s (10 min window), so a second run
        // through the same engine would be Busy — not the per-process skip.
        // To surface the per-process skip, drive a fresh engine that shares
        // the same cooldown store but has a fresh global (simulating SefiRAM
        // restart where the per-process file survives but the run-scoped global
        // does not).
        let fresh_global = Arc::new(GlobalCooldown::new());
        let fresh_reverts = Arc::new(InMemoryRevertHistory::new());
        let fresh_safety = Arc::new(crate::optimize::safety::SafetyManager::new(
            Arc::new(PermissiveRisk),
            Arc::clone(&rig.cooldowns) as Arc<dyn crate::optimize::safety::CooldownTracker>,
            Arc::clone(&exclusions) as Arc<dyn crate::optimize::safety::ExclusionSet>,
            fresh_reverts.clone() as Arc<dyn crate::optimize::safety::RevertHistory>,
        ));
        let sleeper = Arc::new(StepSleeper::new(clock.clone()));
        let factory: AnalyzerFactory = {
            let provider = Arc::clone(&provider);
            let reverts: Arc<dyn crate::optimize::analyzer::RevertHistoryStore> = fresh_reverts;
            let clock_dyn: Arc<dyn crate::clock::Clock> = clock.clone();
            let sleeper_dyn: Arc<dyn crate::clock::Sleeper> = sleeper;
            Arc::new(move || {
                crate::optimize::analyzer::BeforeAfterAnalyzer::new(
                    Arc::clone(&provider),
                    Arc::clone(&reverts),
                    Arc::clone(&clock_dyn),
                    Arc::clone(&sleeper_dyn),
                )
            })
        };
        let idle = Arc::new(ParkingMutex::new(IdleTracker::new()));
        let fresh_engine = SmartEngine::new(
            provider,
            fresh_safety,
            factory,
            Arc::clone(&rig.cooldowns),
            fresh_global,
            Some(idle),
            exclusions,
        );
        let later_ring: Vec<PressureSample> = (0..31)
            .map(|sec| (inside - (31 - sec) * 1000, PressureLevel::High))
            .collect::<Vec<_>>()
            .into_iter()
            .chain(std::iter::once((inside, PressureLevel::High)))
            .collect();
        let ctx2 = SmartContext {
            now_millis: inside,
            foreground_pid: None,
            user_idle_millis: u64::MAX,
            recent_samples: later_ring,
        };
        match fresh_engine.run(&ctx2).expect("second") {
            SmartOutcome::Complete { report, .. } => {
                // Photoshop now on cooldown → should be skipped with COOLDOWN.
                let skip = report.skipped.iter().find(|s| s.pid == 7200);
                assert!(skip.is_some(), "cooldown must surface as skipped");
                assert_eq!(skip.unwrap().reason, "COOLDOWN");
            }
            other => panic!("expected Complete with cooldown skip, got {other:?}"),
        }
    }

    #[test]
    fn pressure_ring_helper_prunes_and_detects_sustained() {
        let ring = Arc::new(ParkingMutex::new(VecDeque::new()));
        let base = NOW;
        // Push 35s of High
        for sec in 0..35 {
            push_pressure_sample(&ring, base - (35 - sec) * 1000, PressureLevel::High);
        }
        let samples: Vec<PressureSample> = ring.lock().iter().copied().collect();
        let (ok, lvl, secs) = is_sustained_high(&samples, base, 30);
        assert!(ok);
        assert_eq!(lvl, PressureLevel::High);
        assert!(secs >= 30);
        // Now push a Normal that breaks the tail
        push_pressure_sample(&ring, base + 1000, PressureLevel::Normal);
        let samples: Vec<PressureSample> = ring.lock().iter().copied().collect();
        let (ok2, lvl2, _) = is_sustained_high(&samples, base + 1000, 30);
        assert!(!ok2);
        assert_eq!(lvl2, PressureLevel::Normal);
    }

    #[test]
    fn smart_outcome_wire_is_camel_case() -> Result<(), serde_json::Error> {
        let busy = serde_json::to_string(&SmartOutcome::Busy {
            reason: "GLOBAL_COOLDOWN".into(),
            retry_after_secs: 42,
        })?;
        assert!(busy.contains("\"kind\":\"busy\""), "{busy}");
        assert!(busy.contains("\"reason\":\"GLOBAL_COOLDOWN\""), "{busy}");
        assert!(busy.contains("\"retryAfterSecs\":42"), "{busy}");

        let nt = serde_json::to_string(&SmartOutcome::NotTriggered {
            current: "NORMAL".into(),
            needed: "HIGH".into(),
            sustained_secs: 5,
            required_secs: 30,
        })?;
        assert!(nt.contains("\"kind\":\"notTriggered\""), "{nt}");
        assert!(nt.contains("\"current\":\"NORMAL\""), "{nt}");
        assert!(nt.contains("\"needed\":\"HIGH\""), "{nt}");

        let report = OptimizationReportDto {
            before: MemoryReadingDto {
                available_bytes: 1,
                commit_bytes: 2,
                pressure: "HIGH".into(),
            },
            after: MemoryReadingDto {
                available_bytes: 3,
                commit_bytes: 4,
                pressure: "NORMAL".into(),
            },
            optimized_count: 1,
            optimized: vec![],
            skipped: vec![],
            sustained_recovered_bytes: 0,
            honest_outcome: String::from("minimal"),
        };
        let complete = serde_json::to_string(&SmartOutcome::Complete {
            report,
            stopped_early: true,
        })?;
        assert!(complete.contains("\"kind\":\"report\""), "{complete}");
        assert!(complete.contains("\"stoppedEarly\":true"), "{complete}");
        Ok(())
    }
}
