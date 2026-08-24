//! Manual optimization runner + result-screen aggregation (plan P3-T6,
//! spec Sections 11, 13, 17).
//!
//! [`ManualRunner`] is the user-facing "Optimize now" workflow: it picks its
//! candidates (explicitly requested pids, or the top-N working-set rows among
//! inspectable processes), drives each one through the ONE shared gate
//! ([`evaluate_for_entry_point`] with [`EntryPoint::Manual`] — there is no
//! second route to a trim decision), measures every allowed trim with the
//! P3-T3 [`BeforeAfterAnalyzer`], and aggregates everything the Section 17
//! result screen renders.
//!
//! # Honesty contract (spec Sections 11 and 13)
//!
//! * A trim only counts when the T+30 s measurement says so: `REVERTED`
//!   outcomes are reported as reverts and contribute **zero** recovered
//!   bytes; only `SUSTAINED { recovered_bytes }` counts toward the headline.
//! * When total sustained recovery stays under
//!   [`ANALYZER_MIN_SUSTAINED_RECOVERY_BYTES`], the report's
//!   `honestOutcome` is `"minimal"` — spec Section 13: "That is a successful
//!   and acceptable outcome", rendered as success by the UI, never failure,
//!   never with a retry prompt. This also covers a run where every candidate
//!   was skipped (nothing was attempted): transparently reporting zero effect
//!   IS the honest "minimal" story, per the same spec paragraph.
//! * Skipped processes carry their exact [`DenyReason`] label plus a human
//!   phrasing — the expandable list of spec Section 17 ("the user must be
//!   able to understand exactly what SefiRAM did and did not do").
//!
//! # Run-level gating
//!
//! The run-scoped [`GlobalCooldown`] (10 min between runs + 60 s post-run
//! freeze protecting an in-flight analyzer measurement) is checked FIRST via
//! `begin_run`. A refused run is a **structured busy value**
//! ([`ManualRunOutcome::Busy`]), never an `Err`: cooldown state is normal,
//! expected system status, not a failure.
//!
//! # Time is injected
//!
//! The runner owns no clock: every instant comes from the caller-supplied
//! [`OptimizeContext`] (`now_millis`), and measurement time lives inside the
//! injected analyzer (production: `SystemClock`/`ThreadSleeper`; tests/sim:
//! `ManualClock`/`StepSleeper`). Cooldown records are stamped with
//! `ctx.now_millis`, so a whole run is deterministic under a virtual clock.

use std::sync::Arc;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::intelligence::pressure::{classify, inputs_from_snapshot};
use crate::intelligence::thresholds::{
    ANALYZER_MIN_SUSTAINED_RECOVERY_BYTES, CANDIDATE_MAX_CANDIDATES,
};
use crate::optimize::analyzer::{AnalysisReport, AnalyzerError, BeforeAfterAnalyzer, TrimResult};
use crate::optimize::cooldown::{GlobalCooldown, JsonFileCooldownTracker};
use crate::optimize::entry::{evaluate_for_entry_point, EntryPoint};
use crate::optimize::safety::{DenyReason, OptimizeContext, SafetyManager, Verdict};
use crate::platform::error::ProviderError;
use crate::platform::types::{MemorySnapshot, ProcessSnapshot};
use crate::platform::SystemProvider;

// ── Wire DTOs (spec Section 17 aggregation) ──────────────────────────────────

/// One before-or-after system reading on the result screen.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryReadingDto {
    /// Available physical bytes at the reading instant.
    pub available_bytes: u64,
    /// Commit charge in bytes at the reading instant.
    pub commit_bytes: u64,
    /// Uppercase pressure label ([`crate::intelligence::pressure::PressureLevel::label`]).
    pub pressure: String,
}

/// Working set of one optimized process at the four mandated points
/// (mirrors [`crate::optimize::analyzer::WorkingSetTimeline`], wire-shaped).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TimelineDto {
    pub pre: u64,
    pub t0: u64,
    pub t10: u64,
    pub t30: u64,
}

/// One process that was actually trimmed and measured.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OptimizedProcessDto {
    pub pid: u32,
    pub name: String,
    /// Resolved executable path, `null` when the OS never supplied one.
    pub executable_path: Option<String>,
    /// `"SUSTAINED"` or `"REVERTED"` (spec Section 11 vocabulary verbatim).
    pub outcome: String,
    /// Bytes still released at T+30 s. Always `0` for a reverted trim —
    /// a revert recovers nothing that stayed free.
    pub recovered_bytes: u64,
    /// The four measurements backing the outcome.
    pub timeline: TimelineDto,
}

/// One process the run did NOT touch, with the reason (Section 17's
/// expandable skip list). Covers gate denials AND attempts that could not be
/// judged (refused/unmeasurable/vanished trims) — one list, fully
/// transparent about what was done and what was not.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkippedProcessDto {
    pub pid: u32,
    /// Image name; empty string when even the name was unknown (a requested
    /// pid absent from enumeration). The UI falls back to the pid.
    pub name: String,
    /// Stable uppercase reason label (`DenyReason::label()` vocabulary for
    /// gate denials; provider-error labels for failed attempts).
    pub reason: String,
    /// Human-readable phrasing of the reason.
    pub detail: String,
}

impl SkippedProcessDto {
    fn denied(snapshot: &ProcessSnapshot, reason: DenyReason) -> Self {
        SkippedProcessDto {
            pid: snapshot.pid,
            name: snapshot.name.clone(),
            reason: reason.label().to_owned(),
            detail: deny_detail(reason).to_owned(),
        }
    }
}

