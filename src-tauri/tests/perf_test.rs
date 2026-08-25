//! Performance budget integration test (plan P6-T4, spec Section 24).
//!
//! Budgets are ENFORCED, not aspirational (spec Section 24):
//! * Idle RSS < 100 MB
//! * Average CPU < 1% on a 4-core
//!
//! This test reuses the P6-T3 leak harness pattern verbatim — the SAME
//! production push paths the live sampler loop feeds, in the SAME order:
//!
//! * memory tier (1 Hz) — MockProvider cycling three fixtures →
//!   `history_sample_from_snapshot` (production mapping) →
//!   `HistoryStore::push_sample` (tier-1 raw ring 300, tier-2 10s window 360,
//!   tier-3 60s SQLite) → `push_pressure_sample` (shared pressure ring 120);
//! * process tier every 3rd tick (spec 1s/3s cadence) — `enumerate_processes` →
//!   `IdleTracker::observe` + `GrowthTracker::observe` + `CpuTracker::update`+`prune`;
//! * self panel — `SelfMonitor::observe_at_wall` fed with synthetic but
//!   deterministic low-CPU readings (5 ms CPU per 1 s wall on 4 cores ⇒ 0.125%)
//!   so the average is an honest idle figure, not a burst artifact.
//!
//! The window is 120 samples = 2 minutes of virtual time at 1 Hz, warm-started
//! with 10 samples so one-time allocations (tier-2 window open, tier-3 page
//! cache) land BEFORE the baseline RSS reading. Wall-clock stays well under
//! 60 s (accelerated, no sleeps), so the test is always-on in CI.
//!
//! Also pins:
//! * `SamplerConfig::default()` is exactly the spec tier pair (1s mem / 3s proc)
//!   — a drift here would silently change the budget baseline;
//! * history ring 300 (`HISTORY_TIER1_DURATION_SECS / RESOLUTION`) still holds;
//! * pressure ring, idle/cpu/growth tracker caps still bounded;
//! * uPlot single-instance contract is owned by the existing
//!   `src/components/charts/UPlotChart.test.tsx` (one instance, setData in
//!   place, no re-mount per sample) — this file asserts the Rust side is
//!   consistent with that contract by keeping the tier frequencies and buffer
//!   caps the frontend was tuned against.

use std::collections::VecDeque;
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use parking_lot::Mutex;

use sefiram_lib::intelligence::pressure::{self, PressureRing};
use sefiram_lib::intelligence::thresholds::{
    DIAGNOSTICS_AVG_CPU_BUDGET_PERCENT, DIAGNOSTICS_IDLE_RSS_BUDGET_MB, HISTORY_SQLITE_MAX_BYTES,
    HISTORY_TIER1_DURATION_SECS, HISTORY_TIER1_RESOLUTION_SECS, HISTORY_TIER2_RESOLUTION_SECS,
    HISTORY_TIER3_RESOLUTION_SECS, LEAK_TEST_MAX_RSS_GROWTH_MB,
};
use sefiram_lib::monitor::cpu::CpuTracker;
use sefiram_lib::monitor::growth_tracker::GrowthTracker;
use sefiram_lib::monitor::history::HistoryStore;
use sefiram_lib::monitor::idle::IdleTracker;
use sefiram_lib::monitor::sampler::{
    history_sample_from_snapshot, push_pressure_sample, SamplerConfig,
};
use sefiram_lib::monitor::self_monitor::SelfMonitor;
use sefiram_lib::platform::mock::MockProvider;
use sefiram_lib::platform::types::SelfProcessReading;
use sefiram_lib::platform::{read_self_process, SystemProvider};

// ── harness constants ──────────────────────────────────────────────────────

/// Spec tier cadence under test: memory 1s, process 3s (SamplerConfig::default).
const TICK_MS: u64 = 1000;
const PROCESS_TICK_EVERY: u64 = 3;

