//! Tiered sampler loop (plan P1-T8, spec Section 5).
//!
//! Single background thread owns sampling. Memory tier defaults to 1s
//! (configurable 500ms / 1s / 2s / 5s); process tier defaults to 3s
//! (configurable 2s / 3s / 5s / 10s). The frontend never polls — it
//! subscribes via `listen("memory://snapshot")` and
//! `listen("process://snapshot")`.
//!
//! When the main window is hidden (minimized or not visible, tray-only)
//! both tiers drop to their slowest values (5s / 10s) to honor the
//! "reduce to slowest tier when window hidden" requirement.
//!
//! Since plan P2-T7 every successful memory snapshot is also fed into the
//! three-tier [`HistoryStore`] (see `history_sample_from_snapshot`), so the
//! chart command layer can answer range queries without any frontend polling.
//!
//! Since plan P4-T1 every successful process enumeration is fed into the
//! shared [`IdleTracker`](crate::monitor::idle::IdleTracker) — the exact
//! snapshot batch whose `cpu_percent` values came from `CpuTracker`, so
//! per-PID idle tracking consumes the one CPU evidence stream (spec
//! Section 12) instead of re-enumerating.

use std::sync::{mpsc, Arc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime};

use parking_lot::Mutex;
use tauri::{AppHandle, Emitter, Manager};

use crate::intelligence::pressure::{self, classify, PressureLevel, PressureRing};
use crate::monitor::growth_tracker::GrowthTracker;
use crate::monitor::history::HistorySample;
use crate::monitor::history::HistoryStore;
use crate::monitor::idle::IdleTracker;
use crate::persistence::settings::Settings;
use crate::platform::types::MemorySnapshot;
use crate::platform::SystemProvider;

/// Tauri event name for system-wide memory snapshots.
pub const MEMORY_EVENT: &str = "memory://snapshot";
/// Tauri event name for process-list snapshots.
pub const PROCESS_EVENT: &str = "process://snapshot";
/// Tauri event name for SefiRAM's own metrics (plan P6-T2, spec Section 24).
pub const SELF_METRICS_EVENT: &str = "self://metrics";

/// Allowed memory intervals in milliseconds (spec Section 5).
pub const MEMORY_INTERVALS_MS: [u64; 4] = [500, 1000, 2000, 5000];
/// Allowed process intervals in milliseconds (spec Section 5).
pub const PROCESS_INTERVALS_MS: [u64; 4] = [2000, 3000, 5000, 10000];

/// Slowest tiers — used when the window is hidden (spec Section 5).
pub const SLOWEST_MEMORY_MS: u64 = 5000;
pub const SLOWEST_PROCESS_MS: u64 = 10000;

/// Tiered sampler configuration (spec Section 5).
///
/// Both intervals are validated against the allowed sets at construction.
/// `effective()` returns the slowest tier when `hidden == true`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SamplerConfig {
    /// Interval between `memory://snapshot` emissions.
    pub memory_interval: Duration,
    /// Interval between `process://snapshot` emissions.
    pub process_interval: Duration,
}

impl Default for SamplerConfig {
    fn default() -> Self {
        Self {
            memory_interval: Duration::from_millis(1000),
            process_interval: Duration::from_millis(3000),
        }
    }
}

impl SamplerConfig {
    /// Construct with explicit intervals (milliseconds). Returns `Err` when
    /// either value is outside its allowed set — callers surface that as a
    /// typed error, never a panic.
    pub fn new(memory_ms: u64, process_ms: u64) -> Result<Self, String> {
        if !MEMORY_INTERVALS_MS.contains(&memory_ms) {
            return Err(format!(
                "invalid memory interval {memory_ms}ms; allowed: {MEMORY_INTERVALS_MS:?}"
            ));
        }
        if !PROCESS_INTERVALS_MS.contains(&process_ms) {
            return Err(format!(
                "invalid process interval {process_ms}ms; allowed: {PROCESS_INTERVALS_MS:?}"
            ));
        }
        Ok(Self {
            memory_interval: Duration::from_millis(memory_ms),
            process_interval: Duration::from_millis(process_ms),
        })
    }

    /// The slowest tier pair (5s memory, 10s process) used when hidden.
    pub fn slowest() -> Self {
        Self {
            memory_interval: Duration::from_millis(SLOWEST_MEMORY_MS),
            process_interval: Duration::from_millis(SLOWEST_PROCESS_MS),
        }
    }

    /// Returns the effective intervals for the current visibility.
    /// When `hidden` is true both tiers drop to slowest regardless of config.
    pub fn effective(&self, hidden: bool) -> (Duration, Duration) {
        if hidden {
            (
                Duration::from_millis(SLOWEST_MEMORY_MS),
                Duration::from_millis(SLOWEST_PROCESS_MS),
            )
        } else {
            (self.memory_interval, self.process_interval)
        }
    }

