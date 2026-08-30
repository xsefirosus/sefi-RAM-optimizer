//! Desktop notifications with per-type cooldowns and suppressions
//! (plan P5-T2, spec Section 22).
//!
//! [`NotificationManager`] owns the entire notification decision pipeline so
//! no call site can forget a cooldown: callers ask "notify?" through
//! [`NotificationManager::notify`] and the manager answers honestly —
//!
//! * **dont-show-again** (per type, forever, persisted) beats everything;
//! * **ignore** suppresses one type for [`NOTIFY_COOLDOWN_IGNORE_SECS`]
//!   (1 hour, spec Section 22) regardless of process;
//! * **cooldowns** pace repeats per `(kind, process)` with half-open
//!   `[sent, sent + cooldown)` windows — High 15 min, Critical 5 min,
//!   Abnormal Growth 60 min *per process*, Optimization Done none
//!   (user-initiated receipts are never throttled).
//!
//! Cooldown values come verbatim from `intelligence/thresholds.rs` (the
//! single-source rule, spec Section 8) — this module defines no tunable of
//! its own. Time is injected ([`Clock`]); tests drive a
//! [`ManualClock`](crate::clock::ManualClock) so no test ever sleeps.
//!
//! # Delivery seam
//!
//! Decision and delivery are separated. [`NotificationSink`] is the tiny
//! "show a title/body" port; production wires
//! [`TauriNotificationSink`], which renders through
//! `tauri-plugin-notification` (`NotificationExt`). Unit tests inject a
//! recording sink, so the full check → render → record path runs without a
//! Tauri runtime.
//!
//! # Text per spec Section 22 example
//!
//! Pressure bodies mirror the spec block: a first line stating how long the
//! pressure has lasted, then `RAM:` / `Available:` figures, then the two
//! action lines. Windows toast action buttons are not exposed by
//! `tauri-plugin-notification`, so `[Optimize Now]` / `[Ignore]` ship as
//! body lines and the dashboard/settings UI calls
//! [`NotificationManager::set_ignore`] when the user chooses Ignore
//! (`sefi:` ceiling — upgrade path is an interactive-notification plugin).
//! Growth wording follows spec Section 15: "**potential** abnormal growth",
//! never a confirmed leak.
//!
//! # Persistence contract
//!
//! Only the durable user intent — dont-show-again per type — is persisted
//! (`notifications.json`, injected `PathBuf`, write-through on mutation,
//! missing file starts empty, unparsable/wrong-shape/unknown-type files fail
//! **loudly**, mirroring the exclusion/cooldown store precedents). Cooldown
//! and ignore windows are session-scoped pacing state: a restart resetting a
//! 15-minute nudge costs one extra notification and loses no user intent
//! (`sefi:` ceiling — upgrade path persists the same map beside
//! dontShowAgain if telemetry disagrees).

use std::collections::{BTreeSet, HashMap};
use std::path::PathBuf;
use std::sync::Arc;

use parking_lot::Mutex as ParkingMutex;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::clock::Clock;
use crate::intelligence::pressure::PressureLevel;
use crate::intelligence::thresholds::{
    BYTES_PER_GB, BYTES_PER_MB, NOTIFY_COOLDOWN_ABNORMAL_GROWTH_PER_PROCESS_SECS,
    NOTIFY_COOLDOWN_CRITICAL_PRESSURE_SECS, NOTIFY_COOLDOWN_HIGH_PRESSURE_SECS,
    NOTIFY_COOLDOWN_IGNORE_SECS, NOTIFY_COOLDOWN_OPTIMIZATION_DONE_SECS,
};
use crate::platform::types::MemorySnapshot;

/// Millis per second — private unit-conversion helper only (cooldown.rs /
/// analyzer.rs precedent); thresholds constants stay in their documented
/// seconds domain.
const MILLIS_PER_SEC: u64 = 1000;

// ── Kinds ────────────────────────────────────────────────────────────────────

/// The four spec Section 22 notification types.
///
/// The serde wire names (camelCase) are the on-disk dont-show-again
/// vocabulary AND the single definition site of the type names — unknown
/// strings fail loudly on load.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum NotificationKind {
    /// Sustained HIGH memory pressure (spec Section 22).
    HighPressure,
    /// CRITICAL memory pressure (spec Section 22).
    CriticalPressure,
    /// Potential abnormal per-process memory growth (spec Sections 15/22).
    AbnormalGrowth,
    /// An optimization pass completed (user-initiated receipt, no cooldown).
    OptimizationDone,
}

impl NotificationKind {
    /// Cooldown for this type in seconds, straight from the thresholds
    /// single source. `0` means "never throttled" (Optimization Done).
    #[must_use]
    pub fn cooldown_secs(self) -> u64 {
        match self {
            Self::HighPressure => NOTIFY_COOLDOWN_HIGH_PRESSURE_SECS,
            Self::CriticalPressure => NOTIFY_COOLDOWN_CRITICAL_PRESSURE_SECS,
            Self::AbnormalGrowth => NOTIFY_COOLDOWN_ABNORMAL_GROWTH_PER_PROCESS_SECS,
            Self::OptimizationDone => NOTIFY_COOLDOWN_OPTIMIZATION_DONE_SECS,
        }
    }

