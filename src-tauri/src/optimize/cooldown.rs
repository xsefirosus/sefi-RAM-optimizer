//! Persisted cooldown enforcement (plan P3-T4, spec Sections 11–12).
//!
//! Cooldowns stop the optimizer from thrashing a target it just trimmed
//! (spec Section 11: most trims revert within 30 s; re-trimming inside that
//! window is guaranteed waste). This module owns two gates:
//!
//! * [`JsonFileCooldownTracker`] — the **per-process** post-trim window
//!   ([`COOLDOWN_PER_PROCESS_SECS`], 5 min), persisted across restart so an
//!   app relaunch of SefiRAM cannot launder a fresh trim.
//! * [`GlobalCooldown`] — the **run-level** spacing gate:
//!   [`COOLDOWN_GLOBAL_SECS`] (10 min) between optimization runs plus the
//!   post-run freeze ([`COOLDOWN_POST_OPTIMIZATION_FREEZE_SECS`], 60 s) that
//!   keeps any new run from overlapping the analyzer's T+30 s measurement.
//!
//! # Why per-process cooldowns key on the EXECUTABLE PATH
//!
//! The canonical key is the full executable path — deliberately superseding
//! the `(pid, start_time_ms)` sketch in the P3-T1 trait docs:
//!
//! * A path is **stable across PID reuse**: a recycled PID is a different
//!   process instance, but the same binary at the same path with a fresh
//!   working set is exactly the case a path key handles without ceremony.
//! * It matches the **exclusion philosophy** (spec Section 19): user
//!   exclusions match full paths, never image names or PIDs, precisely
//!   because PIDs are ephemeral and names are spoofable. One identity
//!   convention across exclusion, revert history (P3-T3), and cooldown keeps
//!   the whole gate consistent.
//! * It treats multi-instance apps uniformly: after trimming one
//!   `chrome.exe` instance, every instance of that path cools together,
//!   which is what "don't chase this app again" means operationally.
//!
//! # Bridging the frozen P3-T1 seam
//!
//! [`SafetyManager`](crate::optimize::SafetyManager) stage 7 consults the
//! plan-frozen [`CooldownTracker`] signature, which carries only
//! `(pid, start_time_ms, now)` — no path. The store bridges this by keeping
//! each entry's **last-seen identity** (`last_pid`, `last_start_millis`)
//! beside its window: `record_optimized` learns both from the caller's
//! snapshot, and the persisted identities survive restart. That covers the
//! mandated restart scenario exactly: SefiRAM restarting does not change a
//! still-running target's `(pid, start_time)`, so its cooldown holds across
//! the restart; a target that *itself* restarted has a fresh working set and
//! a genuinely new identity.
//!
//! `sefi:` ceiling — a process whose exact `(pid, start_time)` was never
//! recorded cannot be resolved back to its path at this seam, so a
//! same-path sibling instance is blocked by the path API rather than by
//! stage 7. Upgrade path: widen `CooldownTracker` with the snapshot's
//! executable path once the plan unfreezes the P3-T1 signature, or have the
//! engine (P4-T3) apply `is_in_cooldown(path)` during candidate selection,
//! where the path is already at hand.
//!
//! # Boundary convention
//!
//! Every window in this module is **half-open** `[start, start + length)`:
//! the instant a window ends is the *first permitted* instant. Pinned by
//! test at the exact millisecond for the per-process window and both global
//! deadlines. `remaining_secs` rounds up, so a query it answers with `0`
//! never exists while the gate still blocks.
//!
//! # Durability contract
//!
//! Mirrors [`crate::optimize::analyzer::JsonFileRevertHistory`]: injected
//! `PathBuf`, write-through on every record (histories stay tiny), missing
//! file starts empty, unparsable file fails **loudly**
//! ([`CooldownStoreError::Corrupt`]) — silently discarding known cooldowns
//! would convert a persistence bug into hidden over-trimming. Expired
//! entries are pruned on load and on write so the file shrinks back instead
//! of growing without bound.
//!
//! `GlobalCooldown` is deliberately **not** persisted: it is run-scoped
//! state owned by the engine (P4-T3). The freeze exists to protect one
//! specific analyzer measurement; after a restart there is no measurement
//! in flight to protect.
//!
//! # Time is injected
//!
//! Every method takes `now_millis` explicitly (module timestamp convention),
//! so unit tests drive everything from a [`ManualClock`](crate::clock::ManualClock)
//! and no test here ever really sleeps.

