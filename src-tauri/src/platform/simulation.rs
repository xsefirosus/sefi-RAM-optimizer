//! Simulation provider switching (plan P6-T6, spec Section 26).
//!
//! When the `simulation` Cargo feature is enabled, the [`SimulationProvider`]
//! wraps a real [`SystemProvider`] and a synthetic [`MockProvider`] and
//! delegates based on the persisted [`Settings::simulation_mode`](crate::persistence::Settings) flag.
//! When the feature is absent, the wrapper is still compiled (tests need it)
//! but **always** delegates to the real provider — synthetic data is never
//! reachable in release builds without the feature, satisfying the
//! "compiled out" requirement.
//!
//! The real provider is `WindowsProvider` on Windows and a fallback
//! `MockProvider::normal()` elsewhere (keeps `cargo test` green off-Windows).
//! The synthetic provider is `MockProvider::normal()` by default; scenario
//! selection is available through [`MockProvider::from_scenario`] for tests
//! and future UI.

use std::sync::Arc;

use crate::persistence::SharedSettings;
use crate::platform::types::{
    MemorySnapshot, ProcessDetail, ProcessSnapshot, SystemInfo, TrimOutcome,
};
use crate::platform::{ProviderError, SystemProvider};

/// Wrapper that switches between a real and a synthetic provider at call time.
///
/// `Send + Sync` so it can be placed behind `Arc<dyn SystemProvider>` and
/// shared with the sampler thread. Every method clones the current delegate
/// decision under a read lock — no allocation beyond the trait dispatch.
pub struct SimulationProvider {
    real: Arc<dyn SystemProvider>,
    mock: Arc<dyn SystemProvider>,
    settings: SharedSettings,
}

impl SimulationProvider {
    /// Build the switching provider.
    ///
    /// `real` is the host's genuine provider; `mock` is the synthetic one
    /// (typically `MockProvider::normal()`). `settings` is the shared
    /// authority that the `set_simulation_mode` command mutates.
    pub fn new(
        real: Arc<dyn SystemProvider>,
        mock: Arc<dyn SystemProvider>,
        settings: SharedSettings,
    ) -> Self {
        Self {
            real,
            mock,
            settings,
        }
    }

    /// Whether synthetic data is currently active (feature + flag).
    #[must_use]
    pub fn is_simulation_active(&self) -> bool {
        #[cfg(feature = "simulation")]
        {
            self.settings.read().simulation_mode
        }
        #[cfg(not(feature = "simulation"))]
        {
            let _ = &self.settings;
            false
        }
    }

    fn delegate(&self) -> &Arc<dyn SystemProvider> {
        if self.is_simulation_active() {
            &self.mock
        } else {
            &self.real
        }
    }
}

impl SystemProvider for SimulationProvider {
    fn system_info(&self) -> Result<SystemInfo, ProviderError> {
        self.delegate().system_info()
    }

    fn memory_snapshot(&self) -> Result<MemorySnapshot, ProviderError> {
        self.delegate().memory_snapshot()
    }

    fn enumerate_processes(&self) -> Result<Vec<ProcessSnapshot>, ProviderError> {
        self.delegate().enumerate_processes()
    }

    fn process_detail(&self, pid: u32) -> Result<ProcessDetail, ProviderError> {
        self.delegate().process_detail(pid)
    }

    fn foreground_pid(&self) -> Option<u32> {
        self.delegate().foreground_pid()
    }

    fn user_idle_millis(&self) -> u64 {
        self.delegate().user_idle_millis()
    }

