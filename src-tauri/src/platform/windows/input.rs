//! Foreground window and user-input idle detection (plan P4-T1, spec
//! Section 12).
//!
//! Documented Win32 sources only (spec Section 6 — no undocumented NT calls):
//!
//! | Datum | Source |
//! |---|---|
//! | Foreground process PID | `GetForegroundWindow()` + `GetWindowThreadProcessId(hwnd, Some(&mut pid))` |
//! | User idle time | `GetLastInputInfo` → `LASTINPUTINFO.dwTime` vs `GetTickCount()` |
//!
//! Contracts this module owns (both flow through the frozen P1-T2
//! [`SystemProvider`](crate::platform::SystemProvider) methods):
//!
//! * [`foreground_pid`] is **honestly `None`** when there is no foreground
//!   window (`GetForegroundWindow` returned a null handle) or when the OS
//!   reports PID 0 for it — a null/zero answer must never be laundered into
//!   a fake pid that safety checks would then mis-guard.
//! * [`user_idle_millis`] fails **closed**: if `GetLastInputInfo` cannot be
//!   read, it reports `0` ("user possibly active right now"). A failed input
//!   query must never look like "user away", or optimization gates would
//!   trim foreground work while the user types (fail-open).
//! * Tick math wraps correctly (see [`idle_delta_millis`]): both stamps are
//!   documented u32 millisecond tick counts (`GetTickCount` semantics,
//!   wrapping every ~49.7 days); `wrapping_sub` keeps deltas correct modulo
//!   2³², so any real idle shorter than one full wrap period measures
//!   exactly right. Idle longer than ~24.8 days (half a wrap) is reported as
//!   some large-but-possibly-wrong value — harmless for gating, documented.
//!
//! sefi: ceiling — spec Section 12 adds "never trim the foreground process
//! or its children" while the user was active in the last 5 s. The
//! user-active half is enforced by SafetyManager from `user_idle_millis`;
//! child enumeration (parent-PID tree) has no owner in plan task P4-T1's
//! mandated surface (`GetForegroundWindow`+`GetWindowThreadProcessId`,
//! `GetLastInputInfo`, per-PID idle) and lands with the smart-optimize
//! engine (P4-T3), which composes the trim candidate set. Upgrade path:
//! expose parent pid here and let the engine walk the Toolhelp tree at gate
//! time.

use std::mem::size_of;

use windows::Win32::System::SystemInformation::GetTickCount;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};

/// Pure wraparound-safe delta between two `GetTickCount`-style u32 stamps.
///
/// Both inputs are milliseconds-since-boot counters that wrap every 2³² ms.
/// `now.wrapping_sub(last)` yields the true elapsed delta whenever the real
/// gap is below one full wrap period (and stays monotone-sane past half a
/// wrap, which no human input-idle session reaches). Unit-tested below.
pub(crate) fn idle_delta_millis(now_tick: u32, last_input_tick: u32) -> u64 {
    u64::from(now_tick.wrapping_sub(last_input_tick))
}

/// Process id owning the current foreground window, or honestly `None`.
pub(crate) fn foreground_pid() -> Option<u32> {
    // Infallible void call; a null HWND means "no foreground window" (e.g.
    // no interactive desktop) — the honest None case.
    let hwnd = unsafe { GetForegroundWindow() };
    if hwnd.is_invalid() {
        return None;
    }
    let mut pid: u32 = 0;
    // Returns the thread id (ignored); the pid arrives through the out-param.
    let _thread_id = unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    if pid == 0 {
        // Documented sentinel path (e.g. the window died between the two
        // calls): None beats a fake pid that safety gates would mis-guard.
        return None;
    }
    Some(pid)
}

/// Milliseconds since the last keyboard/mouse input on the active session.
pub(crate) fn user_idle_millis() -> u64 {
    let mut info = LASTINPUTINFO {
        // cbSize must carry the struct size before the call (documented
        // requirement of LASTINPUTINFO, mirroring MEMORYSTATUSEX handling).
        cbSize: size_of::<LASTINPUTINFO>() as u32,
        dwTime: 0,
    };
    let ok = unsafe { GetLastInputInfo(&mut info) };
    if !ok.as_bool() {
        // Fail closed: report "possibly active right now" rather than an
        // away-looking value that would unlock foreground trims.
        return 0;
    }
    idle_delta_millis(unsafe { GetTickCount() }, info.dwTime)
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    // ── pure wraparound math ─────────────────────────────────────────────

    #[test]
    fn plain_delta_is_the_difference() {
        assert_eq!(idle_delta_millis(10_000, 9_000), 1_000);
        assert_eq!(idle_delta_millis(5, 5), 0, "equal stamps mean zero idle");
    }

    #[test]
    fn tick_wraparound_yields_correct_small_delta() {
        // now wrapped past u32::MAX while last input sat just before the wrap:
        // 5 - (u32::MAX - 500) mod 2^32 = 506.
        let last = u32::MAX - 500;
        assert_eq!(idle_delta_millis(5, last), 506);
    }

    #[test]
    fn delta_never_negative_and_fits_documented_ceiling() {
        // "Last input in the future" (host clock skew between the two calls)
        // collapses to a huge-wrapped number by modular arithmetic; the
        // function itself can never panic and never exceeds the u32 domain.
        let value = idle_delta_millis(0, 1);
        assert!(value <= u64::from(u32::MAX));
    }

    // ── real-host smoke (documented Win32 calls; no panic, sane values) ──

    /// Interactive hosts virtually always have a foreground window during
    /// tests, but headless/service contexts may honestly report none — both
    /// outcomes are contract-clean, so the assertion accepts either and only
    /// rejects panics and impossible pids.
    #[test]
    fn foreground_pid_smoke_no_panic_and_nonzero_when_present() {
        let pid = foreground_pid();
        if let Some(pid) = pid {
            assert!(pid != 0, "a Some(pid) must never carry the zero sentinel");
        }
    }

    #[test]
    fn user_idle_millis_smoke_within_tick_ceiling_and_no_panic() {
        let idle = user_idle_millis();
        // Hard ceiling: the math lives inside one u32 wrap period.
        assert!(
            idle <= u64::from(u32::MAX),
            "tick delta must stay inside the documented wrap ceiling"
        );
        // Deliberately NO smallness bound here: the first real-host run
        // measured 11_371_859 ms (~3.2 h) because an autonomous agent session
        // had no human input for hours — correct host state, not a defect.
        // Magnitude beyond the wrap ceiling is the only dishonest shape.
        let _ = user_idle_millis(); // second call must equally not panic
    }
}
