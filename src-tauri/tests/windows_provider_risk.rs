//! Real-host verification of plan P2-T5 Seam B: the platform risk-signal
//! collector `platform::risk_signals(pid)` (headless — no GUI launched).
//!
//! The pure classification seam (Seam A) is unit-tested inside
//! `intelligence/risk.rs`; these tests pin the OS collection end:
//! - own pid collects honest, benign signals
//! - real `System32\svchost.exe` classifies PROTECTED (plan-mandated)
//! - `lsass.exe` (a protected-process-light service) classifies PROTECTED
//!   via strong signals
//! - an access-denied row still yields Protected verdicts, fail-closed
//! - bogus pids return typed errors, never panic
#![cfg(windows)]

use std::sync::Arc;

use sefiram_lib::intelligence::risk::{classify_risk, RiskLevel};
use sefiram_lib::platform::error::ProviderError;
use sefiram_lib::platform::{risk_signals, SystemProvider, WindowsProvider};

fn provider() -> Arc<dyn SystemProvider> {
    Arc::new(WindowsProvider::new())
}

/// The collector must expose honest, benign signals for our own process:
/// openable, path resolvable, definitely not a service account and not a
/// critical process regardless of host session/elevation state.
#[test]
fn own_pid_collects_honest_benign_signals() {
    let pid = std::process::id();
    let signals = risk_signals(pid).expect("risk_signals on own pid must succeed");
    assert!(!signals.ppl_open_denied, "own process must be openable");
    assert!(
        signals.executable_path.is_some(),
        "own executable path must resolve"
    );
    assert_eq!(
        signals.service_account,
        Some(false),
        "the test binary never runs as SYSTEM/LOCAL SERVICE/NETWORK SERVICE"
    );
    assert_eq!(
        signals.is_critical,
        Some(false),
        "IsProcessCritical on own process must answer false"
    );
}

/// Plan-mandated scenario: a real `svchost.exe` from `System32` is
/// PROTECTED. On every Windows host svchost.exe instances run from
/// `%SystemRoot%\System32`, so the path signal protects them.
#[test]
fn real_system32_svchost_is_protected() {
    let procs = provider()
        .enumerate_processes()
        .expect("enumerate_processes must succeed on this Windows host");
    let svchost = procs
        .iter()
        .find(|row| row.name.eq_ignore_ascii_case("svchost.exe"))
        .expect("every live Windows host runs svchost.exe");

    let signals = risk_signals(svchost.pid).expect("svchost must yield signals");
    let level = classify_risk(&signals);
    assert_eq!(level, RiskLevel::Protected);

    // Corroborate that protection comes from real evidence: the resolved
    // path lives under %SystemRoot%\System32.
    if let Some(path) = &signals.executable_path {
        let lowered = path.to_ascii_lowercase();
        assert!(
            lowered.contains(r"\windows\system32\"),
            "svchost path should be under System32, got {path}"
        );
    }
}

/// A protected-process-light service (`lsass.exe`) must classify PROTECTED.
/// Which individual strong signal fires can vary with caller elevation, but
/// at least one always does (path under System32 / SYSTEM account /
/// IsProcessCritical / PPL open denial / session 0) — the multi-signal
/// design makes the verdict robust to that variance.
#[test]
fn lsass_classifies_protected_via_strong_signals() {
    let procs = provider()
        .enumerate_processes()
        .expect("enumerate_processes must succeed on this Windows host");
    let lsass = procs
        .iter()
        .find(|row| row.name.eq_ignore_ascii_case("lsass.exe"))
        .expect("every live Windows host runs lsass.exe");

    let signals = risk_signals(lsass.pid).expect("lsass must yield signals");
    assert_eq!(
        classify_risk(&signals),
        RiskLevel::Protected,
        "PPL service must be protected; signals: {signals:?}"
    );
}

/// Rows the enumerator could not open are exactly the ones whose limited
/// open was denied — the collector must reproduce that as the PPL-heuristic
/// signal (plus whatever handle-free evidence exists), still fail-closed
/// Protected, and never error.
#[test]
fn access_denied_rows_still_yield_protected_verdicts() {
    let procs = provider()
        .enumerate_processes()
        .expect("enumerate_processes must succeed on this Windows host");
    let denied = procs.iter().find(|row| row.access_denied);
    let Some(row) = denied else {
        // Running fully elevated can make every row inspectable; the guard
        // below still proves the fail-closed path through lsass/System.
        let fallback = procs
            .iter()
            .find(|row| row.name.eq_ignore_ascii_case("lsass.exe"))
            .expect("lsass must exist even when no row was access-denied");
        let signals = risk_signals(fallback.pid).expect("signals");
        assert_eq!(classify_risk(&signals), RiskLevel::Protected);
        return;
    };

    let signals = risk_signals(row.pid).expect("denied rows must yield signals, not errors");
    assert!(
        signals.ppl_open_denied,
        "an access-denied row implies the limited open was denied"
    );
    assert_eq!(
        classify_risk(&signals),
        RiskLevel::Protected,
        "open-denied processes fail closed to Protected"
    );
}

/// Bogus pid: typed error, never panic (same taxonomy as `process_detail`).
#[test]
fn bogus_pid_returns_typed_error() {
    match risk_signals(4_000_000_000) {
        Err(ProviderError::ProcessGone) => {}
        other => panic!("bogus pid must map to ProcessGone, got {other:?}"),
    }
}