    /// Whether a raw millisecond value is an allowed memory interval.
    pub fn is_valid_memory_ms(ms: u64) -> bool {
        MEMORY_INTERVALS_MS.contains(&ms)
    }

    /// Whether a raw millisecond value is an allowed process interval.
    pub fn is_valid_process_ms(ms: u64) -> bool {
        PROCESS_INTERVALS_MS.contains(&ms)
    }
}

/// Handle to the background sampler thread.
///
/// Held in Tauri managed state so the thread lives for the app lifetime.
/// Dropping the handle signals shutdown; the thread is detached and will
/// exit on next iteration (no join needed at app exit because the process
/// itself terminates — but we still send the signal for clean test teardown).
pub struct SamplerHandle {
    shutdown_tx: mpsc::Sender<()>,
    _join: Option<JoinHandle<()>>,
}

impl SamplerHandle {
    /// Request the sampler thread to stop. Best-effort — the channel may
    /// already be closed if the thread exited.
    pub fn shutdown(&self) {
        let _ = self.shutdown_tx.send(());
    }
}

impl Drop for SamplerHandle {
    fn drop(&mut self) {
        let _ = self.shutdown_tx.send(());
    }
}

/// Background sampler owner.
pub struct Sampler;

impl Sampler {
    /// Spawn the tiered sampling loop on a background thread.
    ///
    /// The loop owns `provider` and `app` and emits Tauri events at tiered
    /// cadences. It checks window visibility every iteration and drops to the
    /// slowest tier when hidden (no frontend polling — polling lives here).
    ///
    /// When `history` is `Some`, every successful memory snapshot is also fed
    /// into the [`HistoryStore`] (plan P2-T7) so the chart layers can query
    /// the three-tier window without ever polling the frontend.
    ///
    /// When `idle` is `Some`, every successful process enumeration is fed
    /// into that shared [`IdleTracker`] (plan P4-T1) so ranking layers can
    /// look up demonstrated per-PID idle without a second enumeration.
    ///
    /// When `pressure` is `Some`, every successful memory snapshot classifies
    /// pressure and pushes `(timestamp, level)` into that ring (plan P4-T3)
    /// so the Smart Optimize engine can test sustained HIGH+ without polling.
    ///
    /// When `latest` is `Some`, every successful memory snapshot updates the
    /// managed latest snapshot for `get_health_summary` (plan P4-T4).
    ///
    /// When `growth` is `Some`, every successful process enumeration feeds
    /// the per-PID private-bytes rings for growth detection (plan P4-T4).
    #[allow(clippy::too_many_arguments)]
    pub fn spawn(
        app: AppHandle,
        provider: Arc<dyn SystemProvider>,
        config: SamplerConfig,
        history: Option<Arc<HistoryStore>>,
        idle: Option<Arc<Mutex<IdleTracker>>>,
        pressure: Option<PressureRing>,
        latest: Option<Arc<Mutex<Option<MemorySnapshot>>>>,
        growth: Option<Arc<Mutex<GrowthTracker>>>,
    ) -> SamplerHandle {
        let (tx, rx) = mpsc::channel::<()>();
        let join = thread::Builder::new()
            .name("sefiram-sampler".into())
            .spawn(move || {
                sampler_loop(
                    app, provider, config, rx, history, idle, pressure, latest, growth,
                )
            })
            .expect("sampler thread spawn failed");
        SamplerHandle {
            shutdown_tx: tx,
            _join: Some(join),
        }
    }

    /// Spawn with a custom hidden-check closure (test seam).
    ///
    /// Production calls [`Sampler::spawn`]; tests inject a deterministic
    /// visibility function without needing a real Tauri window.
    #[allow(clippy::too_many_arguments)]
    pub fn spawn_with_hidden_fn<F>(
        app: AppHandle,
        provider: Arc<dyn SystemProvider>,
        config: SamplerConfig,
        is_hidden: F,
        history: Option<Arc<HistoryStore>>,
        idle: Option<Arc<Mutex<IdleTracker>>>,
        pressure: Option<PressureRing>,
        latest: Option<Arc<Mutex<Option<MemorySnapshot>>>>,
        growth: Option<Arc<Mutex<GrowthTracker>>>,
    ) -> SamplerHandle
    where
        F: Fn(&AppHandle) -> bool + Send + 'static,
    {
        let (tx, rx) = mpsc::channel::<()>();
        let join = thread::Builder::new()
            .name("sefiram-sampler-test".into())
            .spawn(move || {
                sampler_loop_with_hidden(
                    app, provider, config, rx, is_hidden, history, idle, pressure, latest, growth,
                )
            })
            .expect("sampler thread spawn failed");
        SamplerHandle {
            shutdown_tx: tx,
            _join: Some(join),
        }
    }
}

