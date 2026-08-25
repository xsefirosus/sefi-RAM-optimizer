//! Leak gate (plan P6-T3, spec Section 24): "Add an integration test that
//! runs the app for 10 minutes under the mock provider and asserts RSS growth
//! is under 10 MB — this catches leaks in the history buffers."
//!
//! Two variants share one harness that drives the REAL production push paths
//! in the exact order the sampler loop feeds them (no toy reimplementations):
//!
//! * memory tier — [`MockProvider`] cycling the three canned fixtures →
//!   `history_sample_from_snapshot` (production mapping) →
//!   `HistoryStore::push_sample` (tier-1 raw ring, tier-2 10 s aggregation,
//!   tier-3 60 s SQLite in a unique tempdir);
//! * pressure ring — `inputs_from_snapshot` + `classify` →
//!   `sampler::push_pressure_sample`, the SAME function the live loop calls;
//! * process tier (every 3rd tick, production cadence) — `enumerate_processes`
//!   → `IdleTracker::observe`, `GrowthTracker::observe`, and
//!   `CpuTracker::update_at_wall` + `prune` exactly like the Windows layer's
//!   per-enumeration sequence;
//! * self panel — `read_self_process` → `SelfMonitor::observe` (real reads on
//!   the full variant; the deterministic `observe_at_wall` seam on the
//!   accelerated variant).
//!
//! Out of scope, honestly excluded: Tauri event emission and managed-state
//! consumers (they need an `AppHandle`, which no headless integration test can
//! construct); the latest-snapshot slot is a replaced `Option` and cannot
//! retain per-tick data; notification/tray paths are best-effort no-ops
//! without managed state. Everything here that CAN retain per-tick memory is
//! exercised for real.
//!
//! Variants:
//!
//! * [`test_leak_accelerated`] — always-on CI gate: 3600 sample pushes over
//!   one hour of VIRTUAL time, wall-clock bounded well under 60 s, identical
//!   RSS budget.
//! * [`test_leak_10min_mock`] — the spec-faithful full-fidelity gate: 600 s
//!   of real wall time at the production 1 Hz memory cadence. `#[ignore]`d so
//!   ordinary runs stay fast; invoke explicitly with:
//!
//! ```text
//! cargo test --test leak_test test_leak_10min_mock -- --ignored --nocapture
//! ```
//!
//! RSS is SefiRAM's own working set via the production reader
//! (`platform::read_self_process`) against the single-source budget
//! [`LEAK_TEST_MAX_RSS_GROWTH_MB`]. SQLite growth is file-backed and therefore
//! excluded from RSS — instead the database file itself is asserted to stay
//! under [`HISTORY_SQLITE_MAX_BYTES`]. Exact retention counts (tier sizes)
//! are asserted alongside RSS so a leak that stays under 10 MB but grows a
//! buffer linearly still fails.
#![cfg(windows)]

use std::collections::VecDeque;
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use parking_lot::Mutex;

use sefiram_lib::intelligence::pressure::{self, PressureLevel, PressureRing};
use sefiram_lib::intelligence::thresholds::{
    HISTORY_SQLITE_MAX_BYTES, HISTORY_TIER1_DURATION_SECS, HISTORY_TIER1_RESOLUTION_SECS,
    HISTORY_TIER2_RESOLUTION_SECS, HISTORY_TIER3_RESOLUTION_SECS, LEAK_TEST_MAX_RSS_GROWTH_MB,
};
use sefiram_lib::monitor::cpu::CpuTracker;
use sefiram_lib::monitor::growth_tracker::GrowthTracker;
use sefiram_lib::monitor::history::{HistoryRange, HistoryStore};
use sefiram_lib::monitor::idle::IdleTracker;
use sefiram_lib::monitor::sampler::{history_sample_from_snapshot, push_pressure_sample};
use sefiram_lib::monitor::self_monitor::SelfMonitor;
use sefiram_lib::platform::mock::MockProvider;
use sefiram_lib::platform::types::SelfProcessReading;
use sefiram_lib::platform::{read_self_process, SystemProvider};

// ── harness constants ────────────────────────────────────────────────────────

/// Production memory-tier cadence (spec Section 5): one sample per second.
const TICK_MS: u64 = 1000;

