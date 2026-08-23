//! Persisted user exclusions (plan P3-T5, spec Section 19).
//!
//! [`ExclusionStore`] is the durable home of user-configured exclusions and
//! implements the P3-T1 [`ExclusionSet`] seam so
//! [`SafetyManager`](crate::optimize::SafetyManager) stage 6 consults it
//! directly — enforcement stays *inside* the gate, never at call sites, per
//! spec Section 19 ("so no code path can forget them").
//!
//! # Matching keys on PATH, not name (spec Section 19)
//!
//! The canonical key is the full executable path, never the image name or
//! PID: names are spoofable and PIDs are ephemeral. A row whose snapshot has
//! no resolvable path simply cannot match (the gate already pins that); it
//! is likewise always kept by [`ExclusionStore::filter_visible`] — honest
//! absence of evidence never becomes a hidden row.
//!
//! # Windows case-insensitivity (documented handling)
//!
//! The Win32 path namespace is case-insensitive on default NTFS volumes, so
//! `C:\Apps\Tool.exe`, `c:\apps\tool.exe` and `C:\APPS\TOOL.EXE` are ONE
//! exclusion. Keys are folded once — `trim()` + Unicode-aware lowercase —
//! at every write AND read, so lookups cannot miss across caller casing.
//! The user-entered spelling is preserved verbatim beside the mode for list
//! UIs; the latest write owns both. `sefi:` ceiling — Rust's `to_lowercase`
//! approximates NTFS uppercase-table folding (Turkish İ, ß edge cases), and
//! per-volume case-sensitivity flags are ignored; upgrade path is a
//! `CompareStringOrdinal`-based comparator behind this one function.
//!
//! # Durability contract
//!
//! Mirrors [`crate::optimize::analyzer::JsonFileRevertHistory`] and
//! [`crate::optimize::cooldown::JsonFileCooldownTracker`]: injected
//! `PathBuf`, write-through on every mutation (whole-file rewrite; the set
//! is user-authored and tiny — `sefi:` ceiling, tmp+rename atomic replace is
//! the upgrade path), missing file starts empty, and an unparsable file —
//! garbage, wrong shape, or an unknown mode string — fails **loudly**
//! ([`ExclusionStoreError::Corrupt`]). Silently resetting would re-enable
//! optimization the user explicitly forbade; that failure must surface.
//!
//! Unlike cooldown/revert stores there is deliberately **no TTL**: an
//! exclusion expresses standing user intent and never expires on its own.
//!
//! # CRUD for later UI
//!
//! [`ExclusionStore::set_mode`] / [`ExclusionStore::remove`] /
//! [`ExclusionStore::list`] are the mutation and listing surface the settings
//! UI wires onto in its own task; [`ExclusionStore::mode_of`] answers single
//! queries and backstops the seam impl. [`ExclusionStore::filter_visible`]
//! applies `Ignore` visibility (hide from enumerate views) while leaving
//! `NeverOptimize` rows visible — only `Ignore` hides a row, and hiding a
//! row never weakens gate blocking (both modes block optimization).

use std::collections::BTreeMap;
use std::path::PathBuf;

use parking_lot::Mutex as ParkingMutex;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::optimize::safety::{ExclusionMode, ExclusionSet};
use crate::platform::types::ProcessSnapshot;

// ── Errors ───────────────────────────────────────────────────────────────────

/// Persistence-layer failure taxonomy (house shape: Io / Serialize / Corrupt
/// plus one trust-boundary rejection).
#[derive(Debug, Error)]
pub enum ExclusionStoreError {
    /// Filesystem I/O failed.
    #[error("exclusion store io failed: {0}")]
    Io(#[from] std::io::Error),
    /// Serialization of the store contents failed.
    #[error("exclusion store serialization failed: {0}")]
    Serialize(#[from] serde_json::Error),
    /// An existing store file could not be parsed into the known schema —
    /// fail loudly instead of silently discarding user exclusions
    /// (history.rs precedent).
    #[error("exclusion store file unreadable: {0}")]
    Corrupt(String),
    /// Caller submitted a blank executable path; nothing meaningful can be
    /// excluded by it (pathless rows can never match anyway).
    #[error("exclusion path must not be blank")]
    InvalidPath,
}

// ── Wire schema ──────────────────────────────────────────────────────────────

/// On-disk shape of one exclusion. JSON layout of the file:
/// `{ "<folded path>": { "path": "<user spelling>", "mode": "<wire>" }, … }`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct StoredExclusionWire {
    /// Path exactly as last written by the user/UI (display fidelity).
    path: String,
    /// Wire name of the mode; unknown strings fail Corrupt on load.
    mode: String,
}

/// Wire-name mapping lives HERE rather than as serde derives on
/// [`ExclusionMode`] so `optimize::safety` stays the single definition site
/// of the mode vocabulary and persistence owns only its encoding.
fn mode_to_wire(mode: ExclusionMode) -> &'static str {
    match mode {
        ExclusionMode::NeverOptimize => "neverOptimize",
        ExclusionMode::AlwaysWhenIdle => "alwaysWhenIdle",
        ExclusionMode::Ignore => "ignore",
    }
}

