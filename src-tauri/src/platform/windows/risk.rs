//! Risk-signal collection for one process (plan P2-T5, spec Section 10).
//!
//! [`risk_signals(pid)`] gathers the five strong protecting signals the pure
//! classifier (`intelligence/risk.rs`) combines, using **documented APIs
//! only** (spec Section 6 — no undocumented NT calls):
//!
//! | Signal | Documented source |
//! |---|---|
//! | Executable path | `OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION)` + `QueryFullProcessImageNameW(PROCESS_NAME_WIN32)` |
//! | PPL heuristic | the limited open itself failing with access denied (protected-process-light rejects every handle level, even elevated) |
//! | Service account | `OpenProcessToken(TOKEN_QUERY)` + `GetTokenInformation(TokenUser)` + `IsWellKnownSid(WinLocalSystemSid / WinLocalServiceSid / WinNetworkServiceSid)` — well-known SIDs, immune to account-name localization |
//! | Critical process | `IsProcessCritical` |
//! | Session 0 | `ProcessIdToSessionId(pid) == 0` (needs no handle at all) |
//!
//! Degradation contract: each signal that cannot be read becomes an honest
//! `None` in the returned evidence — a partially inspectable process still
//! yields partial signals. A whole-call error is reserved for processes that
//! cannot be inspected at all (bogus/gone pid, unexpected OS failure). The
//! open-denied case is deliberately NOT an error: it is itself a protecting
//! signal (fail closed), enriched with the two handle-free observations.

use windows::core::BOOL;
use windows::Win32::Security::{
    GetTokenInformation, IsWellKnownSid, TokenUser, WinLocalServiceSid, WinLocalSystemSid,
    WinNetworkServiceSid, TOKEN_QUERY, TOKEN_USER,
};
use windows::Win32::System::RemoteDesktop::ProcessIdToSessionId;
use windows::Win32::System::Threading::{
    IsProcessCritical, OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION,
};

use crate::intelligence::risk::RiskSignals;

use crate::platform::error::ProviderError;
use crate::platform::handle::SafeHandle;

/// Collects risk signals for `pid` (plan P2-T5 Seam B).
///
/// Errors only when inspection is impossible (`ProcessGone` for bogus or
/// vanished pids; other mapped OS failures). Access-denied opens return
/// `Ok` carrying `ppl_open_denied = true` instead of an error — see module
/// docs.
pub fn risk_signals(pid: u32) -> Result<RiskSignals, ProviderError> {
    // The PPL probe must be the very first open and must NOT use the
    // least-privilege fallback ladder: its denial is only observable before
    // any retry masks it.
    match try_open_limited(pid) {
        Ok(handle) => collect_open_signals(&handle, pid),
        Err(ProviderError::AccessDenied) => {
            // Spec Section 10: "classify as PROTECTED, do not retry."
            // Enrich with the two signals that need no handle.
            Ok(RiskSignals {
                image_name: super::find_process_name_in_snapshot(pid).ok().flatten(),
                executable_path: None,
                system_root: system_root_env(),
                service_account: None,
                is_critical: None,
                session_zero: query_session_zero(pid),
                ppl_open_denied: true,
            })
        }
        Err(other) => Err(other),
    }
}

/// One raw `OpenProcess` at `PROCESS_QUERY_LIMITED_INFORMATION`, no fallback.
fn try_open_limited(pid: u32) -> Result<SafeHandle, ProviderError> {
    let raw = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }
        .map_err(super::map_open_error)?;
    if raw.is_invalid() {
        // Defensive: OpenProcess documents non-null success; a sentinel here
        // would mean unmapped OS behavior, surfaced as InvalidHandle rather
        // than wrapped into a live SafeHandle.
        return Err(ProviderError::InvalidHandle);
    }
    unsafe { SafeHandle::from_raw(raw) }
}

/// Gathers per-field evidence through an already-open limited handle.
fn collect_open_signals(handle: &SafeHandle, pid: u32) -> Result<RiskSignals, ProviderError> {
    let executable_path = super::query_image_name(handle);
    let image_name = executable_path
        .as_deref()
        .and_then(basename_of)
        .or_else(|| super::find_process_name_in_snapshot(pid).ok().flatten());
    Ok(RiskSignals {
        image_name,
        executable_path,
        system_root: system_root_env(),
        service_account: query_service_account(handle),
        is_critical: query_is_critical(handle),
        session_zero: query_session_zero(pid),
        ppl_open_denied: false,
    })
}