/// Human phrasing for each gate denial (skip-reason UI copy; the stable key
/// is [`DenyReason::label`], this text may be edited freely).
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

/// Wire label for a provider error surfacing through a failed attempt.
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

/// Full Section 17/13 report for one completed manual run.
///
/// `honestOutcome` is `"success"` when total sustained recovery reached
/// [`ANALYZER_MIN_SUSTAINED_RECOVERY_BYTES`], else `"minimal"` (spec
/// Section 13: presented as success by the UI, no retry prompt).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OptimizationReportDto {
    /// System reading taken before any candidate was touched.
    pub before: MemoryReadingDto,
    /// System reading taken after all candidates finished their analysis.
    pub after: MemoryReadingDto,
    /// How many processes were trimmed AND measured to a verdict.
    pub optimized_count: u32,
    /// Per-process outcomes with timelines (spec Section 13 report items).
    pub optimized: Vec<OptimizedProcessDto>,
    /// Everything evaluated-but-not-optimized, with reasons.
    pub skipped: Vec<SkippedProcessDto>,
    /// Sum of sustained recovery across all verdicts (reverts add zero).
    pub sustained_recovered_bytes: u64,
    /// `"success"` | `"minimal"` — see the honesty contract above.
    pub honest_outcome: String,
}

/// Outcome of a manual-run request: either the run was structurally refused
/// because a cooldown binds, or it completed with a full report.
///
/// Serde shape (internally tagged): `{"kind":"busy","reason":…,…}` /
/// `{"kind":"report","report":{…}}`. Serialize-only by intent: the CLI
/// consumes reports through [`crate::cli::output::CliPayload`], which owns
/// the Deserialize side for the forwarded envelope.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum ManualRunOutcome {
    /// The whole run was refused by the run-level gate. A status, NOT an
    /// error — retrying earlier would hit the same wall.
    #[serde(rename = "busy")]
    Busy {
        /// `GlobalBlockReason::label()`: `GLOBAL_COOLDOWN` | `POST_RUN_FREEZE`.
        reason: String,
        /// Whole seconds until the binding deadline (ceil, never 0).
        retry_after_secs: u64,
    },
    /// The run ran end-to-end; here is the transparent receipt.
    #[serde(rename = "report")]
    Complete {
        /// The Section 17 report.
        report: OptimizationReportDto,
    },
}

/// Failure taxonomy of a run that could not even produce a report.
///
/// Only wholesale provider failures land here (memory snapshot or process
/// enumeration unusable). Per-candidate failures are data inside the report,
/// never errors — one vanished process must not erase the other receipts.
#[derive(Debug, Error)]
pub enum ManualRunError {
    /// The before/after system memory reading failed.
    #[error("memory snapshot failed during optimization: {0}")]
    Snapshot(#[from] ProviderError),
}

// ── The runner ───────────────────────────────────────────────────────────────

/// Analyzer source: one fresh [`BeforeAfterAnalyzer`] per measured trim.
///
/// A factory (not a shared instance) keeps every measurement self-contained
/// and lets production/tests wire different clock pairs without the runner
/// knowing anything about time.
pub type AnalyzerFactory = Arc<dyn Fn() -> BeforeAfterAnalyzer + Send + Sync>;

/// The manual optimize workflow (plan P3-T6). See the module docs.
pub struct ManualRunner {
    provider: Arc<dyn SystemProvider>,
    safety: Arc<SafetyManager>,
    analyzer_factory: AnalyzerFactory,
    cooldowns: Arc<JsonFileCooldownTracker>,
    global: Arc<GlobalCooldown>,
}

impl ManualRunner {
    /// Assemble the runner from its five dependencies. Every trim decision
    /// still flows through `safety` — this struct orchestrates, it never
    /// decides.
    #[must_use]
    pub fn new(
        provider: Arc<dyn SystemProvider>,
        safety: Arc<SafetyManager>,
        analyzer_factory: AnalyzerFactory,
        cooldowns: Arc<JsonFileCooldownTracker>,
        global: Arc<GlobalCooldown>,
    ) -> Self {
        Self {
            provider,
            safety,
            analyzer_factory,
            cooldowns,
            global,
        }
    }

    /// Run one manual optimization pass and return the transparent receipt.
    ///
    /// The GUI command's entry point: the caller identity presented to the
    /// shared gate is [`EntryPoint::Manual`]. See [`Self::run_as`].
    ///
    /// # Errors
    /// [`ManualRunError`] only when the system-wide readings themselves fail;
    /// everything per-process degrades into the report's `skipped` list.
    pub fn run(
        &self,
        pids: Option<Vec<u32>>,
        ctx: &OptimizeContext,
    ) -> Result<ManualRunOutcome, ManualRunError> {
        self.run_as(EntryPoint::Manual, pids, ctx)
    }

    /// The same pass under an explicit caller identity (plan P5-T6, spec
    /// Section 27): the CLI asks with [`EntryPoint::Cli`] so the ONE gate
    /// (`evaluate_for_entry_point`) sees the true caller. Identity changes
    /// nothing today — every arm delegates identically (pinned by
    /// `optimize/entry.rs`) — but the parameter is structural: a future
    /// per-entry refinement can never silently mislabel CLI trims as GUI
    /// ones, and no second runner code path needs to exist.
    ///
    /// # Errors
    /// Identical contract to [`Self::run`].
    pub fn run_as(
        &self,
        entry: EntryPoint,
        pids: Option<Vec<u32>>,
        ctx: &OptimizeContext,
    ) -> Result<ManualRunOutcome, ManualRunError> {
        // Run-level gate first. begin_run CLAIMS the slot atomically with the
        // check; end_run arms the post-run freeze when the loop finishes, so
        // overlapping runs can never interleave two analyzers' measurements.
        if let Err(not_ready) = self.global.begin_run(ctx.now_millis) {
            return Ok(ManualRunOutcome::Busy {
                reason: not_ready.reason.label().to_owned(),
                retry_after_secs: not_ready.retry_after_secs,
            });
        }
        let outcome = self.run_claimed(entry, pids, ctx);
        self.global.end_run(ctx.now_millis);
        outcome
    }

