//! Windows implementation of the [`crate::platform`] seam
//! (plan tasks P1-T4, P1-T5, and P1-T6).
//!
//! This slice implements **[`SystemProvider::system_info`],
//! [`SystemProvider::memory_snapshot`], [`SystemProvider::enumerate_processes`],
//! and [`SystemProvider::process_detail`]** plus (since P3-T2)
//! [`SystemProvider::trim_working_set`] via the [`process`] submodule; the
//! other two trait methods are documented stubs naming the task that owns
//! them. Every call below goes through **documented Win32 APIs** — absolutely
//! no `NtQuerySystemInformation` or other undocumented NT calls (spec
//! Section 6), and no standby-list interaction anywhere.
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
//! | Process list (PID, image name, threads) | `CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS)` + `Process32FirstW`/`Process32NextW` (`cntThreads` for thread count) |
//! | Per-process memory (working set, private bytes, commit, peak, pools, faults) | `GetProcessMemoryInfo` with `PROCESS_MEMORY_COUNTERS_EX` (`PrivateUsage` for private bytes, `cb` set to struct size) |
//! | Per-process times (start time) | `GetProcessTimes` → `FILETIME` → Unix millis (116444736000000000 offset) |
//! | Per-process executable path | `QueryFullProcessImageNameW(PROCESS_NAME_WIN32)` (grow-on-`ERROR_MORE_DATA`) |
//! | Per-process handle count | `GetProcessHandleCount` |
//! | Standby cache bytes | PDH `Memory\Standby Cache {Core,Normal Priority,Reserve} Bytes`, summed (all three required) |
//! | Paging-file usage % | PDH `Paging File(_Total)\% Usage` |
//! | Page-fault rates | PDH `Memory\Page Faults/sec` + `Memory\Pages Input/sec` (two-collection deltas; first sample `None`) |
//! | Handle open (least-privilege fallback) | `OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION)` then `PROCESS_QUERY_INFORMATION` on `ACCESS_DENIED`; every handle wrapped in `SafeHandle` RAII |
//! | Working-set trim (P3-T2) | `OpenProcess(PROCESS_QUERY_INFORMATION \| PROCESS_SET_QUOTA)` once at call time + `EmptyWorkingSet`, sizes via `GetProcessMemoryInfo` (see [`process`]) |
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
    ERROR_INVALID_PARAMETER, ERROR_MORE_DATA, ERROR_NOT_FOUND, ERROR_PATH_NOT_FOUND, ERROR_SUCCESS,
    FILETIME, HANDLE, WIN32_ERROR,
};
use windows::Win32::Security::{GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::ProcessStatus::{
    GetPerformanceInfo, GetProcessMemoryInfo, PERFORMANCE_INFORMATION, PROCESS_MEMORY_COUNTERS_EX,
};
use windows::Win32::System::Registry::{
    RegGetValueW, HKEY_LOCAL_MACHINE, REG_ROUTINE_FLAGS, RRF_RT_REG_DWORD, RRF_RT_REG_MULTI_SZ,
    RRF_RT_REG_SZ,
};
use windows::Win32::System::SystemInformation::{
    GetNativeSystemInfo, GlobalMemoryStatusEx, MEMORYSTATUSEX, PROCESSOR_ARCHITECTURE_AMD64,
    PROCESSOR_ARCHITECTURE_ARM64, PROCESSOR_ARCHITECTURE_INTEL, SYSTEM_INFO,
};
use windows::Win32::System::Threading::{
    GetCurrentProcess, GetProcessHandleCount, GetProcessTimes, OpenProcess, OpenProcessToken,
    QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_INFORMATION,
    PROCESS_QUERY_LIMITED_INFORMATION,
};

use parking_lot::Mutex;
use std::time::Instant;

use crate::monitor::cpu::CpuTracker;

use super::error::ProviderError;
use super::handle::SafeHandle;
use super::types::{
    MemorySnapshot, PagefileInfo, ProcessDetail, ProcessSnapshot, SystemInfo, TrimOutcome,
};
use super::SystemProvider;

mod pdh;
use self::pdh::sample_memory_counters;

mod input;
pub(crate) use self::input::{
    foreground_pid as os_foreground_pid, user_idle_millis as os_user_idle_millis,
};

mod process;
pub(crate) use self::process::trim_working_set;

mod risk;
pub use self::risk::risk_signals;

mod elevation;
pub use self::elevation::{relaunch_current_exe_elevated, RELAUNCH_ARG};

/// Upper bound for one registry value read; every value this task reads is
/// far below it (strings ≤ 128 bytes, `PagingFiles` lists a handful of short
/// lines). Growing past the bound maps to `Os(ERROR_MORE_DATA)` instead of
/// looping forever.
const REG_MAX_BUFFER_BYTES: u32 = 16 * 1024;

/// Windows provider behind the [`SystemProvider`] seam.
///
/// Holds a [`CpuTracker`] for delta-based CPU computation (spec Section 7)
/// and a lazily-opened PDH session for rate/list counters (plan P2-T2). Both
/// are interior-mutable via `Mutex` so `&self` (trait) stays `Send + Sync`;
/// every method gathers fresh data from the OS.
#[derive(Debug)]
pub struct WindowsProvider {
    cpu_tracker: Mutex<CpuTracker>,
    /// PDH query session (`None` until first successful open; a failed open
    /// retries on the next snapshot — see `pdh.rs`).
    memory_counters: pdh::SharedSession,
}

impl Default for WindowsProvider {
    fn default() -> Self {
        Self {
            cpu_tracker: Mutex::new(CpuTracker::new()),
            memory_counters: Mutex::new(None),
        }
    }
}

impl WindowsProvider {
    /// Creates a provider instance.
    pub fn new() -> Self {
        Self::default()
    }
}

/// Logical core count via `GetNativeSystemInfo` (spec Section 7 denominator).
fn logical_core_count() -> u32 {
    let mut info = SYSTEM_INFO::default();
    unsafe { GetNativeSystemInfo(&mut info) };
    info.dwNumberOfProcessors
}

/// Query `GetProcessTimes` once and return `(start_time_ms, kernel_100ns, user_100ns)`.
///
/// All three are `None` when the call fails (honest `—`). Kernel/user are
/// 100-ns intervals as returned by `FILETIME`.
fn query_process_times(handle: &SafeHandle) -> (Option<u64>, Option<u64>, Option<u64>) {
    let mut creation = FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    let mut exit = FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    let mut kernel = FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    let mut user = FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    let result = unsafe {
        GetProcessTimes(
            handle.raw(),
            &mut creation,
            &mut exit,
            &mut kernel,
            &mut user,
        )
    };
    if result.is_err() {
        return (None, None, None);
    }
    let start_ms = filetime_to_unix_millis(creation);
    let kernel_100 = (u64::from(kernel.dwHighDateTime) << 32) | u64::from(kernel.dwLowDateTime);
    let user_100 = (u64::from(user.dwHighDateTime) << 32) | u64::from(user.dwLowDateTime);
    (start_ms, Some(kernel_100), Some(user_100))
}

/// One honest reading of THIS process for the self-monitoring panel
/// (plan P6-T2, spec Section 24 budget block).
///
/// Sources, all documented and all on SefiRAM's OWN process via the
/// `GetCurrentProcess()` **pseudo-handle**:
///
/// * Working set: `GetProcessMemoryInfo` → `PROCESS_MEMORY_COUNTERS_EX`
///   (same documented source enumeration uses, so the self-panel and the
///   process table can never disagree about what "working set" means).
/// * Kernel/user CPU totals + start time: one `GetProcessTimes` call — the
///   same reader [`query_process_times`] uses for every enumerated row.
/// * Core count: `GetNativeSystemInfo`, the same denominator CpuTracker uses.
///
/// The pseudo-handle needs no close (documented), so deliberately NO
/// `SafeHandle` is involved here — closing a pseudo-handle is meaningless,
/// and wrapping it would teach `Drop` to close something it must not.
/// Every field degrades to `None` when its read fails; the function itself
/// is infallible because a failed self-read is per-field data absence in the
/// panel (`—`), never a provider error worth failing anything over.
pub fn read_self_process() -> crate::platform::types::SelfProcessReading {
    let pid = std::process::id();
    let logical_cores = logical_core_count();

    // Pseudo-handle: documented as requiring no close. Never wrapped.
    let process_handle = unsafe { GetCurrentProcess() };

    let working_set_bytes = (|| {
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
                process_handle,
                (&mut counters as *mut PROCESS_MEMORY_COUNTERS_EX).cast(),
                counters.cb,
            )
        }
        .ok()?;
        Some(counters.WorkingSetSize as u64)
    })();

    let (start_time_ms, kernel_100ns, user_100ns) = {
        // Direct GetProcessTimes on the pseudo-handle; same FILETIME → Unix
        // conversion as query_process_times but without SafeHandle plumbing.
        let mut creation = FILETIME::default();
        let mut exit = FILETIME::default();
        let mut kernel = FILETIME::default();
        let mut user = FILETIME::default();
        if unsafe {
            GetProcessTimes(
                process_handle,
                &mut creation,
                &mut exit,
                &mut kernel,
                &mut user,
            )
        }
        .is_err()
        {
            (None, None, None)
        } else {
            (
                filetime_to_unix_millis(creation),
                Some((u64::from(kernel.dwHighDateTime) << 32) | u64::from(kernel.dwLowDateTime)),
                Some((u64::from(user.dwHighDateTime) << 32) | u64::from(user.dwLowDateTime)),
            )
        }
    };

    crate::platform::types::SelfProcessReading {
        pid,
        logical_cores,
        working_set_bytes,
        start_time_ms,
        kernel_100ns,
        user_100ns,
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
    /// undocumented `NtQuerySystemInformation`), Active/Modified/Zeroed list
    /// bytes (no documented PDH counter exists either — re-checked when PDH
    /// landed in P2-T2).
    ///
    /// Since P2-T2, four fields are populated through the PDH session
    /// (`pdh.rs`): `standby_bytes`, `pagefile_usage_percentage`,
    /// `page_faults_per_sec`, `hard_page_faults_per_sec`. Rate counters need
    /// two collections, so a fresh provider's very first snapshot reports
    /// them `None` (same honest-first-sample rule as `CpuTracker`).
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

        // PDH counters (plan P2-T2): rate/list metrics through the shared
        // session. Any unavailability inside degrades to None per field —
        // never an error for the whole snapshot (see pdh.rs contract).
        let counters = sample_memory_counters(&self.memory_counters);

        Ok(MemorySnapshot {
            total_physical_bytes: total,
            used_physical_bytes: used,
            available_physical_bytes: available,
            free_physical_bytes: None, // documented-API ceiling, see type docs
            active_bytes: None,        // no documented source (PDH checked, P2-T2)
            standby_bytes: counters.standby_bytes,
            modified_bytes: None, // no documented source (PDH checked, P2-T2)
            zeroed_bytes: None,   // no documented source (PDH checked, P2-T2)
            commit_usage_bytes: commit_usage,
            commit_limit_bytes: commit_limit,
            commit_percentage,
            pagefile_usage_percentage: counters.pagefile_usage_percentage,
            paged_pool_bytes,
            nonpaged_pool_bytes,
            system_cache_bytes,
            page_faults_per_sec: counters.page_faults_per_sec,
            hard_page_faults_per_sec: counters.hard_page_faults_per_sec,
        })
    }

    /// Process enumeration via `CreateToolhelp32Snapshot` (plan P1-T6).
    ///
    /// Documented sources:
    /// - `CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS)` for the PID/name + thread count
    /// - Least-privilege `OpenProcess` fallback, then `GetProcessMemoryInfo`
    ///   (`PROCESS_MEMORY_COUNTERS_EX`), `GetProcessTimes`, `QueryFullProcessImageNameW`,
    ///   `GetProcessHandleCount`
    ///
    /// Semantics required by the task:
    /// - Least-privilege open: `PROCESS_QUERY_LIMITED_INFORMATION` then
    ///   `PROCESS_QUERY_INFORMATION` on access-denied
    /// - On open failure: `access_denied:true` row with name+pid only, never an
    ///   error return for the whole enumeration
    /// - Vanishing mid-loop: skipped row, never error return, never panic
    /// - `SafeHandle` RAII: every handle closed exactly once, no manual
    ///   handle-close elsewhere (all lifetimes through `SafeHandle`)
    fn enumerate_processes(&self) -> Result<Vec<ProcessSnapshot>, ProviderError> {
        // Wall time for CPU delta (spec Section 7): one timestamp per enumeration batch.
        let now = Instant::now();
        let logical_cores = logical_core_count();

        // Snapshot of all processes; failure here is a real provider error
        // (there are no processes to degrade over).
        let raw_snapshot =
            unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) }.map_err(map_hresult)?;
        // From this point the snapshot handle is owned and closed by Drop.
        let snapshot = unsafe { SafeHandle::from_raw(raw_snapshot)? };

        let mut entry = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            cntUsage: 0,
            th32ProcessID: 0,
            th32DefaultHeapID: 0,
            th32ModuleID: 0,
            cntThreads: 0,
            th32ParentProcessID: 0,
            pcPriClassBase: 0,
            dwFlags: 0,
            szExeFile: [0; 260],
        };

        // First entry; empty snapshot is not an error (theoretical host state)
        // but we treat the failing first call as an empty result rather than
        // a hard error — main loop below handles termination gracefully.
        let first = unsafe { Process32FirstW(snapshot.raw(), &mut entry) };
        if first.is_err() {
            return Ok(Vec::new());
        }

        let mut out: Vec<ProcessSnapshot> = Vec::new();
        loop {
            let pid = entry.th32ProcessID;
            // PID 0 is the Idle pseudo-process; not a real schedulable process
            // and `OpenProcess(0)` always fails — skip it.
            if pid != 0 {
                let name = decode_process_entry_name(&entry.szExeFile);
                let thread_count_snapshot = Some(entry.cntThreads);

                match try_open_process(pid) {
                    Ok(handle) => {
                        // Successfully opened; collect what we can. A vanishing
                        // process between open and queries maps to a skipped row,
                        // not an error return.
                        if let Some(snapshot) = collect_process_snapshot(
                            &handle,
                            pid,
                            &name,
                            thread_count_snapshot,
                            Some(&self.cpu_tracker),
                            Some(now),
                            logical_cores,
                        ) {
                            out.push(snapshot);
                        }
                        // else: vanishing — skip row, keep enumerating
                    }
                    Err(error) => {
                        if is_process_gone(&error) {
                            // Vanishing mid-loop: skip row, never error return.
                        } else if error == ProviderError::AccessDenied {
                            out.push(ProcessSnapshot {
                                pid,
                                name,
                                access_denied: true,
                                executable_path: None,
                                cpu_percent: None,
                                working_set_bytes: None,
                                private_bytes: None,
                                commit_bytes: None,
                                peak_working_set_bytes: None,
                                paged_pool_bytes: None,
                                nonpaged_pool_bytes: None,
                                page_fault_count: None,
                                thread_count: thread_count_snapshot,
                                handle_count: None,
                                start_time_ms: None,
                            });
                        } else {
                            // Any other open failure degrades to access_denied
                            // except process-gone — keep enumeration alive.
                            out.push(ProcessSnapshot {
                                pid,
                                name,
                                access_denied: true,
                                executable_path: None,
                                cpu_percent: None,
                                working_set_bytes: None,
                                private_bytes: None,
                                commit_bytes: None,
                                peak_working_set_bytes: None,
                                paged_pool_bytes: None,
                                nonpaged_pool_bytes: None,
                                page_fault_count: None,
                                thread_count: thread_count_snapshot,
                                handle_count: None,
                                start_time_ms: None,
                            });
                        }
                    }
                }
            }

            let next = unsafe { Process32NextW(snapshot.raw(), &mut entry) };
            if next.is_err() {
                break;
            }
        }

        // Prune tracker entries for pids no longer live - prevents unbounded growth
        // and ensures PID reuse with same pid but different start_time doesn't alias.
        {
            let live_keys: Vec<(u32, Option<u64>)> =
                out.iter().map(|s| (s.pid, s.start_time_ms)).collect();
            self.cpu_tracker.lock().prune(&live_keys);
        }

        Ok(out)
    }

    /// Full detail for one `pid` (plan P1-T6).
    ///
    /// Opens the process with the same least-privilege fallback as enumeration,
    /// then collects the full metric set. Vanishing or bogus `pid` returns a
    /// typed `ProviderError` (never panic); access-denied is also a typed
    /// error. Successful opens that still cannot resolve a metric leave that
    /// metric `None` (honest `—`).
    fn process_detail(&self, pid: u32) -> Result<ProcessDetail, ProviderError> {
        if pid == 0 {
            return Err(ProviderError::ProcessGone);
        }

        // To honour the "name+PID only on access_denied" contract we need a
        // name even when the open fails. Try to recover the image name from the
        // Toolhelp snapshot; absence of that entry for a bogus pid is ProcessGone.
        let snapshot_name = find_process_name_in_snapshot(pid)?;

        let handle = match try_open_process(pid) {
            Ok(handle) => handle,
            Err(error) => {
                if is_process_gone(&error) {
                    return Err(ProviderError::ProcessGone);
                }
                if error == ProviderError::AccessDenied {
                    // Return a degraded snapshot with access_denied flag instead
                    // of a hard error — callers can render the row honestly.
                    // The detail wrapper still returns Ok because the process
                    // exists but is not inspectable.
                    let degraded = ProcessSnapshot {
                        pid,
                        name: snapshot_name.unwrap_or_else(|| format!("pid:{pid}")),
                        access_denied: true,
                        executable_path: None,
                        cpu_percent: None,
                        working_set_bytes: None,
                        private_bytes: None,
                        commit_bytes: None,
                        peak_working_set_bytes: None,
                        paged_pool_bytes: None,
                        nonpaged_pool_bytes: None,
                        page_fault_count: None,
                        thread_count: None,
                        handle_count: None,
                        start_time_ms: None,
                    };
                    return Ok(ProcessDetail {
                        snapshot: degraded,
                        publisher: None,
                        signature_verified: None,
                    });
                }
                return Err(error);
            }
        };

        // Collect; if every query signals process-gone, treat as ProcessGone.
        let name = snapshot_name.unwrap_or_else(|| {
            query_image_name(&handle)
                .and_then(|full| full.rsplit(['\\', '/']).next().map(|base| base.to_string()))
                .unwrap_or_else(|| format!("pid:{pid}"))
        });

        // Re-use enumeration collector but ensure we surface at least a usable
        // error for a truly vanished process. If collect returns None due to
        // vanishing between open and queries, map to ProcessGone.
        let now = Instant::now();
        let logical_cores = logical_core_count();
        let snapshot = collect_process_snapshot(
            &handle,
            pid,
            &name,
            None,
            Some(&self.cpu_tracker),
            Some(now),
            logical_cores,
        )
        .ok_or(ProviderError::ProcessGone)?;

        // If all interesting metrics are None despite a handle, it may still be
        // a vanished-access boundary; check liveness: if handle is now dead,
        // map to ProcessGone (the OS will have reported INVALID_HANDLE on at
        // least one query — already handled as skip). For detail we prefer to
        // return the row we have rather than hide it.
        Ok(ProcessDetail {
            snapshot,
            publisher: None,
            signature_verified: None,
        })
    }

    /// Foreground window's process id (plan P4-T1, spec Section 12) via
    /// [`self::input`]: `GetForegroundWindow` +
    /// `GetWindowThreadProcessId`. `None` stays the trait's honest
    /// "cannot be determined" answer for a null window or a pid-0 sentinel.
    fn foreground_pid(&self) -> Option<u32> {
        os_foreground_pid()
    }

    /// Milliseconds since last user input (plan P4-T1, spec Section 12) via
    /// [`self::input`]: `GetLastInputInfo` vs `GetTickCount`, wraparound-safe
    /// delta; a failed read fails closed as `0` ("possibly active").
    fn user_idle_millis(&self) -> u64 {
        os_user_idle_millis()
    }

    /// Working-set trim primitive (plan P3-T2): implemented in
    /// [`self::process`] (EmptyWorkingSet, handle opened once at call time).
    /// Access-denied and process-gone are recorded in
    /// [`TrimOutcome::error`](crate::platform::types::TrimOutcome::error)
    /// as normal outcomes, never surfaced as failed calls.
    fn trim_working_set(&self, pid: u32) -> Result<TrimOutcome, ProviderError> {
        // Delegation goes through the submodule re-export above, keeping
        // process.rs the single home of trim logic.
        trim_working_set(pid)
    }
}

