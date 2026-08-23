//! Windows implementation of the [`crate::platform`] seam
//! (plan tasks P1-T4 and P1-T5).
//!
//! This slice implements **[`SystemProvider::system_info`] and
//! [`SystemProvider::memory_snapshot`]**; the other five trait methods are
//! documented stubs naming the task that owns them. Every call below goes
//! through **documented Win32 APIs** — absolutely no `NtQuerySystemInformation`
//! or other undocumented NT calls (spec Section 6), and no standby-list
//! interaction anywhere.
//!
//! Data sources (all documented):
//!
//! | Datum | Source |
//! |---|---|
//! | OS version/build | Registry `HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion` — `CurrentMajorVersionNumber`, `CurrentMinorVersionNumber`, `CurrentBuildNumber` (REG_SZ), `UBR` (REG_DWORD) |
//! | CPU model | Registry `HKLM\HARDWARE\DESCRIPTION\System\CentralProcessor\0` — `ProcessorNameString` |
//! | Architecture + logical cores | `GetNativeSystemInfo` |
//! | Total physical RAM | `GlobalMemoryStatusEx` → `ullTotalPhys` |
//! | Pagefile config | Registry `HKLM\SYSTEM\CurrentControlSet\Control\Session Manager\Memory Management\PagingFiles` (REG_MULTI_SZ) |
//! | Elevation | `OpenProcessToken(GetCurrentProcess())` + `GetTokenInformation(TokenElevation)` |
//! | Memory totals + commit charge/limit | `GlobalMemoryStatusEx` → `ullTotalPhys`, `ullAvailPhys`, `ullTotalPageFile`, `ullAvailPageFile` |
//! | Kernel pools + system cache bytes | `GetPerformanceInfo` → `KernelPaged`, `KernelNonpaged`, `SystemCache`, each × `PageSize` from the same struct |
//!
//! Pagefile source choice, justified (plan allows "EnumPageFiles or psapi
//! equivalent — your choice, justify"): `EnumPageFilesW` was **rejected**
//! because psapi exposes only runtime statistics there
//! (`ENUM_PAGE_FILE_INFORMATION.TotalSize/TotalInUse/PeakUsage`), while the
//! `PagefileInfo` contract (see `platform/types.rs`) is *configuration*:
//! configured initial/maximum sizes, absent for system-managed pagefiles.
//! Fabricating min/max out of runtime totals would violate the spec's
//! never-fake-a-metric rule. The documented store of paging-file
//! configuration is the `PagingFiles` REG_MULTI_SZ value — the exact value
//! the Virtual Memory control panel (sysdm.cpl) edits. Line grammar:
//! `<path> [<minMiB> <maxMiB>]`; a leading `?:` marks automatic placement,
//! and absent/non-numeric sizes mean system-managed (`None`).
//!
//! App-manifest verification (plan P1-T4): the application runs **asInvoker,
//! never requireAdministrator**. Verified 2026-08-22 at four points:
//! (1) `src-tauri/tauri.conf.json` contains no elevation/manifest override;
//! (2) `src-tauri/build.rs` calls plain `tauri_build::build()` with no
//! `WindowsAttributes::app_manifest`; (3) the installed tauri-build-2.6.3
//! template `src/windows-app-manifest.xml` embeds only the Common-Controls
//! dependency — no `<trustInfo>`/`requestedExecutionLevel` element at all
//! (`requireAdministrator` appears solely in an opt-in doc-comment example
//! we do not use); (4) the manifest compiled into this app's binary during
//! P0-T2 (`target/debug/build/sefiram-*/out/resource.rc`) is exactly that
//! template, and a Windows manifest without `requestedExecutionLevel`
//! executes at the documented default level **asInvoker**. No elevation
//! requirement exists anywhere in this repo; keep it that way.
//!

use std::mem::size_of;