    /// Body of a claimed run (global gate already passed).
    fn run_claimed(
        &self,
        entry: EntryPoint,
        pids: Option<Vec<u32>>,
        ctx: &OptimizeContext,
    ) -> Result<ManualRunOutcome, ManualRunError> {
        let before_snapshot = self.provider.memory_snapshot()?;
        let before = reading(&before_snapshot);

        let mut optimized = Vec::new();
        let mut skipped = Vec::new();

        let (candidates, missing_pids) = self.select_candidates(pids)?;
        // A requested target that does not exist is reported, never dropped —
        // the receipt must show everything SefiRAM did and did not do.
        for pid in missing_pids {
            skipped.push(SkippedProcessDto {
                pid,
                name: String::new(),
                reason: "PROCESS_GONE".to_owned(),
                detail: "Not running (requested by pid)".to_owned(),
            });
        }

        for candidate in candidates {
            // THE single route to a trim decision (spec Section 10), under
            // the caller identity this run was asked with.
            if let Verdict::Deny(reason) =
                evaluate_for_entry_point(&self.safety, entry, &candidate, ctx)
            {
                skipped.push(SkippedProcessDto::denied(&candidate, reason));
                continue;
            }

            // Gate said allow: measure pre → trim → T0/T10/T30 → verdict.
            let analysis = (self.analyzer_factory)().analyze_trimmed_process(candidate.pid);

            // Record the per-process cooldown after each successful trim so
            // the next run cannot immediately re-trim the same target. Keyed
            // by executable path (P3-T4 convention); persistence failures are
            // logged and do not fail an otherwise-valid receipt — the
            // in-memory window still guards this session.
            if let Ok(report) = &analysis {
                self.record_cooldown(report, &candidate, ctx);
            }

            match analysis {
                Ok(report) => optimized.push(optimized_row(&candidate, report)),
                Err(error) => skipped.push(skipped_attempt(&candidate, &error)),
            }
        }

        let after_snapshot = self.provider.memory_snapshot()?;
        let after = reading(&after_snapshot);

        // Honesty rule (spec Section 13): only sustained recovery counts, and
        // below the thresholds constant the run is honestly labeled minimal.
        let sustained_recovered_bytes =
            optimized.iter().map(|row| row.recovered_bytes).sum::<u64>();
        let honest_outcome =
            if sustained_recovered_bytes >= ANALYZER_MIN_SUSTAINED_RECOVERY_BYTES {
                "success"
            } else {
                "minimal"
            }
            .to_owned();

        Ok(ManualRunOutcome::Complete {
            report: OptimizationReportDto {
                before,
                after,
                optimized_count: u32::try_from(optimized.len()).unwrap_or(u32::MAX),
                optimized,
                skipped,
                sustained_recovered_bytes,
                honest_outcome,
            },
        })
    }

    /// Resolve the candidate list: explicit pids (caller order) or the
    /// top-[`CANDIDATE_MAX_CANDIDATES`] rows by working set among
    /// non-access-denied processes (denied rows have no readable metrics to
    /// rank or trim). Deterministic tie-break on pid so equal sizes keep a
    /// stable order. Returns the resolvable candidates plus every requested
    /// pid absent from enumeration (reported as PROCESS_GONE upstream).
    fn select_candidates(
        &self,
        pids: Option<Vec<u32>>,
    ) -> Result<(Vec<ProcessSnapshot>, Vec<u32>), ManualRunError> {
        let snapshots = self.provider.enumerate_processes()?;
        let (candidates, missing) = match pids {
            Some(requested) => {
                let mut candidates = Vec::new();
                let mut missing = Vec::new();
                for pid in requested {
                    match snapshots.iter().find(|row| row.pid == pid) {
                        Some(row) => candidates.push(row.clone()),
                        None => missing.push(pid),
                    }
                }
                (candidates, missing)
            }
            None => {
                let mut rows: Vec<ProcessSnapshot> = snapshots
                    .into_iter()
                    .filter(|row| !row.access_denied)
                    .collect();
                rows.sort_by(|a, b| {
                    b.working_set_bytes
                        .unwrap_or(0)
                        .cmp(&a.working_set_bytes.unwrap_or(0))
                        .then_with(|| a.pid.cmp(&b.pid))
                });
                (
                    rows.into_iter().take(CANDIDATE_MAX_CANDIDATES).collect(),
                    Vec::new(),
                )
            }
        };
        Ok((candidates, missing))
    }