    /// Toast title for this type (spec Section 22 vocabulary).
    #[must_use]
    pub fn title(self) -> &'static str {
        match self {
            Self::HighPressure => "High Memory Pressure",
            Self::CriticalPressure => "Critical Memory Pressure",
            Self::AbnormalGrowth => "Potential Abnormal Memory Growth",
            Self::OptimizationDone => "Optimization Completed",
        }
    }

    /// Which notification kind a classified pressure level warrants.
    /// `Normal`/`Low`/`Moderate` warrant nothing — only HIGH and CRITICAL
    /// notify (spec Section 22).
    #[must_use]
    pub fn from_pressure_level(level: PressureLevel) -> Option<Self> {
        match level {
            PressureLevel::Normal | PressureLevel::Low | PressureLevel::Moderate => None,
            PressureLevel::High => Some(Self::HighPressure),
            PressureLevel::Critical => Some(Self::CriticalPressure),
        }
    }
}

// ── Facts + body building ─────────────────────────────────────────────────────

/// Measurements a notification body may cite. Every field is optional and
/// absent fields are omitted from the text — an unknown number is never
/// fabricated as zero (house honesty rule).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct NotificationFacts {
    /// Total physical RAM in bytes (for the `RAM: x / y GB` row).
    pub total_bytes: Option<u64>,
    /// Currently available physical bytes (for the `Available:` row).
    pub available_bytes: Option<u64>,
    /// How long the current pressure has been sustained, whole seconds.
    pub sustained_secs: Option<u64>,
    /// Display name of the growing process (abnormal growth).
    pub process_name: Option<String>,
    /// Measured growth rate in MB/min (abnormal growth).
    pub rate_mb_per_min: Option<f64>,
    /// Bytes of working set kept released by the finished optimization run.
    pub recovered_bytes: Option<u64>,
}

/// Format bytes as compact gibibytes: one decimal, trailing `.0` trimmed
/// (`16 GiB` → `"16"`, `15.38 GiB` → `"15.4"`).
#[must_use]
fn format_gb_compact(bytes: u64) -> String {
    let gb = bytes as f64 / BYTES_PER_GB as f64;
    let text = format!("{gb:.1}");
    text.strip_suffix(".0").unwrap_or(&text).to_owned()
}

/// Format available memory the way the spec example does: whole megabytes
/// below 1 GiB (`620 MB`), compact GiB above (`2.4 GB`).
#[must_use]
fn format_available(bytes: u64) -> String {
    if bytes < BYTES_PER_GB {
        format!("{} MB", bytes / BYTES_PER_MB)
    } else {
        format!("{} GB", format_gb_compact(bytes))
    }
}

/// The two action lines shared by actionable notifications (see the module
/// docs for why they are body lines rather than OS toast buttons today).
const ACTION_LINES: &str = "[Optimize Now]\n[Ignore]";

/// Build the toast body for `kind` from `facts` (pure; unit-tested against
/// the spec Section 22 example shape).
///
/// Absent facts drop their sentence/row rather than inventing numbers.
#[must_use]
pub fn build_body(kind: NotificationKind, facts: &NotificationFacts) -> String {
    match kind {
        NotificationKind::HighPressure | NotificationKind::CriticalPressure => {
            let level_word = if kind == NotificationKind::CriticalPressure {
                "critical"
            } else {
                "high"
            };
            let mut body = match facts.sustained_secs {
                Some(secs) => format!(
                    "Your system has been under {level_word} memory pressure for {secs} seconds."
                ),
                None => format!("Your system is under {level_word} memory pressure."),
            };
            if let (Some(total), Some(available)) = (facts.total_bytes, facts.available_bytes) {
                let used = total.saturating_sub(available);
                body.push_str(&format!(
                    "\n\nRAM: {} / {} GB\nAvailable: {}",
                    format_gb_compact(used),
                    format_gb_compact(total),
                    format_available(available),
                ));
            } else if let Some(available) = facts.available_bytes {
                body.push_str(&format!("\n\nAvailable: {}", format_available(available)));
            }
            body.push_str(&format!("\n\n{ACTION_LINES}"));
            body
        }
        NotificationKind::AbnormalGrowth => {
            let who = facts.process_name.as_deref().unwrap_or("A process");
            let mut body = match facts.rate_mb_per_min {
                Some(rate) if rate.is_finite() => {
                    format!("{who} may be growing at {rate:.1} MB/min.")
                }
                _ => format!("{who} may be growing steadily."),
            };
            // Spec Section 15 wording discipline: "potential", and reassure
            // that growth under load can be legitimate. Never "leak".
            body.push_str(
                "\n\nThis is potential abnormal growth; some growth under load is normal.",
            );
            body.push_str(&format!("\n\n{ACTION_LINES}"));
            body
        }
        NotificationKind::OptimizationDone => match facts.recovered_bytes {
            Some(recovered) if recovered > 0 => {
                format!("SefiRAM released {} of RAM.", format_available(recovered))
            }
            _ => "Optimization finished.".to_owned(),
        },
    }
}

// ── Delivery seam ─────────────────────────────────────────────────────────────

/// Payload emitted to the frontend `notifications://toast` event plus OS toast.
///
/// `kind` reuses `NotificationKind`'s camelCase wire names (`highPressure`, …)
/// so the frontend needs no second mapping. `title`/`body` mirror the OS toast
/// verbatim — the in-app `ToastCenter` renders the same copy with interactive
/// actions while the OS toast remains the fallback (no new plugin).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ToastPayload {
    pub kind: NotificationKind,
    pub title: String,
    pub body: String,
}

/// Event name the frontend `ToastCenter` listens on (alongside OS toast).
pub const TOAST_EVENT: &str = "notifications://toast";

