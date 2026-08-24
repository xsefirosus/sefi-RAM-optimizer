//! Opt-in autostart policy (plan P5-T4, spec Section 21).
//!
//! Spec Section 11 forbids registry modification **for optimization
//! purposes**; Section 21 carves out exactly one exception — autostart,
//! opt-in only, under HKCU only, with toggle-off fully removing the entry.
//! This module is the single policy seam for that exception:
//!
//! * The ONLY registry writer is [`tauri_plugin_autostart::AutoLaunchManager`]
//!   (tauri-plugin-autostart 2.5.1 → auto-launch 0.5.0, whose Windows
//!   backend was source-audited for this task: every read and write goes
//!   through `RegKey::predef(HKEY_CURRENT_USER)`; nothing ever touches
//!   HKLM, scheduled tasks, or services). The managed value lives at
//!   [`RUN_KEY_DOC`] under the app name (`sefiram`, from the Tauri package
//!   name), data = current executable path.
//! * [`op_for`] is the pure decision: given the desired state and whether
//!   the registry currently holds our entry, which operation (if any) keeps
//!   them equal. Enable is an idempotent overwrite (`set_value`); disable
//!   must be guarded because deleting an absent value errors.
//! * [`apply_desired`] probes then acts through the plugin manager — the
//!   ONE route shared by the tray menu handler, the settings command, and
//!   startup application. No other call site may touch the manager.
//!
//! Invariant maintained across all mutation sites: persisted
//! `settings.general.start_with_windows == true` ⇔ our Run-key entry is
//! present. Startup re-applies the durable preference idempotently, so any
//! divergence (hand-deleted key, crashed toggle) reconverges at boot.

use tauri_plugin_autostart::AutoLaunchManager;

/// Exact registry location of the single permitted persistence exception
/// (spec Section 21). Documentation constant — code never parses it; the
/// plugin owns the real path.
pub const RUN_KEY_DOC: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";

/// Registry operations that keep our Run-key entry equal to the desired
/// state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AutostartOp {
    /// Desired ON: (re)write the entry. Overwriting an existing value with
    /// identical content is what makes repeated startups idempotent.
    Write,
    /// Desired OFF and the entry exists: remove it fully.
    Delete,
    /// Desired OFF and no entry exists: do nothing (a blind delete would
    /// error on the absent value and make toggle-off non-idempotent).
    Nothing,
}

/// Pure decision seam: which operation brings the registry from `present`
/// to `desired`. Total, panic-free, deterministic.
///
/// | desired | present | op       |
/// |---------|---------|----------|
/// | true    | false   | `Write`  |
/// | true    | true    | `Write`  (idempotent overwrite) |
/// | false   | true    | `Delete` |
/// | false   | false   | `Nothing`|
#[must_use]
pub fn op_for(desired: bool, present: bool) -> AutostartOp {
    match (desired, present) {
        // ON: write unconditionally — set_value overwrites, so re-asserting
        // an already-present entry is the startup idempotence mechanism.
        (true, _) => AutostartOp::Write,
        // OFF with entry: remove it fully (spec Section 21 removal guarantee).
        (false, true) => AutostartOp::Delete,
        // OFF without entry: nothing; a blind delete errors on absence.
        (false, false) => AutostartOp::Nothing,
    }
}

/// Apply `desired` to the OS via the plugin manager, idempotently.
///
/// Probes the live state FIRST and fails loud when even the probe fails:
/// this module never mutates the registry blindly (fail-closed — if we
/// cannot observe, we refuse to act). Errors are returned as plain strings
/// (house seam shape); callers decide whether to log or surface them.
///
/// # Errors
/// Plain string when the probe, enable, or disable call fails.
pub fn apply_desired(manager: &AutoLaunchManager, desired: bool) -> Result<(), String> {
    // Fail-closed probe: refuse to mutate when the current state is
    // unobservable (a broken plugin/backend must never guess).
    let present = manager
        .is_enabled()
        .map_err(|err| format!("autostart probe failed: {err}"))?;
    match op_for(desired, present) {
        AutostartOp::Nothing => Ok(()),
        AutostartOp::Write => manager.enable().map_err(|err| err.to_string()),
        AutostartOp::Delete => manager.disable().map_err(|err| err.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::{op_for, AutostartOp};

    #[test]
    fn op_for_covers_the_full_decision_matrix() {
        // Desired ON: always write — overwriting is the idempotence
        // mechanism that lets every startup re-assert the preference.
        assert_eq!(op_for(true, false), AutostartOp::Write);
        assert_eq!(op_for(true, true), AutostartOp::Write);
        // Desired OFF with entry present: remove it fully (spec Section 21).
        assert_eq!(op_for(false, true), AutostartOp::Delete);
        // Desired OFF and already absent: nothing — a blind delete would
        // error on the missing value and break toggle-off idempotence.
        assert_eq!(op_for(false, false), AutostartOp::Nothing);
    }

    #[test]
    fn ops_are_total_and_deterministic() {
        for desired in [true, false] {
            for present in [true, false] {
                let a = op_for(desired, present);
                let b = op_for(desired, present);
                assert_eq!(a, b, "decision must be deterministic");
            }
        }
    }

    #[test]
    fn doc_constant_names_the_exact_spec_path() {
        // Spec Section 21 names this exact path; SECURITY.md repeats it.
        assert!(super::RUN_KEY_DOC.starts_with(r"HKCU\Software\Microsoft"));
        assert!(super::RUN_KEY_DOC.ends_with(r"CurrentVersion\Run"));
        assert!(!super::RUN_KEY_DOC.to_ascii_lowercase().contains("hklm"));
    }
}
