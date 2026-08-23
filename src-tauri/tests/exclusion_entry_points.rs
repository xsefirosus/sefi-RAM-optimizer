//! Entry-point exclusion enforcement (plan P3-T5, spec Sections 10 and 19).
//!
//! User exclusions must be respected EVERYWHERE a trim can be requested:
//! manual optimize, Smart Optimize, automatic runs, and the CLI. These tests
//! drive each named entry point through
//! [`sefiram_lib::optimize::evaluate_for_entry_point`] — the one shared
//! route — into the FULL `SafetyManager.evaluate` gate, with the REAL
//! JSON-file-backed [`ExclusionStore`](sefiram_lib::persistence::ExclusionStore)
//! wired behind the P3-T1 `ExclusionSet` seam. No test fakes the store; no
//! caller skips the gate.

use std::sync::Arc;

use sefiram_lib::intelligence::risk::RiskLevel;
use sefiram_lib::intelligence::thresholds::{SAFETY_MIN_IDLE_SECS, SAFETY_USER_ACTIVE_GRACE_SECS};
use sefiram_lib::optimize::safety::{
    CooldownTracker, DenyReason, ExclusionMode, OptimizeContext, RevertHistory, RiskSource,
    SafetyManager, Verdict,
};
use sefiram_lib::optimize::{evaluate_for_entry_point, EntryPoint};
use sefiram_lib::persistence::ExclusionStore;
use sefiram_lib::platform::types::ProcessSnapshot;

const MILLIS_PER_SEC: u64 = 1000;
const NOTES_PATH: &str = r"C:\Program Files\CoolNotes\coolnotes.exe";

// ── Fixtures ─────────────────────────────────────────────────────────────────

/// Fully inspectable, affirmatively ordinary background application (house
/// fixture shape): big old working set, near-zero CPU, resolvable path.
fn benign_snapshot() -> ProcessSnapshot {
    ProcessSnapshot {
        pid: 4242,
        name: "coolnotes.exe".into(),
        access_denied: false,
        executable_path: Some(NOTES_PATH.into()),
        cpu_percent: Some(0.5),
        working_set_bytes: Some(512 * 1024 * 1024),
        private_bytes: Some(256 * 1024 * 1024),
        commit_bytes: Some(300 * 1024 * 1024),
        peak_working_set_bytes: Some(600 * 1024 * 1024),
        paged_pool_bytes: Some(1024),
        nonpaged_pool_bytes: Some(512),
        page_fault_count: Some(10_000),
        thread_count: Some(12),
        handle_count: Some(400),
        start_time_ms: Some(0),
    }
}

/// Quiet machine: user away far past every grace, nothing foreground, age
/// exactly at the demonstrated-idle floor (inclusive edge passes).
fn clean_ctx() -> OptimizeContext {
    OptimizeContext::from_thresholds(SAFETY_MIN_IDLE_SECS * MILLIS_PER_SEC, None, u64::MAX)
}

struct FixedRisk(RiskLevel);
impl RiskSource for FixedRisk {
    fn classify(&self, _s: &ProcessSnapshot) -> RiskLevel {
        self.0
    }
}

struct FixedCooldown(bool);
impl CooldownTracker for FixedCooldown {
    fn in_cooldown(&self, _pid: u32, _start: Option<u64>, _now: u64) -> bool {
        self.0
    }
}

struct FixedReverts(bool);
impl RevertHistory for FixedReverts {
    fn recently_reverted(&self, _path: &str, _now: u64) -> bool {
        self.0
    }
}

/// Real gate over real persisted exclusions; only risk/cooldown/reverts are
/// canned because those stores belong to other slices' fixtures.
fn manager_with(exclusions: Arc<ExclusionStore>) -> SafetyManager {
    SafetyManager::new(
        Arc::new(FixedRisk(RiskLevel::LowRisk)),
        Arc::new(FixedCooldown(false)),
        exclusions,
        Arc::new(FixedReverts(false)),
    )
}

/// Unique temp-file path per call (parallel-test-safe house pattern).
fn temp_json(tag: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!(
        "sefiram_p3t5_entry_{tag}_{}_{}.json",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.subsec_nanos())
            .unwrap_or(0)
    ))
}