use windows::core::{Error as Win32Error, HSTRING, PCWSTR};
use windows::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_FILE_NOT_FOUND, ERROR_INVALID_DATA, ERROR_INVALID_HANDLE,
    ERROR_MORE_DATA, ERROR_PATH_NOT_FOUND, ERROR_SUCCESS, HANDLE, WIN32_ERROR,
};
use windows::Win32::Security::{GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY};
use windows::Win32::System::ProcessStatus::{GetPerformanceInfo, PERFORMANCE_INFORMATION};
use windows::Win32::System::Registry::{
    RegGetValueW, HKEY_LOCAL_MACHINE, REG_ROUTINE_FLAGS, RRF_RT_REG_DWORD, RRF_RT_REG_MULTI_SZ,
    RRF_RT_REG_SZ,
};
use windows::Win32::System::SystemInformation::{
    GetNativeSystemInfo, GlobalMemoryStatusEx, MEMORYSTATUSEX, PROCESSOR_ARCHITECTURE_AMD64,
    PROCESSOR_ARCHITECTURE_ARM64, PROCESSOR_ARCHITECTURE_INTEL, SYSTEM_INFO,
};
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

use super::error::ProviderError;
use super::handle::SafeHandle;
use super::types::{
    MemorySnapshot, PagefileInfo, ProcessDetail, ProcessSnapshot, SystemInfo, TrimOutcome,
};
use super::SystemProvider;

/// Upper bound for one registry value read; every value this task reads is
/// far below it (strings ≤ 128 bytes, `PagingFiles` lists a handful of short
/// lines). Growing past the bound maps to `Os(ERROR_MORE_DATA)` instead of
/// looping forever.
const REG_MAX_BUFFER_BYTES: u32 = 16 * 1024;

/// Windows provider behind the [`SystemProvider`] seam.
///
/// Stateless: every method gathers fresh data from the OS. Cheap to share
/// (`Send + Sync` via the trait's supertraits).
#[derive(Debug, Default)]
pub struct WindowsProvider;

impl WindowsProvider {
    /// Creates a provider instance.
    pub fn new() -> Self {
        Self
    }
}

impl SystemProvider for WindowsProvider {
    /// Static host description gathered from documented sources only (module
    /// docs table). Fails with [`ProviderError`] mapped from the failing
    /// Win32 call; contains no `unwrap`/`expect`/panicking paths (spec
    /// Section 7 no-panic rule).
    fn system_info(&self) -> Result<SystemInfo, ProviderError> {
        let current_version = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion";

        // Major/minor come from their own documented REG_DWORD values; if a
        // future build ever drops them, fall back to the documented reality
        // that Windows 10/11/Server 2016+ all report 10.0 rather than failing
        // the whole snapshot over two cosmetic integers.
        let major = reg_dword_opt(current_version, "CurrentMajorVersionNumber")?.unwrap_or(10);
        let minor = reg_dword_opt(current_version, "CurrentMinorVersionNumber")?.unwrap_or(0);
        // CurrentBuildNumber is REG_SZ by design (documented); parse strictly.
        let build_text = reg_string(current_version, "CurrentBuildNumber")?;
        let build_number: u32 = build_text
            .parse()
            .map_err(|_| ProviderError::Os(ERROR_INVALID_DATA.0))?;

        // UBR is the update-package revision; when present it is folded into
        // the version string so the reported build matches what Windows
        // Settings / Task Manager show (e.g. "OS build 26200.9168").
        // Absent UBR degrades gracefully to major.minor.build.
        //
        // sefi: ceiling — `DisplayVersion` (e.g. "25H2") is deliberately not
        // surfaced: `SystemInfo` was frozen at P1-T1 together with its TS
        // mirror and carries no field for it. Upgrade path: add
        // `display_version: Option<String>` to types.rs AND
        // src/lib/types.ts in one contract change.
        let ubr = reg_dword_opt(current_version, "UBR")?;
        let mut windows_version = format!("{major}.{minor}.{build_number}");
        if let Some(ubr) = ubr {
            windows_version.push_str(&format!(".{ubr}"));
        }

        // CPU model is an identifier string, not a metric: a genuinely absent
        // registry value degrades to an honest "Unknown" label instead of
        // failing the whole snapshot. Hard OS errors still propagate.
        let cpu_model = reg_string_opt(
            r"HARDWARE\DESCRIPTION\System\CentralProcessor\0",
            "ProcessorNameString",
        )?
        .unwrap_or_else(|| "Unknown".to_string());

        // GetNativeSystemInfo is infallible (void return, documented).
        // Note: it reports the processor group of the calling process, so on
        // systems with more than 64 logical processors spread across multiple
        // groups `dwNumberOfProcessors` counts this group only — a documented
        // limitation, asserted against in the host tests.
        let mut sysinfo = SYSTEM_INFO::default();
        unsafe { GetNativeSystemInfo(&mut sysinfo) };
        let architecture = match unsafe { sysinfo.Anonymous.Anonymous.wProcessorArchitecture } {
            v if v == PROCESSOR_ARCHITECTURE_AMD64 => "x86_64",
            v if v == PROCESSOR_ARCHITECTURE_ARM64 => "arm64",
            v if v == PROCESSOR_ARCHITECTURE_INTEL => "x86",
            _ => "unknown",
        };
        let logical_cores = sysinfo.dwNumberOfProcessors;

        // dwLength must be initialized before the call (documented
        // requirement of MEMORYSTATUSEX).
        let mut status = MEMORYSTATUSEX {
            dwLength: size_of::<MEMORYSTATUSEX>() as u32,
            dwMemoryLoad: 0,
            ullTotalPhys: 0,
            ullAvailPhys: 0,
            ullTotalPageFile: 0,
            ullAvailPageFile: 0,
            ullTotalVirtual: 0,
            ullAvailVirtual: 0,
            ullAvailExtendedVirtual: 0,
        };
        unsafe { GlobalMemoryStatusEx(&mut status) }.map_err(map_hresult)?;
        let total_ram_bytes = status.ullTotalPhys;

        let pagefiles = reg_multi_sz(
            r"SYSTEM\CurrentControlSet\Control\Session Manager\Memory Management",
            "PagingFiles",
        )?
        .iter()
        .filter_map(|line| parse_paging_files_entry(line))
        .collect();

        let elevated = query_elevation()?;

        Ok(SystemInfo {
            windows_version,
            build_number,
            architecture: architecture.to_string(),
            total_ram_bytes,
            cpu_model,
            logical_cores,
            pagefiles,
            elevated,
        })
    }

