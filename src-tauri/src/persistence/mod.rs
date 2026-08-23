//! Durable user-facing state (plan P3-T5).
//!
//! Persistence modules that back product features with on-disk JSON stores.
//! House durability contract shared by every store here (mirrors
//! [`crate::optimize::analyzer::JsonFileRevertHistory`] and
//! [`crate::optimize::cooldown::JsonFileCooldownTracker`]): injected
//! `PathBuf`, write-through on every mutation, missing file starts empty,
//! unparsable file fails **loudly** — silently resetting user data would
//! convert a persistence bug into hidden misbehavior.
//!
//! [`exclusions`] implements the [`crate::optimize::safety::ExclusionSet`]
//! seam (spec Section 19 user exclusions) so the single gate consumes it.

pub mod exclusions;

pub use self::exclusions::{ExclusionEntry, ExclusionStore, ExclusionStoreError};
