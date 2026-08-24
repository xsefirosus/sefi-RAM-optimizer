//! Versioned application settings (plan P5-T3, spec Section 23).
//!
//! [`Settings`] is the typed snapshot of every user preference the spec
//! lists — General (start with Windows, minimize to tray, theme),
//! Monitoring (poll intervals, history retention), Smart Optimization
//! (enable, minimum idle duration, minimum memory threshold, cooldown),
//! Notifications (enable/disable each type) and Advanced (simulation mode,
//! dev-only). **Exclusions deliberately live in their own store**
//! ([`crate::persistence::exclusions::ExclusionStore`], spec Section 19):
//! they are safety intent enforced inside the gate, not preferences.
//!
//! # Schema versioning + migration contract
//!
//! The on-disk file is a JSON object whose `schemaVersion` field pins the
//! layout ([`SCHEMA_VERSION`] = 1 today). Load rules, each pinned by a test:
//!
//! * **Missing file** → defaults (fresh install).
//! * **v0** (no `schemaVersion`, or `0`) → migrate v0→v1 = keep every known
//!   field present and *fill the rest with defaults* (the migration for this
//!   schema pair is pure fill-defaults; future migrations add explicit
//!   transform arms before it).
//! * **v1** → parse normally with per-field default fill.
//! * **UNKNOWN HIGHER version** (`schemaVersion > SCHEMA_VERSION`) → log a
//!   warning, return full defaults, **never crash**. The file itself is left
//!   untouched until the next legitimate save rewrites it at the current
//!   version, so a downgrade does not destroy newer data.
//! * **Unparsable garbage** → same graceful path: warn + defaults.
//!
//! This is a deliberate, documented divergence from the exclusion /
//! cooldown / revert-history sibling stores, which fail loudly on corrupt
//! files. Those stores carry *safety intent* — silently forgetting an
//! exclusion would over-optimize behind the user's back. Settings carry no
//! such intent; every value here degrades safely to its documented default,
//! so availability wins over durability and a broken preferences file must
//  never take down startup.
//!
//! # Store mechanism: plain-JSON sibling pattern (documented)
//!
//! The plan names `tauri-plugin-store`; this module uses the codebase's
//! established plain-JSON injected-`PathBuf` sibling pattern instead (four
//! in-tree precedents: exclusions, revert history, cooldowns,
//! dont-show-again). Rationale: plugin reads/writes require a live Tauri
//! [`AppHandle`](tauri::AppHandle), which would make load/migration/clamp
//! logic untestable headless, while the plugin's added capability (frontend
//! access to the same file) has no consumer here. Upgrade path: swap the
//! persistence internals behind [`SettingsStore`] without touching any
//! caller — the seam is the store type, not the file format.
//!
//! # Clamping at every boundary
//!
//! Numeric settings are clamped into thresholds-derived bounds and poll
//! intervals snapped onto their allowed tier sets by [`Settings::clamped`]
//! at load AND save, so a hand-edited or stale file can never push an engine
//! outside the ranges its tuning was validated against.

use std::path::PathBuf;

use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::intelligence::thresholds::{
    BYTES_PER_MB, CANDIDATE_MIN_IDLE_SECS, CANDIDATE_MIN_WORKING_SET_BYTES, COOLDOWN_GLOBAL_SECS,
    SETTINGS_HISTORY_RETENTION_MAX_SECS, SETTINGS_HISTORY_RETENTION_MIN_SECS,
    SETTINGS_SMART_COOLDOWN_MAX_SECS, SETTINGS_SMART_COOLDOWN_MIN_SECS,
    SETTINGS_SMART_MEMORY_THRESHOLD_MAX_MB, SETTINGS_SMART_MEMORY_THRESHOLD_MIN_MB,
    SETTINGS_SMART_MIN_IDLE_MAX_SECS, SETTINGS_SMART_MIN_IDLE_MIN_SECS,
};
use crate::monitor::sampler::{MEMORY_INTERVALS_MS, PROCESS_INTERVALS_MS};
use crate::notify::NotificationKind;

/// Current on-disk schema version. Bump on any breaking wire change and add
/// a migration arm to [`decide_load`].
pub const SCHEMA_VERSION: u32 = 1;

// ── Theme ────────────────────────────────────────────────────────────────────

/// Spec Section 23 theme choices. Wire names are lowercase
/// (`"system"` / `"dark"` / `"light"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum ThemeSetting {
    /// Follow the OS preference (default).
    #[default]
    System,
    /// Force dark.
    Dark,
    /// Force light.
    Light,
}

