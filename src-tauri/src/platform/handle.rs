//! RAII owner of exactly one Win32 kernel [`HANDLE`] (plan P1-T3).
//!
//! [`SafeHandle`] is the *only* place in SefiRAM where a kernel handle's
//! lifetime is managed and where [`CloseHandle`] is ever called (enforced by
//! the integration test `tests/no_closehandle_outside_handle.rs`).
//!
//! Design decisions pinned by plan P1-T3:
//!
//! - **Reject-at-construction (fail-safe).** `NULL` and `INVALID_HANDLE_VALUE`
//!   are refused at the trust boundary instead of being wrapped as an
//!   "invalid-marked" value. An accept-and-mark policy would hand callers a
//!   poison token whose every later use depends on remembering to check
//!   [`SafeHandle::is_valid`] first; rejecting turns the mistake into a
//!   construction-time [`ProviderError::InvalidHandle`].
//! - **Exclusive ownership; no `Clone`.** Deriving `Clone` would allow two
//!   owners of one raw value, and both `Drop`s would run [`CloseHandle`] on
//!   it — the second close can land on a *recycled* handle now owned by
//!   unrelated code. Correct duplication needs `DuplicateHandle` against the
//!   current process pseudo-handle; until a phase needs it, the upgrade path
//!   is an explicit `try_duplicate(&self)` method, never an auto-derive.
//!   Move semantics are the only way to transfer ownership.
//! - **`Drop` never panics.** Close failures at cleanup time are swallowed by
//!   design (see [`Drop for SafeHandle`]). sefi: ceiling — failures stay
//!   unobservable; upgrade path is forwarding into the diagnostics channel
//!   once P3 observability exists.
//! - **Double-drop honesty.** What Rust guarantees: one `Drop` per *value*
//!   and a compile error on use-after-move, so a single ownership chain can
//!   never close twice. What Rust cannot prevent: a caller handing the *same*
//!   raw integer to [`SafeHandle::from_raw`] twice — that violates the
//!   exclusivity precondition (the same class of misuse as
//!   `Vec::from_raw_parts`) and is undefined behavior by contract. The unit
//!   tests below pin the observable safe behavior around that edge.
//!
//! Note: `std::os::windows::io::OwnedHandle` already provides generic RAII,
//! but it speaks std `RawHandle`, not the `windows`-crate `HANDLE` this layer
//! is built on, and it has no mapping onto [`ProviderError`]; the plan
//! mandates a platform-owned wrapper, so this module owns that job.

use super::error::ProviderError;
use windows::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};

/// Test-only gate serializing every test in the crate that mints or closes
/// real kernel handles. `pub(crate)` since P2-T2: the PDH tests
/// (`windows/pdh.rs`) churn query handles concurrently, and Windows recycles
/// handle-table values aggressively — without this lock, probe-after-close
/// asserts can observe a *recycled* live handle (ABA) and flake.
#[cfg(test)]
pub(crate) static HANDLE_TEST_SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Exclusive owner of one live Win32 kernel handle.
///
/// Construction refuses the two sentinel values (`NULL` and
/// `INVALID_HANDLE_VALUE`, the union `HANDLE::is_invalid()` covers);
/// everything else about the wrapped value is trusted from the caller,
/// including that no other owner will ever close it.
///
/// ```compile_fail
/// // Pins the no-`Clone` decision: if someone derives/implements `Clone`,
/// // this example compiles and the doctest fails, breaking the build.
/// use sefiram_lib::platform::handle::SafeHandle;
///
/// fn duplicate<T: Clone>(value: &T) -> T {
///     value.clone()
/// }
///
/// fn main() {
///     let holder: Option<SafeHandle> = None;
///     let handle = holder.unwrap_or_else(|| unreachable!("doctest never runs"));
///     let _second_owner: SafeHandle = duplicate(&handle);
/// }
/// ```
#[derive(Debug)]
pub struct SafeHandle {
    raw: HANDLE,
}

impl SafeHandle {
    /// Takes exclusive ownership of `raw`.
    ///
    /// # Safety
    ///
    /// The caller asserts that either `raw` is one of the two sentinel values
    /// (rejected below) or `raw` is a handle **this process owns** and **no
    /// other code will ever close**: not another `SafeHandle`, not a leaked
    /// previous wrapper, not a foreign subsystem. Wrapping the same raw value
    /// twice creates two owners and is a contract violation (module docs).
    ///
    /// Errors with [`ProviderError::InvalidHandle`] for `NULL` and
    /// `INVALID_HANDLE_VALUE`; nothing is closed in that case because nothing
    /// was taken.
    pub unsafe fn from_raw(raw: HANDLE) -> Result<Self, ProviderError> {
        // Explicit sentinel check (rather than relying on `is_invalid`) so
        // both rejected values are named at the trust boundary. `HANDLE`
        // derives `PartialEq`, and both constants compare by inner pointer.
        if raw == HANDLE(std::ptr::null_mut()) || raw == INVALID_HANDLE_VALUE {
            return Err(ProviderError::InvalidHandle);
        }
        Ok(Self { raw })
    }

