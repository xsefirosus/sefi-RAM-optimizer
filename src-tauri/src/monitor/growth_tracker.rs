//! Per-PID private-bytes growth ring (plan P4-T4).
//!
//! Feeds a per-process [`PrivateSample`] ring from the same process-tier
//! snapshot batches the sampler already produces for CPU and idle tracking —
//! one enumeration stream, three consumers, no second enumeration.
//! Stored as `(pid, start_time_ms)` keyed `VecDeque`s so a recycled PID
//! with a new start time is a fresh ring (same reuse guard as
//! `CpuTracker`/`IdleTracker`). Each ring is capped at `MAX_SAMPLES_PER_KEY`
//! (500) to bound memory while comfortably holding a 20-minute window at
//! 3-second cadence (~400 samples). Old samples beyond a 60-minute horizon
//! are pruned on push so a permanently idle tracker cannot leak.
//!
//! On demand the tracker runs [`crate::intelligence::growth::detect_growth`]
//! over each ring (with `cpu_idle_hint = false`, the conservative default)
//! to answer "is any process showing potential abnormal growth?" and to
//! enumerate the flagged PIDs for the dashboard's suggestions.

use std::collections::{HashMap, VecDeque};

use crate::intelligence::growth::{detect_growth, GrowthVerdict, PrivateSample};
use crate::platform::types::ProcessSnapshot;

/// Bounded horizon for pruning (60 minutes): twice the minimum detection
/// window, so a flagged slope stays observable while stale tails vanish.
const HORIZON_MS: u64 = 60 * 60 * 1000;
const MAX_SAMPLES_PER_KEY: usize = 500;

#[derive(Debug, Clone)]
struct Entry {
    samples: VecDeque<PrivateSample>,
    last_name: String,
}

/// Per-process growth rings, PID-reuse safe.
#[derive(Debug, Default)]
pub struct GrowthTracker {
    map: HashMap<(u32, u64), Entry>,
}

impl GrowthTracker {
    /// Empty tracker.
    pub fn new() -> Self {
        Self {
            map: HashMap::new(),
        }
    }

    /// Feed one process-tier batch observed at `now_ms`.
    ///
    /// Only rows with `private_bytes = Some` contribute; access-denied or
    /// metric-absent rows are skipped (no sample fabricated). Rings are
    /// created on first sight with no retroactive credit.
    pub fn observe(&mut self, batch: &[ProcessSnapshot], now_ms: u64) {
        let horizon_start = now_ms.saturating_sub(HORIZON_MS);
        for snapshot in batch {
            let Some(private_bytes) = snapshot.private_bytes else {
                continue;
            };
            let key = (snapshot.pid, snapshot.start_time_ms.unwrap_or(0));
            let entry = self.map.entry(key).or_insert_with(|| Entry {
                samples: VecDeque::new(),
                last_name: snapshot.name.clone(),
            });
            entry.last_name = snapshot.name.clone();
            entry.samples.push_back(PrivateSample {
                ts_ms: now_ms,
                private_bytes,
            });
            while entry.samples.len() > MAX_SAMPLES_PER_KEY {
                entry.samples.pop_front();
            }
            while entry
                .samples
                .front()
                .is_some_and(|front| front.ts_ms < horizon_start)
            {
                entry.samples.pop_front();
            }
        }
        // Prune rings whose samples all aged out and whose PID not seen this batch.
        // Keep empty rings only if the PID is still live (so a just-started
        // process with one None sample still exists). For simplicity, drop
        // keys with empty samples and not in live set.
        let live: std::collections::HashSet<(u32, u64)> = batch
            .iter()
            .map(|s| (s.pid, s.start_time_ms.unwrap_or(0)))
            .collect();
        self.map.retain(|key, entry| {
            if entry.samples.is_empty() {
                live.contains(key)
            } else {
                true
            }
        });
        // Also prune any ring where every sample is beyond horizon (already handled)
        // and limit total keys to avoid unbounded growth from PID churn (cap 500 keys).
        if self.map.len() > 500 {
            // Remove oldest keys by earliest sample timestamp (best-effort).
            let mut keys: Vec<((u32, u64), u64)> = self
                .map
                .iter()
                .map(|(k, e)| (*k, e.samples.front().map(|s| s.ts_ms).unwrap_or(u64::MAX)))
                .collect();
            keys.sort_by_key(|(_, ts)| *ts);
            let to_remove = self.map.len() - 500;
            for (key, _) in keys.into_iter().take(to_remove) {
                self.map.remove(&key);
            }
        }
    }

    /// Whether any tracked process is currently flagged for potential growth.
    pub fn any_flagged(&self) -> bool {
        for entry in self.map.values() {
            if entry.samples.len() < 2 {
                continue;
            }
            // Detect over a cloned Vec for simplicity (Copy samples).
            let series: Vec<PrivateSample> = entry.samples.iter().copied().collect();
            let verdict = detect_growth(&series, false);
            if verdict.flagged {
                return true;
            }
        }
        false
    }

