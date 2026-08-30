pub mod autostart;
pub mod cli;
pub mod clock;
pub mod commands;
pub mod intelligence;
pub mod monitor;
pub mod notify;
pub mod optimize;
pub mod persistence;
pub mod platform;
pub mod tray;

use std::sync::Arc;

use parking_lot::Mutex;
use tauri::Manager;

use crate::clock::{Clock, SystemClock, ThreadSleeper};
use crate::intelligence::pressure::PressureRing;
use crate::monitor::growth_tracker::GrowthTracker;
use crate::monitor::history::HistoryStore;
use crate::monitor::idle::IdleTracker;
use crate::monitor::sampler::{Sampler, SamplerConfig};
use crate::optimize::analyzer::{BeforeAfterAnalyzer, JsonFileRevertHistory};
use crate::optimize::cooldown::{GlobalCooldown, JsonFileCooldownTracker};
use crate::optimize::engine::SmartEngine;
use crate::optimize::manual::{AnalyzerFactory, ManualRunner};
use crate::optimize::risk_source::CollectorRiskSource;
use crate::optimize::safety::SafetyManager;
use crate::persistence::exclusions::ExclusionStore;
use crate::platform::types::MemorySnapshot;
use crate::platform::SystemProvider;
use crate::tray::TrayState;

// Learn more about Tauri commands at https://tauri.app/develop/calling-rust/
#[tauri::command]
fn greet(name: &str) -> String {
    format!("Hello, {}! You've been greeted from Rust!", name)
}

/// Argv forwarded to us by a second instance (plan P5-T6): stored so the
/// handover is observable/debuggable; the single-instance callback focuses
/// the window, which IS the user-visible response to a duplicate launch.
#[derive(Default)]
pub struct ForwardedLaunch(parking_lot::Mutex<Vec<String>>);

