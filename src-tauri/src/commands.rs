//! Tauri command layer for the history chart (plan P2-T7).
//!
//! A thin, read-only bridge from the frontend into the three-tier
//! [`HistoryStore`] managed state. The wire shape is deliberately minimal —
//! exactly what the uPlot series need (window **mean** per metric, in bytes,
//! epoch-ms timestamps) — and camelCase to mirror `src/lib/history.ts` 1:1.
//!
//! Errors cross the seam as plain strings (`Result<_, String>`); the frontend
//! renders them via a `role="alert"` line and never guesses.

use std::sync::Arc;

use serde::Serialize;
use tauri::State;

use crate::monitor::history::HistoryStore;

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
}
