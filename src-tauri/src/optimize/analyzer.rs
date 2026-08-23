//! Before/after working-set analyzer (plan P3-T3, spec Section 11).
//!
//! Spec Section 11 is the honest trimming story: soft-fault refault is the
//! NORM, so a trim only counts if the memory stays released. This module owns
//! that judgment. It takes one gated trim (the gate verdict came from
//! [`SafetyManager`](crate::optimize::SafetyManager)), measures the target's
//! working set at T+0, T+10 s and T+30 s, classifies:
//!
//! * [`TrimResult::Reverted`] — T+30 s working set is back to **at least**
//!   [`ANALYZER_REVERT_THRESHOLD_RATIO`] (80%, inclusive edge) of the
//!   pre-trim baseline. Reported honestly as "did not hold".
//! * [`TrimResult::Sustained`]` { recovered_bytes }` — the release held;
//!   `recovered_bytes = pre − t30` is the delta actually kept.
//!
//! …and persists every `Reverted` verdict per **executable path** so the gate
//! (`DenyReason::RecentlyReverted`) and candidate ranking (P4-T2 penalties)
//! can de-prioritize hopeless targets. Persistence goes through
//! [`RevertHistoryStore`], whose read side is the P3-T1
//! [`RevertHistory`](crate::optimize::safety::RevertHistory) seam — the same
//! trait object a `SafetyManager` consumes, so analyzer output flows into the
//! gate unchanged.
//!
//! # Time is injected
//!
//! All waiting runs through the [`Clock`] / [`Sleeper`] traits
//! ([`crate::clock`]). Production wires `SystemClock` + `ThreadSleeper`; tests
//! wire `ManualClock` + `StepSleeper`, which fast-forward instantly — no unit
//! test here ever really sleeps, and the mock provider shares the same clock,
//! so whole revert/sustain stories run deterministically end-to-end through
//! the provider seam.
//!
//! # Honoring the measurement rules
//!
//! * Every sample comes from [`SystemProvider::process_detail`] — the same
//!   documented source enumeration and trim receipts use, so numbers cannot
//!   disagree between table rows, receipts, and verdicts.
//! * An absent or zero working set anywhere on the timeline is
//!   [`AnalyzerError::Unmeasurable`]: never fabricated as 0, which would
//!   silently manufacture a fake recovery delta.
//! * Refused trims (access denied / process gone — normal outcomes since
//!   P3-T2) surface as [`AnalyzerError::TrimNotApplied`]; the analyzer only
//!   judges trims that actually ran.
//! * The classification compares `t30 >= ratio × pre` in f64; the mandated
//!   boundary cases use a 1 GB baseline where `0.8 × 1e9` rounds to exactly
//!   `800_000_000.0`, so "exactly 80% → REVERTED" holds bit-exactly (pinned
//!   by test).

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use parking_lot::Mutex as ParkingMutex;
use thiserror::Error;

use crate::clock::{Clock, Sleeper};
use crate::intelligence::thresholds::{
    ANALYZER_REVERT_THRESHOLD_RATIO, ANALYZER_T0_SECS, ANALYZER_T10_SECS, ANALYZER_T30_SECS,
    COOLDOWN_REVERT_HISTORY_TTL_SECS,
};
use crate::optimize::safety::RevertHistory;
use crate::platform::error::ProviderError;
use crate::platform::SystemProvider;

/// Millis per second — private unit-conversion helper only (growth.rs /
/// safety.rs precedent); thresholds constants stay in their seconds domain.
const MILLIS_PER_SEC: u64 = 1000;

// ── Results ──────────────────────────────────────────────────────────────────

/// Working set of one analyzed process at the four mandated points.
///
/// All bytes, straight from `process_detail` reads — never estimated or
/// interpolated (spec Section 6 honesty rule).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WorkingSetTimeline {
    /// Pre-trim baseline (before the trim call).
    pub pre: u64,
    /// Immediately after the trim (offset [`ANALYZER_T0_SECS`]).
    ///
    /// [`ANALYZER_T0_SECS`]: crate::intelligence::thresholds::ANALYZER_T0_SECS
    pub t0: u64,
    /// At [`ANALYZER_T10_SECS`].
    ///
    /// [`ANALYZER_T10_SECS`]: crate::intelligence::thresholds::ANALYZER_T10_SECS
    pub t10: u64,
    /// At [`ANALYZER_T30_SECS`] — the verdict point.
    ///
    /// [`ANALYZER_T30_SECS`]: crate::intelligence::thresholds::ANALYZER_T30_SECS
    pub t30: u64,
}

/// Verdict for one analyzed trim (spec Section 11 vocabulary).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrimResult {
    /// T+30 s working set returned to ≥ 80% of the pre-trim baseline — the
    /// trim did not hold. Headlined as a revert, never as success.
    Reverted,
    /// The release held; `recovered_bytes = pre − t30` is what stayed free.
    Sustained {
        /// Bytes still unreclaimed-by-refault at T+30 s (never negative;
        /// saturating subtraction absorbs any transient overshoot).
        recovered_bytes: u64,
    },
}