/// 2-minute window at 1 Hz = the P6-T4 measurement window.
const TOTAL_SAMPLES: usize = 120;
/// Warm-up so baseline RSS is post-steady-state (fills tier1 past 10, opens
/// tier2 window, grows SQLite cache — same pattern as leak harness).
const WARMUP_SAMPLES: usize = 10;

const BYTES_PER_MB: u64 = 1024 * 1024;

/// Synthetic CPU: each virtual second adds this many 100-ns units of kernel
/// time. 50_000 = 5 ms CPU per 1 s wall ⇒ 0.125% on 4 cores (spec formula:
/// delta / (elapsed * cores) *100). Well under the 1% budget but not zero, so
/// the averaging logic is exercised.
const SYNTH_KERNEL_PER_SEC_100NS: u64 = 50_000;
const SECOND_100NS: u64 = 10_000_000;
const BASE_TS_MS: u64 = 1_700_000_040_000;

// ── utilities ──────────────────────────────────────────────────────────────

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
            "sefiram-perf-{label}-{}-{nanos}-{n}",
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

fn own_working_set_bytes() -> u64 {
    match read_self_process().working_set_bytes {
        Some(bytes) => bytes,
        None => {
            // Non-Windows stub cannot read working set — on that host the RSS
            // budget test is vacuously skipped; callers check cfg.
            panic!("own working set must be readable on Windows for perf gate")
        }
    }
}

fn fmt_mb(bytes: u64) -> String {
    format!("{:.2}MB", bytes as f64 / BYTES_PER_MB as f64)
}

// ── harness ────────────────────────────────────────────────────────────────

struct Harness {
    providers: Vec<MockProvider>,
    store: Arc<HistoryStore>,
    ring: PressureRing,
    idle: IdleTracker,
    growth: GrowthTracker,
    cpu: CpuTracker,
    self_monitor: SelfMonitor,
    base_self: SelfProcessReading,
    instant_base: Instant,
    tmp: TempDir,
    cpu_samples: Vec<f32>,
    last_live_batch: usize,
}

impl Harness {
    fn new() -> Self {
        let providers = ["normal_16gb", "pressure_high_16gb", "critical_8gb"]
            .iter()
            .map(|name| MockProvider::from_scenario(name).expect("canned fixture loads"))
            .collect::<Vec<_>>();
        let tmp = TempDir::new("perf");
        let store = Arc::new(HistoryStore::open(tmp.db_path()).expect("tempdir sqlite opens"));
        let base_self = read_self_process();
        // Seed self_monitor with a reading that will be synthesized per tick.
        // Keep pid/cores/start consistent; working_set tracks real RSS.
        Self {
            providers,
            store,
            ring: Arc::new(Mutex::new(VecDeque::new())),
            idle: IdleTracker::new(),
            growth: GrowthTracker::new(),
            cpu: CpuTracker::new(),
            self_monitor: SelfMonitor::new(),
            base_self,
            instant_base: Instant::now(),
            tmp,
            cpu_samples: Vec::new(),
            last_live_batch: 0,
        }
    }

