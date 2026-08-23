//! Injectable time (plan P3-T3).
//!
//! The before/after analyzer must measure at T+0/T+10s/T+30s without unit
//! tests ever really sleeping, so both sides of "time" sit behind tiny traits:
//!
//! * [`Clock`] — reads the current instant (Unix epoch milliseconds, the
//!   module-wide timestamp convention from `platform/types.rs`).
//! * [`Sleeper`] — waits until the next measurement point.
//!
//! Production wires [`SystemClock`] + [`ThreadSleeper`]; tests wire
//! [`ManualClock`] + [`StepSleeper`], which advance a shared virtual instant
//! instantly. Because [`crate::platform::mock::MockProvider`] can share the
//! very same `Arc<dyn Clock>`, advancing the analyzer's clock deterministically
//! advances the mock's view of post-trim elapsed time — the whole trim →
//! sample pipeline runs end-to-end in microseconds.
//!
//! Kept as a standalone leaf module (no dependencies on `platform`,
//! `intelligence`, or `optimize`) so both the platform layer's mock and the
//! optimize layer's analyzer can import it without an upward dependency.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Source of the current instant, Unix epoch milliseconds.
pub trait Clock: Send + Sync {
    /// Current Unix epoch milliseconds. Must be monotonic enough for elapsed
    /// math: never goes backwards within one analysis.
    fn now_millis(&self) -> u64;
}

/// Waits for the requested duration. Separate from [`Clock`] because the two
/// vary independently: production sleeps for real against a real clock, while
/// simulation advances a virtual clock without blocking.
pub trait Sleeper: Send + Sync {
    /// Wait approximately `millis` milliseconds (implementations define the
    /// contract precisely; [`ThreadSleeper`] blocks, [`StepSleeper`] advances
    /// its paired clock and returns immediately).
    fn sleep(&self, millis: u64);
}

/// Wall-clock implementation backing real measurements.
pub struct SystemClock;

impl Clock for SystemClock {
    fn now_millis(&self) -> u64 {
        // A pre-epoch system clock is not a state SefiRAM can act on
        // differently; 0 is the honest degenerate reading, never fabricated
        // forward.
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0)
    }
}

/// Blocks the calling thread — production waiting only.
pub struct ThreadSleeper;

impl Sleeper for ThreadSleeper {
    fn sleep(&self, millis: u64) {
        std::thread::sleep(Duration::from_millis(millis));
    }
}

/// Manually-driven virtual clock for deterministic tests and simulation.
///
/// Starts at a fixed instant and moves only when [`ManualClock::advance`] /
/// [`ManualClock::set`] are called (directly, or via a paired
/// [`StepSleeper`]).
#[derive(Debug, Default)]
pub struct ManualClock {
    millis: AtomicU64,
}

impl ManualClock {
    /// A clock frozen at `start_millis`.
    #[must_use]
    pub fn new(start_millis: u64) -> Self {
        Self {
            millis: AtomicU64::new(start_millis),
        }
    }

    /// Move forward by `millis`; returns the new reading. Wraps only past
    /// `u64::MAX`, which no realistic test reaches.
    pub fn advance(&self, millis: u64) -> u64 {
        self.millis.fetch_add(millis, Ordering::SeqCst) + millis
    }

    /// Jump to an absolute instant (backwards allowed; tests say so).
    pub fn set(&self, millis: u64) {
        self.millis.store(millis, Ordering::SeqCst);
    }

    /// Current virtual reading without moving.
    #[must_use]
    pub fn now(&self) -> u64 {
        self.millis.load(Ordering::SeqCst)
    }
}

impl Clock for ManualClock {
    fn now_millis(&self) -> u64 {
        self.now()
    }
}

/// Sleep implementation that fast-forwards its paired [`ManualClock`] instead
/// of blocking — the "no real sleeps in unit tests" half of the plan mandate.
///
/// Records the total duration requested so tests can pin that the analyzer
/// asked for exactly the T+0/T+10s/T+30s cadence.
#[derive(Debug)]
pub struct StepSleeper {
    clock: Arc<ManualClock>,
    total_requested_millis: AtomicU64,
}

impl StepSleeper {
    /// Pair this sleeper with `clock`; every sleep jumps it forward.
    #[must_use]
    pub fn new(clock: Arc<ManualClock>) -> Self {
        Self {
            clock,
            total_requested_millis: AtomicU64::new(0),
        }
    }

    /// Sum of every requested sleep duration, for cadence assertions.
    #[must_use]
    pub fn total_requested_millis(&self) -> u64 {
        self.total_requested_millis.load(Ordering::SeqCst)
    }
}

impl Sleeper for StepSleeper {
    fn sleep(&self, millis: u64) {
        self.total_requested_millis
            .fetch_add(millis, Ordering::SeqCst);
        self.clock.advance(millis);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manual_clock_moves_only_when_told() {
        let clock = ManualClock::new(1_000);
        assert_eq!(clock.now_millis(), 1_000);
        assert_eq!(clock.advance(500), 1_500);
        assert_eq!(clock.now(), 1_500);
        clock.set(10);
        assert_eq!(clock.now_millis(), 10);
    }

    #[test]
    fn step_sleeper_fast_forwards_without_blocking_and_records_cadence() {
        let clock = Arc::new(ManualClock::new(0));
        let sleeper = StepSleeper::new(Arc::clone(&clock));
        let start = std::time::Instant::now();
        sleeper.sleep(10_000);
        sleeper.sleep(20_000);
        // 30 virtual seconds must not cost 30 real seconds.
        assert!(start.elapsed() < Duration::from_secs(2));
        assert_eq!(clock.now(), 30_000);
        assert_eq!(sleeper.total_requested_millis(), 30_000);
    }

    #[test]
    fn system_clock_reads_epoch_millis_sane() {
        let now = SystemClock.now_millis();
        // Any 2026-era host is far past 2020-01-01 and this cannot overflow.
        assert!(now > 1_577_836_800_000);
    }
}
