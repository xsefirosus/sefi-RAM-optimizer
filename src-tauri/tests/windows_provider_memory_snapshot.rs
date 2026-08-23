//! Real-host verification of plan P1-T5: `WindowsProvider::memory_snapshot`
//! against the live Windows installation (runs on THIS Windows build host;
//! headless — no GUI is launched anywhere here).
//!
//! The plan's parity target is Task Manager; the automated proxies are the
//! identities Task Manager itself displays: `In use = Total − Available`,
//! a commit charge never above its limit, and nonzero kernel pools.
#![cfg(windows)]

use std::sync::Arc;

use sefiram_lib::platform::types::MemorySnapshot;
use sefiram_lib::platform::{SystemProvider, WindowsProvider};

/// Shared fixture: one provider behind the trait-object seam later phases
/// will actually consume (`Arc<dyn SystemProvider>` app state, P0-T2).
fn provider() -> Arc<dyn SystemProvider> {
    Arc::new(WindowsProvider::new())
}

fn snapshot() -> MemorySnapshot {
    provider()
        .memory_snapshot()
        .expect("memory_snapshot must succeed on this Windows host")
}

#[test]
fn memory_snapshot_works_through_dyn_trait_object() {
    // The seam itself: consumers depend on `dyn SystemProvider`, so the
    // contract must hold through the trait object, not just the concrete type.
    let snap = snapshot();
    assert!(
        snap.total_physical_bytes > 0,
        "a running host always reports total physical RAM"
    );
}

#[test]
fn available_is_strictly_positive_and_at_most_total() {
    let snap = snapshot();
    assert!(
        snap.available_physical_bytes > 0,
        "Windows keeps some memory available to processes at all times"
    );
    assert!(
        snap.available_physical_bytes <= snap.total_physical_bytes,
        "available ({}) cannot exceed total ({})",
        snap.available_physical_bytes,
        snap.total_physical_bytes
    );
}

#[test]
fn used_equals_total_minus_available_exactly() {
    // The documented identity the UI will display (Task Manager parity):
    // In use = Total − Available, with no rounding or estimation.
    let snap = snapshot();
    assert_eq!(
        snap.used_physical_bytes,
        snap.total_physical_bytes - snap.available_physical_bytes,
        "used must be the exact identity, not an independent reading"
    );
}

#[test]
fn commit_charge_never_exceeds_limit_on_healthy_host() {
    let snap = snapshot();
    assert!(
        snap.commit_limit_bytes > 0,
        "commit limit covers at least the physical RAM on any booted host"
    );
    // Healthy-box escape: this assert assumes Windows is not in commit
    // starvation (charge > limit cannot persist while the OS runs normally).
    // If it ever fires, cross-check Task Manager's Committed pair first;
    // only then suspect the ullTotalPageFile/ullAvailPageFile mapping.
    assert!(
        snap.commit_usage_bytes <= snap.commit_limit_bytes,
        "commit charge ({}) exceeds its own limit ({})",
        snap.commit_usage_bytes,
        snap.commit_limit_bytes
    );
    match snap.commit_percentage {
        Some(pct) => {
            let expected = snap.commit_usage_bytes as f64 * 100.0 / snap.commit_limit_bytes as f64;
            let tolerance = expected.abs() * 1e-9 + 1e-9;
            assert!(
                (pct - expected).abs() <= tolerance,
                "percentage {pct} must equal usage/limit ratio {expected}"
            );
            assert!(
                (0.0..=100.0).contains(&pct),
                "charge ≤ limit implies a percentage within [0, 100], got {pct}"
            );
        }
        None => panic!("a nonzero commit limit must yield a percentage"),
    }
}

#[test]
fn pool_figures_are_populated_positive_and_below_total() {
    let snap = snapshot();
    for (label, value) in [
        ("pagedPoolBytes", snap.paged_pool_bytes),
        ("nonpagedPoolBytes", snap.nonpaged_pool_bytes),
        ("systemCacheBytes", snap.system_cache_bytes),
    ] {
        // GetPerformanceInfo always reports resident kernel pools and the
        // file cache on a live system; None would mean we skipped the API.
        let bytes = match value {
            Some(bytes) => bytes,
            None => panic!("{label} must be populated by GetPerformanceInfo"),
        };
        assert!(bytes > 0, "{label} is never zero on a running system");
        // Units-bug ceiling: a pages-vs-bytes slip inflates by the page
        // factor (≥ 4096×) and blows far past physical RAM; resident bytes
        // can never exceed it.
        assert!(
            bytes < snap.total_physical_bytes,
            "{label} ({bytes}) cannot reach total physical RAM ({})",
            snap.total_physical_bytes
        );
    }
}

#[test]
fn consecutive_snapshots_hold_totals_and_bound_available_drift() {
    let first = snapshot();
    let second = snapshot();

    assert_eq!(
        first.total_physical_bytes, second.total_physical_bytes,
        "installed RAM cannot change between two back-to-back samples"
    );

    // Generous drift ceiling justification: the samples execute microseconds
    // apart, but concurrent processes may allocate or free large ranges in
    // between. max(total/8, 512 MiB) tolerates any realistic burst while
    // still catching the defects these asserts exist for — swapped fields or
    // a pages-vs-bytes unit slip diverge by whole-GiB multiples or sign.
    let drift_ceiling = std::cmp::max(first.total_physical_bytes / 8, 512 * 1024 * 1024);
    let drifted = first
        .available_physical_bytes
        .abs_diff(second.available_physical_bytes);
    assert!(
        drifted <= drift_ceiling,
        "availability moved {drifted} bytes between adjacent samples \
         (ceiling {drift_ceiling})"
    );
}

#[test]
fn pdh_backed_and_list_metrics_stay_none_until_p2_t2() {
    // Pins the honest-absence boundary of this slice: these fields have no
    // documented single-call source yet (PDH counters arrive in plan P2-T2;
    // list data needs undocumented NtQuerySystemInformation, forbidden).
    let snap = snapshot();
    assert_eq!(snap.free_physical_bytes, None, "needs forbidden NT APIs");
    assert_eq!(snap.active_bytes, None);
    assert_eq!(snap.standby_bytes, None);
    assert_eq!(snap.modified_bytes, None);
    assert_eq!(snap.zeroed_bytes, None);
    assert_eq!(snap.pagefile_usage_percentage, None);
    assert_eq!(snap.page_faults_per_sec, None);
    assert_eq!(snap.hard_page_faults_per_sec, None);
}

#[test]
fn serialized_snapshot_carries_no_negative_number_anywhere() {
    // Wire-level guard: unsigned integers are negative-proof at the type
    // level, but f64 fields (and any future field) flow through serde — so
    // the check walks the actual JSON that crosses the platform seam.
    fn walk(value: &serde_json::Value, path: &str) {
        match value {
            serde_json::Value::Number(number) => {
                let magnitude = match number.as_f64() {
                    Some(magnitude) if magnitude.is_finite() => magnitude,
                    _ => panic!("non-finite number at {path}: {number}"),
                };
                assert!(magnitude >= 0.0, "negative metric at {path}: {number}");
            }
            serde_json::Value::Object(map) => {
                for (key, child) in map {
                    walk(child, &format!("{path}.{key}"));
                }
            }
            serde_json::Value::Array(items) => {
                for (index, child) in items.iter().enumerate() {
                    walk(child, &format!("{path}[{index}]"));
                }
            }
            _ => {}
        }
    }

    let json = serde_json::to_value(snapshot()).expect("snapshot must serialize");
    walk(&json, "$");
}