impl TrimResult {
    /// Uppercase wire/display label mirroring `DenyReason::label` style.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            TrimResult::Reverted => "REVERTED",
            TrimResult::Sustained { .. } => "SUSTAINED",
        }
    }
}

/// Everything one analysis produced, ready for the report layer (P3-T6/P4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnalysisReport {
    /// Analyzed process id.
    pub pid: u32,
    /// Executable path captured from the pre-trim detail read; `None` means
    /// the OS never resolved one, so a `Reverted` verdict had nothing to be
    /// persisted against (still reported honestly).
    pub exe_path: Option<String>,
    /// The four measurements backing the verdict.
    pub timeline: WorkingSetTimeline,
    /// The verdict itself.
    pub result: TrimResult,
}

// ── Errors ───────────────────────────────────────────────────────────────────

/// Failure taxonomy of the analyzer. Measurement refusals are typed so the
/// engine can distinguish "we could not judge" from "judged: bad".
#[derive(Debug, Error)]
pub enum AnalyzerError {
    /// Provider failure OUTSIDE the trim window itself: e.g. the target
    /// vanished before the baseline read, so no trim was ever attempted.
    /// Refusals observed at/after the trim normalize into
    /// [`AnalyzerError::TrimNotApplied`] instead.
    #[error("provider failure during analysis: {0}")]
    Provider(#[from] ProviderError),
    /// The trim never applied, so there is nothing to measure: access denied
    /// or process gone, recorded as normal outcomes by the primitive (P3-T2).
    #[error("trim not applied to pid {pid}: {reason}")]
    TrimNotApplied {
        /// Target process id.
        pid: u32,
        /// Why the primitive refused, verbatim from the provider seam.
        reason: ProviderError,
    },
    /// A required working-set reading was absent or zero. Honest refusal:
    /// judging an unmeasurable process would fabricate either success or
    /// failure.
    #[error("working set unmeasurable for pid {pid}")]
    Unmeasurable {
        /// Target process id.
        pid: u32,
    },
    /// The verdict was reached but its durable revert note could not be
    /// written; callers must not claim de-prioritization took effect.
    #[error("revert history persistence failed: {0}")]
    Persist(#[from] RevertStoreError),
}

/// Persistence-layer failure taxonomy for revert histories.
#[derive(Debug, Error)]
pub enum RevertStoreError {
    /// Filesystem I/O failed.
    #[error("revert history io failed: {0}")]
    Io(#[from] std::io::Error),
    /// Serialization of the store contents failed.
    #[error("revert history serialization failed: {0}")]
    Serialize(#[from] serde_json::Error),
    /// An existing history file could not be parsed — fail loudly instead of
    /// silently discarding prior revert knowledge (history.rs precedent).
    #[error("revert history file unreadable: {0}")]
    Corrupt(String),
}

// ── Revert-history stores ────────────────────────────────────────────────────

/// Write side of revert bookkeeping (spec Section 11: record per executable
/// path for de-prioritization). Read side is the existing P3-T1
/// [`RevertHistory`] seam; both store implementations below satisfy the pair,
/// so one `Arc` wires this analyzer AND a `SafetyManager` simultaneously.
///
/// [`RevertHistory`]: crate::optimize::safety::RevertHistory
pub trait RevertHistoryStore: RevertHistory {
    /// Record that `exe_path` was classified `REVERTED` at
    /// `reverted_at_millis`. Fails only when the durable implementation
    /// cannot persist — the in-memory implementation cannot.
    ///
    /// # Errors
    /// Implementation-defined; see [`RevertStoreError`].
    fn record_revert(
        &self,
        exe_path: &str,
        reverted_at_millis: u64,
    ) -> Result<(), RevertStoreError>;
}

/// Whether `reverted_at` still counts as recent at `now`.
///
/// TTL window is inclusive: exactly [`COOLDOWN_REVERT_HISTORY_TTL_SECS`]
/// old still reads as recently-reverted, one millisecond past does not.
///
/// [`COOLDOWN_REVERT_HISTORY_TTL_SECS`]: crate::intelligence::thresholds::COOLDOWN_REVERT_HISTORY_TTL_SECS
fn within_ttl(now_millis: u64, reverted_at: u64) -> bool {
    now_millis.saturating_sub(reverted_at) <= COOLDOWN_REVERT_HISTORY_TTL_SECS * MILLIS_PER_SEC
}

/// Per-path revert timestamps, oldest-first; stale entries pruned on write.
type RevertMap = HashMap<String, Vec<u64>>;

/// In-memory [`RevertHistoryStore`] — unit tests and simulation mode.
#[derive(Debug, Default)]
pub struct InMemoryRevertHistory {
    entries: ParkingMutex<RevertMap>,
}

impl InMemoryRevertHistory {
    /// Empty history.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }
}

impl RevertHistoryStore for InMemoryRevertHistory {
    fn record_revert(
        &self,
        exe_path: &str,
        reverted_at_millis: u64,
    ) -> Result<(), RevertStoreError> {
        let mut entries = self.entries.lock();
        let timestamps = entries.entry(exe_path.to_owned()).or_default();
        timestamps.retain(|at| within_ttl(reverted_at_millis, *at));
        timestamps.push(reverted_at_millis);
        Ok(())
    }
}

impl RevertHistory for InMemoryRevertHistory {
    fn recently_reverted(&self, exe_path: &str, now_millis: u64) -> bool {
        self.entries
            .lock()
            .get(exe_path)
            .and_then(|timestamps| timestamps.last().copied())
            .is_some_and(|last| within_ttl(now_millis, last))
    }
}

/// On-disk [`RevertHistoryStore`] taking a `PathBuf` — the durable shape the
/// production wiring (P4) hands to both the analyzer and the gate.
///
/// Layout: a single JSON object mapping executable path → array of revert
/// instants (epoch millis, ascending). Writes are write-through on every
/// record; the whole file is rewritten per record because histories stay
/// tiny (paths × reverts-within-24 h).
#[derive(Debug)]
pub struct JsonFileRevertHistory {
    path: PathBuf,
    entries: ParkingMutex<RevertMap>,
}

impl JsonFileRevertHistory {
    /// Open (or lazily create) the history file at `path`.
    ///
    /// A missing file starts empty (fresh install); an unparsable one fails
    /// loudly — never silently forget prior reverts.
    ///
    /// # Errors
    /// [`RevertStoreError::Io`] when the file exists but cannot be read;
    /// [`RevertStoreError::Corrupt`] when its contents do not parse.
    pub fn open(path: PathBuf) -> Result<Self, RevertStoreError> {
        match std::fs::read_to_string(&path) {
            Ok(text) => {
                let entries: RevertMap = serde_json::from_str(&text)
                    .map_err(|err| RevertStoreError::Corrupt(err.to_string()))?;
                Ok(Self {
                    path,
                    entries: ParkingMutex::new(entries),
                })
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(Self {
                path,
                entries: ParkingMutex::new(HashMap::new()),
            }),
            Err(err) => Err(err.into()),
        }
    }

    /// Rewrite the file from current state. Lock dropped first so readers
    /// never queue behind disk I/O.
    fn persist(&self, snapshot: &RevertMap) -> Result<(), RevertStoreError> {
        let text = serde_json::to_string_pretty(snapshot)?;
        std::fs::write(&self.path, text)?;
        Ok(())
    }
}

impl RevertHistoryStore for JsonFileRevertHistory {
    fn record_revert(
        &self,
        exe_path: &str,
        reverted_at_millis: u64,
    ) -> Result<(), RevertStoreError> {
        let snapshot = {
            let mut entries = self.entries.lock();
            let timestamps = entries.entry(exe_path.to_owned()).or_default();
            timestamps.retain(|at| within_ttl(reverted_at_millis, *at));
            timestamps.push(reverted_at_millis);
            entries.clone()
        };
        self.persist(&snapshot)
    }
}

impl RevertHistory for JsonFileRevertHistory {
    fn recently_reverted(&self, exe_path: &str, now_millis: u64) -> bool {
        self.entries
            .lock()
            .get(exe_path)
            .and_then(|timestamps| timestamps.last().copied())
            .is_some_and(|last| within_ttl(now_millis, last))
    }
}

// ── The analyzer ─────────────────────────────────────────────────────────────

/// Measures one trim's fate and records reverts (spec Section 11).
///
/// Construct with all four dependencies — provider, revert store, clock,
/// sleeper — and nothing else; there is no way to run an analysis without a
/// way to measure time or a place to record its verdict.
pub struct BeforeAfterAnalyzer {
    provider: Arc<dyn SystemProvider>,
    reverts: Arc<dyn RevertHistoryStore>,
    clock: Arc<dyn Clock>,
    sleeper: Arc<dyn Sleeper>,
}

impl BeforeAfterAnalyzer {
    /// Assemble an analyzer over its four seams.
    #[must_use]
    pub fn new(
        provider: Arc<dyn SystemProvider>,
        reverts: Arc<dyn RevertHistoryStore>,
        clock: Arc<dyn Clock>,
        sleeper: Arc<dyn Sleeper>,
    ) -> Self {
        Self {
            provider,
            reverts,
            clock,
            sleeper,
        }
    }

    /// The read side of this analyzer's revert store, ready to hand to a
    /// [`SafetyManager`](crate::optimize::SafetyManager) — analyzer and gate
    /// share one history by construction.
    #[must_use]
    pub fn revert_history(&self) -> Arc<dyn RevertHistory> {
        let store: Arc<dyn RevertHistoryStore> = Arc::clone(&self.reverts);
        // Trait-object upcast: every RevertHistoryStore IS a RevertHistory.
        let read: Arc<dyn RevertHistory> = store;
        read
    }

    /// Baseline → trim → T+0/T+10s/T+30s samples → verdict (+ persistence on
    /// `REVERTED`).
    ///
    /// Pure orchestration over the injected seams: no clock reads except via
    /// [`Clock`], no blocking except via [`Sleeper`], deterministic given the
    /// same provider behavior and virtual clock.
    ///
    /// # Errors
    /// See [`AnalyzerError`]. Note [`AnalyzerError::Persist`] fires only
    /// AFTER a verdict was reached and only for reverts whose executable path
    /// was resolvable — a pathless reverting process is reported `Reverted`
    /// with nothing recorded (there is no key to record under).
    pub fn analyze_trimmed_process(&self, pid: u32) -> Result<AnalysisReport, AnalyzerError> {
        // Baseline BEFORE touching the process, through the same detail seam
        // every later sample uses — table rows, receipts, and verdicts cannot
        // disagree about bytes.
        let baseline = self.provider.process_detail(pid)?;
        let exe_path = baseline.snapshot.executable_path.clone();
        let pre = measurable_ws(baseline.snapshot.working_set_bytes, pid)?;

        // The gated trim itself. Both refusal shapes from P3-T2 (call-level
        // Err and outcome-level `error`) normalize into TrimNotApplied: this
        // module judges trims that actually ran.
        let outcome = match self.provider.trim_working_set(pid) {
            Ok(outcome) => outcome,
            Err(reason) => return Err(AnalyzerError::TrimNotApplied { pid, reason }),
        };
        if let Some(reason) = outcome.error {
            return Err(AnalyzerError::TrimNotApplied { pid, reason });
        }
        // The receipt's own pre/post are NOT re-validated against `pre`/`t0`:
        // the three reads bracket the EmptyWorkingSet call and may legally
        // differ by OS jitter — that physics honesty is exactly why the
        // verdict comes from THIS timeline, never from the receipt alone.

        let t0 = self.sample_after(pid, ANALYZER_T0_SECS)?;
        let t10 = self.sample_after(pid, ANALYZER_T10_SECS.saturating_sub(ANALYZER_T0_SECS))?;
        let t30 = self.sample_after(pid, ANALYZER_T30_SECS.saturating_sub(ANALYZER_T10_SECS))?;
        let timeline = WorkingSetTimeline { pre, t0, t10, t30 };

        // Spec Section 11, inclusive edge: T+30s AT 80% of baseline counts as
        // returned → REVERTED. Cross-multiplied comparison in f64; with the
        // mandated 1 GB boundary fixture, 0.8 × 1e9 rounds to exactly
        // 800_000_000.0 so the edge is bit-exact (pinned by test). `pre > 0`
        // is guaranteed by measurable_ws, so the ratio is always defined.
        let reverted = t30 as f64 >= ANALYZER_REVERT_THRESHOLD_RATIO * pre as f64;
        let result = if reverted {
            TrimResult::Reverted
        } else {
            TrimResult::Sustained {
                recovered_bytes: pre.saturating_sub(t30),
            }
        };

        // Persist reverts per executable path (spec Section 11 de-
        // prioritization). A pathless process still reports Reverted but has
        // no key to record under — nothing is fabricated to force a write.
        if reverted {
            if let Some(path) = exe_path.as_deref() {
                self.reverts.record_revert(path, self.clock.now_millis())?;
            }
        }

        Ok(AnalysisReport {
            pid,
            exe_path,
            timeline,
            result,
        })
    }

    /// Wait `wait_secs` (already relative to the previous sample), then take
    /// one working-set reading through the standard detail seam.
    fn sample_after(&self, pid: u32, wait_secs: u64) -> Result<u64, AnalyzerError> {
        if wait_secs > 0 {
            self.sleeper.sleep(wait_secs * MILLIS_PER_SEC);
        }
        let detail = self.provider.process_detail(pid)?;
        measurable_ws(detail.snapshot.working_set_bytes, pid)
    }
}

/// Absent-or-zero readings refuse to become numbers (spec Section 6: never
/// fabricate a metric — zero would silently manufacture a fake recovery).
fn measurable_ws(bytes: Option<u64>, pid: u32) -> Result<u64, AnalyzerError> {
    bytes
        .filter(|size| *size > 0)
        .ok_or(AnalyzerError::Unmeasurable { pid })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::{ManualClock, StepSleeper};
    use crate::platform::mock::{MockProvider, RawFixture};
    use crate::platform::types::{MemorySnapshot, ProcessSnapshot, SystemInfo};

    const T0_INSTANT: u64 = 1_700_000_000_000;
    const NOTES_PID: u32 = 4200;
    const NOTES_PATH: &str = r"C:\Program Files\CoolNotes\notes.exe";

    /// Analyzer over a canned scenario with a fully virtual clock+sleeper.
    fn build_analyzer(
        provider: Arc<dyn SystemProvider>,
        clock: &Arc<ManualClock>,
        reverts: Arc<InMemoryRevertHistory>,
    ) -> (BeforeAfterAnalyzer, Arc<StepSleeper>) {
        let sleeper = Arc::new(StepSleeper::new(clock.clone()));
        let analyzer = BeforeAfterAnalyzer::new(provider, reverts, clock.clone(), sleeper.clone());
        (analyzer, sleeper)
    }

    fn mock_with_clock(scenario: &str, clock: &Arc<ManualClock>) -> MockProvider {
        // Explicit dyn binding: `Arc::clone` inferred against an
        // `Arc<dyn Clock>` parameter would demand exactly that type.
        let clock_dyn: Arc<dyn Clock> = clock.clone();
        MockProvider::from_scenario_with_clock(scenario, clock_dyn).expect("scenario fixture loads")
    }

    // ── Plan-mandated fixture scenarios (end-to-end through the seam) ────────

    #[test]
    fn trim_reverts_scenario_classifies_reverted_and_persists_path() {
        let clock = Arc::new(ManualClock::new(T0_INSTANT));
        let provider = mock_with_clock("trim_reverts", &clock);
        let reverts = Arc::new(InMemoryRevertHistory::new());
        let (analyzer, _sleeper) = build_analyzer(Arc::new(provider), &clock, reverts.clone());

        let report = match analyzer.analyze_trimmed_process(NOTES_PID) {
            Ok(r) => r,
            Err(err) => panic!("revert analysis failed: {err}"),
        };

        assert_eq!(report.pid, NOTES_PID);
        assert_eq!(report.exe_path.as_deref(), Some(NOTES_PATH));
        assert_eq!(
            report.timeline,
            WorkingSetTimeline {
                pre: 800_000_000,
                t0: 150_000_000,
                t10: 620_000_000,
                t30: 700_000_000,
            }
        );
        assert_eq!(report.result, TrimResult::Reverted);
        assert_eq!(report.result.label(), "REVERTED");

        // The verdict is durably visible through the SAME read seam the gate
        // uses (SafetyManager stage 8).
        let gate_view = analyzer.revert_history();
        assert!(gate_view.recently_reverted(NOTES_PATH, clock.now_millis()));
        assert!(reverts.recently_reverted(NOTES_PATH, clock.now_millis()));
    }

    #[test]
    fn trim_sustains_scenario_classifies_sustained_with_exact_delta() {
        let clock = Arc::new(ManualClock::new(T0_INSTANT));
        let provider = mock_with_clock("trim_sustains", &clock);
        let reverts = Arc::new(InMemoryRevertHistory::new());
        let (analyzer, _sleeper) = build_analyzer(Arc::new(provider), &clock, reverts.clone());

        let report = match analyzer.analyze_trimmed_process(NOTES_PID) {
            Ok(r) => r,
            Err(err) => panic!("sustain analysis failed: {err}"),
        };

        assert_eq!(
            report.timeline,
            WorkingSetTimeline {
                pre: 800_000_000,
                t0: 120_000_000,
                t10: 130_000_000,
                t30: 140_000_000,
            }
        );
        assert_eq!(
            report.result,
            TrimResult::Sustained {
                recovered_bytes: 660_000_000
            },
            "delta math on fixture numbers: 800M − 140M"
        );
        assert_eq!(report.result.label(), "SUSTAINED");
        // A sustained trim never writes history.
        assert!(!reverts.recently_reverted(NOTES_PATH, clock.now_millis()));
    }

    // ── Boundary pins on the inclusive 80% edge ──────────────────────────────

    fn boundary_snapshot() -> ProcessSnapshot {
        ProcessSnapshot {
            pid: 4200,
            name: "boundary.exe".into(),
            access_denied: false,
            executable_path: Some(r"C:\apps\boundary.exe".into()),
            cpu_percent: Some(0.0),
            working_set_bytes: Some(1_000_000_000),
            private_bytes: None,
            commit_bytes: None,
            peak_working_set_bytes: None,
            paged_pool_bytes: None,
            nonpaged_pool_bytes: None,
            page_fault_count: None,
            thread_count: Some(4),
            handle_count: None,
            start_time_ms: Some(T0_INSTANT),
        }
    }

    fn boundary_memory() -> MemorySnapshot {
        MemorySnapshot {
            total_physical_bytes: 17_179_869_184,
            used_physical_bytes: 13_421_772_800,
            available_physical_bytes: 3_758_096_384,
            free_physical_bytes: None,
            active_bytes: None,
            standby_bytes: None,
            modified_bytes: None,
            zeroed_bytes: None,
            commit_usage_bytes: 10_737_418_240,
            commit_limit_bytes: 25_769_803_776,
            commit_percentage: Some(41.66),
            pagefile_usage_percentage: None,
            paged_pool_bytes: None,
            nonpaged_pool_bytes: None,
            system_cache_bytes: None,
            page_faults_per_sec: None,
            hard_page_faults_per_sec: None,
        }
    }

    fn boundary_system_info() -> SystemInfo {
        SystemInfo {
            windows_version: "10.0.26200".into(),
            build_number: 26200,
            architecture: "x86_64".into(),
            total_ram_bytes: 17_179_869_184,
            cpu_model: "Intel(R) Core(TM) Ultra 7".into(),
            logical_cores: 16,
            pagefiles: Vec::new(),
            elevated: true,
        }
    }

    /// Provider whose only process has a 1 GB working set and a post-trim
    /// schedule ending at `t30_ws` — exact arithmetic for the 80% edge.
    fn boundary_provider(t30_ws: u64, clock: &Arc<ManualClock>) -> MockProvider {
        let raw = RawFixture {
            system_info: boundary_system_info(),
            memory_snapshot: boundary_memory(),
            processes: vec![boundary_snapshot()],
            foreground_pid: None,
            user_idle_millis: u64::MAX,
            trim_schedule: HashMap::from([(4200_u32, vec![100_000_000, 500_000_000, t30_ws])]),
        };
        let clock_dyn: Arc<dyn Clock> = clock.clone();
        MockProvider::from_raw_with_clock(raw, clock_dyn)
    }

    fn analyzer_over(
        provider: MockProvider,
        clock: &Arc<ManualClock>,
        reverts: Arc<InMemoryRevertHistory>,
    ) -> (BeforeAfterAnalyzer, Arc<StepSleeper>) {
        build_analyzer(Arc::new(provider), clock, reverts)
    }

    #[test]
    fn boundary_exactly_80_percent_is_reverted_inclusive_edge() {
        let clock = Arc::new(ManualClock::new(T0_INSTANT));
        let reverts = Arc::new(InMemoryRevertHistory::new());
        let (analyzer, _sleeper) = analyzer_over(
            boundary_provider(800_000_000, &clock),
            &clock,
            reverts.clone(),
        );
        let report = match analyzer.analyze_trimmed_process(4200) {
            Ok(r) => r,
            Err(err) => panic!("boundary-80 analysis failed: {err}"),
        };
        assert_eq!(
            report.result,
            TrimResult::Reverted,
            "t30 == exactly 80% of pre counts as returned (inclusive)"
        );
        assert!(reverts.recently_reverted(r"C:\apps\boundary.exe", clock.now_millis()));
    }

    #[test]
    fn boundary_one_byte_under_80_percent_is_sustained() {
        let clock = Arc::new(ManualClock::new(T0_INSTANT));
        let reverts = Arc::new(InMemoryRevertHistory::new());
        let (analyzer, _sleeper) = analyzer_over(
            boundary_provider(799_999_999, &clock),
            &clock,
            reverts.clone(),
        );
        let report = match analyzer.analyze_trimmed_process(4200) {
            Ok(r) => r,
            Err(err) => panic!("boundary-79.99 analysis failed: {err}"),
        };
        assert_eq!(
            report.result,
            TrimResult::Sustained {
                recovered_bytes: 200_000_001
            }
        );
        assert!(!reverts.recently_reverted(r"C:\apps\boundary.exe", clock.now_millis()));
    }

    #[test]
    fn boundary_79_9_percent_is_sustained() {
        let clock = Arc::new(ManualClock::new(T0_INSTANT));
        let reverts = Arc::new(InMemoryRevertHistory::new());
        let (analyzer, _sleeper) = analyzer_over(
            boundary_provider(799_000_000, &clock),
            &clock,
            reverts.clone(),
        );
        let report = match analyzer.analyze_trimmed_process(4200) {
            Ok(r) => r,
            Err(err) => panic!("boundary-79.9 analysis failed: {err}"),
        };
        assert_eq!(
            report.result,
            TrimResult::Sustained {
                recovered_bytes: 201_000_000
            }
        );
    }

    // ── No real sleeps; cadence comes from thresholds constants ─────────────

    #[test]
    fn analysis_sleeps_zero_real_time_and_requests_exact_cadence() {
        use crate::intelligence::thresholds::{
            ANALYZER_T0_SECS, ANALYZER_T10_SECS, ANALYZER_T30_SECS,
        };
        let clock = Arc::new(ManualClock::new(T0_INSTANT));
        let provider = mock_with_clock("trim_sustains", &clock);
        let reverts = Arc::new(InMemoryRevertHistory::new());
        let (analyzer, sleeper) = build_analyzer(Arc::new(provider), &clock, reverts);

        let started = std::time::Instant::now();
        let outcome = analyzer.analyze_trimmed_process(NOTES_PID);
        assert!(
            started.elapsed() < std::time::Duration::from_secs(5),
            "analysis must not really sleep through its 30 s measurement window"
        );
        assert!(
            outcome.is_ok(),
            "expected a verdict, got {:?}",
            outcome.err()
        );

        assert_eq!(
            sleeper.total_requested_millis(),
            (ANALYZER_T10_SECS - ANALYZER_T0_SECS) * MILLIS_PER_SEC
                + (ANALYZER_T30_SECS - ANALYZER_T10_SECS) * MILLIS_PER_SEC,
            "sleep requests mirror the T+0/T+10/T+30 offsets from thresholds"
        );
        assert_eq!(
            clock.now_millis(),
            T0_INSTANT + ANALYZER_T30_SECS * MILLIS_PER_SEC,
            "virtual clock advanced by exactly the measured window"
        );
    }

    // ── Honest refusals ──────────────────────────────────────────────────────

    #[test]
    fn refused_or_vanished_targets_refuse_honestly() {
        let clock = Arc::new(ManualClock::new(T0_INSTANT));
        let provider = mock_with_clock("trim_sustains", &clock);
        let reverts = Arc::new(InMemoryRevertHistory::new());
        let (analyzer, _sleeper) = build_analyzer(Arc::new(provider), &clock, reverts);

        // Unknown pid: gone before the baseline read — no trim attempted, so
        // the provider seam reports it directly.
        match analyzer.analyze_trimmed_process(999_999) {
            Err(AnalyzerError::Provider(ProviderError::ProcessGone)) => {}
            other => {
                panic!("vanished-before-baseline expected Provider(ProcessGone), got {other:?}")
            }
        }
        // …pid 0 is never valid, same honest shape…
        match analyzer.analyze_trimmed_process(0) {
            Err(AnalyzerError::Provider(ProviderError::ProcessGone)) => {}
            other => panic!("pid 0 expected Provider(ProcessGone), got {other:?}"),
        }
        // …while an inspectable-but-denied row cannot even be baselined (a
        // denied row carries no working-set metric), so the analyzer refuses
        // BEFORE acting on something it could not measure.
        match analyzer.analyze_trimmed_process(4) {
            Err(AnalyzerError::Unmeasurable { pid }) => assert_eq!(pid, 4),
            other => panic!("denied pid expected Unmeasurable refusal, got {other:?}"),
        }
    }

    /// Scripted provider: baseline reads fine, then the trim itself is
    /// refused — pinning BOTH [`AnalyzerError::TrimNotApplied`] shapes
    /// (call-level `Err` and outcome-level `error`) that static mock
    /// fixtures cannot produce.
    struct RefusingProvider {
        call_level_error: bool,
    }

    impl crate::platform::SystemProvider for RefusingProvider {
        fn system_info(&self) -> Result<crate::platform::types::SystemInfo, ProviderError> {
            Err(ProviderError::Unsupported)
        }
        fn memory_snapshot(&self) -> Result<crate::platform::types::MemorySnapshot, ProviderError> {
            Err(ProviderError::Unsupported)
        }
        fn enumerate_processes(
            &self,
        ) -> Result<Vec<crate::platform::types::ProcessSnapshot>, ProviderError> {
            Ok(Vec::new())
        }
        fn process_detail(
            &self,
            pid: u32,
        ) -> Result<crate::platform::types::ProcessDetail, ProviderError> {
            Ok(crate::platform::types::ProcessDetail {
                snapshot: crate::platform::types::ProcessSnapshot {
                    pid,
                    name: "refuses.exe".into(),
                    access_denied: false,
                    executable_path: Some(r"C:\apps\refuses.exe".into()),
                    cpu_percent: Some(0.0),
                    working_set_bytes: Some(2048),
                    private_bytes: None,
                    commit_bytes: None,
                    peak_working_set_bytes: None,
                    paged_pool_bytes: None,
                    nonpaged_pool_bytes: None,
                    page_fault_count: None,
                    thread_count: None,
                    handle_count: None,
                    start_time_ms: None,
                },
                publisher: None,
                signature_verified: None,
            })
        }
        fn foreground_pid(&self) -> Option<u32> {
            None
        }
        fn user_idle_millis(&self) -> u64 {
            u64::MAX
        }
        fn trim_working_set(
            &self,
            _pid: u32,
        ) -> Result<crate::platform::types::TrimOutcome, ProviderError> {
            if self.call_level_error {
                return Err(ProviderError::ProcessGone);
            }
            Ok(crate::platform::types::TrimOutcome {
                pre_working_set_bytes: 2048,
                post_working_set_bytes: None,
                error: Some(ProviderError::AccessDenied),
            })
        }
    }

    #[test]
    fn both_trim_refusal_shapes_normalize_to_trim_not_applied() {
        for call_level in [true, false] {
            let clock = Arc::new(ManualClock::new(T0_INSTANT));
            let reverts = Arc::new(InMemoryRevertHistory::new());
            let sleeper = Arc::new(StepSleeper::new(clock.clone()));
            let provider: Arc<dyn SystemProvider> = Arc::new(RefusingProvider {
                call_level_error: call_level,
            });
            let analyzer =
                BeforeAfterAnalyzer::new(provider, reverts, clock.clone(), sleeper.clone());
            match analyzer.analyze_trimmed_process(7777) {
                Err(AnalyzerError::TrimNotApplied { pid, reason }) => {
                    assert_eq!(pid, 7777);
                    let expected = if call_level {
                        ProviderError::ProcessGone
                    } else {
                        ProviderError::AccessDenied
                    };
                    assert_eq!(reason, expected);
                }
                other => panic!("call_level={call_level}: expected TrimNotApplied, got {other:?}"),
            }
            // No sleep and no history writes may happen for a refused trim.
            assert_eq!(sleeper.total_requested_millis(), 0);
        }
    }

    #[test]
    fn unmeasurable_working_set_refuses_instead_of_fabricating() {
        // Fixture factory: one inspectable row whose working set is `ws`,
        // scheduled so a fabricated-zero verdict would look like success.
        let fixture_with_ws = |ws: Option<u64>| RawFixture {
            system_info: boundary_system_info(),
            memory_snapshot: boundary_memory(),
            processes: vec![ProcessSnapshot {
                working_set_bytes: ws,
                ..boundary_snapshot()
            }],
            foreground_pid: None,
            user_idle_millis: u64::MAX,
            trim_schedule: HashMap::from([(4200_u32, vec![1, 2, 3])]),
        };

        let clock = Arc::new(ManualClock::new(T0_INSTANT));
        let reverts = Arc::new(InMemoryRevertHistory::new());
        let clock_dyn: Arc<dyn Clock> = clock.clone();
        let provider = MockProvider::from_raw_with_clock(fixture_with_ws(None), clock_dyn);
        let (analyzer, _sleeper) = build_analyzer(Arc::new(provider), &clock, reverts);
        match analyzer.analyze_trimmed_process(4200) {
            Err(AnalyzerError::Unmeasurable { pid }) => assert_eq!(pid, 4200),
            other => panic!("missing pre WS expected Unmeasurable, got {other:?}"),
        }

        // Zero baseline cannot express a ratio honestly either.
        let clock = Arc::new(ManualClock::new(T0_INSTANT));
        let reverts = Arc::new(InMemoryRevertHistory::new());
        let clock_dyn: Arc<dyn Clock> = clock.clone();
        let provider = MockProvider::from_raw_with_clock(fixture_with_ws(Some(0)), clock_dyn);
        let (analyzer, _sleeper) = build_analyzer(Arc::new(provider), &clock, reverts);
        match analyzer.analyze_trimmed_process(4200) {
            Err(AnalyzerError::Unmeasurable { .. }) => {}
            other => panic!("zero pre WS expected Unmeasurable, got {other:?}"),
        }
    }

    // ── Store semantics ──────────────────────────────────────────────────────

    #[test]
    fn in_memory_ttl_window_is_inclusive() {
        let store = InMemoryRevertHistory::new();
        let path = r"C:\apps\ttl.exe";
        let now = 10 * COOLDOWN_REVERT_HISTORY_TTL_SECS * MILLIS_PER_SEC;
        assert!(store.record_revert(path, now).is_ok());
        assert!(store.recently_reverted(path, now), "same instant: recent");
        assert!(
            store.recently_reverted(
                path,
                now + COOLDOWN_REVERT_HISTORY_TTL_SECS * MILLIS_PER_SEC
            ),
            "exactly one TTL old still recent (inclusive window)"
        );
        assert!(
            !store.recently_reverted(
                path,
                now + COOLDOWN_REVERT_HISTORY_TTL_SECS * MILLIS_PER_SEC + 1
            ),
            "one millisecond past the TTL expires"
        );
    }

    #[test]
    fn json_file_store_round_trips_across_reopen() {
        let path = std::env::temp_dir().join(format!(
            "sefiram_p3t3_roundtrip_{}_{}.json",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.subsec_nanos())
                .unwrap_or(0)
        ));
        let first_path = r"C:\apps\first.exe";
        let second_path = r"C:\apps\second.exe";
        let record_time = T0_INSTANT;

        {
            let store = JsonFileRevertHistory::open(path.clone()).expect("fresh open");
            assert!(store.record_revert(first_path, record_time).is_ok());
        } // dropped without explicit close: durability must already hold

        let reopened = JsonFileRevertHistory::open(path.clone()).expect("reopen");
        assert!(
            reopened.recently_reverted(first_path, record_time + MILLIS_PER_SEC),
            "record survives process restart"
        );

        // Appending for another path preserves the first entry.
        assert!(reopened.record_revert(second_path, record_time + 1).is_ok());
        drop(reopened);
        let final_store = JsonFileRevertHistory::open(path.clone()).expect("final open");
        assert!(final_store.recently_reverted(first_path, record_time + 2));
        assert!(final_store.recently_reverted(second_path, record_time + 2));

        let cleanup = std::fs::remove_file(&path);
        assert!(cleanup.is_ok(), "temp file removed");
    }

    #[test]
    fn json_file_missing_file_starts_empty_corrupt_fails_loud() {
        let fresh = std::env::temp_dir().join(format!(
            "sefiram_p3t3_fresh_{}_{}.json",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.subsec_nanos())
                .unwrap_or(0)
        ));
        let store = JsonFileRevertHistory::open(fresh.clone()).expect("missing file = empty");
        assert!(!store.recently_reverted(r"C:\anything.exe", T0_INSTANT));
        let _unused = std::fs::remove_file(&fresh);

        let corrupt = std::env::temp_dir().join(format!(
            "sefiram_p3t3_corrupt_{}_{}.json",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.subsec_nanos())
                .unwrap_or(0)
        ));
        std::fs::write(&corrupt, "{{{not json").expect("write garbage");
        match JsonFileRevertHistory::open(corrupt.clone()) {
            Err(RevertStoreError::Corrupt(_)) => {}
            other => panic!("corrupt file expected Corrupt error, got {other:?}"),
        }
        let _unused = std::fs::remove_file(&corrupt);
    }
}
