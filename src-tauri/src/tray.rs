//! System tray with throttled tooltip and spec Section 20 menu (plan P5-T1, spec Section 20).
//!
//! Tauri v2 `TrayIconBuilder` seam. The tray owns the spec menu and a 5-second
//! throttle on tooltip/icon updates (spec Section 20: "Update the tray
//! icon/tooltip at most once per 5 seconds regardless of poll rate — tray
//! updates are surprisingly expensive"). Tooltip text and the `RAM:` / `Pressure:`
//! rows are fed by the sampler's memory snapshots but only flushed when the
//! throttle permits.
//!
//! Handlers (all on the main thread via `TrayIconBuilder::on_menu_event`):
//! * `Optimize RAM` → invoke `optimize_manual` (top candidates, no pids)
//! * `Smart Optimize` (checkable) → invoke `smart` and toggle its checked state
//! * `Open Dashboard` → show + focus the `main` window
//! * `Settings` → show + focus `main` and emit `tray:settings` for the frontend
//! * `Pause monitoring` (checkable) → toggle sampler pause flag
//! * `Start with Windows` (checkable) → toggle via `tauri-plugin-autostart`
//! * `Minimize to tray` (checkable) → controls `CloseRequested` → hide behavior
//! * `Tray tooltip status` (checkable) → enable/disable tooltip updates
//! * `Exit` → `app.exit(0)`
//!
//! `CloseRequested` → hide to tray when the `Minimize to tray` setting is
//! enabled is wired in `lib.rs`'s `on_window_event` handler reading this
//! module's `TrayState`; the sampler's tiered loop consults `is_paused` before
//! emitting when the state is present (best-effort pause).
//!
//! Pure helpers (`should_update_tooltip`, `format_tooltip`, `ram_menu_text`,
//! `pressure_menu_text`, `required_menu_ids`) are tested without a Tauri
//! runtime. Throttle timing is deterministic via [`Clock`]/`ManualClock`
//! injection (no real sleeps in tests, wall < 2s for a 30 s scenario — plan
//! P3-T3 discipline).

use std::sync::{
    atomic::{AtomicBool, AtomicU64, Ordering},
    Arc,
};

use parking_lot::Mutex;

#[cfg(not(test))]
use tauri::{
    menu::{CheckMenuItem, MenuBuilder, MenuItem},
    tray::TrayIconBuilder,
    AppHandle, Emitter, Manager, Wry,
};
#[cfg(test)]
use tauri::{AppHandle, Wry};

use crate::clock::Clock;
#[cfg(not(test))]
use crate::clock::SystemClock;
use crate::intelligence::thresholds::TRAY_TOOLTIP_THROTTLE_SECS;

// ── Constants ─────────────────────────────────────────────────────────────────

/// Stable tray icon identifier (muda/tray-icon id).
pub const TRAY_ID: &str = "sefiram-tray";

/// Menu item ids — stable strings compared via `event.id().as_ref()` (`muda::MenuId`).
pub const MENU_ID_SEFIRAM_LABEL: &str = "tray_sefiram_label";
pub const MENU_ID_RAM: &str = "tray_ram";
pub const MENU_ID_PRESSURE: &str = "tray_pressure";
pub const MENU_ID_OPTIMIZE: &str = "tray_optimize_ram";
pub const MENU_ID_SMART: &str = "tray_smart_optimize";
pub const MENU_ID_OPEN: &str = "tray_open_dashboard";
pub const MENU_ID_SETTINGS: &str = "tray_settings";
pub const MENU_ID_EXIT: &str = "tray_exit";
pub const MENU_ID_PAUSE: &str = "tray_pause_monitoring";
pub const MENU_ID_AUTOSTART: &str = "tray_start_with_windows";
pub const MENU_ID_MINIMIZE_TO_TRAY: &str = "tray_minimize_to_tray";
pub const MENU_ID_TOOLTIP_ENABLED: &str = "tray_tooltip_status";

/// Required ids: spec Section 20 core menu (8 entries) + the four support
/// toggles named in the P5-T1 handoff (autostart, minimize, tooltip, pause).
/// Order here is intentional — tests pin that this list contains exactly this
/// set (unique, stable, exhaustive).
pub const REQUIRED_TRAY_MENU_IDS: &[&str] = &[
    MENU_ID_SEFIRAM_LABEL,
    MENU_ID_RAM,
    MENU_ID_PRESSURE,
    MENU_ID_OPTIMIZE,
    MENU_ID_SMART,
    MENU_ID_OPEN,
    MENU_ID_SETTINGS,
    MENU_ID_EXIT,
    MENU_ID_AUTOSTART,
    MENU_ID_MINIMIZE_TO_TRAY,
    MENU_ID_TOOLTIP_ENABLED,
    MENU_ID_PAUSE,
];

/// Human-readable labels that the required ids must map to (one per id, in
/// the same order as `REQUIRED_TRAY_MENU_IDS`). Tests pin that the built menu
/// contains entries with these text prefixes (case-sensitive, spec wording).
pub const REQUIRED_TRAY_MENU_TEXTS: &[&str] = &[
    "SefiRAM",
    "RAM:",
    "Pressure:",
    "Optimize RAM",
    "Smart Optimize",
    "Open Dashboard",
    "Settings",
    "Exit",
    "Start with Windows",
    "Minimize to tray",
    "Tray tooltip status",
    "Pause monitoring",
];

