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
//!
//! [`settings`] (plan P5-T3, spec Section 23) is the versioned preferences
//! store. It deliberately diverges from the loud-corrupt rule above: a
//! broken settings file degrades to defaults with a warning instead of
//! failing startup — settings carry no safety intent (module docs explain).

pub mod exclusions;
pub mod settings;

pub use self::exclusions::{ExclusionEntry, ExclusionStore, ExclusionStoreError};
pub use self::settings::{
    Settings, SettingsStore, SettingsStoreError, SharedSettings, ThemeSetting, SCHEMA_VERSION,
};