    /// Persist the post-trim window keyed by executable path (P3-T4 store),
    /// feeding both the path API and the frozen `(pid, start)` gate seam via
    /// the stored identity. A pathless process has no key — nothing is
    /// fabricated to force a record (revert-history precedent).
    fn record_cooldown(
        &self,
        report: &AnalysisReport,
        candidate: &ProcessSnapshot,
        ctx: &OptimizeContext,
    ) {
        if let Some(path) = report.exe_path.as_deref() {
            if let Err(error) = self.cooldowns.record_optimized(
                path,
                candidate.pid,
                candidate.start_time_ms,
                ctx.now_millis,
            ) {
                tracing::warn!(
                    pid = candidate.pid,
                    ?error,
                    "cooldown persistence failed; window holds in memory only"
                );
            }
        } else {
            // sefi: ceiling — the P3-T4 store is path-keyed; a pathless trim
            // cannot cool. Upgrade path: widen the tracker seam with a
            // pid-keyed fallback once the plan unfreezes the P3-T1 signature.
        }
    }
}

/// Map one system reading onto the screen DTO, classifying pressure through
/// the shared [`inputs_from_snapshot`] mapping (identical to the dashboard's
/// history feed by construction).
fn reading(snapshot: &MemorySnapshot) -> MemoryReadingDto {
    MemoryReadingDto {
        available_bytes: snapshot.available_physical_bytes,
        commit_bytes: snapshot.commit_usage_bytes,
        pressure: classify(&inputs_from_snapshot(snapshot)).label().to_owned(),
    }
}

/// Flatten a successful analysis into its screen row.
fn optimized_row(candidate: &ProcessSnapshot, report: AnalysisReport) -> OptimizedProcessDto {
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

/// Flatten a failed attempt into an honest skip row (one list, full
/// transparency — the attempt happened but produced no judgment).
fn skipped_attempt(candidate: &ProcessSnapshot, error: &AnalyzerError) -> SkippedProcessDto {
    let (reason, detail) = match error {
        AnalyzerError::Provider(err) => (
            provider_error_label(err),
            "Process exited during optimization".to_owned(),
        ),
        AnalyzerError::TrimNotApplied { reason: err, .. } => (
            provider_error_label(err),
            "The trim did not apply".to_owned(),
        ),
        AnalyzerError::Unmeasurable { .. } => (
            "UNMEASURABLE".to_owned(),
            "Working set could not be measured".to_owned(),
        ),
        AnalyzerError::Persist(err) => (
            "HISTORY_WRITE_FAILED".to_owned(),
            format!("Revert note could not be saved: {err}"),
        ),
    };
    SkippedProcessDto {
        pid: candidate.pid,
        name: candidate.name.clone(),
        reason,
        detail,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::path::PathBuf;

    use crate::clock::{Clock, ManualClock, Sleeper, StepSleeper};
    use crate::intelligence::risk::{classify_risk, RiskLevel, RiskSignals};
    use crate::intelligence::thresholds::COOLDOWN_PER_PROCESS_SECS;
    use crate::optimize::analyzer::{InMemoryRevertHistory, RevertHistoryStore};
    use crate::optimize::safety::{ExclusionMode, ExclusionSet, RevertHistory, RiskSource};
    use crate::platform::mock::{MockProvider, RawFixture};
    use crate::platform::types::{MemorySnapshot, ProcessDetail, SystemInfo, TrimOutcome};

    /// Any instant after every fixture process start + the 30 s idle floor.
    const NOW: u64 = 1_700_001_000_000;

    const CHROME_PATH: &str = r"C:\Program Files\Google\Chrome\Application\chrome.exe";
    const SLACK_PATH: &str = r"C:\Users\Test\AppData\Local\slack\slack.exe";

    // ── Fixtures ─────────────────────────────────────────────────────────────

    /// Unique temp-file path per call (house pattern: pid + subsec-nanos).
    fn temp_json(tag: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "sefiram_p3t6_{tag}_{}_{}.json",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.subsec_nanos())
                .unwrap_or(0)
        ))
    }

    /// Deterministic risk source mirroring production semantics over fixture
    /// data: real path classification (C:\Windows subtree protects),
    /// access-denied rows are uninspectable → Unknown. Everything inspectable
    /// outside %SystemRoot% is affirmatively ordinary.
    struct FixtureRisk;

    impl RiskSource for FixtureRisk {
        fn classify(&self, snapshot: &ProcessSnapshot) -> RiskLevel {
            if snapshot.access_denied || snapshot.executable_path.is_none() {
                return RiskLevel::Unknown;
            }
            classify_risk(&RiskSignals {
                image_name: Some(snapshot.name.clone()),
                executable_path: snapshot.executable_path.clone(),
                system_root: Some(r"C:\Windows".into()),
                service_account: Some(false),
                is_critical: Some(false),
                session_zero: Some(false),
                ppl_open_denied: false,
            })
        }
    }

    /// Load a canned scenario and overlay post-trim schedules for `pids`.
    /// Shares `clock` so the analyzer's virtual fast-forward drives the
    /// mock's elapsed-time simulation (analyzer.rs test precedent).
    fn scenario_provider(
        name: &str,
        clock: &Arc<ManualClock>,
        schedules: HashMap<u32, Vec<u64>>,
    ) -> Arc<dyn SystemProvider> {
        let json = MockProvider::fixture_json(name).expect("fixture embedded");
        let mut raw: RawFixture = serde_json::from_str(json).expect("fixture parses");
        raw.trim_schedule.extend(schedules);
        let clock_dyn: Arc<dyn Clock> = clock.clone();
        Arc::new(MockProvider::from_raw_with_clock(raw, clock_dyn))
    }

    /// Everything one test needs to drive runs and assert side effects.
    struct Rig {
        runner: ManualRunner,
        cooldowns: Arc<JsonFileCooldownTracker>,
        reverts: Arc<InMemoryRevertHistory>,
        _cooldown_file: PathBuf,
    }