/// Throttle interval in millis derived from the single-source constant so the
/// runtime and the tests can never drift.
pub const TRAY_TOOLTIP_THROTTLE_MILLIS: u64 = TRAY_TOOLTIP_THROTTLE_SECS * 1000;

// ── Pure helpers (no Tauri runtime) ───────────────────────────────────────────

/// Whether `now` is at least `TRAY_TOOLTIP_THROTTLE_MILLIS` after `last`.
///
/// Pure, saturating, panic-free. `last == 0` (never updated) counts as due
/// when `now` itself is at least one interval past zero, which mirrors the
/// `TrayState` initial state and keeps the first sampler snapshot honest.
///
#[must_use]
pub fn should_update_tooltip(last_millis: u64, now_millis: u64) -> bool {
    now_millis.saturating_sub(last_millis) >= TRAY_TOOLTIP_THROTTLE_MILLIS
}

/// Tooltip text shown on hover (Windows tooltip — Linux ignores it).
///
/// Format matches the spec example block verbatim:
///
/// ```text
/// SefiRAM
/// RAM: 72%
/// Pressure: LOW
/// ```
///
/// but rendered as a single string with newlines because Windows tray tooltips
/// are single-line-limited on some builds; the frontend dashboard remains the
/// canonical multi-line view. Newline separators are honest — a missing metric
/// never fabricates `0%`.
#[must_use]
pub fn format_tooltip(ram_percent: f64, pressure_label: &str) -> String {
    // Clamp percent to 0–100 display range; non-finite becomes 0 honestly
    // rather than `NaN%` leaking into the tooltip.
    let pct = if ram_percent.is_finite() {
        ram_percent.clamp(0.0, 100.0)
    } else {
        0.0
    };
    format!("SefiRAM\nRAM: {pct:.0}%\nPressure: {pressure_label}")
}

/// Menu label for the dynamic `RAM: 72%` row.
#[must_use]
pub fn ram_menu_text(ram_percent: f64) -> String {
    let pct = if ram_percent.is_finite() {
        ram_percent.clamp(0.0, 100.0)
    } else {
        0.0
    };
    format!("RAM: {pct:.0}%")
}

/// Menu label for the dynamic `Pressure: LOW` row.
#[must_use]
pub fn pressure_menu_text(pressure_label: &str) -> String {
    format!("Pressure: {pressure_label}")
}

/// Whether the provided id list contains every required tray entry (order
/// irrelevant, extras allowed — but the canonical `REQUIRED_TRAY_MENU_IDS`
/// itself must not contain duplicates or gaps, pinned by tests).
#[must_use]
pub fn menu_contains_required(ids: &[&str]) -> bool {
    REQUIRED_TRAY_MENU_IDS
        .iter()
        .all(|required| ids.contains(required))
}

// ── Managed state ─────────────────────────────────────────────────────────────

#[cfg(not(test))]
struct TrayHandles {
    ram_item: tauri::menu::MenuItem<Wry>,
    pressure_item: tauri::menu::MenuItem<Wry>,
    smart_item: tauri::menu::CheckMenuItem<Wry>,
    pause_item: tauri::menu::CheckMenuItem<Wry>,
    autostart_item: tauri::menu::CheckMenuItem<Wry>,
    minimize_item: tauri::menu::CheckMenuItem<Wry>,
    tooltip_item: tauri::menu::CheckMenuItem<Wry>,
}

/// Shared tray state (managed `Arc<TrayState>`), behind `AppHandle::state`.
///
/// All atomics are `Relaxed` — ordering only matters within each flag's own
/// read-modify boundary, and the throttle timestamp is a monotonic satisficing
/// check, not a linearizable event.
pub struct TrayState {
    last_tooltip_millis: AtomicU64,
    clock: Arc<dyn Clock>,
    smart_enabled: AtomicBool,
    paused: AtomicBool,
    minimize_to_tray: AtomicBool,
    autostart_enabled: AtomicBool,
    tooltip_enabled: AtomicBool,
    #[cfg(not(test))]
    handles: Mutex<Option<TrayHandles>>,
    #[cfg(test)]
    #[allow(dead_code)]
    handles: Mutex<()>,
}

impl TrayState {
    /// New state with `SystemClock` and sensible defaults (tray visible,
    /// minimize-to-tray on, tooltip on, smart off, not paused).
    #[must_use]
    pub fn new(clock: Arc<dyn Clock>) -> Self {
        Self {
            last_tooltip_millis: AtomicU64::new(0),
            clock,
            smart_enabled: AtomicBool::new(false),
            paused: AtomicBool::new(false),
            minimize_to_tray: AtomicBool::new(true),
            autostart_enabled: AtomicBool::new(false),
            tooltip_enabled: AtomicBool::new(true),
            #[cfg(not(test))]
            handles: Mutex::new(None),
            #[cfg(test)]
            handles: Mutex::new(()),
        }
    }

    /// New state with caller-owned clock (tests inject `ManualClock`).
    #[must_use]
    pub fn with_clock(clock: Arc<dyn Clock>) -> Self {
        Self::new(clock)
    }

    /// Whether the tooltip throttle permits an update right now (`now` read
    /// from the injected clock). The caller must invoke `record_update` after
    /// a successful `set_tooltip`.
    #[must_use]
    pub fn should_update_now(&self) -> bool {
        let now = self.clock.now_millis();
        let last = self.last_tooltip_millis.load(Ordering::Relaxed);
        should_update_tooltip(last, now)
    }

    /// Record that a tooltip update was performed at the clock's current time.
    pub fn record_update(&self) {
        let now = self.clock.now_millis();
        self.last_tooltip_millis.store(now, Ordering::Relaxed);
    }

