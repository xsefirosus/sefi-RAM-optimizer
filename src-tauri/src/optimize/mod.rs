//! Optimization layer — safe, measured, honest (spec Sections 11–13).
//!
//! Every tunable that influences trimming, cooldown enforcement, before/after
//! analysis, or candidate filtering lives in
//! [`crate::intelligence::thresholds`]. This module re-exports nothing and
//! defines no thresholds of its own — import from `intelligence::thresholds`
//! instead. That single-source rule keeps `SafetyManager`, `engine`, `analyzer`
//! and `cooldown` reviewable in one diff and prevents arithmetic drift between
//! builds.
//!
//! Future submodules (`engine.rs`, `cooldown.rs`) will be
//! added beside this file. [`safety`] already exists: it is the single gate
//! every optimization operation must pass (spec Section 10), and [`analyzer`]
//! is the before/after measurement + revert verdict layer beside it (plan
//! P3-T3).

pub mod analyzer;
pub mod safety;

/// Re-export the single source of thresholds for ergonomic `optimize` imports.
///
/// Callers may `use crate::optimize::thresholds::*` or the canonical
/// `crate::intelligence::thresholds::*` — both resolve to the same constants.
pub use crate::intelligence::thresholds;

/// Re-export the gate's public vocabulary so callers can
/// `use crate::optimize::{SafetyManager, OptimizeContext, Verdict, ...}`.
pub use self::analyzer::{
    AnalysisReport, AnalyzerError, BeforeAfterAnalyzer, InMemoryRevertHistory,
    JsonFileRevertHistory, RevertHistoryStore, RevertStoreError, TrimResult, WorkingSetTimeline,
};
pub use self::safety::{
    CooldownTracker, DenyReason, ExclusionMode, ExclusionSet, OptimizeContext, RevertHistory,
    RiskSource, SafetyManager, Verdict,
};