    /// One system-wide memory sample (plan task P1-T5).
    ///
    /// Documented sources only — see the module docs table. Derived
    /// identities (the same ones Task Manager displays):
    ///
    /// * `used = total − available` (`ullTotalPhys − ullAvailPhys`).
    /// * `commit charge = commit limit − commit headroom`
    ///   (`ullTotalPageFile − ullAvailPageFile`; `ullAvailPageFile` is
    ///   documented as uncommitted headroom).
    /// * `commit % = charge / limit`, `None` at a zero limit.
    ///
    /// Deliberately `None`, never faked: free/zeroed list bytes (no
    /// documented API separates them from standby; needs forbidden
    /// undocumented `NtQuerySystemInformation`), Active/Standby/Modified/
    /// Zeroed, page-fault rates and paging-file usage % (rate/list counters
    /// land with PDH in plan P2-T2).
    fn memory_snapshot(&self) -> Result<MemorySnapshot, ProviderError> {
        // dwLength must be initialized before the call (documented
        // requirement of MEMORYSTATUSEX).
        let mut status = MEMORYSTATUSEX {
            dwLength: size_of::<MEMORYSTATUSEX>() as u32,
            dwMemoryLoad: 0,
            ullTotalPhys: 0,
            ullAvailPhys: 0,
            ullTotalPageFile: 0,
            ullAvailPageFile: 0,
            ullTotalVirtual: 0,
            ullAvailVirtual: 0,
            ullAvailExtendedVirtual: 0,
        };
        unsafe { GlobalMemoryStatusEx(&mut status) }.map_err(map_hresult)?;

        // sefi: ceiling — `dwMemoryLoad` (percent in use) is read-capable
        // but deliberately unsurfaced: the frozen P1-T1 `MemorySnapshot`
        // carries no such field, and inventing one would desync the TS
        // mirror contract. Upgrade path: add `memory_load_percent:
        // Option<f64>` to types.rs AND src/lib/types.ts in one contract
        // change.

        // Trust-boundary sanity: the OS documents avail ≤ total for both
        // pairs; checked math turns a hypothetical violation into a
        // ProviderError instead of an overflow panic (spec Section 7).
        let impossible_data = || ProviderError::Os(ERROR_INVALID_DATA.0);
        let total = status.ullTotalPhys;
        let used = total
            .checked_sub(status.ullAvailPhys)
            .ok_or_else(impossible_data)?;
        let available = status.ullAvailPhys;

        let commit_limit = status.ullTotalPageFile;
        let commit_usage = commit_limit
            .checked_sub(status.ullAvailPageFile)
            .ok_or_else(impossible_data)?;
        let commit_percentage = if commit_limit > 0 {
            Some(commit_usage as f64 * 100.0 / commit_limit as f64)
        } else {
            None // zero-limit host renders an em dash; 0/0 is not 0.0
        };

        // PSAPI counters come in PAGES, not bytes (plan risk note): every
        // figure below multiplies by PageSize taken from this very struct,
        // never a hardcoded 4096.
        let mut perf = PERFORMANCE_INFORMATION {
            cb: size_of::<PERFORMANCE_INFORMATION>() as u32,
            CommitTotal: 0,
            CommitLimit: 0,
            CommitPeak: 0,
            PhysicalTotal: 0,
            PhysicalAvailable: 0,
            SystemCache: 0,
            KernelTotal: 0,
            KernelPaged: 0,
            KernelNonpaged: 0,
            PageSize: 0,
            HandleCount: 0,
            ProcessCount: 0,
            ThreadCount: 0,
        };
        // cb must carry the struct size before the call (documented
        // requirement of PERFORMANCE_INFORMATION).
        unsafe { GetPerformanceInfo(&mut perf, perf.cb) }.map_err(map_hresult)?;
        if perf.PageSize == 0 {
            return Err(impossible_data());
        }

        // Pages → bytes without panic or wrap; overflow here would mean
        // structurally corrupt OS data, so it maps to ProviderError.
        let page_size = perf.PageSize;
        let pages_to_bytes = |pages: usize| -> Result<u64, ProviderError> {
            u64::try_from(pages)
                .ok()
                .and_then(|pages| pages.checked_mul(page_size as u64))
                .ok_or_else(impossible_data)
        };
        let paged_pool_bytes = Some(pages_to_bytes(perf.KernelPaged)?);
        let nonpaged_pool_bytes = Some(pages_to_bytes(perf.KernelNonpaged)?);
        let system_cache_bytes = Some(pages_to_bytes(perf.SystemCache)?);

        Ok(MemorySnapshot {
            total_physical_bytes: total,
            used_physical_bytes: used,
            available_physical_bytes: available,
            free_physical_bytes: None, // documented-API ceiling, see type docs
            active_bytes: None,        // list data lands with PDH, P2-T2
            standby_bytes: None,       // P2-T2 (PDH)
            modified_bytes: None,      // P2-T2 (PDH)
            zeroed_bytes: None,        // P2-T2 (PDH)
            commit_usage_bytes: commit_usage,
            commit_limit_bytes: commit_limit,
            commit_percentage,
            pagefile_usage_percentage: None, // rate counter, PDH, P2-T2
            paged_pool_bytes,
            nonpaged_pool_bytes,
            system_cache_bytes,
            // Rate counters need a PDH query interval; one snapshot cannot
            // honestly produce a per-second number. Both land in P2-T2.
            page_faults_per_sec: None,
            hard_page_faults_per_sec: None,
        })
    }