/// Inverse of [`mode_to_wire`]; `None` = unknown string → Corrupt on load.
fn mode_from_wire(wire: &str) -> Option<ExclusionMode> {
    match wire {
        "neverOptimize" => Some(ExclusionMode::NeverOptimize),
        "alwaysWhenIdle" => Some(ExclusionMode::AlwaysWhenIdle),
        "ignore" => Some(ExclusionMode::Ignore),
        _ => None,
    }
}

/// In-memory row (validated): display path + typed mode.
#[derive(Debug, Clone, PartialEq, Eq)]
struct StoredExclusion {
    path: String,
    mode: ExclusionMode,
}

/// Folded path → row. `BTreeMap` so `list()` order is deterministic by
/// construction (stable UI ordering) with no sort step to forget.
type ExclusionMap = BTreeMap<String, StoredExclusion>;

/// Fold an executable path to its storage/lookup key (see the module docs
/// for the Windows case-insensitivity rationale and upgrade ceiling).
fn fold_key(exe_path: &str) -> String {
    exe_path.trim().to_lowercase()
}

// ── Public row type ──────────────────────────────────────────────────────────

/// One user exclusion as surfaced to list UIs (settings view, later task).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExclusionEntry {
    /// Path exactly as the user entered it (latest spelling wins).
    pub path: String,
    /// How this path is treated (spec Section 19 modes).
    pub mode: ExclusionMode,
}

// ── The store ────────────────────────────────────────────────────────────────

/// Durable exclusion store keyed by case-insensitive executable path.
///
/// One instance serves every role: the gate's [`ExclusionSet`] seam (via
/// `Arc<dyn ExclusionSet>`), the engine's candidate filtering, and the UI's
/// CRUD — all sharing one locked map, so a settings change takes effect on
/// the very next `evaluate` in the same process (no restart, no copy).
#[derive(Debug)]
pub struct ExclusionStore {
    path: PathBuf,
    entries: ParkingMutex<ExclusionMap>,
}