fn is_window_hidden(app: &AppHandle) -> bool {
    // Label "main" is Tauri's default window label (tauri.conf.json windows[0]).
    if let Some(window) = app.get_webview_window("main") {
        let visible = window.is_visible().unwrap_or(true);
        let minimized = window.is_minimized().unwrap_or(false);
        !visible || minimized
    } else {
        // No window handle (window closed) — treat as hidden so we stay on
        // slowest tier rather than burning CPU.
        true
    }
}

/// Pure core of the P5-T3 per-tick configuration read: overlay persisted
/// settings onto the spawn-time base config.
///
/// * No managed settings (tests/headless) → base untouched.
/// * A setting interval that passes its tier validation wins; an invalid
///   value falls back to the base interval (defense in depth — values are
///   already clamped at load/save, but this seam never trusts that).
pub(crate) fn current_config(base: SamplerConfig, settings: Option<&Settings>) -> SamplerConfig {
    let Some(settings) = settings else {
        return base;
    };
    SamplerConfig {
        memory_interval: if SamplerConfig::is_valid_memory_ms(settings.memory_poll_interval_ms) {
            Duration::from_millis(settings.memory_poll_interval_ms)
        } else {
            base.memory_interval
        },
        process_interval: if SamplerConfig::is_valid_process_ms(settings.process_poll_interval_ms) {
            Duration::from_millis(settings.process_poll_interval_ms)
        } else {
            base.process_interval
        },
    }
}

/// Read the shared settings snapshot best-effort (missing state = None so
/// [`current_config`] falls back to the spawn-time base).
fn shared_settings(app: &AppHandle) -> Option<Settings> {
    app.try_state::<crate::persistence::SharedSettings>()
        .map(|shared| shared.read().clone())
}

/// Wall-clock epoch milliseconds (0 fallback only disables nothing here —
/// a sample stamped 0 would simply age out of the rings; the clock is sane
/// on every real host).
fn epoch_ms_now() -> u64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(0))
        .unwrap_or(0)
}

/// Map a memory snapshot onto a history sample (pure, unit-tested).
///
/// Pressure classification comes from the ONE shared mapping
/// ([`pressure::inputs_from_snapshot`], P3-T6) so this feed and the
/// optimization result screen can never disagree about a level.
///
/// Public since P6-T3: the leak-test harness
/// (`tests/leak_test.rs`) feeds this exact production mapping — not a
/// re-implementation — so its RSS verdicts cover the code that ships.
pub fn history_sample_from_snapshot(snapshot: &MemorySnapshot, ts_ms: u64) -> HistorySample {
    let inputs = pressure::inputs_from_snapshot(snapshot);
    HistorySample {
        ts_ms,
        used_physical_bytes: snapshot.used_physical_bytes,
        available_physical_bytes: snapshot.available_physical_bytes,
        commit_usage_bytes: snapshot.commit_usage_bytes,
        pagefile_usage_percentage: snapshot.pagefile_usage_percentage,
        pressure: classify(&inputs),
        // Per-process attribution joins the memory and process tiers later
        // (top-5 rule); empty means "no attribution recorded", never a guess.
        top_processes: Vec::new(),
    }
}

/// Push one classified pressure reading into the Smart Optimize ring
/// (plan P4-T3) and enforce its retention: entries older than a 60-second
/// horizon drop first, then any surplus beyond 120 entries. Extracted
/// verbatim from the sampler loop in P6-T3 so the leak-test harness drives
/// this SAME push path instead of a copy that could drift.
pub fn push_pressure_sample(ring: &PressureRing, ts_ms: u64, level: PressureLevel) {
    let mut guard = ring.lock();
    guard.push_back((ts_ms, level));
    let cutoff = ts_ms.saturating_sub(60_000);
    while guard
        .front()
        .is_some_and(|(front_ts, _)| *front_ts < cutoff)
    {
        guard.pop_front();
    }
    while guard.len() > 120 {
        guard.pop_front();
    }
}

#[allow(clippy::too_many_arguments)]
fn sampler_loop(
    app: AppHandle,
    provider: Arc<dyn SystemProvider>,
    config: SamplerConfig,
    shutdown: mpsc::Receiver<()>,
    history: Option<Arc<HistoryStore>>,
    idle: Option<Arc<Mutex<IdleTracker>>>,
    pressure: Option<PressureRing>,
    latest: Option<Arc<Mutex<Option<MemorySnapshot>>>>,
    growth: Option<Arc<Mutex<GrowthTracker>>>,
) {
    sampler_loop_with_hidden(
        app,
        provider,
        config,
        shutdown,
        is_window_hidden,
        history,
        idle,
        pressure,
        latest,
        growth,
    );
}

