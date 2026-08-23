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
//! Future submodules (`safety.rs`, `engine.rs`, `analyzer.rs`, `cooldown.rs`)
//! will be added beside this file.

/// Re-export the single source of thresholds for ergonomic `optimize` imports.
///
/// Callers may `use crate::optimize::thresholds::*` or the canonical
/// `crate::intelligence::thresholds::*` — both resolve to the same constants.
pub use crate::intelligence::thresholds;
