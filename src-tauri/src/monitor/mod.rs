//! System monitoring — tiered polling and event emission (spec Section 5).
//!
//! Polling lives in Rust, not the frontend. A single background thread
//! (see [`sampler`]) owns the loop and emits `memory://snapshot` and
//! `process://snapshot` via Tauri events. The frontend subscribes via
//! `listen()` — never `setInterval`.

pub mod cpu;
pub mod growth_tracker;
pub mod history;
pub mod idle;
pub mod sampler;
pub mod self_monitor;
