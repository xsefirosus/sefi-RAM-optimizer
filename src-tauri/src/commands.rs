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

use serde::Serialize;
use tauri::State;

use crate::clock::{Clock, SystemClock};
use crate::intelligence::pressure::{PressureRing, PressureSample};
use crate::monitor::history::HistoryStore;
use crate::optimize::engine::{SmartContext, SmartEngine, SmartOutcome};
use crate::optimize::{ManualRunOutcome, ManualRunner};
use crate::platform::SystemProvider;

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
#[tauri::command]
pub async fn optimize_manual(
    pids: Option<Vec<u32>>,
    runner: State<'_, Arc<ManualRunner>>,
    provider: State<'_, Arc<dyn SystemProvider>>,
) -> Result<ManualRunOutcome, String> {
    let runner = Arc::clone(&runner);
    let provider = Arc::clone(&provider);
    tauri::async_runtime::spawn_blocking(move || {
        optimize_manual_wire(
            &runner,
            provider.foreground_pid(),
            provider.user_idle_millis(),
            SystemClock.now_millis(),
            pids,
        )
    })
    .await
    .map_err(|err| format!("optimization task failed to complete: {err}"))?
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

/// `optimize_smart()` — one Smart Optimize pass.
///
/// Runs on a blocking thread for the same T+30 s reason as manual. The
/// pressure ring is cloned under its lock before the blocking hop so the
/// sampler can keep pushing without contention.
#[tauri::command]
pub async fn optimize_smart(
    engine: State<'_, Arc<SmartEngine>>,
    provider: State<'_, Arc<dyn SystemProvider>>,
    pressure_ring: State<'_, PressureRing>,
) -> Result<SmartOutcome, String> {
    let engine = Arc::clone(&engine);
    let provider = Arc::clone(&provider);
    let pressure_ring = Arc::clone(&pressure_ring);
    tauri::async_runtime::spawn_blocking(move || {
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
    .map_err(|err| format!("smart optimization task failed to complete: {err}"))?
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
}