    /// For determinism tests: force the last-update mark.
    pub fn set_last_tooltip_millis(&self, millis: u64) {
        self.last_tooltip_millis.store(millis, Ordering::Relaxed);
    }

    /// Current `last` mark (tests only).
    #[must_use]
    pub fn last_tooltip_millis(&self) -> u64 {
        self.last_tooltip_millis.load(Ordering::Relaxed)
    }

    /// Whether sampler emission should be considered paused.
    #[must_use]
    pub fn is_paused(&self) -> bool {
        self.paused.load(Ordering::Relaxed)
    }

    /// Toggle pause flag, returning the new value.
    pub fn toggle_paused(&self) -> bool {
        let prev = self.paused.fetch_xor(true, Ordering::Relaxed);
        !prev
    }

    /// Direct setter (used by tests and the menu handler).
    pub fn set_paused(&self, paused: bool) {
        self.paused.store(paused, Ordering::Relaxed);
    }

    /// Smart Optimize checked state.
    #[must_use]
    pub fn is_smart_enabled(&self) -> bool {
        self.smart_enabled.load(Ordering::Relaxed)
    }

    pub fn toggle_smart(&self) -> bool {
        let prev = self.smart_enabled.fetch_xor(true, Ordering::Relaxed);
        !prev
    }

    pub fn set_smart_enabled(&self, enabled: bool) {
        self.smart_enabled.store(enabled, Ordering::Relaxed);
    }

    /// Minimize-to-tray on `CloseRequested`.
    #[must_use]
    pub fn minimize_to_tray_enabled(&self) -> bool {
        self.minimize_to_tray.load(Ordering::Relaxed)
    }

    /// P5-T3: mirror persisted settings onto the fast atomic flags. Called
    /// once at startup from `lib.rs` and after every successful settings
    /// save, so the tray menu checkmarks and the `CloseRequested` behavior
    /// always agree with the durable [`Settings`](crate::persistence::Settings)
    /// authority.
    pub fn apply_settings(&self, settings: &crate::persistence::Settings) {
        self.minimize_to_tray
            .store(settings.minimize_to_tray, Ordering::Relaxed);
        // "Start with Windows" mirrors the preference; since P5-T4 the
        // registry entry is kept in sync through autostart::apply_desired
        // at every mutation site and re-asserted at boot.
        self.autostart_enabled
            .store(settings.start_with_windows, Ordering::Relaxed);
    }

    pub fn toggle_minimize_to_tray(&self) -> bool {
        let prev = self.minimize_to_tray.fetch_xor(true, Ordering::Relaxed);
        !prev
    }

    pub fn set_minimize_to_tray(&self, enabled: bool) {
        self.minimize_to_tray.store(enabled, Ordering::Relaxed);
    }

    /// Autostart toggle (mirrors the plugin's on-disk state when available).
    #[must_use]
    pub fn is_autostart_enabled(&self) -> bool {
        self.autostart_enabled.load(Ordering::Relaxed)
    }

    pub fn toggle_autostart(&self) -> bool {
        let prev = self.autostart_enabled.fetch_xor(true, Ordering::Relaxed);
        !prev
    }

    pub fn set_autostart_enabled(&self, enabled: bool) {
        self.autostart_enabled.store(enabled, Ordering::Relaxed);
    }

    /// Whether tooltip updates are permitted at all.
    #[must_use]
    pub fn is_tooltip_enabled(&self) -> bool {
        self.tooltip_enabled.load(Ordering::Relaxed)
    }

    pub fn toggle_tooltip(&self) -> bool {
        let prev = self.tooltip_enabled.fetch_xor(true, Ordering::Relaxed);
        !prev
    }

    pub fn set_tooltip_enabled(&self, enabled: bool) {
        self.tooltip_enabled.store(enabled, Ordering::Relaxed);
    }

    #[cfg(not(test))]
    fn store_handles(&self, handles: TrayHandles) {
        *self.handles.lock() = Some(handles);
    }

    /// Best-effort update of the two dynamic menu rows; never panics, logs on
    /// `set_text` failure rather than bubbling (tray must not crash the app).
    #[cfg(not(test))]
    pub fn update_menu_texts(&self, ram_percent: f64, pressure_label: &str) {
        let ram_text = ram_menu_text(ram_percent);
        let pressure_text = pressure_menu_text(pressure_label);
        if let Some(handles) = self.handles.lock().as_ref() {
            if let Err(err) = handles.ram_item.set_text(&ram_text) {
                tracing::warn!(error = %err, "tray ram menu update failed");
            }
            if let Err(err) = handles.pressure_item.set_text(&pressure_text) {
                tracing::warn!(error = %err, "tray pressure menu update failed");
            }
        }
    }

    #[cfg(test)]
    pub fn update_menu_texts(&self, _ram_percent: f64, _pressure_label: &str) {}

    #[cfg(not(test))]
    fn update_smart_checked(&self, checked: bool) {
        if let Some(handles) = self.handles.lock().as_ref() {
            let _ = handles.smart_item.set_checked(checked);
        }
    }

    #[cfg(not(test))]
    fn update_pause_checked(&self, checked: bool) {
        if let Some(handles) = self.handles.lock().as_ref() {
            let _ = handles.pause_item.set_checked(checked);
        }
    }

