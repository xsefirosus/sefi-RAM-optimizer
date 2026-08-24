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
//! Modules beside this file so far: [`candidates`] (P4-T2), [`growth`]
//! (P2-T8), [`health`] (P2-T4), [`pressure`] (P2-T3), [`risk`] (P2-T5). Each
//! shares the same rule: `use crate::intelligence::thresholds::*;` as its
//! only source of tunable values.

pub mod candidates;
pub mod growth;
pub mod health;
pub mod pressure;
pub mod recommendations;
pub mod risk;
pub mod thresholds;