    /// STUB (temporary scaffolding): implemented by **plan P1-T6**
    /// (process enumeration).
    fn enumerate_processes(&self) -> Result<Vec<ProcessSnapshot>, ProviderError> {
        Err(ProviderError::Unsupported)
    }

    /// STUB (temporary scaffolding): implemented by **plan P1-T6**
    /// (detail view + lazy signature resolution).
    fn process_detail(&self, pid: u32) -> Result<ProcessDetail, ProviderError> {
        let _ = pid;
        Err(ProviderError::Unsupported)
    }

    /// STUB (temporary scaffolding): implemented by **plan P1-T6**
    /// (foreground window tracking). `None` is the trait's honest
    /// "cannot be determined" answer, so the placeholder is contract-clean.
    fn foreground_pid(&self) -> Option<u32> {
        None
    }

    /// STUB (temporary scaffolding): implemented by **plan P1-T6**
    /// (last-input-event tracking). Returns 0 until then; consumers see the
    /// placeholder only because no other provider method is wired either.
    fn user_idle_millis(&self) -> u64 {
        0
    }

    /// STUB (temporary scaffolding): implemented by **plan P3-T2**
    /// (working-set trim via EmptyWorkingSet).
    fn trim_working_set(&self, pid: u32) -> Result<TrimOutcome, ProviderError> {
        let _ = pid;
        Err(ProviderError::Unsupported)
    }
}