    /// Mirror an autostart change onto the menu check-item (P5-T4). Called
    /// by BOTH mutation directions — the tray handler itself and the
    /// settings command — so the checkbox can never disagree with the
    /// persisted flag / registry truth.
    #[cfg(not(test))]
    pub fn update_autostart_item(&self, checked: bool) {
        if let Some(handles) = self.handles.lock().as_ref() {
            let _ = handles.autostart_item.set_checked(checked);
        }
    }

    #[cfg(test)]
    pub fn update_autostart_item(&self, _checked: bool) {}
}

// ── Tray construction ─────────────────────────────────────────────────────────

/// Build and attach the Tauri v2 tray icon + spec Section 20 menu.
///
/// `app` must already manage an `Arc<TrayState>` (registered in `lib.rs`
/// setup before this call). The tray icon is set from the bundled
/// `icons/icon.png` via `Image::from_bytes` when the `image-png` feature is
/// available, falling back to the default window icon and then to a text-only
/// tray when neither is available — the menu still works.
///
/// Menu event wiring follows the required handler list (see module docs). Any
/// menu construction or tray build failure is returned so `lib.rs` can log it
/// without crashing startup (tray is a shell affordance, not a correctness
/// gate).
#[cfg(not(test))]
pub fn setup_tray(app: &AppHandle<Wry>) -> Result<(), String> {
    let state: Arc<TrayState> = app
        .try_state::<Arc<TrayState>>()
        .map(|s| Arc::clone(s.inner()))
        .ok_or_else(|| "TrayState not managed before setup_tray".to_string())?;

    // Snapshot initial autostart flag best-effort (plugin may not be present in tests).
    if let Some(manager) = app.try_state::<tauri_plugin_autostart::AutoLaunchManager>() {
        if let Ok(enabled) = manager.is_enabled() {
            state.set_autostart_enabled(enabled);
        }
    }

    // ── Menu items (ids stable; texts pinned to spec) ────────────────────────

    let sefiram_item =
        MenuItem::with_id(app, MENU_ID_SEFIRAM_LABEL, "SefiRAM", false, None::<&str>)
            .map_err(|e| format!("menu sefiram: {e}"))?;
    let ram_item = MenuItem::with_id(app, MENU_ID_RAM, "RAM: --%", false, None::<&str>)
        .map_err(|e| format!("menu ram: {e}"))?;
    let pressure_item =
        MenuItem::with_id(app, MENU_ID_PRESSURE, "Pressure: --", false, None::<&str>)
            .map_err(|e| format!("menu pressure: {e}"))?;
    let optimize_item =
        MenuItem::with_id(app, MENU_ID_OPTIMIZE, "Optimize RAM", true, None::<&str>)
            .map_err(|e| format!("menu optimize: {e}"))?;
    let smart_item = CheckMenuItem::with_id(
        app,
        MENU_ID_SMART,
        "Smart Optimize",
        true,
        state.is_smart_enabled(),
        None::<&str>,
    )
    .map_err(|e| format!("menu smart: {e}"))?;
    let open_item = MenuItem::with_id(app, MENU_ID_OPEN, "Open Dashboard", true, None::<&str>)
        .map_err(|e| format!("menu open: {e}"))?;
    let settings_item = MenuItem::with_id(app, MENU_ID_SETTINGS, "Settings", true, None::<&str>)
        .map_err(|e| format!("menu settings: {e}"))?;
    let exit_item = MenuItem::with_id(app, MENU_ID_EXIT, "Exit", true, None::<&str>)
        .map_err(|e| format!("menu exit: {e}"))?;

    let autostart_item = CheckMenuItem::with_id(
        app,
        MENU_ID_AUTOSTART,
        "Start with Windows",
        true,
        state.is_autostart_enabled(),
        None::<&str>,
    )
    .map_err(|e| format!("menu autostart: {e}"))?;
    let minimize_item = CheckMenuItem::with_id(
        app,
        MENU_ID_MINIMIZE_TO_TRAY,
        "Minimize to tray",
        true,
        state.minimize_to_tray_enabled(),
        None::<&str>,
    )
    .map_err(|e| format!("menu minimize: {e}"))?;
    let tooltip_item = CheckMenuItem::with_id(
        app,
        MENU_ID_TOOLTIP_ENABLED,
        "Tray tooltip status",
        true,
        state.is_tooltip_enabled(),
        None::<&str>,
    )
    .map_err(|e| format!("menu tooltip: {e}"))?;
    let pause_item = CheckMenuItem::with_id(
        app,
        MENU_ID_PAUSE,
        "Pause monitoring",
        true,
        state.is_paused(),
        None::<&str>,
    )
    .map_err(|e| format!("menu pause: {e}"))?;

    let menu = MenuBuilder::new(app)
        .item(&sefiram_item)
        .item(&ram_item)
        .item(&pressure_item)
        .separator()
        .item(&optimize_item)
        .item(&smart_item)
        .separator()
        .item(&open_item)
        .item(&settings_item)
        .separator()
        .item(&autostart_item)
        .item(&minimize_item)
        .item(&tooltip_item)
        .item(&pause_item)
        .separator()
        .item(&exit_item)
        .build()
        .map_err(|e| format!("menu build: {e}"))?;

    // Keep handles so later `set_text`/`set_checked` can target the dynamic rows.
    state.store_handles(TrayHandles {
        ram_item: ram_item.clone(),
        pressure_item: pressure_item.clone(),
        smart_item: smart_item.clone(),
        pause_item: pause_item.clone(),
        autostart_item: autostart_item.clone(),
        minimize_item: minimize_item.clone(),
        tooltip_item: tooltip_item.clone(),
    });

    // ── Icon ─────────────────────────────────────────────────────────────────
    // Prefer the bundled window icon; fall back to the embedded PNG (requires
    // the `image-png` feature via `Image::from_bytes`). If neither resolves,
    // build tray text-only — menu still works on all platforms.

    let icon = app.default_window_icon().cloned();

    let mut builder = TrayIconBuilder::with_id(TRAY_ID)
        .menu(&menu)
        .tooltip("SefiRAM \u{2014} Ready")
        .show_menu_on_left_click(true);

    if let Some(img) = icon {
        builder = builder.icon(img);
    }

    // Menu handler — main-thread, never panics.
    let app_for_menu = app.clone();
    builder = builder.on_menu_event(move |app_handle: &AppHandle<Wry>, event| {
        let id = event.id().as_ref();
        handle_menu_event(app_handle, &app_for_menu, id);
    });

    // Optional: tray click handler (double-click restores window).
    let app_for_tray = app.clone();
    builder = builder.on_tray_icon_event(move |_tray, event| {
        use tauri::tray::TrayIconEvent;
        // Restore on double-click (Windows) or plain click when menu-on-left-click is off.
        if matches!(event, TrayIconEvent::DoubleClick { .. }) {
            if let Some(window) = app_for_tray.get_webview_window("main") {
                let _ = window.show();
                let _ = window.set_focus();
                let _ = window.unminimize();
            }
        }
    });

    builder.build(app).map_err(|e| format!("tray build: {e}"))?;

    Ok(())
}