    fn trim_working_set(&self, pid: u32) -> Result<TrimOutcome, ProviderError> {
        self.delegate().trim_working_set(pid)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::persistence::Settings;
    use crate::platform::mock::MockProvider;
    use parking_lot::RwLock;

    fn temp_settings(initial: bool) -> SharedSettings {
        let s = Settings {
            simulation_mode: initial,
            ..Default::default()
        };
        Arc::new(RwLock::new(s))
    }

    #[allow(clippy::expect_used)]
    fn real_mock_pair() -> (Arc<dyn SystemProvider>, Arc<dyn SystemProvider>) {
        // Both sides are mock for deterministic tests off-Windows
        let real = Arc::new(MockProvider::from_scenario("normal_16gb").expect("real mock"))
            as Arc<dyn SystemProvider>;
        let mock = Arc::new(MockProvider::from_scenario("paging_pressure").expect("mock"))
            as Arc<dyn SystemProvider>;
        (real, mock)
    }

    #[test]
    #[allow(clippy::expect_used, clippy::unwrap_used)]
    fn delegation_follows_settings_when_feature_enabled() {
        let (real, mock) = real_mock_pair();
        let settings = temp_settings(false);
        let provider = SimulationProvider::new(real.clone(), mock.clone(), Arc::clone(&settings));

        // Initially real (normal_16gb has 50% used)
        let mem_real = provider.memory_snapshot().expect("real snapshot");
        assert_eq!(mem_real.total_physical_bytes, 17179869184);

        // Flip flag — only matters when feature enabled
        settings.write().simulation_mode = true;

        let mem_after = provider.memory_snapshot().expect("after snapshot");
        if cfg!(feature = "simulation") {
            // Mock is paging_pressure fixture: total same but pageFaults present and high
            assert!(
                mem_after.hard_page_faults_per_sec.is_some(),
                "simulation mock must have paging data when feature enabled"
            );
            assert!(mem_after.hard_page_faults_per_sec.unwrap() >= 500.0);
        } else {
            // Without feature, flag is ignored — still real
            assert_eq!(mem_after.total_physical_bytes, 17179869184);
            assert!(
                mem_after.hard_page_faults_per_sec.is_none(),
                "without feature, paging data must stay None (real mock without PDH)"
            );
        }
    }

    #[test]
    fn is_simulation_active_respects_feature_gate() {
        let (real, mock) = real_mock_pair();
        let settings = temp_settings(true);
        let provider = SimulationProvider::new(real, mock, Arc::clone(&settings));
        if cfg!(feature = "simulation") {
            assert!(
                provider.is_simulation_active(),
                "with feature and flag true, active"
            );
        } else {
            assert!(
                !provider.is_simulation_active(),
                "without feature, never active even when flag true"
            );
        }
        settings.write().simulation_mode = false;
        assert!(
            !provider.is_simulation_active(),
            "flag false always inactive"
        );
    }

    #[test]
    #[allow(clippy::expect_used)]
    fn simulation_provider_is_send_sync_and_object_safe() {
        let (real, mock) = real_mock_pair();
        let settings = temp_settings(false);
        let provider = SimulationProvider::new(real, mock, settings);
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<SimulationProvider>();
        let dyn_provider: &dyn SystemProvider = &provider;
        let _ = dyn_provider.system_info().expect("dyn system_info");
        let shared: Arc<dyn SystemProvider> = Arc::new(provider);
        let _ = shared.enumerate_processes().expect("shared enumerate");
    }

    #[test]
    #[allow(clippy::expect_used)]
    fn without_feature_mock_not_reachable_via_wrapper() {
        // This test pins the "release without simulation MockProvider not reachable" gate:
        // when the `simulation` feature is absent, even with simulation_mode=true,
        // the wrapper must delegate to the real provider and never expose synthetic paging data.
        let (real, mock) = real_mock_pair();
        let settings = temp_settings(true);
        let wrapper = SimulationProvider::new(real.clone(), mock.clone(), Arc::clone(&settings));
        let mem_via_wrapper = wrapper.memory_snapshot().expect("snapshot via wrapper");
        let mem_real = real.memory_snapshot().expect("real snapshot");
        let mem_mock = mock.memory_snapshot().expect("mock snapshot");
        if cfg!(not(feature = "simulation")) {
            assert_eq!(
                mem_via_wrapper.total_physical_bytes, mem_real.total_physical_bytes,
                "without feature, wrapper must match real"
            );
            assert_eq!(
                mem_via_wrapper.hard_page_faults_per_sec, mem_real.hard_page_faults_per_sec,
                "without feature, wrapper must not leak mock paging data"
            );
            assert_ne!(
                mem_via_wrapper.hard_page_faults_per_sec, mem_mock.hard_page_faults_per_sec,
                "mock hard faults must not be reachable"
            );
        } else {
            assert_eq!(
                mem_via_wrapper.hard_page_faults_per_sec, mem_mock.hard_page_faults_per_sec,
                "with feature, wrapper must delegate to mock when flag true"
            );
        }
    }
}
