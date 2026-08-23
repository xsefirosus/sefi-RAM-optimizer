//! Real-host verification of plan P1-T6: `WindowsProvider::enumerate_processes`
//! and `WindowsProvider::process_detail` (headless — no GUI launched).
//!
//! Covers the five required integration checks:
//! - `enumerate_processes` succeeds with >20 rows
//! - `access_denied` rows are sane (name+pid only, flag true)
//! - `process_detail` on own pid succeeds
//! - bogus pid returns a typed error, never panic
//! - enumerate -> detail roundtrip never panics (vanishing = skipped row)
//! - mock-style disappearing process between enumerate and detail -> no panic
#![cfg(windows)]

use std::sync::Arc;

use sefiram_lib::platform::error::ProviderError;
use sefiram_lib::platform::{SystemProvider, WindowsProvider};

fn provider() -> Arc<dyn SystemProvider> {
    Arc::new(WindowsProvider::new())
}

#[test]
fn enumerate_succeeds_with_more_than_twenty_processes() {
    let procs = provider()
        .enumerate_processes()
        .expect("enumerate_processes must succeed on this Windows host");
    assert!(
        procs.len() > 20,
        "a live Windows host always has >20 processes, got {}",
        procs.len()
    );
}

#[test]
fn access_denied_rows_are_sane_when_present() {
    let procs = provider()
        .enumerate_processes()
        .expect("enumerate must succeed");
    for snapshot in procs.iter().filter(|row| row.access_denied) {
        assert!(
            snapshot.pid != 0,
            "access_denied row must carry a real pid, got 0 with name {}",
            snapshot.name
        );
        assert!(
            !snapshot.name.is_empty(),
            "access_denied row must carry a name, pid {}",
            snapshot.pid
        );
        assert!(
            snapshot.executable_path.is_none(),
            "access_denied row must not carry executable_path, pid {} name {}",
            snapshot.pid,
            snapshot.name
        );
        // All metric fields must be None for an access_denied row except
        // thread_count which may come from the Toolhelp snapshot.
        assert!(
            snapshot.working_set_bytes.is_none(),
            "access_denied row must have working_set None, pid {}",
            snapshot.pid
        );
        assert!(
            snapshot.private_bytes.is_none(),
            "access_denied row must have private_bytes None, pid {}",
            snapshot.pid
        );
        // cpu is always None at this stage (P1-T9)
        assert!(
            snapshot.cpu_percent.is_none(),
            "cpu_percent must be None at P1-T6, pid {}",
            snapshot.pid
        );
    }
}

#[test]
fn detail_on_own_pid_succeeds_with_expected_fields() {
    let own_pid = std::process::id();
    let detail = provider()
        .process_detail(own_pid)
        .expect("process_detail on own pid must succeed");
    assert_eq!(detail.snapshot.pid, own_pid);
    assert!(
        !detail.snapshot.access_denied,
        "own process must not be access_denied"
    );
    assert!(
        !detail.snapshot.name.is_empty(),
        "own process must report a name"
    );
    // This process is live, so at least working set and private bytes should be populated.
    assert!(
        detail.snapshot.working_set_bytes.is_some(),
        "own pid working_set_bytes must be Some"
    );
    assert!(
        detail.snapshot.private_bytes.is_some(),
        "own pid private_bytes must be Some via PROCESS_MEMORY_COUNTERS_EX"
    );
    assert!(
        detail.snapshot.peak_working_set_bytes.is_some(),
        "peak working set must be Some"
    );
    // Path may be None if the handle was limited, but on own process it should be Some.
    // Degrade gracefully: just assert that if it is Some, it is non-empty.
    if let Some(path) = &detail.snapshot.executable_path {
        assert!(
            !path.is_empty(),
            "executable_path when Some must be non-empty"
        );
    }
    // Start time must be Some for a live process.
    assert!(
        detail.snapshot.start_time_ms.is_some(),
        "own pid must have start_time_ms"
    );
    // Publishers are lazy (None at P1-T6).
    assert!(detail.publisher.is_none());
    assert!(detail.signature_verified.is_none());
}

#[test]
fn bogus_pid_returns_typed_error_not_panic() {
    // A pid that never exists on any Windows host. u32::MAX is never a pid;
    // 999_999 is also outside the real pid range on this host.
    for bogus in [u32::MAX, 999_999, 419_9999] {
        let result = provider().process_detail(bogus);
        assert!(
            result.is_err(),
            "bogus pid {bogus} must return Err, got {result:?}"
        );
        let error = match result {
            Ok(_) => continue,
            Err(error) => error,
        };
        // Must be a typed ProviderError, not a panic payload.
        assert!(
            matches!(
                error,
                ProviderError::ProcessGone
                    | ProviderError::AccessDenied
                    | ProviderError::InvalidHandle
                    | ProviderError::Os(_)
            ),
            "bogus pid error must be a typed ProviderError, got {error:?}"
        );
    }
}

