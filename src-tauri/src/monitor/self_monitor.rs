//! SefiRAM's own resource monitor (plan P6-T2, spec Section 24).
//!
//! Spec Section 24: "Add a self-monitoring panel in Diagnostics showing
//! SefiRAM's own working set and CPU. If a RAM optimizer cannot show its own
//! numbers, it has no credibility." Budgets are ENFORCED, not aspirational:
//! idle RSS < 100 MB, average CPU < 1% on a 4-core (thresholds constants
//! `DIAGNOSTICS_IDLE_RSS_BUDGET_MB` / `DIAGNOSTICS_AVG_CPU_BUDGET_PERCENT`;
//! the frontend mirrors them as its SELF_* constants).
//!
//! Design:
//!
//! * [`SelfMonitor`] is pure aggregation over plain-data
//!   [`SelfProcessReading`]s — no OS calls here, so every rule is unit-testable.
//! * CPU percent reuses the ONE delta tracker the process table uses
//!   ([`CpuTracker`], spec Section 7 formula) keyed by our own constant pid,
//!   so the self-panel and Task Manager agree by construction. First sample
//!   yields `None` (no baseline), exactly like every other row.
//! * Uptime derives from the process start time (`GetProcessTimes` creation)
//!   versus wall-clock now — the true process age, not "since monitoring".
//! * The sampler feeds one observation per memory-tier tick (no new polling
//!   loop); the command layer reads only latest tracked values.

use std::time::Instant;

use serde::Serialize;

use crate::monitor::cpu::CpuTracker;
use crate::platform::types::SelfProcessReading;

/// Wire shape of the self-monitoring panel (camelCase; TS mirror lives in
/// `src/lib/types.ts`). `None` = not yet observed or unreadable — rendered
/// as `—`, never zero (spec Section 6 honesty rule).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SelfMetrics {
    /// This process's identifier; always known.
    pub pid: u32,
    /// Own working set in bytes from the latest observation.
    pub working_set_bytes: Option<u64>,
    /// Own CPU percent (all cores basis) from the latest two observations.
    pub cpu_percent: Option<f32>,
    /// Seconds since this process started, at the latest observation.
    pub uptime_secs: Option<u64>,
}

/// Aggregator turning per-tick self readings into latest tracked values.
///
/// Owns a [`CpuTracker`] for the single-key delta math and remembers the most
/// recent observation of each metric. Deliberately NOT cumulative: the panel
/// shows current state, and history belongs to the leak test (P6-T3).
#[derive(Debug)]
pub struct SelfMonitor {
    pid: u32,
    cpu: CpuTracker,
    base: std::time::Instant,
    latest: Option<ObservedSelf>,
}

/// One accepted observation (post-aggregation values).
#[derive(Debug, Clone, PartialEq)]
struct ObservedSelf {
    working_set_bytes: Option<u64>,
    cpu_percent: Option<f32>,
    uptime_secs: Option<u64>,
}

impl SelfMonitor {
    /// Create a monitor for THIS process.
    pub fn new() -> Self {
        Self {
            pid: std::process::id(),
            cpu: CpuTracker::new(),
            base: Instant::now(),
            latest: None,
        }
    }

    /// Production entry point: observe with real wall time.
    ///
    /// `now_unix_ms` supplies the wall clock for the uptime computation;
    /// passing it keeps this struct clock-free otherwise (ManualClock-style
    /// tests inject both parameters instead of sleeping).
    pub fn observe(&mut self, reading: &SelfProcessReading, now: Instant, now_unix_ms: u64) {
        let wall_100ns = now
            .duration_since(self.base)
            .as_nanos()
            .checked_div(100)
            .and_then(|v| u64::try_from(v).ok());
        if let Some(wall_100ns) = wall_100ns {
            self.observe_at_wall(reading, wall_100ns, now_unix_ms);
        }
    }

    /// Deterministic core: observe using an explicit wall timestamp in
    /// 100-ns units — same test seam shape as `CpuTracker::update_at_wall`,
    /// so tests never sleep.
    ///
    /// A reading whose pid does not match OUR pid is ignored (defense in
    /// depth: the panel must never display another process's numbers).
    pub fn observe_at_wall(
        &mut self,
        reading: &SelfProcessReading,
        wall_100ns: u64,
        now_unix_ms: u64,
    ) {
        if reading.pid != self.pid {
            return;
        }
        let cpu_percent =
            reading
                .kernel_100ns
                .zip(reading.user_100ns)
                .and_then(|(kernel, user)| {
                    self.cpu.update_at_wall(
                        self.pid,
                        reading.start_time_ms,
                        kernel,
                        user,
                        wall_100ns,
                        reading.logical_cores,
                    )
                });
        // CpuTracker's shared formula natively yields f32 (its contract since
        // P1-T9); the wire carries it unchanged.
        let uptime_secs = reading
            .start_time_ms
            .map(|start| now_unix_ms.saturating_sub(start) / 1000);
        let observed = ObservedSelf {
            working_set_bytes: reading.working_set_bytes,
            cpu_percent,
            uptime_secs,
        };
        match &mut self.latest {
            Some(latest) => *latest = observed,
            None => self.latest = Some(observed),
        }
    }

    /// Latest tracked values. Before the first accepted observation the
    /// panel honestly reports pid plus all-`None` metrics — the command
    /// layer can therefore be total (never an error for "not yet sampled").
    pub fn snapshot(&self) -> SelfMetrics {
        let (working_set_bytes, cpu_percent, uptime_secs) = match &self.latest {
            Some(observed) => (
                observed.working_set_bytes,
                observed.cpu_percent,
                observed.uptime_secs,
            ),
            None => (None, None, None),
        };
        SelfMetrics {
            pid: self.pid,
            working_set_bytes,
            cpu_percent,
            uptime_secs,
        }
    }
}