impl ExclusionStore {
    /// Open (or lazily create) the exclusion file at `path`.
    ///
    /// A missing file starts empty (fresh install); an unparsable one fails
    /// loudly — never silently forget what the user forbade. Callers own
    /// creating parent directories (lib.rs setup does for the app-data dir).
    ///
    /// # Errors
    /// [`ExclusionStoreError::Io`] when the file exists but cannot be read;
    /// [`ExclusionStoreError::Corrupt`] when its contents do not parse into
    /// the expected schema (including unknown mode strings).
    pub fn open(path: PathBuf) -> Result<Self, ExclusionStoreError> {
        match std::fs::read_to_string(&path) {
            Ok(text) => {
                let raw: BTreeMap<String, StoredExclusionWire> = serde_json::from_str(&text)
                    .map_err(|err| ExclusionStoreError::Corrupt(err.to_string()))?;
                let mut entries = ExclusionMap::new();
                for (key, wire) in raw {
                    let mode = mode_from_wire(&wire.mode).ok_or_else(|| {
                        ExclusionStoreError::Corrupt(format!(
                            "unknown exclusion mode {:?} for key {:?}",
                            wire.mode, key
                        ))
                    })?;
                    entries.insert(
                        key,
                        StoredExclusion {
                            path: wire.path,
                            mode,
                        },
                    );
                }
                Ok(Self {
                    path,
                    entries: ParkingMutex::new(entries),
                })
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(Self {
                path,
                entries: ParkingMutex::new(BTreeMap::new()),
            }),
            Err(err) => Err(err.into()),
        }
    }

    /// Set (insert or overwrite) the mode for `exe_path`.
    ///
    /// Overwrites by folded key: re-setting the same path under different
    /// casing replaces the row, and the LATEST spelling + mode win. Blank or
    /// whitespace-only paths are rejected at this trust boundary.
    /// Write-through: the file reflects the change before this call returns.
    ///
    /// # Errors
    /// [`ExclusionStoreError::InvalidPath`] for blank paths;
    /// [`ExclusionStoreError`] passthrough when the durable write fails —
    /// callers must not claim an exclusion took effect if it did not persist.
    pub fn set_mode(&self, exe_path: &str, mode: ExclusionMode) -> Result<(), ExclusionStoreError> {
        let trimmed = exe_path.trim();
        if trimmed.is_empty() {
            return Err(ExclusionStoreError::InvalidPath);
        }
        let wire = {
            let mut entries = self.entries.lock();
            entries.insert(
                fold_key(trimmed),
                StoredExclusion {
                    path: trimmed.to_owned(),
                    mode,
                },
            );
            wire_view(&entries)
        };
        self.persist(&wire)
    }

    /// Remove the exclusion for `exe_path` (any casing). Returns whether a
    /// row was removed; removing an absent path writes nothing.
    ///
    /// # Errors
    /// [`ExclusionStoreError`] when the durable write following an actual
    /// removal fails.
    pub fn remove(&self, exe_path: &str) -> Result<bool, ExclusionStoreError> {
        let removed = {
            let mut entries = self.entries.lock();
            let removed = entries.remove(&fold_key(exe_path)).is_some();
            (removed, removed.then(|| wire_view(&entries)))
        };
        match removed.1 {
            Some(wire) => self.persist(&wire).map(|_| true),
            None => Ok(false),
        }
    }

    /// All exclusions, deterministically ordered by folded path (the map IS
    /// ordered), original spellings preserved for display.
    #[must_use]
    pub fn list(&self) -> Vec<ExclusionEntry> {
        self.entries
            .lock()
            .values()
            .map(|row| ExclusionEntry {
                path: row.path.clone(),
                mode: row.mode,
            })
            .collect()
    }

    /// The configured mode for `exe_path` (any casing), if any.
    #[must_use]
    pub fn mode_of(&self, exe_path: &str) -> Option<ExclusionMode> {
        self.entries
            .lock()
            .get(&fold_key(exe_path))
            .map(|row| row.mode)
    }

    /// Visibility filter for enumerate views: drop rows whose executable
    /// path carries mode [`ExclusionMode::Ignore`]; keep everything else —
    /// including `NeverOptimize` rows (they hide optimization, not the row)
    /// and pathless rows (a path key cannot match them, so they must stay
    /// visible rather than silently vanish). Input order among kept rows is
    /// preserved.
    #[must_use]
    pub fn filter_visible(&self, snapshots: Vec<ProcessSnapshot>) -> Vec<ProcessSnapshot> {
        let entries = self.entries.lock();
        snapshots
            .into_iter()
            .filter(|snapshot| {
                snapshot
                    .executable_path
                    .as_deref()
                    .and_then(|exe| entries.get(&fold_key(exe)))
                    .map(|row| row.mode != ExclusionMode::Ignore)
                    .unwrap_or(true)
            })
            .collect()
    }

    /// Rewrite the file from current state. Lock dropped first so readers
    /// never queue behind disk I/O (analyzer/cooldown precedent).
    fn persist(
        &self,
        wire: &BTreeMap<String, StoredExclusionWire>,
    ) -> Result<(), ExclusionStoreError> {
        let text = serde_json::to_string_pretty(wire)?;
        std::fs::write(&self.path, text)?;
        Ok(())
    }
}

/// Snapshot the live map into its wire shape (called under the lock; cheap
/// clone of user-authored data).
fn wire_view(entries: &ExclusionMap) -> BTreeMap<String, StoredExclusionWire> {
    entries
        .iter()
        .map(|(key, row)| {
            (
                key.clone(),
                StoredExclusionWire {
                    path: row.path.clone(),
                    mode: mode_to_wire(row.mode).to_owned(),
                },
            )
        })
        .collect()
}

impl ExclusionSet for ExclusionStore {
    /// Gate-seam view (spec Section 19): resolve the snapshot's executable
    /// path against the folded keys. Case-insensitive per the module docs;
    /// unmatched → `None` → stage 6 passes through to later stages.
    fn matches(&self, exe_path: &str) -> Option<ExclusionMode> {
        self.mode_of(exe_path)
    }
}

// ── Tests ────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    const NOTES_PATH: &str = r"C:\Program Files\CoolNotes\notes.exe";

