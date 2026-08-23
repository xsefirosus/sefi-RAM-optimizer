//! Working-set trim primitive (plan P3-T2) — EmptyWorkingSet behind the
//! [`crate::platform::SystemProvider::trim_working_set`] seam.
//!
//! Semantics fixed by spec Section 11 and the plan task:
//!
//! * The target process handle is opened **once, at the moment of call**,
//!   with `PROCESS_QUERY_INFORMATION | PROCESS_SET_QUOTA` (the documented
//!   access rights `EmptyWorkingSet` requires), wrapped in [`SafeHandle`],
//!   and released when this call's scope ends — no long-lived process
//!   handles exist anywhere in SefiRAM, which removes the whole stale-handle
//!   failure class by construction.
//! * Working-set sizes are read before and after via
//!   `GetProcessMemoryInfo` → `PROCESS_MEMORY_COUNTERS_EX.WorkingSetSize`
//!   (the same documented source enumeration uses).
//! * **Access denied and process-gone are normal outcomes**, recorded in
//!   [`TrimOutcome::error`] on an `Ok` result — they are expected shapes of
//!   reality (protected targets, vanishing targets), not provider failures.
//!   `Err` is reserved for unexpected OS errors.

use std::mem::size_of;

use windows::Win32::System::ProcessStatus::{
    EmptyWorkingSet, GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX,
};
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_QUERY_INFORMATION, PROCESS_SET_QUOTA,
};

use crate::platform::error::ProviderError;
use crate::platform::handle::SafeHandle;
use crate::platform::types::TrimOutcome;

use super::{map_hresult, map_open_error};

/// Attempts one working-set trim on `pid` (plan P3-T2, spec Section 11).
///
/// Call shape, fixed by the plan task:
///
/// 1. **Open once, at the moment of call**, with
///    `PROCESS_QUERY_INFORMATION | PROCESS_SET_QUOTA` — the documented access
///    rights `EmptyWorkingSet` requires. Unlike enumeration's least-privilege
///    ladder there is deliberately no fallback attempt: the trim operation
///    itself defines its rights, a denied open is a *normal outcome* (see
///    below), and retrying with different rights would only double the
///    failures on protected targets.
/// 2. Pre-measure via `GetProcessMemoryInfo`
///    (`PROCESS_MEMORY_COUNTERS_EX.WorkingSetSize`) — the same documented
///    source enumeration uses, so trim receipts and table rows can never
///    disagree about "bytes".
/// 3. `EmptyWorkingSet` on the wrapped handle.
/// 4. Post-measure through the same source.
///
/// The handle lives in [`SafeHandle`] RAII and is released when this call's
/// scope ends; nothing is stored, so no stale process handle can ever exist.
///
/// Outcome semantics (spec Section 11): access-denied and process-gone are
/// **normal outcomes** recorded in [`TrimOutcome::error`] on an `Ok` result —
/// they are expected shapes of reality (protected targets, vanishing
/// targets), never provider failures. `Err` is reserved for unexpected OS
/// errors. When the trim did not run (or did not complete), `pre` honestly
/// reads `0` if it could not be measured and `post` stays `None`.
///
/// Physics honesty: `post` may equal `pre` when trimmed pages soft-fault
/// back between the two measurements — expected behavior of a real system,
/// not a defect. Judging whether a trim "stuck" belongs to the analyzer
/// (plan P3-T3), never to this primitive.
pub fn trim_working_set(pid: u32) -> Result<TrimOutcome, ProviderError> {
    let requested = PROCESS_QUERY_INFORMATION | PROCESS_SET_QUOTA;
    let raw = match unsafe { OpenProcess(requested, false, pid) } {
        Ok(raw) => raw,
        Err(open_error) => return settle(0, map_open_error(open_error)),
    };
    // Successful `OpenProcess` never yields a sentinel, so this is
    // infallible in practice; `?` still routes a hypothetical surprise into
    // the Err channel reserved for unexpected failures.
    let handle = unsafe { SafeHandle::from_raw(raw)? };

    let pre = match working_set_bytes(&handle) {
        Ok(bytes) => bytes,
        Err(mapped) => return settle(0, mapped),
    };

    if let Err(trim_error) = unsafe { EmptyWorkingSet(handle.raw()) } {
        return settle(pre, map_hresult(trim_error));
    }

    let post = match working_set_bytes(&handle) {
        Ok(bytes) => bytes,
        Err(mapped) => return settle(pre, mapped),
    };

    Ok(TrimOutcome {
        pre_working_set_bytes: pre,
        post_working_set_bytes: Some(post),
        error: None,
    })
}

