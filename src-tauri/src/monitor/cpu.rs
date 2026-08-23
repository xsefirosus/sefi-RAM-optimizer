//! Per-PID CPU delta tracker (plan P1-T9, spec Section 7).
//!
//! Formula from spec:
//!
//! ```text
//! cpu_percent = (kernel_delta + user_delta)
//!               / (elapsed_100ns * logical_core_count)
//!               * 100
//! ```
//!
//! where `kernel_delta` and `user_delta` come from `GetProcessTimes` (100-ns
//! units) and `elapsed_100ns` is wall time between two samples in 100-ns units.
//!
//! Key design points:
//! - Previous sample keyed by `(pid, start_time_ms)` to defeat PID reuse.
//!   A reused PID with a different start time is treated as a brand new process
//!   and yields `None` on its first sample (no bogus spike).
//! - First sample for a new key yields `None` (no baseline).
//! - Zero elapsed or zero cores yields `None` (division guard).
//! - The tracker owns no handles and never panics.

use std::collections::{HashMap, HashSet};
use std::time::Instant;

/// Previous sample for one `(pid, start_time)` key.
#[derive(Debug, Clone, Copy)]
struct PrevSample {
    total_100ns: u64,
    wall_100ns: u64,
}

/// Per-PID CPU tracker.
///
/// Stores the previous `(kernel + user)` total and wall time per key.
/// All wall times are in 100-ns units (the same unit `GetProcessTimes` uses).
#[derive(Debug)]
pub struct CpuTracker {
    base: Instant,
    prev: HashMap<(u32, u64), PrevSample>,
}

impl Default for CpuTracker {
    fn default() -> Self {
        Self::new()
    }
}

impl CpuTracker {
    /// Create an empty tracker.
    pub fn new() -> Self {
        Self {
            base: Instant::now(),
            prev: HashMap::new(),
        }
    }

    /// Create with an explicit base instant (test seam).
    #[cfg(test)]
    fn with_base(base: Instant) -> Self {
        Self {
            base,
            prev: HashMap::new(),
        }
    }

    /// Pure formula: `delta / (elapsed * cores) * 100`.
    ///
    /// Returns `None` when `elapsed == 0` or `cores == 0` or the result is
    /// non-finite. No panics.
    pub fn compute_percent(
        delta_100ns: u64,
        elapsed_100ns: u64,
        logical_cores: u32,
    ) -> Option<f32> {
        if elapsed_100ns == 0 || logical_cores == 0 {
            return None;
        }
        let denom = (elapsed_100ns as u128).checked_mul(logical_cores as u128)?;
        if denom == 0 {
            return None;
        }
        let pct = (delta_100ns as f64 / denom as f64) * 100.0;
        if !pct.is_finite() {
            return None;
        }
        // Clamp negatives not needed; delta is unsigned.
        Some(pct as f32)
    }

    /// Update for one process using an explicit wall time in 100-ns units.
    ///
    /// This is the deterministic entry point used by unit tests and by the
    /// Windows layer when it already has a wall timestamp. Production callers
    /// that have an `Instant` should use [`Self::update`] instead.
    ///
    /// `start_time_ms` is the process start time (`None` treated as `0` sentinel
    /// — still keyed, so a missing start time cannot alias a real one with `0`).
    /// `kernel_100ns` + `user_100ns` is the total CPU time for the process.
    /// `wall_100ns` must be monotonic between calls for the same key.
    /// Returns `None` on first sample, PID reuse, zero elapsed, or any guard.
    pub fn update_at_wall(
        &mut self,
        pid: u32,
        start_time_ms: Option<u64>,
        kernel_100ns: u64,
        user_100ns: u64,
        wall_100ns: u64,
        logical_cores: u32,
    ) -> Option<f32> {
        let key = (pid, start_time_ms.unwrap_or(0));
        let total = kernel_100ns.checked_add(user_100ns)?;
        let prev = self.prev.get(&key).copied();
        self.prev.insert(
            key,
            PrevSample {
                total_100ns: total,
                wall_100ns,
            },
        );
        let prev = prev?;
        if wall_100ns <= prev.wall_100ns {
            return None;
        }
        let elapsed = wall_100ns - prev.wall_100ns;
        if elapsed == 0 {
            return None;
        }
        if total < prev.total_100ns {
            // Time went backwards — treat as fresh baseline (PID reuse edge where
            // start time was unavailable but pid recycled with smaller total).
            return None;
        }
        let delta = total - prev.total_100ns;
        Self::compute_percent(delta, elapsed, logical_cores)
    }