    /// Unique temp-file path per call (parallel-test-safe house pattern:
    /// pid + subsec-nanos suffix), matching cooldown.rs/analyzer.rs.
    fn temp_json(tag: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "sefiram_p3t5_{tag}_{}_{}.json",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.subsec_nanos())
                .unwrap_or(0)
        ))
    }

    // ── Wire schema + roundtrip ─────────────────────────────────────────────

    /// The file stores folded path keys with mode wire names; a reopen from
    /// disk restores every mode AND preserves the user's spelling.
    #[test]
    fn wire_schema_roundtrip_reopen_restores_modes_and_spellings() {
        let path = temp_json("roundtrip");
        let store = ExclusionStore::open(path.clone()).expect("fresh open");
        store
            .set_mode(NOTES_PATH, ExclusionMode::NeverOptimize)
            .expect("set never");
        store
            .set_mode(r"C:\apps\idle.exe", ExclusionMode::AlwaysWhenIdle)
            .expect("set idle");
        drop(store);

        let raw = std::fs::read_to_string(&path).expect("raw read");
        assert!(raw.contains("neverOptimize"), "wire name on disk: {raw}");
        assert!(raw.contains("alwaysWhenIdle"), "{raw}");
        // Backslashes are JSON-escaped on disk, so assert on a literal-free
        // fragment of the user's spelling; full fidelity is pinned by the
        // reopened list comparison below.
        assert!(raw.contains("CoolNotes"), "user spelling preserved: {raw}");
        assert!(
            raw.contains(r"c:\\program files\\coolnotes\\notes.exe"),
            "folded key stored: {raw}"
        );

        let reopened = ExclusionStore::open(path.clone()).expect("reopen");
        assert_eq!(
            reopened.mode_of(NOTES_PATH),
            Some(ExclusionMode::NeverOptimize)
        );
        assert_eq!(
            reopened.mode_of(r"c:\APPS\IDLE.exe"),
            Some(ExclusionMode::AlwaysWhenIdle),
            "folded lookup across restart"
        );
        let listed = reopened.list();
        assert_eq!(
            listed,
            vec![
                ExclusionEntry {
                    path: r"C:\apps\idle.exe".into(),
                    mode: ExclusionMode::AlwaysWhenIdle,
                },
                ExclusionEntry {
                    path: NOTES_PATH.into(),
                    mode: ExclusionMode::NeverOptimize,
                },
            ],
            "sorted by folded key, original spelling surfaced"
        );

        let _unused = std::fs::remove_file(&path);
    }

    // ── Loud corrupt failure ────────────────────────────────────────────────

    /// Garbage, wrong shape, or an unknown mode string must fail loudly —
    /// silently dropping user exclusions would over-optimize in secret.
    #[test]
    fn corrupt_or_unknown_mode_fails_loud() {
        let path = temp_json("corrupt");

        for (label, body) in [
            ("garbage", "{{{not json".to_string()),
            ("wrong shape", "[1,2,3]".to_string()),
            (
                "unknown mode",
                format!(
                    r#"{{"{}": {{"path": "{}", "mode": "sometimes"}}}}"#,
                    NOTES_PATH.to_lowercase(),
                    NOTES_PATH
                ),
            ),
        ] {
            std::fs::write(&path, body).expect("seed");
            match ExclusionStore::open(path.clone()) {
                Err(ExclusionStoreError::Corrupt(_)) => {}
                other => panic!("{label} must fail Corrupt, got {other:?}"),
            }
        }

        let _unused = std::fs::remove_file(&path);
    }

    // ── Missing file + write-through ────────────────────────────────────────

    /// Missing file starts empty; the first mutation lands on disk BEFORE
    /// the call returns (write-through contract).
    #[test]
    fn missing_file_starts_empty_then_set_mode_writes_through_to_disk() {
        let path = temp_json("writethrough");
        assert!(!path.exists(), "fresh fixture must not pre-exist");

        let store = ExclusionStore::open(path.clone()).expect("open missing");
        assert_eq!(store.mode_of(NOTES_PATH), None);
        assert!(store.list().is_empty());

        store
            .set_mode(NOTES_PATH, ExclusionMode::Ignore)
            .expect("set");
        let raw = std::fs::read_to_string(&path).expect("durable already");
        assert!(
            raw.contains(r#""ignore""#),
            "write-through before return: {raw}"
        );

        let _unused = std::fs::remove_file(&path);
    }

    // ── CRUD semantics ──────────────────────────────────────────────────────

    /// Overwrite by folded key (latest wins, latest spelling displayed),
    /// remove via any casing, honest bool results, deterministic list order,
    /// blank paths rejected at the boundary.
    #[test]
    fn crud_overwrite_remove_list_sorted_blank_rejected() {
        let store = ExclusionStore::open(temp_json("crud")).expect("open");

        store
            .set_mode(r"C:\Apps\Tool.exe", ExclusionMode::NeverOptimize)
            .expect("first set");
        store
            .set_mode(r"c:\APPS\tool.EXE", ExclusionMode::Ignore)
            .expect("overwrite different casing");
        let listed = store.list();
        assert_eq!(listed.len(), 1, "same folded key = one row");
        assert_eq!(listed[0].mode, ExclusionMode::Ignore, "latest mode wins");
        assert_eq!(
            listed[0].path, r"c:\APPS\tool.EXE",
            "latest spelling displayed"
        );

        assert!(store.remove(r"C:\APPS\TOOL.exe").expect("remove"));
        assert!(!store.remove(r"C:\APPS\TOOL.exe").expect("re-remove"));
        assert_eq!(store.mode_of(r"C:\Apps\Tool.exe"), None);

        for (name, p) in [
            ("zeta", r"C:\z.exe"),
            ("alpha", r"C:\a.exe"),
            ("mid", r"C:\m.exe"),
        ] {
            store
                .set_mode(p, ExclusionMode::AlwaysWhenIdle)
                .unwrap_or_else(|e| panic!("set {name}: {e:?}"));
        }
        let order: Vec<String> = store.list().into_iter().map(|e| e.path).collect();
        assert_eq!(
            order,
            vec![r"C:\a.exe", r"C:\m.exe", r"C:\z.exe"],
            "list sorted by folded key for stable UI ordering"
        );

        assert!(
            matches!(
                store.set_mode("", ExclusionMode::Ignore),
                Err(ExclusionStoreError::InvalidPath)
            ),
            "blank path rejected at the boundary"
        );
        assert!(
            matches!(
                store.set_mode("   ", ExclusionMode::NeverOptimize),
                Err(ExclusionStoreError::InvalidPath)
            ),
            "whitespace-only path rejected at the boundary"
        );
    }

    // ── Ignore visibility semantics ─────────────────────────────────────────

    /// Only `Ignore` rows vanish from enumerate views. `NeverOptimize` stays
    /// visible (it hides optimization, not the row); pathless rows cannot
    /// match a path key and stay visible too.
    #[test]
    fn filter_visible_drops_only_ignore_rows() {
        let store = ExclusionStore::open(temp_json("filter")).expect("open");
        store
            .set_mode(r"C:\app\hidden.exe", ExclusionMode::Ignore)
            .expect("hide");
        store
            .set_mode(r"C:\app\blocked.exe", ExclusionMode::NeverOptimize)
            .expect("block-but-visible");

        fn row(pid: u32, exe: Option<&str>) -> ProcessSnapshot {
            ProcessSnapshot {
                pid,
                name: format!("row{pid}.exe"),
                access_denied: false,
                executable_path: exe.map(Into::into),
                cpu_percent: None,
                working_set_bytes: None,
                private_bytes: None,
                commit_bytes: None,
                peak_working_set_bytes: None,
                paged_pool_bytes: None,
                nonpaged_pool_bytes: None,
                page_fault_count: None,
                thread_count: None,
                handle_count: None,
                start_time_ms: None,
            }
        }

        let rows = vec![
            row(1, Some(r"C:\APP\HIDDEN.exe")),
            row(2, Some(r"C:\app\blocked.exe")),
            row(3, Some(r"C:\app\other.exe")),
            row(4, None),
        ];
        let kept = store.filter_visible(rows);
        let pids: Vec<u32> = kept.iter().map(|r| r.pid).collect();
        assert_eq!(
            pids,
            vec![2, 3, 4],
            "Ignore filtered by PATH; blocked-but-visible and pathless stay"
        );
    }

    // ── P3-T1 seam shape ────────────────────────────────────────────────────

    /// Consumed exactly as SafetyManager does: one Arc<dyn ExclusionSet>,
    /// case/whitespace-insensitive resolution, unknown → None.
    #[test]
    fn exclusion_set_seam_dyn_matches_case_insensitively() {
        let store = ExclusionStore::open(temp_json("seam")).expect("open");
        store
            .set_mode(NOTES_PATH, ExclusionMode::NeverOptimize)
            .expect("set");
        let seam: Arc<dyn ExclusionSet> = Arc::new(store);

        assert_eq!(seam.matches(NOTES_PATH), Some(ExclusionMode::NeverOptimize));
        assert_eq!(
            seam.matches(r"c:\program files\coolnotes\NOTES.EXE"),
            Some(ExclusionMode::NeverOptimize)
        );
        assert_eq!(seam.matches(r"C:\elsewhere\notes.exe"), None);
    }
}