/// Production process-tier ratio: one enumeration every third second.
const PROCESS_TICK_EVERY: u64 = 3;

/// Accelerated variant: ~3600 pushes = one hour of virtual time at 1 Hz.
/// Fills the tier-2 ring to exactly its 360-window capacity and flushes 60
/// tier-3 windows through real SQLite transactions.
const ACCEL_TOTAL_SAMPLES: usize = 3600;

/// Warm-up before the accelerated baseline: fills the tier-1 ring past
/// capacity, closes two tier-3 flush batches, and grows the SQLite page cache
/// so those one-time allocations land BEFORE the baseline measurement.
const ACCEL_WARMUP_SAMPLES: usize = 600;

/// Full-fidelity variant: 600 s at 1 Hz = the spec's ten minutes.
const FULL_TOTAL_SAMPLES: usize = 600;

/// Full-fidelity warm-up: one real minute (first tier-3 window closes and
/// flushes before the baseline).
const FULL_WARMUP_SAMPLES: usize = 60;

const BYTES_PER_MB: u64 = 1024 * 1024;

/// Wall-clock ceiling for the accelerated variant (task contract: < 60 s).
const ACCEL_WALL_BUDGET: Duration = Duration::from_secs(60);

/// Minute-aligned synthetic epoch shared with the history module's own tests
/// so every virtual sample maps onto clean tier windows.
const BASE_TS_MS: u64 = 1_700_000_040_000;

/// One second expressed in 100-ns units (the `GetProcessTimes` unit).
const SECOND_100NS: u64 = 10_000_000;

/// How the harness advances time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// Real 1 s sleeps per tick and real clocks everywhere (10-min gate).
    RealTime,
    /// Virtual timestamps advance 1 s per tick with zero sleeping (CI gate).
    Virtual,
}

// ── small utilities ──────────────────────────────────────────────────────────

/// Best-effort unique temp directory (house pattern from history.rs tests):
/// pid + nanos + counter; removed on drop when possible.
struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "sefiram-leak-{label}-{}-{nanos}-{n}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).expect("create temp dir");
        TempDir(dir)
    }

    fn db_path(&self) -> PathBuf {
        self.0.join("history.sqlite")
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Wall-clock epoch milliseconds (same fallback semantics as the sampler).
fn epoch_ms_now() -> u64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(0))
        .unwrap_or(0)
}

/// SefiRAM's own working set through the PRODUCTION reader (P6-T2 seam).
fn own_working_set_bytes() -> u64 {
    match read_self_process().working_set_bytes {
        Some(bytes) => bytes,
        None => panic!("own working set must be readable on Windows for the leak gate"),
    }
}

// ── the harness ──────────────────────────────────────────────────────────────

/// One instance of everything the sampler loop feeds per tick, driven through
/// the production entry points in the production order.
struct Harness {
    providers: Vec<MockProvider>,
    store: Arc<HistoryStore>,
    ring: PressureRing,
    idle: IdleTracker,
    growth: GrowthTracker,
    cpu: CpuTracker,
    self_monitor: SelfMonitor,
    self_reading: SelfProcessReading,
    instant_base: Instant,
    mode: Mode,
    tmp: TempDir,
    last_live_batch: usize,
}

impl Harness {
    fn new(mode: Mode) -> Self {
        let providers = ["normal_16gb", "pressure_high_16gb", "critical_8gb"]
            .iter()
            .map(|name| MockProvider::from_scenario(name).expect("canned fixture loads"))
            .collect();
        let tmp = TempDir::new(match mode {
            Mode::RealTime => "full",
            Mode::Virtual => "accel",
        });
        let store = Arc::new(HistoryStore::open(tmp.db_path()).expect("tempdir sqlite opens"));
        let self_reading = read_self_process();
        assert_eq!(
            self_reading.pid,
            std::process::id(),
            "production self reader must report our own pid"
        );
        Self {
            providers,
            store,
            ring: Arc::new(Mutex::new(VecDeque::new())),
            idle: IdleTracker::new(),
            growth: GrowthTracker::new(),
            cpu: CpuTracker::new(),
            self_monitor: SelfMonitor::new(),
            self_reading,
            instant_base: Instant::now(),
            mode,
            tmp,
            last_live_batch: 0,
        }
    }