use std::collections::HashMap;
use std::path::PathBuf;

use parking_lot::Mutex as ParkingMutex;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::intelligence::thresholds::{
    COOLDOWN_GLOBAL_SECS, COOLDOWN_PER_PROCESS_SECS, COOLDOWN_POST_OPTIMIZATION_FREEZE_SECS,
};
use crate::optimize::safety::CooldownTracker;

/// Millis per second — private unit-conversion helper only (growth.rs /
/// safety.rs / analyzer.rs precedent); thresholds constants stay in their
/// documented seconds domain.
const MILLIS_PER_SEC: u64 = 1000;

// ── Errors ───────────────────────────────────────────────────────────────────

/// Persistence-layer failure taxonomy for cooldown stores (mirrors
/// [`crate::optimize::analyzer::RevertStoreError`]).
#[derive(Debug, Error)]
pub enum CooldownStoreError {
    /// Filesystem I/O failed.
    #[error("cooldown store io failed: {0}")]
    Io(#[from] std::io::Error),
    /// Serialization of the store contents failed.
    #[error("cooldown store serialization failed: {0}")]
    Serialize(#[from] serde_json::Error),
    /// An existing store file could not be parsed — fail loudly instead of
    /// silently discarding prior cooldown knowledge (history.rs precedent).
    #[error("cooldown store file unreadable: {0}")]
    Corrupt(String),
}

// ── Per-process tracker ──────────────────────────────────────────────────────

/// One executable path's cooling state plus the identity of the process
/// instance that earned it (bridges the path-keyed store to the frozen
/// `(pid, start_time_ms)` gate seam; see the module docs).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
struct CooldownEntry {
    /// First instant the path may be optimized again (exclusive — see the
    /// module boundary convention).
    until_millis: u64,
    /// PID of the trimmed instance, kept for seam bridging.
    last_pid: Option<u32>,
    /// Process start time of the trimmed instance, kept for seam bridging.
    last_start_millis: Option<u64>,
}

/// Executable path → cooling entry.
type CooldownMap = HashMap<String, CooldownEntry>;

/// Round a positive millisecond delta up to whole seconds — `remaining_secs`
/// must never under-report the wait.
fn ceil_secs(delta_millis: u64) -> u64 {
    delta_millis.div_ceil(MILLIS_PER_SEC)
}

/// Durable per-process cooldown store keyed by executable path.
///
/// Implements the P3-T1 [`CooldownTracker`] seam (read side used by
/// [`SafetyManager`](crate::optimize::SafetyManager)) and exposes the
/// canonical path-keyed API the engine records through. One `Arc` can serve
/// both roles, mirroring the analyzer/gate sharing of revert history.
///
/// The JSON layout is `{ "<exe path>": {untilMillis, lastPid, lastStartMillis>, … } }`.
#[derive(Debug)]
pub struct JsonFileCooldownTracker {
    path: PathBuf,
    entries: ParkingMutex<CooldownMap>,
}

impl JsonFileCooldownTracker {
    /// Open (or lazily create) the cooldown file at `path`.
    ///
    /// A missing file starts empty (fresh install); an unparsable one fails
    /// loudly — never silently forget which processes were just trimmed.
    /// Entries whose window already ended at `now_millis` are dropped here
    /// (TTL cleanup on load), so the file shrinks toward only-live windows.
    ///
    /// # Errors
    /// [`CooldownStoreError::Io`] when the file exists but cannot be read;
    /// [`CooldownStoreError::Corrupt`] when its contents do not parse into
    /// the expected schema.
    pub fn open(path: PathBuf, now_millis: u64) -> Result<Self, CooldownStoreError> {
        match std::fs::read_to_string(&path) {
            Ok(text) => {
                let mut entries: CooldownMap = serde_json::from_str(&text)
                    .map_err(|err| CooldownStoreError::Corrupt(err.to_string()))?;
                entries.retain(|_, entry| now_millis < entry.until_millis);
                Ok(Self {
                    path,
                    entries: ParkingMutex::new(entries),
                })
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(Self {
                path,
                entries: ParkingMutex::new(HashMap::new()),
            }),
            Err(err) => Err(err.into()),
        }
    }

    /// Record that `exe_path` (process instance `pid`/`start_time_ms`) was
    /// optimized at `now_millis`, starting a fresh
    /// [`COOLDOWN_PER_PROCESS_SECS`] window.
    ///
    /// Re-recording overwrites the window (the latest trim wins) and refreshes
    /// the stored identity, so the gate seam keeps resolving to this path.
    /// Write-through: the file reflects the record before this call returns
    /// (whole-file rewrite; histories stay tiny because expired entries are
    /// pruned on every write — `sefi:` ceiling, upgrade path is tmp+rename
    /// atomic replace plus an append-only journal if the store ever grows).
    ///
    /// # Errors
    /// [`CooldownStoreError`] when the durable write fails — callers must not
    /// claim the cooldown took effect if its persistence failed.
    pub fn record_optimized(
        &self,
        exe_path: &str,
        pid: u32,
        start_time_ms: Option<u64>,
        now_millis: u64,
    ) -> Result<(), CooldownStoreError> {
        let snapshot = {
            let mut entries = self.entries.lock();
            entries.retain(|_, entry| now_millis < entry.until_millis);
            entries.insert(
                exe_path.to_owned(),
                CooldownEntry {
                    until_millis: now_millis
                        .saturating_add(COOLDOWN_PER_PROCESS_SECS * MILLIS_PER_SEC),
                    last_pid: Some(pid),
                    last_start_millis: start_time_ms,
                },
            );
            entries.clone()
        };
        self.persist(&snapshot)
    }

    /// Whether `exe_path` is inside its post-trim window at `now_millis`.
    #[must_use]
    pub fn is_in_cooldown(&self, exe_path: &str, now_millis: u64) -> bool {
        self.entries
            .lock()
            .get(exe_path)
            .is_some_and(|entry| now_millis < entry.until_millis)
    }

    /// Whole seconds the path must keep cooling, rounded up; `None` when the
    /// path is not cooling at all. Never reports `0` while blocking (ceil).
    #[must_use]
    pub fn remaining_secs(&self, exe_path: &str, now_millis: u64) -> Option<u64> {
        let entry = self.entries.lock().get(exe_path).copied()?;
        (now_millis < entry.until_millis).then(|| ceil_secs(entry.until_millis - now_millis))
    }

    /// Rewrite the file from current state. Lock dropped first so readers
    /// never queue behind disk I/O (analyzer precedent).
    fn persist(&self, snapshot: &CooldownMap) -> Result<(), CooldownStoreError> {
        let text = serde_json::to_string_pretty(snapshot)?;
        std::fs::write(&self.path, text)?;
        Ok(())
    }
}

impl CooldownTracker for JsonFileCooldownTracker {
    /// Gate-seam view: resolve `(pid, start_time_ms)` against the last-seen
    /// identities recorded with each path's window.
    ///
    /// An unknown identity reads as not-cooling — honest absence of evidence
    /// about THAT instance; the path-level API above carries the stricter
    /// whole-path verdict wherever the snapshot's path is available
    /// (`sefi:` ceiling documented in the module docs).
    fn in_cooldown(&self, pid: u32, start_time_ms: Option<u64>, now_millis: u64) -> bool {
        let identity_pid = Some(pid);
        self.entries.lock().values().any(|entry| {
            entry.last_pid == identity_pid
                && entry.last_start_millis == start_time_ms
                && now_millis < entry.until_millis
        })
    }
}

// ── Run-level gate ───────────────────────────────────────────────────────────

/// Why a run may not begin yet (spec Section 12 vocabulary).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GlobalBlockReason {
    /// Fewer than [`COOLDOWN_GLOBAL_SECS`] since the last run started.
    GlobalWindow,
    /// Fewer than [`COOLDOWN_POST_OPTIMIZATION_FREEZE_SECS`] since the last
    /// run ended — the analyzer may still be measuring.
    PostRunFreeze,
}

impl GlobalBlockReason {
    /// Uppercase wire/display label mirroring `DenyReason::label` style.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            GlobalBlockReason::GlobalWindow => "GLOBAL_COOLDOWN",
            GlobalBlockReason::PostRunFreeze => "POST_RUN_FREEZE",
        }
    }
}

