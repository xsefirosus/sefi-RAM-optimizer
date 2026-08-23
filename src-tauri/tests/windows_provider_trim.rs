//! Real-host verification of plan P3-T2: `WindowsProvider::trim_working_set`
//! (EmptyWorkingSet primitive; headless — no GUI launched).
//!
//! Semantics under test (spec Section 11):
//! - own-pid trim succeeds: `Ok(TrimOutcome)` with pre >= post > 0, no error
//! - bogus pid is a **normal** gone outcome (`Ok`, error = ProcessGone), never
//!   a panic and never an `Err`
//! - protected process (lsass, found by enumeration name match) is a
//!   **normal** denied outcome (`Ok`, error = AccessDenied)
//! - repeated trims on the same pid stay safe (no panic, sane sizes)
//! - the whole surface works through a `dyn SystemProvider` trait object
//!
//! Physics honesty: `post` may equal `pre` when trimmed pages soft-fault back
//! in between the two measurements; the assert below accepts equality and only
//! rejects growth or zero. Revert judgement belongs to the analyzer (P3-T3).
#![cfg(windows)]

use std::sync::Arc;

use sefiram_lib::platform::error::ProviderError;
use sefiram_lib::platform::{SystemProvider, WindowsProvider};

fn provider() -> Arc<dyn SystemProvider> {
    Arc::new(WindowsProvider::new())
}

/// Shared sanity shape for a successful trim of our own live test process:
/// a running Rust binary always retains some resident pages after an
/// EmptyWorkingSet round-trip, so post > 0 holds; trimming cannot grow the
/// working set between the two reads, so pre >= post holds. Equality is
/// accepted (soft-fault refault between the syscalls is expected physics).
fn assert_sane_own_pid_trim(outcome: &sefiram_lib::platform::types::TrimOutcome) {
    assert!(
        outcome.error.is_none(),
        "own-pid trim must be a clean outcome, got {:?}",
        outcome.error
    );
    let post = outcome
        .post_working_set_bytes
        .expect("successful trim must carry post_working_set_bytes");
    assert!(post > 0, "post working set of a live process must be > 0");
    assert!(
        outcome.pre_working_set_bytes >= post,
        "trim must never grow the measured working set (pre {}, post {}); \
         equality is accepted (soft-fault refault)",
        outcome.pre_working_set_bytes,
        post
    );
}

/// Trim our own pid until one measurement pair satisfies the sanity shape,
/// with a bounded number of fresh attempts.
///
/// Why retries: the cargo test harness runs this file's tests as concurrent
/// threads of ONE process, and those siblings allocate between the
/// primitive's pre and post reads — a single pair can therefore legally
/// observe growth caused by interleaved activity, not by EmptyWorkingSet.
/// Each attempt is itself the full operation under test (repeated trims are
/// separately proven safe), and a settle pause gives sibling threads room to
/// quiesce before the next pair.
fn own_pid_trim_with_stable_sizes(
    provider: &Arc<dyn SystemProvider>,
) -> sefiram_lib::platform::types::TrimOutcome {
    const MAX_ATTEMPTS: usize = 8;
    let mut last = None;
    for attempt in 1..=MAX_ATTEMPTS {
        let outcome = provider
            .trim_working_set(std::process::id())
            .unwrap_or_else(|error| panic!("attempt #{attempt} must be Ok, got Err({error:?})"));
        assert!(
            outcome.error.is_none(),
            "attempt #{attempt} must be a clean outcome, got {:?}",
            outcome.error
        );
        let post = outcome
            .post_working_set_bytes
            .expect("successful trim must carry post_working_set_bytes");
        assert!(post > 0, "attempt #{attempt}: post must be > 0");
        if outcome.pre_working_set_bytes >= post {
            return outcome;
        }
        last = Some(outcome);
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    panic!(
        "own-pid trim observed growth in all {MAX_ATTEMPTS} pairs — not refault jitter: {:?}",
        last.expect("loop ran at least once")
    );
}

#[test]
fn trim_on_own_pid_succeeds_with_sane_sizes() {
    let outcome = own_pid_trim_with_stable_sizes(&provider());
    assert_sane_own_pid_trim(&outcome);
}

#[test]
fn trim_on_bogus_pid_is_gone_normal_outcome() {
    let provider = provider();
    // 0 = Idle pseudo-process (not openable), plus two pids that cannot name
    // a live process on any realistic host.
    for bogus in [0_u32, 4_000_000, u32::MAX] {
        let outcome = provider.trim_working_set(bogus).unwrap_or_else(|error| {
            panic!("bogus pid {bogus} must be a normal outcome, got Err({error:?})")
        });
        assert_eq!(
            outcome.error,
            Some(ProviderError::ProcessGone),
            "bogus pid {bogus} must record ProcessGone as normal outcome"
        );
        assert_eq!(
            outcome.post_working_set_bytes, None,
            "a trim that did not run has no post measurement"
        );
        assert_eq!(
            outcome.pre_working_set_bytes, 0,
            "an unmeasurable target honestly reports 0 pre bytes"
        );
    }
}

#[test]
fn trim_on_lsass_is_denied_normal_outcome() {
    let provider = provider();
    let procs = provider
        .enumerate_processes()
        .expect("enumerate must succeed on this Windows host");
    let lsass = procs
        .iter()
        .find(|row| row.name.eq_ignore_ascii_case("lsass.exe"))
        .expect("every live Windows host runs lsass.exe");
    let outcome = provider
        .trim_working_set(lsass.pid)
        .unwrap_or_else(|error| {
            panic!("lsass trim must be a normal Ok outcome, got Err({error:?})")
        });
    assert_eq!(
        outcome.error,
        Some(ProviderError::AccessDenied),
        "protected-process trim must record AccessDenied as normal outcome"
    );
    assert_eq!(
        outcome.post_working_set_bytes, None,
        "a refused trim has no post measurement"
    );
}

#[test]
fn repeated_trim_on_own_pid_stays_safe() {
    let provider = provider();
    for _ in 1..=2 {
        let outcome = own_pid_trim_with_stable_sizes(&provider);
        assert_sane_own_pid_trim(&outcome);
    }
}

#[test]
fn trim_works_through_dyn_trait_object() {
    // The app state shape is Arc<dyn SystemProvider> (P0-T2); the primitive
    // must behave identically behind dynamic dispatch.
    let dyn_provider: Arc<dyn SystemProvider> = provider();
    let outcome = own_pid_trim_with_stable_sizes(&dyn_provider);
    assert_sane_own_pid_trim(&outcome);
}