/// Attempts a least-privilege open for `pid`.
///
/// 1. `PROCESS_QUERY_LIMITED_INFORMATION` first
/// 2. On `ACCESS_DENIED` falls back to `PROCESS_QUERY_INFORMATION`
/// 3. Vanishing (invalid parameter / not found) maps to `ProcessGone`.
fn try_open_process(pid: u32) -> Result<SafeHandle, ProviderError> {
    let first = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) };
    match first {
        Ok(raw) => {
            // `OpenProcess` success never yields a sentinel; `from_raw` is infallible here.
            unsafe { SafeHandle::from_raw(raw) }
        }
        Err(first_err) => {
            let code = win32_code_of(&first_err);
            if code == ERROR_ACCESS_DENIED.0 {
                let second = unsafe { OpenProcess(PROCESS_QUERY_INFORMATION, false, pid) };
                match second {
                    Ok(raw2) => unsafe { SafeHandle::from_raw(raw2) },
                    Err(second_err) => Err(map_open_error(second_err)),
                }
            } else {
                Err(map_open_error(first_err))
            }
        }
    }
}

/// Maps an `OpenProcess` / Win32 failure into the provider taxonomy.
///
/// Invalid-parameter (bogus pid) and not-found mean the process is gone;
/// access-denied stays `AccessDenied`; everything else is `Os`.
fn map_open_error(error: Win32Error) -> ProviderError {
    let code = win32_code_of(&error);
    if code == ERROR_ACCESS_DENIED.0 {
        ProviderError::AccessDenied
    } else if code == ERROR_INVALID_PARAMETER.0
        || code == ERROR_NOT_FOUND.0
        || code == ERROR_FILE_NOT_FOUND.0
        || code == ERROR_INVALID_HANDLE.0
        || code == 299
    {
        // 299 = ERROR_PARTIAL_COPY, surfaced when target dies mid-read.
        ProviderError::ProcessGone
    } else {
        ProviderError::Os(code)
    }
}

