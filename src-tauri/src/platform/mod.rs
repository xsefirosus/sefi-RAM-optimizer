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
pub mod simulation;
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

// ── Elevation seam (plan P5-T5, spec Section 25 model) ──────────────────────

/// Whether the current process token is elevated (administrator), via
/// `OpenProcessToken` + `GetTokenInformation(TokenElevation)` — the same
/// documented pattern `system_info` has used since P1-T4, now also exposed
/// as a standalone read for privilege-aware UI. Re-exported through this
/// module so consumers above the seam never reference the submodule path.
#[cfg(windows)]
pub use self::windows::current_process_elevated;

/// One reading of THIS process (working set, CPU totals, start time, cores)
/// for the self-monitoring panel (plan P6-T2, spec Section 24). Re-exported
/// through this module so consumers above the seam never reference the
/// submodule path (no-leak rule, spec Section 4).
#[cfg(windows)]
pub use self::windows::read_self_process;

/// Non-Windows stub mirroring the Windows reader's honesty: per-field
/// absence (`None`), a real pid and core count where stdlib provides them,
/// never fabricated metrics.
#[cfg(not(windows))]
pub fn read_self_process() -> types::SelfProcessReading {
    types::SelfProcessReading {
        pid: std::process::id(),
        logical_cores: std::thread::available_parallelism()
            .map(|n| n.get() as u32)
            .unwrap_or(1),
        working_set_bytes: None,
        start_time_ms: None,
        kernel_100ns: None,
        user_100ns: None,
    }
}

/// Relaunch THIS executable with the `runas` verb plus the relaunch marker
/// argument (spec Section 25 rule 4). Reachable only from the explicit
/// user-initiated command — nothing in startup, sampling, or optimization
/// calls it. Plain shell execute: no helper service, no driver, no
/// scheduled task (spec Section 25 rule 5).
#[cfg(windows)]
pub use self::windows::{relaunch_current_exe_elevated as request_elevated_relaunch, RELAUNCH_ARG};

/// Structured outcome of a relaunch attempt. The user declining the UAC
/// prompt is a NORMAL outcome with its own variant — never an error class,
/// never an urgent failure.
#[derive(Debug, Clone, PartialEq)]
pub enum ElevationLaunchOutcome {
    /// Shell accepted the launch; the elevated instance is starting.
    Launched,
    /// The user said No at the UAC prompt on the secure desktop.
    DeclinedByUser,
    /// Anything else, with an honest reason string for the UI.
    Failed { reason: String },
}

/// Non-Windows hosts have no elevation flow to offer; the honest answer is
/// a structured failure, never a fake success and never a panic.
#[cfg(not(windows))]
pub fn request_elevated_relaunch() -> ElevationLaunchOutcome {
    ElevationLaunchOutcome::Failed {
        reason: "elevation relaunch is only implemented on Windows".to_owned(),
    }
}

/// Non-Windows stub mirroring the Windows TokenElevation seam's honesty:
/// unsupported is reported as an error, never fabricated as false.
#[cfg(not(windows))]
pub fn current_process_elevated() -> Result<bool, ProviderError> {
    Err(ProviderError::Unsupported)
}

/// Marker argument passed to the relaunched elevated instance so startup can
/// show one honest indicator. Defined once here so both the launcher and the
/// startup arg-check reference the same constant regardless of host OS.
#[cfg(not(windows))]
pub const RELAUNCH_ARG: &str = "--elevated-relaunch";

/// Honest one-glance indicator for an elevated relaunch (plan P5-T5): a
/// plain title suffix. Deliberately minimal — elevation changes access to
/// metrics, not behavior, so the UI change must be equally small.
pub fn elevated_title(base: &str) -> String {
    format!("{base} [Elevated]")
}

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

    /// P5-T5: the elevated-relaunch indicator is exactly one plain suffix —
    /// pinned so it can never grow into an urgency-styled banner.
    #[test]
    fn elevated_title_is_a_plain_suffix() {
        assert_eq!(super::elevated_title("sefiram"), "sefiram [Elevated]");
        assert_eq!(super::elevated_title(""), " [Elevated]");
    }
}