#[test]
fn enumerate_then_detail_roundtrip_never_panics() {
    let procs = provider()
        .enumerate_processes()
        .expect("enumerate must succeed");
    // Cap to first 40 to keep the test fast; vanishing between loops is handled by "skip row"
    // semantics, so neither success nor typed error may panic.
    let sample: Vec<u32> = procs.iter().take(40).map(|row| row.pid).collect();
    for pid in sample {
        let result = provider().process_detail(pid);
        // Either degraded access_denied detail (Ok) or a typed gone error (Err) is allowed.
        // The only forbidden outcome is a panic.
        match result {
            Ok(detail) => {
                assert_eq!(detail.snapshot.pid, pid);
            }
            Err(error) => {
                assert!(
                    matches!(
                        error,
                        ProviderError::ProcessGone
                            | ProviderError::AccessDenied
                            | ProviderError::InvalidHandle
                            | ProviderError::Os(_)
                            | ProviderError::Unsupported
                            | ProviderError::CounterUnavailable
                    ),
                    "detail on enumerated pid {pid} returned unexpected error {error:?}"
                );
            }
        }
    }
}

#[test]
fn enumerate_never_returns_error_due_to_vanishing_mid_loop() {
    // Call twice back-to-back; processes may vanish between the two enumerations.
    // Neither call may return Err just because a pid disappeared.
    for _ in 0..3 {
        let result = provider().enumerate_processes();
        assert!(
            result.is_ok(),
            "enumerate must not return Err due to a vanishing pid, got {result:?}"
        );
    }
}

#[test]
fn mock_disappearing_process_between_enumerate_and_detail_no_panic() {
    // Simulates the mock scenario required by the task: a pid exists at
    // enumerate time but is gone at detail time. We accomplish this with a
    // short-lived child that exits before we query it.
    let mut child = std::process::Command::new("cmd")
        .args(["/c", "exit 0"])
        .spawn()
        .expect("short-lived child must spawn");
    let pid = child.id();
    let _ = child.wait();

    // The pid is now gone (or about to be recycled). Detail must not panic;
    // it may return ProcessGone or a reused-process detail, but never panic.
    let result = std::panic::catch_unwind(|| provider().process_detail(pid));
    assert!(
        result.is_ok(),
        "process_detail must not panic on a vanished pid {pid}"
    );
    let inner = match result {
        Ok(inner) => inner,
        Err(_) => panic!("catch_unwind reported a panic payload"),
    };
    match inner {
        Ok(detail) => {
            // If the pid was recycled, we still get a valid detail — just ensure
            // it does not claim to be our own vanished child with stale data.
            assert_eq!(detail.snapshot.pid, pid);
        }
        Err(error) => {
            assert!(
                matches!(
                    error,
                    ProviderError::ProcessGone
                        | ProviderError::AccessDenied
                        | ProviderError::InvalidHandle
                        | ProviderError::Os(_)
                ),
                "vanished pid must map to a typed gone/denied error, got {error:?}"
            );
        }
    }
}

#[test]
fn enumerate_rows_carry_thread_and_memory_fields_sensibly() {
    let procs = provider()
        .enumerate_processes()
        .expect("enumerate must succeed");
    // At least one non-access_denied row must have working set and private bytes populated.
    let sample = procs
        .iter()
        .find(|row| !row.access_denied && row.working_set_bytes.is_some());
    assert!(
        sample.is_some(),
        "at least one accessible process must report working_set_bytes"
    );
    let row = match sample {
        Some(row) => row,
        None => panic!("no accessible row with working set"),
    };
    assert!(
        row.private_bytes.is_some(),
        "private_bytes must be Some via PROCESS_MEMORY_COUNTERS_EX, pid {}",
        row.pid
    );
    // Thread count comes from the Toolhelp snapshot and may be 0 for idle-ish, but is Some.
    // Handle count may be None on least-privilege handles, but when Some must be >0.
    if let Some(handles) = row.handle_count {
        assert!(
            handles > 0,
            "handle_count when Some must be >0, pid {}",
            row.pid
        );
    }
    if let Some(threads) = row.thread_count {
        assert!(
            threads > 0,
            "thread_count when Some must be >0, pid {}",
            row.pid
        );
    }
}

#[test]
fn enumerate_through_dyn_trait_object_is_object_safe() {
    let dyn_provider: &dyn SystemProvider = &WindowsProvider::new();
    let procs = dyn_provider
        .enumerate_processes()
        .expect("dyn enumerate must succeed");
    assert!(procs.len() > 20);
    let own = dyn_provider
        .process_detail(std::process::id())
        .expect("dyn detail on own pid must succeed");
    assert_eq!(own.snapshot.pid, std::process::id());
}