impl ThemeSetting {
    /// Lenient parse used by the FILE loader: case-insensitive, unknown
    /// strings degrade to [`ThemeSetting::System`] (a corrupt preference
    /// must not fail startup — see module docs).
    #[must_use]
    pub fn from_wire_lenient(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "dark" => Self::Dark,
            "light" => Self::Light,
            // "system", empty, or anything unrecognized → the safe default.
            _ => Self::System,
        }
    }
}

// ── Typed settings ───────────────────────────────────────────────────────────

/// One typed snapshot of every spec Section 23 preference.
///
/// Plain-data and `Eq` so it can double as the Tauri command payload
/// (camelCase via serde) exactly like the platform snapshot types do.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Settings {
    // ── General ──
    /// Start with Windows (registry application lands with plan P5-T4).
    pub start_with_windows: bool,
    /// Hide to tray on window close instead of quitting.
    pub minimize_to_tray: bool,
    /// UI theme.
    pub theme: ThemeSetting,

    // ── Monitoring ──
    /// Memory poll interval in millis; snapped onto [`MEMORY_INTERVALS_MS`].
    pub memory_poll_interval_ms: u64,
    /// Process poll interval in millis; snapped onto [`PROCESS_INTERVALS_MS`].
    pub process_poll_interval_ms: u64,
    /// History retention window in secs, clamped to the Tier-1..Tier-3 span.
    pub history_retention_secs: u64,

    // ── Smart Optimization ──
    /// Master enable for Smart Optimize.
    pub smart_enabled: bool,
    /// Minimum demonstrated idle (secs) required before smart trims.
    pub min_idle_duration_secs: u64,
    /// Minimum working-set threshold (MB) for smart candidates.
    pub min_memory_threshold_mb: u64,
    /// Optimization cooldown (secs).
    pub cooldown_secs: u64,

    // ── Notifications (enable/disable each spec Section 22 type) ──
    /// High-pressure toast enabled.
    pub notify_high_pressure: bool,
    /// Critical-pressure toast enabled.
    pub notify_critical_pressure: bool,
    /// Abnormal-growth toast enabled.
    pub notify_abnormal_growth: bool,
    /// Optimization-completed receipt enabled.
    pub notify_optimization_done: bool,

    // ── Advanced ──
    /// Simulation mode — dev builds only (sefi: ceiling — P5-T3 persists the
    /// preference; provider selection consumes it when run modes land, P5-T6).
    pub simulation_mode: bool,
}

impl Default for Settings {
    fn default() -> Self {
        // Monitoring defaults ARE the sampler's spec Section 5 tier defaults —
        // read from the one SamplerConfig source so they cannot drift.
        let sampler = crate::monitor::sampler::SamplerConfig::default();
        Self {
            // General — minimize-to-tray ON matches TrayState's historical
            // default and spec Section 20's tray-centric UX.
            start_with_windows: false,
            minimize_to_tray: true,
            theme: ThemeSetting::System,
            // Monitoring — sampler tiers + Tier-3 retention window.
            memory_poll_interval_ms: sampler.memory_interval.as_millis() as u64,
            process_poll_interval_ms: sampler.process_interval.as_millis() as u64,
            history_retention_secs: SETTINGS_HISTORY_RETENTION_MAX_SECS,
            // Smart Optimization — engine defaults straight from thresholds.
            smart_enabled: false,
            min_idle_duration_secs: CANDIDATE_MIN_IDLE_SECS,
            min_memory_threshold_mb: CANDIDATE_MIN_WORKING_SET_BYTES / BYTES_PER_MB,
            cooldown_secs: COOLDOWN_GLOBAL_SECS,
            // Notifications — all types enabled until the user disables one.
            notify_high_pressure: true,
            notify_critical_pressure: true,
            notify_abnormal_growth: true,
            notify_optimization_done: true,
            // Advanced — simulation off everywhere except explicit dev opt-in.
            simulation_mode: false,
        }
    }
}

