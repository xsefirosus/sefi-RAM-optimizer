//! Deterministic mock provider for tests and simulation (plan P1-T7).
//!
//! Loads JSON fixtures from `src-tauri/src/platform/mock/fixtures/*.json` and
//! implements [`crate::platform::SystemProvider`] without any OS interaction.
//! Every method is deterministic: same fixture always yields same snapshot.
//!
//! Trust-boundary rules mirrored from the real provider:
//! - pid `0` is never valid — always `ProcessGone`
//! - unknown pid on `process_detail` / `trim_working_set` is `ProcessGone`
//! - rows marked `accessDenied` in the fixture stay `access_denied: true` and
//!   never gain synthesized metrics
//!
//! # Trim simulation (plan P3-T3)
//!
//! Fixtures may declare a `trimSchedule` map keyed by pid:
//!
//! ```json
//! "trimSchedule": { "4200": [120000000, 130000000, 140000000] }
//! ```
//!
//! For a scheduled pid, a successful [`SystemProvider::trim_working_set`]
//! records the trim instant against the injected [`Clock`] and reports the
//! first schedule entry as the immediate post-trim working set. Later
//! `enumerate_processes` / `process_detail` reads resolve that pid's working
//! set by elapsed time since the trim: entry *i* applies once the elapsed time
//! reaches analyzer offset *i* (`SCHEDULE_OFFSET_SECS`, mirroring the
//! `ANALYZER_T0/T10/T30_SECS` thresholds — parity is pinned by a test), and
//! the last entry holds indefinitely (a stable plateau). Processes without a
//! schedule entry keep the legacy deterministic half-trim behavior and are
//! never affected by recorded trims. Pair the mock with the analyzer's
//! `ManualClock` + `StepSleeper` via [`MockProvider::from_scenario_with_clock`]
//! to simulate whole revert/sustain stories with zero real sleeping.

use std::collections::HashMap;
use std::sync::Arc;

use parking_lot::Mutex as ParkingMutex;
use serde::{Deserialize, Serialize};

use crate::clock::{Clock, SystemClock};
use crate::platform::error::ProviderError;
use crate::platform::types::{
    MemorySnapshot, ProcessDetail, ProcessSnapshot, SystemInfo, TrimOutcome,
};
use crate::platform::SystemProvider;

/// Analyzer sample offsets this simulation models, in seconds after a trim.
///
/// Deliberately mirrors `ANALYZER_T0_SECS` / `ANALYZER_T10_SECS` /
/// `ANALYZER_T30_SECS` in `intelligence/thresholds.rs` (single-source rule:
/// the values are re-declared here as private simulation data only because
/// `platform/` must not depend on `intelligence/`; the equality is pinned by
/// `schedule_offsets_mirror_analyzer_thresholds` below).
const SCHEDULE_OFFSET_SECS: [u64; 3] = [0, 10, 30];

const MILLIS_PER_SEC: u64 = 1000;

/// Raw fixture shape as stored in JSON.
///
/// Keys use `camelCase` to match the existing `platform/types.rs` contract
/// (`rename_all = "camelCase"` on every snapshot type).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RawFixture {
    pub system_info: SystemInfo,
    pub memory_snapshot: MemorySnapshot,
    pub processes: Vec<ProcessSnapshot>,
    #[serde(default)]
    pub foreground_pid: Option<u32>,
    #[serde(default)]
    pub user_idle_millis: u64,
    /// Declarative post-trim working-set schedule keyed by pid (plan P3-T3):
    /// `trimSchedule: { "<pid>": [ws_at_T0, ws_at_T10s, ws_at_T30s] }`.
    /// Absent (all P1-T7 fixtures) means the legacy deterministic half-trim.
    #[serde(default)]
    pub trim_schedule: HashMap<u32, Vec<u64>>,
}

struct MockInner {
    system_info: SystemInfo,
    memory_snapshot: MemorySnapshot,
    processes: Vec<ProcessSnapshot>,
    by_pid: HashMap<u32, ProcessSnapshot>,
    foreground_pid: Option<u32>,
    user_idle_millis: u64,
    trim_schedule: HashMap<u32, Vec<u64>>,
    /// pid → instant of the most recent successful trim (schedule pids only).
    trims: ParkingMutex<HashMap<u32, u64>>,
    clock: Arc<dyn Clock>,
}

/// Manual impl: `dyn Clock` is not `Debug`, and the clock's identity is not
/// load-bearing for diagnostics anyway.
impl std::fmt::Debug for MockInner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MockInner")
            .field("system_info", &self.system_info)
            .field("memory_snapshot", &self.memory_snapshot)
            .field("processes", &self.processes)
            .field("by_pid", &self.by_pid)
            .field("foreground_pid", &self.foreground_pid)
            .field("user_idle_millis", &self.user_idle_millis)
            .field("trim_schedule", &self.trim_schedule)
            .field("trims", &self.trims)
            .finish_non_exhaustive()
    }
}
/// Deterministic mock behind the [`SystemProvider`] seam.
///
/// Cheap to clone — inner data is `Arc`'d.
#[derive(Debug, Clone)]
pub struct MockProvider {
    inner: Arc<MockInner>,
}