/// Whether a `ProviderError` signals a vanished process (skipped row semantics).
fn is_process_gone(error: &ProviderError) -> bool {
    matches!(
        error,
        ProviderError::ProcessGone | ProviderError::InvalidHandle
    ) || matches!(error, ProviderError::Os(code) if *code == 299 || *code == ERROR_INVALID_PARAMETER.0)
}

/// Decodes the `szExeFile` field of a `PROCESSENTRY32W` (NUL-terminated UTF-16)
/// into a Rust `String`. The snapshot always provides at least the image name
/// (e.g. `"explorer.exe"`); a fully empty field degrades to `pid:<n>`.
fn decode_process_entry_name(raw: &[u16; 260]) -> String {
    let end = raw.iter().position(|unit| *unit == 0).unwrap_or(raw.len());
    let text = String::from_utf16_lossy(&raw[..end]);
    let trimmed = text.trim();
    if trimmed.is_empty() {
        "unknown".to_string()
    } else {
        trimmed.to_owned()
    }
}

/// Scans the Toolhelp snapshot for `pid` and returns its image name if present.
/// `None` means the pid was not in the snapshot (bogus / already gone).
fn find_process_name_in_snapshot(pid: u32) -> Result<Option<String>, ProviderError> {
    let raw_snapshot = match unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) } {
        Ok(handle) => handle,
        Err(error) => {
            let code = win32_code_of(&error);
            if code == ERROR_ACCESS_DENIED.0 {
                return Err(ProviderError::AccessDenied);
            }
            return Err(map_hresult(error));
        }
    };
    let snapshot = unsafe { SafeHandle::from_raw(raw_snapshot)? };
    let mut entry = PROCESSENTRY32W {
        dwSize: size_of::<PROCESSENTRY32W>() as u32,
        cntUsage: 0,
        th32ProcessID: 0,
        th32DefaultHeapID: 0,
        th32ModuleID: 0,
        cntThreads: 0,
        th32ParentProcessID: 0,
        pcPriClassBase: 0,
        dwFlags: 0,
        szExeFile: [0; 260],
    };
    if unsafe { Process32FirstW(snapshot.raw(), &mut entry) }.is_err() {
        return Ok(None);
    }
    loop {
        if entry.th32ProcessID == pid {
            return Ok(Some(decode_process_entry_name(&entry.szExeFile)));
        }
        if unsafe { Process32NextW(snapshot.raw(), &mut entry) }.is_err() {
            break;
        }
    }
    Ok(None)
}