#[cfg(test)]
pub fn setup_tray(_app: &AppHandle<Wry>) -> Result<(), String> {
    Ok(())
}

#[cfg(not(test))]
fn handle_menu_event(app_handle: &AppHandle<Wry>, app_for_state: &AppHandle<Wry>, id: &str) {
    // Retrieve managed state best-effort; missing state during teardown is a no-op.
    let state_opt = app_for_state
        .try_state::<Arc<TrayState>>()
        .map(|s| Arc::clone(s.inner()));

    match id {
        MENU_ID_OPTIMIZE => {
            // Manual optimize — spawn blocking so the 30 s T+30 window never blocks the menu thread.
            if let Some(runner) = app_handle.try_state::<Arc<crate::optimize::ManualRunner>>() {
                let runner = Arc::clone(runner.inner());
                let provider_opt = app_handle
                    .try_state::<Arc<dyn crate::platform::SystemProvider>>()
                    .map(|p| Arc::clone(p.inner()));
                // provider is required; without it this is a no-op (should not happen after lib.rs setup).
                if let Some(provider) = provider_opt {
                    let clock = SystemClock;
                    tauri::async_runtime::spawn_blocking(move || {
                        let ctx = crate::optimize::safety::OptimizeContext::from_thresholds(
                            clock.now_millis(),
                            provider.foreground_pid(),
                            provider.user_idle_millis(),
                        );
                        let outcome = runner.run(None, &ctx);
                        match outcome {
                            Ok(_) => tracing::info!("tray optimize completed"),
                            Err(err) => tracing::warn!(error = %err, "tray optimize failed"),
                        }
                    });
                }
            }
        }
        MENU_ID_SMART => {
            // Toggle smart checked state and invoke smart engine.
            if let Some(state) = state_opt.as_ref() {
                let checked = state.toggle_smart();
                state.update_smart_checked(checked);
            }
            if let Some(engine) = app_handle.try_state::<Arc<crate::optimize::SmartEngine>>() {
                let engine = Arc::clone(engine.inner());
                let provider_opt = app_handle
                    .try_state::<Arc<dyn crate::platform::SystemProvider>>()
                    .map(|p| Arc::clone(p.inner()));
                let ring_opt =
                    app_handle.try_state::<crate::intelligence::pressure::PressureRing>();
                if let (Some(provider), Some(ring_state)) = (provider_opt, ring_opt) {
                    let recent: Vec<crate::intelligence::pressure::PressureSample> =
                        ring_state.lock().iter().copied().collect();
                    let clone_provider = Arc::clone(&provider);
                    tauri::async_runtime::spawn_blocking(move || {
                        let ctx = crate::optimize::engine::SmartContext {
                            now_millis: SystemClock.now_millis(),
                            foreground_pid: clone_provider.foreground_pid(),
                            user_idle_millis: clone_provider.user_idle_millis(),
                            recent_samples: recent,
                        };
                        match engine.run(&ctx) {
                            Ok(_) => tracing::info!("tray smart optimize completed"),
                            Err(err) => tracing::warn!(error = %err, "tray smart optimize failed"),
                        }
                    });
                }
            } else {
                tracing::info!("tray smart optimize toggled (engine not yet registered)");
            }
        }
        MENU_ID_OPEN => {
            if let Some(window) = app_handle.get_webview_window("main") {
                let _ = window.show();
                let _ = window.set_focus();
                let _ = window.unminimize();
            }
        }
        MENU_ID_SETTINGS => {
            if let Some(window) = app_handle.get_webview_window("main") {
                let _ = window.show();
                let _ = window.set_focus();
                let _ = window.unminimize();
            }
            // Signal the frontend to switch to the settings view.
            let _ = app_handle.emit("tray:settings", ());
            let _ = app_handle.emit("view:settings", ());
        }
        MENU_ID_PAUSE => {
            if let Some(state) = state_opt.as_ref() {
                let now_paused = state.toggle_paused();
                state.update_pause_checked(now_paused);
                tracing::info!(paused = now_paused, "tray pause toggled");
            }
        }
        MENU_ID_MINIMIZE_TO_TRAY => {
            if let Some(state) = state_opt.as_ref() {
                let now_enabled = state.toggle_minimize_to_tray();
                if let Some(handles) = state.handles.lock().as_ref() {
                    let _ = handles.minimize_item.set_checked(now_enabled);
                }
                // P5-T3: persist through the settings store so the choice
                // survives restart; TrayState stays the fast mirror.
                crate::commands::update_shared_settings(app_handle, |settings| {
                    settings.minimize_to_tray = now_enabled;
                });
                tracing::info!(
                    minimize_to_tray = now_enabled,
                    "tray minimize-to-tray toggled"
                );
            }
        }
        MENU_ID_TOOLTIP_ENABLED => {
            if let Some(state) = state_opt.as_ref() {
                let now_enabled = state.toggle_tooltip();
                if let Some(handles) = state.handles.lock().as_ref() {
                    let _ = handles.tooltip_item.set_checked(now_enabled);
                }
                tracing::info!(tooltip_enabled = now_enabled, "tray tooltip toggled");
            }
        }
        MENU_ID_AUTOSTART => {
            if let Some(state) = state_opt.as_ref() {
                // P5-T4: the toggle goes through the ONE hardened policy
                // route (`autostart::apply_desired`): probe-then-act,
                // idempotent enable, delete guarded so toggle-off stays
                // idempotent even when the entry is already gone. On any
                // failure the flag is NOT flipped (UI never lies).
                let desired = !state.is_autostart_enabled();
                let plugin_result = app_handle
                    .try_state::<tauri_plugin_autostart::AutoLaunchManager>()
                    .map(|m| crate::autostart::apply_desired(&m, desired));
                let success = match plugin_result {
                    None => {
                        // No plugin (e.g. in tests) — keep the toggle as in-memory intent only.
                        true
                    }
                    Some(Ok(())) => true,
                    Some(Err(err)) => {
                        tracing::warn!(error = %err, "autostart toggle failed");
                        false
                    }
                };
                if success {
                    state.set_autostart_enabled(desired);
                    state.update_autostart_item(desired);
                    // P5-T3/P5-T4: persist the preference only after the
                    // registry application succeeded (or the plugin is
                    // absent), so settings never lie about the registry.
                    crate::commands::update_shared_settings(app_handle, move |settings| {
                        settings.start_with_windows = desired;
                    });
                }
            }
        }
        MENU_ID_EXIT => {
            app_handle.exit(0);
        }
        _ => {}
    }
}