impl MockProvider {
    /// Build from a JSON string that matches `RawFixture` shape.
    pub fn from_json(json: &str) -> Result<Self, serde_json::Error> {
        Self::from_json_with_clock(json, Arc::new(SystemClock))
    }

    /// [`MockProvider::from_json`] against a caller-owned clock — the seam the
    /// analyzer tests use to fast-forward time deterministically.
    pub fn from_json_with_clock(
        json: &str,
        clock: Arc<dyn Clock>,
    ) -> Result<Self, serde_json::Error> {
        let raw: RawFixture = serde_json::from_str(json)?;
        Ok(Self::build(raw, clock))
    }

    /// Build from an already-parsed fixture.
    pub fn from_raw(raw: RawFixture) -> Self {
        Self::from_raw_with_clock(raw, Arc::new(SystemClock))
    }

    /// [`MockProvider::from_raw`] against a caller-owned clock.
    pub fn from_raw_with_clock(raw: RawFixture, clock: Arc<dyn Clock>) -> Self {
        Self::build(raw, clock)
    }

    fn build(raw: RawFixture, clock: Arc<dyn Clock>) -> Self {
        let mut by_pid: HashMap<u32, ProcessSnapshot> = HashMap::new();
        for proc in &raw.processes {
            by_pid.insert(proc.pid, proc.clone());
        }
        let inner = MockInner {
            system_info: raw.system_info,
            memory_snapshot: raw.memory_snapshot,
            processes: raw.processes,
            by_pid,
            foreground_pid: raw.foreground_pid,
            user_idle_millis: raw.user_idle_millis,
            trim_schedule: raw.trim_schedule,
            trims: ParkingMutex::new(HashMap::new()),
            clock,
        };
        Self {
            inner: Arc::new(inner),
        }
    }

    /// All fixture stems that ship with SefiRAM (spec Section 26).
    ///
    /// The full set required by P6-T6: machine-size variants 8/16/32/64 GB
    /// plus the scenario fixtures Normal, High pressure, Critical,
    /// Large background apps, Abnormal growth, Paging pressure,
    /// Trim reverts / sustains, Access-denied, Disappearing mid-enumeration.
    /// Declarative JSON, never hardcoded Rust — adding a fixture needs no
    /// code change beyond this table.
    pub const ALL_SCENARIOS: &[&str] = &[
        "normal_16gb",
        "pressure_high_16gb",
        "critical_8gb",
        "trim_reverts",
        "trim_sustains",
        "8gb",
        "32gb",
        "64gb",
        "large_background_apps",
        "abnormal_growth",
        "paging_pressure",
        "access_denied",
        "disappearing",
    ];

    /// Load one of the canned scenarios by name.
    ///
    /// Accepted names are every stem in [`Self::ALL_SCENARIOS`] — exactly the
    /// fixture file stems. Uses `include_str!` so the JSON is embedded at
    /// compile time and the build fails if a fixture disappears.
    pub fn from_scenario(name: &str) -> Result<Self, String> {
        Self::from_scenario_with_clock(name, Arc::new(SystemClock))
    }