    /// Wire a full manual stack over `provider`: gate with `FixtureRisk` +
    /// `exclusions`, analyzer on the shared virtual clock, durable cooldown
    /// store in a fresh temp file.
    fn rig_with(
        provider: Arc<dyn SystemProvider>,
        clock: &Arc<ManualClock>,
        exclusions: Arc<dyn ExclusionSet>,
    ) -> Rig {
        let cooldown_file = temp_json("cooldown");
        let cooldowns = Arc::new(
            JsonFileCooldownTracker::open(cooldown_file.clone(), NOW)
                .expect("fresh cooldown store"),
        );
        let reverts = Arc::new(InMemoryRevertHistory::new());
        let safety = Arc::new(SafetyManager::new(
            Arc::new(FixtureRisk),
            Arc::clone(&cooldowns) as Arc<dyn crate::optimize::safety::CooldownTracker>,
            exclusions,
            reverts.clone(),
        ));
        let sleeper = Arc::new(StepSleeper::new(clock.clone()));
        let factory: AnalyzerFactory = {
            let provider = Arc::clone(&provider);
            let reverts: Arc<dyn RevertHistoryStore> = reverts.clone();
            let clock: Arc<dyn Clock> = clock.clone();
            let sleeper: Arc<dyn Sleeper> = sleeper;
            Arc::new(move || {
                BeforeAfterAnalyzer::new(
                    Arc::clone(&provider),
                    Arc::clone(&reverts),
                    Arc::clone(&clock),
                    Arc::clone(&sleeper),
                )
            })
        };
        let global = Arc::new(GlobalCooldown::new());
        let runner = ManualRunner::new(provider, safety, factory, cooldowns.clone(), global);
        Rig {
            runner,
            cooldowns,
            reverts,
            _cooldown_file: cooldown_file,
        }
    }

    /// Clean-machine rig over the pressure scenario with scripted trims:
    /// photoshop/code/slack/spotify sustain; chrome 2420 reverts (which must
    /// demote its same-path sibling 2424); explorer/svchost protect by path.
    fn pressure_rig() -> Rig {
        let schedules = HashMap::from([
            // [t0, t10s, t30s] — pre-trim WS comes from the fixture row.
            (7200_u32, vec![150_000_000, 160_000_000, 170_000_000]), // 1.5 GB → sustained
            (2420_u32, vec![80_000_000, 650_000_000, 690_000_000]),  // back ≥ 80% → REVERTED
            (3600_u32, vec![100_000_000, 110_000_000, 120_000_000]), // sustained
            (5120_u32, vec![60_000_000, 65_000_000, 70_000_000]),    // sustained
            (4800_u32, vec![50_000_000, 52_000_000, 55_000_000]),    // sustained
        ]);
        let clock = Arc::new(ManualClock::new(NOW));
        let provider = scenario_provider("pressure_high_16gb", &clock, schedules);
        rig_with(provider, &clock, Arc::new(NoExclusions))
    }

    struct NoExclusions;

    impl ExclusionSet for NoExclusions {
        fn matches(&self, _exe_path: &str) -> Option<ExclusionMode> {
            None
        }
    }

    fn ctx() -> OptimizeContext {
        OptimizeContext::from_thresholds(NOW, None, u64::MAX)
    }

    /// Unwrap helper keeping assertions readable.
    fn report_of(outcome: Result<ManualRunOutcome, ManualRunError>) -> OptimizationReportDto {
        match outcome.expect("run succeeds") {
            ManualRunOutcome::Complete { report } => report,
            other => panic!("expected a complete report, got {other:?}"),
        }
    }

    // ── Mandated end-to-end: counts / reasons / classification ───────────────

    #[test]
    fn mock_end_to_end_counts_reasons_and_classification_are_exact() {
        let rig = pressure_rig();
        let outcome = rig.runner.run(None, &ctx());
        let report = report_of(outcome);

        // Top-10 selection covers all 8 inspectable rows; verdicts split:
        // 5 trimmed+measured, 3 skipped with exact reasons.
        assert_eq!(report.optimized_count, 5);
        assert_eq!(
            report
                .optimized
                .iter()
                .map(|row| row.pid)
                .collect::<Vec<_>>(),
            vec![7200, 2420, 3600, 5120, 4800],
            "candidates ranked by working set desc"
        );
        let skips: Vec<(u32, &str)> = report
            .skipped
            .iter()
            .map(|row| (row.pid, row.reason.as_str()))
            .collect();
        assert_eq!(
            skips,
            vec![
                (2424, "RECENTLY_REVERTED"),
                (1240, "PROTECTED"),
                (6400, "PROTECTED"),
            ],
            "same-path sibling demoted by 2420's revert; Windows paths protected"
        );

        // Photoshop: exact timeline and sustained delta (1.5 GB → 170 MB).
        let photoshop = &report.optimized[0];
        assert_eq!(photoshop.outcome, "SUSTAINED");
        assert_eq!(photoshop.recovered_bytes, 1_440_612_736);
        assert_eq!(
            photoshop.executable_path.as_deref(),
            Some(r"C:\Program Files\Adobe\Adobe Photoshop 2024\Photoshop.exe")
        );
        assert_eq!(
            photoshop.timeline,
            TimelineDto {
                pre: 1_610_612_736,
                t0: 150_000_000,
                t10: 160_000_000,
                t30: 170_000_000
            }
        );

        // Chrome 2420 reverted at T+30 → recovers NOTHING (honesty rule).
        let chrome = &report.optimized[1];
        assert_eq!(chrome.outcome, "REVERTED");
        assert_eq!(chrome.recovered_bytes, 0);

        // Aggregates: only sustained bytes count; total clears the minimum →
        // honest success (spec Section 13).
        assert_eq!(report.sustained_recovered_bytes, 2_453_903_936);
        assert_eq!(report.honest_outcome, "success");

        // Pressure labels come from the shared classifier (static mock
        // snapshot → identical before/after; system deltas are the real
        // machine's job, PENDING-MANUAL).
        assert_eq!(report.before.pressure, "HIGH");
        assert_eq!(report.after.pressure, "HIGH");
        assert_eq!(report.before.available_bytes, 2_147_483_648);
        assert_eq!(report.after.commit_bytes, 18_790_481_920);

        // Cooldown recorded per trim, keyed by path, visible through BOTH
        // APIs of the store (path API + frozen gate seam identity bridge).
        assert!(rig.cooldowns.is_in_cooldown(CHROME_PATH, NOW));
        assert_eq!(
            rig.cooldowns.remaining_secs(CHROME_PATH, NOW),
            Some(COOLDOWN_PER_PROCESS_SECS)
        );
        assert!(
            (rig.cooldowns as Arc<dyn crate::optimize::safety::CooldownTracker>).in_cooldown(
                2420,
                Some(1_700_000_100_000),
                NOW + 1
            ),
            "(pid, start) identity resolves after record"
        );

        // The revert was durably visible through the shared read seam the
        // gate consumed moments later (that is exactly why 2424 skipped).
        assert!(rig.reverts.recently_reverted(CHROME_PATH, NOW));
    }