/// Collects the full `ProcessSnapshot` for an already-opened `handle`.
///
/// Returns `None` when the process vanished between open and query — the
/// caller treats that as a skipped row. Otherwise returns `Some(snapshot)` with
/// individual unavailable metrics left as `None` (honest `—`). When a CPU
/// tracker is supplied, `cpu_percent` is populated via delta (spec Section 7);
/// otherwise it stays `None`.
fn collect_process_snapshot(
    handle: &SafeHandle,
    pid: u32,
    name: &str,
    thread_count_hint: Option<u32>,
    cpu_tracker: Option<&Mutex<CpuTracker>>,
    now: Option<Instant>,
    logical_cores: u32,
) -> Option<ProcessSnapshot> {
    // Memory counters: PROCESS_MEMORY_COUNTERS_EX via GetProcessMemoryInfo.
    // A vanishing process surfaces as INVALID_HANDLE / ProcessGone there.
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
    let memory_result = unsafe {
        GetProcessMemoryInfo(
            handle.raw(),
            (&mut counters as *mut PROCESS_MEMORY_COUNTERS_EX).cast(),
            counters.cb,
        )
    };
    let (
        working_set_bytes,
        private_bytes,
        commit_bytes,
        peak_working_set_bytes,
        paged_pool_bytes,
        nonpaged_pool_bytes,
        page_fault_count,
    ) = match memory_result {
        Ok(()) => (
            Some(counters.WorkingSetSize as u64),
            Some(counters.PrivateUsage as u64),
            Some(counters.PagefileUsage as u64),
            Some(counters.PeakWorkingSetSize as u64),
            Some(counters.QuotaPagedPoolUsage as u64),
            Some(counters.QuotaNonPagedPoolUsage as u64),
            Some(counters.PageFaultCount as u64),
        ),
        Err(error) => {
            if is_process_gone(&map_hresult(error)) {
                return None;
            }
            (None, None, None, None, None, None, None)
        }
    };

    // Executable path via QueryFullProcessImageNameW (honest None on failure).
    let executable_path = query_image_name(handle);

    // Process times (start + CPU) via single GetProcessTimes call.
    let (start_time_ms, kernel_100ns, user_100ns) = query_process_times(handle);

    // CPU delta (spec Section 7) when tracker and wall time are available.
    let cpu_percent = match (cpu_tracker, now, kernel_100ns, user_100ns) {
        (Some(tracker), Some(instant), Some(k), Some(u)) => {
            let mut guard = tracker.lock();
            guard
                .update(pid, start_time_ms, k, u, instant, logical_cores)
                .map(|v| v as f64)
        }
        _ => None,
    };

    // Handle count via GetProcessHandleCount; None on denied/gone but not a skip.
    let handle_count = query_handle_count(handle);

    // Thread count: prefer snapshot hint, otherwise None (detail path may pass None).
    let thread_count = thread_count_hint;

    // Detect a vanished handle after the above queries: if every metric that
    // requires a live process came back None but we know the handle was valid
    // at open time, it could be a mid-loop vanishing where all queries failed
    // with gone. The memory query already handled the gone→None skip, so only
    // skip if memory itself vanished (already returned). No double-skip.

    Some(ProcessSnapshot {
        pid,
        name: name.to_owned(),
        access_denied: false,
        executable_path,
        cpu_percent,
        working_set_bytes,
        private_bytes,
        commit_bytes,
        peak_working_set_bytes,
        paged_pool_bytes,
        nonpaged_pool_bytes,
        page_fault_count,
        thread_count,
        handle_count,
        start_time_ms,
    })
}