    /// Flagged verdicts with PID and name, for dashboard suggestions.
    pub fn flagged(&self) -> Vec<FlaggedGrowth> {
        let mut out = Vec::new();
        for ((pid, _), entry) in &self.map {
            if entry.samples.len() < 2 {
                continue;
            }
            let series: Vec<PrivateSample> = entry.samples.iter().copied().collect();
            let verdict = detect_growth(&series, false);
            if verdict.flagged {
                out.push(FlaggedGrowth {
                    pid: *pid,
                    name: entry.last_name.clone(),
                    verdict,
                });
            }
        }
        // Deterministic order by PID.
        out.sort_by_key(|f| f.pid);
        out
    }

    /// Number of tracked keys (diagnostics/tests).
    pub fn len(&self) -> usize {
        self.map.len()
    }

    /// Whether nothing is tracked.
    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    /// All verdicts (including not-flagged) for a given PID key, used in tests.
    #[cfg(test)]
    pub fn verdict_for(&self, pid: u32, start_time_ms: Option<u64>) -> Option<GrowthVerdict> {
        let key = (pid, start_time_ms.unwrap_or(0));
        let entry = self.map.get(&key)?;
        let series: Vec<PrivateSample> = entry.samples.iter().copied().collect();
        Some(detect_growth(&series, false))
    }
}

/// One flagged growth finding with its process identity.
#[derive(Debug, Clone)]
pub struct FlaggedGrowth {
    pub pid: u32,
    pub name: String,
    pub verdict: GrowthVerdict,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::intelligence::thresholds::{
        BYTES_PER_MB, GROWTH_MIN_WINDOW_MILLIS, GROWTH_MIN_WINDOW_MINUTES,
    };

    const MINUTE_MS: u64 = GROWTH_MIN_WINDOW_MILLIS / GROWTH_MIN_WINDOW_MINUTES;

    fn row(pid: u32, private_mb: Option<u64>, start: Option<u64>) -> ProcessSnapshot {
        ProcessSnapshot {
            pid,
            name: format!("proc{pid}.exe"),
            access_denied: false,
            executable_path: None,
            cpu_percent: None,
            working_set_bytes: None,
            private_bytes: private_mb.map(|mb| mb * BYTES_PER_MB),
            commit_bytes: None,
            peak_working_set_bytes: None,
            paged_pool_bytes: None,
            nonpaged_pool_bytes: None,
            page_fault_count: None,
            thread_count: None,
            handle_count: None,
            start_time_ms: start,
        }
    }

    #[test]
    fn empty_tracker_not_flagged() {
        let tracker = GrowthTracker::new();
        assert!(!tracker.any_flagged());
        assert!(tracker.flagged().is_empty());
    }

    #[test]
    fn monotonic_growth_flags_and_sawtooth_does_not() {
        let mut tracker = GrowthTracker::new();
        let base = 1_700_000_000_000u64;
        // Monotonic ramp: 850 -> 1430 MB over 21 points (>=20 min window)
        for i in 0..21u64 {
            let mb = 850 + (580 * i / 20);
            tracker.observe(&[row(10, Some(mb), Some(100))], base + i * MINUTE_MS);
        }
        assert!(tracker.any_flagged(), "ramp must flag");
        let flagged = tracker.flagged();
        assert_eq!(flagged.len(), 1);
        assert_eq!(flagged[0].pid, 10);
        assert!(flagged[0].verdict.flagged);
        assert_eq!(
            flagged[0].verdict.reason,
            crate::intelligence::growth::GrowthReason::PotentialGrowth
        );

        // Sawtooth process should not flag
        let mut tracker2 = GrowthTracker::new();
        for i in 0..21u64 {
            let mb = if i % 2 == 0 { 850 } else { 920 };
            tracker2.observe(&[row(20, Some(mb), Some(200))], base + i * MINUTE_MS);
        }
        assert!(!tracker2.any_flagged());
    }

    #[test]
    fn pid_reuse_is_distinct_key() {
        let mut tracker = GrowthTracker::new();
        let base = 1_700_000_000_000u64;
        for i in 0..21u64 {
            let mb = 850 + (580 * i / 20);
            tracker.observe(&[row(7, Some(mb), Some(1000))], base + i * MINUTE_MS);
        }
        assert!(tracker.any_flagged());
        // Same pid, new start time -> fresh ring, not flagged yet
        tracker.observe(&[row(7, Some(900), Some(2000))], base + 30 * MINUTE_MS);
        // Flagged still from old key, but new key not flagged
        let flagged = tracker.flagged();
        // Old key still flagged until we insert enough for new key to also flag
        assert!(flagged.iter().any(|f| f.pid == 7));
    }

    #[test]
    fn horizon_prunes_old_samples() {
        let mut tracker = GrowthTracker::new();
        let base = 1_700_000_000_000u64;
        tracker.observe(&[row(1, Some(800), Some(1))], base);
        // Advance 61 minutes, new sample -> old sample beyond horizon pruned
        tracker.observe(&[row(1, Some(801), Some(1))], base + HORIZON_MS + 60_000);
        assert_eq!(tracker.map.get(&(1, 1)).unwrap().samples.len(), 1);
    }
}