/// Classifies a mapped failure as either a **normal refusal** (`Some(reason)`
/// recorded in [`TrimOutcome::error`]) or an unexpected OS failure (`None`,
/// which becomes an `Err`). Denial stays verbatim; every existing
/// [`super::is_process_gone`] marker normalizes to [`ProviderError::ProcessGone`]
/// so receipts use taxonomy vocabulary instead of raw marker codes.
fn refusal_of(error: ProviderError) -> Option<ProviderError> {
    if error == ProviderError::AccessDenied {
        Some(error)
    } else if super::is_process_gone(&error) {
        Some(ProviderError::ProcessGone)
    } else {
        None
    }
}

/// The honest shape of a refused or incomplete trim: no post measurement,
/// reason recorded, nothing fabricated.
fn refused(pre: u64, reason: ProviderError) -> TrimOutcome {
    TrimOutcome {
        pre_working_set_bytes: pre,
        post_working_set_bytes: None,
        error: Some(reason),
    }
}

/// Single settlement point shared by every failure site: normal refusals
/// become `Ok(outcome)`, unexpected failures stay `Err`.
fn settle(pre: u64, error: ProviderError) -> Result<TrimOutcome, ProviderError> {
    match refusal_of(error) {
        Some(reason) => Ok(refused(pre, reason)),
        None => Err(error),
    }
}

/// Current working set in bytes via `GetProcessMemoryInfo` (documented API,
/// same source as enumeration). `usize` → `u64` cannot truncate on any
/// supported pointer width, so the cast is lossless.
fn working_set_bytes(handle: &SafeHandle) -> Result<u64, ProviderError> {
    let mut counters = PROCESS_MEMORY_COUNTERS_EX {
        cb: size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32,
        PageFaultCount: 0,
        PeakWorkingSetSize: 0,
        WorkingSetSize: 0,
        QuotaPeakPagedPoolUsage: 0,
        QuotaPagedPoolUsage: 0,
        QuotaPeakNonPagedPoolUsage: 0,
        QuotaNonPagedPoolUsage: 0,
        PagefileUsage: 0,
        PeakPagefileUsage: 0,
        PrivateUsage: 0,
    };
    unsafe {
        GetProcessMemoryInfo(
            handle.raw(),
            (&mut counters as *mut PROCESS_MEMORY_COUNTERS_EX).cast(),
            counters.cb,
        )
    }
    .map_err(map_hresult)?;
    Ok(counters.WorkingSetSize as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refusal_classification_separates_normal_outcomes_from_unexpected() {
        assert_eq!(
            refusal_of(ProviderError::AccessDenied),
            Some(ProviderError::AccessDenied),
            "denial stays verbatim"
        );
        assert_eq!(
            refusal_of(ProviderError::ProcessGone),
            Some(ProviderError::ProcessGone)
        );
        // Every existing is_process_gone marker normalizes to ProcessGone so
        // recorded receipts use the taxonomy vocabulary, not raw codes.
        assert_eq!(
            refusal_of(ProviderError::InvalidHandle),
            Some(ProviderError::ProcessGone)
        );
        assert_eq!(
            refusal_of(ProviderError::Os(299)),
            Some(ProviderError::ProcessGone)
        );
        assert_eq!(
            refusal_of(ProviderError::Os(87)),
            Some(ProviderError::ProcessGone)
        );
        // Unexpected OS failures are not refusals: they propagate as Err.
        assert_eq!(refusal_of(ProviderError::Os(1260)), None);
        assert_eq!(refusal_of(ProviderError::Unsupported), None);
        assert_eq!(refusal_of(ProviderError::CounterUnavailable), None);
    }
}