/// Port a decided notification is rendered through. Keeps the manager
/// testable without a Tauri runtime (decision ≠ delivery).
pub trait NotificationSink: Send + Sync {
    /// Render one toast with `kind` / `title` / `body`. Best-effort: delivery
    /// failures must never panic the caller (sampler thread safety).
    fn show(&self, kind: NotificationKind, title: &str, body: &str);
}

/// Production sink rendering through `tauri-plugin-notification` AND emitting
/// `notifications://toast` for the in-app `ToastCenter` (Fluent acrylic stack).
///
/// Requires the plugin to be initialized (`tauri_plugin_notification::init`)
/// before use — `lib.rs` setup owns that ordering. Show/emit failures are
/// logged, never propagated (a lost toast must not break the sampling loop).
pub struct TauriNotificationSink {
    app: tauri::AppHandle<tauri::Wry>,
}

impl TauriNotificationSink {
    /// Sink bound to the running app.
    #[must_use]
    pub fn new(app: tauri::AppHandle<tauri::Wry>) -> Self {
        Self { app }
    }
}

impl NotificationSink for TauriNotificationSink {
    fn show(&self, kind: NotificationKind, title: &str, body: &str) {
        use tauri::Emitter as _;
        use tauri_plugin_notification::NotificationExt;
        if let Err(err) = self
            .app
            .notification()
            .builder()
            .title(title)
            .body(body)
            .show()
        {
            tracing::warn!(error = %err, "failed to show notification");
        }
        // In-app toast — best effort; keep OS toast as fallback.
        let payload = ToastPayload {
            kind,
            title: title.to_owned(),
            body: body.to_owned(),
        };
        if let Err(err) = self.app.emit(TOAST_EVENT, payload) {
            tracing::warn!(error = %err, "failed to emit toast event");
        }
    }
}

// ── Errors ────────────────────────────────────────────────────────────────────

/// Persistence-layer failure taxonomy for the dont-show-again store (house
/// shape: Io / Serialize / Corrupt).
#[derive(Debug, Error)]
pub enum NotificationStoreError {
    /// Filesystem I/O failed.
    #[error("notification store io failed: {0}")]
    Io(#[from] std::io::Error),
    /// Serialization of the store contents failed.
    #[error("notification store serialization failed: {0}")]
    Serialize(#[from] serde_json::Error),
    /// An existing store file could not be parsed into the known schema —
    /// fail loudly instead of silently reshowing types the user silenced.
    #[error("notification store file unreadable: {0}")]
    Corrupt(String),
}

// ── Wire schema ───────────────────────────────────────────────────────────────

/// On-disk shape: `{ "dontShowAgain": ["highPressure", …] }`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StoredNotificationsWire {
    dont_show_again: BTreeSet<NotificationKind>,
}

// ── The manager ──────────────────────────────────────────────────────────────

/// Live pacing/suppression state (session-scoped; see module docs).
#[derive(Debug, Default)]
struct NotificationState {
    /// `(kind, process key)` → last-sent epoch millis. Zero-cooldown kinds
    /// are never inserted (nothing to pace). Expired entries are pruned on
    /// every record so the map cannot grow without bound.
    last_sent_millis: HashMap<(NotificationKind, Option<String>), u64>,
    /// Type-wide ignore deadline (exclusive): suppressed while `now < until`.
    ignored_until_millis: HashMap<NotificationKind, u64>,
    /// Durable per-type silence. Persisted; survives restarts forever.
    dont_show_again: BTreeSet<NotificationKind>,
}

/// The one notification gate (plan P5-T2, spec Section 22).
///
/// Managed as `Arc<NotificationManager>`; the sampler, growth tracker
/// consumers, and the optimization command layer all reach the SAME instance
/// so a suppression anywhere suppresses everywhere.
pub struct NotificationManager {
    path: PathBuf,
    clock: Arc<dyn Clock>,
    sink: Arc<dyn NotificationSink>,
    state: ParkingMutex<NotificationState>,
}

impl std::fmt::Debug for NotificationManager {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Clock/sink are trait objects without Debug bounds — the durable
        // path is the identity that matters in logs.
        f.debug_struct("NotificationManager")
            .field("path", &self.path)
            .finish_non_exhaustive()
    }
}