/// Whether the current process token is elevated (administrator).
///
/// `GetCurrentProcess` returns a **pseudo-handle** that is documented as
/// needing no close; the real kernel handle opened by `OpenProcessToken` is
/// wrapped in [`SafeHandle`], whose `Drop` performs the single close.
fn query_elevation() -> Result<bool, ProviderError> {
    let process_handle = unsafe { GetCurrentProcess() };

    let mut raw_token = HANDLE(std::ptr::null_mut());
    unsafe { OpenProcessToken(process_handle, TOKEN_QUERY, &mut raw_token) }
        .map_err(map_hresult)?;

    // Reject-at-construction RAII: from this point Drop closes the token
    // exactly once, including on every early-return below.
    let token = unsafe { SafeHandle::from_raw(raw_token)? };

    let mut elevation = TOKEN_ELEVATION { TokenIsElevated: 0 };
    let mut returned: u32 = 0;
    unsafe {
        GetTokenInformation(
            token.raw(),
            TokenElevation,
            Some((&mut elevation as *mut TOKEN_ELEVATION).cast()),
            size_of::<TOKEN_ELEVATION>() as u32,
            &mut returned,
        )
    }
    .map_err(map_hresult)?;

    Ok(elevation.TokenIsElevated != 0)
}

/// Reads a `REG_SZ` value, trimmed. Missing value is a hard error — use
/// [`reg_string_opt`] where absence is acceptable.
fn reg_string(subkey: &str, value: &str) -> Result<String, ProviderError> {
    match reg_string_opt(subkey, value)? {
        Some(text) => Ok(text),
        None => Err(ProviderError::Os(ERROR_FILE_NOT_FOUND.0)),
    }
}

/// Like [`reg_string`] but maps "value/key not found" to `Ok(None)`.
fn reg_string_opt(subkey: &str, value: &str) -> Result<Option<String>, ProviderError> {
    match reg_query_raw(subkey, value, RRF_RT_REG_SZ)? {
        Some(bytes) => {
            // UTF-16 payload, NUL-terminated (guaranteed by RegGetValueW for
            // REG_SZ). A dangling odd byte cannot occur for valid data and
            // would be dropped by as_chunks, never panicking.
            let units: Vec<u16> = bytes
                .as_chunks::<2>()
                .0
                .iter()
                .map(|pair| u16::from_le_bytes(*pair))
                .collect();
            let end = units
                .iter()
                .position(|unit| *unit == 0)
                .unwrap_or(units.len());
            Ok(Some(
                String::from_utf16_lossy(&units[..end]).trim().to_owned(),
            ))
        }
        None => Ok(None),
    }
}

/// Reads a little-endian `REG_DWORD` value; "value/key not found" maps to
/// `Ok(None)` so callers decide whether absence is tolerable.
fn reg_dword_opt(subkey: &str, value: &str) -> Result<Option<u32>, ProviderError> {
    match reg_query_raw(subkey, value, RRF_RT_REG_DWORD)? {
        Some(bytes) => {
            // Exactly four bytes expected for REG_DWORD; anything else is
            // corrupt data, surfaced as Os(ERROR_INVALID_DATA), never a panic.
            let number: u32 = <[u8; 4]>::try_from(bytes.as_slice())
                .map_err(|_| ProviderError::Os(ERROR_INVALID_DATA.0))?
                .into_iter()
                .enumerate()
                .fold(0u32, |acc, (index, byte)| {
                    acc | (u32::from(byte) << (8 * index))
                });
            Ok(Some(number))
        }
        None => Ok(None),
    }
}