impl Settings {
    /// Clamp every numeric into its thresholds-derived bound / allowed tier
    /// set. Pure; called at EVERY load and save (module docs explain why).
    ///
    /// Interval snapping picks the nearest allowed tier; exact ties resolve
    /// to the LOWER tier deterministically.
    #[must_use]
    pub fn clamped(mut self) -> Self {
        self.memory_poll_interval_ms =
            snap_to_nearest(self.memory_poll_interval_ms, &MEMORY_INTERVALS_MS);
        self.process_poll_interval_ms =
            snap_to_nearest(self.process_poll_interval_ms, &PROCESS_INTERVALS_MS);
        self.history_retention_secs = clamp_range(
            self.history_retention_secs,
            SETTINGS_HISTORY_RETENTION_MIN_SECS,
            SETTINGS_HISTORY_RETENTION_MAX_SECS,
        );
        self.min_idle_duration_secs = clamp_range(
            self.min_idle_duration_secs,
            SETTINGS_SMART_MIN_IDLE_MIN_SECS,
            SETTINGS_SMART_MIN_IDLE_MAX_SECS,
        );
        self.min_memory_threshold_mb = clamp_range(
            self.min_memory_threshold_mb,
            SETTINGS_SMART_MEMORY_THRESHOLD_MIN_MB,
            SETTINGS_SMART_MEMORY_THRESHOLD_MAX_MB,
        );
        self.cooldown_secs = clamp_range(
            self.cooldown_secs,
            SETTINGS_SMART_COOLDOWN_MIN_SECS,
            SETTINGS_SMART_COOLDOWN_MAX_SECS,
        );
        self
    }

    /// Whether a notification of `kind` may be shown (per-type enable from
    /// spec Section 23's Notifications group).
    #[must_use]
    pub fn notification_enabled(&self, kind: NotificationKind) -> bool {
        match kind {
            NotificationKind::HighPressure => self.notify_high_pressure,
            NotificationKind::CriticalPressure => self.notify_critical_pressure,
            NotificationKind::AbnormalGrowth => self.notify_abnormal_growth,
            NotificationKind::OptimizationDone => self.notify_optimization_done,
        }
    }

    /// Fill defaults per missing/unknown field from the lenient wire shape
    /// (the v0→v1 migration IS this fill-defaults pass), then clamp.
    fn from_lenient(wire: LenientWire) -> Self {
        let mut out = Self {
            theme: wire
                .theme
                .as_deref()
                .map(ThemeSetting::from_wire_lenient)
                .unwrap_or_default(),
            ..Self::default()
        };
        if let Some(v) = wire.start_with_windows {
            out.start_with_windows = v;
        }
        if let Some(v) = wire.minimize_to_tray {
            out.minimize_to_tray = v;
        }
        if let Some(v) = wire.memory_poll_interval_ms {
            out.memory_poll_interval_ms = v;
        }
        if let Some(v) = wire.process_poll_interval_ms {
            out.process_poll_interval_ms = v;
        }
        if let Some(v) = wire.history_retention_secs {
            out.history_retention_secs = v;
        }
        if let Some(v) = wire.smart_enabled {
            out.smart_enabled = v;
        }
        if let Some(v) = wire.min_idle_duration_secs {
            out.min_idle_duration_secs = v;
        }
        if let Some(v) = wire.min_memory_threshold_mb {
            out.min_memory_threshold_mb = v;
        }
        if let Some(v) = wire.cooldown_secs {
            out.cooldown_secs = v;
        }
        if let Some(v) = wire.notify_high_pressure {
            out.notify_high_pressure = v;
        }
        if let Some(v) = wire.notify_critical_pressure {
            out.notify_critical_pressure = v;
        }
        if let Some(v) = wire.notify_abnormal_growth {
            out.notify_abnormal_growth = v;
        }
        if let Some(v) = wire.notify_optimization_done {
            out.notify_optimization_done = v;
        }
        if let Some(v) = wire.simulation_mode {
            out.simulation_mode = v;
        }
        out.clamped()
    }
}

// ── Lenient load shape ───────────────────────────────────────────────────────

/// File-shaped wire used ONLY on load. Every payload field is `Option` so a
/// partial legacy file fills defaults per field instead of failing, and
/// `schema_version` stays separable so an unknown HIGHER version can short-
/// circuit before any other field is trusted. An unknown theme string cannot
/// fail this struct (it parses as `String`) — degradation happens in
/// [`ThemeSetting::from_wire_lenient`].
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LenientWire {
    schema_version: Option<u32>,
    start_with_windows: Option<bool>,
    minimize_to_tray: Option<bool>,
    theme: Option<String>,
    memory_poll_interval_ms: Option<u64>,
    process_poll_interval_ms: Option<u64>,
    history_retention_secs: Option<u64>,
    smart_enabled: Option<bool>,
    min_idle_duration_secs: Option<u64>,
    min_memory_threshold_mb: Option<u64>,
    cooldown_secs: Option<u64>,
    notify_high_pressure: Option<bool>,
    notify_critical_pressure: Option<bool>,
    notify_abnormal_growth: Option<bool>,
    notify_optimization_done: Option<bool>,
    simulation_mode: Option<bool>,
}

