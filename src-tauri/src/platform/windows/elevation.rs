//! Elevation relaunch (plan P5-T5, spec Section 25 model).
//!
//! Spec Section 25 resolves the elevation tension with six rules. The ones
//! this module implements:
//!
//! 1. Launch unelevated by default — ALWAYS (manifest stays `asInvoker`,
//!    verified in Phase 1; this module adds no manifest change).
//! 4. Relaunching elevated uses `ShellExecuteEx` with the `runas` verb,
//!    triggered only by explicit user action, with a dialog explaining
//!    exactly what elevation enables (that dialog lives above the seam, in
//!    the frontend; the backend here can never self-trigger — the function
//!    below is only reachable from the `request_elevation` command, which is
//!    only invoked from a user click).
//! 5. Never a helper service, driver, or scheduled task — the relaunch is a
//!    plain shell execute of the SAME executable the user already runs.
//!
//! The outcome crosses the seam as the plain-data
//! [`ElevationLaunchOutcome`](crate::platform::ElevationLaunchOutcome) enum;
//! classification of the raw Win32 error happens here where the constants
//! live, and the command layer maps it to the serde wire.

use windows::core::PCWSTR;
use windows::Win32::Foundation::ERROR_CANCELLED;
use windows::Win32::UI::Shell::{ShellExecuteExW, SEE_MASK_NOASYNC, SHELLEXECUTEINFOW};
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

use crate::platform::ElevationLaunchOutcome;

/// Marker argument passed to the relaunched elevated instance so startup can
/// show one honest indicator (`--elevated-relaunch`). Nothing else changes:
/// the elevated instance runs the exact same code paths and safety gates.
pub const RELAUNCH_ARG: &str = "--elevated-relaunch";

/// Pure classifier from a `ShellExecuteExW` call result to the structured
/// outcome. `ERROR_CANCELLED` (1223) means the user said NO at the UAC
/// prompt on the secure desktop — that is a normal, expected outcome and is
/// reported as its own variant, never as an urgent failure.
fn classify(launched: bool, last_error: u32) -> ElevationLaunchOutcome {
    if launched {
        return ElevationLaunchOutcome::Launched;
    }
    if last_error == ERROR_CANCELLED.0 {
        return ElevationLaunchOutcome::DeclinedByUser;
    }
    ElevationLaunchOutcome::Failed {
        reason: format!("ShellExecuteEx failed (Win32 error {last_error})"),
    }
}

/// Original Win32 error code carried by a windows-crate call failure. The
/// crate folds the documented `BOOL` + `SetLastError` contract of
/// `ShellExecuteExW` into an `HRESULT` with facility 7 (WIN32); this
/// recovers the plain code (1223 etc.) the classifier compares against.
fn win32_code_from_error(err: &windows::core::Error) -> u32 {
    let raw = err.code().0 as u32;
    if (raw >> 16) == 0x8007 {
        raw & 0xFFFF
    } else {
        raw
    }
}