/// Reads a `REG_MULTI_SZ` value into one `String` per element.
fn reg_multi_sz(subkey: &str, value: &str) -> Result<Vec<String>, ProviderError> {
    let bytes = match reg_query_raw(subkey, value, RRF_RT_REG_MULTI_SZ)? {
        Some(bytes) => bytes,
        None => return Err(ProviderError::Os(ERROR_FILE_NOT_FOUND.0)),
    };
    Ok(decode_multi_sz(&bytes))
}

/// Core registry read with a grow-on-`ERROR_MORE_DATA` retry loop.
///
/// Returns the raw value bytes, or `None` when the value (or key path) does
/// not exist — callers decide whether absence is tolerable. Every other
/// failure maps onto [`ProviderError`]; nothing panics.
fn reg_query_raw(
    subkey: &str,
    value: &str,
    flags: REG_ROUTINE_FLAGS,
) -> Result<Option<Vec<u8>>, ProviderError> {
    // Both strings must outlive the call, hence named bindings (a temporary
    // `PCWSTR(HSTRING::from(..).as_ptr())` would dangle mid-statement).
    let subkey_wide = HSTRING::from(subkey);
    let value_wide = HSTRING::from(value);

    let mut capacity: u32 = 256;
    loop {
        let mut buffer = vec![0u8; capacity as usize];
        let mut needed = capacity;
        let code = unsafe {
            RegGetValueW(
                HKEY_LOCAL_MACHINE,
                PCWSTR(subkey_wide.as_ptr()),
                PCWSTR(value_wide.as_ptr()),
                flags,
                None,
                Some(buffer.as_mut_ptr().cast()),
                Some(&mut needed),
            )
        };
        if code.0 == ERROR_SUCCESS.0 {
            buffer.truncate(needed as usize);
            return Ok(Some(buffer));
        }
        if code.0 == ERROR_MORE_DATA.0 {
            capacity = match capacity.checked_mul(2) {
                Some(doubled) if doubled <= REG_MAX_BUFFER_BYTES => doubled,
                _ => return Err(ProviderError::Os(ERROR_MORE_DATA.0)),
            };
            continue;
        }
        if code.0 == ERROR_FILE_NOT_FOUND.0 || code.0 == ERROR_PATH_NOT_FOUND.0 {
            return Ok(None);
        }
        return Err(map_win32(code));
    }
}

/// Decodes a REG_MULTI_SZ byte payload (UTF-16 units, NUL-separated,
/// double-NUL terminated) into elements; empty elements are dropped.
pub(super) fn decode_multi_sz(bytes: &[u8]) -> Vec<String> {
    let units: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u16::from_le_bytes(*pair))
        .collect();
    units
        .split(|unit| *unit == 0)
        .map(String::from_utf16_lossy)
        .filter(|element| !element.is_empty())
        .collect()
}

/// Parses one `PagingFiles` line: `<path> [<minMiB> <maxMiB>]`.
///
/// Non-numeric or missing size tokens mean system-managed (`None`), which is
/// the honest reading of e.g. `?:\pagefile.sys`. Lines with no path at all
/// yield `None`.
fn parse_paging_files_entry(line: &str) -> Option<PagefileInfo> {
    let mut tokens = line.split_whitespace();
    let path = tokens.next()?.to_owned();
    if path.is_empty() {
        return None;
    }
    let min_size_mb = tokens.next().and_then(|token| token.parse::<u64>().ok());
    let max_size_mb = tokens.next().and_then(|token| token.parse::<u64>().ok());
    Some(PagefileInfo {
        path,
        min_size_mb,
        max_size_mb,
    })
}

/// Maps a bare Win32 error code onto the provider taxonomy
/// ([`ProviderError`]).
fn map_win32(code: WIN32_ERROR) -> ProviderError {
    match code.0 {
        c if c == ERROR_ACCESS_DENIED.0 => ProviderError::AccessDenied,
        c if c == ERROR_INVALID_HANDLE.0 => ProviderError::InvalidHandle,
        c => ProviderError::Os(c),
    }
}