/// Refusal detail from [`GlobalCooldown::try_begin`] / [`begin_run`].
///
/// [`begin_run`]: GlobalCooldown::begin_run
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NotReady {
    /// Which deadline binds (when several do, the LATEST one — reporting an
    /// earlier expiry would invite a retry that gets refused again).
    pub reason: GlobalBlockReason,
    /// Whole seconds until that deadline, rounded up (never `0`).
    pub retry_after_secs: u64,
}

/// Started/ended marks of the most recent run.
#[derive(Debug, Default, Clone, Copy)]
struct RunMarks {
    last_started: Option<u64>,
    last_ended: Option<u64>,
}

/// Run-level spacing gate: global 10-min window + 60-s post-run freeze
/// (spec Section 12).
///
/// Run-scoped state the engine (P4-T3) owns — one instance per engine, in
/// memory only (see the module docs for why this is deliberately not
/// persisted). All windows are half-open like the rest of the module.
#[derive(Debug, Default)]
pub struct GlobalCooldown {
    marks: ParkingMutex<RunMarks>,
}

impl GlobalCooldown {
    /// Fresh gate: ready to begin immediately.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Check whether a run may begin at `now_millis` without claiming it.
    ///
    /// # Errors
    /// [`NotReady`] naming the binding deadline when either the global
    /// window or the post-run freeze is still active.
    pub fn try_begin(&self, now_millis: u64) -> Result<(), NotReady> {
        let marks = self.marks.lock();
        check_ready(&marks, now_millis)
    }