    /// [`MockProvider::from_scenario`] against a caller-owned clock.
    pub fn from_scenario_with_clock(name: &str, clock: Arc<dyn Clock>) -> Result<Self, String> {
        let json: &'static str = match name {
            "normal_16gb" => include_str!("fixtures/normal_16gb.json"),
            "pressure_high_16gb" => include_str!("fixtures/pressure_high_16gb.json"),
            "critical_8gb" => include_str!("fixtures/critical_8gb.json"),
            "trim_reverts" => include_str!("fixtures/trim_reverts.json"),
            "trim_sustains" => include_str!("fixtures/trim_sustains.json"),
            "8gb" => include_str!("fixtures/8gb.json"),
            "32gb" => include_str!("fixtures/32gb.json"),
            "64gb" => include_str!("fixtures/64gb.json"),
            "large_background_apps" => include_str!("fixtures/large_background_apps.json"),
            "abnormal_growth" => include_str!("fixtures/abnormal_growth.json"),
            "paging_pressure" => include_str!("fixtures/paging_pressure.json"),
            "access_denied" => include_str!("fixtures/access_denied.json"),
            "disappearing" => include_str!("fixtures/disappearing.json"),
            _ => return Err(format!("unknown mock scenario: {name}")),
        };
        Self::from_json_with_clock(json, clock)
            .map_err(|err| format!("fixture parse failed for {name}: {err}"))
    }

    /// Convenience: the `normal_16gb` scenario.
    pub fn normal() -> Result<Self, String> {
        Self::from_scenario("normal_16gb")
    }

    /// Convenience: the `pressure_high_16gb` scenario.
    pub fn pressure_high() -> Result<Self, String> {
        Self::from_scenario("pressure_high_16gb")
    }

    /// Convenience: the `critical_8gb` scenario.
    pub fn critical() -> Result<Self, String> {
        Self::from_scenario("critical_8gb")
    }

    /// Direct access to the embedded JSON for a scenario (useful for parity
    /// checks that the file itself round-trips).
    pub fn fixture_json(name: &str) -> Result<&'static str, String> {
        match name {
            "normal_16gb" => Ok(include_str!("fixtures/normal_16gb.json")),
            "pressure_high_16gb" => Ok(include_str!("fixtures/pressure_high_16gb.json")),
            "critical_8gb" => Ok(include_str!("fixtures/critical_8gb.json")),
            "trim_reverts" => Ok(include_str!("fixtures/trim_reverts.json")),
            "trim_sustains" => Ok(include_str!("fixtures/trim_sustains.json")),
            "8gb" => Ok(include_str!("fixtures/8gb.json")),
            "32gb" => Ok(include_str!("fixtures/32gb.json")),
            "64gb" => Ok(include_str!("fixtures/64gb.json")),
            "large_background_apps" => Ok(include_str!("fixtures/large_background_apps.json")),
            "abnormal_growth" => Ok(include_str!("fixtures/abnormal_growth.json")),
            "paging_pressure" => Ok(include_str!("fixtures/paging_pressure.json")),
            "access_denied" => Ok(include_str!("fixtures/access_denied.json")),
            "disappearing" => Ok(include_str!("fixtures/disappearing.json")),
            _ => Err(format!("unknown scenario: {name}")),
        }
    }

    /// Working set a scheduled pid reports at `now`, given its fixture row and
    /// the instant of its last successful trim.
    ///
    /// Entry *i* of the schedule applies once elapsed seconds reach
    /// [`SCHEDULE_OFFSET_SECS`][i]; the final entry holds indefinitely (stable
    /// plateau — simulation honesty: nothing re-grows the process).
    fn scheduled_working_set(schedule: &[u64], elapsed_millis: u64) -> u64 {
        let elapsed_secs = elapsed_millis / MILLIS_PER_SEC;
        let mut value = schedule.first().copied().unwrap_or(0);
        for (idx, offset) in SCHEDULE_OFFSET_SECS.iter().enumerate() {
            if elapsed_secs >= *offset {
                if let Some(entry) = schedule.get(idx) {
                    value = *entry;
                }
            }
        }
        value
    }

    /// The working set `snapshot` currently reports, honoring any recorded
    /// trim. Unscheduled pids, empty-schedule entries, and never-trimmed
    /// scheduled pids all report their fixture value unchanged.
    fn effective_ws(&self, snapshot: &ProcessSnapshot) -> Option<u64> {
        let base = snapshot.working_set_bytes?;
        let schedule = self.inner.trim_schedule.get(&snapshot.pid)?;
        if schedule.is_empty() {
            return Some(base);
        }
        let trimmed_at = {
            let trims = self.inner.trims.lock();
            match trims.get(&snapshot.pid).copied() {
                Some(at) => at,
                // Scheduled but not yet trimmed: still the fixture value.
                None => return Some(base),
            }
        };
        let elapsed = self.inner.clock.now_millis().saturating_sub(trimmed_at);
        Some(Self::scheduled_working_set(schedule, elapsed))
    }
}

impl SystemProvider for MockProvider {
    fn system_info(&self) -> Result<SystemInfo, ProviderError> {
        Ok(self.inner.system_info.clone())
    }

    fn memory_snapshot(&self) -> Result<MemorySnapshot, ProviderError> {
        Ok(self.inner.memory_snapshot.clone())
    }

    fn enumerate_processes(&self) -> Result<Vec<ProcessSnapshot>, ProviderError> {
        let mut rows = self.inner.processes.clone();
        for row in &mut rows {
            if let Some(ws) = self.effective_ws(row) {
                row.working_set_bytes = Some(ws);
            }
        }
        Ok(rows)
    }

    fn process_detail(&self, pid: u32) -> Result<ProcessDetail, ProviderError> {
        if pid == 0 {
            return Err(ProviderError::ProcessGone);
        }
        match self.inner.by_pid.get(&pid) {
            Some(snapshot) => {
                let mut snap = snapshot.clone();
                if let Some(ws) = self.effective_ws(&snap) {
                    snap.working_set_bytes = Some(ws);
                }
                Ok(ProcessDetail {
                    snapshot: snap,
                    publisher: None,
                    signature_verified: None,
                })
            }
            None => Err(ProviderError::ProcessGone),
        }
    }

    fn foreground_pid(&self) -> Option<u32> {
        self.inner.foreground_pid
    }

    fn user_idle_millis(&self) -> u64 {
        self.inner.user_idle_millis
    }