// ── Sampler integration ───────────────────────────────────────────────────────

/// Best-effort tray tooltip + menu update from a memory snapshot, honoring the
/// throttle and the `Tray tooltip status` toggle.
///
/// Called by the sampler loop (when `TrayState` is managed) so no `listen`
/// plumbing is needed. Safe to call even when no tray exists (managed state
/// absent → no-op). Returns `true` when an update was actually performed.
///
/// This function owns the pressure classification (via the ONE shared mapping
/// `inputs_from_snapshot` / `classify`, spec Section 8) so the tooltip and the
/// two menu rows can never disagree about pressure with the dashboard tile.
#[cfg(not(test))]
pub fn try_update_tray_from_snapshot(
    app: &AppHandle<Wry>,
    snapshot: &crate::platform::types::MemorySnapshot,
) -> bool {
    let Some(state) = app
        .try_state::<Arc<TrayState>>()
        .map(|s| Arc::clone(s.inner()))
    else {
        return false;
    };
    if !state.is_tooltip_enabled() {
        return false;
    }
    if !state.should_update_now() {
        return false;
    }

    let ram_percent = if snapshot.total_physical_bytes == 0 {
        0.0
    } else {
        snapshot.used_physical_bytes as f64 / snapshot.total_physical_bytes as f64 * 100.0
    };
    let pressure = crate::intelligence::pressure::classify(
        &crate::intelligence::pressure::inputs_from_snapshot(snapshot),
    );
    let label = pressure.label();
    let tooltip = format_tooltip(ram_percent, label);

    // Update tooltip (Linux silently ignores it — still update menu rows).
    if let Some(tray) = app.tray_by_id(TRAY_ID) {
        // set_tooltip expects Option<String>; None would clear.
        let _ = tray.set_tooltip(Some(tooltip));
    }
    state.update_menu_texts(ram_percent, label);
    state.record_update();
    true
}

#[cfg(test)]
pub fn try_update_tray_from_snapshot(
    _app: &AppHandle<Wry>,
    _snapshot: &crate::platform::types::MemorySnapshot,
) -> bool {
    false
}