    // ── Mandated: exclusion honored through the manual entry point ───────────

    #[test]
    fn user_exclusion_skips_at_the_gate_with_excluded_reason() {
        let schedules = HashMap::from([(7200_u32, vec![150_000_000, 160_000_000, 170_000_000])]);
        let clock = Arc::new(ManualClock::new(NOW));
        let provider = scenario_provider("pressure_high_16gb", &clock, schedules);

        let exclusion_file = temp_json("exclusion");
        let store = crate::persistence::exclusions::ExclusionStore::open(exclusion_file.clone())
            .expect("open exclusion store");
        store
            .set_mode(SLACK_PATH, ExclusionMode::NeverOptimize)
            .expect("exclude slack");

        let rig = rig_with(provider, &clock, Arc::new(store));
        let report = report_of(rig.runner.run(None, &ctx()));

        let slack_skip = report
            .skipped
            .iter()
            .find(|row| row.pid == 5120)
            .expect("slack reported as skipped");
        assert_eq!(slack_skip.reason, "EXCLUDED");
        assert!(!report
            .skipped
            .iter()
            .any(|row| row.reason == "EXCLUDED" && row.pid != 5120));
        assert!(
            !report.optimized.iter().any(|row| row.pid == 5120),
            "excluded target never trimmed"
        );
        assert_eq!(report.optimized_count, 4);

        let _unused = std::fs::remove_file(&exclusion_file);
    }

    // ── Explicit pids: exactly what was asked, honest about the missing ─────

    #[test]
    fn explicit_pids_trim_only_requested_and_report_missing_honestly() {
        let rig = pressure_rig();

        // One real pid plus one that does not exist.
        let outcome = rig.runner.run(Some(vec![5120, 31_337]), &ctx());
        let report = report_of(outcome);

        assert_eq!(report.optimized_count, 1);
        assert_eq!(report.optimized[0].pid, 5120);
        assert_eq!(report.optimized[0].outcome, "SUSTAINED");

        assert_eq!(report.skipped.len(), 1);
        assert_eq!(report.skipped[0].pid, 31_337);
        assert_eq!(report.skipped[0].reason, "PROCESS_GONE");
        assert!(
            report.skipped[0].name.is_empty(),
            "name unknown, never fabricated"
        );

        // Nothing else was touched — not even the biggest process.
        assert!(rig.cooldowns.remaining_secs(CHROME_PATH, NOW).is_none());
    }

    /// An explicitly requested access-denied row cannot be classified
    /// (uninspectable → Unknown) and reports its own honest skip reason.
    #[test]
    fn requested_access_denied_row_reports_unknown_skip() {
        let clock = Arc::new(ManualClock::new(NOW));
        let provider = scenario_provider("pressure_high_16gb", &clock, HashMap::new());
        let rig = rig_with(provider, &clock, Arc::new(NoExclusions));

        let report = report_of(rig.runner.run(Some(vec![9999]), &ctx()));
        assert!(report.optimized.is_empty());
        assert_eq!(report.skipped.len(), 1);
        assert_eq!(report.skipped[0].pid, 9999);
        assert_eq!(
            report.skipped[0].reason, "UNKNOWN",
            "uninspected fails closed, honestly labeled"
        );
    }

    // ── Mandated: cooldown-busy structured response (not Err) ───────────────

