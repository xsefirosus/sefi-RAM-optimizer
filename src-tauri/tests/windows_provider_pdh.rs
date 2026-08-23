//! Real-host verification of plan P2-T2: PDH performance counters feeding
//! `WindowsProvider::memory_snapshot` (runs on THIS Windows build host;
//! headless — no GUI is launched anywhere here).
//!
//! Counters under contract (plan P2-T2):
//! - `Memory\Page Faults/sec`            → `page_faults_per_sec`      (rate)
//! - `Memory\Pages Input/sec`            → `hard_page_faults_per_sec` (rate)
//! - `Memory\Standby Cache * Bytes`      → `standby_bytes` (sum of Core +
//!   Normal Priority + Reserve; populated only when ALL THREE are readable)
//! - `Paging File(_Total)\% Usage`       → `pagefile_usage_percentage`
//!
//! Degradation contract: a counter the host refuses (missing, localized away,
//! PDH service broken) leaves its field `None` — the snapshot itself still
//! succeeds. Fields with NO documented source (`free_physical_bytes`,
//! `active_bytes`, `modified_bytes`, `zeroed_bytes`) stay `None` forever.
//!
//! SEAMS UNDER TEST (pre-agreed checkpoint, plan P2-T2):
//! S1 module seam  `platform::windows::pdh` — RAII query, locale fallback,
//!                 graceful per-counter unavailability, never panics.
//! S2 provider seam `WindowsProvider::memory_snapshot` — populates the four
//!                 fields above through the session, degrades honestly.
//! S3 wire seam    `MemorySnapshot` JSON shape unchanged (fields pre-existed);
//!                 asserted by `types.rs` tests, not duplicated here.
#![cfg(windows)]

use std::sync::Arc;

use sefiram_lib::platform::{SystemProvider, WindowsProvider};

/// Fresh provider behind the trait-object seam the sampler actually uses.
fn provider() -> Arc<dyn SystemProvider> {
    Arc::new(WindowsProvider::new())
}

#[test]
fn standby_and_pagefile_usage_populated_on_real_host() {
    let snap = provider().memory_snapshot().expect("snapshot succeeds");

    // Standby cache: sum of the three priority-list byte counters. A running
    // host always has SOME standby pages, but the honest bound we can pin in
    // a test is structural (< total RAM); strict positivity would fail under
    // pathological memory pressure and the value must stay honest there.
    let standby = match snap.standby_bytes {
        Some(bytes) => bytes,
        None => panic!(
            "standby_bytes must be populated from Memory\\Standby Cache * Bytes on this host"
        ),
    };
    assert!(
        standby < snap.total_physical_bytes,
        "standby ({standby}) cannot exceed total physical RAM ({})",
        snap.total_physical_bytes
    );

    // Paging File % Usage: Task Manager shows this same ratio; it lives in
    // [0, 100] because usage cannot exceed the configured backing store.
    let pct = match snap.pagefile_usage_percentage {
        Some(pct) => pct,
        None => panic!("pagefile_usage_percentage must come from Paging File(_Total)\\% Usage"),
    };
    assert!(
        (0.0..=100.0).contains(&pct),
        "pagefile usage {pct} outside [0, 100]"
    );
}

#[test]
fn rate_counters_none_on_first_sample_then_finite_non_negative() {
    // Rate counters need two PDH collections (delta over time). Same-session
    // semantics mirror CpuTracker (P1-T9): first sample honest None, then
    // populated. A fresh provider instance has no baseline yet.
    let provider = provider();

    let first = provider.memory_snapshot().expect("first snapshot");
    assert_eq!(
        first.page_faults_per_sec, None,
        "rate counter without a baseline sample must be None, not faked"
    );
    assert_eq!(first.hard_page_faults_per_sec, None);

    let second = provider.memory_snapshot().expect("second snapshot");
    for (label, rate) in [
        ("pageFaultsPerSec", second.page_faults_per_sec),
        ("hardPageFaultsPerSec", second.hard_page_faults_per_sec),
    ] {
        let rate = match rate {
            Some(rate) => rate,
            None => panic!("{label} must be available once two samples exist"),
        };
        assert!(
            rate.is_finite() && rate >= 0.0,
            "{label} = {rate} must be finite and non-negative (wire carries raw JSON)"
        );
    }
}

#[test]
fn undocumented_list_metrics_stay_none_after_pdh() {
    // The documented-API ceiling from P1-T5 narrows in P2-T2 but does not
    // vanish: free/zeroed/active/modified list sizes still have no documented
    // Win32 or PDH source (NtQuerySystemInformation remains forbidden).
    let snap = provider().memory_snapshot().expect("snapshot succeeds");
    assert_eq!(snap.free_physical_bytes, None, "needs forbidden NT APIs");
    assert_eq!(snap.active_bytes, None, "no documented PDH counter exists");
    assert_eq!(
        snap.modified_bytes, None,
        "no documented PDH counter exists"
    );
    assert_eq!(snap.zeroed_bytes, None, "no documented PDH counter exists");
}

#[test]
fn pdh_failure_degrades_fields_without_failing_the_snapshot() {
    // Degradation contract at the provider seam: whatever happens inside the
    // PDH layer, memory_snapshot itself stays Ok — an em dash beats a dead
    // dashboard. On a healthy host every field below is actually populated;
    // the invariant pinned here is the Ok-shape plus field-level honesty.
    let snap = provider().memory_snapshot().expect("must stay Ok");
    if let Some(standby) = snap.standby_bytes {
        assert!(standby <= snap.total_physical_bytes);
    }
    if let Some(pct) = snap.pagefile_usage_percentage {
        assert!((0.0..=100.0).contains(&pct));
    }
}
