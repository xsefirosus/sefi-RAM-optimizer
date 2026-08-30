//! Tauri command layer for the history chart (plan P2-T7), the manual
//! optimize action (plan P3-T6), and Smart Optimize (plan P4-T3).
//!
//! Thin bridges from the frontend into managed state. Wire shapes are
//! deliberately minimal and camelCase to mirror their TS mirrors 1:1.
//!
//! Errors cross the seam as plain strings (`Result<_, String>`); the frontend
//! renders them via a `role="alert"` line and never guesses. Cooldown-busy is
//! NOT an error: it crosses as a structured value (`ManualRunOutcome::Busy`
//! / `SmartOutcome::Busy`) because a running cooldown is normal system status
//! (spec Section 12). Smart's `NotTriggered` is likewise a value: the system
//! simply was not under sustained pressure.

use std::sync::Arc;

use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager, State};

use crate::clock::{Clock, SystemClock};
use crate::intelligence::health::{
    health_score, FactorDetail, FactorKind, HealthInputs, ScoreResult,
};
use crate::intelligence::pressure::{classify, inputs_from_snapshot, PressureRing, PressureSample};
use crate::monitor::growth_tracker::GrowthTracker;
use crate::monitor::history::HistoryStore;
use crate::notify::NotificationKind;
use crate::optimize::engine::{SmartContext, SmartEngine, SmartOutcome};
use crate::optimize::{ManualRunOutcome, ManualRunner};
use crate::persistence::settings::{Settings, SettingsStore, SharedSettings};
use crate::platform::types::MemorySnapshot;
use crate::platform::SystemProvider;
use crate::tray::TrayState;

/// One chart-ready history point. Values are the window mean in bytes
/// (Tier-1 raw samples carry `mean == min == max`, so the live 5-minute view
/// is exact). Timestamps are Unix epoch milliseconds, oldest first.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryPointWire {
    pub ts_ms: u64,
    pub used_bytes: f64,
    pub available_bytes: f64,
    pub commit_bytes: f64,
}

/// Response of the `history_range` command: which range was answered plus its
/// points, oldest → newest.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryRangeWire {
    pub range_secs: u64,
    pub points: Vec<HistoryPointWire>,
}

/// Pure core of the command so the mapping is unit-testable without a Tauri
/// runtime. Any store error degrades to its display string at this seam.
pub fn history_range_wire(
    store: &HistoryStore,
    range_secs: u64,
) -> Result<HistoryRangeWire, String> {
    let view = store.range(range_secs).map_err(|err| err.to_string())?;
    let points = view
        .points
        .into_iter()
        .map(|point| HistoryPointWire {
            ts_ms: point.ts_ms,
            used_bytes: point.used.mean,
            available_bytes: point.available.mean,
            commit_bytes: point.commit.mean,
        })
        .collect();
    Ok(HistoryRangeWire {
        range_secs: view.range.as_secs(),
        points,
    })
}

/// `history_range(range_secs)` — read one of the five UI windows from the
/// managed [`HistoryStore`] (its interior is already behind a parking-lot
/// mutex, so concurrent sampler writes are safe).
#[tauri::command]
pub fn history_range(
    range_secs: u64,
    history: State<'_, Arc<HistoryStore>>,
) -> Result<HistoryRangeWire, String> {
    history_range_wire(&history, range_secs)
}

// ── Manual optimize (plan P3-T6) ─────────────────────────────────────────────

/// Pure core of `optimize_manual` so the seam is unit-testable without a
/// Tauri runtime. Builds the run context from live system readings (the same
/// provider the sampler uses), then delegates to [`ManualRunner::run`].
///
/// Only wholesale failures (unreadable memory snapshot) become `Err`;
/// cooldown-busy and per-process outcomes cross as structured values.
pub fn optimize_manual_wire(
    runner: &ManualRunner,
    foreground_pid: Option<u32>,
    user_idle_millis: u64,
    now_millis: u64,
    pids: Option<Vec<u32>>,
) -> Result<ManualRunOutcome, String> {
    let ctx = crate::optimize::safety::OptimizeContext::from_thresholds(
        now_millis,
        foreground_pid,
        user_idle_millis,
    );
    runner.run(pids, &ctx).map_err(|err| err.to_string())
}

/// `optimize_manual(pids?)` — one user-initiated optimization pass.
///
/// Runs on a blocking thread: a full pass includes the analyzer's T+30 s
/// measurement window, which must never occupy an async worker for its
/// duration. The frontend shows progress while this resolves.
///
/// A completed run fires the spec Section 22 "optimization completed"
/// receipt through the managed [`NotificationManager`] (never throttled,
/// best-effort — notification failure never fails the run).
#[tauri::command]
pub async fn optimize_manual(
    app: AppHandle,
    pids: Option<Vec<u32>>,
    runner: State<'_, Arc<ManualRunner>>,
    provider: State<'_, Arc<dyn SystemProvider>>,
) -> Result<ManualRunOutcome, String> {
    let runner = Arc::clone(&runner);
    let provider = Arc::clone(&provider);
    let outcome = tauri::async_runtime::spawn_blocking(move || {
        optimize_manual_wire(
            &runner,
            provider.foreground_pid(),
            provider.user_idle_millis(),
            SystemClock.now_millis(),
            pids,
        )
    })
    .await
    .map_err(|err| format!("optimization task failed to complete: {err}"))?;

    // P5-T2: completion receipt. `Complete` covers zero-trim runs too — an
    // honest "finished" beats silence; Busy/Err notify nothing. P5-T3: the
    // receipt honors its per-type enable flag from settings.
    if let Ok(ManualRunOutcome::Complete { report }) = &outcome {
        if let Some(manager) = app.try_state::<Arc<crate::notify::NotificationManager>>() {
            if optimization_done_enabled(&app) {
                manager.notify_optimization_done(report.sustained_recovered_bytes);
            }
        }
    }
    outcome
}

// ── Smart optimize (plan P4-T3) ────────────────────────────────────────────

/// Pure core of `optimize_smart` so the seam is unit-testable without a
/// Tauri runtime. Gathers the recent pressure ring snapshot plus live
/// foreground/idle readings, builds a `SmartContext`, and delegates to
/// `SmartEngine::run`. Only wholesale provider failures become `Err`;
/// `Busy` and `NotTriggered` cross as structured values.
pub fn optimize_smart_wire(
    engine: &SmartEngine,
    foreground_pid: Option<u32>,
    user_idle_millis: u64,
    now_millis: u64,
    recent_samples: Vec<PressureSample>,
) -> Result<SmartOutcome, String> {
    let ctx = SmartContext {
        now_millis,
        foreground_pid,
        user_idle_millis,
        recent_samples,
    };
    engine.run(&ctx).map_err(|err| err.to_string())
}

// ── Health summary (plan P4-T4) ─────────────────────────────────────────────

/// One factor for the dashboard health wire.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FactorWire {
    pub kind: String,
    pub weight: f64,
    pub contribution: f64,
    pub detail: serde_json::Value,
}

/// Health score wire for the dashboard (camelCase, mirrors `ScoreResult`).
/// Also reused verbatim by the CLI diagnostics payload (`--json` roundtrip).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HealthSummaryWire {
    pub score: u8,
    pub category: String,
    pub label: String,
    pub factors: Vec<FactorWire>,
}

