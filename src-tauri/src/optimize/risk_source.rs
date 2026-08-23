//! Production [`RiskSource`] wiring (plan P3-T6; classification from P2-T5).
//!
//! [`SafetyManager`](crate::optimize::SafetyManager) consumes risk verdicts
//! through the P3-T1 [`RiskSource`] seam; this module supplies the production
//! implementation that collects real evidence per process via the platform
//! collector (`platform::risk_signals`, documented APIs only) and resolves it
//! with the pure classifier ([`classify_risk`]). Tests keep injecting canned
//! levels; the gate itself never changes.
//!
//! Fail-closed rule: when the collector cannot inspect a process at all, the
//! level is [`RiskLevel::Unknown`] — which the gate denies identically to
//! HighRisk (spec Section 10). Inspection failure must never become an
//! `Allow`.

use crate::intelligence::risk::{classify_risk, RiskLevel};
use crate::optimize::safety::RiskSource;
use crate::platform::types::ProcessSnapshot;

/// Real-evidence risk source: one collector call per evaluated snapshot.
pub struct CollectorRiskSource;

impl RiskSource for CollectorRiskSource {
    fn classify(&self, snapshot: &ProcessSnapshot) -> RiskLevel {
        match collect(snapshot) {
            Ok(signals) => classify_risk(&signals),
            // Uninspectable → Unknown → the gate denies fail-closed.
            Err(_) => RiskLevel::Unknown,
        }
    }
}

/// Platform-backed signal collection. On Windows the collector runs the
/// documented-API probes; elsewhere there is no collector, so every process
/// is honestly uninspectable.
#[cfg(windows)]
fn collect(
    snapshot: &ProcessSnapshot,
) -> Result<crate::intelligence::risk::RiskSignals, crate::platform::error::ProviderError> {
    crate::platform::risk_signals(snapshot.pid)
}

#[cfg(not(windows))]
fn collect(
    _snapshot: &ProcessSnapshot,
) -> Result<crate::intelligence::risk::RiskSignals, crate::platform::error::ProviderError> {
    Err(crate::platform::error::ProviderError::Unsupported)
}