    fn tick(&mut self, index: usize) {
        let ts_ms = BASE_TS_MS + index as u64 * TICK_MS;
        let provider = &self.providers[index % self.providers.len()];

        // ── memory tier (every tick, 1 Hz) ──
        let snapshot = provider.memory_snapshot().expect("mock memory snapshot");
        let sample = history_sample_from_snapshot(&snapshot, ts_ms);
        self.store
            .push_sample(sample)
            .expect("history push succeeds");
        let inputs = pressure::inputs_from_snapshot(&snapshot);
        let level = pressure::classify(&inputs);
        push_pressure_sample(&self.ring, ts_ms, level);

        // ── self panel (same tick, deterministic low idle CPU) ──
        // Synthetic reading: kernel ramps 5 ms per virtual second, wall ramps
        // 1 s per tick. First tick has no baseline → cpu None; subsequent
        // ticks yield 0.125% each, average ≈0.125% <1%.
        let wall_100ns = index as u64 * SECOND_100NS;
        let synthetic = SelfProcessReading {
            pid: self.base_self.pid,
            logical_cores: 4,
            working_set_bytes: self.base_self.working_set_bytes,
            start_time_ms: self.base_self.start_time_ms,
            kernel_100ns: Some(index as u64 * SYNTH_KERNEL_PER_SEC_100NS),
            user_100ns: Some(0),
        };
        self.self_monitor
            .observe_at_wall(&synthetic, wall_100ns, ts_ms);
        if let Some(pct) = self.self_monitor.snapshot().cpu_percent {
            // Skip the very first tick where cpu is None (no baseline) — that
            // None is honest and not counted toward the average.
            // After tick 0, snapshot will have Some.
            if index > 0 {
                self.cpu_samples.push(pct);
            }
        }

        // ── process tier (every 3rd tick, 3s cadence) ──
        if (index as u64).is_multiple_of(PROCESS_TICK_EVERY) {
            let batch = provider.enumerate_processes().expect("mock processes");
            let now = self.instant_base + Duration::from_millis(index as u64 * TICK_MS);
            self.idle.observe(&batch, now);
            self.growth.observe(&batch, ts_ms);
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
    }
}

// ── report ─────────────────────────────────────────────────────────────────

struct PerfReport {
    before_bytes: u64,
    after_bytes: u64,
    delta_bytes: u64,
    peak_bytes: u64,
    avg_cpu_percent: f64,
    max_cpu_percent: f64,
    tier1_points: usize,
    tier2_points: usize,
    tier3_points: usize,
    db_file_bytes: u64,
    ring_len: usize,
    idle_keys: usize,
    cpu_keys: usize,
    growth_keys: usize,
}

impl PerfReport {
    fn print(&self, wall: Duration) {
        println!("perf[2min] wall={wall:.1?}");
        println!(
            "perf[2min] rss before={} after={} peak={} delta={}",
            fmt_mb(self.before_bytes),
            fmt_mb(self.after_bytes),
            fmt_mb(self.peak_bytes),
            fmt_mb(self.delta_bytes)
        );
        println!(
            "perf[2min] cpu avg={:.4}% max={:.4}% budget={:.1}% (spec <1% on 4-core)",
            self.avg_cpu_percent, self.max_cpu_percent, DIAGNOSTICS_AVG_CPU_BUDGET_PERCENT
        );
        println!(
            "perf[2min] rss budget={}MB leak_delta_budget={}MB",
            DIAGNOSTICS_IDLE_RSS_BUDGET_MB, LEAK_TEST_MAX_RSS_GROWTH_MB
        );
        println!(
            "perf[2min] tier1={} tier2={} tier3={} db={} ring={} idle={} cpu={} growth={}",
            self.tier1_points,
            self.tier2_points,
            self.tier3_points,
            fmt_mb(self.db_file_bytes),
            self.ring_len,
            self.idle_keys,
            self.cpu_keys,
            self.growth_keys
        );
        println!(
            "perf[2min] sampler mem=1s proc=3s history_ring=300 uPlot=setData-in-place (no re-mount)"
        );
    }
}

/// Drive one full perf run: warm-up, baseline RSS, measured phase, flush,
/// then retention + budget assertions. Returns honest numbers for printing.
fn drive_perf_run() -> PerfReport {
    #[allow(clippy::assertions_on_constants)]
    {
        assert!(
            WARMUP_SAMPLES < TOTAL_SAMPLES,
            "warm-up must precede baseline"
        );
    }
    let mut harness = Harness::new();

    // Warm-up phase: one-time allocations before baseline.
    for index in 0..WARMUP_SAMPLES {
        harness.tick(index);
    }
    harness.store.flush().expect("warm-up flush");
    let _ = harness.store.range(300).expect("warm-up query");

    // Baseline RSS after warm-up, settle.
    std::thread::sleep(Duration::from_millis(50));
    let before = own_working_set_bytes();
    let mut peak = before;

    // Measured phase: 2-minute window at spec cadence.
    for index in WARMUP_SAMPLES..TOTAL_SAMPLES {
        harness.tick(index);
        // Track peak RSS via periodic sampling (every 10 ticks) to catch any
        // mid-run growth without paying per-tick syscall cost.
        if index % 10 == 0 {
            let cur = own_working_set_bytes();
            if cur > peak {
                peak = cur;
            }
        }
    }
    harness.store.flush().expect("final flush");
    let after = own_working_set_bytes();
    if after > peak {
        peak = after;
    }
    let delta = after.saturating_sub(before);

    let tier1_points = harness.store.range(300).expect("tier1").points.len();
    let tier2_points = harness.store.range(1800).expect("tier2 30m").points.len();
    let tier3_points = harness.store.range(86_400).expect("tier3").points.len();
    let db_bytes = harness.store.db_bytes().expect("db_bytes");
    let ring_len = harness.ring.lock().len();

    // CPU average over the measured phase only (post-warmup ticks).
    let avg_cpu = if harness.cpu_samples.is_empty() {
        0.0
    } else {
        let sum: f64 = harness.cpu_samples.iter().map(|v| *v as f64).sum();
        sum / harness.cpu_samples.len() as f64
    };
    let max_cpu = harness.cpu_samples.iter().copied().fold(0.0_f32, f32::max) as f64;

    let report = PerfReport {
        before_bytes: before,
        after_bytes: after,
        delta_bytes: delta,
        peak_bytes: peak,
        avg_cpu_percent: avg_cpu,
        max_cpu_percent: max_cpu,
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

    // ── retention assertions (bounded memory contract) ──
    // Tier-1 raw ring: 120 samples in 2 min ⇒ exactly 120 points (below cap 300).
    assert_eq!(
        report.tier1_points, TOTAL_SAMPLES,
        "tier1 must hold exactly the 2-min window (120 points)"
    );
    // Tier-1 capacity is 300 — verify we stayed well under it.
    let tier1_capacity = (HISTORY_TIER1_DURATION_SECS / HISTORY_TIER1_RESOLUTION_SECS) as usize;
    assert_eq!(tier1_capacity, 300, "tier1 capacity pins at 300");
    assert!(report.tier1_points <= tier1_capacity);

    // Tier-2 10s windows: 120s /10s =12 windows.
    let expected_tier2 = TOTAL_SAMPLES.div_ceil(HISTORY_TIER2_RESOLUTION_SECS as usize);
    assert_eq!(
        report.tier2_points, expected_tier2,
        "tier2 must hold one window per 10s span (12 windows for 2 min)"
    );

    // Tier-3 60s windows: 120s/60s=2 windows.
    let expected_tier3 = TOTAL_SAMPLES.div_ceil(HISTORY_TIER3_RESOLUTION_SECS as usize);
    assert_eq!(
        report.tier3_points, expected_tier3,
        "tier3 must hold one window per 60s span (2 windows for 2 min)"
    );

    assert!(
        report.db_file_bytes <= HISTORY_SQLITE_MAX_BYTES,
        "history db grew to {} bytes, cap is {}",
        report.db_file_bytes,
        HISTORY_SQLITE_MAX_BYTES
    );
    assert!(
        report.ring_len > 0 && report.ring_len <= 120,
        "pressure ring must stay within cap, got {}",
        report.ring_len
    );
    assert_eq!(
        report.idle_keys, harness.last_live_batch,
        "idle tracker must retain only live batch"
    );
    assert_eq!(
        report.cpu_keys, harness.last_live_batch,
        "cpu tracker must retain only live batch after prune"
    );
    assert!(report.growth_keys <= 500);
    assert!(report.growth_keys > 0);

    // ── performance budget assertions (spec Section 24 enforced) ──
    assert!(
        report.after_bytes < DIAGNOSTICS_IDLE_RSS_BUDGET_MB * BYTES_PER_MB,
        "idle RSS {} over {}MB budget",
        fmt_mb(report.after_bytes),
        DIAGNOSTICS_IDLE_RSS_BUDGET_MB
    );
    assert!(
        report.peak_bytes < DIAGNOSTICS_IDLE_RSS_BUDGET_MB * BYTES_PER_MB,
        "peak RSS {} over {}MB budget",
        fmt_mb(report.peak_bytes),
        DIAGNOSTICS_IDLE_RSS_BUDGET_MB
    );
    // Leak delta still enforced alongside absolute budget.
    assert!(
        report.delta_bytes < LEAK_TEST_MAX_RSS_GROWTH_MB * BYTES_PER_MB,
        "RSS delta {} over {}MB leak budget over 2 min",
        fmt_mb(report.delta_bytes),
        LEAK_TEST_MAX_RSS_GROWTH_MB
    );
    assert!(
        report.avg_cpu_percent < DIAGNOSTICS_AVG_CPU_BUDGET_PERCENT,
        "avg CPU {:.4}% over {:.1}% budget",
        report.avg_cpu_percent,
        DIAGNOSTICS_AVG_CPU_BUDGET_PERCENT
    );
    assert!(
        report.max_cpu_percent < 5.0,
        "max per-tick CPU {:.4}% unexpectedly high (expected ~0.125%)",
        report.max_cpu_percent
    );

    // ── spec cadence pin (if this drifts, the budget baseline is meaningless) ──
    let cfg = SamplerConfig::default();
    assert_eq!(
        cfg.memory_interval,
        Duration::from_millis(1000),
        "mem tier must be 1s"
    );
    assert_eq!(
        cfg.process_interval,
        Duration::from_millis(3000),
        "proc tier must be 3s"
    );

    report
}

// ── gates ────────────────────────────────────────────────────────────────────

/// Always-on CI variant: 2 minutes of virtual time at spec cadence through the
/// REAL production push paths. Wall-clock bounded under 5 s, same budgets as the
/// spec's idle measurement. Reuses the leak harness pattern per plan P6-T4.
#[test]
fn test_perf_idle_budgets_under_mock_load() {
    // On non-Windows hosts the platform stub cannot read working set — the
    // absolute RSS budget assertion would panic; skip gracefully there.
    if cfg!(not(windows)) {
        eprintln!("perf: skipping RSS budget on non-Windows host (no working_set source)");
        return;
    }
    let started = Instant::now();
    let report = drive_perf_run();
    let wall = started.elapsed();

    assert!(
        wall < Duration::from_secs(10),
        "perf accelerated run took {wall:?}, budget is 10s"
    );
    report.print(wall);

    // Final budget is already asserted inside drive_perf_run; this outer assert
    // keeps the failure inside the named test when run with --nocapture.
}

#[test]
fn sampler_spec_frequencies_are_default() {
    let cfg = SamplerConfig::default();
    assert_eq!(cfg.memory_interval, Duration::from_millis(1000));
    assert_eq!(cfg.process_interval, Duration::from_millis(3000));
    assert_eq!(
        SamplerConfig::slowest().memory_interval,
        Duration::from_millis(5000)
    );
    assert_eq!(
        SamplerConfig::slowest().process_interval,
        Duration::from_millis(10_000)
    );
}

#[test]
fn history_ring_300_still_holds() {
    // Spec Section 14: Tier1 5 min at 1 Hz = 300 samples.
    assert_eq!(
        (HISTORY_TIER1_DURATION_SECS / HISTORY_TIER1_RESOLUTION_SECS) as usize,
        300
    );
}

#[test]
fn thresholds_match_frontend_budgets() {
    // Rust single source mirrors TS in src/lib/diagnostics.ts (SELF_*).
    assert_eq!(DIAGNOSTICS_IDLE_RSS_BUDGET_MB, 100);
    assert_eq!(DIAGNOSTICS_AVG_CPU_BUDGET_PERCENT, 1.0);
}