/// Maps a `windows`-crate [`Win32Error`] (HRESULT-carrying) onto
/// [`ProviderError`].
fn map_hresult(error: Win32Error) -> ProviderError {
    map_win32(WIN32_ERROR(win32_code_of(&error)))
}

/// Recovers the raw Win32 error code from an HRESULT created by
/// `HRESULT_FROM_WIN32` (severity bit + facility 7 = FACILITY_WIN32, low 16
/// bits carrying the code). Non-Win32 HRESULTs surface verbatim.
fn win32_code_of(error: &Win32Error) -> u32 {
    let raw = u32::from_ne_bytes(error.code().0.to_ne_bytes());
    if raw & 0xFFFF_0000 == 0x8007_0000 {
        raw & 0x0000_FFFF
    } else {
        raw
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paging_files_entry_with_explicit_sizes_parses_both_bounds() {
        // No-panic rule covers this module tree, so tests assert via match
        // instead of expect/unwrap.
        let parsed = match parse_paging_files_entry(r"C:\pagefile.sys 4096 8192") {
            Some(parsed) => parsed,
            None => panic!("entry must parse"),
        };
        assert_eq!(parsed.path, r"C:\pagefile.sys");
        assert_eq!(parsed.min_size_mb, Some(4096));
        assert_eq!(parsed.max_size_mb, Some(8192));
    }

    #[test]
    fn paging_files_system_managed_line_has_no_sizes() {
        // The shape actually present on this host (verified via reg.exe
        // during P1-T4): automatic placement, system-managed size.
        let parsed = match parse_paging_files_entry(r"?:\pagefile.sys") {
            Some(parsed) => parsed,
            None => panic!("entry must parse"),
        };
        assert_eq!(parsed.path, r"?:\pagefile.sys");
        assert_eq!(parsed.min_size_mb, None);
        assert_eq!(parsed.max_size_mb, None);
    }

    #[test]
    fn paging_files_non_numeric_tokens_degrade_to_none_not_error() {
        let parsed = match parse_paging_files_entry(r"D:\pagefile.sys auto max") {
            Some(parsed) => parsed,
            None => panic!("path present"),
        };
        assert_eq!(parsed.path, r"D:\pagefile.sys");
        assert_eq!(parsed.min_size_mb, None, "non-numeric token is not a size");
        assert_eq!(parsed.max_size_mb, None);
        assert!(
            parse_paging_files_entry("   ").is_none(),
            "no path = no entry"
        );
    }

    #[test]
    fn multi_sz_decoder_splits_elements_and_drops_empties() {
        // "alpha\0beta\0\0" as UTF-16LE, plus the final terminator.
        let mut bytes: Vec<u8> = Vec::new();
        for element in ["alpha", "beta"] {
            for unit in element.encode_utf16() {
                bytes.extend_from_slice(&unit.to_le_bytes());
            }
            bytes.extend_from_slice(&[0, 0]);
        }
        bytes.extend_from_slice(&[0, 0]);
        assert_eq!(decode_multi_sz(&bytes), vec!["alpha", "beta"]);
        assert!(
            decode_multi_sz(&[]).is_empty(),
            "empty payload = no elements"
        );
    }

    #[test]
    fn win32_code_recovery_decodes_facility_seven_hr() {
        // 0x80070005 = HRESULT_FROM_WIN32(ERROR_ACCESS_DENIED) -> 5.
        let error = Win32Error::from_hresult(windows::core::HRESULT(0x8007_0005u32 as i32));
        assert_eq!(win32_code_of(&error), 5);
        // A non-FACILITY_WIN32 HRESULT passes through unchanged.
        let other = Win32Error::from_hresult(windows::core::HRESULT(0x8000_4005u32 as i32));
        assert_eq!(win32_code_of(&other), 0x8000_4005);
    }

    #[test]
    fn access_denied_maps_to_taxonomy_variant() {
        assert_eq!(
            map_win32(WIN32_ERROR(ERROR_ACCESS_DENIED.0)),
            ProviderError::AccessDenied
        );
        assert_eq!(
            map_win32(WIN32_ERROR(ERROR_INVALID_HANDLE.0)),
            ProviderError::InvalidHandle
        );
        assert_eq!(map_win32(WIN32_ERROR(87)), ProviderError::Os(87));
    }
}