    /// Claim the start of a run at `now_millis` (checks first; a rejected
    /// call mutates nothing, so a failed `begin_run` leaves the gate exactly
    /// as it was).
    ///
    /// # Errors
    /// Same as [`GlobalCooldown::try_begin`].
    pub fn begin_run(&self, now_millis: u64) -> Result<(), NotReady> {
        let mut marks = self.marks.lock();
        check_ready(&marks, now_millis)?;
        marks.last_started = Some(now_millis);
        Ok(())
    }

    /// Mark the current run ended at `now_millis`, arming the post-run
    /// freeze. Latest call wins; safe even if the engine records the end
    /// more than once during shutdown.
    pub fn end_run(&self, now_millis: u64) {
        self.marks.lock().last_ended = Some(now_millis);
    }
}

/// Shared readiness math over locked marks (single lock acquisition for
/// check-and-claim inside `begin_run`).
fn check_ready(marks: &RunMarks, now_millis: u64) -> Result<(), NotReady> {
    let global_deadline = marks
        .last_started
        .map(|at| at.saturating_add(COOLDOWN_GLOBAL_SECS * MILLIS_PER_SEC));
    let freeze_deadline = marks
        .last_ended
        .map(|at| at.saturating_add(COOLDOWN_POST_OPTIMIZATION_FREEZE_SECS * MILLIS_PER_SEC));

    // Filters keep only ACTIVE deadlines (now strictly before them); the
    // binding constraint is whichever survives latest.
    let active_global = global_deadline.filter(|deadline| now_millis < *deadline);
    let active_freeze = freeze_deadline.filter(|deadline| now_millis < *deadline);

    let (reason, deadline) = match (active_global, active_freeze) {
        (None, None) => return Ok(()),
        (Some(g), None) => (GlobalBlockReason::GlobalWindow, g),
        (None, Some(f)) => (GlobalBlockReason::PostRunFreeze, f),
        // Both active: report the later deadline; ties attribute to the
        // global window (the longer-honored rule).
        (Some(g), Some(f)) => {
            if f > g {
                (GlobalBlockReason::PostRunFreeze, f)
            } else {
                (GlobalBlockReason::GlobalWindow, g)
            }
        }
    };
    Err(NotReady {
        reason,
        // `deadline > now` holds by the filters, so this subtracts safely.
        retry_after_secs: ceil_secs(deadline - now_millis),
    })
}