/// What loading one parsed wire should do (pure; unit-tested without disk).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum LoadDecision {
    /// Accept (migrating v0→v1 where needed): the filled, clamped settings.
    Loaded(Settings),
    /// The file was written by a NEWER SefiRAM: ignore every field (their
    /// meaning is unknown), fall back to defaults.
    UnknownFutureVersion,
}

/// Decide how to treat one loaded wire (see module docs for the contract).
#[must_use]
pub(crate) fn decide_load(wire: LenientWire) -> LoadDecision {
    match wire.schema_version {
        Some(version) if version > SCHEMA_VERSION => LoadDecision::UnknownFutureVersion,
        // None (= v0, pre-versioning), Some(0), and Some(current) all land
        // on the same per-field-defaults fill; future versions insert their
        // transform arms above this arm.
        _ => LoadDecision::Loaded(Settings::from_lenient(wire)),
    }
}

/// Serialize-with-version wrapper written to disk. Flatten keeps one single
/// definition site for the field names ([`Settings`]).
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct OnDisk<'a> {
    schema_version: u32,
    #[serde(flatten)]
    settings: &'a Settings,
}

// ── Errors ───────────────────────────────────────────────────────────────────

/// Persistence failure taxonomy. There is intentionally NO `Corrupt`
/// variant: unreadable files degrade to defaults (module docs explain why
/// settings diverge from the exclusion-store precedent).
#[derive(Debug, Error)]
pub enum SettingsStoreError {
    /// Filesystem I/O failed while reading or writing the store.
    #[error("settings store io failed: {0}")]
    Io(#[from] std::io::Error),
    /// Serialization of the store contents failed.
    #[error("settings store serialization failed: {0}")]
    Serialize(#[from] serde_json::Error),
}

// ── Shared managed handle ────────────────────────────────────────────────────

/// Managed in-memory authority shared by sampler, commands, and tray.
///
/// The RwLock (not the file) is the read-side truth during a session; every
/// mutation flows through persist-then-swap so memory only ever reflects
/// durably committed values. `parking_lot` RwLock: no poisoning, and the
/// critical sections are plain-field copies (no I/O under the lock).
pub type SharedSettings = std::sync::Arc<RwLock<Settings>>;

// ── The store ────────────────────────────────────────────────────────────────

/// Durable settings store: injected `PathBuf`, write-through on save,
/// graceful load semantics per the module docs.
#[derive(Debug)]
pub struct SettingsStore {
    path: PathBuf,
}

impl SettingsStore {
    /// Open (or lazily create) the settings file at `path`.
    ///
    /// The store is deliberately stateless: [`SharedSettings`] is the live
    /// in-memory authority (initialized by the caller via [`Self::load`]),
    /// and every mutation persists through this store before swapping the
    /// shared value, so memory only ever mirrors durably committed state.
    ///
    /// Only real I/O errors surface here (e.g. permission denied on an
    /// existing file) so startup fails loud on an unusable data dir exactly
    /// like the sibling stores. File *contents* never fail the open — all
    /// graceful-degradation decisions live in [`Self::load`] (and therefore
    /// still fire their warnings during startup wiring).
    ///
    /// # Errors
    /// [`SettingsStoreError::Io`] when the path exists but is unreadable.
    pub fn open(path: PathBuf) -> Result<Self, SettingsStoreError> {
        match std::fs::metadata(&path) {
            Ok(_) => Ok(Self { path }),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(Self { path }),
            Err(err) => Err(err.into()),
        }
    }

    /// Read the durable snapshot, applying the module's version/migration
    /// contract: missing → defaults, v0 → fill defaults, unknown higher →
    /// warn + defaults without crashing, unparsable → warn + defaults.
    ///
    /// # Errors
    /// [`SettingsStoreError::Io`] when an existing file cannot be read.
    pub fn load(&self) -> Result<Settings, SettingsStoreError> {
        let text = match std::fs::read_to_string(&self.path) {
            Ok(text) => text,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Settings::default())
            }
            Err(err) => return Err(err.into()),
        };
        let wire: LenientWire = match serde_json::from_str(&text) {
            Ok(wire) => wire,
            Err(err) => {
                tracing::warn!(
                    error = %err,
                    path = %self.path.display(),
                    "settings file unparsable; falling back to defaults"
                );
                LenientWire::default()
            }
        };
        Ok(match decide_load(wire) {
            LoadDecision::Loaded(settings) => settings,
            LoadDecision::UnknownFutureVersion => {
                tracing::warn!(
                    path = %self.path.display(),
                    current = SCHEMA_VERSION,
                    "settings file written by a newer schema version; \
                     using defaults (file preserved)"
                );
                Settings::default()
            }
        })
    }

