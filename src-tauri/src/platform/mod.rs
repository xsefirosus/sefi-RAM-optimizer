//! Platform abstraction layer for SefiRAM.
//!
//! No-panic rule (spec Section 7): every Windows call made through this layer
//! returns `Result`; no `unwrap`, no `expect`, and no panicking indexing is
//! allowed anywhere in this module tree.
//!
//! The [`crate::platform`] `SystemProvider` trait itself lands in Phase 1
//! (task P1-T2); this module exists now to anchor its lint contract early.
#![deny(clippy::unwrap_used, clippy::expect_used)]

pub mod error;
pub mod types;