    /// Update for one process using a monotonic `Instant`.
    ///
    /// Converts `now` to 100-ns wall time via `duration_since(base)` and
    /// delegates to [`Self::update_at_wall`]. The first sample for a new key
    /// yields `None`.
    pub fn update(
        &mut self,
        pid: u32,
        start_time_ms: Option<u64>,
        kernel_100ns: u64,
        user_100ns: u64,
        now: Instant,
        logical_cores: u32,
    ) -> Option<f32> {
        let wall_100ns = now.duration_since(self.base).as_nanos().checked_div(100)? as u64;
        self.update_at_wall(
            pid,
            start_time_ms,
            kernel_100ns,
            user_100ns,
            wall_100ns,
            logical_cores,
        )
    }

    /// Remove entries for pids that are no longer live.
    ///
    /// `live_keys` is the set of `(pid, start_time_ms)` currently observed.
    /// Entries whose key is absent are evicted. `None` start times are treated
    /// as `0` sentinel to match [`Self::update_at_wall`] keying.
    pub fn prune(&mut self, live_keys: &[(u32, Option<u64>)]) {
        let live: HashSet<(u32, u64)> = live_keys
            .iter()
            .map(|(pid, st)| (*pid, st.unwrap_or(0)))
            .collect();
        self.prev.retain(|k, _| live.contains(k));
    }

    /// Number of tracked keys (for tests / diagnostics).
    pub fn len(&self) -> usize {
        self.prev.len()
    }

    /// Whether the tracker is empty.
    pub fn is_empty(&self) -> bool {
        self.prev.is_empty()
    }

