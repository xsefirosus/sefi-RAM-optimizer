//! Per-PID idle tracker (plan P4-T1, spec Section 12).
//!
//! Spec: "Process idle → CPU below threshold for a sustained window, tracked
//! per PID." This module owns that tracking in the monitor layer, consuming
//! the **same** [`ProcessSnapshot`] batches the process-tier sampler tick
//! already produced for [`crate::monitor::cpu::CpuTracker`] — one CPU
//! evidence stream, two consumers, no second enumeration anywhere.
//!
//! Semantics (each pinned by a unit test below):
//!
//! * Keyed `(pid, start_time_ms.unwrap_or(0))` — the same PID-reuse-safe
//!   keying as [`crate::monitor::cpu::CpuTracker`]; a recycled PID with a new
//!   start time is a brand-new key starting at zero.
//! * A freshly observed key baselines at `0` idle millis: the tracker never
//!   credits time the process may not have existed (no elapsed credit for
//!   pre-observation intervals).
//! * A sample strictly below
//!   [`PROCESS_IDLE_CPU_THRESHOLD_PERCENT`](crate::intelligence::thresholds::PROCESS_IDLE_CPU_THRESHOLD_PERCENT)
//!   accumulates the elapsed time since the previous tick (saturating).
//! * A sample at or above the threshold resets that key to `0` (activity).
//! * A `None` CPU sample (first-sample-no-baseline, access-denied row) is
//!   **no evidence**: it neither grows nor resets the streak. The reported
//!   duration therefore stays an honest demonstrated-idle lower bound.
//! * Keys absent from a batch are pruned — same lifecycle rule as
//!   `CpuTracker::prune`, driven by the same enumeration batch.
//!
//! Accumulation is deliberately uncapped (saturating at `u64` millis):
//! "longer = better candidate" ranking (spec Section 12) keeps its
//! resolution among long-idle processes, while
//! [`IdleTracker::is_idle_for_window`] applies the
//! [`PROCESS_IDLE_WINDOW_SECS`](crate::intelligence::thresholds::PROCESS_IDLE_WINDOW_SECS)
//! sustained-window verdict.
//!
//! No real sleeps anywhere: every tick carries an explicit `Instant`, so
//! tests drive synthetic series deterministically.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use crate::intelligence::thresholds::{
    PROCESS_IDLE_CPU_THRESHOLD_PERCENT, PROCESS_IDLE_WINDOW_SECS,
};
use crate::platform::types::ProcessSnapshot;

/// Consecutive-below-threshold CPU duration per `(pid, start_time)` key.
///
/// Fed once per sampler process-tier tick; read by ranking layers via
/// [`Self::idle_millis`] / [`Self::is_idle_for_window`]. Never panics;
/// interior state is plain data so sharing happens through
/// `Arc<parking_lot::Mutex<IdleTracker>>` at the wiring layer.
#[derive(Debug)]
pub struct IdleTracker {
    /// Strictly-below threshold classifying one sample as idle evidence.
    threshold_percent: f64,
    /// Sustained-window duration a key must accumulate to count as idle.
    window: Duration,
    /// Wall time of the previous `observe` call (`None` before first tick).
    last_tick: Option<Instant>,
    /// Accumulated consecutive below-threshold millis per key.
    idle_millis_by_key: HashMap<(u32, u64), u64>,
}

impl Default for IdleTracker {
    fn default() -> Self {
        Self::new()
    }
}

impl IdleTracker {
    /// Tracker configured from the shared thresholds constants (single
    /// source of truth — spec Sections 7/12 agree on 5% / 30 s).
    pub fn new() -> Self {
        Self {
            threshold_percent: PROCESS_IDLE_CPU_THRESHOLD_PERCENT,
            window: Duration::from_secs(PROCESS_IDLE_WINDOW_SECS),
            last_tick: None,
            idle_millis_by_key: HashMap::new(),
        }
    }

    /// Feed one full process-tier batch observed at wall time `now`.
    ///
    /// `batch` must be exactly the snapshot list this tick enumerated (the
    /// same list whose `cpu_percent` values came from `CpuTracker`); keys
    /// missing from it are pruned. First call only baselines — there is no
    /// measured interval to credit yet.
    pub fn observe(&mut self, batch: &[ProcessSnapshot], now: Instant) {
        let elapsed_ms = match self.last_tick {
            Some(prev) => {
                u64::try_from(now.saturating_duration_since(prev).as_millis()).unwrap_or(0)
            }
            None => 0,
        };
        self.last_tick = Some(now);

        let live: HashSet<(u32, u64)> = batch
            .iter()
            .map(|snapshot| (snapshot.pid, snapshot.start_time_ms.unwrap_or(0)))
            .collect();

        for snapshot in batch {
            let key = (snapshot.pid, snapshot.start_time_ms.unwrap_or(0));
            match self.idle_millis_by_key.get_mut(&key) {
                // Existing key: apply this interval's verdict.
                Some(accumulated) => match snapshot.cpu_percent {
                    Some(percent) if percent < self.threshold_percent => {
                        *accumulated = accumulated.saturating_add(elapsed_ms);
                    }
                    // At/above threshold: demonstrated activity resets the streak.
                    Some(_) => *accumulated = 0,
                    // No evidence: freeze — neither grow nor reset.
                    None => {}
                },
                // Fresh key: baseline at zero; never credit pre-observation time.
                None => {
                    self.idle_millis_by_key.insert(key, 0);
                }
            }
        }

        self.idle_millis_by_key.retain(|key, _| live.contains(key));
    }