/// NUL-terminated UTF-16 buffer for a `PCWSTR` parameter.
fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Relaunch THIS executable with the `runas` verb plus the
/// [`RELAUNCH_ARG`] marker (spec Section 25 rule 4). One documented-API call,
/// no helper anything: `ShellExecuteExW` shows the UAC prompt on the secure
/// desktop and, on consent, starts a second instance of the same binary that
/// Windows then elevates per its manifest.
///
/// Never panics; every failure path returns a structured outcome. The caller
/// decides what happens next (the command layer schedules a graceful exit of
/// the unelevated instance ONLY after a confirmed `Launched`).
pub fn relaunch_current_exe_elevated() -> ElevationLaunchOutcome {
    let exe_path = match std::env::current_exe() {
        Ok(path) => path,
        Err(err) => {
            return ElevationLaunchOutcome::Failed {
                reason: format!("cannot resolve current executable path: {err}"),
            }
        }
    };
    let exe_string = match exe_path.to_str() {
        Some(text) => text.to_owned(),
        None => {
            return ElevationLaunchOutcome::Failed {
                reason: "current executable path is not valid Unicode".to_owned(),
            }
        }
    };

    // Buffers must outlive the call below — they are declared before the
    // SHELLEXECUTEINFOW and dropped after it.
    let file_wide = wide(&exe_string);
    let verb_wide = wide("runas");
    let params_wide = wide(RELAUNCH_ARG);

    let mut info = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOASYNC,
        lpVerb: PCWSTR(verb_wide.as_ptr()),
        lpFile: PCWSTR(file_wide.as_ptr()),
        lpParameters: PCWSTR(params_wide.as_ptr()),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };

    // SEE_MASK_NOASYNC makes the call synchronous: when it reports success
    // the elevated process has actually been started by the shell.
    let launch_result = unsafe { ShellExecuteExW(&mut info) };
    match launch_result {
        Ok(()) => classify(true, 0),
        Err(err) => classify(false, win32_code_from_error(&err)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn success_classifies_as_launched() {
        assert_eq!(classify(true, 0), ElevationLaunchOutcome::Launched);
    }

    #[test]
    fn error_cancelled_maps_to_declined_by_user() {
        // 1223 = ERROR_CANCELLED: the user pressed "No" at the UAC prompt.
        assert_eq!(
            classify(false, ERROR_CANCELLED.0),
            ElevationLaunchOutcome::DeclinedByUser
        );
        // A cancelled launch is never dressed up as an arbitrary failure.
        assert_ne!(classify(false, 5), ElevationLaunchOutcome::DeclinedByUser);
    }

    #[test]
    fn other_errors_carry_the_win32_code_in_the_reason() {
        match classify(false, 5) {
            ElevationLaunchOutcome::Failed { reason } => {
                assert!(
                    reason.contains('5'),
                    "reason should carry the code: {reason}"
                );
                assert!(reason.contains("ShellExecuteEx"), "{reason}");
            }
            other => panic!("expected Failed, got {other:?}"),
        }
    }

    #[test]
    fn wide_buffers_are_nul_terminated_utf16() {
        let buf = wide("abc");
        assert_eq!(buf, vec![b'a' as u16, b'b' as u16, b'c' as u16, 0]);
        assert_eq!(wide(""), vec![0]);
    }

    /// The windows crate folds `SetLastError` codes into facility-7
    /// HRESULTs; the decoder must recover 1223 exactly so the declined-UAC
    /// classification can never miss.
    #[cfg(windows)]
    #[test]
    fn win32_code_decoder_recovers_cancelled_from_hresult() {
        use windows::core::Error as Win32Error;
        // 0x8007 = facility WIN32; from_win32 is the exact fold the crate
        // performs on SetLastError values.
        let err = Win32Error::from(windows::core::HRESULT::from_win32(1223));
        assert_eq!(win32_code_from_error(&err), 1223);
        assert_eq!(
            classify(false, win32_code_from_error(&err)),
            ElevationLaunchOutcome::DeclinedByUser
        );
    }

    /// Plan-mandated real-host check: the public TokenElevation seam answers
    /// with an honest boolean (never an error) on the actual process token.
    /// This host may legitimately be either elevated or not — both are Ok.
    #[cfg(windows)]
    #[test]
    fn current_process_elevated_returns_ok_bool_on_real_host() {
        use crate::platform::SystemProvider;
        // No-panic rule covers this module tree, so the assertion goes
        // through match instead of expect.
        let elevated = match crate::platform::current_process_elevated() {
            Ok(flag) => flag,
            Err(err) => panic!("current_process_elevated must be Ok(bool), got {err:?}"),
        };
        // Sanity: the flag agrees with the system_info surface that reads
        // the same token through the provider (P1-T4).
        let info = match crate::platform::WindowsProvider::new().system_info() {
            Ok(info) => info,
            Err(err) => panic!("system_info on real host: {err:?}"),
        };
        assert_eq!(
            elevated, info.elevated,
            "two TokenElevation readers must agree"
        );
    }
}