/// Flagged growth entry for the dashboard.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GrowthEntryWire {
    pub pid: u32,
    pub name: String,
    pub slope_mb_per_min: f64,
    pub r2: f64,
    pub peak_bytes: u64,
    pub reason: String,
}

/// Pure mapping from a snapshot and growth flag to a health summary wire.
///
/// Any I/O decisions (reading managed state) happen outside; this function
/// is the testable core.
pub fn health_summary_wire_from_snapshot(
    snapshot: &MemorySnapshot,
    growth_flagged: bool,
) -> HealthSummaryWire {
    const BYTES_PER_MB: u64 = 1024 * 1024;
    let available_mb = snapshot.available_physical_bytes / BYTES_PER_MB;
    let commit_ratio = if snapshot.commit_limit_bytes == 0 {
        f64::NAN
    } else {
        snapshot.commit_usage_bytes as f64 / snapshot.commit_limit_bytes as f64
    };
    let pool_ratio = match (snapshot.paged_pool_bytes, snapshot.nonpaged_pool_bytes) {
        (Some(paged), Some(nonpaged)) if snapshot.total_physical_bytes > 0 => {
            let sum = paged as f64 + nonpaged as f64;
            Some(sum / snapshot.total_physical_bytes as f64)
        }
        _ => None,
    };
    let inputs = HealthInputs {
        memory_pressure: classify(&inputs_from_snapshot(snapshot)),
        available_mb,
        commit_ratio,
        paging_pages_in_per_sec: snapshot.hard_page_faults_per_sec,
        sustained_pressure_fraction: 0.0,
        kernel_pool_pressure_ratio: pool_ratio,
        abnormal_growth_detected: Some(growth_flagged),
    };
    let result = health_score(&inputs);
    health_wire_from_score(&result)
}

/// Map a `ScoreResult` to its wire shape.
pub fn health_wire_from_score(result: &ScoreResult) -> HealthSummaryWire {
    let category = result.category();
    let factors = result
        .factors
        .iter()
        .map(|factor| {
            let kind_str = match factor.kind {
                FactorKind::MemoryPressure => "MemoryPressure",
                FactorKind::AvailableMemory => "AvailableMemory",
                FactorKind::CommitPressure => "CommitPressure",
                FactorKind::PagingActivity => "PagingActivity",
                FactorKind::SustainedPressure => "SustainedPressure",
                FactorKind::KernelPool => "KernelPool",
                FactorKind::AbnormalGrowth => "AbnormalGrowth",
            }
            .to_owned();
            let detail = match factor.detail {
                FactorDetail::PressureLevel { level } => {
                    serde_json::json!({ "level": level.label() })
                }
                FactorDetail::AvailableMb { available_mb } => {
                    serde_json::json!({ "availableMb": available_mb })
                }
                FactorDetail::CommitRatio { ratio } => {
                    serde_json::json!({ "ratio": ratio })
                }
                FactorDetail::PagingRate { pages_in_per_sec } => {
                    serde_json::json!({ "pagesInPerSec": pages_in_per_sec })
                }
                FactorDetail::SustainedFraction { fraction } => {
                    serde_json::json!({ "fraction": fraction })
                }
                FactorDetail::PoolRatio { ratio } => {
                    serde_json::json!({ "ratio": ratio })
                }
                FactorDetail::GrowthDetected { detected } => {
                    serde_json::json!({ "detected": detected })
                }
            };
            FactorWire {
                kind: kind_str,
                weight: factor.weight,
                contribution: factor.contribution,
                detail,
            }
        })
        .collect();
    HealthSummaryWire {
        score: result.score,
        category: category.label().to_owned(),
        label: category.label().to_owned(),
        factors,
    }
}

/// Pure growth mapping.
pub fn growth_wires_from_tracker(tracker: &GrowthTracker) -> Vec<GrowthEntryWire> {
    tracker
        .flagged()
        .into_iter()
        .map(|entry| GrowthEntryWire {
            pid: entry.pid,
            name: entry.name,
            slope_mb_per_min: entry.verdict.slope_mb_per_min,
            r2: entry.verdict.r2,
            peak_bytes: entry.verdict.peak_bytes,
            reason: format!("{:?}", entry.verdict.reason),
        })
        .collect()
}

/// `get_health_summary` — dashboard health derived from the latest snapshot.
///
/// Managed state `latest` is written by the sampler every memory tick;
/// `growth` tracker supplies the growth flag.
#[tauri::command]
pub fn get_health_summary(
    latest: State<'_, Arc<Mutex<Option<MemorySnapshot>>>>,
    growth: State<'_, Arc<Mutex<GrowthTracker>>>,
) -> Result<HealthSummaryWire, String> {
    let snapshot = latest
        .lock()
        .clone()
        .ok_or_else(|| "no memory snapshot yet".to_string())?;
    let flagged = growth.lock().any_flagged();
    Ok(health_summary_wire_from_snapshot(&snapshot, flagged))
}

/// `get_growth_verdicts` — flagged growth rings for dashboard chips.
#[tauri::command]
pub fn get_growth_verdicts(growth: State<'_, Arc<Mutex<GrowthTracker>>>) -> Vec<GrowthEntryWire> {
    growth_wires_from_tracker(&growth.lock())
}

// ── Self-monitoring (plan P6-T2, spec Section 24) ────────────────────────────

/// `get_self_metrics()` — SefiRAM's own working set, CPU and uptime from the
/// latest sampler-tracked values ("If a RAM optimizer cannot show its own
/// numbers, it has no credibility").
///
/// Total by contract: before the first sample the wire honestly carries
/// `pid` plus null metrics (`—` in the UI), never an error string and never
/// fabricated zeros. Live updates arrive via the `self://metrics` event; this
/// command exists for first paint after mount.
#[tauri::command]
pub fn get_self_metrics(
    monitor: State<'_, Arc<Mutex<crate::monitor::self_monitor::SelfMonitor>>>,
) -> crate::monitor::self_monitor::SelfMetrics {
    monitor.lock().snapshot()
}

/// `optimize_smart()` — one Smart Optimize pass.
///
/// Runs on a blocking thread for the same T+30 s reason as manual. The
/// pressure ring is cloned under its lock before the blocking hop so the
/// sampler can keep pushing without contention. A completed run fires the
/// spec Section 22 completion receipt (best-effort, never throttled).
#[tauri::command]
pub async fn optimize_smart(
    app: AppHandle,
    engine: State<'_, Arc<SmartEngine>>,
    provider: State<'_, Arc<dyn SystemProvider>>,
    pressure_ring: State<'_, PressureRing>,
) -> Result<SmartOutcome, String> {
    let engine = Arc::clone(&engine);
    let provider = Arc::clone(&provider);
    let pressure_ring = Arc::clone(&pressure_ring);
    let outcome = tauri::async_runtime::spawn_blocking(move || {
        let recent: Vec<PressureSample> = pressure_ring.lock().iter().copied().collect();
        optimize_smart_wire(
            &engine,
            provider.foreground_pid(),
            provider.user_idle_millis(),
            SystemClock.now_millis(),
            recent,
        )
    })
    .await
    .map_err(|err| format!("smart optimization task failed to complete: {err}"))?;

    // P5-T2: completion receipt (see optimize_manual). P5-T3: gated by the
    // per-type enable flag.
    if let Ok(SmartOutcome::Complete { report, .. }) = &outcome {
        if let Some(manager) = app.try_state::<Arc<crate::notify::NotificationManager>>() {
            if optimization_done_enabled(&app) {
                manager.notify_optimization_done(report.sustained_recovered_bytes);
            }
        }
    }
    outcome
}