impl Default for SelfMonitor {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIB: u64 = 1024 * 1024;

    fn reading(ws: Option<u64>, start_ms: Option<u64>, k: u64, u: u64) -> SelfProcessReading {
        SelfProcessReading {
            pid: std::process::id(),
            logical_cores: 4,
            working_set_bytes: ws,
            start_time_ms: start_ms,
            kernel_100ns: Some(k),
            user_100ns: Some(u),
        }
    }

    #[test]
    fn before_first_observation_snapshot_is_pid_plus_honest_nones() {
        let monitor = SelfMonitor::new();
        let snap = monitor.snapshot();
        assert_eq!(snap.pid, std::process::id());
        assert_eq!(snap.working_set_bytes, None, "no sample yet — never 0");
        assert_eq!(snap.cpu_percent, None, "no sample yet — never 0");
        assert_eq!(snap.uptime_secs, None);
    }

    /// The plan-mandated known-working-set case: what goes in comes out.
    #[test]
    fn known_working_set_passes_through_verbatim() {
        let mut monitor = SelfMonitor::new();
        monitor.observe_at_wall(&reading(Some(64 * MIB), Some(0), 0, 0), 0, 90_000);
        assert_eq!(
            monitor.snapshot().working_set_bytes,
            Some(64 * MIB),
            "wire must carry the exact measured bytes"
        );
    }

    #[test]
    fn first_sample_cpu_is_none_second_sample_is_known_percent() {
        let mut monitor = SelfMonitor::new();
        // Baseline at wall 0 with zero accumulated CPU.
        monitor.observe_at_wall(&reading(Some(MIB), Some(0), 0, 0), 0, 0);
        let first = monitor.snapshot();
        assert_eq!(first.cpu_percent, None, "first tick has no baseline");

        // +100 ms CPU over exactly 1 s wall on 4 cores => 2.5%
        // (100-ns units: 100 ms = 1_000_000; 1 s = 10_000_000).
        monitor.observe_at_wall(
            &reading(Some(2 * MIB), Some(0), 1_000_000, 0),
            10_000_000,
            1_000,
        );
        let second = monitor.snapshot();
        let pct = second
            .cpu_percent
            .expect("second tick must produce a value");
        assert!((pct - 2.5).abs() < 0.001, "expected 2.5%, got {pct}");
        assert_eq!(second.working_set_bytes, Some(2 * MIB), "latest wins");
    }

    #[test]
    fn uptime_computes_from_process_start_time() {
        let mut monitor = SelfMonitor::new();
        // Process started 90_000 ms before "now" (now_unix_ms = 1_700_000_090_000).
        let start = 1_700_000_000_000u64;
        monitor.observe_at_wall(&reading(Some(MIB), Some(start), 0, 0), 0, 1_700_000_090_000);
        assert_eq!(monitor.snapshot().uptime_secs, Some(90));
    }

    #[test]
    fn missing_start_time_degrades_uptime_to_none_not_zero() {
        let mut monitor = SelfMonitor::new();
        monitor.observe_at_wall(&reading(Some(MIB), None, 0, 0), 0, 1_700_000_090_000);
        assert_eq!(monitor.snapshot().uptime_secs, None);
    }

    #[test]
    fn failed_working_set_read_degrades_to_none_not_stale_value() {
        let mut monitor = SelfMonitor::new();
        monitor.observe_at_wall(&reading(Some(MIB), Some(0), 0, 0), 0, 0);
        assert_eq!(monitor.snapshot().working_set_bytes, Some(MIB));
        // Next read fails (None): latest tracked value is honest absence —
        // showing yesterday's number would be a stale lie.
        monitor.observe_at_wall(&reading(None, Some(0), 0, 0), 10_000_000, 1_000);
        assert_eq!(monitor.snapshot().working_set_bytes, None);
    }

    #[test]
    fn foreign_pid_reading_is_ignored_entirely() {
        let mut monitor = SelfMonitor::new();
        let mut foreign = reading(Some(999 * MIB), Some(0), 0, 0);
        foreign.pid = std::process::id() ^ 1;
        monitor.observe_at_wall(&foreign, 0, 0);
        assert_eq!(monitor.snapshot().working_set_bytes, None, "not our pid");
    }

    /// Real-host smoke (Windows only, like the P5-T5 elevation smoke):
    /// two live reads through the platform seam must produce a positive
    /// working set and our pid. No assertion on CPU beyond finiteness —
    /// scheduling noise on CI hosts is expected, and the value's honesty
    /// is pinned deterministically by the synthetic-delta test above.
    #[cfg(all(test, windows))]
    #[test]
    fn real_host_self_reads_are_sane() {
        use crate::clock::{Clock, SystemClock};
        use crate::platform::read_self_process;
        let mut monitor = SelfMonitor::new();
        let first = read_self_process();
        assert_eq!(first.pid, std::process::id());
        monitor.observe(&first, Instant::now(), SystemClock.now_millis());
        std::thread::sleep(std::time::Duration::from_millis(30));
        monitor.observe(
            &read_self_process(),
            Instant::now(),
            SystemClock.now_millis(),
        );
        let snap = monitor.snapshot();
        assert_eq!(snap.pid, std::process::id());
        let ws = snap.working_set_bytes.expect("own working set readable");
        assert!(ws > 0 && ws < (1 << 40), "implausible own working set {ws}");
        if let Some(pct) = snap.cpu_percent {
            assert!(pct.is_finite() && pct >= 0.0);
        }
    }
}