impl ForwardedLaunch {
    /// The argv of the most recent second instance (empty if none yet).
    #[must_use]
    pub fn last_args(&self) -> Vec<String> {
        self.0.lock().clone()
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    // CLI branch (plan P5-T6, spec Section 27): parsed BEFORE any Tauri app
    // exists. A CLI invocation must never build the builder below - the
    // single-instance plugin would kill this process before it could serve,
    // and headless mode needs no window at all.
    if let Some(code) = cli::run_from_env() {
        std::process::exit(code);
    }

    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_autostart::Builder::new().build())
        .plugin(tauri_plugin_single_instance::init(|app, args, _cwd| {
            // Second GUI launch: bring the existing window forward (the
            // honest single-instance UX) and record what was handed over.
            tracing::info!(?args, "second instance handover");
            if let Some(state) = app.try_state::<ForwardedLaunch>() {
                *state.0.lock() = args.clone();
            }
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.unminimize();
                let _ = window.set_focus();
            }
        }))
        .invoke_handler(tauri::generate_handler![
            greet,
            commands::history_range,
            commands::optimize_manual,
            commands::optimize_smart,
            commands::get_health_summary,
            commands::get_growth_verdicts,
            commands::get_self_metrics,
            commands::get_settings,
            commands::set_settings,
            commands::request_elevation,
            commands::get_elevation_status,
            commands::get_simulation_mode,
            commands::set_simulation_mode,
            commands::get_simulation_scenarios,
            commands::get_exclusions,
            commands::set_exclusion,
            commands::remove_exclusion,
            commands::ignore_notification,
            commands::dont_show_again_notification
        ])
        .setup(|app| {
            // Elevation relaunch marker (plan P5-T5, spec Section 25): when
            // this instance was started by the user-approved elevated
            // relaunch, show ONE honest indicator (plain title suffix) and
            // change nothing else — elevation grants metric ACCESS, never
            // different behavior. The same SafetyManager gates apply.
            if std::env::args().any(|arg| arg == platform::RELAUNCH_ARG) {
                tracing::info!(
                    "running elevated via user-initiated relaunch (--elevated-relaunch)"
                );
                if let Some(window) = app.get_webview_window("main") {
                    let base = window.title().unwrap_or_else(|_| "sefiram".to_owned());
                    let titled = window.set_title(platform::elevated_title(&base).as_str());
                    if let Err(err) = titled {
                        tracing::warn!(error = %err, "elevated title suffix not applied");
                    }
                }
            }

            // Settings (plan P5-T3, spec Section 23): opened FIRST so the
            // tray flags and sampler cadence initialize from persisted
            // values. Startup-fails-loud on an unusable data dir like the
            // sibling stores; file contents degrade gracefully per the
            // settings module contract (unknown version → defaults).
            let data_dir = app.path().app_data_dir()?;
            std::fs::create_dir_all(&data_dir)?;
            // Single-instance handover record (plan P5-T6) - managed before
            // the run loop so the plugin callback can always find it.
            app.manage(ForwardedLaunch::default());
            let settings_store = Arc::new(
                persistence::SettingsStore::open(data_dir.join("settings.json"))
                    .map_err(|err| format!("failed to open settings store: {err}"))?,
            );
            let shared_settings: persistence::SharedSettings =
                Arc::new(parking_lot::RwLock::new(settings_store.load().map_err(
                    |err| format!("failed to load settings from {:?}: {err}", data_dir),
                )?));
            app.manage(Arc::clone(&settings_store));
            app.manage(Arc::clone(&shared_settings));

            // Autostart application at boot (plan P5-T4, spec Section 21):
            // the durable preference is re-asserted against the registry
            // idempotently (enable overwrites / disable is probe-guarded),
            // so a stale entry, a hand-deleted key, or an interrupted
            // toggle reconverges to the persisted setting on every start.
            // Best-effort: autostart must never take launch down; failure
            // logs and the tray/settings surfaces still show the probed
            // registry truth. Runs BEFORE tray construction so the initial
            // check-item state mirrors post-application reality.
            if let Some(manager) = app.try_state::<tauri_plugin_autostart::AutoLaunchManager>() {
                let desired = shared_settings.read().start_with_windows;
                if let Err(err) = autostart::apply_desired(&manager, desired) {
                    tracing::warn!(error = %err, "startup autostart application failed");
                }
            }

            // Tray state (P5-T1): must precede sampler and menu construction so the
            // throttled tooltip and CloseRequested handler can read it. P5-T3:
            // seeded from persisted settings (minimize-to-tray / start-with-Windows).
            let tray_state = Arc::new(TrayState::new(Arc::new(SystemClock)));
            tray_state.apply_settings(&shared_settings.read());
            app.manage(Arc::clone(&tray_state));

            // Single SystemProvider behind the trait seam — real on Windows,
            // mock fallback elsewhere (keeps `cargo test` green off-Windows).
            // P6-T6: wrapped in SimulationProvider so the settings flag
            // `simulation_mode` (feature-gated) can switch to synthetic data
            // at call time without restarting the sampler.
            let (real_provider, mock_provider): (Arc<dyn SystemProvider>, Arc<dyn SystemProvider>) = {
                #[cfg(windows)]
                let real: Arc<dyn SystemProvider> = Arc::new(platform::WindowsProvider::new());
                #[cfg(not(windows))]
                let real: Arc<dyn SystemProvider> = {
                    let mock = platform::mock::MockProvider::normal()
                        .expect("mock fixture load failed in setup");
                    Arc::new(mock)
                };
                let mock: Arc<dyn SystemProvider> = Arc::new(
                    platform::mock::MockProvider::normal()
                        .expect("simulation mock fixture load failed"),
                );
                (real, mock)
            };
            let provider: Arc<dyn SystemProvider> = Arc::new(platform::simulation::SimulationProvider::new(
                real_provider,
                mock_provider,
                Arc::clone(&shared_settings),
            ));

            // App data dir + the three JSON stores of the optimization layer.
            // Failures to open are startup failures on purpose: an unwritable
            // data dir means every persistence feature would be a silent lie.
            let history = Arc::new(HistoryStore::open(data_dir.join("history.sqlite")).map_err(
                |err| format!("failed to open history database at {:?}: {err}", data_dir),
            )?);
            // Managed as Arc so the sampler thread can hold a clone while the
            // command layer reaches it via State<Arc<HistoryStore>>.
            app.manage(Arc::clone(&history));

            let exclusions = Arc::new(
                ExclusionStore::open(data_dir.join("exclusions.json"))
                    .map_err(|err| format!("failed to open exclusion store: {err}"))?,
            );
            let revert_history = Arc::new(
                JsonFileRevertHistory::open(data_dir.join("revert-history.json"))
                    .map_err(|err| format!("failed to open revert history: {err}",))?,
            );
            // Managed so the CLI forwarding server can mirror the GUI's
            // Ignore-mode list filtering on `--processes` (spec Section 19).
            app.manage(Arc::clone(&exclusions));
            let cooldowns = Arc::new(
                JsonFileCooldownTracker::open(
                    data_dir.join("cooldowns.json"),
                    SystemClock.now_millis(),
                )
                .map_err(|err| format!("failed to open cooldown store: {err}"))?,
            );

            // Notification gate (plan P5-T2, spec Section 22): per-type
            // cooldowns + ignore/dont-show-again suppression, rendering via
            // tauri-plugin-notification. Startup-fails-loud like the other
            // stores — a lost dont-show-again file must not silently reshow
            // silenced types.
            let notifications = Arc::new(
                notify::NotificationManager::open(
                    data_dir.join("notifications.json"),
                    Arc::new(SystemClock),
                    Arc::new(notify::TauriNotificationSink::new(app.handle().clone())),
                )
                .map_err(|err| format!("failed to open notification store: {err}"))?,
            );
            app.manage(Arc::clone(&notifications));

            // The ONE gate, wired with real evidence sources. Analyzer and
            // gate share one revert store by construction (analyzer.revert_history()).
            let safety = Arc::new(SafetyManager::new(
                Arc::new(CollectorRiskSource),
                Arc::clone(&cooldowns) as Arc<dyn optimize::CooldownTracker>,
                Arc::clone(&exclusions) as Arc<dyn optimize::ExclusionSet>,
                revert_history.clone(),
            ));

            // Shared global cooldown gating both manual and smart runs (spec §12).
            let global = Arc::new(GlobalCooldown::new());

            // One fresh analyzer per measured trim; production measures in
            // real time against the same provider the sampler polls.
            let factory: AnalyzerFactory = {
                let provider = Arc::clone(&provider);
                let reverts = Arc::clone(&revert_history);
                Arc::new(move || {
                    BeforeAfterAnalyzer::new(
                        Arc::clone(&provider),
                        reverts.clone(),
                        Arc::new(SystemClock),
                        Arc::new(ThreadSleeper),
                    )
                })
            };
            let manual_runner = Arc::new(ManualRunner::new(
                Arc::clone(&provider),
                Arc::clone(&safety),
                Arc::clone(&factory),
                Arc::clone(&cooldowns),
                Arc::clone(&global),
            ));
            app.manage(manual_runner);

            let config = SamplerConfig::default();
            // Per-PID idle tracking (plan P4-T1): fed by the sampler's
            // process-tier tick, read by ranking layers (P4-T2 onward).
            let idle_tracker = Arc::new(Mutex::new(IdleTracker::new()));
            app.manage(Arc::clone(&idle_tracker));

            // Pressure ring for Smart Optimize sustained-HIGH gate (plan P4-T3).
            let pressure_ring: PressureRing =
                Arc::new(Mutex::new(std::collections::VecDeque::new()));
            app.manage(Arc::clone(&pressure_ring));

            // Latest snapshot for health summary (plan P4-T4).
            let latest_snapshot: Arc<Mutex<Option<MemorySnapshot>>> = Arc::new(Mutex::new(None));
            app.manage(Arc::clone(&latest_snapshot));

            // Per-PID growth rings for recommendations (plan P4-T4).
            let growth_tracker: Arc<Mutex<GrowthTracker>> =
                Arc::new(Mutex::new(GrowthTracker::new()));
            app.manage(Arc::clone(&growth_tracker));

            // Self-monitoring panel (plan P6-T2, spec Section 24): managed
            // BEFORE the sampler spawns so its memory-tier tick finds it via
            // try_state on the very first iteration and the panel has data
            // from the first emitted event onward.
            let self_monitor: Arc<Mutex<monitor::self_monitor::SelfMonitor>> =
                Arc::new(Mutex::new(monitor::self_monitor::SelfMonitor::new()));
            app.manage(Arc::clone(&self_monitor));

            // Smart Optimize engine (plan P4-T3): same provider/safety/cooldowns
            // plus ranking deps tied to live idle/exclusion state.
            let smart_engine = Arc::new(SmartEngine::new(
                Arc::clone(&provider),
                Arc::clone(&safety),
                Arc::clone(&factory),
                Arc::clone(&cooldowns),
                Arc::clone(&global),
                Some(Arc::clone(&idle_tracker)),
                Arc::clone(&exclusions),
            ));
            app.manage(smart_engine);

            let handle = Sampler::spawn(
                app.handle().clone(),
                Arc::clone(&provider),
                config,
                Some(history),
                Some(Arc::clone(&idle_tracker)),
                Some(Arc::clone(&pressure_ring)),
                Some(Arc::clone(&latest_snapshot)),
                Some(Arc::clone(&growth_tracker)),
            );

            // Managed state: sampler handle owns the background thread for the
            // app lifetime; provider is also managed for future commands.
            app.manage(provider);
            app.manage(handle);

            // System tray (P5-T1): Tauri v2 TrayIconBuilder, spec Section 20 menu.
            // Best-effort — tray is a shell affordance, not a correctness gate, so
            // failure logs but does not abort startup (e.g. no icon in headless tests).
            if let Err(err) = crate::tray::setup_tray(app.handle()) {
                tracing::warn!(error = %err, "tray setup failed");
            }

            // CLI forwarding server (plan P5-T6): the running instance serves
            // `sefiram --status|...` requests over loopback using the SAME
            // managed provider/runner the GUI commands use - one executor,
            // one gate, no second monitoring loop anywhere. Best-effort: a
            // bind failure degrades forwarding only; the GUI is unaffected.
            {
                let exec_ctx = cli::OpContext {
                    provider: Arc::clone(app.state::<Arc<dyn SystemProvider>>().inner()),
                    optimize: Some(Arc::clone(app.state::<Arc<ManualRunner>>().inner())),
                    exclusions: app
                        .try_state::<Arc<ExclusionStore>>()
                        .map(|s| Arc::clone(s.inner())),
                };
                let executor: cli::Executor =
                    Arc::new(move |request| cli::execute_request(request, &exec_ctx));
                let port_path = data_dir.join(cli::PORT_FILE_NAME);
                if let Err(err) = cli::spawn_server(executor, &port_path) {
                    tracing::warn!(error = %err, "CLI forwarding server unavailable");
                }
            }

            Ok(())
        })
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                // P5-T3: persisted settings are the authority for
                // minimize-to-tray; the tray atomics remain the fallback
                // mirror when settings state is absent.
                let minimize = window
                    .app_handle()
                    .try_state::<persistence::SharedSettings>()
                    .map(|s| s.read().minimize_to_tray)
                    .or_else(|| {
                        window
                            .app_handle()
                            .try_state::<Arc<TrayState>>()
                            .map(|s| s.minimize_to_tray_enabled())
                    })
                    .unwrap_or(false);
                if minimize {
                    let _ = window.hide();
                    api.prevent_close();
                }
            }
        })
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
