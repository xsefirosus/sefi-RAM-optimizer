//! Intelligence layer — deterministic, pure, and trait-decoupled (spec Sections 8-10, 15).
//!
//! This crate's intelligence and optimization decisions are **threshold-driven** and
//! **constant-centralized**: every tunable — pressure bands, hysteresis windows,
//! health weights, growth slopes, cooldowns, ranking weights, and notification
//! timers — lives as a named `pub const` in [`thresholds`] with a documented
//! rationale. No other file in `intelligence/` or `optimize/` may introduce a
//! bare numeric threshold; import from `thresholds` instead. This keeps behavior
//! reviewable in one place and prevents drift between builds (spec Section 8
//! determinism requirement).
//!
//! Future modules (`pressure.rs`, `health.rs`, `risk.rs`, `growth.rs`,
//! `candidates.rs`) will be added beside this file and will `use
//! crate::intelligence::thresholds::*;` as their only source of tunable values.

pub mod thresholds;