impl NotificationManager {
    /// Open (or lazily create) the store at `path` and begin gating.
    ///
    /// A missing file starts empty (fresh install); an unparsable one fails
    /// loudly — silently forgetting "don't show again" would spam a user who
    /// explicitly opted out. Callers own creating parent directories
    /// (lib.rs setup does for the app-data dir).
    ///
    /// # Errors
    /// [`NotificationStoreError::Io`] when the file exists but cannot be
    /// read; [`NotificationStoreError::Corrupt`] when its contents do not
    /// parse into the expected schema (including unknown type names).
    pub fn open(
        path: PathBuf,
        clock: Arc<dyn Clock>,
        sink: Arc<dyn NotificationSink>,
    ) -> Result<Self, NotificationStoreError> {
        match std::fs::read_to_string(&path) {
            Ok(text) => {
                let wire: StoredNotificationsWire = serde_json::from_str(&text)
                    .map_err(|err| NotificationStoreError::Corrupt(err.to_string()))?;
                Ok(Self {
                    path,
                    clock,
                    sink,
                    state: ParkingMutex::new(NotificationState {
                        dont_show_again: wire.dont_show_again,
                        ..NotificationState::default()
                    }),
                })
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(Self {
                path,
                clock,
                sink,
                state: ParkingMutex::new(NotificationState::default()),
            }),
            Err(err) => Err(err.into()),
        }
    }

    /// Whether a `kind` notification (optionally scoped to one process key —
    /// the executable path when known, else the pid string) may show right
    /// now. Pure decision, no side effects.
    ///
    /// Precedence: dont-show-again → ignore window → per-process cooldown.
    /// Half-open windows throughout: the instant a window ends is the first
    /// permitted instant (cooldown.rs boundary convention).
    #[must_use]
    pub fn should_notify(&self, kind: NotificationKind, process: Option<&str>) -> bool {
        let now = self.clock.now_millis();
        let state = self.state.lock();
        if state.dont_show_again.contains(&kind) {
            return false;
        }
        if state
            .ignored_until_millis
            .get(&kind)
            .is_some_and(|until| now < *until)
        {
            return false;
        }
        let cooldown_secs = kind.cooldown_secs();
        if cooldown_secs == 0 {
            return true;
        }
        state
            .last_sent_millis
            .get(&(kind, process.map(str::to_owned)))
            .is_none_or(|sent| now.saturating_sub(*sent) >= cooldown_secs * MILLIS_PER_SEC)
    }

    /// Record that `kind` was shown for `process` at the clock's current
    /// instant, starting its cooldown window. Zero-cooldown kinds record
    /// nothing (there is no window to pace). Expired sibling entries are
    /// pruned here so the map cannot grow without bound.
    pub fn record_sent(&self, kind: NotificationKind, process: Option<&str>) {
        let now = self.clock.now_millis();
        if kind.cooldown_secs() == 0 {
            return;
        }
        let mut state = self.state.lock();
        state.last_sent_millis.retain(|(entry_kind, _), sent| {
            now.saturating_sub(*sent) < entry_kind.cooldown_secs() * MILLIS_PER_SEC
        });
        state
            .last_sent_millis
            .insert((kind, process.map(str::to_owned)), now);
    }

    /// User chose "Ignore" on a `kind` notification: suppress that TYPE for
    /// [`NOTIFY_COOLDOWN_IGNORE_SECS`] (1 hour, spec Section 22) across all
    /// processes. Session-scoped (see module docs).
    pub fn set_ignore(&self, kind: NotificationKind) {
        let now = self.clock.now_millis();
        let mut state = self.state.lock();
        state.ignored_until_millis.retain(|_, until| now < *until);
        state.ignored_until_millis.insert(
            kind,
            now.saturating_add(NOTIFY_COOLDOWN_IGNORE_SECS * MILLIS_PER_SEC),
        );
    }

    /// Whether `kind` is currently inside its ignore window (UI affordance
    /// for showing "ignoring for N more minutes").
    #[must_use]
    pub fn is_ignored(&self, kind: NotificationKind) -> bool {
        let now = self.clock.now_millis();
        self.state
            .lock()
            .ignored_until_millis
            .get(&kind)
            .is_some_and(|until| now < *until)
    }

    /// Permanently silence `kind` ("don't show again", spec Section 22).
    /// Write-through: the file reflects the choice before this call returns.
    ///
    /// # Errors
    /// [`NotificationStoreError`] when the durable write fails — callers
    /// must not claim the silence took effect if it did not persist.
    pub fn set_dont_show_again(
        &self,
        kind: NotificationKind,
    ) -> Result<(), NotificationStoreError> {
        let wire = {
            let mut state = self.state.lock();
            state.dont_show_again.insert(kind);
            StoredNotificationsWire {
                dont_show_again: state.dont_show_again.clone(),
            }
        };
        self.persist(&wire)
    }

    /// The decide → render → record pipeline every call site should use.
    ///
    /// Returns whether a notification was actually shown. Suppressed calls
    /// touch neither the sink nor the cooldown map.
    pub fn notify(
        &self,
        kind: NotificationKind,
        facts: &NotificationFacts,
        process: Option<&str>,
    ) -> bool {
        if !self.should_notify(kind, process) {
            return false;
        }
        self.sink.show(kind, kind.title(), &build_body(kind, facts));
        self.record_sent(kind, process);
        true
    }

    /// Convenience wrapper: pressure-level notifications fed from the
    /// sampler's memory tick. `sustained_secs` feeds the "for N seconds"
    /// phrasing when known.
    pub fn notify_pressure(
        &self,
        snapshot: &MemorySnapshot,
        kind: NotificationKind,
        sustained_secs: Option<u64>,
    ) -> bool {
        let facts = NotificationFacts {
            total_bytes: Some(snapshot.total_physical_bytes),
            available_bytes: Some(snapshot.available_physical_bytes),
            sustained_secs,
            ..NotificationFacts::default()
        };
        self.notify(kind, &facts, None)
    }

    /// Convenience wrapper: one notification per newly-flagged growth
    /// process. Keys on the pid string (the tracker's verdict identity);
    /// the manager's 60-minutes-per-process cooldown paces repeats.
    /// Returns how many notifications were shown.
    pub fn notify_growth(
        &self,
        flagged: &[crate::monitor::growth_tracker::FlaggedGrowth],
    ) -> usize {
        let mut sent = 0;
        for finding in flagged {
            let facts = NotificationFacts {
                process_name: Some(finding.name.clone()),
                rate_mb_per_min: Some(finding.verdict.slope_mb_per_min),
                ..NotificationFacts::default()
            };
            if self.notify(
                NotificationKind::AbnormalGrowth,
                &facts,
                Some(finding.pid.to_string().as_str()),
            ) {
                sent += 1;
            }
        }
        sent
    }

    /// Convenience wrapper: the optimization-completed receipt. Never
    /// throttled (user-initiated, spec Section 22).
    pub fn notify_optimization_done(&self, recovered_bytes: u64) -> bool {
        let facts = NotificationFacts {
            recovered_bytes: Some(recovered_bytes),
            ..NotificationFacts::default()
        };
        self.notify(NotificationKind::OptimizationDone, &facts, None)
    }

    /// Rewrite the file from current durable state. Lock dropped first so
    /// readers never queue behind disk I/O (exclusions/cooldown precedent).
    fn persist(&self, wire: &StoredNotificationsWire) -> Result<(), NotificationStoreError> {
        let text = serde_json::to_string_pretty(wire)?;
        std::fs::write(&self.path, text)?;
        Ok(())
    }
}

// ── Tests ────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::ManualClock;