    /// One sampler-order tick at virtual second `index`.
    ///
    /// Memory-tier sequence mirrors `sampler_loop_with_hidden`: snapshot →
    /// tray/notification/latest are skipped (no managed state headlessly —
    /// they cannot retain anything here) → history push → pressure ring →
    /// self panel. Process-tier sequence every [`PROCESS_TICK_EVERY`] ticks:
    /// enumerate → idle → growth → CPU deltas → prune.
    fn tick(&mut self, index: usize) {
        let ts_ms = BASE_TS_MS + index as u64 * TICK_MS;
        let provider = &self.providers[index % self.providers.len()];

        // ── memory tier ──
        let snapshot = provider.memory_snapshot().expect("mock memory snapshot");
        let sample = history_sample_from_snapshot(&snapshot, ts_ms);
        self.store
            .push_sample(sample)
            .expect("history push succeeds");
        let inputs = pressure::inputs_from_snapshot(&snapshot);
        let level = pressure::classify(&inputs);
        push_pressure_sample(&self.ring, ts_ms, level);
        match self.mode {
            Mode::RealTime => {
                let reading = read_self_process();
                self.self_monitor
                    .observe(&reading, Instant::now(), epoch_ms_now());
            }
            Mode::Virtual => {
                let wall_100ns = index as u64 * SECOND_100NS;
                let now_unix_ms = BASE_TS_MS + index as u64 * TICK_MS;
                // Deterministic seam: the same aggregator the live loop
                // feeds, advanced by explicit wall clocks instead of real
                // sleeps; uptime derives from the reader's own start time.
                self.self_monitor
                    .observe_at_wall(&self.self_reading, wall_100ns, now_unix_ms);
            }
        }

        // ── process tier (every PROCESS_TICK_EVERY ticks, production ratio) ──
        if (index as u64).is_multiple_of(PROCESS_TICK_EVERY) {
            let batch = provider.enumerate_processes().expect("mock processes");
            let now = match self.mode {
                Mode::RealTime => Instant::now(),
                Mode::Virtual => self.instant_base + Duration::from_millis(index as u64 * TICK_MS),
            };
            self.idle.observe(&batch, now);
            self.growth.observe(&batch, ts_ms);
            // CpuTracker through its documented production entry point, then
            // prune against the live set — the exact sequence the Windows
            // layer performs around each enumeration (kernel/user totals ramp
            // deterministically so the delta path computes real percentages).
            let wall_100ns = (index as u64 / PROCESS_TICK_EVERY) * 3 * SECOND_100NS;
            let total_100ns = (index as u64 / PROCESS_TICK_EVERY) * 50_000;
            let mut live_keys = Vec::with_capacity(batch.len());
            for row in &batch {
                live_keys.push((row.pid, row.start_time_ms));
                self.cpu.update_at_wall(
                    row.pid,
                    row.start_time_ms,
                    total_100ns,
                    total_100ns / 2,
                    wall_100ns,
                    4,
                );
            }
            self.cpu.prune(&live_keys);
            self.last_live_batch = batch.len();
        }

        // ── production cadence (RealTime only) ──
        // Sleep out the rest of this tick's second against the run-start
        // epoch (`instant_base`, unused by the Virtual clock path here) so
        // 600 ticks really span ≥ 600 s of wall time at 1 Hz. The
        // accelerated variant never sleeps.
        if self.mode == Mode::RealTime {
            let target = self.instant_base + Duration::from_millis((index as u64 + 1) * TICK_MS);
            let now = Instant::now();
            if target > now {
                std::thread::sleep(target - now);
            }
        }
    }
}

// ── shared driver + report ───────────────────────────────────────────────────

struct RunReport {
    before_bytes: u64,
    after_bytes: u64,
    delta_bytes: u64,
    tier1_points: usize,
    tier2_points: usize,
    tier3_points: usize,
    db_file_bytes: u64,
    ring_len: usize,
    idle_keys: usize,
    cpu_keys: usize,
    growth_keys: usize,
}