// ── Settings (plan P5-T3, spec Section 23) ───────────────────────────────────

/// Pure core of `set_settings`: the trust-boundary validation pass. Numeric
/// values clamp into their thresholds-derived ranges / tier sets; theme
/// validity is enforced by serde at deserialization (an unknown tag fails
/// the command before this runs — honest rejection at the boundary, unlike
/// the file loader which degrades gracefully because a corrupt preference
/// file must never take down startup).
#[must_use]
pub fn set_settings_seam(incoming: Settings) -> Settings {
    incoming.clamped()
}

/// `get_settings()` — the current in-memory settings snapshot (camelCase
/// wire; [`Settings`] doubles as its own payload like the platform types).
#[tauri::command]
pub fn get_settings(shared: State<'_, SharedSettings>) -> Settings {
    shared.read().clone()
}

/// `set_settings(incoming)` — validate + clamp, apply autostart delta,
/// persist durably, then swap the in-memory authority and live-apply the
/// tray flags.
///
/// Ordering: persistence happens FIRST for every field EXCEPT the autostart
/// flag (P5-T4, documented divergence). The persisted boolean *claims* a
/// registry state, so when the desired autostart state differs from the
/// persisted one the registry is applied through
/// [`crate::autostart::apply_desired`] BEFORE the durable write — a failed
/// claim must never become durable. Any failure (registry or filesystem)
/// leaves disk, memory, tray atomics, and the menu checkbox at the previous
/// consistent state and surfaces as an error string. Whatever drifts
/// between sessions reconverges at boot via lib.rs's idempotent startup
/// application.
///
/// # Errors
/// A plain error string when the autostart application or the durable
/// write fails (house seam shape).
#[tauri::command]
pub fn set_settings(
    app: AppHandle,
    incoming: Settings,
    shared: State<'_, SharedSettings>,
    store: State<'_, Arc<SettingsStore>>,
    tray: State<'_, Arc<TrayState>>,
) -> Result<Settings, String> {
    // Proxy for "entry currently present": under the maintained invariant
    // (every mutation site syncs registry before persist; boot re-syncs)
    // the previously persisted flag mirrors the registry. Divergence from
    // external edits heals at the next start, never mid-session here.
    let previous_start_with_windows = shared.read().start_with_windows;
    let next = set_settings_seam(incoming);

    if crate::autostart::op_for(next.start_with_windows, previous_start_with_windows)
        != crate::autostart::AutostartOp::Nothing
    {
        let manager = app
            .try_state::<tauri_plugin_autostart::AutoLaunchManager>()
            .ok_or_else(|| "autostart plugin unavailable".to_string())?;
        crate::autostart::apply_desired(&manager, next.start_with_windows)
            .map_err(|err| format!("failed to update the autostart entry: {err}"))?;
    }

    store
        .persist(&next)
        .map_err(|err| format!("failed to persist settings: {err}"))?;
    *shared.write() = next.clone();
    tray.apply_settings(&next);
    tray.update_autostart_item(next.start_with_windows);
    Ok(next)
}

/// Apply one mutation to the shared settings: read → mutate → clamp →
/// persist → swap. Returns the new snapshot so callers can mirror it into
/// fast session state (tray atomics); `None` when the managed state is
/// absent (tests/headless) or the durable write failed.
pub fn update_shared_settings(
    app: &AppHandle,
    mutate: impl FnOnce(&mut Settings),
) -> Option<Settings> {
    let shared: SharedSettings = app.try_state::<SharedSettings>()?.inner().clone();
    let store: Arc<SettingsStore> = app.try_state::<Arc<SettingsStore>>()?.inner().clone();

    let mut next = shared.read().clone();
    mutate(&mut next);
    let next = next.clamped();
    if let Err(err) = store.persist(&next) {
        tracing::warn!(error = %err, "settings persist failed; keeping previous values");
        return None;
    }
    *shared.write() = next.clone();
    Some(next)
}

/// Whether the completion receipt may fire for this run (per-type enable,
/// spec Section 23 Notifications group). Missing state = enabled so tests
/// and headless runs keep their receipts.
fn optimization_done_enabled(app: &AppHandle) -> bool {
    app.try_state::<SharedSettings>()
        .map(|s| {
            s.read()
                .notification_enabled(NotificationKind::OptimizationDone)
        })
        .unwrap_or(true)
}

// ── Elevation (plan P5-T5, spec Section 25 model) ────────────────────────────

/// Delay before the unelevated instance exits after a CONFIRMED relaunch.
/// Long enough for this command's response to reach the webview first; short
/// enough that two instances never meaningfully overlap. The exit is part of
/// what the confirm dialog describes ("this window closes").
const RELAUNCH_EXIT_DELAY_MS: u64 = 800;

/// Wire shape of a relaunch attempt (internally tagged `status`, camelCase):
/// `{status:"launched"} | {status:"declinedByUser"} | {status:"failed",reason}`.
/// A declined UAC prompt is a VALUE here — the command itself never returns
/// `Err` and never panics, so the UI can always render an honest line.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "status", rename_all = "camelCase")]
pub enum ElevationResultWire {
    Launched,
    DeclinedByUser,
    Failed { reason: String },
}

/// Pure core of the elevation commands so the mapping is testable without a
/// runtime: structured outcome → wire enum, one arm each.
pub fn elevation_wire(outcome: &crate::platform::ElevationLaunchOutcome) -> ElevationResultWire {
    match outcome {
        crate::platform::ElevationLaunchOutcome::Launched => ElevationResultWire::Launched,
        crate::platform::ElevationLaunchOutcome::DeclinedByUser => {
            ElevationResultWire::DeclinedByUser
        }
        crate::platform::ElevationLaunchOutcome::Failed { reason } => ElevationResultWire::Failed {
            reason: reason.clone(),
        },
    }
}

/// `request_elevation()` — relaunch SefiRAM elevated (spec Section 25 rule 4).
///
/// Called ONLY from the explicit user click behind the explain-dialog; there
/// is no startup path, timer, or tray trigger anywhere in this codebase.
/// On a confirmed launch, the unelevated instance schedules its own graceful
/// exit so exactly one instance remains (the dialog says so up front).
#[tauri::command]
pub fn request_elevation(app: AppHandle) -> ElevationResultWire {
    let outcome = crate::platform::request_elevated_relaunch();
    let wire = elevation_wire(&outcome);
    if matches!(outcome, crate::platform::ElevationLaunchOutcome::Launched) {
        let handle = app.clone();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(RELAUNCH_EXIT_DELAY_MS));
            handle.exit(0);
        });
    }
    tracing::info!(?outcome, "user-initiated elevation relaunch attempted");
    wire
}

/// `get_elevation_status()` — whether THIS process already runs with an
/// administrator token (`TokenElevation`), so the button can honestly say
/// "already elevated" instead of offering a pointless second UAC round-trip.
#[tauri::command]
pub fn get_elevation_status() -> Result<bool, String> {
    crate::platform::current_process_elevated()
        .map_err(|err| format!("elevation status unavailable: {err}"))
}