    const NOW: u64 = 1_700_000_000_000;
    const MIB: u64 = BYTES_PER_MB;

    /// Records every (title, body) pair it is handed.
    #[derive(Default)]
    struct RecordingSink {
        shown: ParkingMutex<Vec<(String, String)>>,
    }

    impl RecordingSink {
        fn titles(&self) -> Vec<String> {
            self.shown.lock().iter().map(|(t, _)| t.clone()).collect()
        }
    }

    impl NotificationSink for RecordingSink {
        fn show(&self, _kind: NotificationKind, title: &str, body: &str) {
            self.shown.lock().push((title.to_owned(), body.to_owned()));
        }
    }

    /// A manager on a virtual clock at `NOW` with a fresh temp store path
    /// (parallel-test-safe house pattern: pid + subsec-nanos suffix).
    fn manager_at(tag: &str) -> (Arc<ManualClock>, NotificationManager, PathBuf) {
        let clock = Arc::new(ManualClock::new(NOW));
        let path = std::env::temp_dir().join(format!(
            "sefiram_p5t2_{tag}_{}_{}.json",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.subsec_nanos())
                .unwrap_or(0)
        ));
        let mgr = NotificationManager::open(
            path.clone(),
            clock.clone(),
            Arc::new(RecordingSink::default()),
        )
        .expect("fresh open");
        (clock, mgr, path)
    }

    // ── Mandated: High 15 m blocked, passes at boundary ─────────────────────

    #[test]
    fn high_pressure_blocked_within_15m_permitted_at_exact_boundary() {
        let (clock, mgr, path) = manager_at("high");
        assert!(
            mgr.should_notify(NotificationKind::HighPressure, None),
            "first ask passes"
        );

        mgr.record_sent(NotificationKind::HighPressure, None);
        let window = NOTIFY_COOLDOWN_HIGH_PRESSURE_SECS * MILLIS_PER_SEC;

        // Blocked everywhere strictly inside the half-open window.
        clock.advance(1);
        assert!(!mgr.should_notify(NotificationKind::HighPressure, None));
        clock.set(NOW + window - 1);
        assert!(
            !mgr.should_notify(NotificationKind::HighPressure, None),
            "one millis short must still be blocked"
        );

        // Boundary pin: exactly 15 minutes later is the FIRST permitted instant.
        clock.set(NOW + window);
        assert!(mgr.should_notify(NotificationKind::HighPressure, None));

        let _unused = std::fs::remove_file(&path);
    }

    // ── Mandated: Critical 5 m ──────────────────────────────────────────────

    #[test]
    fn critical_pressure_blocked_within_5m_and_independent_of_high() {
        let (clock, mgr, path) = manager_at("critical");
        let critical_window = NOTIFY_COOLDOWN_CRITICAL_PRESSURE_SECS * MILLIS_PER_SEC;
        let high_window = NOTIFY_COOLDOWN_HIGH_PRESSURE_SECS * MILLIS_PER_SEC;

        // A High send must not throttle Critical (per-kind histories).
        mgr.record_sent(NotificationKind::HighPressure, None);
        assert!(
            mgr.should_notify(NotificationKind::CriticalPressure, None),
            "critical has its own history"
        );
        mgr.record_sent(NotificationKind::CriticalPressure, None);

        clock.advance(critical_window - 1);
        assert!(!mgr.should_notify(NotificationKind::CriticalPressure, None));

        // High is STILL inside its longer window while Critical expires.
        assert!(
            !mgr.should_notify(NotificationKind::HighPressure, None),
            "high window (15m) outlives critical (5m)"
        );
        clock.advance(1);
        assert!(mgr.should_notify(NotificationKind::CriticalPressure, None));
        assert!(!mgr.should_notify(NotificationKind::HighPressure, None));

        // Sanity vs thresholds single source: 5m < 15m.
        assert!(critical_window < high_window);

        let _unused = std::fs::remove_file(&path);
    }

    // ── Mandated: Abnormal growth per-pid 60 m ──────────────────────────────

    #[test]
    fn abnormal_growth_cooldown_is_per_process_60m() {
        let (clock, mgr, path) = manager_at("growth");
        const PID_A: &str = "4242";
        const PID_B: &str = "777";

        mgr.record_sent(NotificationKind::AbnormalGrowth, Some(PID_A));

        // Another process notifies freely — the window is PER PROCESS.
        assert!(
            mgr.should_notify(NotificationKind::AbnormalGrowth, Some(PID_B)),
            "pid B unaffected by pid A's window"
        );

        let window = NOTIFY_COOLDOWN_ABNORMAL_GROWTH_PER_PROCESS_SECS * MILLIS_PER_SEC;
        clock.advance(window - 1);
        assert!(
            !mgr.should_notify(NotificationKind::AbnormalGrowth, Some(PID_A)),
            "same pid blocked within 60m"
        );
        assert!(
            mgr.should_notify(NotificationKind::AbnormalGrowth, Some(PID_B)),
            "other pid still free at the same instant"
        );

        // Boundary pin at exactly 60 minutes.
        clock.advance(1);
        assert!(mgr.should_notify(NotificationKind::AbnormalGrowth, Some(PID_A)));

        // A different key string is a different process identity.
        assert!(mgr.should_notify(NotificationKind::AbnormalGrowth, None));

        let _unused = std::fs::remove_file(&path);
    }

    // ── Mandated: Optimization done always passes ───────────────────────────

    #[test]
    fn optimization_done_never_throttles() {
        let (_clock, mgr, path) = manager_at("done");
        assert_eq!(NotificationKind::OptimizationDone.cooldown_secs(), 0);

        for _ in 0..3 {
            assert!(
                mgr.should_notify(NotificationKind::OptimizationDone, None),
                "user-initiated receipts are never cooled"
            );
            mgr.record_sent(NotificationKind::OptimizationDone, None);
        }

        let _unused = std::fs::remove_file(&path);
    }

    // ── Mandated: Ignore suppresses the TYPE for 1 h ────────────────────────

    #[test]
    fn ignore_suppresses_type_for_one_hour_then_expires() {
        let started = std::time::Instant::now();
        let (clock, mgr, path) = manager_at("ignore");

        mgr.record_sent(NotificationKind::HighPressure, None);
        // Ignored at T0; the 1-hour window starts from the IGNORE instant.
        mgr.set_ignore(NotificationKind::HighPressure);

        // Suppresses across ALL process keys and even a fresh (uncooled) type.
        assert!(!mgr.should_notify(NotificationKind::HighPressure, None));
        assert!(!mgr.should_notify(NotificationKind::HighPressure, Some("999")));
        assert!(mgr.is_ignored(NotificationKind::HighPressure));

        // Other types are untouched.
        assert!(
            mgr.should_notify(NotificationKind::CriticalPressure, None),
            "ignore scopes to ONE type"
        );

        // Past the 15-minute HIGH cooldown but inside the 1-hour ignore:
        // the ignore window must be what blocks now.
        clock.advance(NOTIFY_COOLDOWN_HIGH_PRESSURE_SECS * MILLIS_PER_SEC);
        assert!(
            !mgr.should_notify(NotificationKind::HighPressure, None),
            "ignore outlives its type's own cooldown"
        );

        // Boundary pin: exactly 1 hour after ignoring is the first permitted
        // instant (half-open window).
        clock.set(NOW + NOTIFY_COOLDOWN_IGNORE_SECS * MILLIS_PER_SEC);
        assert!(!mgr.is_ignored(NotificationKind::HighPressure));
        assert!(mgr.should_notify(NotificationKind::HighPressure, None));

        // Whole 1-hour story ran on the virtual clock only.
        assert!(
            started.elapsed() < std::time::Duration::from_secs(2),
            "ignore scenario must not sleep for real"
        );

        let _unused = std::fs::remove_file(&path);
    }

    // ── Mandated: dont-show-again blocks forever + persistence ──────────────

    #[test]
    fn dont_show_again_blocks_forever_and_persists_across_reopen() {
        let path = std::env::temp_dir().join(format!(
            "sefiram_p5t2_dsa_{}_{}.json",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.subsec_nanos())
                .unwrap_or(0)
        ));
        let clock = Arc::new(ManualClock::new(NOW));
        {
            let mgr = NotificationManager::open(
                path.clone(),
                clock.clone(),
                Arc::new(RecordingSink::default()),
            )
            .expect("fresh open");
            assert!(mgr.should_notify(NotificationKind::CriticalPressure, None));
            mgr.set_dont_show_again(NotificationKind::CriticalPressure)
                .expect("persist");

            // Write-through: durable BEFORE the call returns.
            let raw = std::fs::read_to_string(&path).expect("raw read");
            assert!(raw.contains("\"dontShowAgain\""), "{raw}");
            assert!(raw.contains("criticalPressure"), "wire name on disk: {raw}");

            // Forever means forever — far past every cooldown horizon.
            clock.advance(365 * 24 * 60 * 60 * MILLIS_PER_SEC);
            assert!(
                !mgr.should_notify(NotificationKind::CriticalPressure, None),
                "silenced type stays silent"
            );
            assert!(
                mgr.should_notify(NotificationKind::HighPressure, None),
                "other types unaffected"
            );
        }

        // Restart: the reopened manager honors the persisted choice.
        let reopened = NotificationManager::open(
            path.clone(),
            Arc::new(ManualClock::new(NOW)),
            Arc::new(RecordingSink::default()),
        )
        .expect("reopen");
        assert!(!reopened.should_notify(NotificationKind::CriticalPressure, None));

        let _unused = std::fs::remove_file(&path);
    }

    #[test]
    fn missing_file_starts_empty_corrupt_fails_loud() {
        let base = std::env::temp_dir().join(format!(
            "sefiram_p5t2_open_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.subsec_nanos())
                .unwrap_or(0)
        ));

        // Missing file: empty store, everything allowed.
        let missing_path = base.with_extension("missing.json");
        let clock = Arc::new(ManualClock::new(NOW));
        let mgr = NotificationManager::open(
            missing_path.clone(),
            clock,
            Arc::new(RecordingSink::default()),
        )
        .expect("missing starts empty");
        assert!(mgr.should_notify(NotificationKind::AbnormalGrowth, Some("1")));

        // Garbage / wrong shape / unknown type name: loud Corrupt, never a
        // silent reset (a reset would reshow types the user silenced).
        for (label, body) in [
            ("garbage", "{{{not json".to_string()),
            ("wrong shape", "[1,2,3]".to_string()),
            (
                "unknown type",
                r#"{"dontShowAgain":["sometimes"]}"#.to_string(),
            ),
            ("missing field", r#"{"somethingElse":[]}"#.to_string()),
        ] {
            let path = base.with_extension(format!("{label}.json"));
            std::fs::write(&path, body).expect("seed");
            match NotificationManager::open(
                path.clone(),
                Arc::new(ManualClock::new(NOW)),
                Arc::new(RecordingSink::default()),
            ) {
                Err(NotificationStoreError::Corrupt(_)) => {}
                other => panic!("{label} must fail Corrupt, got {other:?}"),
            }
            let _unused = std::fs::remove_file(&path);
        }
    }

    // ── Precedence ──────────────────────────────────────────────────────────

    #[test]
    fn precedence_dont_show_again_over_ignore_over_cooldown() {
        let (clock, mgr, path) = manager_at("precedence");

        // dont-show-again wins over an active ignore window AND freshness.
        mgr.set_ignore(NotificationKind::HighPressure);
        mgr.set_dont_show_again(NotificationKind::HighPressure)
            .expect("persist");
        assert!(!mgr.should_notify(NotificationKind::HighPressure, None));
        clock.advance(NOTIFY_COOLDOWN_IGNORE_SECS * MILLIS_PER_SEC);
        assert!(
            !mgr.should_notify(NotificationKind::HighPressure, None),
            "after ignore expires, dont-show-again still rules"
        );

        // Fresh manager: ignore blocks even with ZERO send history.
        let (_c2, fresh, path2) = manager_at("precedence-fresh");
        fresh.set_ignore(NotificationKind::CriticalPressure);
        assert!(
            !fresh.should_notify(NotificationKind::CriticalPressure, None),
            "ignore needs no prior send"
        );

        let _unused = std::fs::remove_file(&path);
        let _unused = std::fs::remove_file(&path2);
    }

    // ── Decide → render → record pipeline ───────────────────────────────────

    #[test]
    fn notify_shows_once_records_and_suppresses_repeat() {
        let path = std::env::temp_dir().join(format!(
            "sefiram_p5t2_pipeline_{}_{}.json",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.subsec_nanos())
                .unwrap_or(0)
        ));
        let sink = Arc::new(RecordingSink::default());
        let clock = Arc::new(ManualClock::new(NOW));
        let mgr =
            NotificationManager::open(path.clone(), clock.clone(), sink.clone()).expect("open");

        let facts = NotificationFacts {
            total_bytes: Some(16 * 1024 * MIB),
            available_bytes: Some(1023 * MIB),
            sustained_secs: Some(45),
            ..NotificationFacts::default()
        };
        assert!(mgr.notify(NotificationKind::HighPressure, &facts, None));
        assert_eq!(sink.titles(), vec!["High Memory Pressure"]);

        // Immediate repeat: suppressed, no second render.
        assert!(!mgr.notify(NotificationKind::HighPressure, &facts, None));
        assert_eq!(sink.titles().len(), 1, "suppressed call must not render");

        // After the window the pipeline fires again (and re-records).
        clock.advance(NOTIFY_COOLDOWN_HIGH_PRESSURE_SECS * MILLIS_PER_SEC);
        assert!(mgr.notify(NotificationKind::HighPressure, &facts, None));
        assert_eq!(sink.titles().len(), 2);

        let _unused = std::fs::remove_file(&path);
    }

    // ── Level → kind mapping ────────────────────────────────────────────────

    #[test]
    fn pressure_levels_map_to_kinds() {
        assert_eq!(
            NotificationKind::from_pressure_level(PressureLevel::Normal),
            None
        );
        assert_eq!(
            NotificationKind::from_pressure_level(PressureLevel::Low),
            None
        );
        assert_eq!(
            NotificationKind::from_pressure_level(PressureLevel::Moderate),
            None
        );
        assert_eq!(
            NotificationKind::from_pressure_level(PressureLevel::High),
            Some(NotificationKind::HighPressure)
        );
        assert_eq!(
            NotificationKind::from_pressure_level(PressureLevel::Critical),
            Some(NotificationKind::CriticalPressure)
        );
    }

    // ── Bodies per spec Section 22 example ──────────────────────────────────

    #[test]
    fn high_pressure_body_matches_spec_example_shape() {
        let facts = NotificationFacts {
            total_bytes: Some(16 * BYTES_PER_GB),
            available_bytes: Some(620 * MIB),
            sustained_secs: Some(45),
            ..NotificationFacts::default()
        };
        let body = build_body(NotificationKind::HighPressure, &facts);
        assert_eq!(
            body,
            "Your system has been under high memory pressure for 45 seconds.\n\
             \nRAM: 15.4 / 16 GB\nAvailable: 620 MB\n\
             \n[Optimize Now]\n[Ignore]"
        );

        // Unknown duration drops the sentence clause honestly (no fake 0 s).
        let timeless = build_body(
            NotificationKind::HighPressure,
            &NotificationFacts {
                sustained_secs: None,
                ..facts.clone()
            },
        );
        assert!(timeless.starts_with("Your system is under high memory pressure.\n"));

        // Critical wording swaps the level word only.
        let critical = build_body(NotificationKind::CriticalPressure, &facts);
        assert!(
            critical.contains("under critical memory pressure"),
            "{critical}"
        );
        assert_eq!(
            NotificationKind::CriticalPressure.title(),
            "Critical Memory Pressure"
        );
    }

    #[test]
    fn growth_body_says_potential_never_confirmed_leak() {
        let facts = NotificationFacts {
            process_name: Some("chrome.exe".to_owned()),
            rate_mb_per_min: Some(12.44),
            ..NotificationFacts::default()
        };
        let body = build_body(NotificationKind::AbnormalGrowth, &facts);
        assert!(
            body.contains("chrome.exe may be growing at 12.4 MB/min."),
            "{body}"
        );
        assert!(body.contains("potential abnormal growth"), "{body}");
        assert!(body.contains("some growth under load is normal"), "{body}");

        // Nameless + unusable-rate fallouts stay honest.
        let bare = build_body(
            NotificationKind::AbnormalGrowth,
            &NotificationFacts {
                rate_mb_per_min: Some(f64::NAN),
                ..NotificationFacts::default()
            },
        );
        assert!(
            bare.starts_with("A process may be growing steadily."),
            "{bare}"
        );
    }

    #[test]
    fn optimization_done_body_reports_released_memory() {
        let recovered = build_body(
            NotificationKind::OptimizationDone,
            &NotificationFacts {
                recovered_bytes: Some(340 * MIB),
                ..NotificationFacts::default()
            },
        );
        assert_eq!(recovered, "SefiRAM released 340 MB of RAM.");

        let nothing = build_body(
            NotificationKind::OptimizationDone,
            &NotificationFacts {
                recovered_bytes: Some(0),
                ..NotificationFacts::default()
            },
        );
        assert_eq!(nothing, "Optimization finished.");
        assert_eq!(
            NotificationKind::OptimizationDone.title(),
            "Optimization Completed"
        );
    }

    // ── Formatting helpers ──────────────────────────────────────────────────

    #[test]
    fn byte_formatting_helpers_match_spec_units() {
        assert_eq!(format_gb_compact(16 * BYTES_PER_GB), "16");
        // 15.4 GiB expressed exactly.
        assert_eq!(
            format_gb_compact(15 * BYTES_PER_GB + BYTES_PER_GB * 2 / 5),
            "15.4"
        );
        assert_eq!(format_available(620 * MIB), "620 MB");
        assert_eq!(format_available(BYTES_PER_GB), "1 GB");
        assert_eq!(format_available(2500 * MIB), "2.4 GB");
    }

    // ── Wrapper wiring seams (sampler/command call shapes) ──────────────────

    #[test]
    fn wrapper_paths_feed_the_pipeline_end_to_end() {
        let (clock, mgr, path) = manager_at("wrappers");

        // Pressure wrapper builds facts from the snapshot.
        let snapshot = MemorySnapshot {
            total_physical_bytes: 16 * BYTES_PER_GB,
            used_physical_bytes: 16 * BYTES_PER_GB - 512 * MIB,
            available_physical_bytes: 512 * MIB,
            free_physical_bytes: None,
            active_bytes: None,
            standby_bytes: None,
            modified_bytes: None,
            zeroed_bytes: None,
            commit_usage_bytes: 12 * BYTES_PER_GB,
            commit_limit_bytes: 20 * BYTES_PER_GB,
            commit_percentage: Some(60.0),
            pagefile_usage_percentage: None,
            paged_pool_bytes: None,
            nonpaged_pool_bytes: None,
            system_cache_bytes: None,
            page_faults_per_sec: None,
            hard_page_faults_per_sec: None,
        };
        let kind =
            NotificationKind::from_pressure_level(PressureLevel::Critical).expect("critical maps");
        assert!(mgr.notify_pressure(&snapshot, kind, Some(30)));
        assert!(
            !mgr.notify_pressure(&snapshot, kind, Some(31)),
            "paced next tick"
        );

        // Growth wrapper: two flagged processes → both notify (per-pid keys).
        let verdict = crate::intelligence::growth::GrowthVerdict {
            flagged: true,
            slope_mb_per_min: 5.0,
            r2: 0.9,
            peak_bytes: 900 * MIB,
            window_points: 21,
            reason: crate::intelligence::growth::GrowthReason::PotentialGrowth,
        };
        let flagged = vec![
            crate::monitor::growth_tracker::FlaggedGrowth {
                pid: 10,
                name: "a.exe".into(),
                verdict,
            },
            crate::monitor::growth_tracker::FlaggedGrowth {
                pid: 11,
                name: "b.exe".into(),
                verdict,
            },
        ];
        assert_eq!(mgr.notify_growth(&flagged), 2);
        assert_eq!(
            mgr.notify_growth(&flagged),
            0,
            "same pids paced immediately"
        );

        // Completion wrapper never throttles.
        assert!(mgr.notify_optimization_done(128 * MIB));
        assert!(mgr.notify_optimization_done(128 * MIB));

        // Advance past every window: growth re-notifies per pid.
        clock.advance(NOTIFY_COOLDOWN_ABNORMAL_GROWTH_PER_PROCESS_SECS * MILLIS_PER_SEC);
        assert_eq!(mgr.notify_growth(&flagged), 2);

        let _unused = std::fs::remove_file(&path);
    }
}
