//! Trait parity and generic-provider seam test for P1-T7.
//! Proves that both WindowsProvider and MockProvider satisfy SystemProvider and
//! that a single generic function can exercise either.

use sefiram_lib::platform::error::ProviderError;
use sefiram_lib::platform::mock::MockProvider;
use sefiram_lib::platform::SystemProvider;

#[cfg(windows)]
use sefiram_lib::platform::WindowsProvider;

fn assert_impl<T: SystemProvider>() {}

#[test]
fn both_providers_satisfy_system_provider() {
    assert_impl::<MockProvider>();
    #[cfg(windows)]
    assert_impl::<WindowsProvider>();
}

fn generic_smoke(provider: &dyn SystemProvider) {
    let info = provider.system_info().expect("system_info");
    assert!(info.total_ram_bytes > 0);
    let mem = provider.memory_snapshot().expect("memory_snapshot");
    assert!(mem.total_physical_bytes > 0);
    let procs = provider.enumerate_processes().expect("enumerate");
    assert!(!procs.is_empty());
    // at least one detail roundtrip
    let first = &procs[0];
    match provider.process_detail(first.pid) {
        Ok(detail) => assert_eq!(detail.snapshot.pid, first.pid),
        Err(ProviderError::ProcessGone) => {}
        Err(other) => panic!("unexpected {other:?}"),
    }
    let _ = provider.foreground_pid();
    let _ = provider.user_idle_millis();
}

#[test]
fn generic_runs_against_mock_scenarios() {
    for name in ["normal_16gb", "pressure_high_16gb", "critical_8gb"] {
        let provider = MockProvider::from_scenario(name).expect("fixture load");
        generic_smoke(&provider);
        // dyn seam through the same generic shape
        let dyn_provider: &dyn SystemProvider = &provider;
        generic_smoke(dyn_provider);
    }
}

#[cfg(windows)]
#[test]
fn generic_runs_against_windows_provider() {
    let provider = WindowsProvider::new();
    generic_smoke(&provider);
    let dyn_provider: &dyn SystemProvider = &provider;
    generic_smoke(dyn_provider);
}

#[test]
fn mock_disappearing_process_no_panic() {
    let provider = MockProvider::from_scenario("normal_16gb").expect("fixture");
    // enumerated pid details are stable
    let procs = provider.enumerate_processes().expect("enumerate");
    for row in procs.iter().take(10) {
        let detail = provider
            .process_detail(row.pid)
            .expect("detail on enumerated pid");
        assert_eq!(detail.snapshot.pid, row.pid);
    }
    // unknown pid is ProcessGone, never panic
    let bogus = 9_999_999u32;
    assert!(matches!(
        provider.process_detail(bogus),
        Err(ProviderError::ProcessGone)
    ));
    assert!(matches!(
        provider.trim_working_set(bogus),
        Err(ProviderError::ProcessGone)
    ));
    // access_denied rows stay degraded and trim reports AccessDenied without Err
    let denied = procs
        .iter()
        .find(|r| r.access_denied)
        .expect("fixture has denied rows");
    let detail = provider
        .process_detail(denied.pid)
        .expect("detail on denied");
    assert!(detail.snapshot.access_denied);
    let outcome = provider
        .trim_working_set(denied.pid)
        .expect("trim on denied is Ok");
    assert!(matches!(outcome.error, Some(ProviderError::AccessDenied)));
    assert!(outcome.post_working_set_bytes.is_none());
}