    /// Durably write `settings` at the current schema version (pretty JSON,
    /// whole-file rewrite — house pattern; write-through before returning).
    ///
    /// # Errors
    /// [`SettingsStoreError`] when serialization or the write fails —
    /// callers must not swap their in-memory state unless this returns `Ok`.
    pub fn persist(&self, settings: &Settings) -> Result<(), SettingsStoreError> {
        let text = serde_json::to_string_pretty(&OnDisk {
            schema_version: SCHEMA_VERSION,
            settings,
        })?;
        std::fs::write(&self.path, text)?;
        Ok(())
    }
}

// ── Pure helpers ─────────────────────────────────────────────────────────────

/// Nearest allowed tier; ties snap DOWN (deterministic, documented).
fn snap_to_nearest(ms: u64, allowed: &[u64]) -> u64 {
    let mut best = allowed[0];
    let mut best_diff = ms.abs_diff(best);
    for &candidate in &allowed[1..] {
        let diff = ms.abs_diff(candidate);
        // Strictly-less keeps the FIRST of equal-diff candidates = lower tier.
        if diff < best_diff {
            best = candidate;
            best_diff = diff;
        }
    }
    best
}

/// Inclusive-range clamp.
fn clamp_range(value: u64, min: u64, max: u64) -> u64 {
    value.clamp(min, max)
}