// ── Simulation mode (plan P6-T6, spec Section 26) ──────────────────────────

/// Pure seam for `set_simulation_mode`: whether the feature flag permits
/// synthetic data. Isolated so the gate is testable without a Tauri runtime.
#[must_use]
pub fn simulation_feature_enabled() -> bool {
    cfg!(feature = "simulation")
}

/// Pure core of `get_simulation_mode` so the seam is unit-testable without a
/// Tauri runtime.
#[must_use]
pub fn get_simulation_mode_wire(settings: &Settings) -> bool {
    if simulation_feature_enabled() {
        settings.simulation_mode
    } else {
        false
    }
}

/// Pure core of `set_simulation_mode`: returns the clamped next settings or an
/// error string when the feature is absent. No I/O, no Tauri.
pub fn set_simulation_mode_wire(current: &Settings, enabled: bool) -> Result<Settings, String> {
    if !simulation_feature_enabled() {
        return Err(
            "simulation mode not available in this build (feature flag disabled)".to_string(),
        );
    }
    let mut next = current.clone();
    next.simulation_mode = enabled;
    Ok(next.clamped())
}

/// `get_simulation_mode()` — whether synthetic data is currently active.
///
/// When the `simulation` feature is absent this always returns `false` —
/// synthetic data is never reachable in release builds (spec Section 26).
#[tauri::command]
pub fn get_simulation_mode(shared: State<'_, SharedSettings>) -> bool {
    get_simulation_mode_wire(&shared.read())
}

/// `set_simulation_mode(enabled)` — toggle synthetic data (spec Section 26).
///
/// Persists the flag through [`SettingsStore`] and swaps the in-memory
/// authority so the [`crate::platform::simulation::SimulationProvider`] wrapper
/// (which reads the same [`SharedSettings`] on every call) switches its
/// delegate immediately — no restart required. When the `simulation` feature is
/// absent the command fails with an honest error string and never mutates
/// anything.
///
/// # Errors
/// `Err(String)` when the feature is disabled or persistence fails.
#[tauri::command]
pub fn set_simulation_mode(
    enabled: bool,
    shared: State<'_, SharedSettings>,
    store: State<'_, Arc<SettingsStore>>,
) -> Result<bool, String> {
    let current = shared.read().clone();
    let next = set_simulation_mode_wire(&current, enabled)?;
    store
        .persist(&next)
        .map_err(|err| format!("failed to persist simulation mode: {err}"))?;
    *shared.write() = next.clone();
    Ok(next.simulation_mode)
}

/// `get_simulation_scenarios()` — list of declarative fixture stems available
/// for simulation (spec Section 26). Empty when the feature is absent so
/// release builds expose no synthetic catalogue.
#[tauri::command]
pub fn get_simulation_scenarios() -> Vec<String> {
    if simulation_feature_enabled() {
        crate::platform::mock::MockProvider::ALL_SCENARIOS
            .iter()
            .map(|s| (*s).to_string())
            .collect()
    } else {
        Vec::new()
    }
}

// ── Exclusions (plan Step 3, spec Section 19) ──────────────────────────────

/// Wire shape for one exclusion as seen by the settings UI.
///
/// Mirrors the `exclusions.json` on-disk shape `{ foldedKey: { path, mode } }`
/// but flattened to an array element for the `get_exclusions` list. `mode` uses
/// the JSON wire names `neverOptimize` / `alwaysWhenIdle` / `ignore` (single
/// definition site stays `safety::ExclusionMode`; this module only maps the
/// strings). `foldedKey` is the `trim() + to_lowercase()` lookup key — shown
/// in the UI so users see why `C:\App\Tool.exe` and `c:\app\tool.exe` are the
/// same row (Windows case-insensitive). No new crate; thin wrappers over the
/// existing `ExclusionStore` seam already managed in `lib.rs`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExclusionWire {
    /// Path exactly as last written (display fidelity).
    pub path: String,
    /// Wire name of the mode: `neverOptimize` | `alwaysWhenIdle` | `ignore`.
    pub mode: String,
    /// Folded lookup key (`trim` + `to_lowercase`) for case-insensitive display.
    pub folded_key: String,
}

/// Fold an executable path to its storage/lookup key (mirrors
/// `persistence::exclusions::fold_key` — `trim` + Unicode-aware lowercase).
fn exclusion_fold_key(exe_path: &str) -> String {
    exe_path.trim().to_lowercase()
}

fn exclusion_mode_to_wire(mode: crate::optimize::safety::ExclusionMode) -> &'static str {
    match mode {
        crate::optimize::safety::ExclusionMode::NeverOptimize => "neverOptimize",
        crate::optimize::safety::ExclusionMode::AlwaysWhenIdle => "alwaysWhenIdle",
        crate::optimize::safety::ExclusionMode::Ignore => "ignore",
    }
}

fn exclusion_mode_from_wire(wire: &str) -> Option<crate::optimize::safety::ExclusionMode> {
    match wire {
        "neverOptimize" => Some(crate::optimize::safety::ExclusionMode::NeverOptimize),
        "alwaysWhenIdle" => Some(crate::optimize::safety::ExclusionMode::AlwaysWhenIdle),
        "ignore" => Some(crate::optimize::safety::ExclusionMode::Ignore),
        _ => None,
    }
}

fn exclusion_wire_from_entry(
    entry: &crate::persistence::exclusions::ExclusionEntry,
) -> ExclusionWire {
    ExclusionWire {
        folded_key: exclusion_fold_key(&entry.path),
        path: entry.path.clone(),
        mode: exclusion_mode_to_wire(entry.mode).to_owned(),
    }
}

/// Pure core of `get_exclusions` — maps a slice of entries to wires (testable).
#[must_use]
pub fn get_exclusions_wire(
    entries: &[crate::persistence::exclusions::ExclusionEntry],
) -> Vec<ExclusionWire> {
    entries.iter().map(exclusion_wire_from_entry).collect()
}

/// `get_exclusions()` — list every exclusion, deterministically ordered by
/// folded path (the `BTreeMap` order), original spellings preserved.
#[tauri::command]
pub fn get_exclusions(
    store: State<'_, std::sync::Arc<crate::persistence::exclusions::ExclusionStore>>,
) -> Vec<ExclusionWire> {
    let entries = store.list();
    get_exclusions_wire(&entries)
}

/// Pure validation for `set_exclusion` mode string (trust-boundary check).
#[must_use]
pub fn parse_exclusion_mode_wire(
    wire: &str,
) -> Result<crate::optimize::safety::ExclusionMode, String> {
    exclusion_mode_from_wire(wire).ok_or_else(|| {
        format!(
            "unknown exclusion mode {wire:?} — expected neverOptimize | alwaysWhenIdle | ignore"
        )
    })
}