    /// The wrapped handle for direct Win32 calls.
    ///
    /// Borrowed view only: any copy made from the returned `HANDLE` must
    /// never be turned back into a second [`SafeHandle`] (module docs) nor be
    /// passed to anything that closes handles.
    pub fn raw(&self) -> HANDLE {
        self.raw
    }

    /// Whether the wrapped value sits outside the sentinel set.
    ///
    /// Always `true` after successful construction; kept as an accessor so
    /// call sites holding a borrowed wrapper have one obvious validity read.
    pub fn is_valid(&self) -> bool {
        !self.raw.is_invalid()
    }
}

impl Drop for SafeHandle {
    fn drop(&mut self) {
        // Defensive sentinel re-check: `from_raw` already refuses them, so
        // this merely keeps `Drop` total over the entire `HANDLE` domain even
        // if some future construction path changes.
        if self.raw.is_invalid() {
            return;
        }
        // Close failure is swallowed BY DESIGN: at cleanup time it is
        // unactionable — there is no caller left to receive a `Result`, no
        // state worth unwinding, and panicking out of `Drop` (possibly during
        // another panic's unwind) aborts the process. A failed close here can
        // only mean the handle was already stale/closed; OS call sites report
        // such conditions through `Result` while something can still act on
        // them.
        let _ = unsafe { CloseHandle(self.raw) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::windows::io::AsRawHandle;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};
    use windows::core::{Error as Win32Error, HRESULT};
    use windows::Win32::Foundation::{GetHandleInformation, ERROR_INVALID_HANDLE};
    use windows::Win32::Storage::FileSystem::{
        FileNameInfo, GetFileInformationByHandleEx, FILE_NAME_INFO,
    };

    static HANDLE_TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

    /// Mints a real kernel handle (an open temp file) and strips std's RAII
    /// with `mem::forget` so exactly one owner — the test — holds it.
    fn open_owned_kernel_handle(tag: &str) -> (HANDLE, PathBuf) {
        let mut path: PathBuf = std::env::temp_dir();
        let count = HANDLE_TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        // Include process id, thread id, and a monotonic counter so parallel
        // tests never collide on the same temp path (previously only pid+tag).
        let thread_id = format!("{:?}", std::thread::current().id());
        path.push(format!(
            "sefiram_p1t3_{tag}_{}_{}_{}.tmp",
            std::process::id(),
            thread_id.replace([' ', '(', ')'], "_"),
            count
        ));
        let file = match std::fs::File::create(&path) {
            Ok(file) => file,
            Err(error) => panic!("temp file creation failed: {error}"),
        };
        let raw = HANDLE(file.as_raw_handle());
        std::mem::forget(file);
        (raw, path)
    }

    fn cleanup(path: &PathBuf) {
        let _ = std::fs::remove_file(path);
    }

    /// Read-only liveness probe: succeeds on any live handle we own.
    fn probe_alive(raw: HANDLE) -> Result<(), Win32Error> {
        let mut flags: u32 = 0;
        unsafe { GetHandleInformation(raw, &mut flags) }
    }

    /// Recycling-immune close probe (P2-T2): a live raw *value* proves
    /// nothing after `CloseHandle` — another thread's fresh object can be
    /// occupying the recycled slot (observed as flakes once PDH tests churned
    /// query handles concurrently). So when the value is still live, the
    /// underlying object is identified via its file name: only OUR uniquely
    /// named fixture file counts as "not closed". Returns `true` when the
    /// original object is provably gone (exact `ERROR_INVALID_HANDLE`, or a
    /// live value belonging to some other/recycled object).
    ///
    /// # Panics
    /// If the probe fails with an error code other than
    /// `ERROR_INVALID_HANDLE` (that exact code is part of the P1-T3 contract).
    fn original_object_is_gone(raw: HANDLE, unique_file_name: &str) -> bool {
        let mut flags: u32 = 0;
        match unsafe { GetHandleInformation(raw, &mut flags) } {
            Err(error) => {
                assert_eq!(
                    error.code(),
                    HRESULT::from_win32(ERROR_INVALID_HANDLE.0),
                    "close probe must fail with exactly ERROR_INVALID_HANDLE"
                );
                true
            }
            Ok(()) => {
                // Value live — identify the object behind it. Buffer holds a
                // FILE_NAME_INFO with a flexible FileName array; read at most
                // what both the declared length and our buffer allow.
                let mut buffer = vec![0u8; 1024];
                let query = unsafe {
                    GetFileInformationByHandleEx(
                        raw,
                        FileNameInfo,
                        buffer.as_mut_ptr().cast(),
                        buffer.len() as u32,
                    )
                };
                if query.is_err() {
                    return true; // unreadable → cannot be our open fixture file
                }
                let info = unsafe { &*(buffer.as_ptr().cast::<FILE_NAME_INFO>()) };
                let max_chars = buffer.len() - size_of::<u32>();
                let chars = (info.FileNameLength as usize / 2).min(max_chars);
                let units = unsafe { std::slice::from_raw_parts(info.FileName.as_ptr(), chars) };
                let live_path = String::from_utf16_lossy(units).to_ascii_lowercase();
                !live_path.ends_with(&unique_file_name.to_ascii_lowercase())
            }
        }
    }

    #[test]
    fn from_raw_rejects_null_and_invalid_handle_value() {
        // Both sentinel values must bounce at the trust boundary with the
        // taxonomy variant. Nothing reaches `Drop` here because nothing was
        // taken — there is no OS interaction to observe, only the contract.
        let cases = [HANDLE(std::ptr::null_mut()), INVALID_HANDLE_VALUE];
        for raw in cases {
            let outcome = unsafe { SafeHandle::from_raw(raw) };
            match outcome {
                Ok(_) => panic!("sentinel {raw:?} must not be accepted"),
                Err(ProviderError::InvalidHandle) => {}
                Err(other) => panic!("expected InvalidHandle, got {other:?}"),
            }
        }
    }

    #[test]
    fn wraps_real_kernel_handle_is_valid_then_drop_closes_it() {
        let _guard = HANDLE_TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let (raw, path) = open_owned_kernel_handle("roundtrip");
        assert!(probe_alive(raw).is_ok(), "fixture handle must start alive");

        let holder = unsafe { SafeHandle::from_raw(raw) };
        let handle = match holder {
            Ok(handle) => handle,
            Err(error) => panic!("real handle rejected: {error:?}"),
        };
        assert!(handle.is_valid());
        assert_eq!(handle.raw(), raw, "raw() must expose the wrapped value");

        // Ownership moves; the moved-from binding becomes unusable at compile
        // time (use-after-move is E0382), so this chain drops exactly once.
        let moved = handle;
        drop(moved);

        assert!(
            original_object_is_gone(raw, "sefiram_p1t3_roundtrip"),
            "handle still alive after its single owner closed"
        );
        cleanup(&path);
    }

    #[test]
    fn same_raw_value_wrapped_twice_cannot_double_close_on_its_own() {
        let _guard = HANDLE_TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        // Caller-side contract violation: the SAME raw value enters two
        // wrappers. The type cannot prevent this (documented ceiling) — what
        // it guarantees is one `Drop` per value, never a spontaneous second
        // close. To keep the demo free of a real double-close (whose second
        // close could hit a recycled handle), the duplicate owner is leaked
        // via `mem::forget`: its `Drop` provably never runs, so exactly ONE
        // `CloseHandle` fires for this raw value in this process.
        let (raw, path) = open_owned_kernel_handle("doublewrap");
        let original = unsafe { SafeHandle::from_raw(raw) };
        let duplicated = unsafe { SafeHandle::from_raw(raw) };

        let (owner, duplicate_owner) = match (original, duplicated) {
            (Ok(owner), Ok(duplicate)) => (owner, duplicate),
            (Err(error), _) | (_, Err(error)) => panic!("fixture rejected: {error:?}"),
        };

        std::mem::forget(duplicate_owner); // opt-out: leak beats double-close
        drop(owner);

        assert!(
            original_object_is_gone(raw, "sefiram_p1t3_doublewrap"),
            "handle still alive after its single owner closed"
        );
        cleanup(&path);
    }

    #[test]
    fn drop_over_already_dead_handle_swallows_close_failure_without_panicking() {
        let _guard = HANDLE_TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        // Simulates the race the `Drop` doc comment describes: something else
        // closed the handle behind our wrapper's back before we dropped. The
        // second close fails inside `Drop` and must be swallowed silently —
        // no panic, no UB. This also pins the honest limitation that
        // `from_raw` cannot detect a stale non-sentinel handle; such states
        // are surfaced by OS call sites as `ProviderError::InvalidHandle`.
        let (raw, path) = open_owned_kernel_handle("stale");
        if let Err(error) = unsafe { CloseHandle(raw) } {
            panic!("fixture pre-close failed: {error}");
        }
        let stale = unsafe { SafeHandle::from_raw(raw) };
        let handle = match stale {
            Ok(handle) => handle,
            Err(error) => panic!("stale non-sentinel handle rejected: {error:?}"),
        };
        assert!(handle.is_valid()); // sentinel-only policy, by documentation
        drop(handle); // must not panic despite the failing inner CloseHandle
        cleanup(&path);
    }
}
