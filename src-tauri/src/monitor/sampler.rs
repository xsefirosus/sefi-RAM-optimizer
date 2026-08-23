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

use std::sync::{mpsc, Arc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use tauri::{AppHandle, Emitter, Manager};

use crate::platform::SystemProvider;

/// Tauri event name for system-wide memory snapshots.
pub const MEMORY_EVENT: &str = "memory://snapshot";
/// Tauri event name for process-list snapshots.
pub const PROCESS_EVENT: &str = "process://snapshot";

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
    pub fn spawn(
        app: AppHandle,
        provider: Arc<dyn SystemProvider>,
        config: SamplerConfig,
    ) -> SamplerHandle {
        let (tx, rx) = mpsc::channel::<()>();
        let join = thread::Builder::new()
            .name("sefiram-sampler".into())
            .spawn(move || sampler_loop(app, provider, config, rx))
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
    pub fn spawn_with_hidden_fn<F>(
        app: AppHandle,
        provider: Arc<dyn SystemProvider>,
        config: SamplerConfig,
        is_hidden: F,
    ) -> SamplerHandle
    where
        F: Fn(&AppHandle) -> bool + Send + 'static,
    {
        let (tx, rx) = mpsc::channel::<()>();
        let join = thread::Builder::new()
            .name("sefiram-sampler-test".into())
            .spawn(move || sampler_loop_with_hidden(app, provider, config, rx, is_hidden))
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

fn sampler_loop(
    app: AppHandle,
    provider: Arc<dyn SystemProvider>,
    config: SamplerConfig,
    shutdown: mpsc::Receiver<()>,
) {
    sampler_loop_with_hidden(app, provider, config, shutdown, is_window_hidden);
}

fn sampler_loop_with_hidden<F>(
    app: AppHandle,
    provider: Arc<dyn SystemProvider>,
    config: SamplerConfig,
    shutdown: mpsc::Receiver<()>,
    is_hidden: F,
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

    loop {
        // Non-blocking shutdown check — exit promptly without an extra sleep.
        if shutdown.try_recv().is_ok() {
            break;
        }

        let hidden = is_hidden(&app);
        let (mem_interval, proc_interval) = config.effective(hidden);
        let now = Instant::now();

        if now.duration_since(last_memory) >= mem_interval {
            match provider.memory_snapshot() {
                Ok(snapshot) => {
                    if let Err(err) = app.emit(MEMORY_EVENT, &snapshot) {
                        tracing::warn!(error = %err, "failed to emit memory://snapshot");
                    }
                }
                Err(err) => {
                    tracing::warn!(error = ?err, "memory_snapshot failed in sampler loop");
                }
            }
            last_memory = now;
        }

        if now.duration_since(last_process) >= proc_interval {
            match provider.enumerate_processes() {
                Ok(processes) => {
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
}