/// `set_exclusion(path, mode)` — insert or overwrite one exclusion.
///
/// `path` is the full executable path (trust-boundary: blank rejected);
/// `mode` is the wire name. Overwrites by folded key so re-setting the same
/// path under different casing replaces the row and the latest spelling wins.
/// Returns the stored wire (including the folded key) so the UI can update
/// without a second round-trip. Enforcement stays inside `SafetyManager` — this
/// command only persists.
#[tauri::command]
pub fn set_exclusion(
    path: String,
    mode: String,
    store: State<'_, std::sync::Arc<crate::persistence::exclusions::ExclusionStore>>,
) -> Result<ExclusionWire, String> {
    let parsed = parse_exclusion_mode_wire(&mode)?;
    store
        .set_mode(&path, parsed)
        .map_err(|err| err.to_string())?;
    // The stored row reflects the trimmed spelling + folded key.
    let trimmed = path.trim().to_owned();
    Ok(ExclusionWire {
        folded_key: exclusion_fold_key(&trimmed),
        path: trimmed,
        mode: exclusion_mode_to_wire(parsed).to_owned(),
    })
}

/// `remove_exclusion(path)` — remove the exclusion for `path` (any casing).
/// Returns `true` when a row was removed, `false` when absent (no write).
#[tauri::command]
pub fn remove_exclusion(
    path: String,
    store: State<'_, std::sync::Arc<crate::persistence::exclusions::ExclusionStore>>,
) -> Result<bool, String> {
    store.remove(&path).map_err(|err| err.to_string())
}

// ── Notifications — actionable toast seams (plan Step 7) ─────────────────────

/// Parse a `NotificationKind` wire name (serde camelCase single source).
///
/// Trust-boundary validation: unknown strings are rejected with an honest
/// error — the UI never guesses and the manager never silently drops.
#[must_use]
pub fn parse_notification_kind_wire(wire: &str) -> Result<NotificationKind, String> {
    match wire {
        "highPressure" => Ok(NotificationKind::HighPressure),
        "criticalPressure" => Ok(NotificationKind::CriticalPressure),
        "abnormalGrowth" => Ok(NotificationKind::AbnormalGrowth),
        "optimizationDone" => Ok(NotificationKind::OptimizationDone),
        _ => Err(format!(
            "unknown notification kind {wire:?} — expected highPressure | criticalPressure | abnormalGrowth | optimizationDone"
        )),
    }
}

/// Pure core of `ignore_notification` (testable without Tauri).
pub fn ignore_notification_wire(kind_wire: &str) -> Result<NotificationKind, String> {
    parse_notification_kind_wire(kind_wire)
}

/// Pure core of `dont_show_again_notification`.
pub fn dont_show_again_notification_wire(kind_wire: &str) -> Result<NotificationKind, String> {
    parse_notification_kind_wire(kind_wire)
}

/// `ignore_notification(kind)` — user chose "[Ignore]" on an in-app toast.
///
/// Suppresses that TYPE for `NOTIFY_COOLDOWN_IGNORE_SECS` (1 hour, spec
/// Section 22) across all processes. Session-scoped (see `notify.rs`).
/// Thin wrapper over the existing `NotificationManager::set_ignore` seam.
#[tauri::command]
pub fn ignore_notification(
    kind: String,
    manager: State<'_, std::sync::Arc<crate::notify::NotificationManager>>,
) -> Result<(), String> {
    let parsed = parse_notification_kind_wire(&kind)?;
    manager.set_ignore(parsed);
    Ok(())
}