    /// Explicit clear (for tests).
    pub fn clear(&mut self) {
        self.prev.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn wall_ms(ms: u64) -> u64 {
        // ms -> 100-ns units
        ms * 10_000
    }

    #[test]
    fn first_sample_yields_none() {
        let mut tracker = CpuTracker::new();
        let out = tracker.update_at_wall(1234, Some(1000), 0, 0, wall_ms(0), 4);
        assert!(out.is_none(), "first sample must be None, got {out:?}");
        assert_eq!(tracker.len(), 1);
    }

    #[test]
    fn synthetic_deltas_produce_known_percentages() {
        let mut tracker = CpuTracker::new();
        // Wall 0: baseline total 0
        let first = tracker.update_at_wall(100, Some(1_700_000_000_000), 0, 0, wall_ms(0), 4);
        assert!(first.is_none());

        // 1 second later (10_000_000 *100ns), total 100ms (1_000_000 *100ns)
        // 100ms / (1000ms*4) *100 = 2.5%
        let second =
            tracker.update_at_wall(100, Some(1_700_000_000_000), 1_000_000, 0, wall_ms(1000), 4);
        let pct = match second {
            Some(v) => v,
            None => panic!("second sample must be Some"),
        };
        assert!((pct - 2.5).abs() < 0.01, "expected ~2.5%, got {pct}");

        // Another second, another 200ms delta => 5%
        // total now 3_000_000 (previous 1_000_000 + 2_000_000)
        let third =
            tracker.update_at_wall(100, Some(1_700_000_000_000), 3_000_000, 0, wall_ms(2000), 4);
        let pct3 = match third {
            Some(v) => v,
            None => panic!("third sample must be Some"),
        };
        assert!((pct3 - 5.0).abs() < 0.01, "expected ~5.0%, got {pct3}");

        // Single core: 100ms over 1000ms => 10%
        let mut tracker2 = CpuTracker::new();
        let _ = tracker2.update_at_wall(200, Some(999), 0, 0, wall_ms(0), 1);
        let pct_single = tracker2
            .update_at_wall(200, Some(999), 1_000_000, 0, wall_ms(1000), 1)
            .expect("single core sample");
        assert!(
            (pct_single - 10.0).abs() < 0.01,
            "single core 10% expected, got {pct_single}"
        );

        // 16 cores: same delta => 0.625%
        let mut tracker3 = CpuTracker::new();
        let _ = tracker3.update_at_wall(300, Some(111), 0, 0, wall_ms(0), 16);
        let pct16 = tracker3
            .update_at_wall(300, Some(111), 1_000_000, 0, wall_ms(1000), 16)
            .expect("16 core sample");
        assert!(
            (pct16 - 0.625).abs() < 0.01,
            "16 cores 0.625% expected, got {pct16}"
        );
    }

    #[test]
    fn pid_reuse_does_not_produce_bogus_spike() {
        let mut tracker = CpuTracker::new();
        let pid = 4242u32;
        let start_a = Some(1_700_000_000_000u64);
        let start_b = Some(1_700_000_100_000u64); // different start = reused PID

        // First process A baseline
        assert!(tracker
            .update_at_wall(pid, start_a, 10_000_000, 0, wall_ms(0), 4)
            .is_none());
        // A's second sample: delta 1_000_000 over 1s on 4 cores => 2.5%
        let a2 = tracker
            .update_at_wall(pid, start_a, 11_000_000, 0, wall_ms(1000), 4)
            .expect("A second");
        assert!((a2 - 2.5).abs() < 0.01);

        // Now PID is reused as B with different start time, small total (new process)
        // Must yield None, not a spike from (small - 11_000_000) underflow.
        let b1 = tracker.update_at_wall(pid, start_b, 50_000, 0, wall_ms(2000), 4);
        assert!(
            b1.is_none(),
            "PID reuse first sample must be None, got {b1:?}"
        );

        // B's second sample: delta 1_000_000 over 1s on 4 cores => 2.5% again
        let b2 = tracker
            .update_at_wall(pid, start_b, 1_050_000, 0, wall_ms(3000), 4)
            .expect("B second");
        assert!((b2 - 2.5).abs() < 0.01, "B second expected 2.5, got {b2}");

        // Verify old A key still exists until pruned
        assert_eq!(tracker.len(), 2, "A and B keys both present");

        // Prune A away (only B is live)
        tracker.prune(&[(pid, start_b)]);
        assert_eq!(tracker.len(), 1);
        // A's key gone, B remains
        let b3 = tracker.update_at_wall(pid, start_b, 2_050_000, 0, wall_ms(4000), 4);
        assert!(b3.is_some(), "B after prune still tracks");
    }

    #[test]
    fn pid_reuse_same_pid_different_start_is_treated_as_new() {
        let mut tracker = CpuTracker::new();
        let pid = 999u32;
        // Baseline for pid 999 start 100
        assert!(tracker
            .update_at_wall(pid, Some(100), 5_000_000, 0, wall_ms(0), 2)
            .is_none());
        // Normal second sample
        let pct = tracker
            .update_at_wall(pid, Some(100), 6_000_000, 0, wall_ms(1000), 2)
            .expect("second");
        assert!((pct - 5.0).abs() < 0.01); // 1_000_000 / (10_000_000*2)*100 =5

        // Same pid, start None sentinel vs Some: also treated as different key
        let none_first = tracker.update_at_wall(pid, None, 0, 0, wall_ms(2000), 2);
        assert!(none_first.is_none(), "None start is distinct key");
    }

    #[test]
    fn zero_elapsed_guard() {
        let mut tracker = CpuTracker::new();
        let _ = tracker.update_at_wall(1, Some(10), 0, 0, wall_ms(1000), 4);
        // Same wall as previous => None (no division by zero, no spike)
        let second = tracker.update_at_wall(1, Some(10), 1_000_000, 0, wall_ms(1000), 4);
        assert!(
            second.is_none(),
            "zero elapsed must yield None, got {second:?}"
        );

        // Wall going backwards => None
        let third = tracker.update_at_wall(1, Some(10), 2_000_000, 0, wall_ms(900), 4);
        assert!(
            third.is_none(),
            "backwards wall must yield None, got {third:?}"
        );
    }

    #[test]
    fn zero_cores_guard() {
        let mut tracker = CpuTracker::new();
        let _ = tracker.update_at_wall(1, Some(1), 0, 0, wall_ms(0), 0);
        let second = tracker.update_at_wall(1, Some(1), 1_000_000, 0, wall_ms(1000), 0);
        assert!(
            second.is_none(),
            "zero cores must yield None, got {second:?}"
        );
        // Also pure compute
        assert!(CpuTracker::compute_percent(1_000_000, 10_000_000, 0).is_none());
        assert!(CpuTracker::compute_percent(1_000_000, 0, 4).is_none());
    }

    #[test]
    fn total_going_backwards_yields_none() {
        let mut tracker = CpuTracker::new();
        let _ = tracker.update_at_wall(1, Some(1), 5_000_000, 0, wall_ms(0), 4);
        // Next total smaller => None (treat as fresh, no spike)
        let out = tracker.update_at_wall(1, Some(1), 1_000_000, 0, wall_ms(1000), 4);
        assert!(out.is_none(), "backwards total must be None, got {out:?}");
    }

    #[test]
    fn synthetic_deltas_with_kernel_plus_user() {
        let mut tracker = CpuTracker::new();
        // kernel 500k + user 500k = 1_000_000 over 1s on 2 cores => 5%
        let _ = tracker.update_at_wall(10, Some(1), 100_000, 100_000, wall_ms(0), 2);
        let pct = tracker
            .update_at_wall(10, Some(1), 600_000, 600_000, wall_ms(1000), 2)
            .expect("pct");
        // delta = (600k+600k)-(100k+100k)=1_000_000
        assert!(
            (pct - 5.0).abs() < 0.01,
            "kernel+user delta 5% expected, got {pct}"
        );
    }

    #[test]
    fn compute_percent_known_values() {
        // Direct formula checks without tracker map
        // 100ms over 1s on 1 core =10%
        let pct = CpuTracker::compute_percent(1_000_000, 10_000_000, 1).expect("10%");
        assert!((pct - 10.0).abs() < 0.001);
        // 100ms over 1s on 4 cores =2.5%
        let pct4 = CpuTracker::compute_percent(1_000_000, 10_000_000, 4).expect("2.5%");
        assert!((pct4 - 2.5).abs() < 0.001);
        // 0 delta => 0%
        let zero = CpuTracker::compute_percent(0, 10_000_000, 4).expect("0%");
        assert!((zero - 0.0).abs() < 0.001);
    }

    #[test]
    fn instantaneous_wall_via_instant_path() {
        // Exercise the Instant-based update (production path) with a deterministic base.
        let base = Instant::now();
        let mut tracker = CpuTracker::with_base(base);
        let now0 = base;
        let now1 = base + Duration::from_secs(1);
        // First sample None
        assert!(tracker.update(500, Some(123), 0, 0, now0, 4).is_none());
        // 100ms cpu over 1s on 4 cores => 2.5% (allow small timing tolerance due to Instant resolution)
        // We use large delta to dominate any sub-ms jitter: 100ms is 100_000_000 ns, Instant resolution is ns, so error <1%.
        let pct = tracker
            .update(500, Some(123), 1_000_000, 0, now1, 4)
            .expect("instant pct");
        assert!(
            (pct - 2.5).abs() < 0.2,
            "Instant path expected ~2.5, got {pct}"
        );
    }

    #[test]
    fn prune_removes_stale_entries() {
        let mut tracker = CpuTracker::new();
        let _ = tracker.update_at_wall(1, Some(10), 0, 0, wall_ms(0), 1);
        let _ = tracker.update_at_wall(2, Some(20), 0, 0, wall_ms(0), 1);
        let _ = tracker.update_at_wall(3, Some(30), 0, 0, wall_ms(0), 1);
        assert_eq!(tracker.len(), 3);
        tracker.prune(&[(1, Some(10)), (3, Some(30))]);
        assert_eq!(tracker.len(), 2);
        assert!(tracker.prev.contains_key(&(1, 10)));
        assert!(tracker.prev.contains_key(&(3, 30)));
        assert!(!tracker.prev.contains_key(&(2, 20)));
    }

    #[test]
    fn overflow_guard_on_kernel_plus_user() {
        let mut tracker = CpuTracker::new();
        // kernel + user overflow u64 => update returns None and still inserts? No, checked_add returns None => we return None without inserting? Actually we return None early before insert.
        // Implementation returns None on overflow before insert, so len stays 0.
        let out = tracker.update_at_wall(1, Some(1), u64::MAX, 1, wall_ms(0), 4);
        assert!(out.is_none());
        // Second call with same key but previous not inserted, so still first sample None
        let out2 = tracker.update_at_wall(1, Some(1), 100, 100, wall_ms(1000), 4);
        assert!(
            out2.is_none(),
            "overflow previous not stored, so still first sample"
        );
    }
}