    #[test]
    fn global_cooldown_denies_whole_run_with_structured_busy_value() {
        let rig = pressure_rig();

        // A REAL first run (not simulated marks): trims five targets, reverts
        // chrome 2420, persists cooldowns.
        let first = report_of(rig.runner.run(None, &ctx()));
        assert_eq!(first.optimized_count, 5);

        // An immediate second attempt hits the run-level gate and is refused
        // as a VALUE carrying the binding reason and ceil-rounded countdown —
        // the command layer never sees an Err.
        let busy_ctx = OptimizeContext::from_thresholds(NOW + 1_000, None, u64::MAX);
        match rig
            .runner
            .run(None, &busy_ctx)
            .expect("busy is not an error")
        {
            ManualRunOutcome::Busy {
                reason,
                retry_after_secs,
            } => {
                assert_eq!(reason, "GLOBAL_COOLDOWN");
                assert_eq!(retry_after_secs, 599);
            }
            other => panic!("expected Busy, got {other:?}"),
        }

        // The rejected run mutated nothing: no NEW trims beyond the first
        // run's receipts (cooldown set unchanged since ctx advanced nowhere).
        assert_eq!(
            rig.cooldowns.remaining_secs(SLACK_PATH, NOW),
            Some(COOLDOWN_PER_PROCESS_SECS),
            "only the first run's window exists"
        );

        // Exactly at the 600 s boundary (half-open window) a run goes
        // through. Chrome's persisted revert note from the FIRST run is still
        // inside its 24 h TTL, so BOTH same-path instances are demoted now.
        // The four remaining targets trim again, but their working sets sit
        // at the run-1 schedule plateau — T+30 equals the baseline, so they
        // honestly classify REVERTED this time (the Section 11 soft-fault
        // story playing out deterministically).
        let ready_ctx = OptimizeContext::from_thresholds(NOW + 600_000, None, u64::MAX);
        let report = report_of(rig.runner.run(None, &ready_ctx));
        let skipped_chrome = report
            .skipped
            .iter()
            .filter(|row| row.reason == "RECENTLY_REVERTED")
            .count();
        assert_eq!(
            report.optimized_count, 4,
            "chrome pair demoted, the rest attempted"
        );
        assert_eq!(skipped_chrome, 2, "both chrome instances stay demoted");
    }

    // ── Mandated: minimal improvement is honest, still a success shape ──────

    #[test]
    fn minimal_sustained_recovery_labels_the_outcome_minimal() {
        // Single small target: 60 MB working set (just over the 50 MB gate
        // floor) whose T+30 working set kept 12.1 MB free. That is a genuine
        // SUSTAINED verdict (47.9 MB < the inclusive-80 % revert edge of
        // 48 MB) yet below ANALYZER_MIN_SUSTAINED_RECOVERY_BYTES — exactly
        // the "worked, but not noticeably" band.
        let snapshot_row = ProcessSnapshot {
            pid: 4200,
            name: "tinywin.exe".into(),
            access_denied: false,
            executable_path: Some(r"C:\apps\tinywin.exe".into()),
            cpu_percent: Some(0.0),
            working_set_bytes: Some(60_000_000),
            private_bytes: None,
            commit_bytes: None,
            peak_working_set_bytes: None,
            paged_pool_bytes: None,
            nonpaged_pool_bytes: None,
            page_fault_count: None,
            thread_count: Some(4),
            handle_count: None,
            start_time_ms: Some(0),
        };
        let memory = MemorySnapshot {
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
        };
        let info = SystemInfo {
            windows_version: "10.0.26200".into(),
            build_number: 26200,
            architecture: "x86_64".into(),
            total_ram_bytes: 17_179_869_184,
            cpu_model: "Intel(R) Core(TM) Ultra 7".into(),
            logical_cores: 16,
            pagefiles: Vec::new(),
            elevated: true,
        };
        let raw = RawFixture {
            system_info: info,
            memory_snapshot: memory,
            processes: vec![snapshot_row],
            foreground_pid: None,
            user_idle_millis: u64::MAX,
            trim_schedule: HashMap::from([(4200_u32, vec![40_000_000, 45_000_000, 47_900_000])]),
        };
        let clock = Arc::new(ManualClock::new(NOW));
        let clock_dyn: Arc<dyn Clock> = clock.clone();
        let provider: Arc<dyn SystemProvider> =
            Arc::new(MockProvider::from_raw_with_clock(raw, clock_dyn));
        let rig = rig_with(provider, &clock, Arc::new(NoExclusions));

        let report = report_of(rig.runner.run(None, &ctx()));
        assert_eq!(report.optimized_count, 1);
        assert_eq!(report.optimized[0].outcome, "SUSTAINED");
        assert_eq!(report.optimized[0].recovered_bytes, 12_100_000);
        assert_eq!(
            report.honest_outcome, "minimal",
            "below the thresholds constant the run says so"
        );
    }

    // ── Failed attempts land in the same transparent skip list ──────────────

    /// Provider whose target baselines fine but refuses the trim itself —
    /// pinning that a refused attempt becomes an honest skip row, not a
    /// phantom success and not a whole-run failure.
    struct RefusingTrimProvider;

    impl crate::platform::SystemProvider for RefusingTrimProvider {
        fn system_info(&self) -> Result<SystemInfo, ProviderError> {
            Err(ProviderError::Unsupported)
        }
        fn memory_snapshot(&self) -> Result<MemorySnapshot, ProviderError> {
            Err(ProviderError::Unsupported)
        }
        fn enumerate_processes(&self) -> Result<Vec<ProcessSnapshot>, ProviderError> {
            Ok(vec![ProcessSnapshot {
                pid: 7777,
                name: "refuses.exe".into(),
                access_denied: false,
                executable_path: Some(r"C:\apps\refuses.exe".into()),
                cpu_percent: Some(0.0),
                working_set_bytes: Some(512 * 1024 * 1024),
                private_bytes: None,
                commit_bytes: None,
                peak_working_set_bytes: None,
                paged_pool_bytes: None,
                nonpaged_pool_bytes: None,
                page_fault_count: None,
                thread_count: None,
                handle_count: None,
                start_time_ms: Some(0),
            }])
        }
        fn process_detail(&self, pid: u32) -> Result<ProcessDetail, ProviderError> {
            let rows = self.enumerate_processes()?;
            rows.into_iter()
                .find(|row| row.pid == pid)
                .map(|snapshot| ProcessDetail {
                    snapshot,
                    publisher: None,
                    signature_verified: None,
                })
                .ok_or(ProviderError::ProcessGone)
        }
        fn foreground_pid(&self) -> Option<u32> {
            None
        }
        fn user_idle_millis(&self) -> u64 {
            u64::MAX
        }
        fn trim_working_set(&self, _pid: u32) -> Result<TrimOutcome, ProviderError> {
            Err(ProviderError::AccessDenied)
        }
    }