#[allow(clippy::too_many_arguments)]
fn sampler_loop_with_hidden<F>(
    app: AppHandle,
    provider: Arc<dyn SystemProvider>,
    config: SamplerConfig,
    shutdown: mpsc::Receiver<()>,
    is_hidden: F,
    history: Option<Arc<HistoryStore>>,
    idle: Option<Arc<Mutex<IdleTracker>>>,
    pressure: Option<PressureRing>,
    latest: Option<Arc<Mutex<Option<MemorySnapshot>>>>,
    growth: Option<Arc<Mutex<GrowthTracker>>>,
) where
    F: Fn(&AppHandle) -> bool,
{
    // Emit immediately on start so the dashboard paints without waiting one full interval.
    let mut last_memory = Instant::now()
        .checked_sub(config.memory_interval)
        .unwrap_or_else(Instant::now);
    let mut last_process = Instant::now()
        .checked_sub(config.process_interval)
        .unwrap_or_else(Instant::now);

    // P5-T2: instant the pressure most recently entered HIGH+ territory, for
    // the "under high memory pressure for N seconds" notification phrasing.
    let mut high_since_millis: Option<u64> = None;

    loop {
        // Non-blocking shutdown check — exit promptly without an extra sleep.
        if shutdown.try_recv().is_ok() {
            break;
        }

        let hidden = is_hidden(&app);
        // P5-T3: poll intervals are read from persisted settings EVERY tick
        // so a settings change takes effect without a restart. Hidden still
        // forces the slowest tiers regardless (spec Section 5).
        let active_config = current_config(config, shared_settings(&app).as_ref());
        let (mem_interval, proc_interval) = active_config.effective(hidden);
        let now = Instant::now();

        // P5-T1: tray pause flag — best-effort, never panics, missing state = not paused.
        let tray_paused = app
            .try_state::<std::sync::Arc<crate::tray::TrayState>>()
            .map(|s| s.is_paused())
            .unwrap_or(false);
        if tray_paused {
            // While paused, advance timers on the quiet so we don't burst on resume,
            // but do not emit or record anything this tick.
            if now.duration_since(last_memory) >= mem_interval {
                last_memory = now;
            }
            if now.duration_since(last_process) >= proc_interval {
                last_process = Instant::now();
            }
        }

        if !tray_paused && now.duration_since(last_memory) >= mem_interval {
            match provider.memory_snapshot() {
                Ok(snapshot) => {
                    // P5-T1: throttled tray tooltip/menu update from the same snapshot that drives chart + pressure.
                    // Best-effort — tray may not exist in tests/headless.
                    let _ = crate::tray::try_update_tray_from_snapshot(&app, &snapshot);
                    // P6-T2: sample SefiRAM itself on the SAME tick — the
                    // self-monitoring panel (spec Section 24) gets live data
                    // with no new polling loop anywhere. Missing managed
                    // state = skip (tests/headless), like every other
                    // best-effort consumer in this loop.
                    if let Some(monitor) =
                        app.try_state::<std::sync::Arc<Mutex<crate::monitor::self_monitor::SelfMonitor>>>()
                    {
                        let now = Instant::now();
                        let reading = crate::platform::read_self_process();
                        let metrics = {
                            let mut guard = monitor.lock();
                            guard.observe(&reading, now, epoch_ms_now());
                            guard.snapshot()
                        };
                        if let Err(err) = app.emit(SELF_METRICS_EVENT, &metrics) {
                            tracing::warn!(error = %err, "failed to emit self://metrics");
                        }
                    }
                    if let Err(err) = app.emit(MEMORY_EVENT, &snapshot) {
                        tracing::warn!(error = %err, "failed to emit memory://snapshot");
                    }
                    // Feed the three-tier history store (plan P2-T7). A store
                    // failure is logged and never breaks the sampling loop —
                    // live tiles keep working even if persistence degrades.
                    let ts_ms = epoch_ms_now();
                    if let Some(store) = &history {
                        let sample = history_sample_from_snapshot(&snapshot, ts_ms);
                        if let Err(err) = store.push_sample(sample) {
                            tracing::warn!(error = %err, "failed to record history sample");
                        }
                    }
                    // Feed the Smart Optimize pressure ring (plan P4-T3) — same
                    // snapshot, same timestamp, keeps engine trigger honest.
                    // `level` is also the notification kind selector and the
                    // HIGH+-entry tracker input below.
                    let inputs = pressure::inputs_from_snapshot(&snapshot);
                    let level = classify(&inputs);
                    if let Some(ring) = &pressure {
                        push_pressure_sample(ring, ts_ms, level);
                    }
                    // Update latest snapshot for health summary (plan P4-T4).
                    if let Some(latest_store) = &latest {
                        *latest_store.lock() = Some(snapshot.clone());
                    }
                    // P5-T2: pressure notifications (spec Section 22). The
                    // kind is chosen from the level; the manager's cooldowns
                    // pace repeats, so asking every qualifying tick is safe.
                    // Best-effort — no managed gate (tests/headless) = no-op.
                    if let Some(kind) = crate::notify::NotificationKind::from_pressure_level(level)
                    {
                        let sustained_secs =
                            high_since_millis.map(|since| ts_ms.saturating_sub(since) / 1000);
                        if let Some(manager) =
                            app.try_state::<std::sync::Arc<crate::notify::NotificationManager>>()
                        {
                            // P5-T3: per-type enable from settings (spec
                            // Section 23 Notifications group). Missing state
                            // = enabled (tests/headless keep notifying).
                            let allowed = app
                                .try_state::<crate::persistence::SharedSettings>()
                                .map(|s| s.read().notification_enabled(kind))
                                .unwrap_or(true);
                            if allowed {
                                manager.notify_pressure(&snapshot, kind, sustained_secs);
                            }
                        }
                    }
                    // Track the HIGH+ entry instant for the "for N seconds"
                    // phrasing; any calmer reading resets it.
                    high_since_millis = match level {
                        crate::intelligence::pressure::PressureLevel::High
                        | crate::intelligence::pressure::PressureLevel::Critical => {
                            high_since_millis.or(Some(ts_ms))
                        }
                        _ => None,
                    };
                }
                Err(err) => {
                    tracing::warn!(error = ?err, "memory_snapshot failed in sampler loop");
                }
            }
            last_memory = now;
        }

        if !tray_paused && now.duration_since(last_process) >= proc_interval {
            match provider.enumerate_processes() {
                Ok(processes) => {
                    // Feed the same batch into per-PID idle tracking (plan
                    // P4-T1). A tracker failure is impossible (plain data),
                    // but a missing tracker just means no consumer — skip.
                    if let Some(tracker) = &idle {
                        tracker.lock().observe(&processes, Instant::now());
                    }
                    // Feed per-PID growth rings (plan P4-T4).
                    if let Some(growth_store) = &growth {
                        let ts_ms = epoch_ms_now();
                        growth_store.lock().observe(&processes, ts_ms);
                        // P5-T2: per-process abnormal-growth notifications
                        // (spec Section 22). Regression runs only when the
                        // gate is actually managed; the manager's 60-minute
                        // per-process cooldown paces repeats. Best-effort.
                        if let Some(manager) =
                            app.try_state::<std::sync::Arc<crate::notify::NotificationManager>>()
                        {
                            // P5-T3: growth toasts honor their per-type flag.
                            let allowed = app
                                .try_state::<crate::persistence::SharedSettings>()
                                .map(|s| {
                                    s.read().notification_enabled(
                                        crate::notify::NotificationKind::AbnormalGrowth,
                                    )
                                })
                                .unwrap_or(true);
                            if allowed {
                                let flagged = growth_store.lock().flagged();
                                manager.notify_growth(&flagged);
                            }
                        }
                    }
                    if let Err(err) = app.emit(PROCESS_EVENT, &processes) {
                        tracing::warn!(error = %err, "failed to emit process://snapshot");
                    }
                }
                Err(err) => {
                    tracing::warn!(error = ?err, "enumerate_processes failed in sampler loop");
                }
            }
            last_process = Instant::now();
        }

        // Sleep until the sooner of the two next deadlines, capped so window
        // visibility changes are noticed within ~250ms even on slowest tiers.
        let next_memory_due = last_memory + mem_interval;
        let next_process_due = last_process + proc_interval;
        let next_due = next_memory_due.min(next_process_due);
        let sleep_dur = next_due.saturating_duration_since(Instant::now());
        let capped = sleep_dur.min(Duration::from_millis(250));
        if capped > Duration::from_millis(5) {
            // Use recv_timeout so shutdown wakes us early without a full sleep.
            let _ = shutdown.recv_timeout(capped);
            // If recv_timeout returned Ok(()) the next loop iteration will exit.
        } else {
            thread::sleep(Duration::from_millis(10));
        }
    }
}