    /// Demonstrated consecutive idle millis for one key, or `None` when the
    /// tracker has never observed it (honest absence — not zero).
    pub fn idle_millis(&self, pid: u32, start_time_ms: Option<u64>) -> Option<u64> {
        self.idle_millis_by_key
            .get(&(pid, start_time_ms.unwrap_or(0)))
            .copied()
    }

    /// Whether the key has stayed below threshold for the sustained window
    /// ([`PROCESS_IDLE_WINDOW_SECS`]). Never observed ⇒ not idle.
    pub fn is_idle_for_window(&self, pid: u32, start_time_ms: Option<u64>) -> bool {
        match self.idle_millis(pid, start_time_ms) {
            Some(millis) => millis >= u64::try_from(self.window.as_millis()).unwrap_or(u64::MAX),
            None => false,
        }
    }

    /// Number of tracked keys (diagnostics/tests).
    pub fn len(&self) -> usize {
        self.idle_millis_by_key.len()
    }

    /// Whether nothing is tracked (diagnostics/tests).
    pub fn is_empty(&self) -> bool {
        self.idle_millis_by_key.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const THREE_SECS_MS: u64 = 3_000;

    /// Minimal snapshot row carrying only what IdleTracker reads.
    fn row(pid: u32, start_time_ms: Option<u64>, cpu_percent: Option<f64>) -> ProcessSnapshot {
        ProcessSnapshot {
            pid,
            name: format!("proc{pid}.exe"),
            access_denied: false,
            executable_path: None,
            cpu_percent,
            working_set_bytes: None,
            private_bytes: None,
            commit_bytes: None,
            peak_working_set_bytes: None,
            paged_pool_bytes: None,
            nonpaged_pool_bytes: None,
            page_fault_count: None,
            thread_count: None,
            handle_count: None,
            start_time_ms,
        }
    }

    fn base() -> Instant {
        Instant::now()
    }

    #[test]
    fn first_observation_baselines_at_zero_without_elapsed_credit() {
        let mut tracker = IdleTracker::new();
        let t0 = base();
        tracker.observe(&[row(10, Some(100), Some(0.0))], t0);
        assert_eq!(
            tracker.idle_millis(10, Some(100)),
            Some(0),
            "fresh key must baseline at zero, never credited pre-observation time"
        );
    }

    #[test]
    fn idle_accumulates_across_consecutive_below_threshold_samples() {
        let mut tracker = IdleTracker::new();
        let t0 = base();
        tracker.observe(&[row(10, Some(100), Some(0.0))], t0);
        tracker.observe(
            &[row(10, Some(100), Some(0.0))],
            t0 + Duration::from_millis(THREE_SECS_MS),
        );
        tracker.observe(
            &[row(10, Some(100), Some(0.0))],
            t0 + Duration::from_millis(2 * THREE_SECS_MS),
        );
        assert_eq!(
            tracker.idle_millis(10, Some(100)),
            Some(2 * THREE_SECS_MS),
            "two measured 3 s intervals of below-threshold samples"
        );
    }

    #[test]
    fn activity_at_or_above_threshold_resets_accumulated_idle() {
        let mut tracker = IdleTracker::new();
        let t0 = base();
        tracker.observe(&[row(10, Some(100), Some(0.0))], t0);
        tracker.observe(
            &[row(
                10,
                Some(100),
                Some(PROCESS_IDLE_CPU_THRESHOLD_PERCENT + 1.0),
            )],
            t0 + Duration::from_millis(THREE_SECS_MS),
        );
        assert_eq!(
            tracker.idle_millis(10, Some(100)),
            Some(0),
            "an active sample must reset the streak to zero"
        );

        // Boundary pin: exactly AT the threshold counts as activity ("below"
        // is strict), matching CpuTracker consumers' reading of spec Section 12.
        tracker.observe(&[row(11, Some(200), Some(0.0))], t0);
        tracker.observe(
            &[row(11, Some(200), Some(0.0))],
            t0 + Duration::from_millis(THREE_SECS_MS),
        );
        tracker.observe(
            &[row(11, Some(200), Some(PROCESS_IDLE_CPU_THRESHOLD_PERCENT))],
            t0 + Duration::from_millis(2 * THREE_SECS_MS),
        );
        assert_eq!(
            tracker.idle_millis(11, Some(200)),
            Some(0),
            "cpu exactly at threshold is not below it"
        );
    }

    #[test]
    fn missing_cpu_sample_freezes_neither_grows_nor_resets() {
        let mut tracker = IdleTracker::new();
        let t0 = base();
        tracker.observe(&[row(10, Some(100), Some(0.0))], t0);
        tracker.observe(
            &[row(10, Some(100), Some(0.0))],
            t0 + Duration::from_millis(THREE_SECS_MS),
        );
        // None sample (e.g. first-sample-no-baseline after key change): freeze.
        tracker.observe(
            &[row(10, Some(100), None)],
            t0 + Duration::from_millis(2 * THREE_SECS_MS),
        );
        assert_eq!(
            tracker.idle_millis(10, Some(100)),
            Some(THREE_SECS_MS),
            "no-evidence tick neither grows nor resets the demonstrated bound"
        );
        // Next affirmative below-threshold sample resumes accumulation from
        // the post-freeze tick, not retroactively across the unproven gap.
        tracker.observe(
            &[row(10, Some(100), Some(0.0))],
            t0 + Duration::from_millis(3 * THREE_SECS_MS),
        );
        assert_eq!(
            tracker.idle_millis(10, Some(100)),
            Some(2 * THREE_SECS_MS),
            "resumed accumulation stays a demonstrated lower bound"
        );
    }

    #[test]
    fn unknown_key_lookup_is_none_not_zero() {
        let tracker = IdleTracker::new();
        assert_eq!(tracker.idle_millis(42, Some(7)), None);
        assert!(!tracker.is_idle_for_window(42, Some(7)));
        assert_eq!(tracker.idle_millis(42, None), None);
    }

    #[test]
    fn prune_drops_keys_absent_from_batch() {
        let mut tracker = IdleTracker::new();
        let t0 = base();
        tracker.observe(
            &[row(1, Some(10), Some(0.0)), row(2, Some(20), Some(0.0))],
            t0,
        );
        tracker.observe(
            &[row(1, Some(10), Some(0.0))],
            t0 + Duration::from_millis(THREE_SECS_MS),
        );
        assert_eq!(tracker.len(), 1, "vanished key must be pruned");
        assert_eq!(tracker.idle_millis(2, Some(20)), None);
        assert_eq!(
            tracker.idle_millis(1, Some(10)),
            Some(THREE_SECS_MS),
            "surviving key keeps accumulating"
        );
    }

    #[test]
    fn pid_reuse_same_pid_new_start_time_is_distinct_key() {
        let mut tracker = IdleTracker::new();
        let t0 = base();
        tracker.observe(&[row(7, Some(1_000), Some(0.0))], t0);
        tracker.observe(
            &[row(7, Some(1_000), Some(0.0))],
            t0 + Duration::from_millis(THREE_SECS_MS),
        );
        // Same pid recycled with a different start time: fresh key at zero.
        tracker.observe(
            &[row(7, Some(2_000), Some(0.0))],
            t0 + Duration::from_millis(2 * THREE_SECS_MS),
        );
        assert_eq!(tracker.idle_millis(7, Some(2_000)), Some(0));
        // Old key survives until the next batch without it prunes it.
        tracker.observe(
            &[row(7, Some(2_000), Some(0.0))],
            t0 + Duration::from_millis(3 * THREE_SECS_MS),
        );
        assert_eq!(tracker.idle_millis(7, Some(1_000)), None);
    }

    #[test]
    fn sustained_window_verdict_requires_full_window_below_threshold() {
        let mut tracker = IdleTracker::new();
        let t0 = base();
        let step = Duration::from_secs(3);
        let ticks_to_fill = PROCESS_IDLE_WINDOW_SECS.div_ceil(3); // inclusive fill
        tracker.observe(&[row(9, Some(90), Some(0.0))], t0);
        let mut just_under_ok = false;
        for index in 1..=ticks_to_fill {
            tracker.observe(&[row(9, Some(90), Some(0.0))], t0 + step * index as u32);
            if !just_under_ok && index < ticks_to_fill {
                assert!(
                    !tracker.is_idle_for_window(9, Some(90)),
                    "below {PROCESS_IDLE_WINDOW_SECS}s must not yet be idle"
                );
                just_under_ok = true;
            }
        }
        assert!(
            tracker.is_idle_for_window(9, Some(90)),
            "at the sustained window the verdict flips to idle"
        );
        // Uncapped accumulation keeps ranking resolution past the window.
        let total = tracker.idle_millis(9, Some(90)).unwrap_or(0);
        assert!(
            total >= PROCESS_IDLE_WINDOW_SECS * 1000,
            "accumulation continues beyond the window, got {total}ms"
        );
    }

    #[test]
    fn empty_batch_is_accepted_and_prunes_everything() {
        let mut tracker = IdleTracker::new();
        let t0 = base();
        tracker.observe(&[row(1, Some(10), Some(0.0))], t0);
        tracker.observe(&[], t0 + Duration::from_millis(THREE_SECS_MS));
        assert!(tracker.is_empty());
        tracker.observe(
            &[row(1, Some(10), Some(0.0))],
            t0 + Duration::from_millis(2 * THREE_SECS_MS),
        );
        assert_eq!(
            tracker.idle_millis(1, Some(10)),
            Some(0),
            "reappearing process starts fresh, no phantom idle credit"
        );
    }
}