impl RunReport {
    fn print(&self, label: &str, wall: Duration) {
        println!("leak[{label}] wall={wall:.1?}");
        println!(
            "leak[{label}] rss before={} after={} delta={}",
            fmt_mb(self.before_bytes),
            fmt_mb(self.after_bytes),
            fmt_mb(self.delta_bytes)
        );
        println!(
            "leak[{label}] tier1_points={t1} tier2_points={t2} tier3_points={t3} \
             db_bytes={db} ring={ring} idle_keys={idle} cpu_keys={cpu} growth_keys={gr}",
            label = label,
            t1 = self.tier1_points,
            t2 = self.tier2_points,
            t3 = self.tier3_points,
            db = self.db_file_bytes,
            ring = self.ring_len,
            idle = self.idle_keys,
            cpu = self.cpu_keys,
            gr = self.growth_keys,
        );
        println!(
            "leak[{label}] budgets: rss_delta_max={}MB db_cap={}MB",
            LEAK_TEST_MAX_RSS_GROWTH_MB,
            HISTORY_SQLITE_MAX_BYTES / BYTES_PER_MB
        );
    }
}

fn fmt_mb(bytes: u64) -> String {
    format!("{:.2}MB", bytes as f64 / BYTES_PER_MB as f64)
}

/// Drive one full leak run: warm-up to structural steady state, baseline RSS,
/// measured phase, final flush (the production shutdown path), then every
/// retention assertion. Returns honest numbers for the caller to print.
fn drive_leak_run(total_samples: usize, warmup_samples: usize, mode: Mode) -> RunReport {
    assert!(
        warmup_samples < total_samples,
        "warm-up must precede baseline"
    );
    let mut harness = Harness::new(mode);

    // Warm-up phase: fill rings, close flush batches, grow caches. These
    // one-time allocations must NOT count against the measured growth.
    for index in 0..warmup_samples {
        harness.tick(index);
    }
    harness.store.flush().expect("warm-up flush");
    let _ = harness.store.range(300).expect("warm-up query");

    // Let the allocator/OS settle so the baseline is not mid-churn.
    std::thread::sleep(Duration::from_millis(150));
    let before = own_working_set_bytes();

    // Measured phase.
    for index in warmup_samples..total_samples {
        harness.tick(index);
    }
    harness.store.flush().expect("final flush (shutdown path)");
    let after = own_working_set_bytes();

    let tier1_points = harness.store.range(300).expect("tier1 range").points.len();
    // Tier-2 query range: the smallest UI range covering the run's span
    // (30-minute range for the 10-minute run, 1-hour for the accelerated).
    let tier2_range = if total_samples > 1800 {
        HistoryRange::OneHour
    } else {
        HistoryRange::ThirtyMinutes
    };
    let tier2_points = harness
        .store
        .range(tier2_range.as_secs())
        .expect("tier2 range")
        .points
        .len();
    let tier3_points = harness
        .store
        .range(86_400)
        .expect("tier3 range")
        .points
        .len();
    let db_bytes = harness.store.db_bytes().expect("db_bytes");
    let ring_len = harness.ring.lock().len();
    let report = RunReport {
        before_bytes: before,
        after_bytes: after,
        delta_bytes: after.saturating_sub(before),
        tier1_points,
        tier2_points,
        tier3_points,
        db_file_bytes: fs::metadata(harness.tmp.db_path())
            .expect("history db exists")
            .len()
            .max(db_bytes),
        ring_len,
        idle_keys: harness.idle.len(),
        cpu_keys: harness.cpu.len(),
        growth_keys: harness.growth.len(),
    };

    // ── retention assertions (bounded memory is the CONTRACT under test) ──

    // Tier-1 raw ring holds exactly its capacity regardless of run length.
    let tier1_capacity = (HISTORY_TIER1_DURATION_SECS / HISTORY_TIER1_RESOLUTION_SECS) as usize;
    assert_eq!(
        report.tier1_points, tier1_capacity,
        "tier-1 ring must hold exactly its {tier1_capacity}-sample capacity"
    );

    // Tier-2 windows: one 10 s window per virtual span, none retained beyond.
    let expected_tier2 = total_samples.div_ceil(HISTORY_TIER2_RESOLUTION_SECS as usize);
    assert_eq!(
        report.tier2_points, expected_tier2,
        "tier-2 must hold exactly one window per {0}-second span",
        HISTORY_TIER2_RESOLUTION_SECS
    );

    // Tier-3 windows: one 60 s row per virtual minute, all flushed.
    let expected_tier3 = total_samples.div_ceil(HISTORY_TIER3_RESOLUTION_SECS as usize);
    assert_eq!(
        report.tier3_points, expected_tier3,
        "tier-3 must hold exactly one window per {0}-second span",
        HISTORY_TIER3_RESOLUTION_SECS
    );

    // SQLite stays under its hard cap (file-backed ⇒ excluded from RSS, so
    // the FILE is asserted instead). Metadata and PRAGMA agree via max().
    assert!(
        report.db_file_bytes <= HISTORY_SQLITE_MAX_BYTES,
        "history db grew to {} bytes, cap is {}",
        report.db_file_bytes,
        HISTORY_SQLITE_MAX_BYTES
    );

    // Pressure ring: horizon + hard cap keep it tiny forever.
    assert!(
        report.ring_len > 0 && report.ring_len <= 120,
        "pressure ring must stay within its cap, got {}",
        report.ring_len
    );

    // Trackers pruned against the last batch keep exactly the live keys.
    assert_eq!(
        report.idle_keys, harness.last_live_batch,
        "idle tracker must retain only the live batch"
    );
    assert_eq!(
        report.cpu_keys, harness.last_live_batch,
        "cpu tracker must retain only the live batch after prune"
    );
    assert!(
        report.growth_keys <= 500,
        "growth tracker key cap exceeded: {}",
        report.growth_keys
    );
    assert!(report.growth_keys > 0, "growth tracker observed nothing");

    report
}