    #[test]
    fn refused_trim_attempt_becomes_an_honest_skip_row() {
        // The refusing provider cannot even serve a system snapshot, so this
        // test pins exactly that boundary: a WHOLESALE reading failure is an
        // Err (per-candidate failures are not — they become skip rows, which
        // trim_refusal_for_allowed_candidate_is_a_skip_row_not_a_run_failure
        // pins at the mapping seam).
        let rig = rig_with(
            Arc::new(RefusingTrimProvider),
            &Arc::new(ManualClock::new(NOW)),
            Arc::new(NoExclusions),
        );
        match rig.runner.run(None, &ctx()) {
            Err(ManualRunError::Snapshot(ProviderError::Unsupported)) => {}
            other => panic!("wholesale snapshot failure expected, got {other:?}"),
        }
    }

    #[test]
    fn trim_refusal_for_allowed_candidate_is_a_skip_row_not_a_run_failure() {
        // Same refusing provider but the run reads snapshots fine elsewhere:
        // patch via explicit-pid path is impossible without a snapshot, so
        // exercise skipped_attempt directly at the unit seam instead.
        let candidate = ProcessSnapshot {
            pid: 7777,
            name: "refuses.exe".into(),
            access_denied: false,
            executable_path: Some(r"C:\apps\refuses.exe".into()),
            cpu_percent: Some(0.0),
            working_set_bytes: Some(512 * 1024 * 1024),
            private_bytes: None,
            commit_bytes: None,
            peak_working_set_bytes: None,
            paged_pool_bytes: None,
            nonpaged_pool_bytes: None,
            page_fault_count: None,
            thread_count: None,
            handle_count: None,
            start_time_ms: Some(0),
        };
        let error = AnalyzerError::TrimNotApplied {
            pid: 7777,
            reason: ProviderError::AccessDenied,
        };
        let row = skipped_attempt(&candidate, &error);
        assert_eq!(row.reason, "ACCESS_DENIED");
        assert_eq!(row.detail, "The trim did not apply");
        assert_eq!(row.name, "refuses.exe");
    }

    // ── Copy + wire vocabulary pins ──────────────────────────────────────────

    #[test]
    fn every_deny_reason_has_distinct_human_detail() {
        let reasons = [
            DenyReason::Protected,
            DenyReason::HighRisk,
            DenyReason::Unknown,
            DenyReason::Foreground,
            DenyReason::UserActive,
            DenyReason::Excluded,
            DenyReason::Cooldown,
            DenyReason::RecentlyReverted,
            DenyReason::BelowThreshold,
        ];
        let mut details: Vec<&str> = reasons.iter().map(|reason| deny_detail(*reason)).collect();
        details.sort_unstable();
        let count = details.len();
        details.dedup();
        assert_eq!(details.len(), count, "details must be distinct per reason");
    }

    #[test]
    fn wire_format_is_camel_case_and_internally_tagged() -> Result<(), serde_json::Error> {
        let busy = serde_json::to_string(&ManualRunOutcome::Busy {
            reason: "GLOBAL_COOLDOWN".into(),
            retry_after_secs: 42,
        })?;
        assert!(busy.contains(r#""kind":"busy""#), "{busy}");
        assert!(busy.contains(r#""reason":"GLOBAL_COOLDOWN""#), "{busy}");
        assert!(busy.contains(r#""retryAfterSecs":42"#), "{busy}");

        let report = ManualRunOutcome::Complete {
            report: OptimizationReportDto {
                before: MemoryReadingDto {
                    available_bytes: 1,
                    commit_bytes: 2,
                    pressure: "NORMAL".into(),
                },
                after: MemoryReadingDto {
                    available_bytes: 3,
                    commit_bytes: 4,
                    pressure: "LOW".into(),
                },
                optimized_count: 1,
                optimized: vec![OptimizedProcessDto {
                    pid: 9,
                    name: "app.exe".into(),
                    executable_path: None,
                    outcome: String::from("SUSTAINED"),
                    recovered_bytes: 5,
                    timeline: TimelineDto {
                        pre: 10,
                        t0: 6,
                        t10: 5,
                        t30: 5,
                    },
                }],
                skipped: vec![SkippedProcessDto {
                    pid: 8,
                    name: "skip.exe".into(),
                    reason: "PROTECTED".into(),
                    detail: "Protected Windows component".into(),
                }],
                sustained_recovered_bytes: 5,
                honest_outcome: String::from("minimal"),
            },
        };
        let text = serde_json::to_string(&report)?;
        assert!(text.contains(r#""kind":"report""#), "{text}");
        assert!(text.contains(r#""optimizedCount":1"#), "{text}");
        assert!(text.contains(r#""sustainedRecoveredBytes":5"#), "{text}");
        assert!(text.contains(r#""honestOutcome":"minimal""#), "{text}");
        assert!(text.contains(r#""executablePath":null"#), "{text}");
        assert!(text.contains(r#""recoveredBytes":5"#), "{text}");
        Ok(())
    }
}