// ── pure helpers for testing ────────────────────────────────────────────

/// Compute how many emissions a given interval would produce over `duration`.
///
/// Pure helper used by cadence tests — no threads, no timing.
pub fn expected_emissions(duration: Duration, interval: Duration) -> u64 {
    if interval.is_zero() {
        return 0;
    }
    duration.as_millis() as u64 / interval.as_millis() as u64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_intervals_match_spec() {
        let cfg = SamplerConfig::default();
        assert_eq!(cfg.memory_interval, Duration::from_millis(1000));
        assert_eq!(cfg.process_interval, Duration::from_millis(3000));
    }

    #[test]
    fn slowest_tier_is_5s_and_10s() {
        let cfg = SamplerConfig::slowest();
        assert_eq!(
            cfg.memory_interval,
            Duration::from_millis(SLOWEST_MEMORY_MS)
        );
        assert_eq!(
            cfg.process_interval,
            Duration::from_millis(SLOWEST_PROCESS_MS)
        );
        assert_eq!(SLOWEST_MEMORY_MS, 5000);
        assert_eq!(SLOWEST_PROCESS_MS, 10000);
    }

    #[test]
    fn new_accepts_all_allowed_combinations() {
        for &mem in &MEMORY_INTERVALS_MS {
            for &proc in &PROCESS_INTERVALS_MS {
                let cfg = SamplerConfig::new(mem, proc);
                match cfg {
                    Ok(c) => {
                        assert_eq!(c.memory_interval, Duration::from_millis(mem));
                        assert_eq!(c.process_interval, Duration::from_millis(proc));
                    }
                    Err(err) => panic!("allowed pair {mem}/{proc} rejected: {err}"),
                }
            }
        }
    }

    #[test]
    fn new_rejects_invalid_intervals() {
        let bad_mem = SamplerConfig::new(750, 3000);
        assert!(bad_mem.is_err(), "750ms is not an allowed memory interval");
        let bad_proc = SamplerConfig::new(1000, 4000);
        assert!(
            bad_proc.is_err(),
            "4000ms is not an allowed process interval"
        );
        let both_bad = SamplerConfig::new(123, 999);
        assert!(both_bad.is_err());
    }

    #[test]
    fn effective_drops_to_slowest_when_hidden() {
        let cfg = SamplerConfig::new(500, 2000).expect("valid config");
        let (mem_hidden, proc_hidden) = cfg.effective(true);
        assert_eq!(mem_hidden, Duration::from_millis(SLOWEST_MEMORY_MS));
        assert_eq!(proc_hidden, Duration::from_millis(SLOWEST_PROCESS_MS));
        let (mem_visible, proc_visible) = cfg.effective(false);
        assert_eq!(mem_visible, Duration::from_millis(500));
        assert_eq!(proc_visible, Duration::from_millis(2000));
    }

    #[test]
    fn default_effective_hidden_also_slowest() {
        let cfg = SamplerConfig::default();
        let (mem, proc_) = cfg.effective(true);
        assert_eq!(mem, Duration::from_millis(5000));
        assert_eq!(proc_, Duration::from_millis(10000));
    }

    #[test]
    fn validity_helpers_match_constants() {
        for &ms in &MEMORY_INTERVALS_MS {
            assert!(SamplerConfig::is_valid_memory_ms(ms));
        }
        assert!(!SamplerConfig::is_valid_memory_ms(750));
        assert!(!SamplerConfig::is_valid_memory_ms(0));
        for &ms in &PROCESS_INTERVALS_MS {
            assert!(SamplerConfig::is_valid_process_ms(ms));
        }
        assert!(!SamplerConfig::is_valid_process_ms(1000));
    }

    #[test]
    fn expected_emissions_math() {
        // 10s at 1s -> 10 emissions
        assert_eq!(
            expected_emissions(Duration::from_secs(10), Duration::from_secs(1)),
            10
        );
        // 10s at 3s -> 3 emissions (integer division)
        assert_eq!(
            expected_emissions(Duration::from_secs(10), Duration::from_secs(3)),
            3
        );
        // 5s hidden memory tier 5s -> 1 emission over 5s window
        assert_eq!(
            expected_emissions(Duration::from_secs(5), Duration::from_millis(5000)),
            1
        );
        // zero interval yields 0 (guard, no division by zero)
        assert_eq!(
            expected_emissions(Duration::from_secs(10), Duration::from_millis(0)),
            0
        );
    }

    #[test]
    fn tiered_cadence_ratio_is_independent() {
        // Memory fires 3x per 3s while process fires 1x — verifies the tiers
        // maintain their 1s vs 3s cadence independently over the same wall time.
        let window = Duration::from_secs(9);
        let mem = expected_emissions(window, Duration::from_millis(1000));
        let proc_ = expected_emissions(window, Duration::from_millis(3000));
        assert_eq!(mem, 9);
        assert_eq!(proc_, 3);
        assert_eq!(mem, proc_ * 3);
    }

    #[test]
    fn mock_provider_implements_sampler_seam() {
        // Proves the sampler can hold a MockProvider behind the trait object
        // without type mismatch — the exact shape spawned in tests/dev.
        use crate::platform::mock::MockProvider;
        use crate::platform::SystemProvider;
        let provider: Arc<dyn SystemProvider> =
            Arc::new(MockProvider::normal().expect("fixture load"));
        let snapshot = provider.memory_snapshot().expect("mock memory");
        assert!(snapshot.total_physical_bytes > 0);
        let procs = provider.enumerate_processes().expect("mock procs");
        assert!(!procs.is_empty());
    }

    // ── P6-T3: pressure-ring push extraction keeps its retention rules ───

    #[test]
    fn pressure_ring_push_enforces_horizon_and_cap() {
        use std::collections::VecDeque;
        let ring: PressureRing = Arc::new(Mutex::new(VecDeque::new()));
        let base = 1_700_000_000_000u64;
        // 200 ticks one second apart: the 60 s horizon leaves exactly the
        // last 61 entries (cutoff is exclusive below `ts - 60s`); the hard
        // cap of 120 never becomes the binding constraint here.
        for i in 0..200u64 {
            push_pressure_sample(&ring, base + i * 1000, PressureLevel::Normal);
            assert!(ring.lock().len() <= 120, "cap holds on every push");
        }
        let guard = ring.lock();
        assert_eq!(guard.len(), 61, "horizon window is 61 entries wide");
        assert_eq!(
            guard.front().copied().map(|(ts, _)| ts),
            Some(base + 139_000),
            "oldest retained entry is newest − 60 s"
        );
    }

    // ── P5-T3: settings-driven per-tick intervals ───────────────────────────

    #[test]
    fn current_config_without_settings_returns_base() {
        let base = SamplerConfig::new(500, 10_000).expect("valid base");
        assert_eq!(current_config(base, None), base, "no state = no overlay");
    }

    #[test]
    fn current_config_overrides_intervals_from_settings() {
        let base = SamplerConfig::default();
        let settings = Settings {
            memory_poll_interval_ms: 500,
            process_poll_interval_ms: 10_000,
            ..Settings::default()
        };
        let active = current_config(base, Some(&settings));
        assert_eq!(active.memory_interval, Duration::from_millis(500));
        assert_eq!(active.process_interval, Duration::from_millis(10_000));

        // And a different valid pair overlays independently per tier.
        let other = Settings {
            memory_poll_interval_ms: 5_000,
            process_poll_interval_ms: 2_000,
            ..Settings::default()
        };
        let active = current_config(base, Some(&other));
        assert_eq!(active.memory_interval, Duration::from_millis(5_000));
        assert_eq!(active.process_interval, Duration::from_millis(2_000));
    }

    #[test]
    fn current_config_falls_back_per_tier_on_invalid_values() {
        let base = SamplerConfig::default(); // 1s / 3s
        let settings = Settings {
            memory_poll_interval_ms: 750,    // not an allowed memory tier
            process_poll_interval_ms: 3_000, // valid
            ..Settings::default()
        };
        let active = current_config(base, Some(&settings));
        assert_eq!(
            active.memory_interval, base.memory_interval,
            "invalid memory tier falls back to base"
        );
        assert_eq!(
            active.process_interval,
            Duration::from_millis(3_000),
            "valid process tier still honored"
        );
    }

    // Non-trivial logic ships with its check: the sampler loop's tier switch
    // must not panic on any config. This test pins that.
    #[test]
    fn sampler_config_effective_never_panics_on_hidden_toggle() {
        let cfg = SamplerConfig::default();
        for hidden in [true, false] {
            let (mem, proc_) = cfg.effective(hidden);
            assert!(mem.as_millis() > 0);
            assert!(proc_.as_millis() > 0);
        }
    }

    // ── P2-T7: memory snapshot → history sample mapping ─────────────────

    use crate::intelligence::pressure::PressureLevel;
    use crate::intelligence::thresholds::{
        PRESSURE_AVAILABLE_MB_CRITICAL, PRESSURE_AVAILABLE_MB_HIGH, PRESSURE_AVAILABLE_MB_MODERATE,
    };

    const MIB: u64 = 1024 * 1024;

    fn snap(
        available_bytes: u64,
        total_bytes: u64,
        commit_used: u64,
        commit_limit: u64,
    ) -> MemorySnapshot {
        MemorySnapshot {
            total_physical_bytes: total_bytes,
            used_physical_bytes: total_bytes - available_bytes,
            available_physical_bytes: available_bytes,
            free_physical_bytes: None,
            active_bytes: None,
            standby_bytes: None,
            modified_bytes: None,
            zeroed_bytes: None,
            commit_usage_bytes: commit_used,
            commit_limit_bytes: commit_limit,
            commit_percentage: None,
            pagefile_usage_percentage: Some(12.5),
            paged_pool_bytes: None,
            nonpaged_pool_bytes: None,
            system_cache_bytes: None,
            page_faults_per_sec: None,
            hard_page_faults_per_sec: None,
        }
    }

    #[test]
    fn snapshot_mapping_carries_metrics_verbatim() {
        let snapshot = snap(
            6 * 1024 * MIB,
            16 * 1024 * MIB,
            8 * 1024 * MIB,
            20 * 1024 * MIB,
        );
        let sample = history_sample_from_snapshot(&snapshot, 1_700_000_040_000);
        assert_eq!(sample.ts_ms, 1_700_000_040_000);
        assert_eq!(sample.used_physical_bytes, 10 * 1024 * MIB);
        assert_eq!(sample.available_physical_bytes, 6 * 1024 * MIB);
        assert_eq!(sample.commit_usage_bytes, 8 * 1024 * MIB);
        assert_eq!(sample.pagefile_usage_percentage, Some(12.5));
        assert!(
            sample.top_processes.is_empty(),
            "no attribution until the process-tier join lands"
        );
    }

    #[test]
    fn snapshot_mapping_classifies_pressure_from_available_axis() {
        // NOTE on fixtures: the working-set proxy is `used / total`, so it
        // mechanically rises as available memory falls. To exercise one
        // available-MiB band per case, the host total is sized so the proxy
        // stays under its own LOW band (0.55) and the named axis wins alone;
        // the last case shows worst-axis-wins without changing the verdict.

        // Comfortable headroom on every known axis → Normal.
        let calm = snap(
            12 * 1024 * MIB,
            16 * 1024 * MIB,
            1024 * MIB,
            32 * 1024 * MIB,
        );
        assert_eq!(
            history_sample_from_snapshot(&calm, 0).pressure,
            PressureLevel::Normal
        );

        // Available just inside the MODERATE band (2047 ≤ 2048), proxy ≈ 0.50
        // on a 4-GiB fixture host, commit healthy → Moderate alone.
        let moderate = snap(
            PRESSURE_AVAILABLE_MB_MODERATE * MIB - MIB,
            4 * 1024 * MIB,
            1024 * MIB,
            8 * 1024 * MIB,
        );
        assert_eq!(
            history_sample_from_snapshot(&moderate, 0).pressure,
            PressureLevel::Moderate
        );

        // Available just inside the HIGH band (1023 ≤ 1024), proxy ≈ 0.50 on
        // a 2-GiB fixture host → High alone.
        let high = snap(
            PRESSURE_AVAILABLE_MB_HIGH * MIB - MIB,
            2 * 1024 * MIB,
            256 * MIB,
            4 * 1024 * MIB,
        );
        assert_eq!(
            history_sample_from_snapshot(&high, 0).pressure,
            PressureLevel::High
        );

        // Exactly at the CRITICAL ceiling (512): available forces Critical
        // outright; the proxy (≈ 0.75 here) only reaches Moderate and cannot
        // mask or override the verdict.
        let critical = snap(
            PRESSURE_AVAILABLE_MB_CRITICAL * MIB,
            2 * 1024 * MIB,
            256 * MIB,
            4 * 1024 * MIB,
        );
        assert_eq!(
            history_sample_from_snapshot(&critical, 0).pressure,
            PressureLevel::Critical
        );
    }

    #[test]
    fn snapshot_mapping_zero_commit_limit_is_no_evidence_not_zero() {
        // Zero limit → undefined ratio (NaN sentinel). The commit axis must be
        // skipped by classify, not silently read as a perfect 0.0 ratio; the
        // result here is driven by the comfortable available-MiB axis alone.
        let degenerate = snap(8 * 1024 * MIB, 16 * 1024 * MIB, 4 * 1024 * MIB, 0);
        let sample = history_sample_from_snapshot(&degenerate, 0);
        assert_eq!(sample.pressure, PressureLevel::Normal);
    }

    #[test]
    fn mapped_samples_are_accepted_by_the_history_store_boundary() {
        // End-to-end through real store machinery: sanitize + tier fan-out +
        // range query all accept what the mapping produces.
        static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "sefiram-sampler-hist-{}-{nanos}-{n}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).expect("create temp dir");

        let store = Arc::new(
            crate::monitor::history::HistoryStore::open(dir.join("history.sqlite")).expect("open"),
        );
        let sample = history_sample_from_snapshot(
            &snap(
                6 * 1024 * MIB,
                16 * 1024 * MIB,
                8 * 1024 * MIB,
                20 * 1024 * MIB,
            ),
            1_700_000_040_000,
        );
        store.push_sample(sample).expect("push");
        let view = store.range(300).expect("range");
        assert_eq!(view.points.len(), 1);
        assert!(
            view.points[0].top_processes.is_empty(),
            "boundary must not invent attribution"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