// ── the two gates ────────────────────────────────────────────────────────────

/// Always-on CI variant: ~3600 production-path sample pushes over one hour of
/// virtual time, wall-clock bounded under 60 s, same 10 MB RSS budget as the
/// spec's ten-minute run. A linear leak as small as ~3 KB/sample fails this.
#[test]
fn test_leak_accelerated() {
    let started = Instant::now();
    let report = drive_leak_run(ACCEL_TOTAL_SAMPLES, ACCEL_WARMUP_SAMPLES, Mode::Virtual);
    let wall = started.elapsed();

    assert!(
        wall < ACCEL_WALL_BUDGET,
        "accelerated leak run took {wall:?}, budget is {ACCEL_WALL_BUDGET:?}"
    );
    assert!(
        report.delta_bytes < LEAK_TEST_MAX_RSS_GROWTH_MB * BYTES_PER_MB,
        "RSS grew by {} over {} pushes; budget is {}MB",
        fmt_mb(report.delta_bytes),
        ACCEL_TOTAL_SAMPLES - ACCEL_WARMUP_SAMPLES,
        LEAK_TEST_MAX_RSS_GROWTH_MB
    );
    report.print("accelerated", wall);
}

/// Spec-faithful full-fidelity gate (spec Section 24): ten REAL minutes at the
/// production 1 Hz cadence through the same production push paths, real clock
/// and real self-readings throughout. `#[ignore]`d for ordinary runs — invoke:
///
/// ```text
/// cargo test --test leak_test test_leak_10min_mock -- --ignored --nocapture
/// ```
#[test]
#[ignore = "10-minute full-fidelity gate; run with: cargo test --test leak_test test_leak_10min_mock -- --ignored --nocapture"]
fn test_leak_10min_mock() {
    let started = Instant::now();
    let report = drive_leak_run(FULL_TOTAL_SAMPLES, FULL_WARMUP_SAMPLES, Mode::RealTime);
    let wall = started.elapsed();

    assert!(
        wall >= Duration::from_secs(FULL_TOTAL_SAMPLES as u64),
        "full variant must honor the real 1 Hz cadence ({wall:?} elapsed)"
    );
    assert!(
        report.delta_bytes < LEAK_TEST_MAX_RSS_GROWTH_MB * BYTES_PER_MB,
        "RSS grew by {} over the ten-minute mock run; budget is {}MB",
        fmt_mb(report.delta_bytes),
        LEAK_TEST_MAX_RSS_GROWTH_MB
    );
    report.print("10min", wall);
}

// Sanity pin: the pressure-level vocabulary used by the harness matches the
// classifier's severity order the ring consumers rely on.
#[test]
fn harness_level_ordering_matches_severity() {
    assert!(PressureLevel::Normal < PressureLevel::High);
    assert!(PressureLevel::High < PressureLevel::Critical);
}