/// `dont_show_again_notification(kind)` — user chose "[Don't show again]".
///
/// Permanently silences `kind` ("don't show again", spec Section 22).
/// Write-through to `notifications.json`; the file reflects the choice
/// before this call returns. Thin wrapper over `set_dont_show_again`.
#[tauri::command]
pub fn dont_show_again_notification(
    kind: String,
    manager: State<'_, std::sync::Arc<crate::notify::NotificationManager>>,
) -> Result<(), String> {
    let parsed = parse_notification_kind_wire(&kind)?;
    manager
        .set_dont_show_again(parsed)
        .map_err(|err| err.to_string())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::intelligence::pressure::PressureLevel;
    use crate::monitor::history::{HistorySample, TopProcess};

    const BASE_TS_MS: u64 = 1_700_000_040_000;
    const MIB: u64 = 1024 * 1024;

    fn sample(ts_ms: u64, used_mib: u64) -> HistorySample {
        HistorySample {
            ts_ms,
            used_physical_bytes: used_mib * MIB,
            available_physical_bytes: (16_384 - used_mib.min(16_383)) * MIB,
            commit_usage_bytes: used_mib * MIB * 2,
            pagefile_usage_percentage: Some(10.0),
            pressure: PressureLevel::Normal,
            top_processes: vec![TopProcess {
                name: "base.exe".into(),
                working_set_bytes: 100 * MIB,
            }],
        }
    }

    /// Best-effort unique temp directory, removed on drop (house pattern).
    struct TempDir(std::path::PathBuf);

    impl TempDir {
        fn new(label: &str) -> Self {
            static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::SystemTime::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let dir = std::env::temp_dir().join(format!(
                "sefiram-commands-{label}-{}-{nanos}-{n}",
                std::process::id()
            ));
            std::fs::create_dir_all(&dir).expect("create temp dir");
            TempDir(dir)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn temp_store(label: &str) -> (HistoryStore, TempDir) {
        let tmp = TempDir::new(label);
        let store = HistoryStore::open(tmp.0.join("history.sqlite")).expect("open store");
        (store, tmp)
    }

    #[test]
    fn wire_shape_is_camel_case() -> Result<(), serde_json::Error> {
        let wire = HistoryRangeWire {
            range_secs: 300,
            points: vec![HistoryPointWire {
                ts_ms: BASE_TS_MS,
                used_bytes: 8.0 * MIB as f64,
                available_bytes: 6.0 * MIB as f64,
                commit_bytes: 16.0 * MIB as f64,
            }],
        };
        let json = serde_json::to_string(&wire)?;
        assert!(json.contains("\"rangeSecs\":300"), "{json}");
        assert!(json.contains("\"usedBytes\":"), "{json}");
        assert!(json.contains("\"availableBytes\":"), "{json}");
        assert!(json.contains("\"commitBytes\":"), "{json}");
        assert!(json.contains("\"tsMs\":"), "{json}");
        Ok(())
    }

    #[test]
    fn invalid_range_surfaces_as_error_message() {
        let (store, _dir) = temp_store("invalid");
        let result = history_range_wire(&store, 999);
        assert!(
            matches!(&result, Err(message) if message.contains("invalid history range")),
            "unexpected result: {result:?}"
        );
    }

    #[test]
    fn tier1_points_map_means_in_order() {
        let (store, _dir) = temp_store("t1");
        for sec in 0..3u64 {
            store
                .push_sample(sample(BASE_TS_MS + sec * 1000, 8000 + sec))
                .expect("push");
        }
        let wire = history_range_wire(&store, 300).expect("range");
        assert_eq!(wire.range_secs, 300);
        assert_eq!(wire.points.len(), 3);
        assert_eq!(wire.points[0].ts_ms, BASE_TS_MS);
        assert_eq!(wire.points[0].used_bytes, (8000 * MIB) as f64);
        assert_eq!(wire.points[2].used_bytes, (8002 * MIB) as f64);
        // Oldest → newest ordering preserved across the seam.
        assert!(wire.points.windows(2).all(|w| w[0].ts_ms < w[1].ts_ms));
    }

    #[test]
    fn empty_store_yields_empty_point_list() {
        let (store, _dir) = temp_store("empty");
        let wire = history_range_wire(&store, 86_400).expect("range");
        assert_eq!(wire.range_secs, 86_400);
        assert!(wire.points.is_empty());
    }

    // ── optimize_manual seam (P3-T6) ─────────────────────────────────────────

    use crate::clock::{ManualClock, StepSleeper};
    use crate::optimize::analyzer::{
        BeforeAfterAnalyzer, InMemoryRevertHistory, RevertHistoryStore,
    };
    use crate::optimize::cooldown::{GlobalCooldown, JsonFileCooldownTracker};
    use crate::optimize::safety::{ExclusionSet, RiskSource, SafetyManager};
    use crate::optimize::{AnalyzerFactory, ManualRunner};
    use crate::platform::mock::{MockProvider, RawFixture};
    use crate::platform::types::ProcessSnapshot;

    const SEAM_NOW: u64 = 1_700_001_000_000;

    struct NoExclusions;

    impl ExclusionSet for NoExclusions {
        fn matches(&self, _path: &str) -> Option<crate::optimize::safety::ExclusionMode> {
            None
        }
    }

    /// Everything-LowRisk source: this seam test pins the WIRE, not the gate
    /// (gate coverage lives in optimize::manual / safety tests).
    struct PermissiveRisk;

    impl RiskSource for PermissiveRisk {
        fn classify(&self, _snapshot: &ProcessSnapshot) -> crate::intelligence::risk::RiskLevel {
            crate::intelligence::risk::RiskLevel::LowRisk
        }
    }

    fn seam_runner(provider: Arc<dyn SystemProvider>) -> (Arc<ManualRunner>, Arc<GlobalCooldown>) {
        let cooldowns = Arc::new(
            JsonFileCooldownTracker::open(
                std::env::temp_dir().join(format!(
                    "sefiram_cmd_seam_{}_{}.json",
                    std::process::id(),
                    std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.subsec_nanos())
                        .unwrap_or(0)
                )),
                SEAM_NOW,
            )
            .expect("cooldown store"),
        );
        let reverts = Arc::new(InMemoryRevertHistory::new());
        let clock = Arc::new(ManualClock::new(SEAM_NOW));
        let safety = SafetyManager::new(
            Arc::new(PermissiveRisk),
            Arc::clone(&cooldowns) as Arc<dyn crate::optimize::safety::CooldownTracker>,
            Arc::new(NoExclusions),
            reverts.clone() as Arc<dyn RevertHistoryStore>,
        );
        let sleeper = Arc::new(StepSleeper::new(Arc::clone(&clock)));
        let factory: AnalyzerFactory = {
            let provider = Arc::clone(&provider);
            let reverts: Arc<dyn RevertHistoryStore> = reverts;
            let clock_dyn: Arc<dyn crate::clock::Clock> = clock;
            let sleeper: Arc<dyn crate::clock::Sleeper> = sleeper;
            Arc::new(move || {
                BeforeAfterAnalyzer::new(
                    Arc::clone(&provider),
                    Arc::clone(&reverts),
                    Arc::clone(&clock_dyn),
                    Arc::clone(&sleeper),
                )
            })
        };
        let global = Arc::new(GlobalCooldown::new());
        let runner = Arc::new(ManualRunner::new(
            provider,
            Arc::new(safety),
            factory,
            cooldowns,
            Arc::clone(&global),
        ));
        (runner, global)
    }

    // ── health summary seam (P4-T4) ──────────────────────────────────────────

    use crate::monitor::growth_tracker::GrowthTracker;
    use crate::platform::types::MemorySnapshot;

    fn test_snapshot(available_mb: u64, commit_ratio: f64) -> MemorySnapshot {
        let total = 16 * 1024 * 1024 * 1024u64;
        let available = available_mb * 1024 * 1024;
        let used = total.saturating_sub(available);
        let limit = (total as f64 / commit_ratio.max(0.01)) as u64;
        MemorySnapshot {
            total_physical_bytes: total,
            used_physical_bytes: used,
            available_physical_bytes: available,
            free_physical_bytes: None,
            active_bytes: None,
            standby_bytes: None,
            modified_bytes: None,
            zeroed_bytes: None,
            commit_usage_bytes: (limit as f64 * commit_ratio) as u64,
            commit_limit_bytes: limit,
            commit_percentage: Some(commit_ratio * 100.0),
            pagefile_usage_percentage: None,
            paged_pool_bytes: Some(100 * 1024 * 1024),
            nonpaged_pool_bytes: Some(50 * 1024 * 1024),
            system_cache_bytes: None,
            page_faults_per_sec: None,
            hard_page_faults_per_sec: Some(2.0),
        }
    }

    #[test]
    fn health_wire_good_has_no_urgent_factors() {
        let snap = test_snapshot(6000, 0.40);
        let wire = health_summary_wire_from_snapshot(&snap, false);
        assert!(
            wire.score >= 70,
            "good host must be >= GOOD_MIN, got {}",
            wire.score
        );
        assert_eq!(wire.category, "Excellent");
        // Wire must be camelCase
        let json = serde_json::to_string(&wire).expect("serialize");
        assert!(json.contains("\"score\":"), "{json}");
        assert!(json.contains("\"category\":"), "{json}");
        assert!(json.contains("\"factors\":"), "{json}");
        // AbnormalGrowth detail must be false, not flagged
        let growth_factor = wire
            .factors
            .iter()
            .find(|f| f.kind == "AbnormalGrowth")
            .expect("growth factor");
        assert!(growth_factor.detail.get("detected").unwrap().as_bool() == Some(false));
    }

    #[test]
    fn health_wire_high_pressure_scores_low_and_contains_high_level() {
        // Pressure HIGH via low available + high commit
        let snap = test_snapshot(1024, 0.78);
        let wire = health_summary_wire_from_snapshot(&snap, false);
        assert!(
            wire.score < 70,
            "high pressure must score < GOOD_MIN, got {}",
            wire.score
        );
        let pressure = wire
            .factors
            .iter()
            .find(|f| f.kind == "MemoryPressure")
            .expect("pressure");
        let level = pressure.detail.get("level").unwrap().as_str().unwrap();
        assert!(level == "HIGH" || level == "CRITICAL", "got {level}");
    }

    #[test]
    fn health_wire_growth_flagged_adds_detected_true() {
        let snap = test_snapshot(6000, 0.40);
        let wire_clean = health_summary_wire_from_snapshot(&snap, false);
        let wire_flagged = health_summary_wire_from_snapshot(&snap, true);
        assert!(
            wire_flagged.score < wire_clean.score,
            "growth flagged must deduct"
        );
        let growth = wire_flagged
            .factors
            .iter()
            .find(|f| f.kind == "AbnormalGrowth")
            .unwrap();
        assert_eq!(growth.detail.get("detected").unwrap().as_bool(), Some(true));
    }

    #[test]
    fn growth_wires_empty_when_no_growth() {
        let tracker = GrowthTracker::new();
        let wires = growth_wires_from_tracker(&tracker);
        assert!(wires.is_empty());
    }

    #[test]
    fn growth_wires_flagged_contains_slope_and_potential_wording() {
        let mut tracker = GrowthTracker::new();
        let base = 1_700_000_000_000u64;
        let minute: u64 = crate::intelligence::thresholds::GROWTH_MIN_WINDOW_MILLIS
            / crate::intelligence::thresholds::GROWTH_MIN_WINDOW_MINUTES;
        for i in 0..21u64 {
            let mb = 850 + (580 * i / 20);
            let row = ProcessSnapshot {
                pid: 42,
                name: "leaky.exe".into(),
                access_denied: false,
                executable_path: None,
                cpu_percent: None,
                working_set_bytes: None,
                private_bytes: Some(mb * 1024 * 1024),
                commit_bytes: None,
                peak_working_set_bytes: None,
                paged_pool_bytes: None,
                nonpaged_pool_bytes: None,
                page_fault_count: None,
                thread_count: None,
                handle_count: None,
                start_time_ms: Some(999),
            };
            tracker.observe(&[row], base + i * minute);
        }
        let wires = growth_wires_from_tracker(&tracker);
        assert_eq!(wires.len(), 1);
        assert_eq!(wires[0].pid, 42);
        assert!(wires[0].slope_mb_per_min >= 2.0);
        // Reason must contain PotentialGrowth wording via debug, and message layer uses "Potential abnormal..."
        assert!(wires[0].reason.contains("PotentialGrowth"));
        let json = serde_json::to_string(&wires).expect("serialize");
        assert!(json.contains("\"pid\":42"), "{json}");
        assert!(json.contains("\"slopeMbPerMin\":"), "{json}");
        assert!(json.contains("\"r2\":"), "{json}");
    }

    // ── settings seam (P5-T3) ─────────────────────────────────────────────────

    use crate::persistence::settings::ThemeSetting;

    /// The set seam clamps out-of-range numerics into thresholds ranges and
    /// leaves already-valid values bit-identical — the exact behavior the
    /// `set_settings` command applies before persisting.
    #[test]
    fn set_settings_seam_clamps_invalid_values_into_threshold_ranges() {
        let wild = Settings {
            memory_poll_interval_ms: 750,      // tie → snaps down to 500
            process_poll_interval_ms: 40_000,  // far above tiers → 10_000
            history_retention_secs: 0,         // below min → 300
            min_idle_duration_secs: u64::MAX,  // above max → 600
            min_memory_threshold_mb: u64::MAX, // above max → 1024
            cooldown_secs: 1,                  // below min → 60
            ..Settings::default()
        };
        let clamped = set_settings_seam(wild);
        assert_eq!(clamped.memory_poll_interval_ms, 500);
        assert_eq!(clamped.process_poll_interval_ms, 10_000);
        assert_eq!(
            clamped.history_retention_secs,
            crate::intelligence::thresholds::SETTINGS_HISTORY_RETENTION_MIN_SECS
        );
        assert_eq!(
            clamped.min_idle_duration_secs,
            crate::intelligence::thresholds::SETTINGS_SMART_MIN_IDLE_MAX_SECS
        );
        assert_eq!(
            clamped.min_memory_threshold_mb,
            crate::intelligence::thresholds::SETTINGS_SMART_MEMORY_THRESHOLD_MAX_MB
        );
        assert_eq!(
            clamped.cooldown_secs,
            crate::intelligence::thresholds::SETTINGS_SMART_COOLDOWN_MIN_SECS
        );

        // Valid input passes through unchanged.
        let fine = Settings {
            theme: ThemeSetting::Dark,
            smart_enabled: true,
            ..Settings::default()
        };
        assert_eq!(set_settings_seam(fine.clone()), fine);
    }

    /// get/set roundtrip through the pure seam + a real store: set(clamp)
    /// output equals what a restart would reload from disk.
    #[test]
    fn set_seam_output_round_trips_through_store_restart() {
        let dir = TempDir::new("settings-seam");
        let store = SettingsStore::open(dir.0.join("settings.json")).expect("open");
        let incoming = Settings {
            theme: ThemeSetting::Light,
            notify_abnormal_growth: false,
            memory_poll_interval_ms: 2_000,
            ..Settings::default()
        };

        let next = set_settings_seam(incoming.clone());
        store.persist(&next).expect("persist");

        // "Restart": fresh handle over the same path.
        let reopened = SettingsStore::open(dir.0.join("settings.json")).expect("reopen");
        assert_eq!(reopened.load().expect("reload"), next);
        assert_eq!(next.theme, ThemeSetting::Light);
        assert!(!next.notify_abnormal_growth);
    }

    /// P5-T4: the settings seam must never silently drop the autostart
    /// intent, and the decision the command makes from it matches the
    /// policy module's matrix — unchanged flag → no registry call; flipped
    /// flag → exactly the matching operation.
    #[test]
    fn settings_seam_preserves_autostart_intent_and_decides_matching_registry_op() {
        use crate::autostart::{op_for, AutostartOp};

        // Clamp pass-through: booleans are untouched by set_settings_seam.
        let on = Settings {
            start_with_windows: true,
            memory_poll_interval_ms: 999_999, // would clamp if the field were touched
            ..Settings::default()
        };
        let clamped = set_settings_seam(on.clone());
        assert!(clamped.start_with_windows, "intent survives clamping");

        // Decision parity for every (previous → desired) transition.
        let decide = |prev: bool, next: bool| op_for(next, prev);
        assert_eq!(decide(false, false), AutostartOp::Nothing);
        assert_eq!(decide(true, true), AutostartOp::Write);
        assert_eq!(decide(true, false), AutostartOp::Delete);
        assert_eq!(decide(false, true), AutostartOp::Write);
    }

    #[test]
    fn settings_wire_is_camel_case_over_the_command_seam() {
        let wire = serde_json::to_string(&Settings::default()).expect("serialize");
        for key in [
            "\"startWithWindows\":",
            "\"minimizeToTray\":",
            "\"memoryPollIntervalMs\":",
            "\"historyRetentionSecs\":",
            "\"minIdleDurationSecs\":",
            "\"notifyOptimizationDone\":",
            "\"simulationMode\":",
        ] {
            assert!(wire.contains(key), "missing {key} in {wire}");
        }
    }

    /// The wire seam passes a completed run through untouched and keeps
    /// cooldown-busy as a structured Ok value — never an Err string.
    #[test]
    fn optimize_manual_wire_passes_reports_and_busy_values() {
        // Empty machine (fixture with its process list cleared): the run
        // completes with an honest empty report.
        let mut raw: RawFixture =
            serde_json::from_str(MockProvider::fixture_json("normal_16gb").expect("embedded"))
                .expect("fixture parses");
        raw.processes.clear();
        let empty = MockProvider::from_raw(raw);
        let (runner, _global) = seam_runner(Arc::new(empty));
        let outcome = optimize_manual_wire(&runner, None, u64::MAX, SEAM_NOW, None)
            .expect("run is not an error");
        match outcome {
            ManualRunOutcome::Complete { report } => {
                assert_eq!(report.optimized_count, 0);
                assert_eq!(report.honest_outcome, "minimal");
            }
            other => panic!("expected Complete, got {other:?}"),
        }

        // Claim + end a run on the shared gate, then ask again THROUGH THE
        // WIRE function: busy must surface as a value, not an Err string.
        let mut raw: RawFixture =
            serde_json::from_str(MockProvider::fixture_json("normal_16gb").expect("embedded"))
                .expect("fixture parses");
        raw.processes.clear();
        let (runner, global) = seam_runner(Arc::new(MockProvider::from_raw(raw)));
        global.begin_run(SEAM_NOW).expect("claim");
        global.end_run(SEAM_NOW);
        match optimize_manual_wire(&runner, None, u64::MAX, SEAM_NOW + 1_000, None) {
            Ok(ManualRunOutcome::Busy {
                reason,
                retry_after_secs,
            }) => {
                assert_eq!(reason, "GLOBAL_COOLDOWN");
                assert_eq!(retry_after_secs, 599);
            }
            other => panic!("expected structured Busy, got {other:?}"),
        }
    }

    // ── elevation seam (P5-T5) ───────────────────────────────────────────────

    use crate::platform::{ElevationLaunchOutcome, RELAUNCH_ARG};

    /// The relaunch response is a tagged union over `status` with camelCase
    /// keys — pinned byte-level so the TS mirror in src/lib/elevation.ts can
    /// never drift. A declined UAC prompt serializes as its own status, not
    /// an error string.
    #[test]
    fn elevation_wire_shapes_are_tagged_camel_case() -> Result<(), serde_json::Error> {
        let launched = serde_json::to_string(&elevation_wire(&ElevationLaunchOutcome::Launched))?;
        assert_eq!(launched, r#"{"status":"launched"}"#, "{launched}");

        let declined =
            serde_json::to_string(&elevation_wire(&ElevationLaunchOutcome::DeclinedByUser))?;
        assert_eq!(declined, r#"{"status":"declinedByUser"}"#, "{declined}");

        let failed = serde_json::to_string(&elevation_wire(&ElevationLaunchOutcome::Failed {
            reason: "Win32 error 5".to_owned(),
        }))?;
        assert!(failed.contains(r#""status":"failed""#), "{failed}");
        assert!(failed.contains(r#""reason":"Win32 error 5""#), "{failed}");
        Ok(())
    }

    /// The command layer adds exactly one behavior on success (delayed exit)
    /// and nothing else; the pure mapping itself is total — every outcome
    /// variant maps to a wire variant and the function cannot fail.
    #[test]
    fn elevation_wire_mapping_is_total_and_never_errors() {
        for outcome in [
            ElevationLaunchOutcome::Launched,
            ElevationLaunchOutcome::DeclinedByUser,
            ElevationLaunchOutcome::Failed {
                reason: String::new(),
            },
        ] {
            // Constructing the wire must be infallible for every input.
            let _ = elevation_wire(&outcome);
        }
        assert_eq!(
            elevation_wire(&ElevationLaunchOutcome::DeclinedByUser),
            ElevationResultWire::DeclinedByUser
        );
    }

    /// The marker argument handed to the elevated instance comes from the one
    /// platform constant both launcher and startup check read.
    #[test]
    fn relaunch_marker_argument_is_stable() {
        assert_eq!(RELAUNCH_ARG, "--elevated-relaunch");
    }

    // ── self-monitoring seam (P6-T2) ─────────────────────────────────────────

    use crate::monitor::self_monitor::{SelfMetrics, SelfMonitor};
    use crate::platform::types::SelfProcessReading;

    /// P6-T2 command seam with a KNOWN working set: a synthetic reading of
    /// 64 MiB observed twice (baseline + 100 ms CPU over 1 s on 4 cores)
    /// must surface through the wire as exactly those values — this is what
    /// `get_self_metrics` returns after locking the managed monitor.
    #[test]
    fn get_self_metrics_seam_carries_known_working_set_and_cpu() {
        const MIB: u64 = 1024 * 1024;
        let mut monitor = SelfMonitor::new();
        let baseline = SelfProcessReading {
            pid: std::process::id(),
            logical_cores: 4,
            working_set_bytes: Some(64 * MIB),
            start_time_ms: Some(1_700_000_000_000),
            kernel_100ns: Some(0),
            user_100ns: Some(0),
        };
        monitor.observe_at_wall(&baseline, 0, 1_700_000_000_000);
        let next = SelfProcessReading {
            working_set_bytes: Some(64 * MIB + 512 * 1024),
            kernel_100ns: Some(1_000_000), // +100 ms CPU
            ..baseline.clone()
        };
        // Wall +1 s (100-ns units) → cpu_percent = 100 ms / (1000 ms × 4) = 2.5%.
        monitor.observe_at_wall(&next, 10_000_000, 1_700_000_001_000);

        let wire: SelfMetrics = monitor.snapshot();
        assert_eq!(wire.pid, std::process::id());
        assert_eq!(
            wire.working_set_bytes,
            Some(64 * MIB + 512 * 1024),
            "latest tracked value wins"
        );
        assert!((wire.cpu_percent.unwrap() - 2.5).abs() < 0.001);
        assert_eq!(wire.uptime_secs, Some(1));
    }

    /// The wire shape is pinned byte-level against the TS mirror in
    /// `src/lib/types.ts` (`SelfMetrics`) so it can never drift.
    #[test]
    fn self_metrics_wire_shapes_are_camel_case_with_nulls() -> Result<(), serde_json::Error> {
        let json = serde_json::to_string(&SelfMetrics {
            pid: 4242,
            working_set_bytes: Some(67_108_864),
            cpu_percent: None,
            uptime_secs: None,
        })?;
        assert_eq!(
            json, r#"{"pid":4242,"workingSetBytes":67108864,"cpuPercent":null,"uptimeSecs":null}"#,
            "{json}"
        );
        Ok(())
    }

    // ── simulation mode seam (P6-T6) ───────────────────────────────────────

    #[test]
    fn simulation_feature_gate_is_consistent_with_cfg() {
        assert_eq!(simulation_feature_enabled(), cfg!(feature = "simulation"));
    }

    #[test]
    fn get_simulation_mode_wire_respects_feature_gate() {
        let settings = Settings {
            simulation_mode: true,
            ..Default::default()
        };
        if cfg!(feature = "simulation") {
            assert!(
                get_simulation_mode_wire(&settings),
                "with feature, flag true must be visible"
            );
        } else {
            assert!(
                !get_simulation_mode_wire(&settings),
                "without feature, even flag true must read as false (release gate)"
            );
        }
        let settings = Settings {
            simulation_mode: false,
            ..Default::default()
        };
        assert!(
            !get_simulation_mode_wire(&settings),
            "flag false always false"
        );
    }

    #[test]
    fn set_simulation_mode_wire_succeeds_only_with_feature() {
        let current = Settings::default();
        let result = set_simulation_mode_wire(&current, true);
        if cfg!(feature = "simulation") {
            let next = result.expect("with feature, set must succeed");
            assert!(next.simulation_mode);
        } else {
            assert!(
                result.is_err(),
                "without feature, set must be rejected with honest error"
            );
            let err = result.unwrap_err();
            assert!(err.contains("feature flag"), "{err}");
        }
    }

    #[test]
    fn get_simulation_scenarios_gate_matches_feature() {
        let list = get_simulation_scenarios();
        if cfg!(feature = "simulation") {
            assert_eq!(
                list.len(),
                crate::platform::mock::MockProvider::ALL_SCENARIOS.len(),
                "with feature, scenario list must be complete"
            );
            assert!(list.contains(&"paging_pressure".to_string()));
            assert!(list.contains(&"8gb".to_string()));
        } else {
            assert!(
                list.is_empty(),
                "without feature, scenario catalogue must be empty (compiled out)"
            );
        }
    }
}