/// Queries `QueryFullProcessImageNameW` for `handle`.
///
/// Grows the buffer on `ERROR_MORE_DATA` / `ERROR_INSUFFICIENT_BUFFER` would be
/// the retry, but the documented success path for this API is `Ok(())` with
/// `size` adjusted; we start at 260 (MAX_PATH) and grow to 32 KiB similar to
/// the registry helpers.
fn query_image_name(handle: &SafeHandle) -> Option<String> {
    let mut capacity: u32 = 260;
    loop {
        let mut buffer: Vec<u16> = vec![0; capacity as usize];
        let mut size = capacity;
        let result = unsafe {
            QueryFullProcessImageNameW(
                handle.raw(),
                PROCESS_NAME_WIN32,
                windows::core::PWSTR(buffer.as_mut_ptr()),
                &mut size,
            )
        };
        if result.is_ok() {
            // `size` is the number of characters written, not counting NUL.
            let end = (size as usize).min(buffer.len());
            return Some(String::from_utf16_lossy(&buffer[..end]));
        }
        let error = match result {
            Ok(()) => return None,
            Err(error) => error,
        };
        let code = win32_code_of(&error);
        // Name too long — grow and retry.
        if code == ERROR_MORE_DATA.0 || code == 122 {
            // 122 = ERROR_INSUFFICIENT_BUFFER
            let next = match capacity.checked_mul(2) {
                Some(doubled) if doubled <= 32 * 1024 => doubled,
                _ => return None,
            };
            capacity = next;
            continue;
        }
        if code == ERROR_ACCESS_DENIED.0 {
            return None;
        }
        if code == ERROR_INVALID_HANDLE.0 || code == ERROR_INVALID_PARAMETER.0 {
            return None;
        }
        return None;
    }
}

