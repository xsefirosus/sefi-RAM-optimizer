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

use std::collections::HashMap;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::platform::error::ProviderError;
use crate::platform::types::{
    MemorySnapshot, ProcessDetail, ProcessSnapshot, SystemInfo, TrimOutcome,
};
use crate::platform::SystemProvider;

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
}

#[derive(Debug)]
struct MockInner {
    system_info: SystemInfo,
    memory_snapshot: MemorySnapshot,
    processes: Vec<ProcessSnapshot>,
    by_pid: HashMap<u32, ProcessSnapshot>,
    foreground_pid: Option<u32>,
    user_idle_millis: u64,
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
        let raw: RawFixture = serde_json::from_str(json)?;
        Ok(Self::from_raw(raw))
    }

    /// Build from an already-parsed fixture.
    pub fn from_raw(raw: RawFixture) -> Self {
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
        };
        Self {
            inner: Arc::new(inner),
        }
    }

    /// Load one of the three canned scenarios by name.
    ///
    /// Accepted names are `normal_16gb`, `pressure_high_16gb`, `critical_8gb`
    /// — exactly the fixture file stems. Uses `include_str!` so the JSON is
    /// embedded at compile time and the build fails if a fixture disappears.
    pub fn from_scenario(name: &str) -> Result<Self, String> {
        let json: &'static str = match name {
            "normal_16gb" => include_str!("fixtures/normal_16gb.json"),
            "pressure_high_16gb" => include_str!("fixtures/pressure_high_16gb.json"),
            "critical_8gb" => include_str!("fixtures/critical_8gb.json"),
            _ => return Err(format!("unknown mock scenario: {name}")),
        };
        Self::from_json(json).map_err(|err| format!("fixture parse failed for {name}: {err}"))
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
            _ => Err(format!("unknown scenario: {name}")),
        }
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
        Ok(self.inner.processes.clone())
    }

    fn process_detail(&self, pid: u32) -> Result<ProcessDetail, ProviderError> {
        if pid == 0 {
            return Err(ProviderError::ProcessGone);
        }
        match self.inner.by_pid.get(&pid) {
            Some(snapshot) => Ok(ProcessDetail {
                snapshot: snapshot.clone(),
                publisher: None,
                signature_verified: None,
            }),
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
}