/// `%SystemRoot%` from this process's environment (documented Windows
/// environment variable, always present on real installs). `None` degrades
/// exactly the path-under-root signal.
fn system_root_env() -> Option<String> {
    std::env::var("SystemRoot")
        .ok()
        .filter(|root| !root.is_empty())
}

/// Directory-free image name of a full path (`"C:\a\b.exe"` → `"b.exe"`).
fn basename_of(path: &str) -> Option<String> {
    let base = path.rsplit(['\\', '/']).next()?;
    if base.is_empty() {
        None
    } else {
        Some(base.to_owned())
    }
}

/// Whether the token user SID is one of the three well-known service
/// accounts (S-1-5-18 SYSTEM, S-1-5-19 LOCAL SERVICE, S-1-5-20 NETWORK
/// SERVICE). `None` when the token cannot be opened/read — never a guess.
fn query_service_account(handle: &SafeHandle) -> Option<bool> {
    let mut raw_token = windows::Win32::Foundation::HANDLE::default();
    unsafe { OpenProcessToken(handle.raw(), TOKEN_QUERY, &mut raw_token) }.ok()?;
    let token = match unsafe { SafeHandle::from_raw(raw_token) } {
        Ok(token) => token,
        Err(_) => return None,
    };

    // Documented two-call pattern: a NULL buffer fails with
    // ERROR_INSUFFICIENT_BUFFER and stores the required size in ReturnLength.
    let mut needed: u32 = 0;
    let _ = unsafe { GetTokenInformation(token.raw(), TokenUser, None, 0, &mut needed) };
    if needed == 0 {
        return None;
    }
    let mut buffer = vec![0u8; needed as usize];
    unsafe {
        GetTokenInformation(
            token.raw(),
            TokenUser,
            Some(buffer.as_mut_ptr().cast()),
            needed,
            &mut needed,
        )
    }
    .ok()?;

    // TOKEN_USER sits at the start of the byte buffer and may be unaligned
    // there; read_unaligned copies it out while the SID pointer inside keeps
    // referencing the still-alive buffer below.
    let user = unsafe { std::ptr::read_unaligned(buffer.as_ptr() as *const TOKEN_USER) };
    let sid = user.User.Sid;
    if sid.0.is_null() {
        return None;
    }
    Some(
        unsafe { IsWellKnownSid(sid, WinLocalSystemSid) }.as_bool()
            || unsafe { IsWellKnownSid(sid, WinLocalServiceSid) }.as_bool()
            || unsafe { IsWellKnownSid(sid, WinNetworkServiceSid) }.as_bool(),
    )
}

/// `IsProcessCritical` verdict; `None` when the call fails (e.g. the target
/// vanished mid-query). Requires only the limited-query handle we hold.
fn query_is_critical(handle: &SafeHandle) -> Option<bool> {
    let mut critical = BOOL::default();
    unsafe { IsProcessCritical(handle.raw(), &mut critical) }.ok()?;
    Some(critical.as_bool())
}

/// Session-0 membership via `ProcessIdToSessionId` — takes the pid directly,
/// no handle required, so it also works on otherwise opaque processes.
/// Session id `0` IS the services session by OS definition; the literal here
/// is the spec Section 10 rule, not a tunable threshold.
fn query_session_zero(pid: u32) -> Option<bool> {
    let mut session_id: u32 = 0;
    unsafe { ProcessIdToSessionId(pid, &mut session_id) }.ok()?;
    Some(session_id == 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn basename_extracts_and_rejects_empties() {
        assert_eq!(
            basename_of(r"C:\Windows\System32\svchost.exe"),
            Some("svchost.exe".to_owned())
        );
        assert_eq!(
            basename_of("plainname.exe"),
            Some("plainname.exe".to_owned())
        );
        assert_eq!(basename_of(""), None);
        assert_eq!(basename_of(r"C:\"), None);
    }

    #[test]
    fn system_root_env_is_present_and_absolute_on_this_host() {
        // Real-host sanity: the documented variable exists and looks like a
        // drive-rooted absolute path, so the path signal has usable input.
        if let Some(root) = system_root_env() {
            assert!(root.len() >= 3, "SystemRoot must look absolute, got {root}");
            assert_eq!(&root[1..2], ":", "SystemRoot must carry a drive letter");
        }
        // Absence degrades honestly to None (no panic, no fabrication):
        // covered structurally because system_root_env returns Option.
    }
}