/// Converts a Windows `FILETIME` (100-ns intervals since 1601-01-01) to Unix
/// epoch milliseconds. Returns `None` for times before the Unix epoch.
fn filetime_to_unix_millis(filetime: FILETIME) -> Option<u64> {
    let intervals = (u64::from(filetime.dwHighDateTime) << 32) | u64::from(filetime.dwLowDateTime);
    // 116444736000000000 = intervals between 1601-01-01 and 1970-01-01
    const UNIX_EPOCH_OFFSET: u64 = 116444736000000000;
    if intervals < UNIX_EPOCH_OFFSET {
        return None;
    }
    Some((intervals - UNIX_EPOCH_OFFSET) / 10000)
}

/// Queries `GetProcessHandleCount`; `None` on any failure (honest `—`).
fn query_handle_count(handle: &SafeHandle) -> Option<u32> {
    let mut count: u32 = 0;
    let result = unsafe { GetProcessHandleCount(handle.raw(), &mut count) };
    if result.is_ok() {
        Some(count)
    } else {
        None
    }
}

/// Public elevation seam (plan P5-T5): whether the current process token is
/// elevated (administrator). Delegates to the P1-T4 TokenElevation reader so
/// the standalone read and the `system_info` flag can never disagree.
pub fn current_process_elevated() -> Result<bool, ProviderError> {
    query_elevation()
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