// ── Tests ────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::ManualClock;
    use std::sync::Arc;

    const NOW: u64 = 1_700_000_000_000;
    const WINDOW_MILLIS: u64 = COOLDOWN_PER_PROCESS_SECS * MILLIS_PER_SEC;

    const NOTES_PATH: &str = r"C:\Program Files\CoolNotes\notes.exe";

    /// Unique temp-file path per call (parallel-test-safe, analyzer
    /// precedent: pid + subsec-nanos suffix).
    fn temp_json(tag: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "sefiram_p3t4_{tag}_{}_{}.json",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.subsec_nanos())
                .unwrap_or(0)
        ))
    }

    // ── Mandated: second run blocked inside the window, expiry permits ──────

    #[test]
    fn second_run_blocked_inside_window_permitted_at_exact_boundary() {
        let store = JsonFileCooldownTracker::open(temp_json("boundary"), NOW).expect("fresh open");
        store
            .record_optimized(NOTES_PATH, 4242, Some(1_000), NOW)
            .expect("record");

        // Blocked everywhere strictly inside [NOW, NOW + 5 min).
        assert!(store.is_in_cooldown(NOTES_PATH, NOW));
        assert!(store.is_in_cooldown(NOTES_PATH, NOW + 1));
        assert!(store.is_in_cooldown(NOTES_PATH, NOW + WINDOW_MILLIS - 1));

        // Boundary pin (documented convention): windows are HALF-OPEN — the
        // instant `until` itself is the FIRST PERMITTED instant.
        assert!(!store.is_in_cooldown(NOTES_PATH, NOW + WINDOW_MILLIS));

        // remaining_secs counts whole seconds UP, never 0 while blocking.
        assert_eq!(
            store.remaining_secs(NOTES_PATH, NOW),
            Some(COOLDOWN_PER_PROCESS_SECS)
        );
        assert_eq!(
            store.remaining_secs(NOTES_PATH, NOW + WINDOW_MILLIS - 1),
            Some(1)
        );
        assert_eq!(store.remaining_secs(NOTES_PATH, NOW + WINDOW_MILLIS), None);

        // Paths never optimized were never cooled.
        assert!(!store.is_in_cooldown(r"C:\elsewhere\other.exe", NOW));
        assert_eq!(store.remaining_secs(r"C:\elsewhere\other.exe", NOW), None);
    }

    /// The frozen P3-T1 seam resolves the recorded identity — exercised
    /// through the exact `Arc<dyn CooldownTracker>` shape SafetyManager
    /// consumes.
    #[test]
    fn gate_seam_resolves_recorded_identity_and_rejects_new_instances() {
        let store = JsonFileCooldownTracker::open(temp_json("seam"), NOW).expect("fresh open");
        store
            .record_optimized(NOTES_PATH, 4242, Some(7), NOW)
            .expect("record");
        let gate: Arc<dyn CooldownTracker> = Arc::new(store);

        assert!(
            gate.in_cooldown(4242, Some(7), NOW + 1),
            "exact identity cools"
        );
        assert!(
            !gate.in_cooldown(17, Some(7), NOW + 1),
            "other pid ≠ recorded"
        );
        assert!(
            !gate.in_cooldown(4242, Some(9), NOW + 1),
            "PID reuse (same pid, new start time) starts fresh"
        );
        assert!(
            !gate.in_cooldown(4242, None, NOW + 1),
            "missing start time never matches an identified entry"
        );
    }

    // ── Mandated: persistence roundtrip drop/reopen ──────────────────────────

    #[test]
    fn persistence_roundtrip_drop_reopen_restores_windows_and_identity() {
        let path = temp_json("roundtrip");
        {
            let store = JsonFileCooldownTracker::open(path.clone(), NOW).expect("fresh");
            store
                .record_optimized(NOTES_PATH, 4242, Some(7), NOW)
                .expect("record");
            // Write-through: durable before ANY close/drop (analyzer
            // precedent — durability must already hold at this point).
            let raw = std::fs::read_to_string(&path).expect("raw read");
            assert!(raw.contains("notes.exe"), "record landed on disk");
        } // dropped without explicit close

        // SefiRAM restarts 1 s later; the TARGET kept running, so its
        // (pid, start_time) identity is unchanged and MUST still cool.
        let reopened_at = NOW + MILLIS_PER_SEC;
        let reopened = JsonFileCooldownTracker::open(path.clone(), reopened_at).expect("reopen");
        assert!(
            reopened.is_in_cooldown(NOTES_PATH, reopened_at),
            "window survives restart via the path API"
        );
        let gate: Arc<dyn CooldownTracker> = Arc::new(reopened);
        assert!(
            gate.in_cooldown(4242, Some(7), reopened_at),
            "persisted last-seen identity restores the gate-seam bridge"
        );

        // After the window the SAME file reads clean everywhere.
        let later =
            JsonFileCooldownTracker::open(path.clone(), NOW + WINDOW_MILLIS).expect("later reopen");
        assert!(!later.is_in_cooldown(NOTES_PATH, NOW + WINDOW_MILLIS));

        let cleanup = std::fs::remove_file(&path);
        assert!(cleanup.is_ok(), "temp file removed");
    }

    // ── Mandated: corrupt file fails loudly ─────────────────────────────────

    #[test]
    fn corrupt_store_file_fails_loud_never_silent_reset() {
        let path = temp_json("corrupt");
        std::fs::write(&path, "{{{not json").expect("seed garbage");
        match JsonFileCooldownTracker::open(path.clone(), NOW) {
            Err(CooldownStoreError::Corrupt(_)) => {}
            other => panic!("garbage file must fail loudly, got {other:?}"),
        }

        // Valid JSON of the WRONG SHAPE is equally loud — schema drift must
        // surface, not masquerade as an empty store.
        std::fs::write(&path, "[1,2,3]").expect("seed wrong shape");
        match JsonFileCooldownTracker::open(path.clone(), NOW) {
            Err(CooldownStoreError::Corrupt(_)) => {}
            other => panic!("wrong-shape file must fail loudly, got {other:?}"),
        }

        let _unused = std::fs::remove_file(&path);
    }

    // ── Mandated: TTL cleanup on load ────────────────────────────────────────

    #[test]
    fn load_prunes_expired_entries_out_of_the_file() {
        let path = temp_json("ttl");
        let early = JsonFileCooldownTracker::open(path.clone(), NOW).expect("fresh");
        early
            .record_optimized(r"C:\apps\old.exe", 1, Some(1), NOW)
            .expect("record old");
        early
            .record_optimized(r"C:\apps\new.exe", 2, Some(2), NOW + WINDOW_MILLIS)
            .expect("record new");
        drop(early);

        // Reopen one millisecond past old.exe's expiry: cleanup happens AT
        // LOAD, not lazily on query.
        let reopen_at = NOW + WINDOW_MILLIS + 1;
        let reopened = JsonFileCooldownTracker::open(path.clone(), reopen_at).expect("reopen");
        assert!(!reopened.is_in_cooldown(r"C:\apps\old.exe", reopen_at));
        assert!(reopened.is_in_cooldown(r"C:\apps\new.exe", reopen_at));

        // Trigger one more persist and prove old.exe physically left the
        // FILE — not merely that queries answer false.
        reopened
            .record_optimized(r"C:\apps\third.exe", 3, Some(3), reopen_at)
            .expect("record third");
        let raw = std::fs::read_to_string(&path).expect("raw read");
        assert!(!raw.contains("old.exe"), "expired entry pruned on load");
        assert!(raw.contains("new.exe"));
        assert!(raw.contains("third.exe"));

        let _unused = std::fs::remove_file(&path);
    }

    /// Re-trimming the same path overwrites the window: the LATEST record
    /// owns the expiry.
    #[test]
    fn rerecording_extends_window_from_latest_record() {
        let store = JsonFileCooldownTracker::open(temp_json("extend"), NOW).expect("fresh");
        store
            .record_optimized(NOTES_PATH, 4242, Some(7), NOW)
            .expect("first record");
        let second = NOW + 60 * MILLIS_PER_SEC;
        store
            .record_optimized(NOTES_PATH, 4242, Some(7), second)
            .expect("second record");

        // The ORIGINAL boundary (NOW + 5 min) no longer governs…
        assert!(store.is_in_cooldown(NOTES_PATH, NOW + WINDOW_MILLIS));
        // …the latest one does, half-open as always.
        let latest_until = second + WINDOW_MILLIS;
        assert!(store.is_in_cooldown(NOTES_PATH, latest_until - 1));
        assert!(!store.is_in_cooldown(NOTES_PATH, latest_until));
    }

    // ── Mandated: global 600 s block + 60 s freeze, ManualClock, no sleeps ──

    #[test]
    fn global_gate_blocks_within_600s_permits_at_boundaries_with_manual_clock() {
        let clock = Arc::new(ManualClock::new(NOW));
        let gc = GlobalCooldown::new();
        let t = || clock.now();
        let started = std::time::Instant::now();

        // Fresh gate: immediately ready; begin_run claims.
        assert_eq!(gc.try_begin(t()), Ok(()));
        gc.begin_run(t()).expect("first run begins");
        gc.end_run(t()); // zero-length run ends at T0

        // Inside the global window: refused with an honest countdown; the
        // freeze (60 s) is also armed but the LATER deadline (global) binds.
        clock.advance(MILLIS_PER_SEC);
        assert_eq!(
            gc.try_begin(t()),
            Err(NotReady {
                reason: GlobalBlockReason::GlobalWindow,
                retry_after_secs: 599,
            })
        );
        // A rejected begin_run mutates nothing: identical verdict afterwards.
        assert_eq!(gc.begin_run(t()), gc.try_begin(t()));

        // One millis short of the boundary still refuses, with ceil-rounded ETA.
        clock.set(NOW + COOLDOWN_GLOBAL_SECS * MILLIS_PER_SEC - 1);
        assert_eq!(
            gc.try_begin(t()),
            Err(NotReady {
                reason: GlobalBlockReason::GlobalWindow,
                retry_after_secs: 1,
            })
        );

        // Boundary pin: exactly 600 s after START permits (half-open).
        clock.advance(1);
        assert_eq!(gc.try_begin(t()), Ok(()));
        gc.begin_run(t()).expect("second run begins");

        // Long run (550 s ≥ global − freeze): after it ends, the POST-RUN
        // freeze becomes the binding gate.
        clock.advance(550 * MILLIS_PER_SEC);
        gc.end_run(t());

        // Both deadlines active here; the LATER one (freeze) is reported.
        clock.advance(49 * MILLIS_PER_SEC + 999);
        assert_eq!(
            gc.try_begin(t()),
            Err(NotReady {
                reason: GlobalBlockReason::PostRunFreeze,
                retry_after_secs: 11,
            })
        );
        // Exactly at the global boundary the freeze alone still blocks.
        clock.advance(1);
        assert_eq!(
            gc.try_begin(t()),
            Err(NotReady {
                reason: GlobalBlockReason::PostRunFreeze,
                retry_after_secs: 10,
            })
        );

        // Freeze boundary pin: end + 60 s is the first permitted instant.
        clock.advance(10 * MILLIS_PER_SEC);
        assert_eq!(gc.try_begin(t()), Ok(()));

        // No real sleeps: the whole 20-minute story cost wall-clock noise.
        assert!(
            started.elapsed() < std::time::Duration::from_secs(2),
            "global-gate scenario must run on the virtual clock only"
        );
    }

    /// Labels feed skip-reason/receipt UIs verbatim (house style).
    #[test]
    fn global_block_reason_labels_match_vocabulary() {
        assert_eq!(GlobalBlockReason::GlobalWindow.label(), "GLOBAL_COOLDOWN");
        assert_eq!(GlobalBlockReason::PostRunFreeze.label(), "POST_RUN_FREEZE");
    }
}