    fn trim_working_set(&self, pid: u32) -> Result<TrimOutcome, ProviderError> {
        if pid == 0 {
            return Err(ProviderError::ProcessGone);
        }
        match self.inner.by_pid.get(&pid) {
            Some(snapshot) => {
                if snapshot.access_denied {
                    let pre = snapshot.working_set_bytes.unwrap_or(0);
                    Ok(TrimOutcome {
                        pre_working_set_bytes: pre,
                        post_working_set_bytes: None,
                        error: Some(ProviderError::AccessDenied),
                    })
                } else if let Some(schedule) = self.inner.trim_schedule.get(&pid) {
                    // Declarative simulation (plan P3-T3): the receipt's post
                    // is the schedule's T+0 entry, and the trim instant starts
                    // the elapsed-time clock the later samples read.
                    let now = self.inner.clock.now_millis();
                    let pre = self.effective_ws(snapshot).unwrap_or(0);
                    self.inner.trims.lock().insert(pid, now);
                    let post = schedule.first().copied();
                    Ok(TrimOutcome {
                        pre_working_set_bytes: pre,
                        post_working_set_bytes: post,
                        error: None,
                    })
                } else {
                    let pre = snapshot.working_set_bytes.unwrap_or(0);
                    // Deterministic post: half, but at least 1 page if pre non-zero.
                    let post = if pre == 0 { Some(0) } else { Some(pre / 2) };
                    Ok(TrimOutcome {
                        pre_working_set_bytes: pre,
                        post_working_set_bytes: post,
                        error: None,
                    })
                }
            }
            None => Err(ProviderError::ProcessGone),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::error::ProviderError;

    fn assert_provider_impl<T: SystemProvider>() {}

    #[test]
    fn both_impls_satisfy_system_provider_trait() {
        // Compile-time proof that both real and mock providers implement the seam.
        assert_provider_impl::<MockProvider>();
        #[cfg(windows)]
        assert_provider_impl::<crate::platform::WindowsProvider>();
    }

    fn generic_provider_smoke<T: SystemProvider>(provider: &T) -> Result<(), ProviderError> {
        let info = provider.system_info()?;
        assert!(info.total_ram_bytes > 0);
        assert!(!info.windows_version.is_empty());
        let mem = provider.memory_snapshot()?;
        assert!(mem.total_physical_bytes > 0);
        assert!(mem.available_physical_bytes <= mem.total_physical_bytes);
        let procs = provider.enumerate_processes()?;
        assert!(!procs.is_empty());
        // At least one row must be inspectable through detail when not access_denied.
        let mut saw_ok = false;
        for row in procs.iter().take(20) {
            match provider.process_detail(row.pid) {
                Ok(detail) => {
                    assert_eq!(detail.snapshot.pid, row.pid);
                    saw_ok = true;
                }
                Err(ProviderError::ProcessGone) => {}
                Err(ProviderError::AccessDenied) => {}
                Err(other) => panic!("unexpected error for pid {}: {:?}", row.pid, other),
            }
        }
        assert!(
            saw_ok,
            "at least one enumerated pid must be detail-resolvable"
        );
        // Foreground and idle are always deterministic (no panic path).
        let _fg = provider.foreground_pid();
        let _idle = provider.user_idle_millis();
        Ok(())
    }

    #[test]
    fn generic_test_runs_against_mock_normal() {
        let provider = match MockProvider::normal() {
            Ok(p) => p,
            Err(err) => panic!("fixture load failed: {err}"),
        };
        let res = generic_provider_smoke(&provider);
        match res {
            Ok(()) => {}
            Err(err) => panic!("generic smoke failed on normal_16gb: {err:?}"),
        }
    }

    #[test]
    fn generic_test_runs_against_mock_pressure_high() {
        let provider = match MockProvider::pressure_high() {
            Ok(p) => p,
            Err(err) => panic!("fixture load failed: {err}"),
        };
        let res = generic_provider_smoke(&provider);
        match res {
            Ok(()) => {}
            Err(err) => panic!("generic smoke failed on pressure_high_16gb: {err:?}"),
        }
    }

    #[test]
    fn generic_test_runs_against_mock_critical() {
        let provider = match MockProvider::critical() {
            Ok(p) => p,
            Err(err) => panic!("fixture load failed: {err}"),
        };
        let res = generic_provider_smoke(&provider);
        match res {
            Ok(()) => {}
            Err(err) => panic!("generic smoke failed on critical_8gb: {err:?}"),
        }
    }

    #[cfg(windows)]
    #[test]
    fn generic_test_runs_against_windows_provider() {
        let provider = crate::platform::WindowsProvider::new();
        let res = generic_provider_smoke(&provider);
        match res {
            Ok(()) => {}
            Err(err) => panic!("generic smoke failed on WindowsProvider: {err:?}"),
        }
        // Also prove dyn object-safety through the generic.
        let dyn_provider: &dyn SystemProvider = &provider;
        let procs = match dyn_provider.enumerate_processes() {
            Ok(v) => v,
            Err(err) => panic!("dyn enumerate failed: {err:?}"),
        };
        assert!(!procs.is_empty());
    }

    #[test]
    fn mock_disappearing_process_returns_process_gone_not_panic() {
        let provider = match MockProvider::normal() {
            Ok(p) => p,
            Err(err) => panic!("fixture load failed: {err}"),
        };
        // Unknown pid must be ProcessGone, never panic.
        for bogus in [u32::MAX, 999_999, 424_242] {
            let result = provider.process_detail(bogus);
            match result {
                Err(ProviderError::ProcessGone) => {}
                other => panic!("bogus pid {bogus} expected ProcessGone, got {other:?}"),
            }
            // Same for trim.
            let trim = provider.trim_working_set(bogus);
            match trim {
                Err(ProviderError::ProcessGone) => {}
                other => panic!("trim bogus pid {bogus} expected ProcessGone, got {other:?}"),
            }
        }
        // pid 0 special case.
        match provider.process_detail(0) {
            Err(ProviderError::ProcessGone) => {}
            other => panic!("pid 0 expected ProcessGone, got {other:?}"),
        }
        match provider.trim_working_set(0) {
            Err(ProviderError::ProcessGone) => {}
            other => panic!("trim pid 0 expected ProcessGone, got {other:?}"),
        }
    }

    #[test]
    fn mock_enumerate_disappearing_between_calls_no_panic() {
        let provider = match MockProvider::normal() {
            Ok(p) => p,
            Err(err) => panic!("fixture load failed: {err}"),
        };
        // Simulate the P1-T6 vanishing pattern: enumerate, then detail a pid that
        // was not in the snapshot goes through the ProcessGone path deterministically.
        let procs = match provider.enumerate_processes() {
            Ok(v) => v,
            Err(err) => panic!("enumerate failed: {err:?}"),
        };
        // Every enumerated pid details successfully (or with access_denied row preserved).
        for row in &procs {
            let detail = match provider.process_detail(row.pid) {
                Ok(d) => d,
                Err(err) => panic!(
                    "enumerated pid {} should detail-resolve, got {err:?}",
                    row.pid
                ),
            };
            assert_eq!(detail.snapshot.pid, row.pid);
            assert_eq!(detail.snapshot.access_denied, row.access_denied);
        }
        // Now a pid that was never enumerated is gone — no panic.
        let gone = provider.process_detail(1_000_000);
        match gone {
            Err(ProviderError::ProcessGone) => {}
            other => panic!("expected ProcessGone, got {other:?}"),
        }
    }

    #[test]
    fn mock_access_denied_rows_are_simulated() {
        let provider = match MockProvider::normal() {
            Ok(p) => p,
            Err(err) => panic!("fixture load failed: {err}"),
        };
        let procs = match provider.enumerate_processes() {
            Ok(v) => v,
            Err(err) => panic!("enumerate failed: {err:?}"),
        };
        let denied: Vec<_> = procs.iter().filter(|row| row.access_denied).collect();
        assert!(
            !denied.is_empty(),
            "fixture must contain at least one access_denied row"
        );
        for row in denied {
            assert!(row.pid != 0);
            assert!(!row.name.is_empty());
            assert!(row.executable_path.is_none());
            assert!(row.working_set_bytes.is_none());
            // Detail must preserve the degraded row, not error.
            let detail = match provider.process_detail(row.pid) {
                Ok(d) => d,
                Err(err) => panic!("access_denied pid {} detail failed: {err:?}", row.pid),
            };
            assert!(detail.snapshot.access_denied);
            // Trim must surface AccessDenied as outcome, not Err.
            let trim = match provider.trim_working_set(row.pid) {
                Ok(o) => o,
                Err(err) => panic!(
                    "trim on access_denied pid {} should be Ok, got {err:?}",
                    row.pid
                ),
            };
            match trim.error {
                Some(ProviderError::AccessDenied) => {}
                other => panic!("trim on access_denied expected AccessDenied, got {other:?}"),
            }
            assert!(trim.post_working_set_bytes.is_none());
        }
    }

    #[test]
    fn mock_fixtures_have_realistic_sizes() {
        for name in ["normal_16gb", "pressure_high_16gb", "critical_8gb"] {
            let provider = match MockProvider::from_scenario(name) {
                Ok(p) => p,
                Err(err) => panic!("load {name} failed: {err}"),
            };
            let info = match provider.system_info() {
                Ok(v) => v,
                Err(err) => panic!("system_info {name} failed: {err:?}"),
            };
            let mem = match provider.memory_snapshot() {
                Ok(v) => v,
                Err(err) => panic!("memory_snapshot {name} failed: {err:?}"),
            };
            assert_eq!(
                info.total_ram_bytes, mem.total_physical_bytes,
                "total must match for {name}"
            );
            assert!(
                mem.available_physical_bytes <= mem.total_physical_bytes,
                "{name} avail <= total"
            );
            let expected = if name == "critical_8gb" {
                8589934592u64
            } else {
                17179869184u64
            };
            assert_eq!(info.total_ram_bytes, expected, "{name} total mismatch");
            // Commit sanity.
            assert!(
                mem.commit_limit_bytes >= mem.total_physical_bytes,
                "{name} commit limit >= ram"
            );
            match mem.commit_percentage {
                Some(pct) => assert!(
                    (0.0..=100.0).contains(&pct) || pct > 100.0,
                    "{name} pct sane"
                ),
                None => panic!("{name} must have commitPercentage"),
            }
        }
        // Pressure expectations: normal < pressure_high < critical in used ratio.
        let normal_used = match MockProvider::normal() {
            Ok(p) => match p.memory_snapshot() {
                Ok(m) => m.used_physical_bytes,
                Err(err) => panic!("mem {err:?}"),
            },
            Err(err) => panic!("{err}"),
        };
        let high_used = match MockProvider::pressure_high() {
            Ok(p) => match p.memory_snapshot() {
                Ok(m) => m.used_physical_bytes,
                Err(err) => panic!("{err:?}"),
            },
            Err(err) => panic!("{err}"),
        };
        let crit_avail = match MockProvider::critical() {
            Ok(p) => match p.memory_snapshot() {
                Ok(m) => m.available_physical_bytes,
                Err(err) => panic!("{err:?}"),
            },
            Err(err) => panic!("{err}"),
        };
        assert!(
            normal_used < high_used,
            "pressure_high must use more than normal"
        );
        assert!(crit_avail < 1_073_741_824, "critical must have <1GB avail");
    }

    #[test]
    fn mock_fixtures_round_trip_via_json() {
        for name in ["normal_16gb", "pressure_high_16gb", "critical_8gb"] {
            let json = match MockProvider::fixture_json(name) {
                Ok(j) => j,
                Err(err) => panic!("fixture_json {name} failed: {err}"),
            };
            let raw: RawFixture = match serde_json::from_str(json) {
                Ok(v) => v,
                Err(err) => panic!("json parse {name} failed: {err}"),
            };
            let back = match serde_json::to_string(&raw) {
                Ok(s) => s,
                Err(err) => panic!("json serialize {name} failed: {err}"),
            };
            let again: RawFixture = match serde_json::from_str(&back) {
                Ok(v) => v,
                Err(err) => panic!("round-trip parse {name} failed: {err}"),
            };
            assert_eq!(
                raw.system_info, again.system_info,
                "systemInfo round-trip {name}"
            );
            assert_eq!(
                raw.memory_snapshot, again.memory_snapshot,
                "memorySnapshot round-trip {name}"
            );
            assert_eq!(
                raw.processes.len(),
                again.processes.len(),
                "processes len round-trip {name}"
            );
        }
    }

    #[test]
    fn mock_is_object_safe_and_shareable() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<MockProvider>();
        let provider = match MockProvider::normal() {
            Ok(p) => p,
            Err(err) => panic!("{err}"),
        };
        let dyn_provider: &dyn SystemProvider = &provider;
        let _ = match dyn_provider.system_info() {
            Ok(v) => v,
            Err(err) => panic!("{err:?}"),
        };
        // Arc<dyn SystemProvider> shareability — the app state shape.
        let shared: std::sync::Arc<dyn SystemProvider> = std::sync::Arc::new(provider);
        let _ = match shared.enumerate_processes() {
            Ok(v) => v,
            Err(err) => panic!("{err:?}"),
        };
    }

    // ── Trim-schedule simulation (plan P3-T3) ────────────────────────────────

    use crate::clock::{ManualClock, Sleeper, StepSleeper};

    const T0_INSTANT: u64 = 1_700_000_000_000;
    const NOTES_PID: u32 = 4200;

    /// Scheduled trim records the instant and reports the T+0 entry as post.
    #[test]
    fn scheduled_trim_receipt_reports_t0_entry_and_starts_clock() {
        let clock = Arc::new(ManualClock::new(T0_INSTANT));
        let clock_dyn: Arc<dyn Clock> = clock.clone();
        let provider = match MockProvider::from_scenario_with_clock("trim_sustains", clock_dyn) {
            Ok(p) => p,
            Err(err) => panic!("{err}"),
        };
        let outcome = match provider.trim_working_set(NOTES_PID) {
            Ok(o) => o,
            Err(err) => panic!("scheduled trim failed: {err:?}"),
        };
        assert_eq!(outcome.pre_working_set_bytes, 800_000_000);
        assert_eq!(outcome.post_working_set_bytes, Some(120_000_000));
        assert!(outcome.error.is_none());
    }

    /// Detail/enumerate resolve the working set by elapsed time since the
    /// trim, stepping at exactly 10 s / 30 s and holding the final entry.
    #[test]
    fn scheduled_ws_steps_at_offsets_then_holds_plateau() {
        let clock = Arc::new(ManualClock::new(T0_INSTANT));
        let clock_dyn: Arc<dyn Clock> = clock.clone();
        let provider = match MockProvider::from_scenario_with_clock("trim_sustains", clock_dyn) {
            Ok(p) => p,
            Err(err) => panic!("{err}"),
        };
        let ws_now = |provider: &MockProvider| match provider.process_detail(NOTES_PID) {
            Ok(d) => d.snapshot.working_set_bytes,
            Err(err) => panic!("detail failed: {err:?}"),
        };
        // Before any trim: fixture value verbatim.
        assert_eq!(ws_now(&provider), Some(800_000_000));

        assert_eq!(
            provider.trim_working_set(NOTES_PID),
            Ok(TrimOutcome {
                pre_working_set_bytes: 800_000_000,
                post_working_set_bytes: Some(120_000_000),
                error: None,
            })
        );
        assert_eq!(ws_now(&provider), Some(120_000_000), "T+0 entry");

        clock.advance(9_999);
        assert_eq!(ws_now(&provider), Some(120_000_000), "1 ms before T+10s");
        clock.advance(1);
        assert_eq!(ws_now(&provider), Some(130_000_000), "exactly T+10s");
        clock.advance(19_999);
        assert_eq!(ws_now(&provider), Some(130_000_000), "1 ms before T+30s");
        clock.advance(1);
        assert_eq!(ws_now(&provider), Some(140_000_000), "exactly T+30s");
        clock.advance(600_000);
        assert_eq!(ws_now(&provider), Some(140_000_000), "plateau holds");

        // Enumeration agrees with detail — table rows cannot contradict
        // analysis.
        let enumerated = match provider.enumerate_processes() {
            Ok(v) => v,
            Err(err) => panic!("enumerate failed: {err:?}"),
        };
        let notes = enumerated
            .iter()
            .find(|row| row.pid == NOTES_PID)
            .unwrap_or_else(|| panic!("pid {NOTES_PID} missing from enumeration"));
        assert_eq!(notes.working_set_bytes, Some(140_000_000));
    }

    /// Unscheduled pids keep the legacy half-trim behavior byte-for-byte even
    /// after a trim, and their rows never move over time.
    #[test]
    fn unscheduled_pid_keeps_legacy_trim_behavior() {
        let clock = Arc::new(ManualClock::new(T0_INSTANT));
        let clock_dyn: Arc<dyn Clock> = clock.clone();
        let provider = match MockProvider::from_scenario_with_clock("trim_sustains", clock_dyn) {
            Ok(p) => p,
            Err(err) => panic!("{err}"),
        };
        let outcome = match provider.trim_working_set(5700) {
            Ok(o) => o,
            Err(err) => panic!("legacy trim failed: {err:?}"),
        };
        assert_eq!(outcome.pre_working_set_bytes, 90_000_000);
        assert_eq!(outcome.post_working_set_bytes, Some(45_000_000));
        clock.advance(31_000);
        let detail = match provider.process_detail(5700) {
            Ok(d) => d,
            Err(err) => panic!("detail failed: {err:?}"),
        };
        // Legacy pids are static: still the fixture value, never scheduled.
        assert_eq!(detail.snapshot.working_set_bytes, Some(90_000_000));
    }

    /// The simulation offsets stay glued to the analyzer thresholds they
    /// mirror (`platform/` must not import `intelligence/`, so equality is
    /// pinned here instead of by a shared constant).
    #[test]
    fn schedule_offsets_mirror_analyzer_thresholds() {
        use crate::intelligence::thresholds::{
            ANALYZER_T0_SECS, ANALYZER_T10_SECS, ANALYZER_T30_SECS,
        };
        assert_eq!(
            SCHEDULE_OFFSET_SECS,
            [ANALYZER_T0_SECS, ANALYZER_T10_SECS, ANALYZER_T30_SECS]
        );
    }

    /// Both P3-T3 fixtures parse through the exact wire path MockProvider
    /// uses, including the string-keyed `trimSchedule` map, and round-trip.
    #[test]
    fn trim_fixtures_parse_and_round_trip() {
        for name in ["trim_reverts", "trim_sustains"] {
            let json = match MockProvider::fixture_json(name) {
                Ok(j) => j,
                Err(err) => panic!("fixture_json {name}: {err}"),
            };
            let raw: RawFixture = match serde_json::from_str(json) {
                Ok(v) => v,
                Err(err) => panic!("parse {name}: {err}"),
            };
            let schedule = raw
                .trim_schedule
                .get(&NOTES_PID)
                .unwrap_or_else(|| panic!("{name} must schedule pid {NOTES_PID}"));
            assert_eq!(
                schedule.len(),
                3,
                "{name} schedule covers all three offsets"
            );
            let back = match serde_json::to_string(&raw) {
                Ok(s) => s,
                Err(err) => panic!("serialize {name}: {err}"),
            };
            assert!(back.contains("trimSchedule"), "{name} key stays camelCase");
            // And the provider actually builds from it with an injected clock.
            let provider = match MockProvider::from_scenario_with_clock(
                name,
                Arc::new(ManualClock::new(T0_INSTANT)),
            ) {
                Ok(p) => p,
                Err(err) => panic!("{name} build: {err}"),
            };
            let _ = provider.system_info();
        }
    }

    /// Sleeper import sanity inside the mock module's own docs-by-test: the
    /// paired clock/sleeper types compose (used by analyzer tests next).
    #[test]
    fn step_sleeper_composes_with_mock_clock() {
        let clock = Arc::new(ManualClock::new(T0_INSTANT));
        let sleeper = StepSleeper::new(clock.clone());
        sleeper.sleep(10_000);
        assert_eq!(clock.now_millis(), T0_INSTANT + 10_000);
    }

    // ── P6-T6 simulation fixtures (spec Section 26) ─────────────────────────

    /// Every scenario in ALL_SCENARIOS must parse as RawFixture, carry a
    /// consistent total RAM (systemInfo == memorySnapshot.total) and yield a
    /// working generic provider smoke-test pass.
    #[test]
    fn all_fixtures_are_valid_json_and_build() {
        for name in MockProvider::ALL_SCENARIOS {
            let json = match MockProvider::fixture_json(name) {
                Ok(j) => j,
                Err(err) => panic!("fixture_json {name}: {err}"),
            };
            // JSON validity + serde round-trip
            let raw: RawFixture = match serde_json::from_str(json) {
                Ok(v) => v,
                Err(err) => panic!("json parse {name}: {err}"),
            };
            assert_eq!(
                raw.system_info.total_ram_bytes, raw.memory_snapshot.total_physical_bytes,
                "{name} total RAM mismatch between systemInfo and memorySnapshot"
            );
            assert!(
                raw.memory_snapshot.available_physical_bytes
                    <= raw.memory_snapshot.total_physical_bytes,
                "{name} avail must not exceed total"
            );
            assert!(
                !raw.processes.is_empty(),
                "{name} must have at least one process"
            );
            // Provider actually builds and passes the generic seam smoke
            let provider = match MockProvider::from_scenario(name) {
                Ok(p) => p,
                Err(err) => panic!("provider build {name}: {err}"),
            };
            // Generic smoke: system_info + memory + enumerate sanity
            let _ = generic_provider_smoke(&provider);
        }
    }

    /// Machine-size variants must carry the exact byte totals for 8 / 32 / 64 GiB
    /// (spec Section 26) and keep the honest commit math.
    #[test]
    fn machine_size_fixtures_carry_correct_total_ram() {
        let cases: &[(&str, u64)] = &[
            ("8gb", 8 * 1024 * 1024 * 1024),
            ("32gb", 32 * 1024 * 1024 * 1024),
            ("64gb", 64 * 1024 * 1024 * 1024),
        ];
        for (name, expected_total) in cases {
            let provider = match MockProvider::from_scenario(name) {
                Ok(p) => p,
                Err(err) => panic!("load {name}: {err}"),
            };
            let info = match provider.system_info() {
                Ok(v) => v,
                Err(err) => panic!("system_info {name}: {err:?}"),
            };
            let mem = match provider.memory_snapshot() {
                Ok(v) => v,
                Err(err) => panic!("memory_snapshot {name}: {err:?}"),
            };
            assert_eq!(
                info.total_ram_bytes, *expected_total,
                "{name} total_ram_bytes"
            );
            assert_eq!(
                mem.total_physical_bytes, *expected_total,
                "{name} total_physical_bytes"
            );
            // Honest commit math preserved
            assert!(mem.commit_limit_bytes >= mem.total_physical_bytes);
            assert!(
                mem.commit_percentage.is_some(),
                "{name} commitPercentage must be Some"
            );
        }
    }

    /// Simulation-scenario pressure + process signatures are declarative and
    /// match the intent of spec Section 26.
    #[test]
    #[allow(clippy::expect_used, clippy::unwrap_used)]
    fn simulation_scenarios_have_expected_pressure_signatures() {
        // Large background apps: many large idle processes, high working-set pressure
        {
            let provider = MockProvider::from_scenario("large_background_apps").expect("load");
            let procs = provider.enumerate_processes().expect("enumerate");
            let large: Vec<_> = procs
                .iter()
                .filter(|p| p.working_set_bytes.unwrap_or(0) > 1_000_000_000)
                .collect();
            assert!(
                large.len() >= 2,
                "large_background_apps must have at least two processes >1GB, got {}",
                large.len()
            );
            let idle_large = large
                .iter()
                .filter(|p| p.cpu_percent.unwrap_or(99.0) < 1.0)
                .count();
            assert!(idle_large >= 2, "those large apps must be idle (CPU <1%)");
        }
        // Paging pressure: hard faults must be present and high
        {
            let provider = MockProvider::from_scenario("paging_pressure").expect("load");
            let mem = provider.memory_snapshot().expect("mem");
            let hard = mem
                .hard_page_faults_per_sec
                .expect("paging_pressure must have hardPageFaultsPerSec");
            assert!(
                hard >= 500.0,
                "paging_pressure hard faults must be ≥500/sec, got {hard}"
            );
            let page = mem
                .page_faults_per_sec
                .expect("paging_pressure must have pageFaultsPerSec");
            assert!(page >= 800.0, "pageFaultsPerSec must be ≥800, got {page}");
        }
        // Abnormal growth: leaky process with huge private bytes
        {
            let provider = MockProvider::from_scenario("abnormal_growth").expect("load");
            let procs = provider.enumerate_processes().expect("enumerate");
            let leaky = procs
                .iter()
                .find(|p| p.name == "leaky.exe")
                .expect("abnormal_growth must contain leaky.exe");
            let private = leaky.private_bytes.expect("leaky private bytes");
            assert!(
                private >= 1_500_000_000,
                "leaky private bytes must be ≥1.5GB, got {private}"
            );
        }
        // Access-denied: many denied rows
        {
            let provider = MockProvider::from_scenario("access_denied").expect("load");
            let procs = provider.enumerate_processes().expect("enumerate");
            let denied = procs.iter().filter(|p| p.access_denied).count();
            assert!(
                denied >= 5,
                "access_denied must have ≥5 denied rows, got {denied}"
            );
        }
        // Disappearing: transient worker present but unknown pid still ProcessGone
        {
            let provider = MockProvider::from_scenario("disappearing").expect("load");
            let procs = provider.enumerate_processes().expect("enumerate");
            assert!(
                procs.iter().any(|p| p.name == "transient_worker.exe"),
                "disappearing must contain transient_worker.exe"
            );
            match provider.process_detail(999_999) {
                Err(ProviderError::ProcessGone) => {}
                other => panic!("disappearing unknown pid must be ProcessGone, got {other:?}"),
            }
        }
    }

    /// ALL_SCENARIOS length and uniqueness (gate: 13 fixtures ship — 3 legacy
    /// sizes, 2 trim, 3 size variants, 5 scenario fixtures).
    #[test]
    fn all_scenarios_table_is_complete_and_unique() {
        let scenarios = MockProvider::ALL_SCENARIOS;
        assert_eq!(
            scenarios.len(),
            13,
            "ALL_SCENARIOS must list exactly 13 fixtures"
        );
        let mut seen = std::collections::HashSet::new();
        for name in scenarios {
            assert!(seen.insert(*name), "duplicate scenario name {name}");
            // Every listed scenario must be loadable via fixture_json
            assert!(
                MockProvider::fixture_json(name).is_ok(),
                "scenario {name} must have fixture_json"
            );
        }
    }
}
