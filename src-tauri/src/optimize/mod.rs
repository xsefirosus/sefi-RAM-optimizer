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
//! [`safety`] is the single gate every optimization operation must pass
//! (spec Section 10), [`analyzer`] is the before/after measurement + revert
//! verdict layer beside it (plan P3-T3), and [`cooldown`] persists the
//! per-process post-trim windows plus the run-level global/freeze gates
//! (plan P3-T4). `engine.rs` lands with P4-T3.

pub mod analyzer;
pub mod cooldown;
pub mod entry;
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
pub use self::cooldown::{
    CooldownStoreError, GlobalBlockReason, GlobalCooldown, JsonFileCooldownTracker, NotReady,
};
pub use self::entry::{evaluate_for_entry_point, EntryPoint};
pub use self::safety::{
    CooldownTracker, DenyReason, ExclusionMode, ExclusionSet, OptimizeContext, RevertHistory,
    RiskSource, SafetyManager, Verdict,
};