// ── Tests ────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    /// Unique temp-file path per call (pid + subsec-nanos house pattern).
    fn temp_json(tag: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "sefiram_p5t3_{tag}_{}_{}.json",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.subsec_nanos())
                .unwrap_or(0)
        ))
    }

    // ── Persist → restart → reload roundtrip (mandated test) ────────────────

    #[test]
    fn persist_restart_reload_roundtrip_survives_every_field() {
        let path = temp_json("roundtrip");
        let store = SettingsStore::open(path.clone()).expect("fresh open");

        let custom = Settings {
            start_with_windows: false,
            minimize_to_tray: false,
            theme: ThemeSetting::Dark,
            memory_poll_interval_ms: 500,
            process_poll_interval_ms: 10_000,
            history_retention_secs: 3_600,
            smart_enabled: true,
            min_idle_duration_secs: 120,
            min_memory_threshold_mb: 256,
            cooldown_secs: 1_800,
            notify_high_pressure: false,
            notify_critical_pressure: true,
            notify_abnormal_growth: false,
            notify_optimization_done: false,
            simulation_mode: true,
        };
        store.persist(&custom).expect("persist");

        // "Restart": drop the store, reopen from disk alone.
        drop(store);
        let reopened = SettingsStore::open(path.clone()).expect("reopen");
        let loaded = reopened.load().expect("reload");
        assert_eq!(loaded, custom, "every field survives restart");

        let _unused = std::fs::remove_file(&path);
    }

    // ── Missing file ────────────────────────────────────────────────────────

    #[test]
    fn missing_file_loads_defaults_and_first_save_stamps_current_schema() {
        let path = temp_json("missing");
        assert!(!path.exists(), "fixture must not pre-exist");

        let store = SettingsStore::open(path.clone()).expect("open missing");
        assert_eq!(store.load().expect("load"), Settings::default());

        store.persist(&Settings::default()).expect("first save");
        let raw = std::fs::read_to_string(&path).expect("raw read");
        assert!(
            raw.contains("\"schemaVersion\": 1"),
            "current schema stamped on save: {raw}"
        );

        let _unused = std::fs::remove_file(&path);
    }

    // ── Unknown higher version: warn + defaults WITHOUT crashing ────────────

    #[test]
    fn unknown_future_version_falls_back_to_defaults_without_crashing() {
        let path = temp_json("future");
        std::fs::write(
            &path,
            r#"{
  "schemaVersion": 99,
  "theme": "holographic",
  "memoryPollIntervalMs": 42,
  "startWithWindows": true
}"#,
        )
        .expect("seed future file");

        // Must NOT panic; returns full defaults ignoring every unknown field.
        let store = SettingsStore::open(path.clone()).expect("open future (no crash)");
        assert_eq!(store.load().expect("load"), Settings::default());

        // The future file is preserved on LOAD (no destructive rewrite)…
        let raw = std::fs::read_to_string(&path).expect("raw still there");
        assert!(raw.contains("99"), "load must not rewrite the file: {raw}");

        // …but the next legitimate save upgrades it to the current schema.
        store.persist(&Settings::default()).expect("save");
        let raw = std::fs::read_to_string(&path).expect("raw after save");
        assert!(raw.contains("\"schemaVersion\": 1"), "{raw}");
        assert!(!raw.contains("99"), "upgraded cleanly: {raw}");

        let _unused = std::fs::remove_file(&path);
    }

    // ── Unparsable garbage: same graceful path ──────────────────────────────

    #[test]
    fn garbage_file_degrades_to_defaults_without_crashing() {
        for (label, body) in [
            ("not json", "{{{oops".to_string()),
            ("wrong shape", "[1,2,3]".to_string()),
            (
                "wrong types",
                r#"{"memoryPollIntervalMs":"fast"}"#.to_string(),
            ),
        ] {
            let path = temp_json("garbage");
            std::fs::write(&path, body).expect("seed");
            let store = SettingsStore::open(path.clone())
                .unwrap_or_else(|e| panic!("{label} must not fail hard: {e:?}"));
            assert_eq!(
                store.load().expect("load"),
                Settings::default(),
                "{label} must degrade to defaults"
            );
            let _unused = std::fs::remove_file(&path);
        }
    }

    // ── v0 → v1 migration: fill defaults, preserve known fields ────────────

    #[test]
    fn v0_migration_fills_defaults_and_preserves_known_fields() {
        let path = temp_json("v0");
        // Pre-versioning file: NO schemaVersion, partial fields.
        std::fs::write(
            &path,
            r#"{
  "memoryPollIntervalMs": 500,
  "smartEnabled": true,
  "theme": "dark"
}"#,
        )
        .expect("seed v0 file");

        let store = SettingsStore::open(path.clone()).expect("open v0");
        let migrated = store.load().expect("load migrated");
        let expected_default = Settings::default();

        // Known fields preserved…
        assert_eq!(migrated.memory_poll_interval_ms, 500);
        assert!(migrated.smart_enabled);
        assert_eq!(migrated.theme, ThemeSetting::Dark);
        // …everything else filled with defaults (spot-check both domains).
        assert_eq!(
            migrated.process_poll_interval_ms,
            expected_default.process_poll_interval_ms
        );
        assert_eq!(migrated.minimize_to_tray, expected_default.minimize_to_tray);
        assert_eq!(migrated.cooldown_secs, expected_default.cooldown_secs);
        assert!(migrated.notify_high_pressure);

        // Persisting the migration stamps the current schema version.
        store.persist(&migrated).expect("persist migrated");
        let raw = std::fs::read_to_string(&path).expect("raw");
        assert!(raw.contains("\"schemaVersion\": 1"), "{raw}");
        assert!(raw.contains("\"smartEnabled\": true"), "{raw}");

        let _unused = std::fs::remove_file(&path);
    }

    // ── decide_load purity (version routing without disk) ───────────────────

    #[test]
    fn decide_load_routes_versions_exactly_per_contract() {
        // No version at all = v0 → migrate.
        let wire: LenientWire = serde_json::from_str("{}").expect("empty wire");
        assert!(matches!(decide_load(wire), LoadDecision::Loaded(_)));

        // Explicit 0 = v0 → migrate; 1 = current → load.
        for ok_version in [0u32, SCHEMA_VERSION] {
            let wire: LenientWire =
                serde_json::from_str(&format!(r#"{{"schemaVersion": {ok_version}}}"#))
                    .expect("wire");
            assert!(
                matches!(decide_load(wire), LoadDecision::Loaded(_)),
                "v{ok_version} must route to Loaded"
            );
        }

        // Anything higher → fallback, never crash.
        for future in [2u32, 7, 99, u32::MAX] {
            let wire: LenientWire =
                serde_json::from_str(&format!(r#"{{"schemaVersion": {future}}}"#)).expect("wire");
            assert_eq!(
                decide_load(wire),
                LoadDecision::UnknownFutureVersion,
                "v{future} must route to UnknownFutureVersion"
            );
        }
    }

    // ── Clamping into thresholds ranges (mandated test) ─────────────────────

    #[test]
    fn invalid_values_clamp_to_threshold_ranges_and_tier_sets() {
        let wild = Settings {
            memory_poll_interval_ms: 700,     // between 500 and 1000 → snaps 500
            process_poll_interval_ms: 9_000,  // between 5000 and 10000 → snaps 10000
            history_retention_secs: 10,       // below min 300
            min_idle_duration_secs: u64::MAX, // above max 600
            min_memory_threshold_mb: 0,       // below min 1
            cooldown_secs: 999_999,           // above max 3600
            ..Settings::default()
        }
        .clamped();

        assert_eq!(wild.memory_poll_interval_ms, 500, "snap to nearest tier");
        assert_eq!(
            wild.process_poll_interval_ms, 10_000,
            "snap up to nearest tier"
        );
        assert_eq!(
            wild.history_retention_secs,
            SETTINGS_HISTORY_RETENTION_MIN_SECS
        );
        assert_eq!(
            wild.min_idle_duration_secs,
            SETTINGS_SMART_MIN_IDLE_MAX_SECS
        );
        assert_eq!(
            wild.min_memory_threshold_mb,
            SETTINGS_SMART_MEMORY_THRESHOLD_MIN_MB
        );
        assert_eq!(wild.cooldown_secs, SETTINGS_SMART_COOLDOWN_MAX_SECS);

        // From below AND above, plus in-range passthrough.
        let low = Settings {
            history_retention_secs: SETTINGS_HISTORY_RETENTION_MIN_SECS,
            min_idle_duration_secs: SETTINGS_SMART_MIN_IDLE_MIN_SECS,
            cooldown_secs: SETTINGS_SMART_COOLDOWN_MIN_SECS,
            min_memory_threshold_mb: SETTINGS_SMART_MEMORY_THRESHOLD_MAX_MB,
            ..Settings::default()
        }
        .clamped();
        assert_eq!(
            low.history_retention_secs,
            SETTINGS_HISTORY_RETENTION_MIN_SECS
        );
        assert_eq!(low.min_idle_duration_secs, SETTINGS_SMART_MIN_IDLE_MIN_SECS);
        assert_eq!(low.cooldown_secs, SETTINGS_SMART_COOLDOWN_MIN_SECS);
        assert_eq!(
            low.min_memory_threshold_mb,
            SETTINGS_SMART_MEMORY_THRESHOLD_MAX_MB
        );

        let passthrough = Settings {
            memory_poll_interval_ms: 2_000,
            process_poll_interval_ms: 3_000,
            history_retention_secs: 21_600,
            min_idle_duration_secs: 30,
            min_memory_threshold_mb: 50,
            cooldown_secs: 600,
            ..Settings::default()
        }
        .clamped();
        assert_eq!(passthrough.memory_poll_interval_ms, 2_000);
        assert_eq!(passthrough.process_poll_interval_ms, 3_000);
        assert_eq!(passthrough.history_retention_secs, 21_600);
        assert_eq!(passthrough.cooldown_secs, 600);
    }

    #[test]
    fn interval_snap_ties_resolve_to_lower_tier_deterministically() {
        // 750 sits exactly between 500 and 1000 → lower tier wins.
        assert_eq!(snap_to_nearest(750, &MEMORY_INTERVALS_MS), 500);
        // And the same rule holds at the process tiers (4000 between 3000/5000).
        assert_eq!(snap_to_nearest(4_000, &PROCESS_INTERVALS_MS), 3_000);
    }

    // ── Write-through ───────────────────────────────────────────────────────

    #[test]
    fn persist_is_write_through_before_return() {
        let path = temp_json("writethrough");
        let store = SettingsStore::open(path.clone()).expect("open");
        let next = Settings {
            theme: ThemeSetting::Light,
            ..Settings::default()
        };
        store.persist(&next).expect("persist");

        let raw = std::fs::read_to_string(&path).expect("durable already");
        assert!(
            raw.contains("\"light\""),
            "write-through before return: {raw}"
        );
        let _unused = std::fs::remove_file(&path);
    }

    // ── Wire shape: camelCase + version stamp ───────────────────────────────

    #[test]
    fn on_disk_shape_is_camel_case_with_schema_version() {
        let settings = Settings::default();
        let json = serde_json::to_string(&OnDisk {
            schema_version: SCHEMA_VERSION,
            settings: &settings,
        })
        .expect("serialize");
        for key in [
            "\"schemaVersion\":",
            "\"startWithWindows\":",
            "\"minimizeToTray\":",
            "\"memoryPollIntervalMs\":",
            "\"processPollIntervalMs\":",
            "\"historyRetentionSecs\":",
            "\"smartEnabled\":",
            "\"minIdleDurationSecs\":",
            "\"minMemoryThresholdMb\":",
            "\"cooldownSecs\":",
            "\"notifyHighPressure\":",
            "\"notifyAbnormalGrowth\":",
            "\"simulationMode\":",
        ] {
            assert!(json.contains(key), "missing {key} in {json}");
        }
        // Theme serializes as a lowercase string tag.
        assert!(json.contains("\"theme\":\"system\""), "{json}");
    }

    #[test]
    fn command_payload_deserializes_camel_case_with_missing_field_defaults() {
        // Frontend sends camelCase JSON; absent fields take defaults instead
        // of failing (serde container-level `default`).
        let wire = r#"{"theme":"dark","smartEnabled":true}"#;
        let parsed: Settings = serde_json::from_str(wire).expect("parse partial payload");
        assert_eq!(parsed.theme, ThemeSetting::Dark);
        assert!(parsed.smart_enabled);
        assert_eq!(
            parsed,
            Settings {
                theme: ThemeSetting::Dark,
                smart_enabled: true,
                ..Settings::default()
            }
        );
    }

    // ── Theme leniency + per-type notification mapping ──────────────────────

    #[test]
    fn theme_parses_case_insensitively_and_degrades_unknown_to_system() {
        assert_eq!(ThemeSetting::from_wire_lenient("dark"), ThemeSetting::Dark);
        assert_eq!(ThemeSetting::from_wire_lenient("DARK"), ThemeSetting::Dark);
        assert_eq!(
            ThemeSetting::from_wire_lenient(" Light "),
            ThemeSetting::Light
        );
        assert_eq!(
            ThemeSetting::from_wire_lenient("system"),
            ThemeSetting::System
        );
        assert_eq!(
            ThemeSetting::from_wire_lenient("neon"),
            ThemeSetting::System
        );
        assert_eq!(ThemeSetting::from_wire_lenient(""), ThemeSetting::System);
    }

    #[test]
    fn notification_enabled_maps_every_kind() {
        let settings = Settings {
            notify_high_pressure: false,
            notify_optimization_done: false,
            ..Settings::default()
        };
        for kind in [
            NotificationKind::CriticalPressure,
            NotificationKind::AbnormalGrowth,
        ] {
            assert!(settings.notification_enabled(kind), "{kind:?} default-on");
        }
        assert!(!settings.notification_enabled(NotificationKind::HighPressure));
        assert!(!settings.notification_enabled(NotificationKind::OptimizationDone));
        // Defaults themselves: every type enabled.
        let fresh = Settings::default();
        for kind in [
            NotificationKind::HighPressure,
            NotificationKind::CriticalPressure,
            NotificationKind::AbnormalGrowth,
            NotificationKind::OptimizationDone,
        ] {
            assert!(fresh.notification_enabled(kind), "{kind:?} default-on");
        }
    }

    // ── Defaults sanity ─────────────────────────────────────────────────────

    #[test]
    fn defaults_match_threshold_single_sources() {
        let d = Settings::default();
        // Monitoring defaults ARE the sampler's spec Section 5 tiers.
        assert_eq!(d.memory_poll_interval_ms, 1000);
        assert_eq!(d.process_poll_interval_ms, 3000);
        assert_eq!(
            d.history_retention_secs,
            SETTINGS_HISTORY_RETENTION_MAX_SECS
        );
        // Smart defaults ARE the engine constants.
        assert_eq!(d.min_idle_duration_secs, CANDIDATE_MIN_IDLE_SECS);
        assert_eq!(
            d.min_memory_threshold_mb,
            CANDIDATE_MIN_WORKING_SET_BYTES / BYTES_PER_MB
        );
        assert_eq!(d.cooldown_secs, COOLDOWN_GLOBAL_SECS);
        // Defaults themselves survive clamping unchanged (idempotent).
        assert_eq!(d.clone().clamped(), d);
    }
}