// ── Mandated: four entry points, four separate tests ────────────────────────

/// MANUAL: before any exclusion the target trims; after `NeverOptimize` is
/// set AND SefiRAM restarts (store reopened from disk), the same manual ask
/// is refused at the gate with EXCLUDED.
#[test]
fn manual_entry_point_honors_persisted_never_optimize_exclusion() {
    let path = temp_json("manual");
    let store = Arc::new(ExclusionStore::open(path.clone()).expect("open"));
    let mgr = manager_with(Arc::clone(&store));
    let snap = benign_snapshot();

    assert_eq!(
        evaluate_for_entry_point(&mgr, EntryPoint::Manual, &snap, &clean_ctx()),
        Verdict::Allow,
        "pre-exclusion manual trim is allowed"
    );

    store
        .set_mode(NOTES_PATH, ExclusionMode::NeverOptimize)
        .expect("set mode");
    assert!(
        std::fs::read_to_string(&path)
            .expect("raw read")
            .contains("neverOptimize"),
        "write-through before any restart"
    );

    // Restart story: a fresh store object reloaded from disk feeds a fresh
    // manager; the manual entry point still refuses.
    let reopened = Arc::new(ExclusionStore::open(path.clone()).expect("reopen"));
    let restarted_mgr = manager_with(reopened);
    assert_eq!(
        evaluate_for_entry_point(&restarted_mgr, EntryPoint::Manual, &snap, &clean_ctx()),
        Verdict::Deny(DenyReason::Excluded),
        "persisted NeverOptimize blocks manual optimization"
    );

    let _unused = std::fs::remove_file(&path);
}

/// SMART: an `AlwaysWhenIdle` process stays ELIGIBLE for smart optimization
/// while genuinely idle, and is NOT eligible when the user is active and the
/// process measurably busy — both directions through the full gate.
#[test]
fn smart_entry_point_always_when_idle_eligible_when_idle_blocked_when_busy() {
    let path = temp_json("smart");
    let store = Arc::new(ExclusionStore::open(path.clone()).expect("open"));
    store
        .set_mode(
            r"C:\Program Files\CoolNotes\coolnotes.exe",
            ExclusionMode::AlwaysWhenIdle,
        )
        .expect("set idle-only");
    let mgr = manager_with(Arc::clone(&store));
    let snap = benign_snapshot();

    // Direction 1 — eligible when idle: user away far past the grace window,
    // process near-zero CPU → the gate allows the smart-engine trim.
    assert_eq!(
        evaluate_for_entry_point(&mgr, EntryPoint::Smart, &snap, &clean_ctx()),
        Verdict::Allow,
        "idle AlwaysWhenIdle target stays eligible"
    );

    // Direction 2 — blocked while busy: input within the grace window AND
    // measurably busy CPU → UserActive fires inside the shared gate.
    let busy_ctx = OptimizeContext::from_thresholds(
        SAFETY_MIN_IDLE_SECS * MILLIS_PER_SEC,
        None,
        SAFETY_USER_ACTIVE_GRACE_SECS * MILLIS_PER_SEC - 1,
    );
    let mut busy = snap.clone();
    busy.cpu_percent = Some(42.0);
    assert_eq!(
        evaluate_for_entry_point(&mgr, EntryPoint::Smart, &busy, &busy_ctx),
        Verdict::Deny(DenyReason::UserActive),
        "busy AlwaysWhenIdle target is not eligible"
    );

    // And the mode itself never hard-blocks: same busy CONTEXT against the
    // idle-CPU snapshot still allows (the click alone is not a denial).
    assert_eq!(
        evaluate_for_entry_point(&mgr, EntryPoint::Smart, &snap, &busy_ctx),
        Verdict::Allow,
        "AlwaysWhenIdle never blanket-denies at the gate"
    );

    let _unused = std::fs::remove_file(&path);
}