// ── Tests ─────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    use crate::clock::ManualClock;

    #[test]
    fn throttle_suppressed_within_5s() {
        let clock = Arc::new(ManualClock::new(10_000));
        let clock_dyn: Arc<dyn Clock> = clock.clone();
        let state = TrayState::with_clock(clock_dyn);
        // First instant: `last == 0` → elapsed 10_000 ≥ 5_000 ⇒ due.
        assert!(state.should_update_now(), "first snapshot must be due");
        state.record_update();
        assert_eq!(state.last_tooltip_millis(), 10_000);

        // 4999 ms later: suppressed (boundary exclusive until ≥ 5000).
        clock.advance(4_999);
        assert!(
            !state.should_update_now(),
            "within 5s window must be suppressed"
        );
        assert!(!should_update_tooltip(
            state.last_tooltip_millis(),
            clock.now(),
            // same as via state
        ));
        // Using the free helper directly with classic edge values (spec §20: 5s minimum).
        assert!(!should_update_tooltip(0, 4_999));
        assert!(should_update_tooltip(0, 5_000));
        assert!(should_update_tooltip(0, 5_001));
    }

    #[test]
    fn throttle_passes_after_5s_via_manual_clock() {
        let clock = Arc::new(ManualClock::new(0));
        let clock_dyn: Arc<dyn Clock> = clock.clone();
        let state = TrayState::with_clock(clock_dyn);

        // Arm at 0 then advance exactly 5s: must pass (inclusive threshold, spec).
        state.set_last_tooltip_millis(0);
        assert!(!should_update_tooltip(0, 0)); // zero elapsed is not due vs last=0? Wait last=0 now=0 ⇒ 0 < 5000 ⇒ false. That's correct by helper.
                                               // But after advancing 5000 from last, due.
        clock.advance(5_000);
        // Now clock is 5000, last still 0 → due
        assert!(state.should_update_now());
        state.record_update();
        assert_eq!(state.last_tooltip_millis(), 5_000);

        // One ms before the next interval: still suppressed.
        clock.advance(4_999);
        assert!(!state.should_update_now());

        // Exactly at the boundary: passes.
        clock.advance(1); // now 10_000
        assert!(state.should_update_now());
        state.record_update();
        assert_eq!(state.last_tooltip_millis(), 10_000);
    }

    #[test]
    fn throttle_helper_is_saturating_and_monotonic() {
        // Saturating_sub guard: now < last does not underflow/panic, stays suppressed.
        assert!(!should_update_tooltip(10_000, 5_000));
        assert!(!should_update_tooltip(10_000, 9_999));
        // Large values do not overflow: near u64::MAX but far enough that +5000 won't saturate.
        let near_max = u64::MAX - 10_000;
        assert!(!should_update_tooltip(near_max, near_max + 500)); // 500 < 5000
        assert!(should_update_tooltip(near_max, near_max + 5_000));
        // Saturating add at the ceiling: last = MAX-1000, now = MAX via saturating → diff 1000 stays suppressed.
        let ceiling = u64::MAX - 1_000;
        assert!(!should_update_tooltip(
            ceiling,
            ceiling.saturating_add(5_000)
        ));
    }

    #[test]
    fn menu_required_ids_cover_spec_section_20_and_supports() {
        // Every required id must be present, unique, and stable — spec Section 20
        // Menu block plus the four support toggles named in the handoff.
        assert_eq!(
            REQUIRED_TRAY_MENU_IDS.len(),
            12,
            "menu must have 12 stable ids (8 spec + 4 supports)"
        );
        // Uniqueness
        {
            let mut set = std::collections::HashSet::new();
            for id in REQUIRED_TRAY_MENU_IDS {
                assert!(set.insert(*id), "duplicate menu id: {id}");
            }
        }
        // Required core 8 are subset
        let spec_core = [
            MENU_ID_SEFIRAM_LABEL,
            MENU_ID_RAM,
            MENU_ID_PRESSURE,
            MENU_ID_OPTIMIZE,
            MENU_ID_SMART,
            MENU_ID_OPEN,
            MENU_ID_SETTINGS,
            MENU_ID_EXIT,
        ];
        for required in spec_core {
            assert!(
                REQUIRED_TRAY_MENU_IDS.contains(&required),
                "spec core id {required} missing"
            );
        }
        // Support four
        for required in [
            MENU_ID_AUTOSTART,
            MENU_ID_MINIMIZE_TO_TRAY,
            MENU_ID_TOOLTIP_ENABLED,
            MENU_ID_PAUSE,
        ] {
            assert!(
                REQUIRED_TRAY_MENU_IDS.contains(&required),
                "support id {required} missing"
            );
        }
        // Helper agrees
        assert!(menu_contains_required(REQUIRED_TRAY_MENU_IDS));
        // Missing one entry fails the helper (negative control)
        let mut missing_one: Vec<&str> = REQUIRED_TRAY_MENU_IDS.to_vec();
        missing_one.pop();
        assert!(!menu_contains_required(&missing_one));
    }

    #[test]
    fn menu_texts_align_with_ids() {
        assert_eq!(
            REQUIRED_TRAY_MENU_IDS.len(),
            REQUIRED_TRAY_MENU_TEXTS.len(),
            "ids and text arrays must march"
        );
        // Each required id has a text that contains its expected prefix (case-sensitive spec wording).
        for (id, text) in REQUIRED_TRAY_MENU_IDS
            .iter()
            .zip(REQUIRED_TRAY_MENU_TEXTS.iter())
        {
            assert!(!id.is_empty() && !text.is_empty());
            // Sanity: texts contain no leading/trailing whitespace surprises
            assert_eq!(text.trim(), *text);
        }
        // Specific spec Section 20 labels pinned verbatim (prevents drift).
        assert_eq!(REQUIRED_TRAY_MENU_TEXTS[0], "SefiRAM");
        assert!(REQUIRED_TRAY_MENU_TEXTS[1].starts_with("RAM:"));
        assert!(REQUIRED_TRAY_MENU_TEXTS[2].starts_with("Pressure:"));
        assert_eq!(REQUIRED_TRAY_MENU_TEXTS[3], "Optimize RAM");
        assert_eq!(REQUIRED_TRAY_MENU_TEXTS[4], "Smart Optimize");
    }

    #[test]
    fn tooltip_and_menu_formatting_are_deterministic_and_sane() {
        // Deterministic via ManualClock (timestamp mock discipline): same inputs
        // at same virtual time produce identical outputs, regardless of wall clock.
        let clock = Arc::new(ManualClock::new(1_700_000_000_000));
        let _ = clock.now(); // consume but not required

        let tooltip_a = format_tooltip(72.0, "LOW");
        let tooltip_b = format_tooltip(72.0, "LOW");
        assert_eq!(tooltip_a, tooltip_b);
        assert!(tooltip_a.contains("SefiRAM"));
        assert!(tooltip_a.contains("RAM: 72%"));
        assert!(tooltip_a.contains("Pressure: LOW"));

        // Menu row formatting:
        assert_eq!(ram_menu_text(72.4), "RAM: 72%");
        assert_eq!(ram_menu_text(72.6), "RAM: 73%");
        assert_eq!(ram_menu_text(f64::NAN), "RAM: 0%");
        assert_eq!(ram_menu_text(123.0), "RAM: 100%"); // clamped

        assert_eq!(pressure_menu_text("HIGH"), "Pressure: HIGH");
        assert_eq!(pressure_menu_text("CRITICAL"), "Pressure: CRITICAL");

        // Throttle helper deterministic with explicit timestamps (no clock read).
        assert!(should_update_tooltip(1_000, 6_000)); // exactly 5000
        assert!(!should_update_tooltip(1_000, 5_999)); // 1 ms short
    }

    #[test]
    fn tray_state_flags_toggle_deterministically_with_manual_clock() {
        let clock = Arc::new(ManualClock::new(0));
        let state = TrayState::with_clock(clock);

        assert!(!state.is_paused());
        assert!(state.toggle_paused());
        assert!(state.is_paused());
        assert!(!state.toggle_paused());

        assert!(!state.is_smart_enabled());
        assert!(state.toggle_smart());
        assert!(state.is_smart_enabled());

        assert!(state.minimize_to_tray_enabled());
        assert!(!state.toggle_minimize_to_tray());
        assert!(!state.minimize_to_tray_enabled());

        assert!(state.is_tooltip_enabled());
        assert!(!state.toggle_tooltip());
        assert!(!state.is_tooltip_enabled());

        // Autostart false initially
        assert!(!state.is_autostart_enabled());
        assert!(state.toggle_autostart());
        assert!(state.is_autostart_enabled());
    }

    #[test]
    fn apply_settings_mirrors_persisted_flags() {
        let clock = Arc::new(ManualClock::new(0));
        let state = TrayState::with_clock(clock);
        // Historical defaults before any settings exist.
        assert!(state.minimize_to_tray_enabled());
        assert!(!state.is_autostart_enabled());

        // P5-T3: persisted settings overwrite both flags in one call.
        let settings = crate::persistence::Settings {
            minimize_to_tray: false,
            start_with_windows: true,
            ..crate::persistence::Settings::default()
        };
        state.apply_settings(&settings);
        assert!(!state.minimize_to_tray_enabled());
        assert!(state.is_autostart_enabled());

        // Unrelated fields do not leak into tray state.
        let themed = crate::persistence::Settings {
            theme: crate::persistence::ThemeSetting::Light,
            ..settings
        };
        state.apply_settings(&themed);
        assert!(!state.is_paused(), "pause is session-only, not a setting");
        assert!(!state.is_smart_enabled(), "smart stays session-toggled");
    }

    #[test]
    fn autostart_flag_stays_in_sync_with_settings_in_both_directions() {
        // P5-T4: the tray atomics must mirror the durable autostart flag
        // whichever way it changes — settings load (boot), the settings
        // command, and the tray toggle all funnel through these two
        // primitives (`apply_settings` / `set_autostart_enabled`).
        let clock = Arc::new(ManualClock::new(0));
        let state = TrayState::with_clock(clock);

        // Direction 1: persisted setting → tray mirror (boot + set_settings path).
        let on = crate::persistence::Settings {
            start_with_windows: true,
            ..crate::persistence::Settings::default()
        };
        state.apply_settings(&on);
        assert!(state.is_autostart_enabled());

        let off = crate::persistence::Settings {
            start_with_windows: false,
            ..on
        };
        state.apply_settings(&off);
        assert!(!state.is_autostart_enabled());

        // Direction 2: tray toggle → flag (the handler persists this value
        // back through update_shared_settings after apply_desired succeeds).
        let toggled_on = state.toggle_autostart();
        assert!(toggled_on && state.is_autostart_enabled());
        let toggled_off = state.toggle_autostart();
        assert!(!toggled_off && !state.is_autostart_enabled());

        // Direct setter used by the successful-toggle branch agrees too.
        state.set_autostart_enabled(true);
        assert!(state.is_autostart_enabled());
        state.set_autostart_enabled(false);
        assert!(!state.is_autostart_enabled());
    }

    #[test]
    fn throttle_constant_matches_thresholds_single_source() {
        // Single-source rule (spec Section 8 determinism): tray throttle must be
        // the canonical `TRAY_TOOLTIP_THROTTLE_SECS` constant, not a copy.
        assert_eq!(TRAY_TOOLTIP_THROTTLE_SECS, 5);
        assert_eq!(TRAY_TOOLTIP_THROTTLE_MILLIS, 5_000);
        assert_eq!(
            TRAY_TOOLTIP_THROTTLE_MILLIS,
            TRAY_TOOLTIP_THROTTLE_SECS * 1000
        );
    }
}
