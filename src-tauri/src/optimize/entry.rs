//! Shared optimization entry points (plan P3-T5, spec Sections 10 and 19).
//!
//! Every caller identity that can ask for a trim — the manual command, the
//! Smart Optimize engine, the automatic scheduler, and the CLI — names
//! itself as an [`EntryPoint`] and receives its verdict from the ONE shared
//! function [`evaluate_for_entry_point`]. That function routes to
//! [`SafetyManager::evaluate`](crate::optimize::SafetyManager::evaluate)
//! and nowhere else, so user exclusions (and every other safety stage) are
//! enforced identically for GUI and non-GUI callers: there is no second
//! route to a trim decision, by construction of this module's surface.
//!
//! The function is deliberately delegation-only today. Per-entry policy
//! refinements the plan actually mandates land with their owners — idle
//! eligibility in the ranking layers (P4-T1/P4-T2), candidate selection and
//! run gating in the engine (P4-T3) — while the *gate* stays common. If an
//! arm ever needs entry-specific context shaping, it must still resolve to
//! a `SafetyManager` verdict; adding an arm that returns anything else is
//! the bypass spec Section 10 forbids.
//!
//! The four entry points are pinned by integration test
//! `tests/exclusion_entry_points.rs`: each named caller identity drives the
//! FULL gate with the real persisted exclusion store behind the
//! [`ExclusionSet`](crate::optimize::safety::ExclusionSet) seam.

use crate::optimize::safety::{OptimizeContext, SafetyManager, Verdict};
use crate::platform::types::ProcessSnapshot;

/// Every caller identity that can ask for a trim.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EntryPoint {
    /// User-initiated optimize of a specific target (UI button/command).
    Manual,
    /// Smart Optimize engine picking its own candidates (engine, P4-T3).
    Smart,
    /// Automatic pressure-triggered runs (scheduler).
    Auto,
    /// Command-line interface invocation.
    Cli,
}

/// The one route from any caller identity to a trim verdict.
///
/// Pure over its inputs plus injected state; deterministic; panic-free.
/// Every arm calls [`SafetyManager::evaluate`] — identical inputs give
/// identical verdicts regardless of which identity asks (pinned by the
/// in-module test below and by one integration test per entry point).
#[must_use]
pub fn evaluate_for_entry_point(
    manager: &SafetyManager,
    entry: EntryPoint,
    snapshot: &ProcessSnapshot,
    ctx: &OptimizeContext,
) -> Verdict {
    match entry {
        // One arm per caller identity, ALL through the single gate. The
        // or-pattern makes divergence visible in review: any future edit
        // that splits an arm is a policy change demanding justification.
        EntryPoint::Manual | EntryPoint::Smart | EntryPoint::Auto | EntryPoint::Cli => {
            manager.evaluate(snapshot, ctx)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    use crate::intelligence::risk::RiskLevel;
    use crate::optimize::safety::{
        CooldownTracker, DenyReason, ExclusionMode, ExclusionSet, RevertHistory, RiskSource,
    };

    struct FixedRisk(RiskLevel);
    impl RiskSource for FixedRisk {
        fn classify(&self, _s: &ProcessSnapshot) -> RiskLevel {
            self.0
        }
    }

    struct FixedExclusions(Option<ExclusionMode>);
    impl ExclusionSet for FixedExclusions {
        fn matches(&self, _p: &str) -> Option<ExclusionMode> {
            self.0
        }
    }

    struct FixedCooldown(bool);
    impl CooldownTracker for FixedCooldown {
        fn in_cooldown(&self, _pid: u32, _start: Option<u64>, _now: u64) -> bool {
            self.0
        }
    }

    struct FixedReverts(bool);
    impl RevertHistory for FixedReverts {
        fn recently_reverted(&self, _path: &str, _now: u64) -> bool {
            self.0
        }
    }

    fn snapshot() -> ProcessSnapshot {
        ProcessSnapshot {
            pid: 7,
            name: "shared.exe".into(),
            access_denied: false,
            executable_path: Some(r"C:\apps\shared.exe".into()),
            cpu_percent: Some(0.5),
            working_set_bytes: Some(512 * 1024 * 1024),
            private_bytes: None,
            commit_bytes: None,
            peak_working_set_bytes: None,
            paged_pool_bytes: None,
            nonpaged_pool_bytes: None,
            page_fault_count: None,
            thread_count: None,
            handle_count: None,
            start_time_ms: Some(0),
        }
    }

    const ALL_ENTRIES: [EntryPoint; 4] = [
        EntryPoint::Manual,
        EntryPoint::Smart,
        EntryPoint::Auto,
        EntryPoint::Cli,
    ];

    /// The structural anti-bypass claim: identical inputs give IDENTICAL
    /// verdicts through every caller identity — no entry point owns a side
    /// door around the gate.
    #[test]
    fn all_entry_point_variants_share_one_gate_verdict() {
        let snap = snapshot();
        let ctx = OptimizeContext::from_thresholds(u64::MAX, None, u64::MAX);

        let clean = SafetyManager::new(
            Arc::new(FixedRisk(RiskLevel::LowRisk)),
            Arc::new(FixedCooldown(false)),
            Arc::new(FixedExclusions(None)),
            Arc::new(FixedReverts(false)),
        );
        for entry in ALL_ENTRIES {
            assert_eq!(
                evaluate_for_entry_point(&clean, entry, &snap, &ctx),
                Verdict::Allow,
                "{entry:?} diverged from the shared gate"
            );
        }

        let hostile = SafetyManager::new(
            Arc::new(FixedRisk(RiskLevel::LowRisk)),
            Arc::new(FixedCooldown(false)),
            Arc::new(FixedExclusions(Some(ExclusionMode::NeverOptimize))),
            Arc::new(FixedReverts(false)),
        );
        for entry in ALL_ENTRIES {
            assert_eq!(
                evaluate_for_entry_point(&hostile, entry, &snap, &ctx),
                Verdict::Deny(DenyReason::Excluded),
                "{entry:?} bypassed the exclusion"
            );
        }
    }
}
