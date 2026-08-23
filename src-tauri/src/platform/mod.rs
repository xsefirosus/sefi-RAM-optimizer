//! Platform abstraction layer for SefiRAM.
//!
//! No-panic rule (spec Section 7): every Windows call made through this layer
//! returns `Result`; no `unwrap`, no `expect`, and no panicking indexing is
//! allowed anywhere in this module tree.
//!
//! No-leak rule (spec Section 4): nothing outside this `platform` module may
//! import or reference `windows-rs` types. The intelligence, optimization,
//! monitor, and UI layers depend only on [`SystemProvider`] and the plain-data
//! types re-exported beside it — never on `windows::…` paths. Enforced by the
//! integration test `tests/no_windows_outside_platform.rs`.
#![deny(clippy::unwrap_used, clippy::expect_used)]

pub mod error;
pub mod handle;
pub mod mock;
pub mod types;

/// Windows implementation of [`SystemProvider`] (plan P1-T4 onward).
/// Gated to Windows so the library still compiles on other hosts; the
/// no-leak guard test (`tests/no_windows_outside_platform.rs`) keeps every
/// `windows`-crate import inside this subtree.
#[cfg(windows)]
pub mod windows;
/// Risk-signal collector for one process (plan P2-T5). Re-exported here so
/// consumers above the seam never reference the `windows` submodule path
/// (no-leak rule, spec Section 4).
#[cfg(windows)]
pub use self::windows::risk_signals;
#[cfg(windows)]
pub use self::windows::WindowsProvider;

use self::error::ProviderError;
use self::types::{MemorySnapshot, ProcessDetail, ProcessSnapshot, SystemInfo, TrimOutcome};

/// The single seam between SefiRAM and the operating system (spec Section 4).
///
/// Abstracts every Windows call so three requirements hold at once: unit
/// testing without Windows, simulation mode (spec Section 26), and clean
/// separation of concerns.
///
/// No-leak rule (spec Section 4): implementors keep all `windows-rs` usage
/// inside `platform/`; consumers of this trait must never depend on
/// `windows::` types directly.
pub trait SystemProvider: Send + Sync {
    /// Static host description (OS version/build/arch, RAM, CPU, pagefiles,
    /// elevation). Never changes while the app runs; may be cached freely.
    fn system_info(&self) -> Result<SystemInfo, ProviderError>;
    /// One system-wide memory sample in time (spec Section 6 metrics).
    fn memory_snapshot(&self) -> Result<MemorySnapshot, ProviderError>;
    /// Every visible process as one row each (spec Section 7); access-denied
    /// rows degrade to name+pid with `access_denied: true` instead of failing.
    fn enumerate_processes(&self) -> Result<Vec<ProcessSnapshot>, ProviderError>;
    /// Full detail view for one process, publisher/signature fields lazily
    /// resolved (never during enumeration).
    fn process_detail(&self, pid: u32) -> Result<ProcessDetail, ProviderError>;
    /// OS handle of the foreground window's process, or `None` when it cannot
    /// be determined honestly.
    fn foreground_pid(&self) -> Option<u32>;
    /// Milliseconds since the last user input on the active session.
    fn user_idle_millis(&self) -> u64;
    /// Attempt one working-set trim on `pid`; access-denied and process-gone
    /// are recorded in [`TrimOutcome::error`](self::types::TrimOutcome::error),
    /// not surfaced as failed calls.
    fn trim_working_set(&self, pid: u32) -> Result<TrimOutcome, ProviderError>;
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Compile-time proofs of the two properties later phases rely on:
    /// providers are swapped behind `Arc<dyn SystemProvider>` (P0-T2 app
    /// state), which needs both object safety and a shareable trait object.
    #[test]
    fn system_provider_is_object_safe_and_shareable() {
        // Object safety: the trait is usable behind `dyn`.
        let _takes_dyn: fn(&dyn SystemProvider) = |_provider: &dyn SystemProvider| {};
        // Shareability: `Send + Sync` carries from the supertrait to the
        // trait object itself.
        fn assert_send_sync<T: ?Sized + Send + Sync>() {}
        assert_send_sync::<dyn SystemProvider>();
    }
}