/// AUTO: scheduled runs consult the same persisted exclusions — allowed
/// before the row exists, EXCLUDED immediately after it is set in the SAME
/// long-running process (no restart needed for live enforcement).
#[test]
fn auto_entry_point_honors_persisted_exclusion_live_without_restart() {
    let path = temp_json("auto");
    let store = Arc::new(ExclusionStore::open(path.clone()).expect("open"));
    let mgr = manager_with(Arc::clone(&store));
    let snap = benign_snapshot();

    assert_eq!(
        evaluate_for_entry_point(&mgr, EntryPoint::Auto, &snap, &clean_ctx()),
        Verdict::Allow,
        "auto run proceeds before any exclusion"
    );

    store
        .set_mode(NOTES_PATH, ExclusionMode::NeverOptimize)
        .expect("set mode");

    assert_eq!(
        evaluate_for_entry_point(&mgr, EntryPoint::Auto, &snap, &clean_ctx()),
        Verdict::Deny(DenyReason::Excluded),
        "the next scheduled run sees the new exclusion"
    );

    let _unused = std::fs::remove_file(&path);
}

/// CLI: the command-line caller shares the GUI's single route, and path
/// matching is CASE-INSENSITIVE end to end — the exclusion is recorded in a
/// different casing than the snapshot's path reports.
#[test]
fn cli_entry_point_matches_exclusion_path_case_insensitively() {
    let path = temp_json("cli");
    let store = Arc::new(ExclusionStore::open(path.clone()).expect("open"));
    let mgr = manager_with(Arc::clone(&store));
    let snap = benign_snapshot();

    assert_eq!(
        evaluate_for_entry_point(&mgr, EntryPoint::Cli, &snap, &clean_ctx()),
        Verdict::Allow,
        "CLI trim proceeds pre-exclusion"
    );

    store
        .set_mode(
            r"c:\PROGRAM files\coolNOTES\COOLnotes.exe",
            ExclusionMode::NeverOptimize,
        )
        .expect("set mode in different casing");

    assert_eq!(
        evaluate_for_entry_point(&mgr, EntryPoint::Cli, &snap, &clean_ctx()),
        Verdict::Deny(DenyReason::Excluded),
        "path-keyed match is case-insensitive on Windows conventions"
    );

    // A different binary is untouched by that row even under the same entry.
    let mut sibling = snap.clone();
    sibling.executable_path = Some(r"C:\Program Files\Other\other.exe".into());
    sibling.name = "other.exe".into();
    assert_eq!(
        evaluate_for_entry_point(&mgr, EntryPoint::Cli, &sibling, &clean_ctx()),
        Verdict::Allow,
        "exclusion is path-scoped, never name- or global-scoped"
    );

    let _unused = std::fs::remove_file(&path);
}

// ── Mandated: Ignore semantics ───────────────────────────────────────────────

/// IGNORE hides from enumerate views via the store's filter helper AND still
/// blocks optimization at the gate — visibility and safety are independent.
#[test]
fn ignore_mode_filters_enumerate_views_but_still_blocks_optimization() {
    let path = temp_json("ignore");
    let store = Arc::new(ExclusionStore::open(path.clone()).expect("open"));
    store
        .set_mode(NOTES_PATH, ExclusionMode::Ignore)
        .expect("hide+block");
    let mgr = manager_with(Arc::clone(&store));

    // Optimization side: Ignore is a blocking mode at the single gate.
    let snap = benign_snapshot();
    assert_eq!(
        evaluate_for_entry_point(&mgr, EntryPoint::Manual, &snap, &clean_ctx()),
        Verdict::Deny(DenyReason::Excluded),
        "Ignore rows are never optimized either"
    );

    // Enumeration side: the row disappears from list views…
    let visible = store.filter_visible(vec![snap]);
    assert!(visible.is_empty(), "Ignore filters the enumerate view");

    // …while unrelated rows survive the very same filter.
    let mut kept = benign_snapshot();
    kept.pid = 9;
    kept.executable_path = Some(r"C:\Program Files\Other\other.exe".into());
    let visible = store.filter_visible(vec![benign_snapshot(), kept]);
    assert_eq!(visible.len(), 1);
    assert_eq!(visible[0].pid, 9);

    let _unused = std::fs::remove_file(&path);
}
